//! 输入设备录音（实验工具用）。
//!
//! 目标不是低延迟监听，而是「把麦克风抓成一段单声道 PCM，交给识别工具」。
//! 音频回调仍然遵守实时规则：只写预分配缓冲，不分配、不加锁、不打印。
//!
//! 和播放路径的区别只在收尾：录满目标时长后主动 `pause` 并销毁流，
//! 控制线程才去读缓冲——所以缓冲里的数据在读取时已经不会再被写入。

use std::cell::UnsafeCell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

use crate::wav::Pcm24Writer;

#[cfg(windows)]
mod loopback;

/// 一个输入设备。`index` 是 [`input_devices`] 里的位置，录音时用它选设备。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputDeviceInfo {
    pub index: usize,
    pub name: String,
    pub is_default: bool,
}

/// 一次录音的结果。采样率是设备原生采样率，声道已经混成单声道。
#[derive(Clone, Debug)]
pub struct Capture {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub device_name: String,
    /// 削顶的采样数（`|x| >= 1.0`）。录音太响时提示用户。
    pub clipped: u32,
    /// 超出目标时长被丢掉的帧数（正常为 0，设备缓冲溢出才会出现）。
    pub dropped: usize,
    /// cpal 报告的 xrun（缓冲欠载/溢出）次数。非致命：录音继续，可能有毛刺。
    pub xruns: u32,
    /// 其它流错误的最后一条。非空说明录音可能不完整。
    pub warning: Option<String>,
}

impl Capture {
    pub fn duration_sec(&self) -> f64 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        self.samples.len() as f64 / f64::from(self.sample_rate)
    }

    /// 峰值绝对值，用于确认麦克风真的收到了声音。
    pub fn peak(&self) -> f32 {
        self.samples
            .iter()
            .fold(0.0f32, |acc, sample| acc.max(sample.abs()))
    }
}

/// 录音源。桌面应用、`motiflow-record` 和测试都从这里分派，
/// 不在调用方各写一套「麦克风/内录」分支。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordSource {
    /// 麦克风；`None` = 系统默认输入设备。
    Mic(Option<usize>),
    /// 系统输出（Windows WASAPI loopback）。
    Loopback,
}

/// 唯一的录音入口：按源分派到麦克风或 loopback，返回单声道 PCM。
pub fn record(
    source: RecordSource,
    max_seconds: f32,
    stop: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
) -> Result<Capture, String> {
    match source {
        RecordSource::Mic(device) => record_seconds_with_stop(device, max_seconds, stop, progress),
        RecordSource::Loopback => record_loopback_with_stop(max_seconds, stop, progress),
    }
}

/// 一次性录音（无外部停止）。CLI 和测试用。
pub fn record_once(source: RecordSource, seconds: f32) -> Result<Capture, String> {
    record(
        source,
        seconds,
        Arc::new(AtomicBool::new(false)),
        Arc::new(CaptureProgress::default()),
    )
}

/// 把一段单声道 PCM 写成 PCM24 WAV。
///
/// 桌面应用和 `motiflow-record` **必须共用这个函数**：采集完的样本统一走
/// 同一套量化/写盘，避免测试工具干净、应用里却有另一套 WAV 编码的鬼故事。
pub fn write_mono_pcm24(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    write_pcm24(path, samples, 1, sample_rate)
}

/// 写单/双声道交错 PCM24；补录保留原片段声道数时也走同一个量化器。
pub fn write_pcm24(
    path: &Path,
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
) -> Result<(), String> {
    let mut writer = Pcm24Writer::create(path, channels, sample_rate)?;
    writer.write(samples)?;
    writer.finish()
}

/// 录音进度（原子量）。UI 每帧只读峰值/帧数，不碰音频缓冲。
#[derive(Debug, Default)]
pub struct CaptureProgress {
    peak_bits: AtomicU32,
    frames: AtomicUsize,
    clipped: AtomicU32,
}

impl CaptureProgress {
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Relaxed))
    }

    pub fn frames(&self) -> usize {
        self.frames.load(Ordering::Relaxed)
    }

    pub fn clipped(&self) -> u32 {
        self.clipped.load(Ordering::Relaxed)
    }

    fn update(&self, peak: f32, frames: usize, clipped: u32) {
        self.peak_bits.store(peak.to_bits(), Ordering::Relaxed);
        self.frames.store(frames, Ordering::Relaxed);
        self.clipped.store(clipped, Ordering::Relaxed);
    }
}

