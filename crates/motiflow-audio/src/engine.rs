//! 实时音频引擎。
//!
//! 线程模型（整个项目的命脉，动这里之前先想清楚）：
//!
//! ```text
//!   UI 线程 ── play/pause/seek 原子量 + 预加载好的 SfizzSynth ──▶ 音频线程
//!          ◀──────── 播放头 / 电平 / 声部数（原子量） ──────────
//! ```
//!
//! - 播放头**由音频线程拥有**。UI 只读，绝不驱动。
//! - SFZ 加载在控制线程完成，加载好的 `SfizzSynth` 整体移交给音频线程。
//! - 音频回调里不做分配、不加锁、不打印、不 panic。
//! - 每个渲染段不跨循环终点；回绕时 `all_sound_off()` 并重置事件游标。

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use motiflow_core::project::{Instrument, Project, TrackId};
use motiflow_core::schedule::{EventKind, flatten_track};
use motiflow_core::time::{MeterMap, TempoMap, Tick, TimeSignature};
use motiflow_sfizz::{SfizzLibrary, SfizzSynth};

use crate::audition::{Auditions, HeldKeys, SLOTS as AUDITION_SLOTS};
use crate::limiter::Limiter;
use crate::live::{LiveEvent, LiveEventKind, LiveReceiver, LiveSender};
use crate::metronome::Metronome;
use crate::record::{RecordReceiver, RecordSender, RecordedEvent};
use crate::timeline::{Segment, TrackTimeline, Transport};

/// sfizz 预分配块大小。cpal 回调再大也会被切成这个尺寸。
const MAX_BLOCK: usize = 512;
/// 主输出增益的默认值（线性，0.8 ≈ -1.9 dB）。
///
/// 这不是「安全余量」的魔法数：它只是主推子的初始位置，用户可以在设置/状态栏里改，
/// 削顶由限幅器和过载灯负责。
pub const DEFAULT_MASTER_GAIN: f32 = 0.8;
/// 原子量发布间隔（frame）。UI 每帧读取，不需要每个采样都写。
const PUBLISH_EVERY: u64 = 512;

/// 一个可选的输出设备。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDeviceInfo {
    pub index: usize,
    pub name: String,
    pub is_default: bool,
}

/// 创建引擎时的设备/流配置。默认值会选系统默认输出。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineOptions {
    /// `output_devices()` 返回的下标；`None` 用系统默认设备。
    pub device_index: Option<usize>,
    /// 覆盖默认采样率；设备不支持时返回错误。
    pub sample_rate: Option<u32>,
    /// 固定缓冲帧数；`None` 用后端默认值。
    pub buffer_size: Option<u32>,
}

/// 轨道音源在运行时的实际状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceStatus {
    Sfizz {
        regions: i32,
    },
    /// 轨道还没挂音源。
    Unloaded,
    /// SFZ 找不到/DLL 加载失败等。轨道保留在工程里，但不发声。
    Offline {
        error: String,
    },
}

/// 控制线程可读的轨道状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackStatus {
    pub id: TrackId,
    pub name: String,
    pub instrument: String,
    pub audible: bool,
    pub source: SourceStatus,
}

/// 不经过声卡的离线渲染结果。用于自动验证、CI 和排掉设备问题。
#[derive(Clone, Debug)]
pub struct OfflineRender {
    pub sample_rate: u32,
    pub frames: usize,
    pub peak: f32,
    pub rms: f32,
    pub statuses: Vec<TrackStatus>,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

#[derive(Debug)]
pub enum EngineError {
    NoOutputDevice,
    DeviceNotFound {
        index: usize,
        count: usize,
    },
    UnsupportedConfig(String),
    UnsupportedSampleFormat(cpal::SampleFormat),
    EmptyProject,
    Audio {
        context: &'static str,
        source: cpal::Error,
    },
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoOutputDevice => write!(f, "找不到音频输出设备"),
            Self::DeviceNotFound { index, count } => {
                write!(f, "输出设备下标 {index} 不存在（共 {count} 个设备）")
            }
            Self::UnsupportedConfig(msg) => write!(f, "不支持的音频配置: {msg}"),
            Self::UnsupportedSampleFormat(format) => {
                write!(f, "暂不支持的采样格式: {format}")
            }
            Self::EmptyProject => write!(f, "工程长度必须大于 0"),
            Self::Audio { context, source } => write!(f, "{context}: {source}"),
        }
    }
}

impl std::error::Error for EngineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Audio { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// CPAL 流错误回调到控制线程的通知。这里不是音频渲染回调：只保存第一条
/// 尚未处理的错误并唤醒控制线程，不在回调里重建设备或加载音源。
#[derive(Default)]
struct StreamErrorState {
    error: Mutex<Option<String>>,
    wakeup: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl StreamErrorState {
    fn report(&self, error: String) {
        {
            let Ok(mut slot) = self.error.lock() else {
                return;
            };
            if slot.is_some() {
                // 设备断开后常常紧跟一串 underrun；保留根因，恢复前不反复唤醒。
                return;
            }
            *slot = Some(error);
        }
        let wakeup = self
            .wakeup
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().cloned());
        if let Some(wakeup) = wakeup {
            wakeup();
        }
    }

    fn set_wakeup(&self, wakeup: impl Fn() + Send + Sync + 'static) {
        let wakeup: Arc<dyn Fn() + Send + Sync> = Arc::new(wakeup);
        {
            let Ok(mut slot) = self.wakeup.lock() else {
                return;
            };
            *slot = Some(Arc::clone(&wakeup));
        }
        // stream.play() 到 App 注册唤醒器之间有一个很短的真实竞态窗口；
        // 如果错误已经先到，注册本身就要补一次唤醒，不能等下一条错误。
        let pending = self.error.lock().ok().is_some_and(|slot| slot.is_some());
        if pending {
            wakeup();
        }
    }

    fn take(&self) -> Option<String> {
        self.error.lock().ok()?.take()
    }
}

/// 音频线程与 UI 线程之间唯一的共享面。
struct Shared {
    playing: AtomicBool,
    /// 播放头，单位 tick × 1000。原子只能存整数，避免浮点原子。
    pos_milli: AtomicU64,
    /// seek 目标，单位 tick × 1000。
    seek_milli: AtomicU64,
    seek_pending: AtomicBool,
    /// true = 折回循环区间；false = 直接 clamp 到工程范围（用于“跳到结尾”）。
    seek_wrap: AtomicBool,
    /// 最近一段的平均绝对幅度 × 1e6。
    level_micros: AtomicU64,
    /// 主输出峰值（左右各一），f32 以位模式存进原子量。
    ///
    /// 和 `level_micros` 的区别：那个是整段平均（用来画"快慢摇"的表），
    /// 这个是**峰值**（用来画表头，宁可短促也不能漏掉瞬态）。
    master_peak_l: AtomicU32,
    master_peak_r: AtomicU32,
    /// 每轨 post-fader 峰值，顺序与 `Project::tracks` 一致。
    /// 空向量表示这是离线渲染/测试，不做电平统计。
    track_peak: Vec<AtomicU32>,
    /// 所有轨道活跃声部数之和。
    voices: AtomicU32,
    /// 节拍器开关。
    metronome: AtomicBool,
    /// 节拍器音量（f32 的位模式）。和增益一样，UI 每帧写、音频线程每块读。
    metro_gain: AtomicU32,
    /// 循环开关，以及等待音频线程应用的一次变更。
    loop_enabled: AtomicBool,
    loop_pending: AtomicBool,
    /// 循环区间，单位 tick × 1000；`loop_start == loop_end` 表示没有循环。
    ///
    /// 两个值分开存，靠 `loop_range_pending` 的 Release/Acquire 保证成对可见：
    /// 音频线程看到 pending 时，两次 store 一定已经完成，不会读到「新起点 + 旧终点」。
    loop_start_milli: AtomicU64,
    loop_end_milli: AtomicU64,
    loop_range_pending: AtomicBool,
    /// 每轨的运行时 mute/solo 开关，顺序与 `Project::tracks` 一致。
    /// 空向量表示这是离线渲染/测试，直接使用工程里的初始 audible。
    track_muted: Vec<AtomicBool>,
    track_solo: Vec<AtomicBool>,
    /// 每轨运行时增益，已经按「音量 × 声像 × gain」展开成左右两路。
    /// f32 以位模式存进原子量；空向量表示沿用构造时的增益。
    track_gain_l: Vec<AtomicU32>,
    track_gain_r: Vec<AtomicU32>,
    /// 切轨时必须可靠送达的实时 Note Off：每轨 128 键，两个字各管 64 键。
    /// 重复松同一键只会合并置位，不占普通事件队列，也不会误伤其它轨道。
    track_note_off: Vec<[AtomicU64; 2]>,
    /// 当前监听轨（实时演奏落点），存 `TrackId + 1`，0 表示没有。
    monitor_track: AtomicU64,
    /// 当前录音目标轨，存 `TrackId + 1`，0 表示未录音。
    record_track: AtomicU64,
    /// 暂停时要求音频线程立即 all_sound_off，连释放尾巴也不要继续。
    silence_pending: AtomicBool,
    /// 主输出增益（线性），f32 以位模式存进原子量。
    master_gain: AtomicU32,
    /// 主总线限幅开关。
    limiter_on: AtomicBool,
    /// 自上次发布以来限幅器最多压了多少 dB（≤ 0，0 = 没压）。
    limiter_gr_db: AtomicU32,
    /// 拍号点表：与速度表相同，UI 预分配 Arc，音频线程只按 generation 换取一次。
    meter_map: Mutex<Option<Arc<MeterMap>>>,
    meter_map_gen: AtomicU64,
    /// 音频线程换下来的旧拍号表，由控制线程下一次换表时释放。
    meter_retired: Mutex<Option<Arc<MeterMap>>>,
    /// 速度点表：UI 换 `Arc`，音频线程只在 generation 变化时取一次。
    tempo_map: Mutex<Option<Arc<TempoMap>>>,
    tempo_map_gen: AtomicU64,
    /// 音频线程换下来的旧速度表：不能在本线程 drop（会释放 Vec），
    /// 先放这里，由 UI 线程下一次 `set_tempo_map` 时释放。
    tempo_retired: Mutex<Option<Arc<TempoMap>>>,
}

impl Default for Shared {
    /// 手写而不是 derive：主输出增益的默认值不是 0（0 会静音），
    /// `AtomicU32::new(0.0.to_bits())` 恰恰是 0。
    fn default() -> Self {
        Self {
            playing: AtomicBool::new(false),
            pos_milli: AtomicU64::new(0),
            seek_milli: AtomicU64::new(0),
            seek_pending: AtomicBool::new(false),
            seek_wrap: AtomicBool::new(false),
            level_micros: AtomicU64::new(0),
            master_peak_l: AtomicU32::new(0),
            master_peak_r: AtomicU32::new(0),
            track_peak: Vec::new(),
            voices: AtomicU32::new(0),
            metronome: AtomicBool::new(false),
            metro_gain: AtomicU32::new(0.5f32.to_bits()),
            loop_enabled: AtomicBool::new(false),
            loop_pending: AtomicBool::new(false),
            loop_start_milli: AtomicU64::new(0),
            loop_end_milli: AtomicU64::new(0),
            loop_range_pending: AtomicBool::new(false),
            track_muted: Vec::new(),
            track_solo: Vec::new(),
            track_gain_l: Vec::new(),
            track_gain_r: Vec::new(),
            track_note_off: Vec::new(),
            monitor_track: AtomicU64::new(0),
            record_track: AtomicU64::new(0),
            silence_pending: AtomicBool::new(false),
            master_gain: AtomicU32::new(DEFAULT_MASTER_GAIN.to_bits()),
            limiter_on: AtomicBool::new(false),
            limiter_gr_db: AtomicU32::new(0.0f32.to_bits()),
            meter_map: Mutex::new(None),
            meter_map_gen: AtomicU64::new(0),
            meter_retired: Mutex::new(None),
            tempo_map: Mutex::new(None),
            tempo_map_gen: AtomicU64::new(0),
            tempo_retired: Mutex::new(None),
        }
    }
}

impl Shared {
    fn configure_tracks(
        &mut self,
        tracks: &[motiflow_core::project::Track],
        gains: &InstrumentGains,
    ) {
        self.track_muted = tracks
            .iter()
            .map(|track| AtomicBool::new(track.muted))
            .collect();
        self.track_solo = tracks
            .iter()
            .map(|track| AtomicBool::new(track.solo))
            .collect();
        self.track_gain_l = tracks
            .iter()
            .map(|track| {
                AtomicU32::new(
                    track_gains(track.volume, gains.for_track(track), track.pan)
                        .0
                        .to_bits(),
                )
            })
            .collect();
        self.track_gain_r = tracks
            .iter()
            .map(|track| {
                AtomicU32::new(
                    track_gains(track.volume, gains.for_track(track), track.pan)
                        .1
                        .to_bits(),
                )
            })
            .collect();
        self.track_peak = tracks.iter().map(|_| AtomicU32::new(0)).collect();
        self.track_note_off = tracks
            .iter()
            .map(|_| std::array::from_fn(|_| AtomicU64::new(0)))
            .collect();
    }
}

/// 音源校准增益表：`.sfz` 路径 → 线性增益。
///
/// 增益是**音源**的属性，不存进工程（`Track` 里没有这个字段）：引擎每次建轨时按
/// 路径查表。表由 UI 层从登记表 `instruments.json` 生成，音频层不认识 UI。
#[derive(Clone, Debug, Default)]
pub struct InstrumentGains {
    map: std::collections::HashMap<std::path::PathBuf, f32>,
}

impl InstrumentGains {
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个音源的校准增益（线性，1.0 = 0 dB）。坏值忽略。
    pub fn insert(&mut self, path: impl Into<std::path::PathBuf>, gain: f32) {
        let gain = if gain.is_finite() && gain > 0.0 {
            gain
        } else {
            1.0
        };
        self.map.insert(path.into(), gain);
    }

