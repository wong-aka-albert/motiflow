//! 输入设备录音（实验工具用）。
//!
//! 目标不是低延迟监听，而是「把麦克风抓成一段单声道 PCM，交给识别工具」。
//! 音频回调仍然遵守实时规则：只写预分配缓冲，不分配、不加锁、不打印。
//!
//! 和播放路径的区别只在收尾：录满目标时长后主动 `pause` 并销毁流，
//! 控制线程才去读缓冲——所以缓冲里的数据在读取时已经不会再被写入。

use std::cell::UnsafeCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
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

/// 一段已经写进 WAV 的录音元数据。采集期间 PCM 不在内存里堆积。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedTake {
    pub frames: u64,
    pub sample_rate: u32,
    pub clipped: u32,
    pub dropped: u64,
    pub xruns: u32,
    pub warning: Option<String>,
}

/// 单生产者/单消费者的定长采样环。音频回调 push，写盘线程 pop。
///
/// 写入端只在回调里写自己独占的槽位；容量按 2 秒预留，写盘线程跟不上时
/// 丢新样本并计数，绝不阻塞实时线程。
pub(crate) struct SampleRing {
    data: UnsafeCell<Box<[f32]>>,
    read: AtomicUsize,
    write: AtomicUsize,
    dropped: AtomicUsize,
    pushed: AtomicU64,
}

// SAFETY: `read`/`write` 的 Acquire/Release 保证生产者和消费者不会同时写
// 同一个槽位；数据本身只由生产者写、消费者读。
unsafe impl Sync for SampleRing {}

impl SampleRing {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            data: UnsafeCell::new(vec![0.0; capacity.max(1)].into()),
            read: AtomicUsize::new(0),
            write: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
            pushed: AtomicU64::new(0),
        }
    }

    pub(crate) fn push(&self, sample: f32) {
        self.push_slice(&[sample]);
    }

    pub(crate) fn push_slice(&self, samples: &[f32]) {
        let len = unsafe { (&*self.data.get()).len() };
        let write = self.write.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Acquire);
        let free = len.saturating_sub(write.saturating_sub(read));
        let n = free.min(samples.len());
        if n > 0 {
            // SAFETY: 生产者在 `[write, write+n)` 有独占写权，消费者最多读到 read。
            let data = unsafe { &mut *self.data.get() };
            for (i, sample) in samples[..n].iter().enumerate() {
                data[(write + i) % len] = *sample;
            }
            self.write.store(write + n, Ordering::Release);
        }
        if n < samples.len() {
            self.dropped.fetch_add(samples.len() - n, Ordering::Relaxed);
        }
        self.pushed
            .fetch_add(samples.len() as u64, Ordering::Relaxed);
    }

    pub(crate) fn pop_into(&self, out: &mut [f32]) -> usize {
        let read = self.read.load(Ordering::Relaxed);
        let write = self.write.load(Ordering::Acquire);
        let len = unsafe { (&*self.data.get()).len() };
        let n = out.len().min(write.saturating_sub(read));
        if n > 0 {
            // SAFETY: 消费者独占 [read, read+n)，生产者不会覆盖未消费槽位。
            let data = unsafe { &*self.data.get() };
            for (i, slot) in out[..n].iter_mut().enumerate() {
                *slot = data[(read + i) % len];
            }
            self.read.store(read + n, Ordering::Release);
        }
        n
    }

    pub(crate) fn empty(&self) -> bool {
        self.read.load(Ordering::Acquire) >= self.write.load(Ordering::Acquire)
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed) as u64
    }

    pub(crate) fn pushed(&self) -> u64 {
        self.pushed.load(Ordering::Relaxed)
    }
}

struct WriterStats {
    frames: u64,
    clipped: u32,
}