/// 枚举输入设备。默认设备标 `is_default`，方便提示「系统默认可能是阵列麦克风」。
pub fn input_devices() -> Result<Vec<InputDeviceInfo>, String> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().map(|device| device.to_string());
    let devices = host
        .input_devices()
        .map_err(|err| format!("枚举输入设备失败：{err}"))?;
    Ok(devices
        .enumerate()
        .map(|(index, device)| {
            let name = device.to_string();
            InputDeviceInfo {
                index,
                is_default: default_name.as_deref() == Some(name.as_str()),
                name,
            }
        })
        .collect())
}

/// 内录：录系统正在播放的声音（Windows 走 WASAPI loopback）。
///
/// 和麦克风录音返回同一种 [`Capture`]，调用方不用区分来源。
/// 采样率/声道跟随系统混音格式，最终混成单声道。
pub fn record_loopback_seconds(seconds: f32) -> Result<Capture, String> {
    record_once(RecordSource::Loopback, seconds)
}

/// 可提前停止的系统内录。参数语义同 [`record_seconds_with_stop`]。
pub fn record_loopback_with_stop(
    max_seconds: f32,
    stop: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
) -> Result<Capture, String> {
    if !max_seconds.is_finite() || max_seconds <= 0.0 {
        return Err("录音时长必须是正数".to_owned());
    }
    if max_seconds > 600.0 {
        return Err("单次录音上限 10 分钟".to_owned());
    }
    #[cfg(windows)]
    {
        loopback::record_with_stop(max_seconds, stop, progress)
    }
    #[cfg(not(windows))]
    {
        Err("内录目前只支持 Windows（WASAPI loopback）".to_owned())
    }
}

/// 从输入设备录 `seconds` 秒，返回单声道 PCM。
///
/// `device_index = None` 用系统默认输入设备。录音期间这个函数阻塞，
/// 但每 10 ms 检查一次已收帧数、目标时长和流错误，不会睡死在设备故障上。
///
/// **xrun 不算失败**：WASAPI 在共享模式下很常见，只要回调还在送数据就继续录，
/// 最后通过 [`Capture::xruns`] 报告；只有设备丢失这类错误才提前结束。
pub fn record_seconds(device_index: Option<usize>, seconds: f32) -> Result<Capture, String> {
    record_once(RecordSource::Mic(device_index), seconds)
}