    /// 某条轨道的音源增益：认 `.sfz` 路径，没登记/没音源都按 1.0。
    pub fn for_track(&self, track: &motiflow_core::project::Track) -> f32 {
        match &track.instrument {
            Instrument::Sfizz { sfz_path } => self.map.get(sfz_path).copied().unwrap_or(1.0),
            Instrument::Unloaded => 1.0,
        }
    }
}

/// 一个轨道在音频线程里的节点。
struct TrackNode {
    id: TrackId,
    timeline: TrackTimeline,
    source: Source,
    scratch_l: Vec<f32>,
    scratch_r: Vec<f32>,
    gain_l: f32,
    gain_r: f32,
    audible: bool,
    /// 自上次 publish 以来本轨的 post-fader 峰值。
    peak: f32,
}

enum Source {
    Sfizz(SfizzSynth),
    /// 轨道还没挂音源：不发声，但事件照常消费。
    Unloaded,
    Offline,
}

impl Source {
    fn is_stereo(&self) -> bool {
        matches!(self, Self::Sfizz(_))
    }

    fn active_voices(&self) -> u32 {
        match self {
            Self::Sfizz(synth) => synth.active_voices().max(0) as u32,
            Self::Unloaded | Self::Offline => 0,
        }
    }

    fn all_sound_off(&mut self) {
        match self {
            Self::Sfizz(synth) => synth.all_sound_off(),
            Self::Unloaded | Self::Offline => {}
        }
    }

    fn note_on(&mut self, offset: u32, key: u8, velocity: u8) {
        match self {
            Self::Sfizz(synth) => synth.note_on(offset, key, velocity),
            Self::Unloaded | Self::Offline => {}
        }
    }

    fn note_off(&mut self, offset: u32, key: u8) {
        match self {
            Self::Sfizz(synth) => synth.note_off(offset, key, 0),
            Self::Unloaded | Self::Offline => {}
        }
    }

    fn control_change(&mut self, offset: u32, controller: u8, value: u8) {
        if let Self::Sfizz(synth) = self {
            synth.cc(offset, controller, value);
        }
    }
}

impl TrackNode {
    fn new(
        id: TrackId,
        timeline: TrackTimeline,
        source: Source,
        volume: f32,
        gain: f32,
        pan: f32,
        audible: bool,
    ) -> Self {
        let (gain_l, gain_r) = track_gains(volume, gain, pan);
        Self {
            id,
            timeline,
            source,
            scratch_l: vec![0.0; MAX_BLOCK],
            scratch_r: vec![0.0; MAX_BLOCK],
            gain_l,
            gain_r,
            audible,
            peak: 0.0,
        }
    }

    fn reset(&mut self, at_tick: f64) {
        self.timeline.reset(at_tick);
    }

    fn all_sound_off(&mut self) {
        self.source.all_sound_off();
    }

    fn active_voices(&self) -> u32 {
        self.source.active_voices()
    }

    /// 处理一个不跨循环边界的段，结果写入 scratch。
    fn render_segment(&mut self, segment: Segment, ticks_per_sample: f64) {
        let frames = segment.frames as usize;
        if frames == 0 {
            return;
        }
        debug_assert!(frames <= MAX_BLOCK);
        let Self {
            timeline,
            source,
            scratch_l,
            scratch_r,
            ..
        } = self;

        match source {
            Source::Sfizz(synth) => {
                timeline.for_each_in_segment(
                    segment.start_tick,
                    segment.frames,
                    ticks_per_sample,
                    |event, offset| match event.kind {
                        EventKind::NoteOn => {
                            synth.note_on(offset, event.key, event.velocity);
                        }
                        EventKind::NoteOff => {
                            synth.note_off(offset, event.key, 0);
                        }
                    },
                );
                if synth
                    .render(&mut scratch_l[..frames], &mut scratch_r[..frames])
                    .is_err()
                {
                    scratch_l[..frames].fill(0.0);
                    scratch_r[..frames].fill(0.0);
                }
            }
            Source::Unloaded => {
                // 没挂音源的轨道：事件照常消费（否则播放头/调度会错位），但不发声。
                timeline.skip_segment(segment.start_tick, segment.frames, ticks_per_sample);
                scratch_l[..frames].fill(0.0);
                scratch_r[..frames].fill(0.0);
            }
            Source::Offline => {
                timeline.skip_segment(segment.start_tick, segment.frames, ticks_per_sample);
                scratch_l[..frames].fill(0.0);
                scratch_r[..frames].fill(0.0);
            }
        }
    }

    /// 暂停时只渲染释放尾巴，不推进事件。
    fn render_tail(&mut self, frames: usize) {
        debug_assert!(frames <= MAX_BLOCK);
        match &mut self.source {
            Source::Sfizz(synth) => {
                if synth
                    .render(&mut self.scratch_l[..frames], &mut self.scratch_r[..frames])
                    .is_err()
                {
                    self.scratch_l[..frames].fill(0.0);
                    self.scratch_r[..frames].fill(0.0);
                }
            }
            Source::Unloaded | Source::Offline => {
                self.scratch_l[..frames].fill(0.0);
                self.scratch_r[..frames].fill(0.0);
            }
        }
    }

    fn mix_into(&mut self, out_l: &mut [f32], out_r: &mut [f32], frames: usize) {
        if !self.audible {
            return;
        }
        if self.source.is_stereo() {
            for i in 0..frames {
                let l = self.scratch_l[i] * self.gain_l;
                let r = self.scratch_r[i] * self.gain_r;
                out_l[i] += l;
                out_r[i] += r;
                self.peak = self.peak.max(l.abs()).max(r.abs());
            }
        } else {
            for i in 0..frames {
                let sample = self.scratch_l[i];
                let l = sample * self.gain_l;
                let r = sample * self.gain_r;
                out_l[i] += l;
                out_r[i] += r;
                self.peak = self.peak.max(l.abs()).max(r.abs());
            }
        }
    }
}

/// 音频回调的全部状态。只在音频线程里被触碰。
struct Renderer {
    transport: Transport,
    tracks: Vec<TrackNode>,
    shared: Arc<Shared>,
    live: Option<LiveReceiver>,
    recorded: Option<RecordSender>,
    mix_l: Vec<f32>,
    mix_r: Vec<f32>,
    metronome: Metronome,
    /// 主总线限幅器。关掉时限幅路径整个跳过。
    limiter: Limiter,
    /// 自上次 publish 以来的最大增益衰减（dB，≤ 0）。
    limiter_gr_db: f32,
    frames_since_publish: u64,
    level_acc: f32,
    /// 自上次 publish 以来的主输出峰值。
    peak_l: f32,
    peak_r: f32,
    /// 试听：UI 点一下音符响一下，由这里的帧数收尾。
    auditions: Auditions,
    /// 真实按住的键：试听到点时若这个键还按着，就不许发 Note Off。
    held: HeldKeys,
    /// 已经装进 transport 的速度表版本号（避免每块都碰 Mutex）。
    tempo_gen: u64,
    /// 刚换下来的旧速度表：等下一块交给 UI 线程释放，绝不在回调里 drop。
    tempo_retired: Option<Arc<TempoMap>>,
    /// 拍号表使用同样的非阻塞交接与延迟回收。
    meter_gen: u64,
    meter_retired: Option<Arc<MeterMap>>,
}

impl Renderer {
    fn handle_control(&mut self) {
        if self.shared.seek_pending.swap(false, Ordering::AcqRel) {
            let target = Tick(self.shared.seek_milli.load(Ordering::Relaxed) as i64 / 1000);
            if self.shared.seek_wrap.load(Ordering::Relaxed) {
                self.transport.seek(target);
            } else {
                self.transport.seek_clamped(target);
            }
            let at = self.transport.tick_f64();
            self.metronome.reset(Tick(at.round() as i64));
            self.limiter.reset();
            for track in &mut self.tracks {
                track.reset(at);
                track.all_sound_off();
            }
        }
        if self.shared.loop_pending.swap(false, Ordering::AcqRel) {
            let enabled = self.shared.loop_enabled.load(Ordering::Relaxed);
            self.transport.set_looping(enabled);
            let at = self.transport.tick_f64();
            self.metronome.reset(Tick(at.round() as i64));
            for track in &mut self.tracks {
                track.reset(at);
                track.all_sound_off();
            }
        }
        // 播放中改循环区间：同样只动 transport，不重建引擎、不重载音源。
        // pending 的 Acquire 保证下面两个读数成对可见。
        if self.shared.loop_range_pending.swap(false, Ordering::AcqRel) {
            let start = self.shared.loop_start_milli.load(Ordering::Relaxed) as i64 / 1000;
            let end = self.shared.loop_end_milli.load(Ordering::Relaxed) as i64 / 1000;
            self.transport.set_loop_range(if end > start {
                Some((Tick(start), Tick(end)))
            } else {
                None
            });
            // 播放头可能被折回新区间：节拍器、每轨事件游标和旧音都要跟着对齐。
            // 即便新位置仍落在区间里，游标方向也可能因区间回绕而改变；统一 reset
            // 才能同时避免向后折回漏音、向前跳转把旧事件聚到块首。
            let at = self.transport.tick_f64();
            self.metronome.reset(Tick(at.round() as i64));
            self.limiter.reset();
            for track in &mut self.tracks {
                track.reset(at);
                track.all_sound_off();
            }
        }
        // 速度点：换代时换一张表，下一段开头生效；同一块内速度视为常量。
        // 旧表不在回调里 drop：先交还 UI 线程（`tempo_retired`），由那边释放。
        if self.tempo_retired.is_some()
            && let Ok(mut slot) = self.shared.tempo_retired.try_lock()
            && slot.is_none()
        {
            *slot = self.tempo_retired.take();
        }
        let tempo_gen = self.shared.tempo_map_gen.load(Ordering::Acquire);
        if tempo_gen != self.tempo_gen
            && self.tempo_retired.is_none()
            && let Ok(slot) = self.shared.tempo_map.try_lock()
            && let Some(map) = slot.as_ref()
        {
            let old = self.transport.replace_tempo_map(Arc::clone(map));
            self.tempo_retired = Some(old);
            self.tempo_gen = tempo_gen;
        }
        if self.meter_retired.is_some()
            && let Ok(mut slot) = self.shared.meter_retired.try_lock()
            && slot.is_none()
        {
            *slot = self.meter_retired.take();
        }
        let meter_gen = self.shared.meter_map_gen.load(Ordering::Acquire);
        if meter_gen != self.meter_gen
            && self.meter_retired.is_none()
            && let Ok(slot) = self.shared.meter_map.try_lock()
            && let Some(map) = slot.as_ref()
        {
            let at = Tick(self.transport.tick_f64().round() as i64);
            let old = self.metronome.replace_meter_map(Arc::clone(map), at);
            self.meter_retired = Some(old);
            self.meter_gen = meter_gen;
        }
    }

    /// 把 UI 线程写入的 mute/solo/增益原子量同步到轨道节点。
    fn apply_track_state(&mut self) {
        // 节拍器音量：一个原子量，每块读一次就够。
        let metro_gain = f32::from_bits(self.shared.metro_gain.load(Ordering::Relaxed));
        if metro_gain.is_finite() {
            self.metronome.set_gain(metro_gain);
        }
        let count = self.tracks.len();
        if self.shared.track_muted.len() != count
            || self.shared.track_solo.len() != count
            || self.shared.track_gain_l.len() != count
            || self.shared.track_gain_r.len() != count
        {
            return;
        }
        let any_solo = self
            .shared
            .track_solo
            .iter()
            .any(|solo| solo.load(Ordering::Relaxed));
        for (index, track) in self.tracks.iter_mut().enumerate() {
            let muted = self.shared.track_muted[index].load(Ordering::Relaxed);
            let solo = self.shared.track_solo[index].load(Ordering::Relaxed);
            track.audible = !muted && (!any_solo || solo);
            let l = f32::from_bits(self.shared.track_gain_l[index].load(Ordering::Relaxed));
            let r = f32::from_bits(self.shared.track_gain_r[index].load(Ordering::Relaxed));
            // 半个字写坏的浮点会让整条总线变成 NaN，宁可忽略这一次。
            if l.is_finite() {
                track.gain_l = l;
            }
            if r.is_finite() {
                track.gain_r = r;
            }
        }
    }

