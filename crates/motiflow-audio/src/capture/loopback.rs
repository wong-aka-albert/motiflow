//! WASAPI loopback：录「系统正在播放的声音」。
//!
//! cpal 只在 macOS 暴露 loopback，Windows 上要么开「立体声混音」设备（很多驱动
//! 默认禁用），要么自己用 WASAPI。这里选后者：默认输出设备 + `AUDCLNT_STREAMFLAGS_LOOPBACK`，
//! 抓混音后的 float32/i16/i32，统一混成单声道。
//!
//! 整个抓取在控制线程轮询完成，不需要实时回调，所以可以直接往 `Vec` 里追加。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, eConsole, eRender,
};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;

/// `KSDATAFORMAT_SUBTYPE_PCM` 在 `Win32_Media_KernelStreaming` 里；为一个 GUID
/// 多开一个 feature 不值，直接写字面量。
const KSDATAFORMAT_SUBTYPE_PCM: windows::core::GUID = windows::core::GUID::from_values(
    0x0000_0001,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71],
);
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};

use super::{Capture, CaptureProgress, SampleRing};

/// COM 初始化守卫：成功初始化就必须对应一次 `CoUninitialize`（S_FALSE 也算成功）。
struct Com;

impl Com {
    fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_err() {
            return Err(format!("COM 初始化失败：{hr:?}"));
        }
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// `GetMixFormat` 返回的内存必须 `CoTaskMemFree`。
struct MixFormatGuard(*mut WAVEFORMATEX);

impl Drop for MixFormatGuard {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0 as *const core::ffi::c_void)) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SampleKind {
    F32,
    I16,
    I32,
}

#[derive(Clone, Copy, Debug)]
struct MixFormat {
    sample_rate: u32,
    channels: usize,
    kind: SampleKind,
    bytes_per_sample: usize,
    block_align: usize,
}

fn parse_format(format: *const WAVEFORMATEX) -> Result<MixFormat, String> {
    let value = unsafe { &*format };
    let bits = value.wBitsPerSample;
    let mut tag = value.wFormatTag;
    if tag == 0xFFFE {
        // WAVE_FORMAT_EXTENSIBLE：真正格式在 SubFormat GUID 里。
        let ext = unsafe { &*(format as *const WAVEFORMATEXTENSIBLE) };
        let sub = ext.SubFormat;
        if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT {
            tag = 3;
        } else if sub == KSDATAFORMAT_SUBTYPE_PCM {
            tag = 1;
        }
    }
    let kind = match (tag, bits) {
        (3, 32) => SampleKind::F32,
        (1, 16) => SampleKind::I16,
        (1, 32) => SampleKind::I32,
        _ => {
            return Err(format!("系统混音格式暂不支持：tag={tag} / {bits} bit"));
        }
    };
    let channels = usize::from(value.nChannels);
    if channels == 0 || value.nSamplesPerSec == 0 {
        return Err("系统混音格式异常（声道或采样率为 0）".to_owned());
    }
    let bytes_per_sample = usize::from(bits) / 8;
    let block_align = usize::from(value.nBlockAlign).max(bytes_per_sample * channels);
    Ok(MixFormat {
        sample_rate: value.nSamplesPerSec,
        channels,
        kind,
        bytes_per_sample,
        block_align,
    })
}

fn decode_packet(
    data: *const u8,
    frames: u32,
    format: &MixFormat,
    out: &mut Vec<f32>,
    clipped: &mut u32,
) {
    for frame in 0..frames as usize {
        let base = unsafe { data.add(frame * format.block_align) };
        let mut sum = 0.0f32;
        for channel in 0..format.channels {
            let offset = channel * format.bytes_per_sample;
            let value = unsafe {
                match format.kind {
                    SampleKind::F32 => (base.add(offset) as *const f32).read_unaligned(),
                    SampleKind::I16 => {
                        f32::from((base.add(offset) as *const i16).read_unaligned()) / 32_768.0
                    }
                    SampleKind::I32 => {
                        ((base.add(offset) as *const i32).read_unaligned()) as f32 / 2_147_483_648.0
                    }
                }
            };
            sum += value;
        }
        let mono = sum / format.channels as f32;
        if mono.abs() >= 1.0 {
            *clipped += 1;
        }
        out.push(mono);
    }
}

/// 只读默认输出设备的混音格式采样率。流式写 WAV 要在开环之前知道采样率。
pub fn sample_rate() -> Result<u32, String> {
    let _com = Com::init()?;
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|err| format!("创建 WASAPI 设备枚举器失败：{err}"))?;
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .map_err(|err| format!("找不到默认输出设备：{err}"))?;
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|err| format!("激活 IAudioClient 失败：{err}"))?;
    let format_ptr =
        unsafe { client.GetMixFormat() }.map_err(|err| format!("读取系统混音格式失败：{err}"))?;
    let guard = MixFormatGuard(format_ptr);
    let format = parse_format(format_ptr)?;
    drop(guard);
    Ok(format.sample_rate)
}