/// 可提前停止的录音。`max_seconds` 是缓冲上限；`stop` 置位后最多 10ms 收尾。
pub fn record_seconds_with_stop(
    device_index: Option<usize>,
    max_seconds: f32,
    stop: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
) -> Result<Capture, String> {
    let seconds = max_seconds;
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err("录音时长必须是正数".to_owned());
    }
    if seconds > 600.0 {
        return Err("单次录音上限 10 分钟".to_owned());
    }

    let host = cpal::default_host();
    let device = match device_index {
        Some(index) => {
            let devices: Vec<_> = host
                .input_devices()
                .map_err(|err| format!("枚举输入设备失败：{err}"))?
                .collect();
            let count = devices.len();
            devices
                .into_iter()
                .nth(index)
                .ok_or_else(|| format!("没有第 {index} 个输入设备（共 {count} 个）"))?
        }
        None => host
            .default_input_device()
            .ok_or_else(|| "找不到默认输入设备".to_owned())?,
    };
    let device_name = device.to_string();

    let supported = device
        .default_input_config()
        .map_err(|err| format!("读取「{device_name}」的默认输入配置失败：{err}"))?;
    if supported.channels() == 0 {
        return Err(format!("「{device_name}」报告了 0 个声道"));
    }
    let format = supported.sample_format();
    let config = supported.config();
    let sample_rate = supported.sample_rate();
    let channels = usize::from(supported.channels());

    let target_frames = (f64::from(seconds) * f64::from(sample_rate)).round() as usize;
    if target_frames == 0 {
        return Err("采样率是 0，录不了".to_owned());
    }
    // 多留半秒，避免设备一次多送来一点就被判成溢出。
    let sink = Arc::new(Sink::with_progress(
        target_frames + sample_rate as usize / 2,
        Arc::clone(&progress),
    ));
    let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let xruns = Arc::new(AtomicU32::new(0));

    let stream = {
        let sink = Arc::clone(&sink);
        let error = Arc::clone(&error);
        let xruns = Arc::clone(&xruns);
        match format {
            SampleFormat::F32 => build_input::<f32>(&device, &config, channels, sink, error, xruns),
            SampleFormat::F64 => build_input::<f64>(&device, &config, channels, sink, error, xruns),
            SampleFormat::I8 => build_input::<i8>(&device, &config, channels, sink, error, xruns),
            SampleFormat::I16 => build_input::<i16>(&device, &config, channels, sink, error, xruns),
            SampleFormat::I32 => build_input::<i32>(&device, &config, channels, sink, error, xruns),
            SampleFormat::I64 => build_input::<i64>(&device, &config, channels, sink, error, xruns),
            SampleFormat::U8 => build_input::<u8>(&device, &config, channels, sink, error, xruns),
            SampleFormat::U16 => build_input::<u16>(&device, &config, channels, sink, error, xruns),
            SampleFormat::U32 => build_input::<u32>(&device, &config, channels, sink, error, xruns),
            SampleFormat::U64 => build_input::<u64>(&device, &config, channels, sink, error, xruns),
            other => Err(format!("输入设备用了暂不支持的采样格式 {other:?}")),
        }?
    };
    stream
        .play()
        .map_err(|err| format!("启动输入流失败：{err}"))?;

    let started = Instant::now();
    let deadline = Duration::from_secs_f64(f64::from(seconds));
    // 设备卡住时不要挂到天荒地老：最多多等 2 秒。
    let hard_stop = deadline + Duration::from_secs(2);
    loop {
        if let Some(err) = error
            .lock()
            .map_err(|_| "输入流错误锁中毒".to_owned())?
            .clone()
        {
            // 设备真的坏了：已经收到的数据仍然交给调用方判断（可能够用）。
            if sink.len.load(Ordering::Acquire) == 0 {
                let _ = stream.pause();
                return Err(format!("输入流中断：{err}"));
            }
            break;
        }
        if stop.load(Ordering::Relaxed) || sink.len.load(Ordering::Acquire) >= target_frames {
            break;
        }
        if started.elapsed() >= hard_stop {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // 先停再读：pause 返回后 cpal 不会再回调新数据。
    let _ = stream.pause();
    drop(stream);

    let clipped = sink.clipped.load(Ordering::Acquire);
    let dropped = sink.dropped.load(Ordering::Acquire);
    let xrun_count = xruns.load(Ordering::Acquire);
    let warning = error
        .lock()
        .map_err(|_| "输入流错误锁中毒".to_owned())?
        .clone();
    let len = sink.len.load(Ordering::Acquire).min(target_frames);
    if len == 0 {
        return Err(match warning {
            Some(err) => format!("输入流没有送出数据：{err}"),
            None => "输入流没有送出数据（设备被占用或麦克风权限没开）".to_owned(),
        });
    }
    // 用户主动停止时长度当然远小于 `max_seconds`，不能当成失败。
    if !stop.load(Ordering::Relaxed) && len < target_frames / 2 {
        return Err(format!(
            "只录到 {:.2}/{:.2} 秒{}{}",
            len as f64 / f64::from(sample_rate),
            seconds,
            warning
                .as_deref()
                .map(|err| format!("，输入流报错：{err}"))
                .unwrap_or_default(),
            if xrun_count > 0 {
                format!("（xrun {xrun_count} 次）")
            } else {
                String::new()
            }
        ));
    }
    // SAFETY: 流已经 pause + drop，音频回调不再运行；`len` 之前的数据由回调写完
    // 并通过 Release/Acquire 交接。
    let samples = unsafe { (&*sink.data.get())[..len].to_vec() };
    Ok(Capture {
        samples,
        sample_rate,
        device_name,
        clipped,
        dropped,
        xruns: xrun_count,
        warning,
    })
}

/// 预分配的单声道录音缓冲。生产者是音频回调，消费者是控制线程。
struct Sink {
    data: UnsafeCell<Vec<f32>>,
    /// 已经写入的帧数（单声道 = 采样数）。回调用 Release 发布。
    len: AtomicUsize,
    clipped: AtomicU32,
    dropped: AtomicUsize,
    progress: Option<Arc<CaptureProgress>>,
}

// SAFETY: 只有一个音频回调线程写（cpal 保证同一设备的回调串行），控制线程
// 只在流停止/销毁之后读 `data`；`len` 用原子量交接，读到长度之前的数据已写完。
// 写入位置上限是 `data.len()`，回调不会越界。
unsafe impl Sync for Sink {}

impl Sink {
    #[cfg(test)]
    fn new(capacity: usize) -> Self {
        Self::with_progress(capacity, Arc::new(CaptureProgress::default()))
    }

    fn with_progress(capacity: usize, progress: Arc<CaptureProgress>) -> Self {
        Self {
            // 只预留容量，不把所有页面立刻写零：10 分钟上限不再等于启动就
            // 提交 115MB 物理内存，实际用量跟录音长度走。
            data: UnsafeCell::new(Vec::with_capacity(capacity.max(1))),
            len: AtomicUsize::new(0),
            clipped: AtomicU32::new(0),
            dropped: AtomicUsize::new(0),
            progress: Some(progress),
        }
    }

    /// 追加 `count` 个单声道采样；`next` 每调一次产出一个采样。
    ///
    /// `count` 超出容量时仍然把 `next` 调满，保证闭包里的帧游标和输入帧数
    /// 对齐——否则溢出一次之后后面全是错位的声道。
    fn write(&self, count: usize, mut next: impl FnMut() -> f32) {
        let start = self.len.load(Ordering::Relaxed);
        let capacity = unsafe { (&*self.data.get()).capacity() };
        let room = capacity.saturating_sub(start);
        let n = room.min(count);
        let mut clipped = 0u32;
        if n > 0 {
            // SAFETY: 单生产者；[start, start+n) 在容量内，且这段还没被发布。
            unsafe {
                let buf = &mut *self.data.get();
                let dst = buf.as_mut_ptr().add(start);
                for i in 0..n {
                    let sample = next();
                    if sample.abs() >= 1.0 {
                        clipped += 1;
                    }
                    *dst.add(i) = sample;
                }
            }
        }
        for _ in n..count {
            let _ = next();
        }
        if clipped > 0 {
            self.clipped.fetch_add(clipped, Ordering::Relaxed);
        }
        if count > n {
            self.dropped.fetch_add(count - n, Ordering::Relaxed);
        }
        // SAFETY: 上面已经在 [start, start+n) 初始化了 n 个 f32；
        // set_len 只扩展长度，不触碰容量。
        unsafe { (&mut *self.data.get()).set_len(start + n) };
        self.len.store(start + n, Ordering::Release);
        if let Some(progress) = &self.progress {
            // SAFETY: 只读已发布的 [0, start+n)，没有别的写者。
            let data = unsafe { &*self.data.get() };
            let peak = data[start..start + n]
                .iter()
                .fold(0.0f32, |acc, sample| acc.max(sample.abs()));
            progress.update(peak, start + n, self.clipped.load(Ordering::Relaxed));
        }
    }
}

fn build_input<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    sink: Arc<Sink>,
    error: Arc<Mutex<Option<String>>>,
    xruns: Arc<AtomicU32>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Copy,
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            *config,
            move |data: &[T], _| {
                let frames = data.len() / channels;
                if frames == 0 {
                    return;
                }
                let mut frame = 0usize;
                sink.write(frames, || {
                    let mut sum = 0.0f32;
                    for ch in 0..channels {
                        sum += f32::from_sample(data[frame * channels + ch]);
                    }
                    frame += 1;
                    sum / channels as f32
                });
            },
            move |err| {
                // WASAPI 共享模式下的 xrun 是常态，回调还在送数据就别停录音。
                // 只有设备丢失这类错误才记进 fatal 槽位。
                if matches!(
                    err.kind(),
                    cpal::ErrorKind::Xrun
                        | cpal::ErrorKind::DeviceChanged
                        | cpal::ErrorKind::RealtimeDenied
                ) {
                    xruns.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                if let Ok(mut slot) = error.lock()
                    && slot.is_none()
                {
                    *slot = Some(err.to_string());
                }
            },
            None,
        )
        .map_err(|err| format!("创建输入流失败：{err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sink_writes_and_reports_overflow() {
        let sink = Sink::new(4);
        let mut value = 0.0;
        sink.write(6, || {
            value += 1.0;
            value
        });
        assert_eq!(sink.len.load(Ordering::Acquire), 4);
        assert_eq!(sink.dropped.load(Ordering::Acquire), 2);
        // 溢出时也要把闭包消费完，保证声道游标不错位。
        assert_eq!(value, 6.0);
        let data = unsafe { &*sink.data.get() };
        assert_eq!(&data[..4], &[1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn sink_counts_clipped_samples() {
        let sink = Sink::new(8);
        let values = [0.5, -1.0, 1.0, 0.0];
        let mut index = 0;
        sink.write(values.len(), || {
            let sample = values[index];
            index += 1;
            sample
        });
        assert_eq!(sink.clipped.load(Ordering::Acquire), 2);
    }
}