    /// 暂停/停止时立即静音。放在 `handle_live` 之后处理，保证暂停前已经
    /// 排队的 Note On 也不会留下尾音；暂停后新按下的 key 仍可正常发声。
    fn handle_silence(&mut self) {
        // LiveSender 的全局清音走独立原子标志，不能被饱和的普通事件队列挤掉。
        // 先由 handle_live 消费旧事件，再在这里清音，避免旧 Note On 清完后又起音。
        let live_silence = self
            .live
            .as_ref()
            .is_some_and(|live| live.take_all_sound_off());
        let transport_silence = self.shared.silence_pending.swap(false, Ordering::AcqRel);
        if transport_silence || live_silence {
            for track in &mut self.tracks {
                track.all_sound_off();
            }
            // 全部静音 = 试听也该作废，别留着帧数表到期后又发 Note Off。
            self.auditions.clear();
            self.held.clear();
            self.limiter.reset();
            let at = self.transport.tick_f64();
            self.metronome.reset(Tick(at.round() as i64));
        }
    }

    fn monitor_track(&self) -> Option<TrackId> {
        decode_track_id(self.shared.monitor_track.load(Ordering::Relaxed))
    }

    fn record_track(&self) -> Option<TrackId> {
        decode_track_id(self.shared.record_track.load(Ordering::Relaxed))
    }

    /// 消费实时演奏事件。播放头和录音时间戳都在音频线程里取，UI 只负责发。
    fn handle_live(&mut self) {
        let Some(live) = &self.live else {
            return;
        };
        // 表满被踢掉的试听：记下来，等这一轮事件处理完再收尾。
        let mut evicted_list = [(TrackId(0), 0u8); AUDITION_SLOTS];
        let mut evicted = 0usize;
        let monitor = self.monitor_track();
        let record_target = self.record_track();
        let playing = self.shared.playing.load(Ordering::Relaxed);
        let at = self.transport.tick();
        while let Some(event) = live.try_pop() {
            // MIDI 回调不知道 UI 当前选中轨；没有显式 track 时落到监听轨。
            // 录音目标也作为兜底，避免监听轨未设置时录不到键盘。
            let target = event.track.or(monitor).or(record_target);
            let Some(target) = target else {
                continue;
            };

            if playing
                && let Some(record_target) = record_target
                && target == record_target
                && let Some(sink) = &self.recorded
            {
                match event.kind {
                    LiveEventKind::NoteOn => {
                        sink.send(RecordedEvent {
                            at,
                            kind: LiveEventKind::NoteOn,
                            key: event.key,
                            velocity: event.velocity,
                        });
                    }
                    LiveEventKind::NoteOff => {
                        sink.send(RecordedEvent {
                            at,
                            kind: LiveEventKind::NoteOff,
                            key: event.key,
                            velocity: 0,
                        });
                    }
                    _ => {}
                }
            }

            let Some(index) = self.tracks.iter().position(|track| track.id == target) else {
                continue;
            };
            match event.kind {
                LiveEventKind::NoteOn => {
                    self.held.press(target, event.key);
                    self.tracks[index]
                        .source
                        .note_on(0, event.key, event.velocity);
                }
                LiveEventKind::NoteOff => {
                    self.held.release(target, event.key);
                    self.tracks[index].source.note_off(0, event.key);
                }
                LiveEventKind::AllSoundOff => self.tracks[index].source.all_sound_off(),
                LiveEventKind::ControlChange => {
                    self.tracks[index]
                        .source
                        .control_change(0, event.key, event.velocity);
                }
                // 试听：响一下，收尾交给帧数表（见 `auditions`）。
                LiveEventKind::Audition => {
                    self.tracks[index]
                        .source
                        .note_on(0, event.key, event.velocity);
                    if let Some((track_id, key)) =
                        self.auditions.start(target, event.key, event.frames as u64)
                    {
                        // 表满了：踢掉最老的那条，等这一轮事件处理完再收尾
                        // （`live` 还借着 `self`，不能在这儿回头改音源）。
                        if evicted < AUDITION_SLOTS {
                            evicted_list[evicted] = (track_id, key);
                            evicted += 1;
                        }
                    }
                }
            }
        }
        for (track, key) in evicted_list[..evicted].iter().copied() {
            self.release_audition(track, key);
        }
    }

    /// 消费切轨写入的可靠 Note Off 位图。必须在普通事件之后执行：本块早已
    /// 入队的 Note On 不能在松键之后重新起音。每轨每块只做两次原子 swap，
    /// 置位的键用 trailing_zeros 遍历，不分配、不等待。
    fn handle_track_note_offs(&mut self) {
        if self.shared.track_note_off.len() != self.tracks.len() {
            return;
        }
        let Self {
            tracks,
            shared,
            held,
            ..
        } = self;
        for (index, track) in tracks.iter_mut().enumerate() {
            for (word, slot) in shared.track_note_off[index].iter().enumerate() {
                let mut bits = slot.swap(0, Ordering::AcqRel);
                while bits != 0 {
                    let bit = bits.trailing_zeros() as usize;
                    let key = (word * 64 + bit) as u8;
                    held.release(track.id, key);
                    track.source.note_off(0, key);
                    bits &= bits - 1;
                }
            }
        }
    }

    /// 试听到点：还按着就不发 Note Off（那是用户在弹，不是我们的尾巴）。
    fn release_audition(&mut self, track: TrackId, key: u8) {
        if self.held.contains(track, key) {
            return;
        }
        if let Some(node) = self.tracks.iter_mut().find(|node| node.id == track) {
            node.source.note_off(0, key);
        }
    }

    /// 试听表按块推进，到点的收尾。
    fn advance_auditions(&mut self, frames: usize) {
        if self.auditions.is_empty() {
            return;
        }
        let mut expired = [(TrackId(0), 0u8); AUDITION_SLOTS];
        let count = self.auditions.advance(frames as u32, &mut expired);
        for (track, key) in expired[..count].iter().copied() {
            self.release_audition(track, key);
        }
    }

    /// 渲染一个不超过 [`MAX_BLOCK`] 的块，结果放在 `mix_l/mix_r`。
    fn render_chunk(&mut self, frames: usize) {
        debug_assert!(frames <= MAX_BLOCK);
        self.handle_control();
        self.apply_track_state();
        self.handle_live();
        self.handle_track_note_offs();
        self.handle_silence();
        // 试听按帧数收尾：放在 handle_live 之后，本块新登记的也能一起算。
        self.advance_auditions(frames);
        self.mix_l[..frames].fill(0.0);
        self.mix_r[..frames].fill(0.0);

        let playing = self.shared.playing.load(Ordering::Relaxed);
        if playing {
            let Self {
                transport,
                tracks,
                shared,
                mix_l,
                mix_r,
                metronome,
                ..
            } = self;
            let metro_on = shared.metronome.load(Ordering::Relaxed);
            let mut done = 0usize;
            while done < frames {
                let segment = transport.next_segment((frames - done) as u32);
                if segment.frames == 0 {
                    break;
                }
                let n = segment.frames as usize;
                let tps = transport.ticks_per_sample();
                for track in tracks.iter_mut() {
                    track.render_segment(segment, tps);
                    track.mix_into(&mut mix_l[done..done + n], &mut mix_r[done..done + n], n);
                }
                metronome.render(
                    segment.start_tick,
                    n,
                    tps,
                    metro_on,
                    &mut mix_l[done..done + n],
                    &mut mix_r[done..done + n],
                );
                done += n;

                if segment.wraps {
                    let loop_start = transport.loop_start();
                    metronome.reset(Tick(loop_start.round() as i64));
                    for track in tracks.iter_mut() {
                        track.reset(loop_start);
                        track.all_sound_off();
                    }
                }
                if segment.finished {
                    for track in tracks.iter_mut() {
                        track.all_sound_off();
                    }
                    shared.playing.store(false, Ordering::Relaxed);
                    break;
                }
            }
        } else {
            self.metronome
                .reset(Tick(self.transport.tick_f64().round() as i64));
            for track in &mut self.tracks {
                track.render_tail(frames);
            }
            let Self {
                tracks,
                mix_l,
                mix_r,
                ..
            } = self;
            for track in tracks.iter_mut() {
                track.mix_into(&mut mix_l[..frames], &mut mix_r[..frames], frames);
            }
        }

        // 主输出：增益 → 限幅 → 电平统计。
        //
        // 统计放在限幅之后，表上看到的就是真正送进设备的信号：限幅开着时
        // 过载灯不会亮，因为它本来就不可能过 0 dBFS；限幅关着时不在这里夹，
        // 让过载灯和设备的削顶都还能看见——偷偷夹掉等于替用户"解决"问题。
        let master = f32::from_bits(self.shared.master_gain.load(Ordering::Relaxed));
        let master = if master.is_finite() { master } else { 0.0 };
        let limiter_on = self.shared.limiter_on.load(Ordering::Relaxed);
        for i in 0..frames {
            let mut l = self.mix_l[i] * master;
            let mut r = self.mix_r[i] * master;
            if limiter_on {
                (l, r) = self.limiter.process(l, r);
            }
            self.mix_l[i] = l;
            self.mix_r[i] = r;
            self.level_acc += (l.abs() + r.abs()) * 0.5;
            self.peak_l = self.peak_l.max(l.abs());
            self.peak_r = self.peak_r.max(r.abs());
        }
        if limiter_on {
            // 取每个块的最低压得量，跨块再取 min，直到下一次 publish。
            self.limiter_gr_db = self
                .limiter_gr_db
                .min(self.limiter.take_gain_reduction_db());
        }

        self.frames_since_publish += frames as u64;
        if self.frames_since_publish >= PUBLISH_EVERY {
            self.publish();
        }
    }

    fn publish(&mut self) {
        let frames = self.frames_since_publish as f32;
        if frames > 0.0 {
            self.shared.level_micros.store(
                (self.level_acc / frames * 1e6).clamp(0.0, u32::MAX as f32) as u64,
                Ordering::Relaxed,
            );
        }
        let tick = self.transport.tick_f64().max(0.0);
        self.shared
            .pos_milli
            .store((tick * 1000.0) as u64, Ordering::Relaxed);
        self.shared
            .master_peak_l
            .store(self.peak_l.to_bits(), Ordering::Relaxed);
        self.shared
            .master_peak_r
            .store(self.peak_r.to_bits(), Ordering::Relaxed);
        self.shared
            .limiter_gr_db
            .store(self.limiter_gr_db.to_bits(), Ordering::Relaxed);
        self.limiter_gr_db = 0.0;
        for (index, track) in self.tracks.iter_mut().enumerate() {
            if let Some(slot) = self.shared.track_peak.get(index) {
                slot.store(track.peak.to_bits(), Ordering::Relaxed);
            }
            track.peak = 0.0;
        }
        let voices: u32 = self.tracks.iter().map(TrackNode::active_voices).sum();
        self.shared.voices.store(voices, Ordering::Relaxed);
        self.frames_since_publish = 0;
        self.level_acc = 0.0;
        self.peak_l = 0.0;
        self.peak_r = 0.0;
    }
}

pub struct Engine {
    _stream: cpal::Stream,
    stream_errors: Arc<StreamErrorState>,
    shared: Arc<Shared>,
    live: LiveSender,
    recorded: RecordReceiver,
    sample_rate: u32,
    channels: u16,
    device_name: String,
    statuses: Vec<TrackStatus>,
    length: Tick,
}

impl Engine {
    /// 枚举所有输出设备。默认设备会标 `is_default`，方便 UI 提示
    /// “系统默认可能是显示器 HDMI”。
    pub fn output_devices() -> Result<Vec<OutputDeviceInfo>, EngineError> {
        let host = cpal::default_host();
        let default_name = host.default_output_device().map(|d| d.to_string());
        let devices = host.output_devices().map_err(|source| EngineError::Audio {
            context: "枚举输出设备",
            source,
        })?;
        Ok(devices
            .enumerate()
            .map(|(index, device)| {
                let name = device.to_string();
                OutputDeviceInfo {
                    index,
                    is_default: default_name.as_deref() == Some(name.as_str()),
                    name,
                }
            })
            .collect())
    }