/// 流式内录：把解码后的单声道 PCM push 进定长环，写盘线程负责写 WAV。
/// 返回系统混音采样率；没有捕获到包时返回错误。
pub fn record_ring(seconds: f32, stop: Arc<AtomicBool>, ring: &SampleRing) -> Result<u32, String> {
    let _com = Com::init()?;
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|err| format!("创建 WASAPI 设备枚举器失败：{err}"))?;
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .map_err(|err| format!("找不到默认输出设备：{err}"))?;
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|err| format!("激活 IAudioClient 失败：{err}"))?;
    let format_ptr =
        unsafe { client.GetMixFormat() }.map_err(|err| format!("读取系统混音格式失败：{err}"))?;
    let guard = MixFormatGuard(format_ptr);
    let format = parse_format(format_ptr)?;
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            2_000_000,
            0,
            guard.0,
            None,
        )
    }
    .map_err(|err| format!("初始化 WASAPI loopback 失败：{err}"))?;
    let capture: IAudioCaptureClient = unsafe { client.GetService() }
        .map_err(|err| format!("取 IAudioCaptureClient 失败：{err}"))?;
    unsafe { client.Start() }.map_err(|err| format!("启动 loopback 失败：{err}"))?;

    let target = (f64::from(seconds) * f64::from(format.sample_rate)).round() as usize;
    let mut pushed = 0usize;
    let mut scratch = Vec::<f32>::new();
    let mut clipped = 0u32;
    let zeros = [0.0f32; 4096];
    let started = Instant::now();
    let deadline = Duration::from_secs_f64(f64::from(seconds) + 2.0);
    while pushed < target && !stop.load(Ordering::Relaxed) && started.elapsed() < deadline {
        let mut packet = match unsafe { capture.GetNextPacketSize() } {
            Ok(size) => size,
            Err(err) => {
                let _ = unsafe { client.Stop() };
                return Err(format!("读取 loopback 包大小失败：{err}"));
            }
        };
        while packet > 0 {
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            let buffer =
                unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) };
            if let Err(err) = buffer {
                let _ = unsafe { client.Stop() };
                return Err(format!("读取 loopback 数据失败：{err}"));
            }
            let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            if silent {
                let mut left = frames as usize;
                while left > 0 {
                    let n = left.min(zeros.len());
                    ring.push_slice(&zeros[..n]);
                    left -= n;
                }
            } else if !data.is_null() && frames > 0 {
                scratch.clear();
                decode_packet(data, frames, &format, &mut scratch, &mut clipped);
                ring.push_slice(&scratch);
            }
            pushed += frames as usize;
            if let Err(err) = unsafe { capture.ReleaseBuffer(frames) } {
                let _ = unsafe { client.Stop() };
                return Err(format!("释放 loopback 缓冲失败：{err}"));
            }
            packet = match unsafe { capture.GetNextPacketSize() } {
                Ok(size) => size,
                Err(err) => {
                    let _ = unsafe { client.Stop() };
                    return Err(format!("读取 loopback 包大小失败：{err}"));
                }
            };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = unsafe { client.Stop() };
    if pushed == 0 {
        return Err("没有捕获到系统声音：确认有音频正在播放，且输出设备没有开独占模式".to_owned());
    }
    Ok(format.sample_rate)
}