/// 起一个写盘线程：从环里取 PCM，应用延迟补偿/最大帧数，写 PCM24 WAV。
/// 返回的 `done` 由生产者收尾时置位；线程把环里剩的数据写完后 finish。
fn spawn_wave_writer(
    path: PathBuf,
    sample_rate: u32,
    ring: Arc<SampleRing>,
    done: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
    offset_ms: i32,
    max_frames: Option<u64>,
) -> std::io::Result<std::thread::JoinHandle<Result<WriterStats, String>>> {
    std::thread::Builder::new()
        .name("motiflow-wave-writer".to_owned())
        .spawn(move || {
            let mut writer = Pcm24Writer::create(&path, 1, sample_rate)?;
            let frames_per_ms = f64::from(sample_rate) / 1000.0;
            let offset_frames = (f64::from(offset_ms.abs()) * frames_per_ms)
                .round()
                .max(0.0) as u64;
            let mut trim = if offset_ms > 0 { offset_frames } else { 0 };
            let mut pad = if offset_ms < 0 { offset_frames } else { 0 };
            let mut frames = 0u64;
            let mut clipped = 0u32;
            let mut buf = [0.0f32; 4096];
            let write = |samples: &[f32],
                         writer: &mut Pcm24Writer,
                         frames: &mut u64,
                         clipped: &mut u32|
             -> Result<(), String> {
                if samples.is_empty() {
                    return Ok(());
                }
                writer.write(samples)?;
                *frames += samples.len() as u64;
                let mut block_peak = 0.0f32;
                for sample in samples {
                    if sample.abs() >= 1.0 {
                        *clipped += 1;
                    }
                    block_peak = block_peak.max(sample.abs());
                }
                // 进度里的是**本块**峰值；实时波形不能拿整段累计最大值。
                progress.update(block_peak, *frames as usize, *clipped);
                Ok(())
            };
            // 负补偿：先补静音，保证片段内容整体后移。
            while pad > 0 {
                let n = (pad.min(buf.len() as u64)) as usize;
                write(&buf[..n], &mut writer, &mut frames, &mut clipped)?;
                pad -= n as u64;
            }
            loop {
                let n = ring.pop_into(&mut buf);
                if n > 0 {
                    let mut start = 0usize;
                    if trim > 0 {
                        start = (trim as usize).min(n);
                        trim -= start as u64;
                    }
                    let mut end = n;
                    if let Some(max) = max_frames {
                        if frames >= max {
                            end = start;
                        } else {
                            end = end.min(start + (max - frames).min(usize::MAX as u64) as usize);
                        }
                    }
                    if end > start {
                        write(&buf[start..end], &mut writer, &mut frames, &mut clipped)?;
                    }
                } else if done.load(Ordering::Acquire) && ring.empty() {
                    break;
                } else {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            writer.finish()?;
            if frames == 0 {
                let _ = std::fs::remove_file(&path);
                return Err("没有捕获到音频（延迟补偿把录音裁空，或输入设备没有信号）".to_owned());
            }
            Ok(WriterStats { frames, clipped })
        })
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
    record_loopback_with_stop(
        seconds,
        Arc::new(AtomicBool::new(false)),
        Arc::new(CaptureProgress::default()),
    )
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
    record_seconds_with_stop(
        device_index,
        seconds,
        Arc::new(AtomicBool::new(false)),
        Arc::new(CaptureProgress::default()),
    )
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

/// 从输入设备录音，边采边把 PCM 写进 WAV；内存只保留一个 2 秒的环。
///
/// 参数语义与 [`record_seconds_with_stop`] 相同，另加：
/// - `offset_ms`：正数丢开头，负数补静音；
/// - `max_frames`：写盘上限（给「后面已有片段」留空位）。
pub fn record_seconds_to_wav(
    device_index: Option<usize>,
    max_seconds: f32,
    stop: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
    path: &std::path::Path,
    offset_ms: i32,
    max_frames: Option<u64>,
) -> Result<RecordedTake, String> {
    if !max_seconds.is_finite() || max_seconds <= 0.0 {
        return Err("录音时长必须是正数".to_owned());
    }
    if max_seconds > 600.0 {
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
    let target_frames = (f64::from(max_seconds) * f64::from(sample_rate)).round() as u64;
    if target_frames == 0 {
        return Err("采样率是 0，录不了".to_owned());
    }

    let ring = Arc::new(SampleRing::new((sample_rate as usize * 2).max(4_096)));
    let done = Arc::new(AtomicBool::new(false));
    let writer = spawn_wave_writer(
        path.to_path_buf(),
        sample_rate,
        Arc::clone(&ring),
        Arc::clone(&done),
        Arc::clone(&progress),
        offset_ms,
        max_frames,
    )
    .map_err(|err| format!("启动写盘线程失败：{err}"))?;
    let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let xruns = Arc::new(AtomicU32::new(0));
    let stream = {
        let ring = Arc::clone(&ring);
        let error = Arc::clone(&error);
        let xruns = Arc::clone(&xruns);
        match format {
            SampleFormat::F32 => {
                build_input_ring::<f32>(&device, &config, channels, ring, error, xruns)
            }
            SampleFormat::F64 => {
                build_input_ring::<f64>(&device, &config, channels, ring, error, xruns)
            }
            SampleFormat::I8 => {
                build_input_ring::<i8>(&device, &config, channels, ring, error, xruns)
            }
            SampleFormat::I16 => {
                build_input_ring::<i16>(&device, &config, channels, ring, error, xruns)
            }
            SampleFormat::I32 => {
                build_input_ring::<i32>(&device, &config, channels, ring, error, xruns)
            }
            SampleFormat::I64 => {
                build_input_ring::<i64>(&device, &config, channels, ring, error, xruns)
            }
            SampleFormat::U8 => {
                build_input_ring::<u8>(&device, &config, channels, ring, error, xruns)
            }
            SampleFormat::U16 => {
                build_input_ring::<u16>(&device, &config, channels, ring, error, xruns)
            }
            SampleFormat::U32 => {
                build_input_ring::<u32>(&device, &config, channels, ring, error, xruns)
            }
            SampleFormat::U64 => {
                build_input_ring::<u64>(&device, &config, channels, ring, error, xruns)
            }
            other => Err(format!("输入设备用了暂不支持的采样格式 {other:?}")),
        }
    };
    let stream = match stream {
        Ok(stream) => stream,
        Err(err) => {
            done.store(true, Ordering::Release);
            let _ = writer.join();
            return Err(err);
        }
    };
    if let Err(err) = stream.play() {
        done.store(true, Ordering::Release);
        let _ = writer.join();
        let _ = std::fs::remove_file(path);
        return Err(format!("启动输入流失败：{err}"));
    }

    let started = Instant::now();
    let deadline = Duration::from_secs_f64(f64::from(max_seconds));
    let hard_stop = deadline + Duration::from_secs(2);
    loop {
        if let Some(err) = error
            .lock()
            .map_err(|_| "输入流错误锁中毒".to_owned())?
            .clone()
        {
            if ring.pushed() == 0 {
                let _ = stream.pause();
                done.store(true, Ordering::Release);
                let _ = writer.join();
                let _ = std::fs::remove_file(path);
                return Err(format!("输入流中断：{err}"));
            }
            break;
        }
        if stop.load(Ordering::Relaxed)
            || progress.frames() as u64 >= target_frames
            || started.elapsed() >= hard_stop
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = stream.pause();
    drop(stream);
    done.store(true, Ordering::Release);
    let stats = writer
        .join()
        .map_err(|_| "写盘线程崩了".to_owned())?
        .map_err(|err| format!("保存录音失败：{err}"))?;
    let warning = error.lock().ok().and_then(|slot| slot.clone());
    let xrun_count = xruns.load(Ordering::Relaxed);
    let stopped = stop.load(Ordering::Relaxed);
    if !stopped && stats.frames < target_frames / 2 {
        return Err(format!(
            "只录到 {:.2}/{:.2} 秒{}{}",
            stats.frames as f64 / f64::from(sample_rate),
            max_seconds,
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
    Ok(RecordedTake {
        frames: stats.frames,
        sample_rate,
        clipped: stats.clipped,
        dropped: ring.dropped(),
        xruns: xrun_count,
        warning,
    })
}

/// 系统内录流式写 WAV。和 [`record_seconds_to_wav`] 的区别只是 PCM 来源。
pub fn record_loopback_to_wav(
    max_seconds: f32,
    stop: Arc<AtomicBool>,
    progress: Arc<CaptureProgress>,
    path: &std::path::Path,
    offset_ms: i32,
    max_frames: Option<u64>,
) -> Result<RecordedTake, String> {
    if !max_seconds.is_finite() || max_seconds <= 0.0 {
        return Err("录音时长必须是正数".to_owned());
    }
    if max_seconds > 600.0 {
        return Err("单次录音上限 10 分钟".to_owned());
    }
    #[cfg(windows)]
    {
        let sample_rate = loopback::sample_rate()?;
        let ring = Arc::new(SampleRing::new((sample_rate as usize * 2).max(4_096)));
        let done = Arc::new(AtomicBool::new(false));
        let writer = spawn_wave_writer(
            path.to_path_buf(),
            sample_rate,
            Arc::clone(&ring),
            Arc::clone(&done),
            Arc::clone(&progress),
            offset_ms,
            max_frames,
        )
        .map_err(|err| format!("启动写盘线程失败：{err}"))?;
        let recorded = loopback::record_ring(max_seconds, Arc::clone(&stop), &ring);
        done.store(true, Ordering::Release);
        let stats = match writer.join() {
            Ok(Ok(stats)) => stats,
            Ok(Err(err)) => {
                let _ = std::fs::remove_file(path);
                return Err(format!("保存录音失败：{err}"));
            }
            Err(_) => {
                let _ = std::fs::remove_file(path);
                return Err("写盘线程崩了".to_owned());
            }
        };
        if let Err(err) = recorded {
            let _ = std::fs::remove_file(path);
            return Err(err);
        }
        let target_frames = (f64::from(max_seconds) * f64::from(sample_rate)).round() as u64;
        if !stop.load(Ordering::Relaxed) && stats.frames < target_frames / 2 {
            return Err(format!(
                "只捕获到 {:.2}/{:.2} 秒系统声音，检查是否刚切了输出设备",
                stats.frames as f64 / f64::from(sample_rate),
                max_seconds
            ));
        }
        Ok(RecordedTake {
            frames: stats.frames,
            sample_rate,
            clipped: stats.clipped,
            dropped: ring.dropped(),
            xruns: 0,
            warning: (stats.frames < target_frames).then(|| {
                format!(
                    "只捕获到 {:.2} 秒",
                    stats.frames as f64 / f64::from(sample_rate)
                )
            }),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (stop, progress, path, offset_ms, max_frames);
        Err("内录目前只支持 Windows（WASAPI loopback）".to_owned())
    }
}

fn build_input_ring<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    ring: Arc<SampleRing>,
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
                for frame in 0..frames {
                    let mut sum = 0.0f32;
                    for ch in 0..channels {
                        sum += f32::from_sample(data[frame * channels + ch]);
                    }
                    ring.push(sum / channels as f32);
                }
            },
            move |err| {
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
    fn streaming_writer_drains_ring_and_applies_offset() {
        let dir = std::env::temp_dir().join(format!(
            "motiflow-stream-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("take.wav");
        let ring = Arc::new(SampleRing::new(256));
        let done = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(CaptureProgress::default());
        let join = spawn_wave_writer(
            path.clone(),
            1_000,
            Arc::clone(&ring),
            Arc::clone(&done),
            progress,
            10, // 正补偿：丢掉开头 10ms
            None,
        )
        .unwrap();
        ring.push_slice(&(0..100).map(|i| i as f32 / 1000.0).collect::<Vec<_>>());
        done.store(true, Ordering::Release);
        let stats = join.join().unwrap().unwrap();
        assert_eq!(stats.frames, 90);
        let decoded = crate::wav::read(&path).unwrap();
        assert_eq!(decoded.frames(), 90);
        assert!((decoded.samples[0] - 0.010).abs() < 0.001);

        // 负补偿：开头补 10ms 静音，原内容整体后移。
        let padded_path = dir.join("padded.wav");
        let ring = Arc::new(SampleRing::new(256));
        ring.push_slice(&[0.5f32; 20]);
        let done = Arc::new(AtomicBool::new(true));
        let join = spawn_wave_writer(
            padded_path.clone(),
            1_000,
            ring,
            done,
            Arc::new(CaptureProgress::default()),
            -10,
            None,
        )
        .unwrap();
        let stats = join.join().unwrap().unwrap();
        assert_eq!(stats.frames, 30);
        let decoded = crate::wav::read(&padded_path).unwrap();
        assert_eq!(decoded.frames(), 30);
        assert!(decoded.samples[..10].iter().all(|s| *s == 0.0));
        assert!((decoded.samples[10] - 0.5).abs() < 0.001);
        let _ = std::fs::remove_dir_all(&dir);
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