    /// 不打开声卡，直接按工程渲染一段立体声。
    ///
    /// 这条路径和实时引擎共用 `build_tracks` / `Renderer`，可以用来验证
    /// SFZ 加载、note-off、混音和循环，而不受 HDMI/默认设备影响。
    pub fn render_offline(
        project: &Project,
        sample_rate: u32,
        seconds: f32,
    ) -> Result<OfflineRender, EngineError> {
        Self::render_offline_with_gains(project, sample_rate, seconds, &InstrumentGains::new())
    }

    /// 带音源校准的离线渲染。
    pub fn render_offline_with_gains(
        project: &Project,
        sample_rate: u32,
        seconds: f32,
        gains: &InstrumentGains,
    ) -> Result<OfflineRender, EngineError> {
        if project.length <= Tick::ZERO {
            return Err(EngineError::EmptyProject);
        }
        if sample_rate == 0 {
            return Err(EngineError::UnsupportedConfig(
                "离线渲染采样率不能为 0".to_owned(),
            ));
        }
        if !seconds.is_finite() || seconds <= 0.0 {
            return Err(EngineError::UnsupportedConfig(
                "离线渲染时长必须为正数".to_owned(),
            ));
        }
        let frames = ((sample_rate as f64 * seconds as f64).round() as usize).max(1);
        // 防止误传 --seconds 把内存吃光；10 分钟离线渲染已经足够排查问题。
        if frames > sample_rate as usize * 600 {
            return Err(EngineError::UnsupportedConfig(
                "离线渲染时长超过 10 分钟上限".to_owned(),
            ));
        }

        let (tracks, statuses) = build_tracks(project, sample_rate, MAX_BLOCK, gains);
        let mut shared = Shared::default();
        shared.playing.store(true, Ordering::Relaxed);
        shared.tempo_map = Mutex::new(Some(Arc::new(project.tempo.clone())));
        shared.tempo_map_gen.store(1, Ordering::Relaxed);
        shared.meter_map = Mutex::new(Some(Arc::new(project.meter.clone())));
        shared.meter_map_gen.store(1, Ordering::Relaxed);
        let shared = Arc::new(shared);
        shared
            .loop_enabled
            .store(project.is_looping(), Ordering::Relaxed);
        let bpm = project.tempo.bpm_at(Tick::ZERO);
        let (loop_start, _) = project.loop_bounds();
        let transport = Transport::new(
            loop_start,
            project.loop_range,
            project.length,
            bpm,
            sample_rate,
        );
        let mut renderer = Renderer {
            transport,
            tracks,
            shared,
            live: None,
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(
                sample_rate,
                Arc::new(project.meter.clone()),
                loop_start,
            ),
            limiter: Limiter::new(sample_rate),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };

        let mut left = vec![0.0f32; frames];
        let mut right = vec![0.0f32; frames];
        let mut done = 0usize;
        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f64;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            renderer.render_chunk(n);
            for i in 0..n {
                let l = renderer.mix_l[i];
                let r = renderer.mix_r[i];
                left[done + i] = l;
                right[done + i] = r;
                peak = peak.max(l.abs()).max(r.abs());
                sum_sq += (l as f64).powi(2) + (r as f64).powi(2);
            }
            done += n;
        }
        let rms = (sum_sq / (frames as f64 * 2.0)).sqrt() as f32;
        Ok(OfflineRender {
            sample_rate,
            frames,
            peak,
            rms,
            statuses,
            left,
            right,
        })
    }

    /// 建流并启动输出。此时尚未播放，是静音运行的。
    pub fn new(
        project: &Project,
        options: EngineOptions,
        gains: &InstrumentGains,
    ) -> Result<Self, EngineError> {
        if project.length <= Tick::ZERO {
            return Err(EngineError::EmptyProject);
        }

        let host = cpal::default_host();
        let device = match options.device_index {
            Some(index) => {
                let devices: Vec<_> = host
                    .output_devices()
                    .map_err(|source| EngineError::Audio {
                        context: "枚举输出设备",
                        source,
                    })?
                    .collect();
                let count = devices.len();
                devices
                    .into_iter()
                    .nth(index)
                    .ok_or(EngineError::DeviceNotFound { index, count })?
            }
            None => host
                .default_output_device()
                .ok_or(EngineError::NoOutputDevice)?,
        };
        let device_name = device.to_string();

        let (config, sample_format) = choose_config(&device, &options)?;
        let sample_rate = config.sample_rate;
        let channels = config.channels;

        let (tracks, statuses) = build_tracks(project, sample_rate, MAX_BLOCK, gains);
        let (live_tx, live_rx) = crate::live::channel();
        let (record_tx, record_rx) = crate::record::channel();
        let mut shared = Shared::default();
        shared.configure_tracks(&project.tracks, gains);
        shared.tempo_map = Mutex::new(Some(Arc::new(project.tempo.clone())));
        shared.tempo_map_gen.store(1, Ordering::Relaxed);
        shared.meter_map = Mutex::new(Some(Arc::new(project.meter.clone())));
        shared.meter_map_gen.store(1, Ordering::Relaxed);
        let (loop_start, loop_end) = project.loop_bounds();
        shared
            .loop_start_milli
            .store(loop_start.0.max(0) as u64 * 1000, Ordering::Relaxed);
        shared
            .loop_end_milli
            .store(loop_end.0.max(0) as u64 * 1000, Ordering::Relaxed);
        let shared = Arc::new(shared);
        shared
            .loop_enabled
            .store(project.is_looping(), Ordering::Relaxed);
        let bpm = project.tempo.bpm_at(Tick::ZERO);
        let (loop_start, _) = project.loop_bounds();
        let transport = Transport::new(
            loop_start,
            project.loop_range,
            project.length,
            bpm,
            sample_rate,
        );

        let renderer = Renderer {
            transport,
            tracks,
            shared: Arc::clone(&shared),
            live: Some(live_rx),
            recorded: Some(record_tx),
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(
                sample_rate,
                Arc::new(project.meter.clone()),
                loop_start,
            ),
            limiter: Limiter::new(sample_rate),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };

        let stream_errors = Arc::new(StreamErrorState::default());
        let stream = match sample_format {
            cpal::SampleFormat::F32 => Self::build_stream::<f32>(
                &device,
                config,
                renderer,
                channels as usize,
                Arc::clone(&stream_errors),
            ),
            cpal::SampleFormat::F64 => Self::build_stream::<f64>(
                &device,
                config,
                renderer,
                channels as usize,
                Arc::clone(&stream_errors),
            ),
            cpal::SampleFormat::I8 => Self::build_stream::<i8>(
                &device,
                config,
                renderer,
                channels as usize,
                Arc::clone(&stream_errors),
            ),
            cpal::SampleFormat::I16 => Self::build_stream::<i16>(
                &device,
                config,
                renderer,
                channels as usize,
                Arc::clone(&stream_errors),
            ),
            cpal::SampleFormat::I32 => Self::build_stream::<i32>(
                &device,
                config,
                renderer,
                channels as usize,
                Arc::clone(&stream_errors),
            ),
            cpal::SampleFormat::U8 => Self::build_stream::<u8>(
                &device,
                config,
                renderer,
                channels as usize,
                Arc::clone(&stream_errors),
            ),
            cpal::SampleFormat::U16 => Self::build_stream::<u16>(
                &device,
                config,
                renderer,
                channels as usize,
                Arc::clone(&stream_errors),
            ),
            cpal::SampleFormat::U32 => Self::build_stream::<u32>(
                &device,
                config,
                renderer,
                channels as usize,
                Arc::clone(&stream_errors),
            ),
            other => return Err(EngineError::UnsupportedSampleFormat(other)),
        }
        .map_err(|source| EngineError::Audio {
            context: "创建输出流",
            source,
        })?;

        stream.play().map_err(|source| EngineError::Audio {
            context: "启动输出流",
            source,
        })?;

        Ok(Self {
            _stream: stream,
            stream_errors,
            shared,
            live: live_tx,
            recorded: record_rx,
            sample_rate,
            channels,
            device_name,
            statuses,
            length: project.length,
        })
    }