pub fn record_with_stop(
    seconds: f32,
    stop: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
) -> Result<Capture, String> {
    let _com = Com::init()?;
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|err| format!("创建 WASAPI 设备枚举器失败：{err}"))?;
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .map_err(|err| format!("找不到默认输出设备：{err}"))?;
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|err| format!("激活 IAudioClient 失败：{err}"))?;

    let format_ptr =
        unsafe { client.GetMixFormat() }.map_err(|err| format!("读取系统混音格式失败：{err}"))?;
    let guard = MixFormatGuard(format_ptr);
    let format = parse_format(format_ptr)?;

    // 共享模式 loopback：按设备混音格式抓，不重采样。
    // 200 ms 缓冲，periodicity = 0（轮询模式，无事件回调）。
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            2_000_000,
            0,
            guard.0,
            None,
        )
    }
    .map_err(|err| format!("初始化 WASAPI loopback 失败：{err}"))?;
    let capture: IAudioCaptureClient = unsafe { client.GetService() }
        .map_err(|err| format!("取 IAudioCaptureClient 失败：{err}"))?;
    unsafe { client.Start() }.map_err(|err| format!("启动 loopback 失败：{err}"))?;

    let target = (f64::from(seconds) * f64::from(format.sample_rate)).round() as usize;
    let mut samples: Vec<f32> = Vec::with_capacity(target + format.sample_rate as usize / 2);
    let mut clipped = 0u32;
    let started = Instant::now();
    let deadline = Duration::from_secs_f64(f64::from(seconds) + 2.0);

    while samples.len() < target && !stop.load(Ordering::Relaxed) && started.elapsed() < deadline {
        let mut packet = match unsafe { capture.GetNextPacketSize() } {
            Ok(size) => size,
            Err(err) => {
                let _ = unsafe { client.Stop() };
                return Err(format!("读取 loopback 包大小失败：{err}"));
            }
        };
        while packet > 0 {
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            let buffer =
                unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) };
            if let Err(err) = buffer {
                let _ = unsafe { client.Stop() };
                return Err(format!("读取 loopback 数据失败：{err}"));
            }
            let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            let before = samples.len();
            if silent {
                samples.extend(std::iter::repeat_n(0.0, frames as usize));
            } else if !data.is_null() && frames > 0 {
                decode_packet(data, frames, &format, &mut samples, &mut clipped);
            }
            let peak = samples[before..]
                .iter()
                .fold(0.0f32, |acc, sample| acc.max(sample.abs()));
            progress.update(peak, samples.len(), clipped);
            if let Err(err) = unsafe { capture.ReleaseBuffer(frames) } {
                let _ = unsafe { client.Stop() };
                return Err(format!("释放 loopback 缓冲失败：{err}"));
            }
            packet = match unsafe { capture.GetNextPacketSize() } {
                Ok(size) => size,
                Err(err) => {
                    let _ = unsafe { client.Stop() };
                    return Err(format!("读取 loopback 包大小失败：{err}"));
                }
            };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = unsafe { client.Stop() };

    samples.truncate(target);
    if samples.is_empty() {
        return Err("没有捕获到系统声音：确认有音频正在播放，且输出设备没有开独占模式".to_owned());
    }
    let stopped = stop.load(Ordering::Relaxed);
    let short = !stopped && samples.len() < target / 2;
    if short {
        return Err(format!(
            "只捕获到 {:.2}/{:.2} 秒系统声音，检查是否刚切了输出设备",
            samples.len() as f64 / f64::from(format.sample_rate),
            seconds
        ));
    }
    let warning = (samples.len() < target).then(|| {
        format!(
            "只捕获到 {:.2}/{:.2} 秒",
            samples.len() as f64 / f64::from(format.sample_rate),
            seconds
        )
    });
    Ok(Capture {
        samples,
        sample_rate: format.sample_rate,
        device_name: "默认输出设备（WASAPI loopback）".to_owned(),
        clipped,
        dropped: 0,
        xruns: 0,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_sample_format() {
        let mut format = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 0,
            nBlockAlign: 3,
            wBitsPerSample: 24,
            cbSize: 0,
        };
        let ptr = &mut format as *mut WAVEFORMATEX;
        assert!(parse_format(ptr).is_err());
    }

    #[test]
    fn parses_float_stereo() {
        let mut format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 384_000,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let ptr = &mut format as *mut WAVEFORMATEX;
        let parsed = parse_format(ptr).expect("parse");
        assert_eq!(parsed.sample_rate, 48_000);
        assert_eq!(parsed.channels, 2);
        assert_eq!(parsed.kind, SampleKind::F32);
        assert_eq!(parsed.block_align, 8);
    }

    #[test]
    fn decodes_float_stereo_to_mono() {
        let raw: [f32; 4] = [0.5, 0.1, -0.5, -0.1];
        let format = MixFormat {
            sample_rate: 48_000,
            channels: 2,
            kind: SampleKind::F32,
            bytes_per_sample: 4,
            block_align: 8,
        };
        let mut out = Vec::new();
        let mut clipped = 0;
        decode_packet(
            raw.as_ptr() as *const u8,
            2,
            &format,
            &mut out,
            &mut clipped,
        );
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.3).abs() < 1e-6);
        assert!((out[1] + 0.3).abs() < 1e-6);
        assert_eq!(clipped, 0);
    }

    #[test]
    fn decodes_i16_stereo_to_mono() {
        let raw: [i16; 4] = [32767, 0, -32768, 0];
        let format = MixFormat {
            sample_rate: 44_100,
            channels: 2,
            kind: SampleKind::I16,
            bytes_per_sample: 2,
            block_align: 4,
        };
        let mut out = Vec::new();
        let mut clipped = 0;
        decode_packet(
            raw.as_ptr() as *const u8,
            2,
            &format,
            &mut out,
            &mut clipped,
        );
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.49998).abs() < 1e-3);
        assert!((out[1] + 0.5).abs() < 1e-3);
    }
}