    fn build_stream<T>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        mut renderer: Renderer,
        channels: usize,
        stream_errors: Arc<StreamErrorState>,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: Sample + SizedSample + FromSample<f32>,
    {
        device.build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                if channels == 0 || data.is_empty() {
                    return;
                }
                let frames = data.len() / channels;
                let mut done = 0usize;
                while done < frames {
                    let n = (frames - done).min(MAX_BLOCK);
                    renderer.render_chunk(n);
                    for i in 0..n {
                        let left = renderer.mix_l[i].clamp(-1.0, 1.0);
                        let right = renderer.mix_r[i].clamp(-1.0, 1.0);
                        let base = (done + i) * channels;
                        if channels == 1 {
                            // 单声道设备：L/R 取平均，避免只留左声道。
                            data[base] = T::from_sample((left + right) * 0.5);
                        } else {
                            for ch in 0..channels {
                                let sample = if ch % 2 == 0 { left } else { right };
                                data[base + ch] = T::from_sample(sample);
                            }
                        }
                    }
                    done += n;
                }
            },
            move |error| stream_errors.report(error.to_string()),
            None,
        )
    }

    pub fn play(&self) {
        // 非循环播放到结尾后再按播放，从工程开头重来；音频线程会在块边界处理 seek。
        if self.position() >= self.length {
            self.seek(Tick::ZERO);
        }
        self.shared.playing.store(true, Ordering::Release);
    }

    pub fn pause(&self) {
        self.shared.playing.store(false, Ordering::Release);
        // 只停 transport 会留下 release 尾巴；暂停必须立即静音。
        self.shared.silence_pending.store(true, Ordering::Release);
    }

    fn request_live_note_off(shared: &Shared, track_index: usize, key: u8) -> bool {
        if key > 127 {
            return false;
        }
        let Some(words) = shared.track_note_off.get(track_index) else {
            return false;
        };
        words[usize::from(key / 64)].fetch_or(1u64 << (key % 64), Ordering::Release);
        true
    }

    /// 切轨时释放旧监听轨上的一个实时键。与普通 `LiveEvent::NoteOff` 不同，
    /// 这里写每轨独立的 128 键原子位图；事件队列饱和也不会丢掉松键。
    /// 返回 false 表示轨道已经不存在或键号非法。
    pub fn release_live_note(&self, track: TrackId, key: u8) -> bool {
        let Some(index) = self.statuses.iter().position(|status| status.id == track) else {
            return false;
        };
        Self::request_live_note_off(&self.shared, index, key)
    }

    /// 试听一个音：响 `duration` 之后由音频线程收尾。
    ///
    /// 时长换算成帧数在这里做（这个 crate 是唯一知道采样率的地方）；收尾在音频
    /// 线程按帧数走，UI 卡住也不会挂音。仍在真实按住的键不会被这次试听掐掉。
    pub fn audition(&self, track: TrackId, key: u8, velocity: u8, duration: std::time::Duration) {
        let frames = (duration.as_secs_f64() * self.sample_rate as f64).round();
        let frames = frames.clamp(1.0, u32::MAX as f64) as u32;
        self.live
            .send(LiveEvent::audition(track, key, velocity, frames));
    }

    fn request_stop(shared: &Shared) {
        shared.playing.store(false, Ordering::Release);
        // 循环区间可以热改，停止不能回到建引擎时保存的旧起点。
        let start = shared.loop_start_milli.load(Ordering::Relaxed);
        shared.seek_wrap.store(true, Ordering::Relaxed);
        shared.seek_milli.store(start, Ordering::Relaxed);
        // 实际 seek 仍在音频块边界执行，但发布位置必须立刻反映停止命令；
        // 否则 UI 归零后下一帧会读到旧 pos_milli，把播放头拉回暂停位置。
        shared.pos_milli.store(start, Ordering::Relaxed);
        shared.seek_pending.store(true, Ordering::Release);
    }

    /// 停止并回到当前循环起点，同时让所有音源立即静音。
    pub fn stop(&self) {
        Self::request_stop(&self.shared);
    }

    /// 定位。真正执行在音频线程的块边界，避免在 UI 线程碰播放头。
    pub fn seek(&self, tick: Tick) {
        self.shared.seek_wrap.store(true, Ordering::Relaxed);
        let t = tick.0.max(0) as u64;
        self.shared
            .seek_milli
            .store(t.saturating_mul(1000), Ordering::Relaxed);
        self.shared.seek_pending.store(true, Ordering::Release);
    }

    /// 定位但不折回循环区间；“跳到结尾”用。
    pub fn seek_unwrapped(&self, tick: Tick) {
        self.shared.seek_wrap.store(false, Ordering::Relaxed);
        let t = tick.0.max(0) as u64;
        self.shared
            .seek_milli
            .store(t.saturating_mul(1000), Ordering::Relaxed);
        self.shared.seek_pending.store(true, Ordering::Release);
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// 节拍器音量（0..=1）。只写一个原子量，不重建引擎。
    pub fn set_metronome_gain(&self, gain: f32) {
        self.shared
            .metro_gain
            .store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn metronome_gain(&self) -> f32 {
        f32::from_bits(self.shared.metro_gain.load(Ordering::Relaxed))
    }

    pub fn set_metronome(&self, on: bool) {
        self.shared.metronome.store(on, Ordering::Relaxed);
    }

    /// 运行时静音/取消静音一轨。下一音频块生效，不重载音源。
    pub fn set_track_muted(&self, id: TrackId, muted: bool) {
        if let Some(index) = self.statuses.iter().position(|status| status.id == id)
            && let Some(slot) = self.shared.track_muted.get(index)
        {
            slot.store(muted, Ordering::Release);
        }
    }

    /// 运行时 solo/取消 solo 一轨。任意轨 solo 时，其它轨自动静音。
    pub fn set_track_solo(&self, id: TrackId, solo: bool) {
        if let Some(index) = self.statuses.iter().position(|status| status.id == id)
            && let Some(slot) = self.shared.track_solo.get(index)
        {
            slot.store(solo, Ordering::Release);
        }
    }

    /// 运行时改一轨音量/声像。下一音频块生效，不重载音源。
    ///
    /// `gain` 是采样库的线性补偿（[`motiflow_core::project::Track::gain`]），
    /// 传 1.0 表示不补偿。
    pub fn set_track_mix(&self, id: TrackId, volume: f32, gain: f32, pan: f32) {
        if let Some(index) = self.statuses.iter().position(|status| status.id == id) {
            let (l, r) = track_gains(volume, gain, pan);
            if let Some(slot) = self.shared.track_gain_l.get(index) {
                slot.store(l.to_bits(), Ordering::Release);
            }
            if let Some(slot) = self.shared.track_gain_r.get(index) {
                slot.store(r.to_bits(), Ordering::Release);
            }
        }
    }

    /// 主输出增益（线性）。0 = 静音，1.0 = 0 dB。
    ///
    /// 超过 1.0 是合法的（推子可以到 +6 dB），削顶由限幅器兜底。
    pub fn set_master_gain(&self, gain: f32) {
        if gain.is_finite() {
            self.shared
                .master_gain
                .store(gain.clamp(0.0, 2.0).to_bits(), Ordering::Release);
        }
    }

    pub fn master_gain(&self) -> f32 {
        f32::from_bits(self.shared.master_gain.load(Ordering::Relaxed))
    }

    /// 开关主总线限幅。下一音频块生效。
    pub fn set_limiter(&self, on: bool) {
        self.shared.limiter_on.store(on, Ordering::Release);
    }

    pub fn limiter(&self) -> bool {
        self.shared.limiter_on.load(Ordering::Relaxed)
    }

    /// 上一次发布周期（~10ms）里限幅器最多压了多少 dB（≤ 0，0 = 没压）。
    pub fn limiter_gain_reduction_db(&self) -> f32 {
        f32::from_bits(self.shared.limiter_gr_db.load(Ordering::Relaxed))
    }

    /// 整首改成恒定速度。**只给旧调用方/测试用**：有速度点时请走
    /// [`Self::set_tempo_map`]，否则后续速度点会被抹掉。
    pub fn set_tempo(&self, bpm: f64) {
        if !bpm.is_finite() || bpm <= 0.0 {
            return;
        }
        self.set_tempo_map(&TempoMap::constant(bpm));
    }

    /// 换一张速度表（速度点）。走 generation + `try_lock`，音频线程不阻塞、不分配；
    /// 下一音频块起按新表前进，播放头位置不变。
    pub fn set_tempo_map(&self, map: &TempoMap) {
        let Ok(mut slot) = self.shared.tempo_map.lock() else {
            return;
        };
        *slot = Some(Arc::new(map.clone()));
        self.shared.tempo_map_gen.fetch_add(1, Ordering::Release);
        drop(slot);
        // 音频线程换下来的旧表在这里释放（UI 线程，允许 dealloc）。
        if let Ok(mut retired) = self.shared.tempo_retired.lock() {
            retired.take();
        }
    }

    /// 播放中改成整首恒定拍号。保留旧调用方语义；有后续拍号点时必须走整表入口。
    pub fn set_time_signature(&self, ts: TimeSignature) {
        if ts.is_valid() {
            self.set_meter_map(&MeterMap::constant(ts));
        }
    }

    /// 换一张拍号表。控制线程预分配并复制，音频线程在下一块以 try_lock 换取；
    /// 旧表先交还共享回收槽，绝不在回调里释放最后一个 Arc。
    pub fn set_meter_map(&self, map: &MeterMap) {
        if !map.is_valid() {
            return;
        }
        let Ok(mut slot) = self.shared.meter_map.lock() else {
            return;
        };
        *slot = Some(Arc::new(map.clone()));
        self.shared.meter_map_gen.fetch_add(1, Ordering::Release);
        drop(slot);
        if let Ok(mut retired) = self.shared.meter_retired.lock() {
            retired.take();
        }
    }

    pub fn metronome(&self) -> bool {
        self.shared.metronome.load(Ordering::Relaxed)
    }

    /// 打开/关闭循环。切换会在音频线程块边界生效，并清掉当前音。
    pub fn set_loop_enabled(&self, on: bool) {
        self.shared.loop_enabled.store(on, Ordering::Release);
        self.shared.loop_pending.store(true, Ordering::Release);
    }

    pub fn loop_enabled(&self) -> bool {
        self.shared.loop_enabled.load(Ordering::Relaxed)
    }

    /// 改循环区间（`None` = 整首不循环）。块边界生效，不重建引擎。
    ///
    /// 拖动标尺上的循环括号会每帧调一次，所以这里只能写原子量；
    /// 两次 store 都在 `loop_range_pending` 的 Release 之前，音频线程
    /// 用 Acquire 读这个标记，不会读到「新起点 + 旧终点」的半成品。
    pub fn set_loop_range(&self, range: Option<(Tick, Tick)>) {
        let (start, end) = match range {
            Some((start, end)) if end.0 > start.0 => (start.0.max(0), end.0.max(0)),
            _ => (0, 0),
        };
        self.shared
            .loop_start_milli
            .store(start as u64 * 1000, Ordering::Relaxed);
        self.shared
            .loop_end_milli
            .store(end as u64 * 1000, Ordering::Relaxed);
        self.shared
            .loop_range_pending
            .store(true, Ordering::Release);
    }

    /// 当前播放头。UI 每帧读一次即可。
    pub fn position(&self) -> Tick {
        Tick(self.shared.pos_milli.load(Ordering::Relaxed) as i64 / 1000)
    }

    /// 当前输出电平（平均绝对幅度，0.0..1.0）。
    pub fn level(&self) -> f32 {
        self.shared.level_micros.load(Ordering::Relaxed) as f32 / 1e6
    }

    /// 主输出峰值（左, 右），0.0..=1.0 左右（过载时可能 >1）。
    ///
    /// 每 ~10ms 由音频线程发布一次；UI 侧自己做峰值保持和回落，
    /// 引擎不掺和时间常数。
    pub fn master_peaks(&self) -> (f32, f32) {
        (
            f32::from_bits(self.shared.master_peak_l.load(Ordering::Relaxed)),
            f32::from_bits(self.shared.master_peak_r.load(Ordering::Relaxed)),
        )
    }

    /// 第 `index` 轨的 post-fader 峰值。索引与 `Project::tracks` 一致。
    pub fn track_peak(&self, index: usize) -> f32 {
        self.shared
            .track_peak
            .get(index)
            .map(|slot| f32::from_bits(slot.load(Ordering::Relaxed)))
            .unwrap_or(0.0)
    }

    pub fn active_voices(&self) -> u32 {
        self.shared.voices.load(Ordering::Relaxed)
    }

    /// UI/MIDI 线程用来发实时 Note On/Off 的生产者句柄。
    pub fn live_sender(&self) -> LiveSender {
        self.live.clone()
    }

    /// 设置实时演奏落点。`None` 时 MIDI/虚拟键盘事件不会发声。
    pub fn set_monitor_track(&self, id: Option<TrackId>) {
        self.shared
            .monitor_track
            .store(encode_track_id(id), Ordering::Release);
    }

    /// 开始/停止录音。音频线程按自己的播放头给事件打时间戳。
    pub fn set_recording(&self, id: Option<TrackId>) {
        self.shared
            .record_track
            .store(encode_track_id(id), Ordering::Release);
    }

    /// UI 每帧取走音频线程录到的 note on/off 事件。
    pub fn drain_recorded(&self) -> Vec<RecordedEvent> {
        self.recorded.drain().collect()
    }

    /// 录音队列溢出数量；非零表示 UI 取事件太慢。
    pub fn recorded_dropped(&self) -> usize {
        self.recorded.dropped()
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// 取走一条尚未处理的运行时流错误。错误回调只发布消息，不在这里隐式重启。
    pub fn take_stream_error(&self) -> Option<String> {
        self.stream_errors.take()
    }

    /// 流错误到达时唤醒控制界面。回调不属于 UI 类型，audio crate 不需要知道 egui。
    pub fn set_stream_error_wakeup(&self, wakeup: impl Fn() + Send + Sync + 'static) {
        self.stream_errors.set_wakeup(wakeup);
    }

    pub fn track_statuses(&self) -> &[TrackStatus] {
        &self.statuses
    }
}

fn choose_config(
    device: &cpal::Device,
    options: &EngineOptions,
) -> Result<(cpal::StreamConfig, cpal::SampleFormat), EngineError> {
    let default = device
        .default_output_config()
        .map_err(|source| EngineError::Audio {
            context: "读取默认输出配置",
            source,
        })?;
    let format = default.sample_format();
    let mut config = default.config();

    if let Some(rate) = options.sample_rate {
        if rate == 0 {
            return Err(EngineError::UnsupportedConfig("采样率不能为 0".to_owned()));
        }
        let mut chosen = None;
        if let Ok(ranges) = device.supported_output_configs() {
            for range in ranges {
                if range.sample_format() == format
                    && range.min_sample_rate() <= rate
                    && rate <= range.max_sample_rate()
                {
                    chosen = Some(range.with_sample_rate(rate).config());
                    break;
                }
            }
        }
        match chosen {
            Some(c) => config = c,
            None => {
                return Err(EngineError::UnsupportedConfig(format!(
                    "设备不支持 {rate} Hz"
                )));
            }
        }
    }

    if let Some(frames) = options.buffer_size {
        config.buffer_size = cpal::BufferSize::Fixed(frames.max(1));
    }
    Ok((config, format))
}

fn build_tracks(
    project: &Project,
    sample_rate: u32,
    max_block: usize,
    gains: &InstrumentGains,
) -> (Vec<TrackNode>, Vec<TrackStatus>) {
    let sfizz_library = if project
        .tracks
        .iter()
        .any(|track| matches!(track.instrument, Instrument::Sfizz { .. }))
    {
        match SfizzLibrary::load_default() {
            Ok(lib) => Some(lib),
            Err(err) => {
                // 没有 DLL 时不让整个引擎失败：SFZ 轨标离线，内置轨仍可跑。
                eprintln!("[sfizz] {err}");
                None
            }
        }
    } else {
        None
    };

    let any_solo = project.any_solo();
    let mut nodes = Vec::with_capacity(project.tracks.len());
    let mut statuses = Vec::with_capacity(project.tracks.len());

    for track in &project.tracks {
        let audible = track.is_audible(any_solo);
        let timeline = TrackTimeline::new(flatten_track(track, project.length));
        let (source, status) = match &track.instrument {
            Instrument::Unloaded => (Source::Unloaded, SourceStatus::Unloaded),
            Instrument::Sfizz { sfz_path } => match &sfizz_library {
                Some(library) => match library.create(sfz_path, sample_rate as f32, max_block) {
                    Ok(synth) => {
                        let regions = synth.num_regions();
                        (Source::Sfizz(synth), SourceStatus::Sfizz { regions })
                    }
                    Err(err) => (
                        Source::Offline,
                        SourceStatus::Offline {
                            error: err.to_string(),
                        },
                    ),
                },
                None => (
                    Source::Offline,
                    SourceStatus::Offline {
                        error: "sfizz.dll 未加载".to_owned(),
                    },
                ),
            },
        };

        let instrument = match &track.instrument {
            Instrument::Unloaded => "None".to_owned(),
            Instrument::Sfizz { sfz_path } => sfz_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| sfz_path.display().to_string()),
        };
        statuses.push(TrackStatus {
            id: track.id,
            name: track.name.clone(),
            instrument,
            audible,
            source: status,
        });
        nodes.push(TrackNode::new(
            track.id,
            timeline,
            source,
            track.volume,
            gains.for_track(track),
            track.pan,
            audible,
        ));
    }

    (nodes, statuses)
}

fn encode_track_id(id: Option<TrackId>) -> u64 {
    id.map_or(0, |id| id.0.saturating_add(1))
}

fn decode_track_id(value: u64) -> Option<TrackId> {
    // 注意必须用 `then` 延迟求值：`then_some` 在 value == 0 时也会计算
    // `value - 1`，debug 构建会在音频回调里下溢 panic。
    (value > 0).then(|| TrackId(value - 1))
}

fn pan_gains(volume: f32, pan: f32) -> (f32, f32) {
    let volume = volume.clamp(0.0, 1.0);
    let pan = pan.clamp(-1.0, 1.0);
    // 恒功率声像；中心约 -3 dB，多轨相加留余量。
    let l = ((1.0 - pan) * 0.5).sqrt() * volume;
    let r = ((1.0 + pan) * 0.5).sqrt() * volume;
    (l, r)
}

/// 一轨最终送进混音的左右增益：音量 × 声像，再乘采样库的线性补偿。
fn track_gains(volume: f32, gain: f32, pan: f32) -> (f32, f32) {
    let (l, r) = pan_gains(volume, pan);
    let gain = if gain.is_finite() { gain.max(0.0) } else { 1.0 };
    (l * gain, r * gain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::time::{MeterMap, PPQ};

    #[test]
    fn stream_errors_wake_the_controller_and_keep_the_first_cause() {
        let state = StreamErrorState::default();
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        state.set_wakeup({
            let wakes = Arc::clone(&wakes);
            move || {
                wakes.fetch_add(1, Ordering::Relaxed);
            }
        });

        state.report("输出设备已断开".to_owned());
        state.report("后续 underrun".to_owned());

        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert_eq!(state.take(), Some("输出设备已断开".to_owned()));
        assert_eq!(state.take(), None, "同一个流错误不能反复触发恢复");
    }

    #[test]
    fn stream_error_that_arrives_before_wakeup_registration_is_not_stranded() {
        let state = StreamErrorState::default();
        state.report("启动瞬间设备断开".to_owned());
        let wakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        state.set_wakeup({
            let wakes = Arc::clone(&wakes);
            move || {
                wakes.fetch_add(1, Ordering::Relaxed);
            }
        });

        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert_eq!(state.take(), Some("启动瞬间设备断开".to_owned()));
    }

    #[test]
    fn pan_center_is_equal_power() {
        let (l, r) = pan_gains(1.0, 0.0);
        assert!((l - r).abs() < 1e-6);
        assert!((l * l + r * r - 1.0).abs() < 1e-6);
    }

    #[test]
    fn pan_hard_left_and_right() {
        let (l, r) = pan_gains(1.0, -1.0);
        assert!((l - 1.0).abs() < 1e-6);
        assert!(r < 1e-6);
        let (l, r) = pan_gains(1.0, 1.0);
        assert!(l < 1e-6);
        assert!((r - 1.0).abs() < 1e-6);
    }

    #[test]
    fn track_gains_apply_volume_and_compensation() {
        let (l, r) = track_gains(1.0, 1.0, 0.0);
        assert!((l - r).abs() < 1e-6);
        let (half, _) = track_gains(0.5, 1.0, 0.0);
        assert!((half / l - 0.5).abs() < 1e-6);
        let (_, boosted) = track_gains(1.0, 2.0, 0.0);
        assert!((boosted - r * 2.0).abs() < 1e-6);
        // 非有限补偿值不能让节点增益变成 NaN。
        let (l, _) = track_gains(1.0, f32::NAN, 0.0);
        assert!(l.is_finite());
    }

    #[test]
    fn transport_accepts_bpm_and_sample_rate() {
        let t = Transport::new(
            Tick::ZERO,
            Some((Tick(0), Tick(3840))),
            Tick(3840),
            100.0,
            48_000,
        );
        assert!((t.ticks_per_sample() - 100.0 / 60.0 * PPQ as f64 / 48_000.0).abs() < 1e-12);
    }

    /// 只测调度/混音结构的工程：轨道没挂音源，不出声，也不需要音色库。
    fn silent_project() -> Project {
        use motiflow_core::project::{Clip, ClipId, Note, Track};
        use motiflow_core::time::TimeSignature;

        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 1);
        let mut track = Track::new(TrackId(1), "Lead", Instrument::Unloaded);
        track.volume = 1.0;
        track.pan = 0.0;
        let mut clip = Clip::new(ClipId(1), "Clip", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 110,
            length: Tick(480),
        });
        track.clips.push(clip);
        project.tracks.push(track);
        project
    }

    /// 会出声的工程：用 `motiflow-sfizz` 的正弦夹具。
    /// 内置合成器删掉之后，引擎里唯一能发声的音源就是 SFZ。
    /// 夹具不在（比如只 checkout 了部分目录）就跳过，别让测试假装通过。
    fn sounding_project() -> Option<Project> {
        let sfz = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../motiflow-sfizz/tests/fixtures/sine.sfz");
        if !sfz.is_file() {
            eprintln!("跳过：找不到 {}", sfz.display());
            return None;
        }
        let mut project = silent_project();
        project.tracks[0].instrument = Instrument::Sfizz { sfz_path: sfz };
        Some(project)
    }

    #[test]
    fn renderer_plays_sfz_track_and_stop_silences_it() {
        let Some(project) = sounding_project() else {
            return;
        };
        let (tracks, _) = build_tracks(&project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        let shared = Arc::new(Shared::default());
        shared.playing.store(true, Ordering::Relaxed);
        let transport = Transport::new(
            Tick::ZERO,
            project.loop_range,
            project.length,
            120.0,
            48_000,
        );
        let mut renderer = Renderer {
            transport,
            tracks,
            shared: Arc::clone(&shared),
            live: None,
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(48_000, Arc::new(project.meter.clone()), Tick::ZERO),
            limiter: Limiter::new(48_000),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };

        let mut peak = 0.0f32;
        for _ in 0..10 {
            renderer.render_chunk(512);
            for sample in &renderer.mix_l[..512] {
                peak = peak.max(sample.abs());
            }
        }
        assert!(peak > 0.001, "SFZ 轨没有出声，peak={peak}");
        assert!(shared.pos_milli.load(Ordering::Relaxed) > 0);

        // 停止并定位到 0：音频线程应 all_sound_off，随后段输出全零。
        shared.playing.store(false, Ordering::Relaxed);
        shared.seek_milli.store(0, Ordering::Relaxed);
        shared.seek_pending.store(true, Ordering::Relaxed);
        renderer.render_chunk(512);
        let peak_after = renderer.mix_l[..512]
            .iter()
            .fold(0.0f32, |acc, sample| acc.max(sample.abs()));
        assert!(peak_after < 1e-6, "停止后仍有残留，peak={peak_after}");
        assert_eq!(shared.voices.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn pause_silences_release_tail() {
        let Some(project) = sounding_project() else {
            return;
        };
        let (tracks, _) = build_tracks(&project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        let shared = Arc::new(Shared::default());
        shared.playing.store(true, Ordering::Relaxed);
        let transport = Transport::new(
            Tick::ZERO,
            project.loop_range,
            project.length,
            120.0,
            48_000,
        );
        let mut renderer = Renderer {
            transport,
            tracks,
            shared: Arc::clone(&shared),
            live: None,
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(48_000, Arc::new(project.meter.clone()), Tick::ZERO),
            limiter: Limiter::new(48_000),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };

        for _ in 0..8 {
            renderer.render_chunk(512);
        }
        assert!(shared.voices.load(Ordering::Relaxed) > 0);

        // 暂停：transport 停住，同时要求音频线程立刻 all_sound_off。
        shared.playing.store(false, Ordering::Relaxed);
        shared.silence_pending.store(true, Ordering::Relaxed);
        renderer.render_chunk(512);
        let peak_after = renderer.mix_l[..512]
            .iter()
            .fold(0.0f32, |acc, sample| acc.max(sample.abs()));
        assert!(peak_after < 1e-6, "暂停后仍有残留，peak={peak_after}");
        assert_eq!(shared.voices.load(Ordering::Relaxed), 0);
    }

    /// 用节拍器的 click 当信号源：不依赖 sfizz/采样库，无设备也能跑。
    fn click_renderer(project: &Project) -> (Arc<Shared>, Renderer) {
        let (tracks, _) = build_tracks(project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        let shared = Arc::new(Shared::default());
        shared.playing.store(true, Ordering::Relaxed);
        shared.metronome.store(true, Ordering::Relaxed);
        let transport = Transport::new(
            Tick::ZERO,
            project.loop_range,
            project.length,
            120.0,
            48_000,
        );
        let renderer = Renderer {
            transport,
            tracks,
            shared: Arc::clone(&shared),
            live: None,
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(48_000, Arc::new(project.meter.clone()), Tick::ZERO),
            limiter: Limiter::new(48_000),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };
        (shared, renderer)
    }

    fn chunk_peak(renderer: &Renderer) -> f32 {
        renderer.mix_l[..MAX_BLOCK]
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
    }

    fn render_samples(renderer: &mut Renderer, frames: usize) -> Vec<f32> {
        let mut rendered = vec![0.0; frames];
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(MAX_BLOCK);
            renderer.render_chunk(n);
            rendered[done..done + n].copy_from_slice(&renderer.mix_l[..n]);
            done += n;
        }
        rendered
    }

    fn publish_meter_map(shared: &Shared, map: MeterMap) {
        *shared.meter_map.lock().expect("测试里没人抢锁") = Some(Arc::new(map));
        shared.meter_map_gen.fetch_add(1, Ordering::Release);
    }

    #[test]
    fn master_gain_scales_output() {
        let project = Project::new(120.0, TimeSignature::new(4, 4), 1);
        let (_, mut plain) = click_renderer(&project);
        plain.render_chunk(MAX_BLOCK);
        let base = chunk_peak(&plain);
        assert!(base > 0.01, "节拍器没有出声，base={base}");

        let (shared, mut quieter) = click_renderer(&project);
        shared
            .master_gain
            .store(0.4f32.to_bits(), Ordering::Relaxed);
        quieter.render_chunk(MAX_BLOCK);
        let ratio = chunk_peak(&quieter) / base;
        assert!((ratio - 0.5).abs() < 1e-3, "主增益没生效：ratio={ratio}");
    }

    #[test]
    fn limiter_is_transparent_below_threshold() {
        let project = Project::new(120.0, TimeSignature::new(4, 4), 1);
        let (_, mut plain) = click_renderer(&project);
        plain.render_chunk(MAX_BLOCK);
        let base = chunk_peak(&plain);

        let (shared, mut limited) = click_renderer(&project);
        shared.limiter_on.store(true, Ordering::Relaxed);
        limited.render_chunk(MAX_BLOCK);
        assert!(
            (chunk_peak(&limited) - base).abs() < 1e-6,
            "没到阈值的信号被限幅器改了"
        );
        assert_eq!(
            f32::from_bits(shared.limiter_gr_db.load(Ordering::Relaxed)),
            0.0,
            "没压却报了增益衰减"
        );
    }

    #[test]
    fn loop_range_change_takes_effect_without_rebuild() {
        // 4 小节工程，先整首循环。
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
        project.loop_range = Some((Tick::ZERO, project.length));
        let (shared, mut renderer) = click_renderer(&project);
        shared.loop_enabled.store(true, Ordering::Relaxed);
        shared.loop_pending.store(true, Ordering::Relaxed);
        renderer.render_chunk(MAX_BLOCK);

        // 缩到第 2 小节（3840..7680）单小节循环，模拟拖标尺上的循环括号。
        let (start, end) = (3_840i64, 7_680i64);
        shared
            .loop_start_milli
            .store(start as u64 * 1000, Ordering::Relaxed);
        shared
            .loop_end_milli
            .store(end as u64 * 1000, Ordering::Relaxed);
        shared.loop_range_pending.store(true, Ordering::Release);

        let mut wrapped = false;
        let mut previous = start;
        for _ in 0..3_000 {
            renderer.render_chunk(MAX_BLOCK);
            let pos = shared.pos_milli.load(Ordering::Relaxed) as i64 / 1000;
            assert!(
                (start..=end + 40).contains(&pos),
                "播放头跑出新区间：{pos}（期望 {start}..{end}）"
            );
            if pos < previous {
                wrapped = true;
            }
            previous = pos;
        }
        assert!(wrapped, "改完循环区间后没有回绕");
    }

    #[test]
    fn changing_loop_range_rewinds_track_event_cursors() {
        // 必须用真实发声轨：Unloaded 的 skip_segment 会按段尾重算游标，
        // 恰好把这个漏音问题遮住。
        let Some(mut project) = sounding_project() else {
            return;
        };
        project.length = Tick(4 * 3_840);
        project.loop_range = Some((Tick::ZERO, project.length));
        let clip = &mut project.tracks[0].clips[0];
        clip.length = project.length;
        clip.notes = [0, 3_840, 7_680]
            .into_iter()
            .map(|at| motiflow_core::project::Note {
                at: Tick(at),
                key: 60,
                velocity: 100,
                length: Tick(480),
            })
            .collect();
        let (shared, mut renderer) = click_renderer(&project);

        // 进入第 2 小节：tick 0 / 3840 两个事件都已经越过。
        for _ in 0..200 {
            renderer.render_chunk(MAX_BLOCK);
        }
        // 游标按 TimedEvent 计数：tick 0 的 on/off + tick 3840 的 on。
        assert_eq!(renderer.tracks[0].timeline.cursor(), 3);

        // 把循环拉回第 1 小节。新区间起点的事件必须重新可调度，不能沿用
        // 旧位置留下的游标，否则第一圈完全漏掉它。
        shared.loop_start_milli.store(0, Ordering::Relaxed);
        shared.loop_end_milli.store(3_840_000, Ordering::Relaxed);
        shared.loop_range_pending.store(true, Ordering::Release);
        renderer.render_chunk(MAX_BLOCK);

        assert_eq!(
            renderer.tracks[0].timeline.cursor(),
            1,
            "折回后应重新触发 tick 0；游标仍停在旧位置就会漏音"
        );
    }

    #[test]
    fn moving_loop_forward_does_not_emit_events_before_its_start() {
        let Some(mut project) = sounding_project() else {
            return;
        };
        project.length = Tick(4 * 3_840);
        project.loop_range = Some((Tick::ZERO, project.length));
        let clip = &mut project.tracks[0].clips[0];
        clip.length = project.length;
        clip.notes = [0, 3_840]
            .into_iter()
            .map(|at| motiflow_core::project::Note {
                at: Tick(at),
                key: 60,
                velocity: 100,
                length: Tick(480),
            })
            .collect();
        let (shared, mut renderer) = click_renderer(&project);
        shared.metronome.store(false, Ordering::Relaxed);
        for _ in 0..20 {
            renderer.render_chunk(MAX_BLOCK);
        }

        // 跳到尚无音符的第 3 小节。旧的 note-off/on 不得被夹到块首聚发。
        shared.loop_start_milli.store(7_680_000, Ordering::Relaxed);
        shared.loop_end_milli.store(11_520_000, Ordering::Relaxed);
        shared.loop_range_pending.store(true, Ordering::Release);
        renderer.render_chunk(MAX_BLOCK);

        let peak = renderer.mix_l[..MAX_BLOCK]
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak < 1e-6, "新区间前的事件被聚到块首：peak={peak}");
        assert_eq!(shared.voices.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn stop_requests_the_latest_loop_start() {
        let shared = Shared::default();
        shared.playing.store(true, Ordering::Relaxed);
        shared.loop_start_milli.store(3_840_000, Ordering::Relaxed);
        shared.loop_end_milli.store(7_680_000, Ordering::Relaxed);

        Engine::request_stop(&shared);

        assert!(!shared.playing.load(Ordering::Relaxed));
        assert!(shared.seek_pending.load(Ordering::Relaxed));
        assert_eq!(shared.seek_milli.load(Ordering::Relaxed), 3_840_000);
    }

    #[test]
    fn stop_publishes_its_target_before_the_audio_thread_runs() {
        let shared = Shared::default();
        shared.pos_milli.store(12_345_000, Ordering::Relaxed);
        shared.loop_start_milli.store(3_840_000, Ordering::Relaxed);

        Engine::request_stop(&shared);

        assert_eq!(
            shared.pos_milli.load(Ordering::Relaxed),
            3_840_000,
            "下一帧 UI 不能重新读到停止前的位置"
        );
    }

    #[test]
    fn renderer_uses_the_meter_map_after_a_signature_change() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let change = Tick(4 * 3_840);
        project.meter.insert(change, TimeSignature::new(6, 8));
        project.length = Tick(30_000);
        let (_shared, mut renderer) = click_renderer(&project);

        // 从第 5 小节的 6/8 开始渲染。新表的第一拍之后 480 tick 就应有弱拍；
        // 旧实现只拿 tick 0 的 4/4，会一直等到 960 tick 后才敲。
        renderer.transport.seek(change);
        renderer.metronome.reset(change);
        let rendered = render_samples(&mut renderer, 12_200);
        let weak_beat = 12_001; // 480 tick / 0.04 tick/frame，再取 click 的第 2 个采样。
        assert!(
            rendered[weak_beat].abs() > 0.005,
            "6/8 的 480 tick 弱拍没有发声：sample={}",
            rendered[weak_beat]
        );
    }

    #[test]
    fn renderer_applies_tempo_change_at_block_boundary() {
        let project = Project::new(120.0, TimeSignature::new(4, 4), 4);
        let (shared, mut renderer) = click_renderer(&project);
        renderer.render_chunk(MAX_BLOCK);
        let first = shared.pos_milli.load(Ordering::Relaxed) as i64;

        *shared.tempo_map.lock().expect("测试里没人抢锁") =
            Some(Arc::new(TempoMap::constant(240.0)));
        shared.tempo_map_gen.fetch_add(1, Ordering::Relaxed);
        renderer.render_chunk(MAX_BLOCK);
        let second = shared.pos_milli.load(Ordering::Relaxed) as i64;

        // 120 BPM → 每块 20.48 tick；240 BPM → 每块 40.96 tick。
        assert!(
            (first - 20_480).abs() <= 1,
            "第一块播放头不对：{first} milli-tick"
        );
        assert!(
            (second - first - 40_960).abs() <= 2,
            "改速度后一块走了 {} milli-tick",
            second - first
        );
    }

    /// 回调里换速度表：旧表不 drop，交给下一块的控制线程回收（review #2）。
    #[test]
    fn renderer_hands_the_old_tempo_map_back_to_the_control_thread() {
        let project = Project::new(120.0, TimeSignature::new(4, 4), 4);
        let (shared, mut renderer) = click_renderer(&project);
        *shared.tempo_map.lock().unwrap() = Some(Arc::new(TempoMap::constant(240.0)));
        shared.tempo_map_gen.fetch_add(1, Ordering::Relaxed);

        renderer.render_chunk(MAX_BLOCK);
        assert!(
            renderer.tempo_retired.is_some(),
            "第一块：旧表应留在 renderer 里，不能在本线程 drop"
        );

        renderer.render_chunk(MAX_BLOCK);
        assert!(
            renderer.tempo_retired.is_none(),
            "第二块：旧表该交给 UI 线程"
        );
        assert!(
            shared.tempo_retired.lock().unwrap().is_some(),
            "UI 线程的回收槽应该拿到旧表"
        );
    }

    #[test]
    fn renderer_applies_a_meter_map_at_the_next_block() {
        let project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let (shared, mut renderer) = click_renderer(&project);
        renderer.render_chunk(MAX_BLOCK); // 当前位置 20.48 tick。
        publish_meter_map(&shared, MeterMap::constant(TimeSignature::new(6, 8)));

        let first = render_samples(&mut renderer, MAX_BLOCK);
        assert_eq!(
            renderer.metronome.meter_map().ts_at(Tick::ZERO),
            TimeSignature::new(6, 8),
            "下一块仍使用旧拍号表"
        );
        assert!(renderer.meter_retired.is_some(), "旧表不能在本块释放");
        let mut rendered = first;
        rendered.extend(render_samples(&mut renderer, 11_500 - MAX_BLOCK));
        // 新表下一拍是 480 tick；距第二块起点 459.52 tick = 11488 frame。
        assert!(
            rendered[11_489].abs() > 0.005,
            "播放中换 6/8 后，下一块没有按 480 tick 对齐：{}",
            rendered[11_489]
        );
    }

    #[test]
    fn renderer_hands_consecutive_old_meter_maps_back_to_the_control_thread() {
        let project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let (shared, mut renderer) = click_renderer(&project);
        publish_meter_map(&shared, MeterMap::constant(TimeSignature::new(6, 8)));
        renderer.render_chunk(MAX_BLOCK);
        assert!(renderer.meter_retired.is_some());

        renderer.render_chunk(MAX_BLOCK);
        let retired = shared
            .meter_retired
            .lock()
            .expect("测试里没人抢锁")
            .take()
            .expect("旧 4/4 表应交还控制线程");
        assert_eq!(retired.ts_at(Tick::ZERO), TimeSignature::new(4, 4));
        drop(retired); // 模拟 UI 线程回收。

        publish_meter_map(&shared, MeterMap::constant(TimeSignature::new(3, 4)));
        renderer.render_chunk(MAX_BLOCK);
        let retired = renderer.meter_retired.as_ref().expect("第二张旧表也要回收");
        assert_eq!(retired.ts_at(Tick::ZERO), TimeSignature::new(6, 8));
        assert!(shared.meter_retired.lock().unwrap().is_none());
    }

    #[test]
    fn loop_wrap_and_toggle_realign_to_the_local_meter() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let loop_start = Tick(3_840);
        let loop_end = Tick(6_720);
        project.meter.insert(loop_start, TimeSignature::new(6, 8));
        project.loop_range = Some((loop_start, loop_end));
        project.length = Tick(30_000);
        let (shared, mut renderer) = click_renderer(&project);
        renderer.transport.seek(loop_start);
        renderer.metronome.reset(loop_start);

        // 先关再开循环，控制块应重置到本地 6/8 小节，而不是沿用 4/4 网格。
        shared.loop_enabled.store(false, Ordering::Relaxed);
        shared.loop_pending.store(true, Ordering::Release);
        renderer.handle_control();
        shared.loop_enabled.store(true, Ordering::Relaxed);
        shared.loop_pending.store(true, Ordering::Release);
        renderer.handle_control();
        assert_eq!(renderer.transport.tick_f64(), loop_start.0 as f64);

        let rendered = render_samples(&mut renderer, 72_500);
        // 从下一拍到下一次回跳，拍距必须全是 480 tick。
        for (frame, accented) in [
            (12_001, false),
            (24_001, false),
            (36_001, false),
            (48_001, false),
            (60_001, false),
            // loop 尾按 frame 向上取整；回跳重音的第一个非零采样在 72002。
            (72_002, true),
        ] {
            let level = rendered[frame].abs();
            assert!(
                level > 0.005,
                "frame {frame} 缺少循环内拍点，邻域={:?}",
                &rendered[frame - 3..=frame + 3]
            );
            assert_eq!(
                level > 0.02,
                accented,
                "frame {frame} 的重音错误，level={level}"
            );
        }
    }

    #[test]
    fn zero_track_sentinel_does_not_underflow() {
        assert_eq!(decode_track_id(0), None);
        assert_eq!(decode_track_id(1), Some(TrackId(0)));
        assert_eq!(decode_track_id(8), Some(TrackId(7)));
    }

    #[test]
    fn live_note_plays_and_records_with_audio_timestamps() {
        let Some(mut project) = sounding_project() else {
            return;
        };
        project.tracks[0].clips.clear();
        let (tracks, _) = build_tracks(&project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        let (live_tx, live_rx) = crate::live::channel();
        let (record_tx, record_rx) = crate::record::channel();
        let shared = Arc::new(Shared::default());
        shared.playing.store(true, Ordering::Relaxed);
        shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        shared
            .record_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        let transport = Transport::new(
            Tick::ZERO,
            project.loop_range,
            project.length,
            120.0,
            48_000,
        );
        let mut renderer = Renderer {
            transport,
            tracks,
            shared: Arc::clone(&shared),
            live: Some(live_rx),
            recorded: Some(record_tx),
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(48_000, Arc::new(project.meter.clone()), Tick::ZERO),
            limiter: Limiter::new(48_000),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };

        live_tx.note_on(None, 60, 100);
        renderer.render_chunk(512);
        let peak = renderer.mix_l[..512]
            .iter()
            .fold(0.0f32, |acc, sample| acc.max(sample.abs()));
        assert!(peak > 0.001, "实时 Note On 没有出声，peak={peak}");
        assert!(shared.voices.load(Ordering::Relaxed) > 0);

        let recorded: Vec<_> = record_rx.drain().collect();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].kind, LiveEventKind::NoteOn);
        assert_eq!(recorded[0].at, Tick::ZERO);

        live_tx.note_off(None, 60);
        renderer.render_chunk(512);
        let recorded: Vec<_> = record_rx.drain().collect();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].kind, LiveEventKind::NoteOff);
        assert!(recorded[0].at > Tick::ZERO, "note-off 应带音频线程时间戳");

        // MIDI 断连常发生在事件风暴之后：普通队列已满，全局清音仍必须生效，
        // 而且要在这些已排队 Note On 之后执行，不能清完又被旧事件重新起音。
        shared.record_track.store(0, Ordering::Relaxed);
        assert!(live_tx.note_on(None, 60, 100));
        for _ in 1..1024 {
            assert!(live_tx.send(LiveEvent::control_change(None, 7, 100)));
        }
        assert!(live_tx.all_sound_off(None));
        renderer.render_chunk(512);
        let peak_after = renderer.mix_l[..512]
            .iter()
            .fold(0.0f32, |acc, sample| acc.max(sample.abs()));
        assert!(peak_after < 1e-6, "饱和队列后的清音残留：{peak_after}");
        assert_eq!(shared.voices.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn track_switch_note_off_survives_a_saturated_live_queue() {
        let Some(mut project) = sounding_project() else {
            return;
        };
        project.tracks[0].clips.clear();
        let (tracks, _) = build_tracks(&project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        let (live_tx, live_rx) = crate::live::channel();
        let mut shared = Shared::default();
        shared.configure_tracks(&project.tracks, &InstrumentGains::new());
        shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        let shared = Arc::new(shared);
        let mut renderer = Renderer {
            transport: Transport::new(
                Tick::ZERO,
                project.loop_range,
                project.length,
                120.0,
                48_000,
            ),
            tracks,
            shared: Arc::clone(&shared),
            live: Some(live_rx),
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(48_000, Arc::new(project.meter.clone()), Tick::ZERO),
            limiter: Limiter::new(48_000),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };

        assert!(live_tx.note_on(None, 60, 100));
        renderer.render_chunk(512);
        assert!(renderer.held.contains(TrackId(1), 60));
        assert!(shared.voices.load(Ordering::Relaxed) > 0);
        for _ in 0..1024 {
            assert!(live_tx.send(LiveEvent::control_change(None, 7, 100)));
        }

        assert!(
            !live_tx.note_off(None, 60),
            "夹具必须真的塞满普通队列，否则测不到切轨侧通道"
        );
        assert!(Engine::request_live_note_off(&shared, 0, 60));
        renderer.render_chunk(512);
        assert!(
            !renderer.held.contains(TrackId(1), 60),
            "即使还有 release 尾音，实时按键状态也必须立即释放"
        );
        // Note Off 允许音源自己的 release 尾音；继续渲染，确认它不是挂音。
        for _ in 0..128 {
            renderer.render_chunk(512);
        }
        let peak = renderer.mix_l[..512]
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!(peak < 1e-6, "切轨 release 结束后仍有声音：peak={peak}");
        assert_eq!(shared.voices.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn shared_track_state_drives_mute_and_solo() {
        let mut project = silent_project();
        let mut second = project.tracks[0].clone();
        second.id = TrackId(2);
        second.name = "Pad".to_owned();
        project.tracks.push(second);

        let (tracks, _) = build_tracks(&project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        let mut shared = Shared::default();
        shared.configure_tracks(&project.tracks, &InstrumentGains::new());
        let transport = Transport::new(
            Tick::ZERO,
            project.loop_range,
            project.length,
            120.0,
            48_000,
        );
        let mut renderer = Renderer {
            transport,
            tracks,
            shared: Arc::new(shared),
            live: None,
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(48_000, Arc::new(project.meter.clone()), Tick::ZERO),
            limiter: Limiter::new(48_000),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };

        renderer.apply_track_state();
        assert!(renderer.tracks[0].audible && renderer.tracks[1].audible);

        renderer.shared.track_muted[0].store(true, Ordering::Release);
        renderer.apply_track_state();
        assert!(!renderer.tracks[0].audible, "mute 没生效");
        assert!(renderer.tracks[1].audible);

        renderer.shared.track_muted[0].store(false, Ordering::Release);
        renderer.shared.track_solo[0].store(true, Ordering::Release);
        renderer.apply_track_state();
        assert!(renderer.tracks[0].audible);
        assert!(!renderer.tracks[1].audible, "solo 没让其它轨静音");

        renderer.shared.track_solo[1].store(true, Ordering::Release);
        renderer.apply_track_state();
        assert!(renderer.tracks[0].audible && renderer.tracks[1].audible);
    }

    #[test]
    fn shared_track_gain_follows_mix_atomics() {
        let project = silent_project();
        let (tracks, _) = build_tracks(&project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        let mut shared = Shared::default();
        shared.configure_tracks(&project.tracks, &InstrumentGains::new());
        let transport = Transport::new(
            Tick::ZERO,
            project.loop_range,
            project.length,
            120.0,
            48_000,
        );
        let mut renderer = Renderer {
            transport,
            tracks,
            shared: Arc::new(shared),
            live: None,
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(48_000, Arc::new(project.meter.clone()), Tick::ZERO),
            limiter: Limiter::new(48_000),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };

        renderer.apply_track_state();
        let base_l = renderer.tracks[0].gain_l;
        assert!(base_l > 0.0);

        renderer.shared.track_gain_l[0].store(0.0f32.to_bits(), Ordering::Release);
        renderer.apply_track_state();
        assert_eq!(renderer.tracks[0].gain_l, 0.0, "运行时音量没有生效");

        // 半个字写坏成 NaN 时保持上一次的增益，别把总线污染成 NaN。
        renderer.shared.track_gain_r[0].store(f32::NAN.to_bits(), Ordering::Release);
        renderer.apply_track_state();
        assert!(renderer.tracks[0].gain_r.is_finite());
        assert!(renderer.tracks[0].gain_r > 0.0);

        renderer.shared.track_gain_l[0].store((base_l * 0.5).to_bits(), Ordering::Release);
        renderer.apply_track_state();
        assert!((renderer.tracks[0].gain_l - base_l * 0.5).abs() < 1e-6);
    }

    #[test]
    #[ignore = "手动诊断：headroom 到底是被 sfizz 的 CC 曲线压掉，还是采样本身就这么小"]
    fn diagnose_sfizz_cc_level() {
        use motiflow_core::project::{Clip, ClipId, Note, Track};
        use motiflow_core::time::TimeSignature;
        use std::path::PathBuf;

        let sfz = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../vendor/pianos/headroom/Headroom Piano (NoFX).sfz");
        if !sfz.exists() {
            eprintln!("跳过：找不到 {}", sfz.display());
            return;
        }

        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 1);
        let mut track = Track::new(
            TrackId(1),
            "Piano",
            Instrument::Sfizz {
                sfz_path: sfz.clone(),
            },
        );
        track.volume = 1.0;
        track.pan = 0.0;
        let mut clip = Clip::new(ClipId(1), "Clip", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 100,
            length: Tick(1920),
        });
        track.clips.push(clip);
        project.tracks.push(track);

        let (mut tracks, _statuses) =
            build_tracks(&project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        let Source::Sfizz(synth) = &mut tracks[0].source else {
            panic!("没建成 sfizz 音源");
        };

        let probe = |synth: &mut SfizzSynth, label: &str, cc: Option<(u8, u8)>, vel: u8| {
            synth.all_sound_off();
            if let Some((controller, value)) = cc {
                synth.cc(0, controller, value);
            }
            synth.note_on(0, 60, vel);
            let mut l = vec![0.0f32; 512];
            let mut r = vec![0.0f32; 512];
            let mut peak = 0.0f32;
            for _ in 0..20 {
                l.fill(0.0);
                r.fill(0.0);
                synth.render(&mut l, &mut r).expect("渲染");
                for (a, b) in l.iter().zip(r.iter()) {
                    peak = peak.max(a.abs()).max(b.abs());
                }
            }
            println!("{label:<28} peak={peak:.4}");
        };

        probe(synth, "vel100 默认 CC", None, 100);
        probe(synth, "vel100 CC7=127", Some((7, 127)), 100);
        probe(synth, "vel100 CC7=127 CC11=127", Some((11, 127)), 100);
        for vel in [40u8, 60, 72, 90, 106, 120, 127] {
            probe(synth, &format!("vel{vel}"), None, vel);
        }
    }

    #[test]
    fn sfizz_track_renders_through_block_scheduler() {
        use motiflow_core::project::{Clip, ClipId, Note, Track};
        use motiflow_core::time::TimeSignature;
        use std::path::PathBuf;

        let sfz = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../motiflow-sfizz/tests/fixtures/sine.sfz");
        if !sfz.exists() {
            eprintln!("跳过 sfizz 引擎测试：找不到 {}", sfz.display());
            return;
        }

        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 1);
        let mut track = Track::new(
            TrackId(1),
            "Sine",
            Instrument::Sfizz {
                sfz_path: sfz.clone(),
            },
        );
        track.volume = 1.0;
        track.pan = 0.0;
        let mut clip = Clip::new(ClipId(1), "Clip", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 110,
            length: Tick(480),
        });
        track.clips.push(clip);
        project.tracks.push(track);

        let (tracks, statuses) = build_tracks(&project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        match &statuses[0].source {
            SourceStatus::Sfizz { regions } => assert_eq!(*regions, 1),
            SourceStatus::Offline { error } => {
                eprintln!("跳过 sfizz 引擎测试：{error}");
                return;
            }
            SourceStatus::Unloaded => panic!("SFZ 轨被错误地建成未加载音源"),
        }

        let shared = Arc::new(Shared::default());
        shared.playing.store(true, Ordering::Relaxed);
        let transport = Transport::new(
            Tick::ZERO,
            project.loop_range,
            project.length,
            120.0,
            48_000,
        );
        let mut renderer = Renderer {
            transport,
            tracks,
            shared,
            live: None,
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(48_000, Arc::new(project.meter.clone()), Tick::ZERO),
            limiter: Limiter::new(48_000),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };

        let mut peak = 0.0f32;
        for _ in 0..30 {
            renderer.render_chunk(512);
            for sample in &renderer.mix_l[..512] {
                peak = peak.max(sample.abs());
            }
        }
        assert!(peak > 0.001, "sfizz 轨道没有出声，peak={peak}");
    }

    #[test]
    fn renderer_mixes_metronome_without_tracks() {
        use motiflow_core::time::TimeSignature;

        let project = Project::new(120.0, TimeSignature::new(4, 4), 1);
        let (tracks, _) = build_tracks(&project, 48_000, MAX_BLOCK, &InstrumentGains::new());
        let shared = Arc::new(Shared::default());
        shared.playing.store(true, Ordering::Relaxed);
        shared.metronome.store(true, Ordering::Relaxed);
        let transport = Transport::new(
            Tick::ZERO,
            project.loop_range,
            project.length,
            120.0,
            48_000,
        );
        let mut renderer = Renderer {
            transport,
            tracks,
            shared,
            live: None,
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(48_000, Arc::new(project.meter.clone()), Tick::ZERO),
            limiter: Limiter::new(48_000),
            limiter_gr_db: 0.0,
            frames_since_publish: 0,
            level_acc: 0.0,
            peak_l: 0.0,
            peak_r: 0.0,
            auditions: Auditions::default(),
            held: HeldKeys::default(),
            tempo_gen: 0,
            tempo_retired: None,
            meter_gen: 0,
            meter_retired: None,
        };
        renderer.render_chunk(512);
        let peak = renderer.mix_l[..512]
            .iter()
            .fold(0.0f32, |acc, sample| acc.max(sample.abs()));
        assert!(peak > 0.01, "节拍器没有混进总线，peak={peak}");
    }

    #[test]
    fn meter_changes_do_not_move_note_scheduling() {
        use motiflow_core::project::{Clip, ClipId, Note};

        let Some(mut plain) = sounding_project() else {
            return;
        };
        let change = Tick(15_360);
        let mut late = Clip::new(ClipId(2), "After meter change", change, Tick(2_880));
        late.notes.push(Note {
            at: change,
            key: 67,
            velocity: 100,
            length: Tick(480),
        });
        plain.tracks[0].clips.push(late);
        plain.length = Tick(30_000);
        let mut changed = plain.clone();
        changed.meter.insert(change, TimeSignature::new(6, 8));

        let plain = Engine::render_offline(&plain, 48_000, 8.1).expect("恒定拍号渲染");
        let changed = Engine::render_offline(&changed, 48_000, 8.1).expect("变拍渲染");
        assert!(plain.peak > 0.001, "测试必须真的渲染音符");
        let mismatch = plain
            .left
            .iter()
            .zip(&changed.left)
            .position(|(a, b)| a != b);
        let detail = mismatch.map(|frame| (frame, plain.left[frame], changed.left[frame]));
        assert!(
            mismatch.is_none(),
            "变拍不能移动左声道音符事件，首个差异={detail:?}"
        );
        let mismatch = plain
            .right
            .iter()
            .zip(&changed.right)
            .position(|(a, b)| a != b);
        assert!(
            mismatch.is_none(),
            "变拍不能移动右声道音符事件，首个差异 frame={mismatch:?}"
        );
    }

    #[test]
    fn public_offline_render_returns_signal() {
        let Some(project) = sounding_project() else {
            return;
        };
        let out = Engine::render_offline(&project, 48_000, 0.1).expect("离线渲染");
        assert_eq!(out.frames, 4_800);
        assert!(out.peak > 0.001, "离线渲染 peak={}", out.peak);
        assert!(out.rms > 0.0);
        assert!(out.left.iter().any(|sample| sample.abs() > 0.0));
        assert_eq!(out.statuses.len(), 1);
    }
}
