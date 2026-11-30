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

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use motiflow_core::performance::{
    AutomationPoint, AutomationShape, AutomationTarget, ExpressionTarget, TrackAutomationLane,
};
use motiflow_core::project::{Instrument, Project, TrackId, TrackKind};
use motiflow_core::schedule::{EventKind, TimedEvent, flatten_track};
use motiflow_core::time::{MeterMap, PPQ, TempoMap, Tick, TimeSignature};
use motiflow_sfizz::{SfizzLibrary, SfizzSynth};

use crate::audition::{Auditions, HELD_SLOTS, HeldKeys, SLOTS as AUDITION_SLOTS};
use crate::ipc::StateDirs;
use crate::limiter::Limiter;
use crate::live::{
    LiveControlState, LiveDropStats, LiveEvent, LiveEventKind, LiveReceiver, LiveSender,
};
use crate::metronome::Metronome;
use crate::record::{RecordReceiver, RecordSender, RecordedEvent, RecordedKind};
use crate::timeline::{Segment, SegmentTime, TrackTimeline, Transport};
use crate::wav::{self, DecodedAudio};

/// sfizz 预分配块大小。cpal 回调再大也会被切成这个尺寸。
const MAX_BLOCK: usize = 512;
/// 一个块里一轨最多能排队的实时事件数。与实时 FIFO 的容量一致
/// （`crate::live` 的 `CAPACITY`）：一整个 FIFO 都被同一轨占满也不会溢出。
const MAX_LIVE_COMMANDS: usize = 1024;
/// 队列饱和时**也必须**送达的命令预留量：最终 CC/Bend 状态（每块最多 128 个
/// 控制器 + 1 个弯音）、可靠 NoteOff 位图（128 键）、试听收尾。
///
/// 实时事件只允许占前 [`MAX_LIVE_COMMANDS`] 个位置，所以这块永远有空位——
/// 「队列饱和时最终状态可靠收敛、可靠 NoteOff 不丢」靠的就是这个预留。
const MAX_RELIABLE_COMMANDS: usize = 512;
/// 每轨命令缓冲的固定容量（预分配，音频回调里永不增长）。
const MAX_BODY_COMMANDS: usize = MAX_LIVE_COMMANDS + MAX_RELIABLE_COMMANDS;
/// 段首命令里「安全值」的条数：踏板抬起（CC64=0）+ 弯音回中，见
/// [`TrackNode::panic`] 与 [`Renderer::handle_live_resets`]。
const MAX_HEAD_SAFETY_COMMANDS: usize = 2;
/// 段首命令里时间线 chase 的条数：[`TrackTimeline::chase_values`] 固定给 4 条。
const MAX_HEAD_CHASE_COMMANDS: usize = 4;
/// **一次**实时层复位（切监听轨）最多排多少条段首命令：
/// 旧监听轨上全部实时按住的键逐键 NoteOff（[`HELD_SLOTS`] 个，见
/// [`Renderer::handle_live_resets`]）+ 安全值 + 时间线 chase。
///
/// 这个数必须按真实最大命令数算：旧实现的段首队列只有 16 格，32 个 NoteOff
/// 就把队列塞满，后面的 CC64/Bend 安全值和 chase 被静默丢弃，于是「切了监听轨
/// 还挂着音、踏板/弯音残留」。
const MAX_HEAD_RESET_COMMANDS: usize =
    HELD_SLOTS + MAX_HEAD_SAFETY_COMMANDS + MAX_HEAD_CHASE_COMMANDS;
/// 段首命令（实时层复位 → 清音安全值 → chase）的固定容量：每个渲染段开头按插入
/// 顺序一次性下发，之后再清空。
///
/// 按**两代**预留：段尾（循环回绕、播完、seek）调用的 [`TrackNode::panic`] 会把
/// 安全值停在 `head` 里等下一块——那时本块往往已经没有下一段可以落它了。所以
/// 下一块可能是「遗留的安全值 + 之后的 chase（≤6 条）」叠上「恢复播放的 chase
/// （4 条）+ 一次实时层复位（[`MAX_HEAD_RESET_COMMANDS`] 条）」。给两代就不会
/// 让跨块遗留挤掉下一次的安全命令。
const MAX_HEAD_COMMANDS: usize = 2 * MAX_HEAD_RESET_COMMANDS;
/// 编译期护栏：一次复位 + 一整代遗留（安全值 + chase）必须装得下。
const _: () = assert!(
    MAX_HEAD_COMMANDS
        >= MAX_HEAD_RESET_COMMANDS + MAX_HEAD_SAFETY_COMMANDS + MAX_HEAD_CHASE_COMMANDS
);
/// 主输出增益的默认值（线性，1.0 = 0 dB）。
///
/// 这不是「安全余量」的魔法数：它只是主推子的初始位置，用户可以在设置/状态栏里改，
/// 削顶由限幅器和过载灯负责。默认回放不该凭空比源文件小一截。
pub const DEFAULT_MASTER_GAIN: f32 = 1.0;
/// 原子量发布间隔（frame）。UI 每帧读取，不需要每个采样都写。
const PUBLISH_EVERY: u64 = 512;
/// 单轨换音源后，控制线程等待音频线程在块边界确认应用的上限。
const SOURCE_SWAP_TIMEOUT: Duration = Duration::from_secs(3);

/// 一个可选的输出设备。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OutputDeviceInfo {
    pub index: usize,
    pub name: String,
    pub is_default: bool,
}

/// 创建引擎时的设备/流配置。默认值会选系统默认输出。
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EngineOptions {
    /// `output_devices()` 返回的下标；`None` 用系统默认设备。
    pub device_index: Option<usize>,
    /// 覆盖默认采样率；设备不支持时返回错误。
    pub sample_rate: Option<u32>,
    /// 固定缓冲帧数；`None` 用后端默认值。
    pub buffer_size: Option<u32>,
    /// 音频片段相对路径的解析基准（工程文件所在目录）。
    /// 不进配置文件、不参与相等性语义之外的音频线程逻辑。
    #[serde(default)]
    pub project_dir: Option<std::path::PathBuf>,
}

/// 轨道音源在运行时的实际状态。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SourceStatus {
    Sfizz {
        regions: i32,
    },
    /// VST3 乐器已加载。
    Vst3 {
        name: String,
        latency: u32,
    },
    /// 轨道还没挂音源。
    Unloaded,
    /// 音频轨：已加载的片段数 / 文件缺失或读不出来的片段数。
    Audio {
        clips: usize,
        missing: usize,
    },
    /// SFZ 找不到/DLL 加载失败等。轨道保留在工程里，但不发声。
    Offline {
        error: String,
    },
}

/// 控制线程可读的轨道状态。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

/// 一条自动化车道能在音频线程里无锁更新的最大点数。
///
/// 典型手工车道只有几个到几十个点；超过这里只保留前 N 个，避免为极端工程
/// 在音频回调里分配。工程数据本身不受影响，重新建引擎时仍会读完整列表。
const MAX_AUTOMATION_POINTS: usize = 1024;

/// 无锁的自动化车道快照。
///
/// UI 线程写、音频线程读。写用 seqlock（奇数表示正在写），读失败就等下一块；
/// 音频线程不分配、不加锁、不阻塞。值以 f32 位模式存，tick 用 i64，shape 用 u8。
struct AutomationBuffer {
    seq: AtomicU32,
    len: AtomicU32,
    ticks: Box<[AtomicI64]>,
    values: Box<[AtomicU32]>,
    shapes: Box<[AtomicU8]>,
}

impl AutomationBuffer {
    fn new(lane: Option<&TrackAutomationLane>) -> Self {
        let buffer = Self {
            seq: AtomicU32::new(0),
            len: AtomicU32::new(0),
            ticks: (0..MAX_AUTOMATION_POINTS)
                .map(|_| AtomicI64::new(0))
                .collect(),
            values: (0..MAX_AUTOMATION_POINTS)
                .map(|_| AtomicU32::new(0.0f32.to_bits()))
                .collect(),
            shapes: (0..MAX_AUTOMATION_POINTS)
                .map(|_| AtomicU8::new(1))
                .collect(),
        };
        buffer.write(lane);
        buffer
    }

    /// 整条车道替换。写期间 seq 为奇数；音频线程读到奇数或前后不一致就跳过。
    fn write(&self, lane: Option<&TrackAutomationLane>) {
        let seq = self.seq.load(Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(1), Ordering::Release);
        let points = lane.map_or(&[][..], |lane| lane.points.as_slice());
        let len = points.len().min(MAX_AUTOMATION_POINTS);
        for (index, point) in points[..len].iter().enumerate() {
            self.ticks[index].store(point.at.0, Ordering::Relaxed);
            self.values[index].store(point.value.to_bits(), Ordering::Relaxed);
            self.shapes[index].store(
                match point.shape {
                    AutomationShape::Step => 0,
                    AutomationShape::Linear => 1,
                },
                Ordering::Relaxed,
            );
        }
        self.len.store(len as u32, Ordering::Relaxed);
        self.seq.store(seq.wrapping_add(2), Ordering::Release);
    }

    /// 拷到调用方预分配的 Vec。返回 false 表示这一块遇到写者，下一块再试。
    fn read_into(&self, out: &mut Vec<AutomationPoint>) -> bool {
        let seq = self.seq.load(Ordering::Acquire);
        if seq & 1 != 0 {
            return false;
        }
        let len = self.len.load(Ordering::Relaxed) as usize;
        if len > MAX_AUTOMATION_POINTS {
            return false;
        }
        // 栈上暂存，确认没有撕裂后再一次性拷进 Vec；Vec 的容量在建轨时已留够。
        let mut scratch = [AutomationPoint {
            at: Tick(0),
            value: 0.0,
            shape: AutomationShape::Linear,
        }; MAX_AUTOMATION_POINTS];
        for (index, slot) in scratch.iter_mut().enumerate().take(len) {
            let value = f32::from_bits(self.values[index].load(Ordering::Relaxed));
            if !value.is_finite() {
                return false;
            }
            *slot = AutomationPoint {
                at: Tick(self.ticks[index].load(Ordering::Relaxed)),
                value,
                shape: if self.shapes[index].load(Ordering::Relaxed) == 0 {
                    AutomationShape::Step
                } else {
                    AutomationShape::Linear
                },
            };
        }
        if self.seq.load(Ordering::Acquire) != seq {
            return false;
        }
        out.clear();
        out.extend_from_slice(&scratch[..len]);
        true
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
    /// 实时层认为还按着的键数（`HeldKeys` 的条目数）。
    ///
    /// 和 `voices` 一起看才能给挂音定性：`held > 0` 说明 Note Off 没到音频线程，
    /// `held == 0` 而 `voices > 0` 说明 Note Off 到了、音源自己没停。
    held_notes: AtomicU32,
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
    /// 每轨推子/声像的当前值（不带音源校准增益）。自动化求值要用它们
    /// 作为“没有自动化点时”的基准，所以不能只存展开后的左右增益。
    track_volume: Vec<AtomicU32>,
    track_pan: Vec<AtomicU32>,
    /// 每轨的音源校准增益（线性）。和音量/声像分开存：`set_track_mix` 可以在
    /// 运行时换音源校准值，而 `gains_at` 每块重新求值时读的就是这份值，
    /// 不会退回建引擎那一刻的旧校准。
    track_instrument_gain: Vec<AtomicU32>,
    /// 每轨音量/声像自动化的无锁快照。顺序与 `Project::tracks` 一致。
    track_automation_volume: Vec<AutomationBuffer>,
    track_automation_pan: Vec<AutomationBuffer>,
    /// 切监听轨时要求该轨做一次**实时层**复位：放掉实时按住的键、把实时
    /// CC64/Bend 拨回安全值，然后按播放头重新 chase 时间线状态。
    /// 注意这里**不**做 all-sound-off：旧监听轨上正在播的时间线音符必须继续响。
    track_live_reset: Vec<AtomicBool>,
    /// 切轨时必须可靠送达的实时 Note Off：每轨 128 键，两个字各管 64 键。
    /// 重复松同一键只会合并置位，不占普通事件队列，也不会误伤其它轨道。
    track_note_off: Vec<[AtomicU64; 2]>,
    /// 实时 CC/弯音的最终状态：队列可以丢中间值，最终值不能丢。
    live_control: Arc<LiveControlState>,
    /// 当前监听轨（实时演奏落点），存 `TrackId + 1`，0 表示没有。
    monitor_track: AtomicU64,
    /// 当前录音目标轨，存 `TrackId + 1`，0 表示未录音。
    record_track: AtomicU64,
    /// 录音时临时静音工程回放，避免内录/麦克风把自身输出录进去。
    record_mute: AtomicBool,
    /// 预备拍：音频线程按住 transport 只敲节拍器。
    /// 单位 tick × 1000；`count_in_done` 只用于诊断/测试。
    count_in_active: AtomicBool,
    count_in_start_milli: AtomicU64,
    count_in_tick_milli: AtomicU64,
    count_in_end_milli: AtomicU64,
    count_in_done: AtomicBool,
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
    /// 控制线程加载好的替换音源；音频线程在块边界取走并换进指定轨道。
    /// 换单轨音源不能重建整个引擎，否则其它轨的 Kontakt 实例和窗口都会被销毁。
    pending_source: Mutex<Option<PendingSource>>,
    /// 音频线程换下来的旧音源：插件 destroy 可能阻塞，绝不能落在回调里。
    retired_source: Mutex<Option<Source>>,
    /// 最近一次已换上的音源代号；控制线程用它确认替换真的落地。
    source_applied: AtomicU64,
    /// 控制线程预排好的单轨时间线；音频线程在块边界换上，不重载音源。
    pending_timeline: Mutex<Option<PendingTimeline>>,
    /// 音频线程换下来的旧时间线：里面是 `Vec`/`Arc`，不能在回调里释放。
    retired_timeline: Mutex<Option<TrackTimeline>>,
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
            held_notes: AtomicU32::new(0),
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
            track_volume: Vec::new(),
            track_pan: Vec::new(),
            track_instrument_gain: Vec::new(),
            track_automation_volume: Vec::new(),
            track_automation_pan: Vec::new(),
            track_live_reset: Vec::new(),
            track_note_off: Vec::new(),
            live_control: Arc::new(LiveControlState::new(0)),
            monitor_track: AtomicU64::new(0),
            record_track: AtomicU64::new(0),
            record_mute: AtomicBool::new(false),
            count_in_active: AtomicBool::new(false),
            count_in_start_milli: AtomicU64::new(0),
            count_in_tick_milli: AtomicU64::new(0),
            count_in_end_milli: AtomicU64::new(0),
            count_in_done: AtomicBool::new(false),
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
            pending_source: Mutex::new(None),
            retired_source: Mutex::new(None),
            source_applied: AtomicU64::new(0),
            pending_timeline: Mutex::new(None),
            retired_timeline: Mutex::new(None),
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
        self.track_volume = tracks
            .iter()
            .map(|track| AtomicU32::new(track.volume.clamp(0.0, 2.0).to_bits()))
            .collect();
        self.track_pan = tracks
            .iter()
            .map(|track| AtomicU32::new(track.pan.clamp(-1.0, 1.0).to_bits()))
            .collect();
        self.track_instrument_gain = tracks
            .iter()
            .map(|track| AtomicU32::new(gains.for_track(track).to_bits()))
            .collect();
        self.track_automation_volume = tracks
            .iter()
            .map(|track| AutomationBuffer::new(track.automation_lane(AutomationTarget::Volume)))
            .collect();
        self.track_automation_pan = tracks
            .iter()
            .map(|track| AutomationBuffer::new(track.automation_lane(AutomationTarget::Pan)))
            .collect();
        self.track_live_reset = tracks.iter().map(|_| AtomicBool::new(false)).collect();
        self.track_peak = tracks.iter().map(|_| AtomicU32::new(0)).collect();
        self.track_note_off = tracks
            .iter()
            .map(|_| std::array::from_fn(|_| AtomicU64::new(0)))
            .collect();
    }

    /// 结构热同步时按新轨道表重建共享面。
    ///
    /// 回调此刻不在跑（Renderer 已被交接出来），所以这里可以放心建新的
    /// `Vec<Atomic*>`。所有标量状态从旧 `Shared` 原样搬过来；每轨状态按
    /// `TrackId` 对齐，绝不能按槽位复制——删掉中间一轨后，槽位会整体错开。
    fn rebuild_for_tracks(
        old: &Shared,
        old_ids: &[TrackId],
        project: &Project,
        gains: &InstrumentGains,
    ) -> Shared {
        let tracks = &project.tracks;
        let mut shared = Shared {
            live_control: Arc::new(LiveControlState::new(tracks.len())),
            ..Shared::default()
        };
        shared.configure_tracks(tracks, gains);

        macro_rules! copy_atomic {
            ($($field:ident),* $(,)?) => {
                $(shared.$field.store(old.$field.load(Ordering::Relaxed), Ordering::Relaxed);)*
            };
        }
        copy_atomic!(
            playing,
            pos_milli,
            seek_milli,
            seek_pending,
            seek_wrap,
            level_micros,
            master_peak_l,
            master_peak_r,
            voices,
            held_notes,
            metronome,
            metro_gain,
            loop_enabled,
            loop_pending,
            loop_start_milli,
            loop_end_milli,
            loop_range_pending,
            monitor_track,
            record_track,
            record_mute,
            count_in_active,
            count_in_start_milli,
            count_in_tick_milli,
            count_in_end_milli,
            count_in_done,
            silence_pending,
            master_gain,
            limiter_on,
            limiter_gr_db,
            source_applied,
            tempo_map_gen,
            meter_map_gen,
        );
        // 速度/拍号表本身是 Arc：沿用同一份，回调不会因为换代重新分配。
        if let Ok(slot) = old.tempo_map.lock()
            && let Some(map) = slot.as_ref()
        {
            shared.tempo_map = Mutex::new(Some(Arc::clone(map)));
        }
        if let Ok(slot) = old.meter_map.lock()
            && let Some(map) = slot.as_ref()
        {
            shared.meter_map = Mutex::new(Some(Arc::clone(map)));
        }
        // 每轨最终 CC/弯音：按 TrackId 搬，顺序变了也不会错配。
        for (index, track) in tracks.iter().enumerate() {
            if let Some(old_index) = old_ids.iter().position(|id| *id == track.id) {
                shared
                    .live_control
                    .copy_track_state(&old.live_control, old_index, index);
            }
        }
        shared.live_control.copy_monitor_state(&old.live_control);
        shared
    }

    /// 运行时改一轨的音量/声像/音源校准增益。只写原子量，下一音频块生效。
    ///
    /// `volume` / `pan` 是手动基准（自动化没有点时用它），`gain` 是音源的线性
    /// 补偿。三者分开存：`gains_at` 每块按「自动化 → 推子/声像 + 校准」重新
    /// 求值，这样换音源校准值时不会退回建引擎那一刻的旧值。
    fn set_track_mix(&self, index: usize, volume: f32, gain: f32, pan: f32) {
        // 校准增益先归一化再展开，避免「展开后的左右增益用 0、原子量却存 1.0」
        // 这种自相矛盾的状态（`InstrumentGains` 也把 ≤0/非有限值当 1.0）。
        let gain = if gain.is_finite() && gain > 0.0 {
            gain
        } else {
            1.0
        };
        let (l, r) = track_gains(volume, gain, pan);
        if let Some(slot) = self.track_gain_l.get(index) {
            slot.store(l.to_bits(), Ordering::Release);
        }
        if let Some(slot) = self.track_gain_r.get(index) {
            slot.store(r.to_bits(), Ordering::Release);
        }
        if let Some(slot) = self.track_volume.get(index) {
            slot.store(volume.clamp(0.0, 2.0).to_bits(), Ordering::Release);
        }
        if let Some(slot) = self.track_pan.get(index) {
            slot.store(pan.clamp(-1.0, 1.0).to_bits(), Ordering::Release);
        }
        if let Some(slot) = self.track_instrument_gain.get(index) {
            slot.store(gain.to_bits(), Ordering::Release);
        }
    }

    /// 请求某条轨做一次实时层复位（切监听轨时给**旧**监听轨用）。
    ///
    /// 只释放实时按住的键并把实时 CC64/Bend 拨回安全值，随后音频线程会按
    /// 当前播放头重新 chase 时间线状态；绝不清掉时间线正在响的音符。
    fn request_live_reset(&self, index: usize) {
        if let Some(flag) = self.track_live_reset.get(index) {
            flag.store(true, Ordering::Release);
        }
    }
}

/// 音源校准增益表：`.sfz` 路径 → 线性增益。
///
/// 增益是**音源**的属性，不存进工程（`Track` 里没有这个字段）：引擎每次建轨时按
/// 路径查表。表由 UI 层从登记表 `instruments.json` 生成，音频层不认识 UI。
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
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
            Instrument::Vst3 { plugin_path } => self.map.get(plugin_path).copied().unwrap_or(1.0),
            Instrument::Unloaded => 1.0,
        }
    }
}

/// 一个已经解码/重采样好的音频片段。所有时间位置都在**引擎采样率**下。
struct AudioSegmentNode {
    start_tick: f64,
    source_frame: u64,
    frames: u64,
    data: Arc<DecodedAudio>,
    data_frames: u64,
    channels: u16,
    gain: f32,
    fade_in_frames: f64,
    fade_out_frames: f64,
}

/// 音频轨在音频线程里的混音节点。MIDI 时间线保持空。
struct AudioTrackNode {
    segments: Vec<AudioSegmentNode>,
    stereo: bool,
    sample_rate: u32,
}

impl AudioTrackNode {
    /// 把当前段里有声音的采样叠进 scratch。`start_tick` 是段首的工程 tick。
    ///
    /// 每个片段起点用当前 `TempoMap` 换算成秒：改 BPM 后片段跟着走，采样不拉伸。
    fn render(
        &mut self,
        start_tick: f64,
        frames: usize,
        tempo: &TempoMap,
        sample_rate: u32,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        if frames == 0 || sample_rate == 0 {
            return;
        }
        // scratch 在轨道里跨块复用。这里必须先把本块清零，后面的多个片段再在
        // 同一块内叠加；否则上一块的尾部会逐块累积，正弦波也会变成削顶蜂鸣。
        out_l[..frames].fill(0.0);
        out_r[..frames].fill(0.0);
        let dt = 1.0 / f64::from(sample_rate);
        let seg_sec = tempo.tick_to_sec_f(start_tick);
        let seg_end = seg_sec + frames as f64 * dt;
        for segment in &self.segments {
            let clip_sec = tempo.tick_to_sec_f(segment.start_tick);
            let clip_end = clip_sec + segment.frames as f64 * dt;
            if clip_end <= seg_sec || clip_sec >= seg_end {
                continue;
            }
            for (offset, (l, r)) in out_l.iter_mut().zip(out_r.iter_mut()).enumerate() {
                let t = seg_sec + offset as f64 * dt;
                if t < clip_sec || t >= clip_end {
                    continue;
                }
                let local = (t - clip_sec) * f64::from(sample_rate);
                let pos = segment.source_frame as f64 + local;
                let i0 = pos.floor() as usize;
                if i0 + 1 >= segment.data_frames as usize {
                    continue;
                }
                let frac = (pos - i0 as f64) as f32;
                let ch = usize::from(segment.channels);
                let sample = |index: usize, channel: usize| {
                    let at = index * ch + channel.min(ch - 1);
                    segment.data.samples.get(at).copied().unwrap_or(0.0)
                };
                let (s_l, s_r) = if ch >= 2 {
                    let a = sample(i0, 0);
                    let b = sample(i0 + 1, 0);
                    let l0 = a + (b - a) * frac;
                    let a = sample(i0, 1);
                    let b = sample(i0 + 1, 1);
                    let r0 = a + (b - a) * frac;
                    (l0, r0)
                } else {
                    let a = sample(i0, 0);
                    let b = sample(i0 + 1, 0);
                    let mono = a + (b - a) * frac;
                    (mono, mono)
                };
                let mut fade = 1.0f32;
                if segment.fade_in_frames > 0.0 {
                    fade = fade.min((local / segment.fade_in_frames) as f32);
                }
                if segment.fade_out_frames > 0.0 {
                    let left = segment.frames as f64 - local;
                    fade = fade.min((left / segment.fade_out_frames) as f32);
                }
                let gain = segment.gain * fade.clamp(0.0, 1.0);
                *l += s_l * gain;
                *r += s_r * gain;
            }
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
    /// 推子 × 声像展开后的左右增益（不带音源校准；校准在 `instrument_gain`）。
    gain_l: f32,
    gain_r: f32,
    /// 实际下发到混音的左右增益。没有自动化时等于 `gain_l/r`；
    /// 有自动化时按播放位置求值，并在块内线性过渡（避免拉链噪声）。
    applied_l: f32,
    applied_r: f32,
    ramp_to: Option<(f32, f32)>,
    instrument_gain: f32,
    volume: f32,
    pan: f32,
    automation_volume: Option<TrackAutomationLane>,
    automation_pan: Option<TrackAutomationLane>,
    /// 音频线程上次读到的自动化快照序号。相同就跳过整条拷贝。
    automation_volume_seq: u32,
    automation_pan_seq: u32,
    /// seek / 循环回绕后要补发的 CC / 弯音状态。
    chase_pending: bool,
    /// 本块攒下的、带块内 offset 的 MIDI 命令（预分配）。见 [`MidiQueue`]。
    commands: MidiQueue,
    /// 换下来的旧音源：先在这里等一个块，再交给控制线程释放。
    /// 插件 destroy 可能阻塞，绝不能直接在音频回调里 drop。
    retired_source: Option<Source>,
    /// 换下来的旧时间线：里面是 `Vec`/`Arc`，同样先交给控制线程再释放。
    retired_timeline: Option<TrackTimeline>,
    /// 音频轨的采样片段；MIDI 轨为 `None`。
    audio: Option<AudioTrackNode>,
    audible: bool,
    /// 自上次 publish 以来本轨的 post-fader 峰值。
    peak: f32,
}

/// 结构热同步的预加载产物。
///
/// 慢操作（加载 VST3/SFZ、解码音频片段、展开时间线）全部在交接 Renderer
/// **之前**完成；交接期间只做节点组装，最长也就是几十毫秒。
struct PreparedTrack {
    id: TrackId,
    timeline: TrackTimeline,
    source: Option<Source>,
    status: SourceStatus,
    editor: Option<BuiltEditor>,
    audio: Option<AudioTrackNode>,
    audible: bool,
}

/// 测试用探针音源记录下的事件。
///
/// 切监听轨有没有清音、恢复播放有没有重新 chase、实时事件的块内 offset 是多少
/// ——这些行为只有「音源收到了什么」才看得出来。探针把它们记下来，测试就能在
/// 纯内存里断言，既不依赖声卡，也不依赖 sfizz 的内部状态。
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceEvent {
    NoteOn {
        offset: u32,
        key: u8,
        velocity: u8,
    },
    NoteOff {
        offset: u32,
        key: u8,
    },
    ControlChange {
        offset: u32,
        controller: u8,
        value: u8,
    },
    PitchBend {
        offset: u32,
        value: i16,
    },
    AllSoundOff,
}

/// 一条要下发给音源、带块内 sample offset 的 MIDI 命令。
///
/// sfizz 对**同一声源**的 MIDI 类事件要求 delay-ordered
/// （`vendor/sfizz/include/sfizz.h`：*this command should be delay-ordered with
/// all other midi-type events, otherwise the behavior of the synth is undefined*）。
/// 所以实时事件、最终状态补偿、可靠 NoteOff 和时间线事件不能各自「想起来就发」：
/// 它们必须先被压成同一串按 offset 单调的命令，再一次性下发。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MidiCommand {
    NoteOn { key: u8, velocity: u8 },
    NoteOff { key: u8 },
    ControlChange { controller: u8, value: u8 },
    PitchBend { value: i16 },
}

impl MidiCommand {
    /// 安全踏板值（抬起）。
    const SUSTAIN_OFF: Self = Self::ControlChange {
        controller: motiflow_core::performance::CC_SUSTAIN,
        value: 0,
    };
    /// 安全弯音值（回中）。
    const BEND_CENTER: Self = Self::PitchBend { value: 0 };
}

impl From<EventKind> for MidiCommand {
    fn from(kind: EventKind) -> Self {
        match kind {
            EventKind::NoteOn { key, velocity } => Self::NoteOn { key, velocity },
            EventKind::NoteOff { key } => Self::NoteOff { key },
            EventKind::ControlChange { controller, value } => {
                Self::ControlChange { controller, value }
            }
            EventKind::PitchBend { value } => Self::PitchBend { value },
        }
    }
}

/// 一条已排队的命令和它的块内 offset（相对**本段**起点）。
#[derive(Clone, Copy, Debug)]
struct PendingMidi {
    offset: u32,
    command: MidiCommand,
}

/// 每轨一个的预分配 MIDI 命令缓冲（音频回调里不分配、不排序、不阻塞）。
///
/// 分成两段，因为它们的时间语义不同：
///
/// - [`Self::head`]：**段首**必须最先落的命令——清音安全值（CC64=0 / 弯音回中）、
///   切轨复位、以及按播放头重新 chase 出来的时间线状态。全部落在 offset 0，
///   顺序就是插入顺序（安全值先、chase 后，后者覆盖前者）。
/// - [`Self::body`]：带真实块内 offset 的命令，**offset 单调不减**。实时事件按
///   入队时刻换算出的 offset 依次排进来；「必须排在已排队事件之后」的补偿类命令
///   （最终 CC/Bend 状态、可靠 NoteOff、试听收尾）由 [`Self::push_reliable`]
///   固定放进段尾。
///
/// 下发时 `head` 先落、`body` 再与时间线事件按 offset 归并（见
/// [`TrackNode::render_segment`]）：只要两串各自单调，合并出来的整条流就单调，
/// 满足 sfizz 的 delay-order 要求。
struct MidiQueue {
    head: Vec<MidiCommand>,
    body: Vec<PendingMidi>,
}

impl MidiQueue {
    fn new() -> Self {
        Self {
            head: Vec::with_capacity(MAX_HEAD_COMMANDS),
            body: Vec::with_capacity(MAX_BODY_COMMANDS),
        }
    }

    fn is_empty(&self) -> bool {
        self.head.is_empty() && self.body.is_empty()
    }

    fn clear(&mut self) {
        self.head.clear();
        self.body.clear();
    }

    /// 段首命令（实时层复位 NoteOff / 清音安全值 / chase）。
    ///
    /// 容量是**按最坏情况算死**的（见 [`MAX_HEAD_COMMANDS`]）：一次切监听轨的
    /// 32 个 NoteOff + 安全值 + chase，再叠加上一块遗留的段首命令，全部装得下。
    /// 所以这里**不会**静默丢掉切轨的清音命令；真溢出说明容量算错了，debug
    /// 构建当场断言，release 里为守住「回调不分配」只能丢（绝不扩容）。
    fn push_head(&mut self, command: MidiCommand) {
        if self.head.len() < MAX_HEAD_COMMANDS {
            self.head.push(command);
        } else {
            debug_assert!(
                false,
                "段首队列溢出（{} 条）：容量必须按真实最大命令数预留",
                self.head.len()
            );
        }
    }

    /// 实时事件：offset 必须单调。
    ///
    /// 事件在 FIFO 里是按入队时刻排的，换算出来的 offset 天然不减；万一有多个
    /// 生产者把它弄反了（同一时刻的竞争），这里把 offset 夹到上一条，
    /// 宁可让两条事件落在同一个采样，也绝不让 delay 倒退。
    fn push_live(&mut self, offset: u32, command: MidiCommand) {
        if self.body.len() >= MAX_LIVE_COMMANDS {
            return;
        }
        let offset = self
            .body
            .last()
            .map_or(offset, |last| offset.max(last.offset));
        self.body.push(PendingMidi { offset, command });
    }

    /// 必须排在「本块已排队的实时事件之后」的命令，固定落在段尾 `tail`。
    ///
    /// 最终 CC/Bend 状态是**最新值**：按旧实现落在 offset 0 的话，同块里更早入队
    /// 的旧值反而排在它后面，最后一次下发的是旧值（sfizz 按 offset 顺序执行）。
    /// 放在段尾则「后写者胜」，收敛到最新值；可靠 NoteOff / 试听收尾同理——
    /// 它们必须晚于本块已经排队的 Note On，否则会被重新起音。
    ///
    /// 位置永远够：实时事件最多占 [`MAX_LIVE_COMMANDS`] 个，这里还有
    /// [`MAX_RELIABLE_COMMANDS`] 个预留。
    fn push_reliable(&mut self, tail: u32, command: MidiCommand) {
        if self.body.len() >= MAX_BODY_COMMANDS {
            return;
        }
        let offset = self.body.last().map_or(tail, |last| tail.max(last.offset));
        self.body.push(PendingMidi { offset, command });
    }
}

#[cfg(feature = "vst3")]
type Vst3Editors = HashMap<TrackId, motiflow_vst3::Vst3Editor>;
#[cfg(not(feature = "vst3"))]
type Vst3Editors = ();

#[cfg(feature = "vst3")]
type BuiltEditor = motiflow_vst3::Vst3Editor;
#[cfg(not(feature = "vst3"))]
struct BuiltEditor;

/// 控制线程准备好、等音频线程在块边界换上的单轨音源。
struct PendingSource {
    generation: u64,
    track: TrackId,
    source: Source,
}

/// 控制线程预排好的单轨时间线。换上它只改调度表，不碰音源实例。
struct PendingTimeline {
    track: TrackId,
    timeline: TrackTimeline,
}

// VST3Instrument 内联约 1.5KB；Source 只在控制线程构建、在音频块边界整只移动，
// 不为了缩小枚举再额外装箱（装箱会给换音源热路径增加一次堆分配）。
#[allow(clippy::large_enum_variant)]
enum Source {
    Sfizz(SfizzSynth),
    #[cfg(feature = "vst3")]
    Vst3(motiflow_vst3::Vst3Instrument),
    /// 轨道还没挂音源：不发声，但事件照常消费。
    Unloaded,
    Offline,
    /// 只在测试里存在的探针音源：不出声，只记录收到的事件。
    #[cfg(test)]
    Probe(Vec<SourceEvent>),
}

/// 让 VST3 实例回到创建它的 UI 线程销毁；其它音源就地释放。
///
/// 直接 drop `Vst3Instrument` 会在当前线程调用 component/controller 的
/// terminate；Kontakt controller 的 Qt 定时器属于 VST3 UI 线程，跨线程析构会报
/// “Timers cannot be stopped from another thread”。
fn release_source(source: Source) {
    #[cfg(feature = "vst3")]
    if let Source::Vst3(instrument) = source {
        motiflow_vst3::release_instrument(instrument);
        return;
    }
    drop(source);
}

/// 释放保留池里被淘汰的实例：先关 view，再把 component/controller 交回
/// VST3 UI 线程销毁。
fn release_retired(item: RetiredVst3) {
    if let Some(editor) = item.editor {
        close_built_editor(editor);
    }
    release_source(item.source);
}

/// 关闭一个预加载但最终没用上的编辑器句柄。没有 vst3 feature 时它是空类型。
fn close_built_editor(editor: BuiltEditor) {
    #[cfg(feature = "vst3")]
    {
        let mut editor = editor;
        editor.close();
    }
    #[cfg(not(feature = "vst3"))]
    let _ = editor;
}

impl Drop for TrackNode {
    fn drop(&mut self) {
        if let Some(source) = self.retired_source.take() {
            release_source(source);
        }
        let source = std::mem::replace(&mut self.source, Source::Unloaded);
        release_source(source);
    }
}

impl Source {
    fn is_stereo(&self) -> bool {
        match self {
            Self::Sfizz(_) => true,
            #[cfg(feature = "vst3")]
            Self::Vst3(_) => true,
            Self::Unloaded | Self::Offline => false,
            #[cfg(test)]
            Self::Probe(_) => false,
        }
    }

    fn active_voices(&self) -> u32 {
        match self {
            Self::Sfizz(synth) => synth.active_voices().max(0) as u32,
            #[cfg(feature = "vst3")]
            Self::Vst3(_) => 0,
            Self::Unloaded | Self::Offline => 0,
            #[cfg(test)]
            Self::Probe(_) => 0,
        }
    }

    fn all_sound_off(&mut self) {
        match self {
            Self::Sfizz(synth) => synth.all_sound_off(),
            #[cfg(feature = "vst3")]
            Self::Vst3(instrument) => instrument.all_sound_off(),
            Self::Unloaded | Self::Offline => {}
            #[cfg(test)]
            Self::Probe(events) => events.push(SourceEvent::AllSoundOff),
        }
    }

    fn note_on(&mut self, offset: u32, key: u8, velocity: u8) {
        match self {
            Self::Sfizz(synth) => synth.note_on(offset, key, velocity),
            #[cfg(feature = "vst3")]
            Self::Vst3(instrument) => instrument.note_on(offset, key, velocity),
            Self::Unloaded | Self::Offline => {}
            #[cfg(test)]
            Self::Probe(events) => events.push(SourceEvent::NoteOn {
                offset,
                key,
                velocity,
            }),
        }
    }

    fn note_off(&mut self, offset: u32, key: u8) {
        match self {
            Self::Sfizz(synth) => synth.note_off(offset, key, 0),
            #[cfg(feature = "vst3")]
            Self::Vst3(instrument) => instrument.note_off(offset, key),
            Self::Unloaded | Self::Offline => {}
            #[cfg(test)]
            Self::Probe(events) => events.push(SourceEvent::NoteOff { offset, key }),
        }
    }

    fn control_change(&mut self, offset: u32, controller: u8, value: u8) {
        match self {
            Self::Sfizz(synth) => synth.cc(offset, controller, value),
            // VST3 的 CC 必须经 IMidiMapping 转成插件参数（见 motiflow-vst3
            // 的 ParameterChanges）；Kontakt 8 已映射 CC64/CC1/CC11。
            #[cfg(feature = "vst3")]
            Self::Vst3(instrument) => instrument.control_change(offset, controller, value),
            Self::Unloaded | Self::Offline => {}
            #[cfg(test)]
            Self::Probe(events) => events.push(SourceEvent::ControlChange {
                offset,
                controller,
                value,
            }),
        }
    }

    fn pitch_bend(&mut self, offset: u32, value: i16) {
        match self {
            Self::Sfizz(synth) => synth.pitch_bend(offset, value),
            #[cfg(feature = "vst3")]
            Self::Vst3(instrument) => instrument.pitch_bend(offset, value),
            Self::Unloaded | Self::Offline => {}
            #[cfg(test)]
            Self::Probe(events) => events.push(SourceEvent::PitchBend { offset, value }),
        }
    }

    /// 按命令类型下发。所有事件共用这一条路径，顺序由调用方保证
    /// （见 [`TrackNode::render_segment`]）：sfizz 要求同一声源的 MIDI 类事件
    /// delay-ordered，这里不做任何「想起一条发一条」的特例。
    fn dispatch(&mut self, offset: u32, command: MidiCommand) {
        match command {
            MidiCommand::NoteOn { key, velocity } => self.note_on(offset, key, velocity),
            MidiCommand::NoteOff { key } => self.note_off(offset, key),
            MidiCommand::ControlChange { controller, value } => {
                self.control_change(offset, controller, value)
            }
            MidiCommand::PitchBend { value } => self.pitch_bend(offset, value),
        }
    }

    /// 探针音源记下的事件（其它音源返回空切片）。
    #[cfg(test)]
    fn take_events(&mut self) -> Vec<SourceEvent> {
        match self {
            Self::Probe(events) => std::mem::take(events),
            _ => Vec::new(),
        }
    }
}

impl TrackNode {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: TrackId,
        timeline: TrackTimeline,
        source: Source,
        volume: f32,
        instrument_gain: f32,
        pan: f32,
        automation: Vec<TrackAutomationLane>,
        audible: bool,
        start_tick: Tick,
    ) -> Self {
        let (gain_l, gain_r) = track_gains(volume, instrument_gain, pan);
        let mut automation_volume = automation
            .iter()
            .find(|lane| lane.target == AutomationTarget::Volume)
            .cloned()
            .unwrap_or_else(|| TrackAutomationLane {
                target: AutomationTarget::Volume,
                points: Vec::new(),
            });
        let mut automation_pan = automation
            .iter()
            .find(|lane| lane.target == AutomationTarget::Pan)
            .cloned()
            .unwrap_or_else(|| TrackAutomationLane {
                target: AutomationTarget::Pan,
                points: Vec::new(),
            });
        // 音频线程更新时只 clear/push，不重新分配。
        automation_volume
            .points
            .reserve(MAX_AUTOMATION_POINTS.saturating_sub(automation_volume.points.capacity()));
        automation_pan
            .points
            .reserve(MAX_AUTOMATION_POINTS.saturating_sub(automation_pan.points.capacity()));
        let mut node = Self {
            id,
            timeline,
            source,
            scratch_l: vec![0.0; MAX_BLOCK],
            scratch_r: vec![0.0; MAX_BLOCK],
            gain_l,
            gain_r,
            applied_l: gain_l,
            applied_r: gain_r,
            ramp_to: None,
            instrument_gain,
            volume,
            pan,
            automation_volume: Some(automation_volume),
            automation_pan: Some(automation_pan),
            automation_volume_seq: 0,
            automation_pan_seq: 0,
            chase_pending: false,
            commands: MidiQueue::new(),
            retired_source: None,
            retired_timeline: None,
            audio: None,
            audible,
            peak: 0.0,
        };
        node.reset(start_tick.0 as f64);
        node
    }

    /// 音频块开头同步 UI 刚写进来的自动化快照。
    ///
    /// 序号没变就整条跳过；序号变了才做一次无锁拷贝。这样拖动断点时
    /// 不用重建引擎，声音不会在每帧停一下。
    fn sync_automation(&mut self, volume: &AutomationBuffer, pan: &AutomationBuffer) {
        let volume_seq = volume.seq.load(Ordering::Acquire);
        if volume_seq != self.automation_volume_seq
            && let Some(lane) = self.automation_volume.as_mut()
            && volume.read_into(&mut lane.points)
        {
            self.automation_volume_seq = volume_seq;
        }
        let pan_seq = pan.seq.load(Ordering::Acquire);
        if pan_seq != self.automation_pan_seq
            && let Some(lane) = self.automation_pan.as_mut()
            && pan.read_into(&mut lane.points)
        {
            self.automation_pan_seq = pan_seq;
        }
    }

    /// 自动化求值后的左右增益。没有自动化点时回落到推子/声像。
    ///
    /// 优先级（X4，Read 模式）：自动化车道有点 → 自动化值接管该参数；
    /// 没有点 → 推子/声像。自动播放不改写工程里的推子值。
    fn gains_at(&self, tick: Tick) -> (f32, f32) {
        let volume = self
            .automation_volume
            .as_ref()
            .and_then(|lane| lane.value_at(tick))
            .unwrap_or(self.volume);
        let pan = self
            .automation_pan
            .as_ref()
            .and_then(|lane| lane.value_at(tick))
            .unwrap_or(self.pan);
        if self.is_mono_audio() {
            mono_track_gains(volume, self.instrument_gain, pan)
        } else {
            track_gains(volume, self.instrument_gain, pan)
        }
    }

    fn is_mono_audio(&self) -> bool {
        self.audio.as_ref().is_some_and(|audio| !audio.stereo)
    }

    /// 建轨时装上音频节点，并按真实声道数重算初始增益。
    /// 单声道录音不能再套一次双声道乐器的中央声像 -3 dB。
    fn set_audio(&mut self, audio: Option<AudioTrackNode>, start: Tick) {
        self.audio = audio;
        let (l, r) = self.gains_at(start);
        self.gain_l = l;
        self.gain_r = r;
        self.applied_l = l;
        self.applied_r = r;
    }

    fn reset(&mut self, at_tick: f64) {
        self.timeline.reset(at_tick);
        // seek/回绕之后必须重新求值状态：不依赖上一段播放留下的踏板/弯音。
        self.chase_pending = true;
        let (l, r) = self.gains_at(Tick(at_tick.round() as i64));
        self.applied_l = l;
        self.applied_r = r;
        self.ramp_to = None;
    }

    /// 停止状态下按当前播放头设置 Read 增益。
    ///
    /// `render_tail` 只渲染释放尾巴、不推进时间，但试听/松手尾音仍要遵守
    /// 当前自动化值；过去这里直接回落到推子，实机上表现为「只有力度听得出，
    /// 音量/声像自动化像没接」。
    fn set_read_gain(&mut self, tick: Tick) {
        self.ramp_to = Some(self.gains_at(tick));
    }

    /// 把当前位置的 CC/弯音状态排进段首队列。必须在旧音全部清掉之后调用。
    ///
    /// 落点固定在下一段的 offset 0，且排在清音安全值之后（`head` 的顺序就是
    /// 插入顺序）：先拨到安全值、再按时间线覆盖，最后一个值才是时间线的值。
    fn apply_chase_at(&mut self, at_tick: f64) {
        if !self.chase_pending {
            return;
        }
        self.chase_pending = false;
        for (target, value) in self.timeline.chase_values(at_tick) {
            let command = match target {
                ExpressionTarget::PitchBend => MidiCommand::PitchBend { value },
                _ => {
                    let Some(controller) = target.controller() else {
                        continue;
                    };
                    MidiCommand::ControlChange {
                        controller,
                        value: value.clamp(0, 127) as u8,
                    }
                }
            };
            self.commands.push_head(command);
        }
    }

    /// 安全复位：清音 + 踏板抬起 + 弯音回中。
    ///
    /// 只改运行期状态，不改工程数据；下次播放会按位置重新 chase。
    ///
    /// **本块已经排好的命令全部作废**：`sfizz_all_sound_off` 没有 delay 参数，
    /// 它是立刻生效的；如果留着本块的实时事件（offset > 0），它们会在清音之后
    /// 按顺序重新起音——「panic 了却还有尾音」正是这么来的。清掉之后只剩
    /// 安全值（offset 0），后面紧跟着的 chase 再把时间线状态补回来。
    fn panic(&mut self) {
        self.commands.clear();
        self.source.all_sound_off();
        self.commands.push_head(MidiCommand::SUSTAIN_OFF);
        self.commands.push_head(MidiCommand::BEND_CENTER);
        // 清音把 Sustain/Bend 拨回了安全值，时间线那套控制状态也跟着没了：
        // 必须按当前位置重新 chase 一次，否则 Clip 里的踏板/弯音永久失效。
        // chase 排在安全值之后（段首队列按插入顺序下发），所以最终值是时间线的值。
        self.chase_pending = true;
    }

    /// 把音源从节点里拿走（结构热同步按 TrackId 复用实例）。
    ///
    /// 走 `mem::replace` 而不是 Drop：实例的所有权要转到新节点，旧节点随后在
    /// 控制线程释放，绝不能把插件跟着旧图一起销毁。
    fn take_source(&mut self) -> Source {
        std::mem::replace(&mut self.source, Source::Unloaded)
    }

    /// 换掉本轨音源。旧音源先留在节点里，不能在这里 drop。
    ///
    /// 新音源从当前播放位置重新 chase：替换前已经发出的 CC/踏板/弯音状态
    /// 在新实例里并不存在，不补一次就会带着错误状态继续播。
    fn replace_source(&mut self, source: Source, at_tick: f64) -> bool {
        if self.retired_source.is_some() {
            return false;
        }
        let old = std::mem::replace(&mut self.source, source);
        self.retired_source = Some(old);
        self.reset(at_tick);
        self.panic();
        true
    }

    /// 换掉本轨调度表，音源实例保持不动。
    ///
    /// 换下来的旧表先留在节点里，等控制线程释放；音频回调里不 drop。
    /// 从当前播放位置重新定位游标并清掉旧音符，避免编辑后旧事件继续响。
    fn replace_timeline(&mut self, timeline: TrackTimeline, at_tick: f64) -> bool {
        if self.retired_timeline.is_some() {
            return false;
        }
        let old = std::mem::replace(&mut self.timeline, timeline);
        self.retired_timeline = Some(old);
        self.timeline.reset(at_tick);
        self.panic();
        true
    }

    /// 把旧时间线交给控制线程释放；槽位忙就留到下个块再试。
    fn try_retire_timeline(&mut self, shared: &Shared) {
        let Some(old) = self.retired_timeline.take() else {
            return;
        };
        let Ok(mut slot) = shared.retired_timeline.try_lock() else {
            self.retired_timeline = Some(old);
            return;
        };
        if slot.is_none() {
            *slot = Some(old);
        } else {
            self.retired_timeline = Some(old);
        }
    }

    /// 把旧音源交给控制线程释放；槽位忙就留到下个块再试。
    fn try_retire_source(&mut self, shared: &Shared) {
        let Some(old) = self.retired_source.take() else {
            return;
        };
        let Ok(mut slot) = shared.retired_source.try_lock() else {
            self.retired_source = Some(old);
            return;
        };
        if slot.is_none() {
            *slot = Some(old);
        } else {
            self.retired_source = Some(old);
        }
    }

    fn active_voices(&self) -> u32 {
        self.source.active_voices()
    }

    /// 处理一个不跨循环边界的段，结果写入 scratch。
    ///
    /// **下发顺序是这里最要紧的事**：sfizz 要求同一声源的 MIDI 类事件
    /// delay-ordered（见 [`MidiCommand`]），所以本块攒下的命令不能「先发实时、
    /// 再从 0 发时间线」——那样最新到达的实时值会被块首的旧值盖掉，音符和
    /// 时间线事件也会乱序。这里把段首命令先落，再把普通命令与时间线事件按
    /// offset 归并成一条单调的流（同 offset 时普通命令在前，稳定不翻转）。
    #[cfg_attr(not(test), allow(dead_code))]
    fn render_segment(&mut self, segment: Segment, ticks_per_sample: f64) {
        // 测试兼容入口：把瞬时速率反推成一张常量速度表（48 kHz 下与旧参数等价）。
        let bpm = (ticks_per_sample * 60.0 / PPQ as f64 * 48_000.0).max(1.0);
        let time = SegmentTime::new(
            segment.start_tick,
            segment.frames,
            48_000,
            Arc::new(TempoMap::constant(bpm)),
        );
        self.render_segment_at(segment, &time);
    }

    /// 渲染一个段。块内的 tick ↔ 帧换算全部走 [`SegmentTime`]（速度表积分）。
    fn render_segment_at(&mut self, segment: Segment, time: &SegmentTime) {
        let frames = segment.frames as usize;
        if frames == 0 {
            return;
        }
        debug_assert!(frames <= MAX_BLOCK);
        if let Some(audio) = &mut self.audio {
            audio.render(
                segment.start_tick,
                frames,
                time.tempo(),
                audio.sample_rate,
                &mut self.scratch_l[..frames],
                &mut self.scratch_r[..frames],
            );
            let end_tick = Tick(time.end_tick().round() as i64);
            self.ramp_to = Some(self.gains_at(end_tick));
            return;
        }
        // seek / 回绕 / 恢复播放要求的状态补偿也落在段首，必须排在本段
        // offset 0 的时间线事件之前。
        self.apply_chase_at(segment.start_tick);
        let Self {
            timeline,
            source,
            commands,
            scratch_l,
            scratch_r,
            ..
        } = self;

        #[cfg(feature = "vst3")]
        if let Source::Vst3(instrument) = source {
            instrument.begin_block(frames);
        }

        // 1. 段首命令：清音安全值 → 复位 → chase，全部落在 offset 0。
        for index in 0..commands.head.len() {
            let command = commands.head[index];
            source.dispatch(0, command);
        }
        commands.head.clear();

        // 2. 普通命令与时间线事件按 offset 归并。两串各自单调，归并后整条流单调；
        //    同一 offset 上普通命令在前（实时事件是本块开始之前就排好的）。
        if matches!(source, Source::Unloaded | Source::Offline) {
            // 没挂音源的轨道：事件照常消费（否则播放头/调度会错位），但不发声。
            timeline.skip_segment(time);
        } else {
            // body 的 offset 已经按 `live_limit` 夹过，正常不会超出本段；
            // 万一换速度点让 `peek_segment_frames` 和真实段长对不上，这里再兜一层，
            // 绝不把 delay 送出正在渲染的段外。
            let last = segment.frames.saturating_sub(1);
            let body = &commands.body;
            let mut next = 0usize;
            timeline.for_each_in_segment(time, |event, offset| {
                while let Some(pending) = body
                    .get(next)
                    .filter(|pending| pending.offset.min(last) <= offset)
                {
                    source.dispatch(pending.offset.min(last), pending.command);
                    next += 1;
                }
                source.dispatch(offset, MidiCommand::from(event.kind));
            });
            // offset 大于最后一个时间线事件（或本段没有时间线事件）：按顺序补发。
            for pending in &body[next..] {
                source.dispatch(pending.offset.min(last), pending.command);
            }
        }
        commands.clear();

        match source {
            Source::Sfizz(synth) => {
                if synth
                    .render(&mut scratch_l[..frames], &mut scratch_r[..frames])
                    .is_err()
                {
                    scratch_l[..frames].fill(0.0);
                    scratch_r[..frames].fill(0.0);
                }
            }
            #[cfg(feature = "vst3")]
            Source::Vst3(instrument) => {
                if instrument
                    .process(&mut scratch_l[..frames], &mut scratch_r[..frames])
                    .is_err()
                {
                    scratch_l[..frames].fill(0.0);
                    scratch_r[..frames].fill(0.0);
                }
            }
            Source::Unloaded | Source::Offline => {
                scratch_l[..frames].fill(0.0);
                scratch_r[..frames].fill(0.0);
            }
            #[cfg(test)]
            Source::Probe(_) => {
                // 探针不出声；事件已经在上面按 offset 合并下发过了。
                scratch_l[..frames].fill(0.0);
                scratch_r[..frames].fill(0.0);
            }
        }

        let end_tick = Tick(time.end_tick().round() as i64);
        self.ramp_to = Some(self.gains_at(end_tick));
    }

    /// 停止状态（不推进时间线）把本块排好的命令按原 offset 下发。
    ///
    /// 实时演奏/试听在停止时也要响，块内间距同样不能被拍平到块首；
    /// 只是没有时间线事件参与归并——`body` 本身已经是单调的。
    #[cfg_attr(not(feature = "vst3"), allow(unused_variables))]
    fn flush_pending(&mut self, frames: usize) {
        if self.commands.is_empty() {
            return;
        }
        let Self {
            source, commands, ..
        } = self;
        #[cfg(feature = "vst3")]
        if let Source::Vst3(instrument) = source {
            instrument.begin_block(frames);
        }
        for index in 0..commands.head.len() {
            let command = commands.head[index];
            source.dispatch(0, command);
        }
        for pending in commands.body.iter().copied() {
            source.dispatch(pending.offset, pending.command);
        }
        commands.clear();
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
            #[cfg(feature = "vst3")]
            Source::Vst3(instrument) => {
                instrument.set_block_frames(frames);
                if instrument
                    .process(&mut self.scratch_l[..frames], &mut self.scratch_r[..frames])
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
            #[cfg(test)]
            Source::Probe(_) => {
                self.scratch_l[..frames].fill(0.0);
                self.scratch_r[..frames].fill(0.0);
            }
        }
    }

    fn mix_into(&mut self, out_l: &mut [f32], out_r: &mut [f32], frames: usize) {
        if frames == 0 {
            return;
        }
        let target = self.ramp_to.take();
        if !self.audible {
            if let Some((l, r)) = target {
                self.applied_l = l;
                self.applied_r = r;
            }
            return;
        }
        let (from_l, from_r) = (self.applied_l, self.applied_r);
        let (to_l, to_r) = target.unwrap_or((self.gain_l, self.gain_r));
        let stereo = self
            .audio
            .as_ref()
            .map_or_else(|| self.source.is_stereo(), |audio| audio.stereo);
        for i in 0..frames {
            // 块内线性过渡：自动化断点和推子变化都落在这条斜坡上，
            // 不产生 10ms 一级的台阶（拉链噪声）。
            let t = (i + 1) as f32 / frames as f32;
            let gain_l = from_l + (to_l - from_l) * t;
            let gain_r = from_r + (to_r - from_r) * t;
            let (l, r) = if stereo {
                (self.scratch_l[i] * gain_l, self.scratch_r[i] * gain_r)
            } else {
                let sample = self.scratch_l[i];
                (sample * gain_l, sample * gain_r)
            };
            out_l[i] += l;
            out_r[i] += r;
            self.peak = self.peak.max(l.abs()).max(r.abs());
        }
        self.applied_l = to_l;
        self.applied_r = to_r;
    }
}

/// 实时事件的块内定位时钟。
///
/// 音频回调每次开始渲染一块时记一次单调时刻；实时事件入队时也记一次。
/// 一个块「代表」上一次回调到这次回调之间的时间跨度，所以入队时刻落在这个
/// 跨度的哪个比例，就对应块内的哪个采样：
///
/// ```text
/// prev_start .......... enqueue .......... block_start
///            |-------------- ratio ------------|
///   块内 offset = ratio × (frames - 1)
/// ```
///
/// 这就是「可靠时钟依据」：位置来自两端真实测到的时刻，不是把事件假想成均匀分布。
/// 分母取「实测跨度」和「本块标称时长」的较大值：
///
/// - 回调比块更密（一个回调渲染好几块、或者离线/测试里连着调两次）时，实测
///   跨度只有几微秒，不会把这几微秒放大成整块的抖动；
/// - 实测跨度更长（设备卡顿）时，又可以把积压的事件摊开，而不是全挤到块尾。
///
/// **代价说清楚**：回调拿不到设备的输出延迟，也就无法把事件放到「它本该被听到」
/// 那一刻（那是过去，渲染不进去）。所以这里的做法是：把上一段回调间隔摊到本块上，
/// 最坏情况多出一个块（48 kHz / 512 帧约 10.7 ms）的延迟，换来的是同一块内
/// 弯音/CC/音符的真实先后与间距——旧实现全挤在 offset 0，弯音曲线会变成阶梯，
/// 录音时间戳也全都一样。宁可多一个块，也不要伪造时间。
///
/// 时钟只决定**块内位置**，绝不参与播放头推进：播放头仍然只由 transport 拥有。
#[derive(Debug, Default)]
struct BlockClock {
    /// 上一块开始时的单调时刻（第一次渲染时为 `None`，事件按块首处理）。
    previous: Option<Instant>,
    /// 本块开始时的单调时刻。
    start: Option<Instant>,
}

impl BlockClock {
    /// 进入新的一块。`now` 由调用方给（真实回调取 `Instant::now()`，测试可注入）。
    fn advance_to(&mut self, now: Instant) {
        self.previous = self.start;
        self.start = Some(now);
    }

    /// 把入队时刻换算成块内 sample offset，结果一定 `<= frames - 1`。
    ///
    /// `None`（没有时钟）、第一块、以及比上一块起点更早的事件都退化为块首：
    /// 宁可让一个事件早一点响，也不能让它落到过去。
    fn offset(&self, enqueued: Option<Instant>, frames: u32, sample_rate: u32) -> u32 {
        let last = frames.saturating_sub(1);
        if last == 0 {
            return 0;
        }
        let (Some(start), Some(previous), Some(enqueued)) = (self.start, self.previous, enqueued)
        else {
            return 0;
        };
        let measured = start.saturating_duration_since(previous);
        let nominal = Duration::from_secs_f64(frames as f64 / sample_rate.max(1) as f64);
        let span = measured.max(nominal);
        let elapsed = enqueued.saturating_duration_since(previous);
        let ratio = elapsed.as_secs_f64() / span.as_secs_f64();
        if !ratio.is_finite() {
            return 0;
        }
        (ratio * f64::from(last))
            .round()
            .clamp(0.0, f64::from(last)) as u32
    }
}

/// 控制线程与音频回调之间的 Renderer 交接槽。
///
/// 结构编辑（加/删/重排轨道、改工程长度）不能把插件实例连同引擎一起销毁，
/// 也不能在音频回调里做 `Vec` 扩容/插件销毁。做法是：回调在块首把 Renderer
/// 放进 `slot`，控制线程拿走、改图、放回，回调下一块取回。
///
/// 交接期间回调输出静音；控制线程只做「按 TrackId 移动已有节点」和「换表」，
/// 重活（加载新插件、解码新音频）全部在请求交接**之前**做完。
struct RendererHandoff {
    slot: Mutex<Option<Renderer>>,
    /// 控制线程请求交还 Renderer。
    request: AtomicBool,
}

impl RendererHandoff {
    fn new() -> Self {
        Self {
            slot: Mutex::new(None),
            request: AtomicBool::new(false),
        }
    }

    /// 请求回调交还 Renderer；超时就撤销请求，旧图继续播。
    fn grab(&self, timeout: Duration) -> Result<Renderer, String> {
        self.request.store(true, Ordering::Release);
        let deadline = Instant::now() + timeout;
        loop {
            // 直接看槽位：它可能是回调刚交还的旧图，也可能是上一次 restore
            // 放进去、回调还没取走的新图。两种都能拿来继续改，不必区分。
            if let Ok(mut slot) = self.slot.lock()
                && let Some(renderer) = slot.take()
            {
                return Ok(renderer);
            }
            if Instant::now() >= deadline {
                self.request.store(false, Ordering::Release);
                // 超时但回调已经淡出并把 Renderer 放进槽位：它会自己取回去，
                // 不需要控制线程再插手（`service_handoff` 负责恢复）。
                return Err("音频线程没有及时交还渲染器（插件可能阻塞了回调）".to_owned());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// 把改好的 Renderer 放回槽位；回调下一块取走。`request` 必须先清掉，
    /// 否则回调会刚取回又立刻交还。
    fn restore(&self, renderer: Renderer) {
        self.request.store(false, Ordering::Release);
        if let Ok(mut slot) = self.slot.lock() {
            *slot = Some(renderer);
        }
    }
}

/// 回调块首：取回控制线程交还的新图，或者响应交还请求开始淡出。
fn service_handoff(
    handoff: &RendererHandoff,
    renderer: &mut Option<Renderer>,
    phase: &mut CallbackPhase,
    fade_in: &mut bool,
) {
    let Ok(mut slot) = handoff.slot.try_lock() else {
        return;
    };
    if renderer.is_none()
        && let Some(next) = slot.take()
    {
        *renderer = Some(next);
        *phase = CallbackPhase::Running;
        *fade_in = true;
    }
    if renderer.is_some()
        && *phase == CallbackPhase::Running
        && handoff.request.load(Ordering::Acquire)
    {
        *phase = CallbackPhase::FadingOut;
    }
}

/// 淡出完成后把 Renderer 放进交接槽；槽被控制线程占着就下个回调再试。
fn release_faded_renderer(handoff: &RendererHandoff, renderer: &mut Option<Renderer>) {
    if let Ok(mut slot) = handoff.slot.try_lock()
        && slot.is_none()
        && let Some(old) = renderer.take()
    {
        *slot = Some(old);
    }
}

/// 音频回调在交接过程中的输出阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallbackPhase {
    Running,
    /// 本回调做淡出，然后把 Renderer 放进交接槽。
    FadingOut,
    /// 已经淡出、正在等控制线程拿走旧图：输出静音。
    Silent,
}

/// 音频回调的全部状态。只在音频线程里被触碰。
struct Renderer {
    transport: Transport,
    tracks: Vec<TrackNode>,
    shared: Arc<Shared>,
    live: Option<LiveReceiver>,
    recorded: Option<RecordSender>,
    /// 实时事件的块内定位时钟。
    clock: BlockClock,
    /// 上一块是否在播放。用于识别「暂停/停止 → 播放」那一下并重新 chase。
    was_playing: bool,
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
    /// 结构热同步后要求下一块对所有轨做一次 reset + panic：
    /// 旧实例里可能还留着 Note On/踏板，不能带进新图。
    resync: bool,
}

impl Renderer {
    fn handle_control(&mut self) {
        self.apply_pending_sources();
        self.apply_pending_timeline();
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
                track.panic();
            }
        }
        if self.shared.loop_pending.swap(false, Ordering::AcqRel) {
            let enabled = self.shared.loop_enabled.load(Ordering::Relaxed);
            self.transport.set_looping(enabled);
            let at = self.transport.tick_f64();
            self.metronome.reset(Tick(at.round() as i64));
            for track in &mut self.tracks {
                track.reset(at);
                track.panic();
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
                track.panic();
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

    /// 在块边界换掉控制线程加载好的单轨音源。
    ///
    /// 这里只做指针交换和状态复位，不加载插件、不释放旧实例：加载在控制线程，
    /// 旧实例交给控制线程 drop。其它轨道完全不动，它们的 Kontakt 实例和窗口
    /// 会继续活着。
    fn apply_pending_sources(&mut self) {
        for track in &mut self.tracks {
            track.try_retire_source(&self.shared);
        }
        let pending = {
            let Ok(mut slot) = self.shared.pending_source.try_lock() else {
                return;
            };
            slot.take()
        };
        let Some(pending) = pending else {
            return;
        };
        let Some(track) = self
            .tracks
            .iter_mut()
            .find(|track| track.id == pending.track)
        else {
            // 目标轨不存在：把新音源放回去（等下一次快照修正），不能在这里 drop。
            let Ok(mut slot) = self.shared.pending_source.lock() else {
                return;
            };
            if slot.is_none() {
                *slot = Some(pending);
            }
            return;
        };
        if track.retired_source.is_some() {
            // 上一条旧音源还没交给控制线程：新音源先放回队列，下个块再试。
            let Ok(mut slot) = self.shared.pending_source.lock() else {
                return;
            };
            if slot.is_none() {
                *slot = Some(pending);
            }
            return;
        }
        let at = self.transport.tick_f64();
        let generation = pending.generation;
        let _ = track.replace_source(pending.source, at);
        self.shared
            .source_applied
            .store(generation, Ordering::Release);
    }

    /// 在块边界换掉控制线程预排好的单轨时间线。
    ///
    /// 只换调度表，不碰音源：编辑音符/片段或录音收尾不能再拆掉 Kontakt 实例。
    fn apply_pending_timeline(&mut self) {
        for track in &mut self.tracks {
            track.try_retire_timeline(&self.shared);
        }
        let pending = {
            let Ok(mut slot) = self.shared.pending_timeline.try_lock() else {
                return;
            };
            slot.take()
        };
        let Some(pending) = pending else {
            return;
        };
        let Some(track) = self
            .tracks
            .iter_mut()
            .find(|track| track.id == pending.track)
        else {
            // 目标轨不存在：放回队列等控制线程修正，不能在回调里 drop 旧表。
            let Ok(mut slot) = self.shared.pending_timeline.lock() else {
                return;
            };
            if slot.is_none() {
                *slot = Some(pending);
            }
            return;
        };
        if track.retired_timeline.is_some() {
            // 上一条旧表还没交给控制线程：新表先放回队列，下个块再试。
            let Ok(mut slot) = self.shared.pending_timeline.lock() else {
                return;
            };
            if slot.is_none() {
                *slot = Some(pending);
            }
            return;
        }
        let at = self.transport.tick_f64();
        let _ = track.replace_timeline(pending.timeline, at);
    }

    /// 换上一张已经由控制线程组装好的图。
    ///
    /// 只做指针/整数替换：轨道节点、`Shared`、时间线长度和循环区间都已在
    /// 交接前准备好。真正的 reset + panic 放在下一块开头（`resync`），
    /// 避免在控制线程里调用插件。
    fn apply_graph(
        &mut self,
        tracks: Vec<TrackNode>,
        shared: Arc<Shared>,
        length: Tick,
        loop_range: Option<(Tick, Tick)>,
    ) {
        self.tracks = tracks;
        self.shared = shared;
        self.transport.set_project_end(length);
        self.transport.set_loop_range(loop_range);
        self.resync = true;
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
            || self.shared.track_volume.len() != count
            || self.shared.track_pan.len() != count
            || self.shared.track_instrument_gain.len() != count
            || self.shared.track_automation_volume.len() != count
            || self.shared.track_automation_pan.len() != count
        {
            return;
        }
        let any_solo = self
            .shared
            .track_solo
            .iter()
            .any(|solo| solo.load(Ordering::Relaxed));
        let shared = &self.shared;
        for (index, track) in self.tracks.iter_mut().enumerate() {
            let muted = shared.track_muted[index].load(Ordering::Relaxed);
            let solo = shared.track_solo[index].load(Ordering::Relaxed);
            track.audible = !muted && (!any_solo || solo);
            let l = f32::from_bits(shared.track_gain_l[index].load(Ordering::Relaxed));
            let r = f32::from_bits(shared.track_gain_r[index].load(Ordering::Relaxed));
            let volume = f32::from_bits(shared.track_volume[index].load(Ordering::Relaxed));
            let pan = f32::from_bits(shared.track_pan[index].load(Ordering::Relaxed));
            let instrument_gain =
                f32::from_bits(shared.track_instrument_gain[index].load(Ordering::Relaxed));
            // 半个字写坏的浮点会让整条总线变成 NaN，宁可忽略这一次。
            if l.is_finite() {
                track.gain_l = l;
            }
            if r.is_finite() {
                track.gain_r = r;
            }
            if volume.is_finite() {
                track.volume = volume;
            }
            if pan.is_finite() {
                track.pan = pan;
            }
            // 音源校准增益是运行时可以换的（换音源/调校准），必须跟着走：
            // `gains_at` 每块都用它重新求值，漏同步就会退回旧校准。
            if instrument_gain.is_finite() && instrument_gain > 0.0 {
                track.instrument_gain = instrument_gain;
            }
            if track.is_mono_audio() {
                let (l, r) = mono_track_gains(track.volume, track.instrument_gain, track.pan);
                track.gain_l = l;
                track.gain_r = r;
            }
            track.sync_automation(
                &shared.track_automation_volume[index],
                &shared.track_automation_pan[index],
            );
        }
    }

    /// 暂停/停止时立即静音。放在 `handle_live` 之后处理，保证暂停前已经
    /// 排队的 Note On 也不会留下尾音；暂停后新按下的 key 仍可正常发声。
    ///
    /// `panic()` 会把本块已排队的命令（实时音符/CC、最终状态补偿、可靠 NoteOff）
    /// 一起作废，所以「安全清音优先」是真的优先：不会出现「清完又被同块更晚
    /// offset 的旧事件重新起音」，也不会被实时踏板的旧值覆盖回来。代价是实时层
    /// 的 CC/Bend 状态跟着归零，用户下次动控制器时会重新下发——这正是清音要的。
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
                track.panic();
            }
            // 全部静音 = 试听也该作废，别留着帧数表到期后又发 Note Off。
            self.auditions.clear();
            self.held.clear();
            self.limiter.reset();
            let at = self.transport.tick_f64();
            self.metronome.reset(Tick(at.round() as i64));
            // 清音把 Sustain/Bend 拨回了安全值，时间线那套控制状态也跟着没了：
            // 必须按当前位置重新 chase 一次，否则 Clip 里的踏板/弯音永久失效。
            // 播放中当场补；停止/暂停则只标记，等恢复播放时补（`handle_resume`）。
            // 两条路径都只发 CC/Bend：不 reset 时间线游标、不重发音符。
            // （`panic()` 已经把 chase_pending 打开，这里只需要按位置把它落实。）
            let playing = self.shared.playing.load(Ordering::Relaxed);
            if playing {
                for track in &mut self.tracks {
                    track.apply_chase_at(at);
                }
            }
        }
    }

    /// 消费切监听轨写入的**实时层**复位请求。
    ///
    /// 旧实现走的是整轨 `all_sound_off`：旧监听轨上正在播放的时间线音符被
    /// 一起打死，声音凭空少一截。切监听轨只该收拾实时层：
    ///
    /// 1. 放掉这条轨上实时按住的键（`held` 表逐键 Note Off，不依赖事件队列）；
    /// 2. 把实时 CC64/Bend 拨回安全值（踏板抬起、弯音回中）；
    /// 3. 立刻按当前播放头重新 chase 一次时间线状态，把第 2 步拨掉的值恢复成
    ///    Clip 里的值——否则时间线的 Sustain/Bend 就被切轨永久改掉了。
    ///
    /// 不 reset 时间线游标、不重发音符、不清音：切轨不是停止。第 2 步会让
    /// 「靠踏板延着的音」短暂松开一下（sfizz 收到 CC64=0 就放），第 3 步在同
    /// 一块、同一个 offset 把时间线的值补回去，所以不会永久改变 Clip 的状态。
    ///
    /// 2、3 两步看起来有点重复（chase 本身就会给出时间线的值，没事件时就是
    /// 安全默认值），但先拨到安全值再按位置覆盖是有意的：实时层可能带着用户
    /// 手上的踏板/弯音，必须先明确清掉，不能指望「下一个 chase 一定覆盖到」。
    fn handle_live_resets(&mut self) {
        if self.shared.track_live_reset.len() != self.tracks.len() {
            return;
        }
        let at = self.transport.tick_f64();
        let Self {
            tracks,
            shared,
            held,
            ..
        } = self;
        for (index, track) in tracks.iter_mut().enumerate() {
            if !shared.track_live_reset[index].swap(false, Ordering::AcqRel) {
                continue;
            }
            let id = track.id;
            let mut keys = [0u8; HELD_SLOTS];
            let mut count = 0usize;
            held.take_track(id, |key| {
                if count < keys.len() {
                    keys[count] = key;
                    count += 1;
                }
            });
            for key in &keys[..count] {
                track.commands.push_head(MidiCommand::NoteOff { key: *key });
            }
            // 实时层安全复位：踏板抬起、弯音回中。
            track.commands.push_head(MidiCommand::SUSTAIN_OFF);
            track.commands.push_head(MidiCommand::BEND_CENTER);
            // 再把时间线在当前位置的状态补回来：只发 CC/Bend，不动音符。
            // 它排在安全值之后（段首队列按插入顺序下发），所以最后一个值是时间线的值。
            track.chase_pending = true;
            track.apply_chase_at(at);
        }
    }

    /// 播放状态 停止/暂停 → 播放 的那一下：按当前位置重新 chase。
    ///
    /// 暂停时的 `panic()` 会把 Sustain/Bend 拨回安全值，恢复播放如果不再
    /// chase，Clip 里的踏板/弯音状态就永久丢了。这里只补控制状态：
    /// 时间线游标原地不动，已经触发过的音符不会被重新起音。
    fn handle_resume(&mut self) {
        let playing = self.shared.playing.load(Ordering::Relaxed);
        let resumed = playing && !self.was_playing;
        self.was_playing = playing;
        if !resumed {
            return;
        }
        let at = self.transport.tick_f64();
        for track in &mut self.tracks {
            track.chase_pending = true;
            track.apply_chase_at(at);
        }
    }

    fn monitor_track(&self) -> Option<TrackId> {
        decode_track_id(self.shared.monitor_track.load(Ordering::Relaxed))
    }

    fn record_track(&self) -> Option<TrackId> {
        decode_track_id(self.shared.record_track.load(Ordering::Relaxed))
    }

    /// 消费实时演奏事件。播放头和录音时间戳都在音频线程里取，UI 只负责发。
    ///
    /// `limit` 是本次块里**第一段**的帧数：事件的块内 sample offset 必须小于它，
    /// 否则事件会落到段外的采样上（循环终点可能把一块切成两段）。所有偏移都
    /// 由 [`BlockClock`] 把「入队时刻」换算而来——同一块里的连续弯音因此落在
    /// 不同采样上，而不是全挤到块首。
    ///
    /// 这里**不直接叫音源**：事件按算出的 offset 排进该轨的命令缓冲，等
    /// [`TrackNode::render_segment`] 与时间线事件一起按 offset 单调下发。
    /// 直接发的话就违反了 sfizz 的 delay-order 要求（实时事件 offset 大、
    /// 随后时间线/补偿事件从 0 开始）。
    fn handle_live(&mut self, time: &SegmentTime) {
        let Some(live) = &self.live else {
            return;
        };
        let limit = time.frames();
        // 表满被踢掉的试听：记下来，等这一轮事件处理完再收尾。
        let mut evicted_list = [(TrackId(0), 0u8); AUDITION_SLOTS];
        let mut evicted = 0usize;
        let monitor = self.monitor_track();
        let record_target = self.record_track();
        let playing = self.shared.playing.load(Ordering::Relaxed);
        let sample_rate = self.transport.sample_rate();
        while let Some(queued) = live.try_pop_timed() {
            let event = queued.event;
            // 块内位置：录音时间戳和发声位置用同一个 offset，两者不会打架。
            let offset = self
                .clock
                .offset(queued.enqueued, limit, sample_rate)
                .min(limit.saturating_sub(1));
            // 时间戳走速度表积分：块里若有速度点，线性外推会差出十几 tick。
            let at = Tick(time.tick_at(offset).round() as i64);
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
                let kind = match event.kind {
                    LiveEventKind::NoteOn { key, velocity } => {
                        Some(RecordedKind::NoteOn { key, velocity })
                    }
                    LiveEventKind::NoteOff { key } => Some(RecordedKind::NoteOff { key }),
                    LiveEventKind::ControlChange { controller, value } => {
                        Some(RecordedKind::ControlChange { controller, value })
                    }
                    LiveEventKind::PitchBend { value } => Some(RecordedKind::PitchBend { value }),
                    LiveEventKind::AllSoundOff | LiveEventKind::Audition { .. } => None,
                };
                if let Some(kind) = kind {
                    // 时间戳带块内位置：同一块里的弯音/CC 不再共享同一个 tick。
                    sink.send(RecordedEvent { at, kind });
                }
            }

            let Some(index) = self.tracks.iter().position(|track| track.id == target) else {
                continue;
            };
            match event.kind {
                LiveEventKind::NoteOn { key, velocity } => {
                    self.held.press(target, key);
                    self.tracks[index]
                        .commands
                        .push_live(offset, MidiCommand::NoteOn { key, velocity });
                }
                LiveEventKind::NoteOff { key } => {
                    self.held.release(target, key);
                    self.tracks[index]
                        .commands
                        .push_live(offset, MidiCommand::NoteOff { key });
                }
                LiveEventKind::AllSoundOff => self.tracks[index].panic(),
                LiveEventKind::ControlChange { controller, value } => {
                    self.tracks[index]
                        .commands
                        .push_live(offset, MidiCommand::ControlChange { controller, value });
                }
                LiveEventKind::PitchBend { value } => {
                    self.tracks[index]
                        .commands
                        .push_live(offset, MidiCommand::PitchBend { value });
                }
                // 试听：响一下，收尾交给帧数表（见 `auditions`）。
                LiveEventKind::Audition {
                    key,
                    velocity,
                    frames,
                } => {
                    self.tracks[index]
                        .commands
                        .push_live(offset, MidiCommand::NoteOn { key, velocity });
                    if let Some((track_id, evicted_key)) =
                        self.auditions.start(target, key, frames as u64)
                    {
                        // 表满了：踢掉最老的那条，等这一轮事件处理完再收尾
                        // （`live` 还借着 `self`，不能在这儿回头改音源）。
                        if evicted < AUDITION_SLOTS {
                            evicted_list[evicted] = (track_id, evicted_key);
                            evicted += 1;
                        }
                    }
                }
            }
        }
        for (track, key) in evicted_list[..evicted].iter().copied() {
            self.release_audition(track, key, limit.saturating_sub(1));
        }
    }

    /// 应用实时 CC / 弯音的**最终状态**。
    ///
    /// 普通队列已经按顺序排过一遍；这里补的是队列饱和时被丢掉、或同一块里
    /// 连续改了多次的那些值。单调、无分配：只 swap 脏位、按位读原子量。
    ///
    /// 落点是段尾 `tail`（= 第一段最后一帧）：最终状态是**最新**的值，
    /// 必须晚于本块所有已排队的实时事件，否则旧值会覆盖新值（sfizz 按 delay
    /// 顺序执行）。清音/复位已经作废本块队列时，这里排进去的补偿也会被一起
    /// 清掉——「panic 的安全清音优先」就是这么保证的。
    fn handle_live_control_state(&mut self, tail: u32) {
        let control = Arc::clone(&self.shared.live_control);
        if control.track_count() == 0 || control.track_count() != self.tracks.len() {
            return;
        }
        for (index, track) in self.tracks.iter_mut().enumerate() {
            if let Some(words) = control.take_cc(index) {
                for (word, bits) in words.iter().enumerate() {
                    let mut bits = *bits;
                    while bits != 0 {
                        let bit = bits.trailing_zeros() as usize;
                        let controller = (word * 64 + bit) as u8;
                        track.commands.push_reliable(
                            tail,
                            MidiCommand::ControlChange {
                                controller,
                                value: control.cc_value(index, controller),
                            },
                        );
                        bits &= bits - 1;
                    }
                }
            }
            if let Some(value) = control.take_bend(index) {
                track
                    .commands
                    .push_reliable(tail, MidiCommand::PitchBend { value });
            }
        }
        let Some(monitor) = self.monitor_track().or_else(|| self.record_track()) else {
            // 没有落点：状态留在原子量里，等监听轨设置后再取。
            return;
        };
        let Some(index) = self.tracks.iter().position(|track| track.id == monitor) else {
            return;
        };
        if let Some(words) = control.take_monitor_cc() {
            for (word, bits) in words.iter().enumerate() {
                let mut bits = *bits;
                while bits != 0 {
                    let bit = bits.trailing_zeros() as usize;
                    let controller = (word * 64 + bit) as u8;
                    let value = control.monitor_cc_value(controller);
                    self.tracks[index]
                        .commands
                        .push_reliable(tail, MidiCommand::ControlChange { controller, value });
                    bits &= bits - 1;
                }
            }
        }
        if let Some(value) = control.take_monitor_bend() {
            self.tracks[index]
                .commands
                .push_reliable(tail, MidiCommand::PitchBend { value });
        }
    }

    /// 消费切轨写入的可靠 Note Off 位图。必须排在普通事件之后执行：本块早已
    /// 入队的 Note On 不能在松键之后重新起音。每轨每块只做两次原子 swap，
    /// 置位的键用 trailing_zeros 遍历，不分配、不等待。
    ///
    /// 落在段尾 `tail`（而不是块首）：这正是「之后」的意思。位置用的是固定
    /// 预留量，队列饱和也挤不掉它。
    fn handle_track_note_offs(&mut self, tail: u32) {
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
                    track
                        .commands
                        .push_reliable(tail, MidiCommand::NoteOff { key });
                    bits &= bits - 1;
                }
            }
        }
    }

    /// 试听到点：还按着就不发 Note Off（那是用户在弹，不是我们的尾巴）。
    fn release_audition(&mut self, track: TrackId, key: u8, tail: u32) {
        if self.held.contains(track, key) {
            return;
        }
        if let Some(node) = self.tracks.iter_mut().find(|node| node.id == track) {
            node.commands
                .push_reliable(tail, MidiCommand::NoteOff { key });
        }
    }

    /// 试听表按块推进，到点的收尾。
    ///
    /// 收尾落在段尾：本块刚登记的试听 Note On 也在同一个块里，
    /// 收尾必须晚于它（否则那条试听根本没响就被掐了）。
    fn advance_auditions(&mut self, frames: usize, tail: u32) {
        if self.auditions.is_empty() {
            return;
        }
        let mut expired = [(TrackId(0), 0u8); AUDITION_SLOTS];
        let count = self.auditions.advance(frames as u32, &mut expired);
        for (track, key) in expired[..count].iter().copied() {
            self.release_audition(track, key, tail);
        }
    }

    /// 渲染一个不超过 [`MAX_BLOCK`] 的块，结果放在 `mix_l/mix_r`。
    fn render_chunk(&mut self, frames: usize) {
        self.render_chunk_at(frames, Instant::now());
    }

    /// 带显式时钟读数的块渲染。
    ///
    /// 真实回调传 `Instant::now()`；测试传自己造的时刻，才能确定地检查
    /// 实时事件换算出来的块内 offset 与录音时间戳。
    fn render_chunk_at(&mut self, frames: usize, now: Instant) {
        debug_assert!(frames <= MAX_BLOCK);
        self.clock.advance_to(now);
        // 段首命令（head）允许跨块留到下一条渲染：回绕/播完时 `panic()` 会排在
        // 段的末尾，此时本块已经没有下一段可以落它了，下一块的第一个段首照样
        // 是 offset 0，语义不变。带 offset 的 body 则绝不允许留到下个块
        // （那些 offset 是相对本块的），留了就说明有段没被渲染。
        debug_assert!(
            self.tracks
                .iter()
                .all(|track| track.commands.body.is_empty()),
            "上一块带 offset 的命令必须已经下发干净"
        );
        self.handle_control();
        // 结构热同步落地后的第一块：旧图里的 Note On/踏板不能带进新实例。
        // 放在控制之后，seek/循环已经折到正确位置。
        if self.resync {
            self.resync = false;
            let at = self.transport.tick_f64();
            for track in &mut self.tracks {
                track.reset(at);
                track.panic();
            }
        }
        self.apply_track_state();
        // 暂停/停止 → 播放：先补控制状态，再处理本块事件。
        self.handle_resume();
        // 实时事件的偏移上限 = 本块第一段的帧数：块里如果撞上循环终点，
        // 第一段会比整块短，偏移超过段长就落到了不存在的采样上。
        let live_limit = self
            .transport
            .peek_segment_frames(frames as u32)
            .clamp(1, frames as u32);
        // 「必须排在已排队事件之后」的补偿命令（最终 CC/Bend、可靠 NoteOff、
        // 试听收尾）落在第一段最后一帧：既不会越过循环终点，又保证后写者胜。
        let tail = live_limit.saturating_sub(1);
        // 本块第一段的时间换算：实时事件的偏移上限就是这一段。
        let live_time = SegmentTime::new(
            self.transport.tick_f64(),
            live_limit,
            self.transport.sample_rate(),
            self.transport.tempo_map_arc(),
        );
        self.handle_live(&live_time);
        self.handle_live_control_state(tail);
        self.handle_track_note_offs(tail);
        self.handle_silence();
        self.handle_live_resets();
        // 试听按帧数收尾：放在 handle_live 之后，本块新登记的也能一起算。
        self.advance_auditions(frames, tail);
        self.mix_l[..frames].fill(0.0);
        self.mix_r[..frames].fill(0.0);

        // 预备拍：transport 不动，只让节拍器在录音起点上敲。
        // 控制线程提前写好起止 tick；音频线程只按块推进一个 tick 计数，
        // 到终点把 active 放下，UI 下一帧再真正 play + 开采集。
        let count_in_active = self.shared.count_in_active.load(Ordering::Acquire);
        if count_in_active {
            let tick_milli = self.shared.count_in_tick_milli.load(Ordering::Relaxed);
            let start_tick = tick_milli as f64 / 1000.0;
            let end_tick = self.shared.count_in_end_milli.load(Ordering::Relaxed) as f64 / 1000.0;
            let time = SegmentTime::new(
                start_tick,
                frames as u32,
                self.transport.sample_rate(),
                self.transport.tempo_map_arc(),
            );
            let Self {
                metronome,
                mix_l,
                mix_r,
                shared,
                ..
            } = self;
            metronome.render(&time, true, mix_l, mix_r);
            let next = time.tick_at(frames as u32);
            shared
                .count_in_tick_milli
                .store((next * 1000.0).round().max(0.0) as u64, Ordering::Relaxed);
            if next >= end_tick - 1e-9 {
                shared.count_in_active.store(false, Ordering::Release);
                shared.count_in_done.store(true, Ordering::Release);
            }
        }

        if !count_in_active {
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
                    let time = SegmentTime::new(
                        segment.start_tick,
                        segment.frames,
                        transport.sample_rate(),
                        transport.tempo_map_arc(),
                    );
                    for track in tracks.iter_mut() {
                        track.render_segment_at(segment, &time);
                        track.mix_into(&mut mix_l[done..done + n], &mut mix_r[done..done + n], n);
                    }
                    metronome.render(
                        &time,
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
                            track.panic();
                        }
                    }
                    if segment.finished {
                        for track in tracks.iter_mut() {
                            track.panic();
                        }
                        shared.playing.store(false, Ordering::Relaxed);
                        break;
                    }
                }
            } else {
                self.metronome
                    .reset(Tick(self.transport.tick_f64().round() as i64));
                let at = Tick(self.transport.tick_f64().round() as i64);
                for track in &mut self.tracks {
                    // 停止状态没有时间线事件参与归并，但实时事件/试听/收尾仍要按
                    // 原来的块内 offset 下发（否则间距被拍平到块首）。
                    track.flush_pending(frames);
                    track.render_tail(frames);
                    // 停止时也要读当前自动化：试听/尾音不能绕过 Read 增益。
                    track.set_read_gain(at);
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
        }

        // 主输出：增益 → 限幅 → 电平统计。
        //
        // 统计放在限幅之后，表上看到的就是真正送进设备的信号：限幅开着时
        // 过载灯不会亮，因为它本来就不可能过 0 dBFS；限幅关着时不在这里夹，
        // 让过载灯和设备的削顶都还能看见——偷偷夹掉等于替用户"解决"问题。
        let master = f32::from_bits(self.shared.master_gain.load(Ordering::Relaxed));
        let master = if master.is_finite() { master } else { 0.0 };
        let limiter_on = self.shared.limiter_on.load(Ordering::Relaxed);
        let record_mute = self.shared.record_mute.load(Ordering::Acquire);
        for i in 0..frames {
            let mut l = self.mix_l[i] * master;
            let mut r = self.mix_r[i] * master;
            if limiter_on {
                (l, r) = self.limiter.process(l, r);
            }
            if record_mute {
                l = 0.0;
                r = 0.0;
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
        self.shared
            .held_notes
            .store(self.held.count() as u32, Ordering::Relaxed);
        self.frames_since_publish = 0;
        self.level_acc = 0.0;
        self.peak_l = 0.0;
        self.peak_r = 0.0;
    }
}

pub struct Engine {
    /// 采样率热切换时要先停旧流、再装新流，所以用 `Option` 持有。
    _stream: Option<cpal::Stream>,
    device: cpal::Device,
    /// 建引擎时、以及最近一次热切换后的设备/流配置。
    options: EngineOptions,
    stream_errors: Arc<StreamErrorState>,
    shared: Arc<Shared>,
    live: LiveSender,
    recorded: RecordReceiver,
    sample_rate: u32,
    channels: u16,
    device_name: String,
    statuses: Vec<TrackStatus>,
    length: Tick,
    /// 引擎当前实际装载的轨道（顺序 + 音源）。结构热同步用它判断哪些实例
    /// 可以原样复用；`statuses` 只给人看，不能拿来当身份。
    loaded: Vec<(TrackId, Instrument)>,
    /// 相对音频路径的解析基准。
    project_dir: Option<std::path::PathBuf>,
    /// 控制线程持有的原生编辑器；Drop 里先于流/component 关闭。
    vst3_editors: Vst3Editors,
    /// 单轨热替换的递增代号，只由控制线程写。
    next_source_generation: u64,
    /// 当前图里每条轨的稳定 uid；保留池按它做键，不能用会被复用的 TrackId。
    track_uids: HashMap<TrackId, u64>,
    /// 删轨/换源时先不销毁的 VST3 实例。撤销回来时按 `(uid, plugin_path)`
    /// 直接复用，不依赖插件能否导出 state。上限见 `MAX_RETAINED_VST3`。
    retired_vst3: Vec<RetiredVst3>,
    /// 结构热同步时把 Renderer 从音频回调手里接过来。
    handoff: Arc<RendererHandoff>,
}

/// 被摘出音频图、等待 undo 的 VST3 实例。
struct RetiredVst3 {
    uid: u64,
    plugin_path: std::path::PathBuf,
    source: Source,
    editor: Option<BuiltEditor>,
    status: SourceStatus,
    retired_at: Instant,
}

/// 保留池上限。Kontakt 实例很重；超过上限按最旧的释放，退回 state 恢复。
const MAX_RETAINED_VST3: usize = 4;

/// 离线渲染会话：和实时引擎共用建轨、调度、混音与主总线，但不打开声卡。
///
/// `Engine::render_offline`（CLI 排查）和音频导出（[`crate::export`]）都走这里，
/// 不另写一套「离线能响、导出不响」的路径。
pub(crate) struct OfflineSession {
    renderer: Renderer,
    statuses: Vec<TrackStatus>,
}

impl OfflineSession {
    /// `start` 既是播放头起点，也是建轨游标：区间前的事件不触发，表情/自动化
    /// 按起点后的第一条状态补齐（和实时引擎 seek 的语义一致）。
    ///
    /// `transport_end` 是时间线的终点。导出带尾音时调用方把它放在范围终点之后，
    /// 让 transport 在尾音里继续推进，而不是在工程末尾 `panic()` 掉释放尾巴。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        project: &Project,
        project_dir: Option<&Path>,
        sample_rate: u32,
        gains: &InstrumentGains,
        start: Tick,
        loop_range: Option<(Tick, Tick)>,
        transport_end: Tick,
        master_gain: f32,
        limiter: bool,
        state_dirs: Option<&StateDirs>,
    ) -> Result<Self, EngineError> {
        if project.length <= Tick::ZERO {
            return Err(EngineError::EmptyProject);
        }
        if sample_rate == 0 {
            return Err(EngineError::UnsupportedConfig(
                "离线渲染采样率不能为 0".to_owned(),
            ));
        }
        let transport_end = transport_end.max(Tick(start.0.max(0) + 1));
        #[cfg(feature = "vst3")]
        let mut vst3_editors = Vst3Editors::default();
        #[cfg(feature = "vst3")]
        let (tracks, statuses) = build_tracks_impl(
            project,
            sample_rate,
            MAX_BLOCK,
            gains,
            project_dir,
            start,
            Some(&mut vst3_editors),
        );
        #[cfg(not(feature = "vst3"))]
        let (tracks, statuses) =
            build_tracks_with_dir(project, sample_rate, MAX_BLOCK, gains, project_dir, start);
        // 离线路径没有音频回调，也没有 Renderer 交接；建好实例后、开始 process
        // 之前直接 setState 是安全的。导出/CLI 的 VST3 轨因此不会退回默认音色。
        #[cfg(feature = "vst3")]
        if let Some(dirs) = state_dirs {
            restore_offline_vst3_states(project, dirs, &vst3_editors);
        }
        #[cfg(feature = "vst3")]
        drop(vst3_editors);
        let mut shared = Shared::default();
        shared.playing.store(true, Ordering::Relaxed);
        let master_gain = if master_gain.is_finite() {
            master_gain.clamp(0.0, 2.0)
        } else {
            DEFAULT_MASTER_GAIN
        };
        shared
            .master_gain
            .store(master_gain.to_bits(), Ordering::Relaxed);
        shared.limiter_on.store(limiter, Ordering::Relaxed);
        shared.tempo_map = Mutex::new(Some(Arc::new(project.tempo.clone())));
        shared.tempo_map_gen.store(1, Ordering::Relaxed);
        shared.meter_map = Mutex::new(Some(Arc::new(project.meter.clone())));
        shared.meter_map_gen.store(1, Ordering::Relaxed);
        let shared = Arc::new(shared);
        shared
            .loop_enabled
            .store(loop_range.is_some(), Ordering::Relaxed);
        let bpm = project.tempo.bpm_at(start);
        let transport = Transport::new(start, loop_range, transport_end, bpm, sample_rate);
        let mut renderer = Renderer {
            transport,
            tracks,
            shared,
            live: None,
            recorded: None,
            mix_l: vec![0.0; MAX_BLOCK],
            mix_r: vec![0.0; MAX_BLOCK],
            metronome: Metronome::with_map(sample_rate, Arc::new(project.meter.clone()), start),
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
        };
        // 新节点的事件游标默认在 0；从区间中间开始时必须按 seek 复位，
        // 否则区间前的事件会全部被夹到第一帧上一起触发。
        for track in &mut renderer.tracks {
            track.reset(start.0.max(0) as f64);
        }
        Ok(Self { renderer, statuses })
    }

    pub(crate) fn block_frames(&self) -> usize {
        MAX_BLOCK
    }

    /// 渲染一块并借出左右声道。
    pub(crate) fn render_block(&mut self, frames: usize) -> (&[f32], &[f32]) {
        let frames = frames.min(MAX_BLOCK);
        self.renderer.render_chunk(frames);
        (
            &self.renderer.mix_l[..frames],
            &self.renderer.mix_r[..frames],
        )
    }

    pub(crate) fn statuses(&self) -> &[TrackStatus] {
        &self.statuses
    }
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

    /// 带工程目录的离线渲染：音频片段的相对路径按 `project_dir` 解析。
    pub fn render_offline_with_dir(
        project: &Project,
        project_dir: Option<&Path>,
        sample_rate: u32,
        seconds: f32,
    ) -> Result<OfflineRender, EngineError> {
        Self::render_offline_impl(
            project,
            project_dir,
            sample_rate,
            seconds,
            &InstrumentGains::new(),
        )
    }

    /// 带音源校准的离线渲染。
    pub fn render_offline_with_gains(
        project: &Project,
        sample_rate: u32,
        seconds: f32,
        gains: &InstrumentGains,
    ) -> Result<OfflineRender, EngineError> {
        Self::render_offline_impl(project, None, sample_rate, seconds, gains)
    }

    fn render_offline_impl(
        project: &Project,
        project_dir: Option<&Path>,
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

        let (loop_start, _) = project.loop_bounds();
        let mut session = OfflineSession::new(
            project,
            project_dir,
            sample_rate,
            gains,
            loop_start,
            project.loop_range,
            project.length,
            DEFAULT_MASTER_GAIN,
            false,
            None,
        )?;

        let mut left = vec![0.0f32; frames];
        let mut right = vec![0.0f32; frames];
        let mut done = 0usize;
        let mut peak = 0.0f32;
        let mut sum_sq = 0.0f64;
        while done < frames {
            let n = (frames - done).min(session.block_frames());
            let (mix_l, mix_r) = session.render_block(n);
            for i in 0..n {
                let l = mix_l[i];
                let r = mix_r[i];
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
            statuses: session.statuses().to_vec(),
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

        let (loop_start, loop_end) = project.loop_bounds();
        #[cfg_attr(not(feature = "vst3"), allow(clippy::let_unit_value))]
        let mut vst3_editors = Vst3Editors::default();
        let (tracks, statuses) = build_tracks_impl(
            project,
            sample_rate,
            MAX_BLOCK,
            gains,
            options.project_dir.as_deref(),
            loop_start,
            Some(&mut vst3_editors),
        );
        let (record_tx, record_rx) = crate::record::channel();
        let mut shared = Shared {
            live_control: Arc::new(LiveControlState::new(project.tracks.len())),
            ..Shared::default()
        };
        let (live_tx, live_rx) = crate::live::channel_with_control(
            Some(Arc::clone(&shared.live_control)),
            project.tracks.iter().map(|track| track.id).collect(),
        );
        shared.configure_tracks(&project.tracks, gains);
        shared.tempo_map = Mutex::new(Some(Arc::new(project.tempo.clone())));
        shared.tempo_map_gen.store(1, Ordering::Relaxed);
        shared.meter_map = Mutex::new(Some(Arc::new(project.meter.clone())));
        shared.meter_map_gen.store(1, Ordering::Relaxed);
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
        };

        let stream_errors = Arc::new(StreamErrorState::default());
        let handoff = Arc::new(RendererHandoff::new());
        let stream = Self::build_stream_with_format(
            sample_format,
            &device,
            config,
            renderer,
            channels as usize,
            Arc::clone(&stream_errors),
            Arc::clone(&handoff),
        )?;

        stream.play().map_err(|source| EngineError::Audio {
            context: "启动输出流",
            source,
        })?;

        Ok(Self {
            _stream: Some(stream),
            device,
            stream_errors,
            shared,
            live: live_tx,
            recorded: record_rx,
            sample_rate,
            channels,
            device_name,
            statuses,
            length: project.length,
            loaded: project
                .tracks
                .iter()
                .map(|track| (track.id, track.instrument.clone()))
                .collect(),
            project_dir: options.project_dir.clone(),
            vst3_editors,
            next_source_generation: 1,
            track_uids: project
                .tracks
                .iter()
                .map(|track| (track.id, track.uid))
                .collect(),
            retired_vst3: Vec::new(),
            handoff,
            options,
        })
    }

    fn build_stream_with_format(
        sample_format: cpal::SampleFormat,
        device: &cpal::Device,
        config: cpal::StreamConfig,
        renderer: Renderer,
        channels: usize,
        stream_errors: Arc<StreamErrorState>,
        handoff: Arc<RendererHandoff>,
    ) -> Result<cpal::Stream, EngineError> {
        let result = match sample_format {
            cpal::SampleFormat::F32 => Self::build_stream::<f32>(
                device,
                config,
                renderer,
                channels,
                stream_errors,
                handoff,
            ),
            cpal::SampleFormat::F64 => Self::build_stream::<f64>(
                device,
                config,
                renderer,
                channels,
                stream_errors,
                handoff,
            ),
            cpal::SampleFormat::I8 => {
                Self::build_stream::<i8>(device, config, renderer, channels, stream_errors, handoff)
            }
            cpal::SampleFormat::I16 => Self::build_stream::<i16>(
                device,
                config,
                renderer,
                channels,
                stream_errors,
                handoff,
            ),
            cpal::SampleFormat::I32 => Self::build_stream::<i32>(
                device,
                config,
                renderer,
                channels,
                stream_errors,
                handoff,
            ),
            cpal::SampleFormat::U8 => {
                Self::build_stream::<u8>(device, config, renderer, channels, stream_errors, handoff)
            }
            cpal::SampleFormat::U16 => Self::build_stream::<u16>(
                device,
                config,
                renderer,
                channels,
                stream_errors,
                handoff,
            ),
            cpal::SampleFormat::U32 => Self::build_stream::<u32>(
                device,
                config,
                renderer,
                channels,
                stream_errors,
                handoff,
            ),
            other => return Err(EngineError::UnsupportedSampleFormat(other)),
        };
        result.map_err(|source| EngineError::Audio {
            context: "创建输出流",
            source,
        })
    }

    fn build_stream<T>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        renderer: Renderer,
        channels: usize,
        stream_errors: Arc<StreamErrorState>,
        handoff: Arc<RendererHandoff>,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: Sample + SizedSample + FromSample<f32>,
    {
        let mut renderer = Some(renderer);
        let mut phase = CallbackPhase::Running;
        let mut fade_in = false;
        device.build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                if channels == 0 || data.is_empty() {
                    return;
                }
                let frames = data.len() / channels;

                // --- 与控制线程交接 Renderer（只在块边界，不分配、不 drop 插件）---
                service_handoff(&handoff, &mut renderer, &mut phase, &mut fade_in);

                if phase == CallbackPhase::Silent {
                    for sample in data.iter_mut() {
                        *sample = T::from_sample(0.0);
                    }
                    release_faded_renderer(&handoff, &mut renderer);
                    return;
                }

                let Some(current) = renderer.as_mut() else {
                    for sample in data.iter_mut() {
                        *sample = T::from_sample(0.0);
                    }
                    return;
                };

                // 1 个回调长度的淡出/淡入：交接本来就会静音几毫秒，不加斜坡
                // 那一下是「啪」的直流跳变。斜坡只作用于输出，不回写混音。
                let fade = match phase {
                    CallbackPhase::FadingOut => Some(false),
                    _ if fade_in => Some(true),
                    _ => None,
                };
                let total_frames = frames.max(1) as f32;
                let mut done = 0usize;
                while done < frames {
                    let n = (frames - done).min(MAX_BLOCK);
                    current.render_chunk(n);
                    for i in 0..n {
                        let frame = done + i;
                        let gain = match fade {
                            Some(true) => (frame as f32 + 1.0) / total_frames,
                            Some(false) => 1.0 - (frame as f32 + 1.0) / total_frames,
                            None => 1.0,
                        };
                        let left = (current.mix_l[i] * gain).clamp(-1.0, 1.0);
                        let right = (current.mix_r[i] * gain).clamp(-1.0, 1.0);
                        let base = frame * channels;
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
                fade_in = false;

                if phase == CallbackPhase::FadingOut {
                    phase = CallbackPhase::Silent;
                }
                if phase == CallbackPhase::Silent {
                    // 本回调已经淡出，接下来只输出静音并等控制线程拿走旧图。
                    release_faded_renderer(&handoff, &mut renderer);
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

    /// 开始预备拍：transport 定位到 `start` 后按住，只让节拍器走到 `end`。
    /// 不重建引擎、不加载音源；UI 用同一份速度/拍号算出时长并在这之后开采集。
    pub fn start_count_in(&self, start: Tick, end: Tick) {
        self.shared.playing.store(false, Ordering::Release);
        self.shared
            .count_in_start_milli
            .store(start.0.max(0) as u64 * 1000, Ordering::Relaxed);
        self.shared
            .count_in_tick_milli
            .store(start.0.max(0) as u64 * 1000, Ordering::Relaxed);
        self.shared
            .count_in_end_milli
            .store(end.0.max(start.0) as u64 * 1000, Ordering::Relaxed);
        self.shared.count_in_done.store(false, Ordering::Relaxed);
        self.shared.count_in_active.store(true, Ordering::Release);
        // 复用普通 seek：音频线程会在块首把节拍器 reset 到 start，
        // 并清掉每轨游标，预备拍的第一下不会从旧位置补拍。
        self.seek(start);
    }

    /// 录音期间静音工程回放。只影响送进设备的输出，不影响录音采集，
    /// 也不改用户的主输出设置；停止录音后由调用方恢复。
    pub fn set_record_mute(&self, on: bool) {
        self.shared.record_mute.store(on, Ordering::Release);
    }

    pub fn cancel_count_in(&self) {
        self.shared.count_in_active.store(false, Ordering::Release);
        self.shared.count_in_done.store(false, Ordering::Relaxed);
    }

    pub fn count_in_done(&self) -> bool {
        self.shared.count_in_done.load(Ordering::Acquire)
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

    /// 打开该轨已经加载的 VST3 实例的原生编辑器，不重新加载插件。
    ///
    /// 窗口标题带轨道名：同一个 Kontakt 挂在多条轨上时，原生窗口默认都叫
    /// “Kontakt 8”，标题栏和任务栏里根本分不清哪个实例对应哪条轨。
    pub fn open_vst3_editor(&mut self, track: TrackId, track_name: &str) -> Result<(), String> {
        #[cfg(feature = "vst3")]
        {
            let plugin_name = self
                .statuses
                .iter()
                .find(|status| status.id == track)
                .and_then(|status| match &status.source {
                    SourceStatus::Vst3 { name, .. } => Some(name.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| "VST3".to_owned());
            let editor = self
                .vst3_editors
                .get_mut(&track)
                .ok_or_else(|| "该轨没有可编辑的 VST3 实例（可能仍在加载或加载失败）".to_owned())?;
            let fallback = editor.name().to_owned();
            let title_track = if track_name.trim().is_empty() {
                fallback.as_str()
            } else {
                track_name
            };
            editor
                .open_with_title(Some(&vst3_editor_title(title_track, &plugin_name)))
                .map_err(|error| error.to_string())
        }
        #[cfg(not(feature = "vst3"))]
        {
            let _ = (track, track_name);
            let _ = &self.vst3_editors;
            Err("当前构建没有 VST3 支持".to_owned())
        }
    }

    /// 只给一条轨换音源，保留引擎、其它轨的 VST3 实例和它们已经打开的窗口。
    ///
    /// 这是换音源的正常路径：整引擎重建会连所有 Kontakt 一起销毁，而 Kontakt
    /// 又不提供可恢复的 state，另一条轨已经加载的音色就会丢。新音源在控制线程
    /// 加载，音频线程只在块边界交换指针；旧实例交回控制线程释放。
    pub fn replace_track_instrument(
        &mut self,
        id: TrackId,
        name: &str,
        instrument: &Instrument,
        gain: f32,
        state: Option<&[u8]>,
    ) -> Result<TrackStatus, String> {
        self.collect_retired_sources();
        {
            let slot = self
                .shared
                .pending_source
                .lock()
                .map_err(|_| "音源替换队列锁损坏".to_owned())?;
            if slot.is_some() {
                return Err("上一个音源替换还没完成".to_owned());
            }
        }

        let sfizz_library = if matches!(instrument, Instrument::Sfizz { .. }) {
            match SfizzLibrary::load_default() {
                Ok(library) => Some(library),
                Err(err) => {
                    eprintln!("[sfizz] {err}");
                    None
                }
            }
        } else {
            None
        };
        #[cfg_attr(not(feature = "vst3"), allow(unused_mut))]
        let (source, source_status, mut new_editor) = build_source(
            instrument,
            self.sample_rate,
            MAX_BLOCK,
            sfizz_library.as_ref(),
        );

        // 新实例还没进音频图，先恢复它自己的状态。等它开始 process 之后再
        // setState 就是跨线程抢插件内部状态，Kontakt 这类插件会直接崩。
        #[cfg(feature = "vst3")]
        if let (Some(editor), Some(bytes)) = (new_editor.as_ref(), state)
            && let Err(error) = editor.set_state(bytes)
        {
            eprintln!("[audio-host] 换源后恢复状态失败：{error}");
        }
        #[cfg(not(feature = "vst3"))]
        let _ = state;

        let generation = self.next_source_generation;
        self.next_source_generation = self.next_source_generation.wrapping_add(1);
        {
            let mut slot = self
                .shared
                .pending_source
                .lock()
                .map_err(|_| "音源替换队列锁损坏".to_owned())?;
            if slot.is_some() {
                #[cfg(feature = "vst3")]
                if let Some(editor) = new_editor.as_mut() {
                    editor.close();
                }
                release_source(source);
                return Err("上一个音源替换还没完成".to_owned());
            }
            *slot = Some(PendingSource {
                generation,
                track: id,
                source,
            });
        }

        let deadline = Instant::now() + SOURCE_SWAP_TIMEOUT;
        while self.shared.source_applied.load(Ordering::Acquire) < generation {
            if Instant::now() >= deadline {
                // 音频线程迟迟没取走：把待换音源撤销，避免几秒后突然换掉。
                let mut cancelled = false;
                if let Ok(mut slot) = self.shared.pending_source.try_lock()
                    && slot
                        .as_ref()
                        .is_some_and(|pending| pending.generation == generation)
                {
                    if let Some(pending) = slot.take() {
                        release_source(pending.source);
                    }
                    cancelled = true;
                }
                if cancelled {
                    #[cfg(feature = "vst3")]
                    if let Some(editor) = new_editor.as_mut() {
                        editor.close();
                    }
                    return Err("音频线程没有在 3 秒内应用新的音源".to_owned());
                }
                // 刚好被音频线程取走但确认还没写回：再给一个短窗口。
                let grace = Instant::now() + Duration::from_millis(200);
                while self.shared.source_applied.load(Ordering::Acquire) < generation
                    && Instant::now() < grace
                {
                    std::thread::sleep(Duration::from_millis(2));
                }
                if self.shared.source_applied.load(Ordering::Acquire) < generation {
                    if let Ok(mut slot) = self.shared.pending_source.try_lock()
                        && slot
                            .as_ref()
                            .is_some_and(|pending| pending.generation == generation)
                        && let Some(pending) = slot.take()
                    {
                        release_source(pending.source);
                    }
                    #[cfg(feature = "vst3")]
                    if let Some(editor) = new_editor.as_mut() {
                        editor.close();
                    }
                    return Err("音频线程没有应用新的音源".to_owned());
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }

        // 新实例已经接管音频。旧编辑器必须在新实例可用之后、旧实例 drop 之前关。
        #[cfg(feature = "vst3")]
        {
            if let Some(mut editor) = self.vst3_editors.remove(&id) {
                editor.close();
            }
            if let Some(editor) = new_editor {
                self.vst3_editors.insert(id, editor);
            }
        }
        #[cfg(not(feature = "vst3"))]
        let _ = new_editor;

        let audible = self
            .statuses
            .iter()
            .find(|status| status.id == id)
            .is_none_or(|status| status.audible);
        let status = TrackStatus {
            id,
            name: name.to_owned(),
            instrument: instrument_label(instrument),
            audible,
            source: source_status,
        };
        if let Some(slot) = self.statuses.iter_mut().find(|slot| slot.id == id) {
            *slot = status.clone();
        }
        if let Some(index) = self.statuses.iter().position(|slot| slot.id == id)
            && let Some(slot) = self.shared.track_instrument_gain.get(index)
        {
            let gain = if gain.is_finite() && gain > 0.0 {
                gain
            } else {
                1.0
            };
            slot.store(gain.to_bits(), Ordering::Release);
        }
        // 到这里新实例已经接管，旧实例可以安全释放了。
        self.collect_retired_sources();
        if let Some(slot) = self.loaded.iter_mut().find(|(track, _)| *track == id) {
            slot.1 = instrument.clone();
        } else {
            self.loaded.push((id, instrument.clone()));
        }
        Ok(status)
    }

    /// 结构热同步：轨道增删/重排、工程长度、音源变化一次对账。
    ///
    /// 与 `Command::Load` 的区别是**引擎、音频流和未受影响的插件实例都不动**。
    /// 新音源在交接前加载；交接期间只按 `TrackId` 移动已有节点、重建 `Shared`。
    ///
    /// 返回新图的状态表。失败时旧图继续播，预加载的实例会被释放。
    pub fn sync_project(
        &mut self,
        project: &Project,
        gains: &InstrumentGains,
        project_dir: Option<&Path>,
        state_dirs: Option<&StateDirs>,
    ) -> Result<Vec<TrackStatus>, String> {
        if project.length <= Tick::ZERO {
            return Err("工程长度必须大于 0".to_owned());
        }
        let start = Tick::ZERO;
        let any_solo = project.any_solo();

        // 1. 预加载。慢、不能进交接窗口。
        let sfizz_library = if project.tracks.iter().any(|track| {
            matches!(track.instrument, Instrument::Sfizz { .. })
                && self
                    .loaded
                    .iter()
                    .find(|(id, _)| *id == track.id)
                    .is_none_or(|(_, instrument)| instrument != &track.instrument)
        }) {
            match SfizzLibrary::load_default() {
                Ok(library) => Some(library),
                Err(error) => {
                    eprintln!("[sfizz] {error}");
                    None
                }
            }
        } else {
            None
        };

        let mut prepared = Vec::with_capacity(project.tracks.len());
        let mut changed_sources = Vec::new();
        let mut new_source_ids = std::collections::HashSet::new();
        let mut audio_cache: HashMap<std::path::PathBuf, Arc<DecodedAudio>> = HashMap::new();
        for track in &project.tracks {
            let audible = track.is_audible(any_solo);
            if track.kind == TrackKind::Audio {
                let (audio, loaded, missing) = build_audio_track(
                    project,
                    track,
                    self.sample_rate,
                    project_dir,
                    &mut audio_cache,
                );
                prepared.push(PreparedTrack {
                    id: track.id,
                    timeline: TrackTimeline::new(Vec::new()),
                    source: None,
                    status: SourceStatus::Audio {
                        clips: loaded,
                        missing,
                    },
                    editor: None,
                    audio,
                    audible,
                });
                continue;
            }
            let timeline = TrackTimeline::new(flatten_track(track, project.length));
            // 撤销删轨/换源时优先复用保留池里的实例：它自带音色，不依赖
            // 插件是否导出 state，也不需要重新加载。
            if let Some((source, editor, status)) =
                self.take_retired_vst3(track.uid, &track.instrument)
            {
                new_source_ids.insert(track.id);
                prepared.push(PreparedTrack {
                    id: track.id,
                    timeline,
                    source: Some(source),
                    status,
                    editor,
                    audio: None,
                    audible,
                });
                continue;
            }
            let reusable = self
                .loaded
                .iter()
                .find(|(id, _)| *id == track.id)
                .is_some_and(|(_, instrument)| *instrument == track.instrument);
            if reusable {
                let status = self
                    .statuses
                    .iter()
                    .find(|status| status.id == track.id)
                    .map(|status| status.source.clone())
                    .unwrap_or(SourceStatus::Unloaded);
                prepared.push(PreparedTrack {
                    id: track.id,
                    timeline,
                    source: None,
                    status,
                    editor: None,
                    audio: None,
                    audible,
                });
            } else {
                changed_sources.push(track.id);
                new_source_ids.insert(track.id);
                let (source, status, editor) = build_source(
                    &track.instrument,
                    self.sample_rate,
                    MAX_BLOCK,
                    sfizz_library.as_ref(),
                );
                prepared.push(PreparedTrack {
                    id: track.id,
                    timeline,
                    source: Some(source),
                    status,
                    editor,
                    audio: None,
                    audible,
                });
            }
        }

        // 1.5 先把要退休的 VST3 窗口关掉。hide 要等 VST3 UI 线程，放在交接
        // 之后会让音频静音等它；放在 grab 之前，插件卡住也只是同步晚开始，
        // 声音还在播。
        #[cfg(feature = "vst3")]
        {
            let mut retiring: Vec<TrackId> = new_source_ids.iter().copied().collect();
            for (id, _) in &self.loaded {
                if project.track(*id).is_none() {
                    retiring.push(*id);
                }
            }
            for id in retiring {
                if let Some(editor) = self.vst3_editors.get_mut(&id) {
                    editor.hide();
                }
            }
        }

        // 2. 交接。失败要把已经加载好的插件实例释放掉，不能泄漏。
        let mut renderer = match self.handoff.grab(Duration::from_secs(2)) {
            Ok(renderer) => renderer,
            Err(error) => {
                for track in prepared {
                    if let Some(source) = track.source {
                        release_source(source);
                    }
                    if let Some(editor) = track.editor {
                        close_built_editor(editor);
                    }
                }
                return Err(error);
            }
        };

        let old_ids: Vec<TrackId> = renderer.tracks.iter().map(|track| track.id).collect();
        let mut old_nodes: HashMap<TrackId, TrackNode> = renderer
            .tracks
            .drain(..)
            .map(|track| (track.id, track))
            .collect();

        // 3. 组装新图。这里只移动指针/节点，不加载。
        let mut nodes = Vec::with_capacity(prepared.len());
        let mut statuses = Vec::with_capacity(prepared.len());
        for track in &project.tracks {
            let Some(patch) = prepared.iter_mut().find(|patch| patch.id == track.id) else {
                continue;
            };
            let source = match patch.source.take() {
                Some(source) => source,
                None => match old_nodes.get_mut(&patch.id) {
                    Some(node) => node.take_source(),
                    None => Source::Offline,
                },
            };
            let timeline = std::mem::replace(&mut patch.timeline, TrackTimeline::new(Vec::new()));
            let mut node = TrackNode::new(
                track.id,
                timeline,
                source,
                track.volume,
                gains.for_track(track),
                track.pan,
                track.automation.clone(),
                patch.audible,
                start,
            );
            if patch.audio.is_some() {
                node.set_audio(patch.audio.take(), start);
            }
            nodes.push(node);
            statuses.push(TrackStatus {
                id: track.id,
                name: track.name.clone(),
                instrument: if track.kind == TrackKind::Audio {
                    "Audio".to_owned()
                } else {
                    instrument_label(&track.instrument)
                },
                audible: patch.audible,
                source: std::mem::replace(&mut patch.status, SourceStatus::Unloaded),
            });
        }
        // 4. 旧节点：删轨/换源时把 VST3 实例移进保留池，等 undo 回来复用；
        //    其它音源照旧交给控制线程释放。不能在这里直接 drop：Kontakt 的
        //    component/controller 必须在创建它的 VST3 UI 线程销毁。
        for (id, mut node) in old_nodes.drain() {
            let source = node.take_source();
            let removed = project.track(id).is_none();
            let replaced = new_source_ids.contains(&id);
            #[cfg(feature = "vst3")]
            if (removed || replaced) && matches!(source, Source::Vst3(_)) {
                let uid = self.track_uids.get(&id).copied().unwrap_or(0);
                // 用旧图里的音源路径，不是工程里的新音源：换源时两者可能不同。
                let plugin_path = self
                    .loaded
                    .iter()
                    .find(|(track, _)| *track == id)
                    .and_then(|(_, instrument)| match instrument {
                        Instrument::Vst3 { plugin_path } => Some(plugin_path.clone()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let status = self
                    .statuses
                    .iter()
                    .find(|status| status.id == id)
                    .map(|status| status.source.clone())
                    .unwrap_or(SourceStatus::Unloaded);
                let editor = self.vst3_editors.remove(&id);
                self.retire_vst3(uid, plugin_path, source, editor, status);
                continue;
            }
            // 复用轨的 source 已经在组装时移进新节点，这里是 Unloaded；
            // 它的编辑器必须保留，不能无条件关掉。
            if (removed || replaced)
                && let Some(mut editor) = self.vst3_editors.remove(&id)
            {
                editor.close();
            }
            release_source(source);
        }

        // 5. 编辑器跟着轨道走：新实例装上句柄，复用轨保持原窗口。
        #[cfg(feature = "vst3")]
        {
            for patch in &mut prepared {
                if let Some(editor) = patch.editor.take()
                    && let Some(mut old) = self.vst3_editors.insert(patch.id, editor)
                {
                    old.close();
                }
            }
        }
        #[cfg(not(feature = "vst3"))]
        for patch in &mut prepared {
            let _ = patch.editor.take();
        }
        // 预加载但最终没进图的音源（工程在交接窗口里又被改了）也要释放。
        for patch in prepared {
            if let Some(source) = patch.source {
                release_source(source);
            }
        }

        // 5. 新实例的状态必须在交回音频线程之前恢复：此刻 Renderer 在控制
        //    线程手里，插件没有 process()，setState 不会和音频线程抢状态。
        if let Some(dirs) = state_dirs {
            for track in &project.tracks {
                if !changed_sources.contains(&track.id)
                    || !matches!(track.instrument, Instrument::Vst3 { .. })
                {
                    continue;
                }
                if let Some(bytes) = read_track_state(dirs, track)
                    && let Err(error) = self.restore_vst3_state(track.id, &bytes)
                {
                    eprintln!(
                        "[audio-host] 结构同步后恢复 {} 状态失败：{error}",
                        track.name
                    );
                }
            }
        }

        // 6. 换图 + 换 Shared；回调下一块取回并做 reset/panic。
        let shared = Arc::new(Shared::rebuild_for_tracks(
            &self.shared,
            &old_ids,
            project,
            gains,
        ));
        renderer.apply_graph(
            nodes,
            Arc::clone(&shared),
            project.length,
            project.loop_range,
        );
        // 先换控制线程侧的 shared/live/statuses，最后才把 Renderer 交回回调：
        // 反过来会有一小段「回调已经用新图，控制线程的 LiveSender 还指着旧
        // LiveControlState」的窗口，那期间送进来的 CC/弯音会被写进旧状态。
        self.shared = shared;
        self.live = self.live.with_routing(
            Some(Arc::clone(&self.shared.live_control)),
            project.tracks.iter().map(|track| track.id).collect(),
        );
        self.statuses = statuses.clone();
        self.length = project.length;
        self.loaded = project
            .tracks
            .iter()
            .map(|track| (track.id, track.instrument.clone()))
            .collect();
        self.track_uids = project
            .tracks
            .iter()
            .map(|track| (track.id, track.uid))
            .collect();
        self.project_dir = project_dir.map(Path::to_path_buf);
        self.handoff.restore(renderer);
        Ok(statuses)
    }

    /// 只换一条轨的时间线，不重建引擎、不碰音源。
    ///
    /// 录音停止、编辑音符/片段都走这里：Kontakt 不提供可恢复的音色 state，
    /// 整引擎重建会让用户已经选好的音色退回默认。新表在控制线程排好，
    /// 音频线程在块边界换上；旧表交给控制线程释放。
    pub fn replace_track_timeline(
        &mut self,
        id: TrackId,
        events: Vec<TimedEvent>,
    ) -> Result<(), String> {
        if !self.statuses.iter().any(|status| status.id == id) {
            return Err(format!("目标轨道 {} 不在音频引擎里", id.0));
        }
        self.collect_retired_sources();
        let timeline = TrackTimeline::new(events);
        let mut slot = self
            .shared
            .pending_timeline
            .lock()
            .map_err(|_| "时间线替换队列锁损坏".to_owned())?;
        *slot = Some(PendingTimeline {
            track: id,
            timeline,
        });
        Ok(())
    }

    /// 释放音频线程交回的旧音源/旧时间线。只能由控制线程调用；VST3 实例会
    /// 转交 VST3 UI 线程销毁，不能在这里直接 drop。
    pub fn collect_retired_sources(&self) {
        if let Ok(mut slot) = self.shared.retired_source.try_lock()
            && let Some(source) = slot.take()
        {
            release_source(source);
        }
        if let Ok(mut slot) = self.shared.retired_timeline.try_lock() {
            let _ = slot.take();
        }
    }

    /// 在 UI 线程关闭所有原生 view；之后才可以把引擎交给 loader 退休。
    pub fn close_vst3_editors(&mut self) {
        #[cfg(feature = "vst3")]
        for (_, mut editor) in self.vst3_editors.drain() {
            editor.close();
        }
    }

    /// 从保留池捞回同一条轨（uid）的同一个插件实例。
    fn take_retired_vst3(
        &mut self,
        uid: u64,
        instrument: &Instrument,
    ) -> Option<(Source, Option<BuiltEditor>, SourceStatus)> {
        #[cfg(feature = "vst3")]
        {
            let Instrument::Vst3 { plugin_path } = instrument else {
                return None;
            };
            let index = self
                .retired_vst3
                .iter()
                .position(|item| item.uid == uid && item.plugin_path == *plugin_path)?;
            let item = self.retired_vst3.remove(index);
            Some((item.source, item.editor, item.status))
        }
        #[cfg(not(feature = "vst3"))]
        {
            let _ = (uid, instrument);
            None
        }
    }

    /// 把摘出图的 VST3 实例放进保留池；超过上限按最旧的释放。
    #[cfg(feature = "vst3")]
    fn retire_vst3(
        &mut self,
        uid: u64,
        plugin_path: std::path::PathBuf,
        source: Source,
        editor: Option<BuiltEditor>,
        status: SourceStatus,
    ) {
        self.retired_vst3.push(RetiredVst3 {
            uid,
            plugin_path,
            source,
            editor,
            status,
            retired_at: Instant::now(),
        });
        self.retired_vst3.sort_by_key(|item| item.retired_at);
        while self.retired_vst3.len() > MAX_RETAINED_VST3 {
            let old = self.retired_vst3.remove(0);
            release_retired(old);
        }
    }

    /// 读取某轨 VST3 的完整状态；必须在 VST3 UI 线程可用时调用。
    pub fn save_vst3_state(&mut self, track: TrackId) -> Option<Result<Vec<u8>, String>> {
        #[cfg(feature = "vst3")]
        {
            self.vst3_editors
                .get_mut(&track)
                .map(|editor| editor.state().map_err(|error| error.to_string()))
        }
        #[cfg(not(feature = "vst3"))]
        {
            let _ = track;
            None
        }
    }

    /// 把之前保存的完整状态写回某轨 VST3。
    pub fn restore_vst3_state(&mut self, track: TrackId, bytes: &[u8]) -> Result<(), String> {
        #[cfg(feature = "vst3")]
        {
            let editor = self
                .vst3_editors
                .get_mut(&track)
                .ok_or_else(|| "该轨没有可恢复状态的 VST3 实例".to_owned())?;
            editor.set_state(bytes).map_err(|error| error.to_string())
        }
        #[cfg(not(feature = "vst3"))]
        {
            let _ = (track, bytes);
            Err("当前构建没有 VST3 支持".to_owned())
        }
    }

    /// 批量恢复 state，同时保证回调不在 `process()` 里。
    ///
    /// 打开工程后立刻恢复时用：先交接 Renderer（回调静音），再逐轨 `setState`，
    /// 最后交回。没有状态文件就不要走这条路径（白等一次交接）。
    pub fn restore_vst3_states_batch(
        &mut self,
        items: &[(TrackId, Vec<u8>)],
    ) -> Vec<Result<(), String>> {
        if items.is_empty() {
            return Vec::new();
        }
        let renderer = match self.handoff.grab(Duration::from_secs(2)) {
            Ok(renderer) => Some(renderer),
            Err(error) => {
                // 回调没响应时仍尝试恢复：宁可冒一次和插件抢状态的风险，
                // 也不能让用户打开工程后完全没有音色。
                eprintln!("[audio-host] 恢复状态前交接失败，退回直接写入：{error}");
                None
            }
        };
        let results = items
            .iter()
            .map(|(track, bytes)| self.restore_vst3_state(*track, bytes))
            .collect();
        if let Some(renderer) = renderer {
            self.handoff.restore(renderer);
        }
        results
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
    /// `gain` 是采样库的线性补偿，传 1.0 表示不补偿。校准值和推子/声像分开存：
    /// 音频线程每块都用最新的校准值重新求 `gains_at`，换音源校准不会被
    /// 建引擎时的旧值覆盖回来（自动化仍然优先于推子/声像）。
    pub fn set_track_mix(&self, id: TrackId, volume: f32, gain: f32, pan: f32) {
        if let Some(index) = self.statuses.iter().position(|status| status.id == id) {
            self.shared.set_track_mix(index, volume, gain, pan);
        }
    }

    /// 运行时整条替换一轨的音量/声像自动化，不重建引擎。
    ///
    /// 拖动断点时每个 UI 帧调用一次；音频线程下一块读新快照，
    /// 声音不会因为「每帧重建」而停一下。
    pub fn set_track_automation(&self, id: TrackId, lanes: &[TrackAutomationLane]) {
        if let Some(index) = self.statuses.iter().position(|status| status.id == id) {
            if let Some(buffer) = self.shared.track_automation_volume.get(index) {
                buffer.write(
                    lanes
                        .iter()
                        .find(|lane| lane.target == AutomationTarget::Volume),
                );
            }
            if let Some(buffer) = self.shared.track_automation_pan.get(index) {
                buffer.write(
                    lanes
                        .iter()
                        .find(|lane| lane.target == AutomationTarget::Pan),
                );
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

    /// 音频线程认为还按着几个键（判定挂音用，见 `Shared::held_notes`）。
    pub fn held_keys(&self) -> u32 {
        self.shared.held_notes.load(Ordering::Relaxed)
    }

    /// UI/MIDI 线程用来发实时 Note On/Off 的生产者句柄。
    pub fn live_sender(&self) -> LiveSender {
        self.live.clone()
    }

    /// 设置实时演奏落点。`None` 时 MIDI/虚拟键盘事件不会发声。
    ///
    /// 切轨只收拾**实时层**：给旧轨记一次复位请求（放掉实时按住的键、把实时
    /// CC64/Bend 拨回安全值，再按播放头重新 chase 时间线状态）。旧实现顺手给
    /// 整条轨 `all_sound_off`，把旧监听轨上正在播放的时间线音符一起打死了。
    pub fn set_monitor_track(&self, id: Option<TrackId>) {
        let old = decode_track_id(self.shared.monitor_track.load(Ordering::Acquire));
        if let Some(old) = old
            && Some(old) != id
            && let Some(index) = self.statuses.iter().position(|status| status.id == old)
        {
            self.shared.request_live_reset(index);
        }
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

    /// 取走「上游实时队列」的丢弃计数并清零（`take` 语义）。
    ///
    /// 这是**录音缺事件**的直接证据：音频线程的录音只消费实时 FIFO，
    /// 队列饱和时丢掉的事件既不会发声也不会进录音。计数按类型分开，
    /// CC/弯音即使最终状态已经落到原子量、听感上不会错，也照样计入
    /// `control_events`。
    ///
    /// UI 每帧调一次做状态栏提示；**开始录音前再调一次清零**，非录音期间
    /// 积下来的旧溢出就不会污染本次录音的提示。
    pub fn take_live_dropped(&self) -> LiveDropStats {
        self.live.take_dropped()
    }

    /// 只读查看累计丢弃计数（不清零）。
    pub fn live_dropped(&self) -> LiveDropStats {
        self.live.dropped()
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

    /// 音频片段相对路径的解析基准（打开工程时的目录）。
    pub fn project_dir(&self) -> Option<&Path> {
        self.project_dir.as_deref()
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

    /// 已知必须在采样率变化后重启的插件。目前只有 Kontakt 8 会直接弹窗。
    fn vst3_requiring_sample_rate_restart(&self) -> Option<String> {
        self.statuses.iter().find_map(|status| {
            let SourceStatus::Vst3 { name, .. } = &status.source else {
                return None;
            };
            name.to_ascii_lowercase()
                .contains("kontakt")
                .then(|| name.clone())
        })
    }

    /// 只改采样率、其余设备配置不变时，可以保留现有 VST3/SFZ 实例。
    pub fn can_reconfigure_sample_rate(&self, options: &EngineOptions) -> bool {
        options
            .sample_rate
            .is_some_and(|rate| rate != self.sample_rate)
            && options.device_index == self.options.device_index
            && options.buffer_size == self.options.buffer_size
    }

    /// 原位换采样率：停旧流 → 改音源/音频轨/传输 → 装新流。
    ///
    /// 失败后这个 Engine 可能已经没有输出流，调用方必须丢弃它并整引擎重建。
    /// 成功时插件实例、编辑器、音色都保留，不经过 state 保存/恢复。
    pub fn reconfigure_sample_rate(
        &mut self,
        project: &Project,
        options: &EngineOptions,
    ) -> Result<(), EngineError> {
        if !self.can_reconfigure_sample_rate(options) {
            return Err(EngineError::UnsupportedConfig(
                "只有采样率变化时才能原位切换".to_owned(),
            ));
        }
        if project.length <= Tick::ZERO {
            return Err(EngineError::EmptyProject);
        }
        // Kontakt 8 自己弹窗要求采样率变化后关闭并重启；不要调用
        // setupProcessing 去惹它，直接让宿主整引擎重建。
        if let Some(name) = self.vst3_requiring_sample_rate_restart() {
            return Err(EngineError::UnsupportedConfig(format!(
                "{name} 要求换采样率后重启插件，已改用整引擎重建"
            )));
        }
        let (config, sample_format) = choose_config(&self.device, options)?;
        let sample_rate = config.sample_rate;
        let channels = config.channels;

        // 先把 Renderer 从回调手里收回来；此后的重配都不在实时线程。
        let mut renderer = self.handoff.grab(Duration::from_secs(2)).map_err(|error| {
            EngineError::UnsupportedConfig(format!("换采样率前交接音频线程失败：{error}"))
        })?;
        // 回调已经没有 Renderer 了，旧流可以停。
        self._stream.take();

        reconfigure_renderer(
            &mut renderer,
            project,
            sample_rate,
            self.project_dir.as_deref(),
        )?;

        // `grab` 为了拿到 Renderer 会把 request 置位；新流的回调看到 request
        // 就会立刻淡出再把图交回来，表现为持续“滋啦”声。新流直接持有
        // Renderer，必须在这里撤销交接请求。
        self.handoff.request.store(false, Ordering::Release);

        let stream = Self::build_stream_with_format(
            sample_format,
            &self.device,
            config,
            renderer,
            channels as usize,
            Arc::clone(&self.stream_errors),
            Arc::clone(&self.handoff),
        )?;
        stream.play().map_err(|source| EngineError::Audio {
            context: "启动输出流",
            source,
        })?;

        self._stream = Some(stream);
        self.options = options.clone();
        self.sample_rate = sample_rate;
        self.channels = channels;
        Ok(())
    }
}

/// 在 Renderer 已交接、旧流已停的情况下重配所有与采样率有关的状态。
///
/// 不重建 `TrackTimeline`（事件是 tick，与采样率无关），只重建音频轨的
/// 采样片段和依赖采样率的传输/节拍器/限幅器。
fn reconfigure_renderer(
    renderer: &mut Renderer,
    project: &Project,
    sample_rate: u32,
    project_dir: Option<&Path>,
) -> Result<(), EngineError> {
    let (loop_start, _) = project.loop_bounds();
    renderer.transport.set_sample_rate(sample_rate);
    renderer.metronome =
        Metronome::with_map(sample_rate, Arc::new(project.meter.clone()), loop_start);
    renderer.limiter = Limiter::new(sample_rate);
    renderer.limiter_gr_db = 0.0;
    renderer.clock = BlockClock::default();
    let tick = renderer.transport.tick();
    let mut audio_cache: HashMap<std::path::PathBuf, Arc<DecodedAudio>> = HashMap::new();
    for node in &mut renderer.tracks {
        match &mut node.source {
            Source::Sfizz(synth) => {
                synth.all_sound_off();
                synth.set_sample_rate(sample_rate);
            }
            #[cfg(feature = "vst3")]
            Source::Vst3(instrument) => {
                instrument.set_sample_rate(sample_rate).map_err(|error| {
                    EngineError::UnsupportedConfig(format!(
                        "插件不支持 {sample_rate} Hz 原位切换：{error}"
                    ))
                })?;
            }
            Source::Unloaded | Source::Offline => {}
            #[cfg(test)]
            Source::Probe(_) => {}
        }
        if let Some(track) = project.track(node.id)
            && track.kind == TrackKind::Audio
        {
            let (audio, _, _) =
                build_audio_track(project, track, sample_rate, project_dir, &mut audio_cache);
            node.set_audio(audio, tick);
        }
    }
    renderer.resync = true;
    Ok(())
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.close_vst3_editors();
        for item in self.retired_vst3.drain(..) {
            release_retired(item);
        }
        if let Ok(mut slot) = self.shared.pending_source.lock()
            && let Some(pending) = slot.take()
        {
            release_source(pending.source);
        }
        if let Ok(mut slot) = self.shared.retired_source.lock()
            && let Some(source) = slot.take()
        {
            release_source(source);
        }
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

#[cfg_attr(not(test), allow(dead_code))]
fn build_tracks(
    project: &Project,
    sample_rate: u32,
    max_block: usize,
    gains: &InstrumentGains,
    start: Tick,
) -> (Vec<TrackNode>, Vec<TrackStatus>) {
    build_tracks_impl(project, sample_rate, max_block, gains, None, start, None)
}

/// 带工程目录的建轨：音频片段的相对路径按 `project_dir` 解析。
#[cfg_attr(feature = "vst3", allow(dead_code))]
fn build_tracks_with_dir(
    project: &Project,
    sample_rate: u32,
    max_block: usize,
    gains: &InstrumentGains,
    project_dir: Option<&Path>,
    start: Tick,
) -> (Vec<TrackNode>, Vec<TrackStatus>) {
    build_tracks_impl(
        project,
        sample_rate,
        max_block,
        gains,
        project_dir,
        start,
        None,
    )
}

/// 构造一条轨的音源。完整建引擎和单轨热替换共用，避免两条路径对同一个
/// 插件给出不同状态。
fn build_source(
    instrument: &Instrument,
    sample_rate: u32,
    max_block: usize,
    sfizz_library: Option<&SfizzLibrary>,
) -> (Source, SourceStatus, Option<BuiltEditor>) {
    match instrument {
        Instrument::Unloaded => (Source::Unloaded, SourceStatus::Unloaded, None),
        Instrument::Sfizz { sfz_path } => match sfizz_library {
            Some(library) => match library.create(sfz_path, sample_rate as f32, max_block) {
                Ok(synth) => {
                    let regions = synth.num_regions();
                    (Source::Sfizz(synth), SourceStatus::Sfizz { regions }, None)
                }
                Err(err) => (
                    Source::Offline,
                    SourceStatus::Offline {
                        error: err.to_string(),
                    },
                    None,
                ),
            },
            None => (
                Source::Offline,
                SourceStatus::Offline {
                    error: "sfizz.dll 未加载".to_owned(),
                },
                None,
            ),
        },
        #[cfg(feature = "vst3")]
        Instrument::Vst3 { plugin_path } => {
            match motiflow_vst3::load_with_editor(plugin_path, sample_rate, max_block) {
                Ok((instrument, editor)) => {
                    let name = instrument.name().to_owned();
                    let latency = instrument.latency_samples();
                    (
                        Source::Vst3(instrument),
                        SourceStatus::Vst3 { name, latency },
                        Some(editor),
                    )
                }
                Err(error) => (
                    Source::Offline,
                    SourceStatus::Offline {
                        error: error.to_string(),
                    },
                    None,
                ),
            }
        }
        #[cfg(not(feature = "vst3"))]
        Instrument::Vst3 { .. } => (
            Source::Offline,
            SourceStatus::Offline {
                error: "构建未启用 motiflow-audio/vst3".to_owned(),
            },
            None,
        ),
    }
}

/// 读一条轨的最近状态：autosave 优先，committed 兜底。
///
/// 会话内的换源/撤销要恢复的是「刚才那一下」的状态，autosave 比显式保存的
/// committed 新；打开工程才应该 committed 优先（见 `audio_host`）。
///
/// 调用方必须在把新实例交给音频线程**之前**用它恢复：`process()` 一旦开始跑，
/// 再从另一个线程 `setState` 就是在和插件自己抢状态。
/// 离线渲染没有音频回调，直接在同一个线程把 state 写回实例。
#[cfg(feature = "vst3")]
fn restore_offline_vst3_states(project: &Project, dirs: &StateDirs, editors: &Vst3Editors) {
    for track in &project.tracks {
        let Instrument::Vst3 { plugin_path } = &track.instrument else {
            continue;
        };
        let mut bytes = None;
        // 导出要跟用户当前听到的一致：同一会话里 autosave 比上次显式保存新。
        for dir in [&dirs.autosave, &dirs.committed] {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let mut store = crate::state_store::StateStore::open(dir);
            match store.read(track.uid, plugin_path) {
                Ok(Some(found)) => {
                    bytes = Some(found);
                    break;
                }
                Ok(None) => {}
                Err(error) => {
                    eprintln!("[offline] 读取 {} 状态失败：{error}", track.name);
                    store.quarantine(track.uid, track.id.0, plugin_path);
                }
            }
            if let Ok(Some(found)) = store.migrate_legacy(track.uid, track.id.0, plugin_path) {
                bytes = Some(found);
                break;
            }
        }
        let Some(bytes) = bytes else {
            continue;
        };
        let Some(editor) = editors.get(&track.id) else {
            continue;
        };
        match editor.set_state(&bytes) {
            Ok(()) => eprintln!(
                "[offline] restored VST3 state {} ({} bytes)",
                track.name,
                bytes.len()
            ),
            Err(error) => eprintln!("[offline] 恢复 {} 状态失败: {error}", track.name),
        }
    }
}

fn read_track_state(dirs: &StateDirs, track: &motiflow_core::project::Track) -> Option<Vec<u8>> {
    let Instrument::Vst3 { plugin_path } = &track.instrument else {
        return None;
    };
    for dir in [&dirs.autosave, &dirs.committed] {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let mut store = crate::state_store::StateStore::open(dir);
        match store.read(track.uid, plugin_path) {
            Ok(Some(bytes)) => return Some(bytes),
            Ok(None) => {}
            Err(error) => {
                eprintln!("[engine] 读取插件状态失败（{}）：{error}", dir.display());
                // 坏文件不能喂给插件；隔离掉，继续试另一份目录。
                let mut store = crate::state_store::StateStore::open(dir);
                store.quarantine(track.uid, track.id.0, plugin_path);
            }
        }
        // 旧命名格式（manifest 出现之前）的兜底。
        if let Ok(Some(bytes)) = store.migrate_legacy(track.uid, track.id.0, plugin_path) {
            return Some(bytes);
        }
    }
    None
}

#[cfg_attr(not(feature = "vst3"), allow(dead_code))]
fn vst3_editor_title(track_name: &str, plugin_name: &str) -> String {
    format!("{track_name} — {plugin_name} — Motiflow")
}

fn instrument_label(instrument: &Instrument) -> String {
    match instrument {
        Instrument::Unloaded => "None".to_owned(),
        Instrument::Sfizz { sfz_path } => sfz_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| sfz_path.display().to_string()),
        Instrument::Vst3 { plugin_path } => plugin_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| plugin_path.display().to_string()),
    }
}

/// 解码一条音频轨的全部片段。返回节点、成功加载的片段数、缺失/坏文件数。
///
/// 所有采样在控制线程里重采样到引擎采样率；音频线程只做读指针和线性插值。
fn build_audio_track(
    project: &Project,
    track: &motiflow_core::project::Track,
    engine_rate: u32,
    project_dir: Option<&Path>,
    cache: &mut HashMap<std::path::PathBuf, Arc<DecodedAudio>>,
) -> (Option<AudioTrackNode>, usize, usize) {
    let mut segments = Vec::new();
    let mut loaded = 0usize;
    let mut missing = 0usize;
    let mut stereo = false;
    for clip in &track.clips {
        let Some(audio) = &clip.audio else {
            missing += 1;
            continue;
        };
        if audio.is_empty() {
            // 手动画的空白区域是合法片段，不是缺失文件。
            continue;
        }
        if clip.start < Tick::ZERO || audio.sample_rate == 0 || audio.frames == 0 {
            missing += 1;
            continue;
        }
        let path = if audio.path.is_absolute() {
            audio.path.clone()
        } else if let Some(dir) = project_dir {
            dir.join(&audio.path)
        } else {
            audio.path.clone()
        };
        let decoded = if let Some(cached) = cache.get(&path) {
            Arc::clone(cached)
        } else {
            let Ok(decoded) = wav::read(&path) else {
                missing += 1;
                continue;
            };
            let decoded = wav::resample(&decoded, engine_rate);
            let decoded = Arc::new(decoded);
            cache.insert(path.clone(), Arc::clone(&decoded));
            decoded
        };
        if decoded.channels == 0 || decoded.channels > 2 {
            missing += 1;
            continue;
        }
        let data_frames = decoded.frames() as u64;
        if data_frames == 0 {
            missing += 1;
            continue;
        }
        let ratio = f64::from(engine_rate) / f64::from(audio.sample_rate.max(1));
        let source_frame = (audio.source_frame as f64 * ratio).round() as u64;
        let mut frames = (audio.frames as f64 * ratio).round() as u64;
        if source_frame >= data_frames {
            missing += 1;
            continue;
        }
        frames = frames.min(data_frames - source_frame);
        if frames == 0 {
            missing += 1;
            continue;
        }
        let gain = 10f32.powf(audio.gain_db / 20.0);
        let face_sec = |ticks: Tick| {
            if ticks <= Tick::ZERO {
                0.0
            } else {
                (project.tempo.tick_to_sec(clip.start + ticks)
                    - project.tempo.tick_to_sec(clip.start))
                .max(0.0)
            }
        };
        stereo |= decoded.channels == 2;
        loaded += 1;
        segments.push(AudioSegmentNode {
            start_tick: clip.start.0 as f64,
            source_frame,
            frames,
            data: Arc::clone(&decoded),
            data_frames,
            channels: decoded.channels,
            gain,
            fade_in_frames: face_sec(audio.fade_in) * f64::from(engine_rate),
            fade_out_frames: face_sec(audio.fade_out) * f64::from(engine_rate),
        });
    }
    let node = (!segments.is_empty()).then_some(AudioTrackNode {
        segments,
        stereo,
        sample_rate: engine_rate,
    });
    (node, loaded, missing)
}

fn build_tracks_impl(
    project: &Project,
    sample_rate: u32,
    max_block: usize,
    gains: &InstrumentGains,
    project_dir: Option<&Path>,
    start: Tick,
    mut editors: Option<&mut Vst3Editors>,
) -> (Vec<TrackNode>, Vec<TrackStatus>) {
    #[cfg(not(feature = "vst3"))]
    let _ = &mut editors;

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
    let mut audio_cache: HashMap<std::path::PathBuf, Arc<DecodedAudio>> = HashMap::new();

    for track in &project.tracks {
        let audible = track.is_audible(any_solo);
        if track.kind == TrackKind::Audio {
            let (audio, loaded, missing) =
                build_audio_track(project, track, sample_rate, project_dir, &mut audio_cache);
            let mut node = TrackNode::new(
                track.id,
                TrackTimeline::new(Vec::new()),
                Source::Unloaded,
                track.volume,
                gains.for_track(track),
                track.pan,
                track.automation.clone(),
                audible,
                start,
            );
            node.set_audio(audio, start);
            statuses.push(TrackStatus {
                id: track.id,
                name: track.name.clone(),
                instrument: "Audio".to_owned(),
                audible,
                source: SourceStatus::Audio {
                    clips: loaded,
                    missing,
                },
            });
            nodes.push(node);
            continue;
        }
        let timeline = TrackTimeline::new(flatten_track(track, project.length));
        let (source, status, editor) = build_source(
            &track.instrument,
            sample_rate,
            max_block,
            sfizz_library.as_ref(),
        );
        #[cfg(feature = "vst3")]
        if let (Some(editors), Some(editor)) = (editors.as_deref_mut(), editor) {
            editors.insert(track.id, editor);
        }
        #[cfg(not(feature = "vst3"))]
        let _ = editor;

        statuses.push(TrackStatus {
            id: track.id,
            name: track.name.clone(),
            instrument: instrument_label(&track.instrument),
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
            track.automation.clone(),
            audible,
            start,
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

/// 单声道素材复制到左右声道：中央时 L/R 等幅，不再套双声道恒功率声像的
/// 0.707 衰减。声像用线性平衡，推到一端时另一声道归零。
fn mono_track_gains(volume: f32, gain: f32, pan: f32) -> (f32, f32) {
    let volume = volume.clamp(0.0, 1.0);
    let pan = pan.clamp(-1.0, 1.0);
    let gain = if gain.is_finite() { gain.max(0.0) } else { 1.0 };
    (
        volume * (1.0 - pan.max(0.0)) * gain,
        volume * (1.0 + pan.min(0.0)) * gain,
    )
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
    fn mono_audio_is_unity_at_zero_db_and_pans_without_gain_surprises() {
        assert_eq!(mono_track_gains(1.0, 1.0, 0.0), (1.0, 1.0));
        assert_eq!(mono_track_gains(1.0, 1.0, -1.0), (1.0, 0.0));
        assert_eq!(mono_track_gains(1.0, 1.0, 1.0), (0.0, 1.0));
        assert_eq!(mono_track_gains(0.5, 1.0, 0.0), (0.5, 0.5));
    }

    #[test]
    fn automation_overrides_the_fader_at_playback_time_without_rewriting_it() {
        use motiflow_core::performance::{AutomationPoint, AutomationShape, TrackAutomationLane};

        let lane = TrackAutomationLane {
            target: AutomationTarget::Volume,
            points: vec![
                AutomationPoint {
                    at: Tick(0),
                    value: 1.0,
                    shape: AutomationShape::Linear,
                },
                AutomationPoint {
                    at: Tick(3840),
                    value: 0.0,
                    shape: AutomationShape::Linear,
                },
            ],
        };
        let mut node = TrackNode::new(
            TrackId(1),
            TrackTimeline::new(Vec::new()),
            Source::Unloaded,
            0.25,
            1.0,
            0.0,
            vec![lane],
            true,
            Tick::ZERO,
        );
        let (loud, _) = node.gains_at(Tick::ZERO);
        let (quiet, _) = node.gains_at(Tick(3840));
        let (mid, _) = node.gains_at(Tick(1920));
        assert!(loud > mid && mid > quiet, "音量自动化应该在播放位置插值");
        assert!((node.volume - 0.25).abs() < 1e-6, "求值不改写推子基准值");

        // seek / 循环回绕后立即按新位置求值，不沿用上一段的增益。
        node.reset(3840.0);
        assert!((node.applied_l - quiet).abs() < 1e-5);
    }

    #[test]
    fn stopped_tail_still_reads_automation_gains() {
        use motiflow_core::performance::{AutomationPoint, AutomationShape, TrackAutomationLane};

        let lane = TrackAutomationLane {
            target: AutomationTarget::Volume,
            points: vec![
                AutomationPoint {
                    at: Tick(0),
                    value: 1.0,
                    shape: AutomationShape::Linear,
                },
                AutomationPoint {
                    at: Tick(3840),
                    value: 0.0,
                    shape: AutomationShape::Linear,
                },
            ],
        };
        let mut node = TrackNode::new(
            TrackId(1),
            TrackTimeline::new(Vec::new()),
            Source::Unloaded,
            0.25,
            1.0,
            0.0,
            vec![lane],
            true,
            Tick::ZERO,
        );
        let (quiet, _) = node.gains_at(Tick(3840));
        // 停止状态：只渲染尾音、不推进 transport。这里模拟一个停止块，
        // Read 增益必须来自当前播放头，而不是回落到推子。
        node.set_read_gain(Tick(3840));
        let mut left = [0.0];
        let mut right = [0.0];
        node.mix_into(&mut left, &mut right, 1);
        assert!(
            (node.applied_l - quiet).abs() < 1e-5,
            "停止时仍应使用自动化值：applied={} quiet={quiet}",
            node.applied_l
        );
    }

    #[test]
    fn runtime_automation_snapshot_updates_a_node_without_rebuilding() {
        use motiflow_core::performance::{AutomationPoint, AutomationShape, TrackAutomationLane};

        let mut node = TrackNode::new(
            TrackId(1),
            TrackTimeline::new(Vec::new()),
            Source::Unloaded,
            1.0,
            1.0,
            0.0,
            Vec::new(),
            true,
            Tick::ZERO,
        );
        let volume = AutomationBuffer::new(None);
        let pan = AutomationBuffer::new(None);
        node.sync_automation(&volume, &pan);
        let (full, _) = node.gains_at(Tick(0));
        assert!(full > 0.5, "没有自动化时应该用推子");

        volume.write(Some(&TrackAutomationLane {
            target: AutomationTarget::Volume,
            points: vec![AutomationPoint {
                at: Tick(0),
                value: 0.0,
                shape: AutomationShape::Linear,
            }],
        }));
        node.sync_automation(&volume, &pan);
        let (silent, _) = node.gains_at(Tick(0));
        assert!(
            silent < 1e-6,
            "实时快照应该立刻覆盖推子，不重建引擎：{silent}"
        );
    }

    #[test]
    fn track_automation_reaches_the_rendered_samples() {
        use motiflow_core::performance::{AutomationPoint, AutomationShape, TrackAutomationLane};
        use motiflow_core::schedule::TimedEvent;
        use std::path::Path;

        let Ok(library) = SfizzLibrary::load_default() else {
            return; // 测试机没有 sfizz.dll：这条端到端用例跳过。
        };
        let sfz =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../motiflow-sfizz/tests/fixtures/sine.sfz");
        let timeline = || {
            TrackTimeline::new(vec![
                TimedEvent {
                    at: Tick(0),
                    kind: EventKind::NoteOn {
                        key: 60,
                        velocity: 100,
                    },
                },
                TimedEvent {
                    at: Tick(3840),
                    kind: EventKind::NoteOff { key: 60 },
                },
            ])
        };
        let make = |volume_lane: Option<TrackAutomationLane>| {
            let synth = library
                .create(&sfz, 48_000.0, 512)
                .expect("加载 sine 测试音源");
            TrackNode::new(
                TrackId(1),
                timeline(),
                Source::Sfizz(synth),
                1.0,
                1.0,
                0.0,
                volume_lane.into_iter().collect(),
                true,
                Tick::ZERO,
            )
        };
        let tps = 100.0 / 60.0 * PPQ as f64 / 48_000.0;
        let segment = Segment {
            start_tick: 0.0,
            frames: 512,
            wraps: false,
            finished: false,
        };
        let render = |node: &mut TrackNode| {
            let mut left = [0.0f32; 512];
            let mut right = [0.0f32; 512];
            node.render_segment(segment, tps);
            node.mix_into(&mut left, &mut right, 512);
            left.iter()
                .chain(right.iter())
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()))
        };

        let mut reference = make(None);
        assert!(
            render(&mut reference) > 1e-4,
            "参考节点必须真的出声，否则下面的静音断言没有意义"
        );

        // 音量自动化钉在 0：整轨必须静音，不能回落到推子 1.0。
        let silent_lane = TrackAutomationLane {
            target: AutomationTarget::Volume,
            points: vec![AutomationPoint {
                at: Tick(0),
                value: 0.0,
                shape: AutomationShape::Linear,
            }],
        };
        let mut silent = make(Some(silent_lane));
        let peak = render(&mut silent);
        assert!(peak < 1e-6, "音量自动化 0 应该真的静音，实测峰值 {peak}");

        // 声像自动化钉在极左：右声道应明显小于左声道。
        let pan_lane = TrackAutomationLane {
            target: AutomationTarget::Pan,
            points: vec![AutomationPoint {
                at: Tick(0),
                value: -1.0,
                shape: AutomationShape::Linear,
            }],
        };
        let mut panned = make(Some(pan_lane));
        let mut left = [0.0f32; 512];
        let mut right = [0.0f32; 512];
        panned.render_segment(segment, tps);
        panned.mix_into(&mut left, &mut right, 512);
        let l_peak = left.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        let r_peak = right.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!(l_peak > 1e-4, "极左声像左声道应出声");
        assert!(
            r_peak < l_peak * 0.01,
            "极左声像右声道应接近静音：{l_peak} / {r_peak}"
        );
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
        let (tracks, _) = build_tracks(
            &project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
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
        let (tracks, _) = build_tracks(
            &project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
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
        let (tracks, _) = build_tracks(
            project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
        };
        (shared, renderer)
    }

    #[test]
    fn vst3_editor_title_starts_with_the_track_name() {
        assert_eq!(
            vst3_editor_title("Pad", "Kontakt 8"),
            "Pad — Kontakt 8 — Motiflow"
        );
    }

    #[test]
    fn a_pending_source_swap_only_touches_its_own_track() {
        let mut project = silent_project();
        project.tracks.push(motiflow_core::project::Track::new(
            TrackId(2),
            "Bass",
            Instrument::Unloaded,
        ));
        let (shared, mut renderer) = click_renderer(&project);
        renderer.tracks[0].source = Source::Probe(Vec::new());
        renderer.tracks[1].source = Source::Probe(Vec::new());

        *shared.pending_source.lock().unwrap() = Some(PendingSource {
            generation: 7,
            track: TrackId(1),
            source: Source::Unloaded,
        });
        renderer.apply_pending_sources();

        assert_eq!(shared.source_applied.load(Ordering::Acquire), 7);
        assert!(matches!(renderer.tracks[0].source, Source::Unloaded));
        assert!(matches!(renderer.tracks[1].source, Source::Probe(_)));
        assert!(renderer.tracks[0].retired_source.is_some());
        assert!(renderer.tracks[1].retired_source.is_none());

        renderer.tracks[0].try_retire_source(&shared);
        assert!(renderer.tracks[0].retired_source.is_none());
        assert!(shared.retired_source.lock().unwrap().is_some());
    }

    #[test]
    fn a_pending_timeline_swap_only_touches_its_own_track() {
        use motiflow_core::schedule::{EventKind, TimedEvent};

        let mut project = silent_project();
        project.tracks.push(motiflow_core::project::Track::new(
            TrackId(2),
            "Bass",
            Instrument::Unloaded,
        ));
        let (shared, mut renderer) = click_renderer(&project);
        renderer.tracks[0].source = Source::Probe(Vec::new());
        renderer.tracks[1].source = Source::Probe(Vec::new());

        let timeline = TrackTimeline::new(vec![
            TimedEvent {
                at: Tick::ZERO,
                kind: EventKind::NoteOn {
                    key: 60,
                    velocity: 100,
                },
            },
            TimedEvent {
                at: Tick(10),
                kind: EventKind::NoteOff { key: 60 },
            },
        ]);
        *shared.pending_timeline.lock().unwrap() = Some(PendingTimeline {
            track: TrackId(1),
            timeline,
        });
        renderer.apply_pending_timeline();

        assert!(renderer.tracks[0].retired_timeline.is_some());
        assert!(renderer.tracks[1].retired_timeline.is_none());
        renderer.tracks[0].try_retire_timeline(&shared);
        assert!(shared.retired_timeline.lock().unwrap().is_some());

        renderer.render_chunk(MAX_BLOCK);
        let events = renderer.tracks[0].source.take_events();
        assert!(events.contains(&SourceEvent::NoteOn {
            offset: 0,
            key: 60,
            velocity: 100
        }));
        // 120 BPM / 48 kHz：10 tick = 250 frame。
        assert!(events.contains(&SourceEvent::NoteOff {
            offset: 250,
            key: 60
        }));
        let second = renderer.tracks[1].source.take_events();
        assert!(
            !second.iter().any(|event| matches!(
                event,
                SourceEvent::NoteOn { .. } | SourceEvent::NoteOff { .. }
            )),
            "时间线替换不能把目标轨的音符发到别的轨：{second:?}"
        );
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
    fn record_mute_silences_output_but_keeps_transport_moving() {
        let project = Project::new(120.0, TimeSignature::new(4, 4), 2);
        let (shared, mut renderer) = click_renderer(&project);
        shared.record_mute.store(true, Ordering::Release);
        renderer.render_chunk(MAX_BLOCK);
        assert!(chunk_peak(&renderer) < 1e-6, "录音静音没有生效");
        assert!(renderer.transport.tick_f64() > 0.0, "静音不能停 transport");
        shared.record_mute.store(false, Ordering::Release);
        renderer.render_chunk(MAX_BLOCK);
        assert!(chunk_peak(&renderer) > 0.01, "解除静音后应恢复输出");
    }

    #[test]
    fn count_in_clicks_without_moving_transport_and_stops_at_the_end() {
        let project = Project::new(120.0, TimeSignature::new(4, 4), 2);
        let (shared, mut renderer) = click_renderer(&project);
        // click_renderer 默认在播放；预备拍必须按住 transport。
        shared.playing.store(false, Ordering::Relaxed);
        shared.count_in_start_milli.store(0, Ordering::Relaxed);
        shared.count_in_tick_milli.store(0, Ordering::Relaxed);
        shared
            .count_in_end_milli
            .store(3_840 * 1000, Ordering::Relaxed);
        shared.count_in_done.store(false, Ordering::Relaxed);
        shared.count_in_active.store(true, Ordering::Release);

        // 1 小节 @120 = 2 秒 = 96k 帧；多渲染半秒，确认到点会自己停。
        let rendered = render_samples(&mut renderer, 120_000);
        let peak = rendered.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        assert!(peak > 0.01, "预备拍没有敲节拍器，peak={peak}");
        assert!(
            !shared.count_in_active.load(Ordering::Acquire),
            "到 1 小节后预备拍应自动结束"
        );
        assert!(shared.count_in_done.load(Ordering::Acquire));
        assert_eq!(
            renderer.transport.tick_f64(),
            0.0,
            "预备拍期间 transport 不能走"
        );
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
        let expected = 0.4 / DEFAULT_MASTER_GAIN;
        assert!(
            (ratio - expected).abs() < 1e-3,
            "主增益没生效：ratio={ratio}, expected={expected}"
        );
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
        // 游标按 TimedEvent 计数，具体条数由 core 的事件展开决定（片段起点的
        // 表情/弯音状态也是事件），所以不写死数字：先量一次「刚过 tick 0」的
        // 游标，再要求折回后的游标回到同一水平。
        renderer.render_chunk(MAX_BLOCK);
        let after_tick_zero = renderer.tracks[0].timeline.cursor();
        assert!(after_tick_zero > 0, "tick 0 至少应该有音符事件");
        // 进入第 2 小节：tick 0 / 3840 两个事件都已经越过。
        for _ in 0..199 {
            renderer.render_chunk(MAX_BLOCK);
        }
        let at_second_bar = renderer.tracks[0].timeline.cursor();
        assert!(
            at_second_bar > after_tick_zero,
            "播到第 2 小节后游标必须前进：{at_second_bar} vs {after_tick_zero}"
        );

        // 把循环拉回第 1 小节。新区间起点的事件必须重新可调度，不能沿用
        // 旧位置留下的游标，否则第一圈完全漏掉它。
        shared.loop_start_milli.store(0, Ordering::Relaxed);
        shared.loop_end_milli.store(3_840_000, Ordering::Relaxed);
        shared.loop_range_pending.store(true, Ordering::Release);
        renderer.render_chunk(MAX_BLOCK);

        assert_eq!(
            renderer.tracks[0].timeline.cursor(),
            after_tick_zero,
            "折回后应重新触发 tick 0 的事件；游标仍停在旧位置就会漏音"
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
        let (tracks, _) = build_tracks(
            &project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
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
        assert_eq!(
            recorded[0].kind,
            RecordedKind::NoteOn {
                key: 60,
                velocity: 100
            }
        );
        assert_eq!(recorded[0].at, Tick::ZERO);

        live_tx.note_off(None, 60);
        renderer.render_chunk(512);
        let recorded: Vec<_> = record_rx.drain().collect();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].kind, RecordedKind::NoteOff { key: 60 });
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
        let (tracks, _) = build_tracks(
            &project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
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

        let (tracks, _) = build_tracks(
            &project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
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
        let (tracks, _) = build_tracks(
            &project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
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

        let (mut tracks, _statuses) = build_tracks(
            &project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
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

        let (tracks, statuses) = build_tracks(
            &project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
        match &statuses[0].source {
            SourceStatus::Sfizz { regions } => assert_eq!(*regions, 1),
            SourceStatus::Offline { error } => {
                eprintln!("跳过 sfizz 引擎测试：{error}");
                return;
            }
            SourceStatus::Unloaded => panic!("SFZ 轨被错误地建成未加载音源"),
            SourceStatus::Vst3 { .. } => panic!("SFZ 轨被错误地建成 VST3 音源"),
            SourceStatus::Audio { .. } => panic!("SFZ 轨被错误地建成音频轨"),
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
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
        let (tracks, _) = build_tracks(
            &project,
            48_000,
            MAX_BLOCK,
            &InstrumentGains::new(),
            Tick::ZERO,
        );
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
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

    /// 探针渲染器：轨道挂 [`Source::Probe`]，只记录音源收到的事件，不出声。
    ///
    /// 「切监听轨有没有清音」「暂停恢复有没有重新 chase」「实时事件的块内 offset」
    /// 只有音源看得见。探针把这些断言变成纯内存测试：不需要声卡，也不需要
    /// 依赖 sfizz 的内部状态。
    struct ProbeRig {
        shared: Arc<Shared>,
        renderer: Renderer,
        live: Option<LiveSender>,
        recorded: Option<RecordReceiver>,
    }

    fn probe_rig(
        project: &Project,
        timeline_events: Vec<motiflow_core::schedule::TimedEvent>,
        with_live: bool,
    ) -> ProbeRig {
        probe_rig_with(project, timeline_events, with_live, false)
    }

    /// `with_control = true` 时实时通道带「每轨最终 CC/Bend 状态」——这是引擎的
    /// 真实形态（`channel_with_control`），测 delay-order 时必须带上它：
    /// 最终状态补偿正是旧实现里插在块首、把同块后面的旧值顶掉的那一批事件。
    fn probe_rig_with(
        project: &Project,
        timeline_events: Vec<motiflow_core::schedule::TimedEvent>,
        with_live: bool,
        with_control: bool,
    ) -> ProbeRig {
        let track = &project.tracks[0];
        let node = TrackNode::new(
            track.id,
            TrackTimeline::new(timeline_events),
            Source::Probe(Vec::new()),
            track.volume,
            // 建引擎时的音源校准增益。运行时换值必须能覆盖它。
            1.0,
            track.pan,
            Vec::new(),
            true,
            Tick::ZERO,
        );
        let mut shared = Shared {
            live_control: Arc::new(LiveControlState::new(if with_control {
                project.tracks.len()
            } else {
                0
            })),
            ..Shared::default()
        };
        shared.configure_tracks(&project.tracks, &InstrumentGains::new());
        shared.playing.store(true, Ordering::Relaxed);
        let shared = Arc::new(shared);
        let (live_tx, live_rx) = if with_live {
            let (tx, rx) = crate::live::channel_with_control(
                Some(Arc::clone(&shared.live_control)),
                project.tracks.iter().map(|track| track.id).collect(),
            );
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let (record_tx, record_rx) = crate::record::channel();
        let transport = Transport::new(
            Tick::ZERO,
            project.loop_range,
            project.length,
            120.0,
            48_000,
        );
        let renderer = Renderer {
            transport,
            tracks: vec![node],
            shared: Arc::clone(&shared),
            live: live_rx,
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
        };
        ProbeRig {
            shared,
            renderer,
            live: live_tx,
            recorded: Some(record_rx),
        }
    }

    #[test]
    fn runtime_calibration_gain_reaches_gains_at_without_touching_the_fader() {
        let project = silent_project();
        let mut rig = probe_rig(&project, Vec::new(), false);
        rig.shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        rig.renderer.apply_track_state();
        let base = rig.renderer.tracks[0].gains_at(Tick::ZERO);
        assert!(base.0 > 0.0, "基准增益必须为正，否则后面的比例没有意义");

        // 运行时换音源校准（换音源/调校准时 UI 就会这么调）：必须真的进到
        // `gains_at`，而不是被建引擎时的旧校准覆盖回去。
        rig.shared.set_track_mix(0, 1.0, 0.5, 0.0);
        rig.renderer.apply_track_state();
        let calibrated = rig.renderer.tracks[0].gains_at(Tick::ZERO);
        assert!(
            (calibrated.0 / base.0 - 0.5).abs() < 1e-5,
            "运行时校准增益没进 gains_at：{} vs {}",
            calibrated.0,
            base.0
        );
        assert!(
            (rig.renderer.tracks[0].volume - 1.0).abs() < 1e-6,
            "推子基准不能被校准值污染"
        );

        // 每块重新求值的路径（停止时的 Read 增益也一样）用的必须是新校准。
        rig.renderer.tracks[0].set_read_gain(Tick::ZERO);
        let mut left = [0.0];
        let mut right = [0.0];
        rig.renderer.tracks[0].mix_into(&mut left, &mut right, 1);
        assert!(
            (rig.renderer.tracks[0].applied_l - calibrated.0).abs() < 1e-6,
            "块内实际下发的增益没跟上运行时校准：{} vs {}",
            rig.renderer.tracks[0].applied_l,
            calibrated.0
        );

        // 自动化仍然优先：车道钉在 0 时，无论校准值多大都该静音。
        rig.shared.track_automation_volume[0].write(Some(&TrackAutomationLane {
            target: AutomationTarget::Volume,
            points: vec![AutomationPoint {
                at: Tick::ZERO,
                value: 0.0,
                shape: AutomationShape::Linear,
            }],
        }));
        rig.shared.set_track_mix(0, 1.0, 2.0, 0.0);
        rig.renderer.apply_track_state();
        let automated = rig.renderer.tracks[0].gains_at(Tick::ZERO);
        assert!(
            automated.0 < 1e-6,
            "自动化必须优先于推子/校准：{}",
            automated.0
        );
    }

    /// 切监听轨只收拾实时层：旧轨上正在播的时间线音符必须继续响。
    #[test]
    fn switching_the_monitor_track_keeps_timeline_notes_playing() {
        use motiflow_core::schedule::{EventKind, TimedEvent};

        let project = silent_project();
        // 时间线：tick 0 的长音符 + Clip 里踩下的 Sustain，到第 2 小节才松。
        let timeline = vec![
            TimedEvent {
                at: Tick::ZERO,
                kind: EventKind::NoteOn {
                    key: 60,
                    velocity: 100,
                },
            },
            TimedEvent {
                at: Tick::ZERO,
                kind: EventKind::ControlChange {
                    controller: motiflow_core::performance::CC_SUSTAIN,
                    value: 127,
                },
            },
            TimedEvent {
                at: Tick(3_840),
                kind: EventKind::NoteOff { key: 60 },
            },
        ];
        let mut rig = probe_rig(&project, timeline, true);
        rig.shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);

        // 用户按住一个实时键：它会落在监听轨上。
        let live = rig.live.as_ref().expect("实时通道");
        assert!(live.note_on(None, 67, 100));
        rig.renderer.render_chunk(MAX_BLOCK);
        let first = rig.renderer.tracks[0].source.take_events();
        assert!(
            first.contains(&SourceEvent::NoteOn {
                offset: 0,
                key: 60,
                velocity: 100
            }),
            "时间线音符应该起音：{first:?}"
        );
        assert!(
            first.contains(&SourceEvent::NoteOn {
                offset: 0,
                key: 67,
                velocity: 100
            }),
            "实时音符应该起音：{first:?}"
        );
        let cursor_before = rig.renderer.tracks[0].timeline.cursor();

        // 切监听轨：UI 先给旧轨记一次实时层复位，再改落点。
        rig.shared.request_live_reset(0);
        rig.shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(2))), Ordering::Relaxed);
        rig.renderer.render_chunk(MAX_BLOCK);
        let events = rig.renderer.tracks[0].source.take_events();

        assert!(
            !events.contains(&SourceEvent::AllSoundOff),
            "切监听轨不许对旧轨清音，否则时间线音符被误杀：{events:?}"
        );
        assert!(
            events.contains(&SourceEvent::NoteOff { offset: 0, key: 67 }),
            "旧监听轨上实时按住的键必须可靠放掉：{events:?}"
        );
        assert!(
            !rig.renderer.held.contains(TrackId(1), 67),
            "按键状态也要跟着释放"
        );
        let safe_cc = events
            .iter()
            .position(|event| {
                *event
                    == SourceEvent::ControlChange {
                        offset: 0,
                        controller: motiflow_core::performance::CC_SUSTAIN,
                        value: 0,
                    }
            })
            .expect("实时踏板必须先拨回安全值");
        assert!(
            events.contains(&SourceEvent::PitchBend {
                offset: 0,
                value: 0
            }),
            "实时弯音必须回中：{events:?}"
        );
        let chased = events.iter().position(|event| {
            *event
                == SourceEvent::ControlChange {
                    offset: 0,
                    controller: motiflow_core::performance::CC_SUSTAIN,
                    value: 127,
                }
        });
        let chased = chased.expect("时间线的 Sustain 状态必须被重新 chase 回来，不能永久改掉");
        assert!(
            chased > safe_cc,
            "必须先复位实时值、再 chase 时间线值：{events:?}"
        );
        assert_eq!(
            rig.renderer.tracks[0].timeline.cursor(),
            cursor_before,
            "切监听轨不能 reset 时间线游标"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SourceEvent::NoteOn { key: 60, .. })),
            "时间线音符不能被重新触发：{events:?}"
        );
    }

    /// 切监听轨时，旧轨上**全部**实时按住的键都必须拿到 NoteOff，紧随其后的
    /// CC64/Bend 安全值和四条时间线 chase 一条都不许被段首队列挤掉。
    ///
    /// 回归点：段首队列曾经只有 16 格。`handle_live_resets` 先给旧监听轨的每个
    /// 实时键 push 一条 NoteOff（最多 [`HELD_SLOTS`] 条），16 格立刻填满，后面的
    /// 安全值和 chase 被静默丢弃——切完监听轨还挂着音、踏板/弯音停在实时值上。
    /// 段首队列允许跨块遗留（块尾 `panic()` 排的安全值要等下一块），遗留也不许
    /// 挤掉下一次的安全命令，所以两种起步状态都测。
    #[test]
    fn monitor_switch_releases_every_held_key_without_dropping_safety_or_chase() {
        use motiflow_core::performance::{CC_EXPRESSION, CC_MODULATION, CC_SUSTAIN};
        use motiflow_core::schedule::{EventKind, TimedEvent};

        let mut project = silent_project();
        project.tracks[0].clips.clear();
        // Clip 里踩死的踏板 + 拉满的弯音：切轨的 chase 必须把它们补回来。
        let timeline = vec![
            TimedEvent {
                at: Tick::ZERO,
                kind: EventKind::ControlChange {
                    controller: CC_SUSTAIN,
                    value: 127,
                },
            },
            TimedEvent {
                at: Tick::ZERO,
                kind: EventKind::PitchBend { value: 4_095 },
            },
        ];
        // 一次按满 `HELD_SLOTS` 个实时键：键位互不相同，正好把按键表填满。
        let keys: Vec<u8> = (0..HELD_SLOTS as u8).map(|index| 36 + index).collect();
        let block = Duration::from_secs_f64(MAX_BLOCK as f64 / 48_000.0);

        for leftover_head in [false, true] {
            let mut rig = probe_rig(&project, timeline.clone(), true);
            rig.shared
                .monitor_track
                .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
            let block_start = Instant::now();
            rig.renderer.render_chunk_at(MAX_BLOCK, block_start);
            // 建轨与首块自己的 chase/时间线事件先清掉，只看切轨那一块。
            let _ = rig.renderer.tracks[0].source.take_events();

            let live = rig.live.as_ref().expect("实时通道");
            for key in &keys {
                assert!(live.note_on(None, *key, 100), "实时键 {key} 没进队列");
            }
            rig.renderer.render_chunk_at(MAX_BLOCK, block_start + block);
            let _ = rig.renderer.tracks[0].source.take_events();
            assert_eq!(
                rig.renderer.held.count_track(TrackId(1)),
                HELD_SLOTS,
                "实时按住的键必须全部记在册"
            );

            if leftover_head {
                // 模拟「上一块在块尾清音」（循环回绕 / 播完 / seek 都会这样）：
                // 安全值停在 head 里等下一块，chase 也还挂着 pending。跨块遗留的
                // 段首命令不许把下一块切轨的安全命令挤出去。
                rig.renderer.tracks[0].panic();
                let _ = rig.renderer.tracks[0].source.take_events();
            }

            // 切监听轨：UI 先给旧轨记一次实时层复位，再改落点。
            rig.shared.request_live_reset(0);
            rig.shared
                .monitor_track
                .store(encode_track_id(Some(TrackId(2))), Ordering::Relaxed);
            rig.renderer
                .render_chunk_at(MAX_BLOCK, block_start + block + block);
            let events = rig.renderer.tracks[0].source.take_events();

            // 1. 每个实时按住的键都要有 NoteOff：一个都不许丢（挂音就是这么来的）。
            for key in &keys {
                assert!(
                    events.contains(&SourceEvent::NoteOff {
                        offset: 0,
                        key: *key
                    }),
                    "切监听轨后 key {key} 没有 NoteOff（挂音）：{events:?}"
                );
            }
            assert_eq!(
                rig.renderer.held.count_track(TrackId(1)),
                0,
                "按键状态必须跟着释放"
            );
            assert!(
                !events.contains(&SourceEvent::AllSoundOff),
                "切监听轨只收拾实时层，不许清音：{events:?}"
            );

            // 2. 安全值真的发出去了：踏板抬起、弯音回中。
            let safety_cc = events
                .iter()
                .position(|event| {
                    *event
                        == SourceEvent::ControlChange {
                            offset: 0,
                            controller: CC_SUSTAIN,
                            value: 0,
                        }
                })
                .unwrap_or_else(|| panic!("实时踏板必须先拨回安全值：{events:?}"));
            let safety_bend = events
                .iter()
                .position(|event| {
                    *event
                        == SourceEvent::PitchBend {
                            offset: 0,
                            value: 0,
                        }
                })
                .unwrap_or_else(|| panic!("实时弯音必须先回中：{events:?}"));

            // 3. 四条 chase 全部落地（Sustain / Modulation / Expression / 弯音），
            //    且都排在安全值之后：同一块里最后一个值就是时间线的值。
            let last_value = |controller: u8| -> Option<u8> {
                events.iter().rev().find_map(|event| match *event {
                    SourceEvent::ControlChange {
                        controller: seen,
                        value,
                        ..
                    } if seen == controller => Some(value),
                    _ => None,
                })
            };
            assert_eq!(
                last_value(CC_SUSTAIN),
                Some(127),
                "时间线的 Sustain 必须最后生效：{events:?}"
            );
            assert_eq!(
                last_value(CC_MODULATION),
                Some(0),
                "chase 的 Modulation 没发出去：{events:?}"
            );
            assert_eq!(
                last_value(CC_EXPRESSION),
                Some(127),
                "chase 的 Expression 没发出去：{events:?}"
            );
            assert!(
                events
                    .iter()
                    .rposition(|event| *event
                        == SourceEvent::ControlChange {
                            offset: 0,
                            controller: CC_SUSTAIN,
                            value: 127,
                        })
                    .is_some_and(|chased| chased > safety_cc),
                "必须先复位实时值、再 chase 时间线值：{events:?}"
            );
            assert!(
                events
                    .iter()
                    .rposition(|event| *event
                        == SourceEvent::PitchBend {
                            offset: 0,
                            value: 4_095
                        })
                    .is_some_and(|chased| chased > safety_bend),
                "chase 的弯音必须排在回中之后：{events:?}"
            );
            assert_eq!(
                events.iter().rev().find_map(|event| match *event {
                    SourceEvent::PitchBend { value, .. } => Some(value),
                    _ => None,
                }),
                Some(4_095),
                "时间线的弯音必须最后生效：{events:?}"
            );

            // 4. offset 仍然合法：段首命令全部落在 offset 0，任何事件都不越块。
            assert!(
                events
                    .iter()
                    .filter_map(offset_of)
                    .all(|offset| offset < MAX_BLOCK as u32),
                "切轨那一块的命令 offset 越界：{events:?}"
            );
            assert!(
                events
                    .iter()
                    .filter(|event| matches!(event, SourceEvent::NoteOff { .. }))
                    .filter_map(offset_of)
                    .all(|offset| offset == 0),
                "切轨 NoteOff 必须落在段首：{events:?}"
            );
        }
    }

    /// 暂停会 panic 掉 Sustain/Bend；恢复播放必须按当前位置重新 chase。
    #[test]
    fn resuming_after_pause_rechases_control_state_without_retriggering() {
        use motiflow_core::schedule::{EventKind, TimedEvent};

        let project = silent_project();
        let timeline = vec![
            TimedEvent {
                at: Tick::ZERO,
                kind: EventKind::NoteOn {
                    key: 60,
                    velocity: 100,
                },
            },
            TimedEvent {
                at: Tick::ZERO,
                kind: EventKind::ControlChange {
                    controller: motiflow_core::performance::CC_SUSTAIN,
                    value: 127,
                },
            },
            TimedEvent {
                at: Tick::ZERO,
                kind: EventKind::PitchBend { value: 2048 },
            },
            TimedEvent {
                at: Tick(3_840),
                kind: EventKind::NoteOff { key: 60 },
            },
        ];
        let mut rig = probe_rig(&project, timeline, false);
        rig.renderer.render_chunk(MAX_BLOCK);
        let _ = rig.renderer.tracks[0].source.take_events();
        let cursor_before = rig.renderer.tracks[0].timeline.cursor();
        let position_before = rig.renderer.transport.tick_f64();

        // 暂停：立即静音（Reset 掉 Sustain/Bend）。
        rig.shared.playing.store(false, Ordering::Release);
        rig.shared.silence_pending.store(true, Ordering::Release);
        rig.renderer.render_chunk(MAX_BLOCK);
        let paused = rig.renderer.tracks[0].source.take_events();
        assert!(
            paused.contains(&SourceEvent::AllSoundOff),
            "暂停必须立即静音：{paused:?}"
        );

        // 恢复播放：按当前位置重新 chase，不 reset 游标、不重发音符。
        rig.shared.playing.store(true, Ordering::Release);
        rig.renderer.render_chunk(MAX_BLOCK);
        let resumed = rig.renderer.tracks[0].source.take_events();
        assert!(
            resumed.contains(&SourceEvent::ControlChange {
                offset: 0,
                controller: motiflow_core::performance::CC_SUSTAIN,
                value: 127,
            }),
            "恢复播放必须把 Clip 的 Sustain 补回来：{resumed:?}"
        );
        assert!(
            resumed.contains(&SourceEvent::PitchBend {
                offset: 0,
                value: 2048
            }),
            "恢复播放必须把 Clip 的弯音补回来：{resumed:?}"
        );
        assert!(
            !resumed
                .iter()
                .any(|event| matches!(event, SourceEvent::NoteOn { key: 60, .. })),
            "恢复播放不能重发音符：{resumed:?}"
        );
        assert_eq!(
            rig.renderer.tracks[0].timeline.cursor(),
            cursor_before,
            "恢复播放不能 reset 时间线游标"
        );
        assert!(
            rig.renderer.transport.tick_f64() > position_before,
            "恢复播放应从暂停位置继续前进"
        );
    }

    /// 块内 offset：同一块里的连续弯音不能被拍平到块首，录音 tick 也要带上位置。
    #[test]
    fn live_pitch_bends_keep_sub_block_offsets_and_recording_ticks() {
        let mut project = silent_project();
        project.tracks[0].clips.clear();
        let mut rig = probe_rig(&project, Vec::new(), true);
        rig.shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        rig.shared
            .record_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        let live = rig.live.as_ref().expect("实时通道");

        // 第一块只是建立时钟基准：还没有「上一块」，偏移一律是块首。
        let block_start = Instant::now();
        let block = Duration::from_secs_f64(MAX_BLOCK as f64 / 48_000.0);
        rig.renderer.render_chunk_at(MAX_BLOCK, block_start);
        // 建轨时的 chase 会补一轮默认 CC（Sustain 0 / Expression 127 …），
        // 与块内定位无关，先清掉。
        let _ = rig.renderer.tracks[0].source.take_events();

        // 三条弯音分别在上一次回调的起点 / 中点 / 这一块开始前入队。
        assert!(
            live.send_timed(LiveEvent::pitch_bend(None, 100), Some(block_start))
                .queued
        );
        assert!(
            live.send_timed(
                LiveEvent::pitch_bend(None, 200),
                Some(block_start + block / 2)
            )
            .queued
        );
        assert!(
            live.send_timed(LiveEvent::pitch_bend(None, 300), Some(block_start + block))
                .queued
        );
        rig.renderer.render_chunk_at(MAX_BLOCK, block_start + block);

        let events = rig.renderer.tracks[0].source.take_events();
        let bends: Vec<(u32, i16)> = events
            .iter()
            .filter_map(|event| match *event {
                SourceEvent::PitchBend { offset, value } => Some((offset, value)),
                _ => None,
            })
            .collect();
        assert_eq!(bends.len(), 3, "三条弯音都要送到音源：{events:?}");
        let offsets: Vec<u32> = bends.iter().map(|(offset, _)| *offset).collect();
        assert_eq!(offsets[0], 0, "最早的事件在块首");
        assert!(
            (200..320).contains(&offsets[1]),
            "中点入队的事件应落在块中间，而不是又回到块首：{offsets:?}"
        );
        assert!(
            offsets[2] >= MAX_BLOCK as u32 - 1,
            "最晚的事件应被夹到块尾：{offsets:?}"
        );
        assert!(
            offsets.windows(2).all(|pair| pair[0] < pair[1]),
            "同一块内的事件必须保持先后顺序：{offsets:?}"
        );
        assert_ne!(
            offsets[0], offsets[1],
            "不同入队时刻不能塌成同一个采样（旧实现的 bug）"
        );

        // 录音时间戳要包含块内位置：三条弯音不能共用一个 tick。
        let recorded: Vec<RecordedEvent> =
            rig.recorded.as_ref().expect("录音通道").drain().collect();
        let ticks: Vec<Tick> = recorded
            .iter()
            .map(|event| match event.kind {
                RecordedKind::PitchBend { .. } => event.at,
                other => panic!("不该有其它录音事件：{other:?}"),
            })
            .collect();
        assert_eq!(ticks.len(), 3, "三条弯音都要录下来");
        assert!(
            ticks[0] < ticks[1] && ticks[1] < ticks[2],
            "录音 tick 必须包含块内位置：{ticks:?}"
        );
        // 120 BPM 下每帧 0.04 tick：块首 20.48，块尾约 40.9。
        assert!(
            (20..=21).contains(&ticks[0].0),
            "块首事件的 tick 不对：{:?}",
            ticks[0]
        );
        assert!(
            (40..=41).contains(&ticks[2].0),
            "块尾事件的 tick 不对：{:?}",
            ticks[2]
        );
    }

    /// 上游实时队列的丢弃计数必须能被 Engine/UI 取走并清零。
    /// 实时事件的录音时间戳走速度表积分：块里跨过 120→240 BPM 时，
    /// 线性外推（tick 966）会比真实位置（约 977）早 11 tick。
    #[test]
    fn live_event_timestamps_follow_the_tempo_map_inside_the_block() {
        use motiflow_core::time::Curve;

        let mut project = silent_project();
        project.tracks[0].clips.clear();
        let mut rig = probe_rig(&project, Vec::new(), true);
        rig.shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        rig.shared
            .record_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);

        let mut map = TempoMap::constant(120.0);
        assert!(map.set_points(&[
            (Tick::ZERO, 120.0, Curve::Step),
            (Tick(955), 240.0, Curve::Step),
        ]));
        let tempo = Arc::new(map);
        rig.renderer.transport.set_tempo_map(Arc::clone(&tempo));

        let block = Duration::from_secs_f64(MAX_BLOCK as f64 / 48_000.0);
        let t0 = Instant::now();
        // 第一块只为把时钟的 previous 立起来，然后回到 950 起播。
        rig.renderer.render_chunk_at(MAX_BLOCK, t0);
        rig.renderer.transport.seek_clamped(Tick(950));

        // 事件放在块内第 400 帧。
        let enqueued = t0 + Duration::from_secs_f64(400.0 / 48_000.0);
        let sent = rig.live.as_ref().expect("实时通道").send_timed(
            LiveEvent::note_on(Some(TrackId(1)), 60, 100),
            Some(enqueued),
        );
        assert!(sent.queued, "实时事件没进队列");

        rig.renderer.render_chunk_at(MAX_BLOCK, t0 + block);
        let recorded: Vec<_> = rig.recorded.as_ref().expect("录音通道").drain().collect();
        assert_eq!(recorded.len(), 1, "应只录到一条 Note On：{recorded:?}");

        let expected = tempo.sec_to_tick_f(tempo.tick_to_sec_f(950.0) + 400.0 / 48_000.0);
        let at = recorded[0].at.0 as f64;
        assert!(
            (at - expected).abs() <= 1.0,
            "时间戳应接近积分结果 {expected:.2}，实际 {at}"
        );
        // 旧写法：950 + 400 × 0.04 = 966。
        assert!(
            (at - 966.0).abs() > 5.0,
            "线性外推会得到 966，必须能区分出来（实际 {at}）"
        );
    }

    #[test]
    fn live_sender_exposes_take_dropped_semantics() {
        let (tx, _rx) = crate::live::channel();
        for index in 0..1024 {
            assert!(tx.note_on(None, (index % 128) as u8, 100));
        }
        assert!(!tx.note_on(None, 60, 100));
        let dropped = tx.take_dropped();
        assert_eq!(dropped.note_events, 1);
        assert_eq!(dropped.total(), 1);
        assert!(tx.take_dropped().is_empty(), "take 之后必须清零");
    }

    /// 探针事件里的块内 offset（`AllSoundOff` 没有 offset）。
    fn offset_of(event: &SourceEvent) -> Option<u32> {
        Some(match *event {
            SourceEvent::NoteOn { offset, .. }
            | SourceEvent::NoteOff { offset, .. }
            | SourceEvent::ControlChange { offset, .. }
            | SourceEvent::PitchBend { offset, .. } => offset,
            SourceEvent::AllSoundOff => return None,
        })
    }

    /// 同一条轨上「实时 CC/Bend + 时间线事件 + 最终状态补偿 + 可靠 NoteOff」
    /// 全部挤在一块里时，落到音源上的 offset 必须单调、最终值必须正确。
    ///
    /// 这正是旧实现的破绽：实时事件先按真实块内 offset 发出去（可能 > 0），
    /// 随后最终状态补偿、可靠 NoteOff、时间线事件又从 offset 0 各发一遍，
    /// sfizz 的 delay-order 被打破（`vendor/sfizz/include/sfizz.h` 写明乱序时
    /// 行为未定义），最新到达的控制值反而被同块里更旧的排队值盖掉。
    #[test]
    fn live_timeline_state_and_reliable_note_offs_stay_delay_ordered() {
        use motiflow_core::schedule::{EventKind, TimedEvent};

        let mut project = silent_project();
        project.tracks[0].clips.clear();
        let event = |at: i64, kind| TimedEvent { at: Tick(at), kind };
        // 时间线落在**第二块**里（第一块只用来建立块时钟，并把建轨时的 chase 用掉）。
        // tick 26 上凑齐 Note Off → CC → Bend → Note On，验证时间线内部顺序没被拆。
        // 120 BPM / 48 kHz：每帧 0.04 tick，第二块起点是 tick 20.48。
        let timeline = vec![
            event(
                22,
                EventKind::NoteOn {
                    key: 60,
                    velocity: 100,
                },
            ),
            event(26, EventKind::NoteOff { key: 61 }),
            event(
                26,
                EventKind::ControlChange {
                    controller: 11,
                    value: 40,
                },
            ),
            event(26, EventKind::PitchBend { value: 900 }),
            event(
                26,
                EventKind::NoteOn {
                    key: 61,
                    velocity: 80,
                },
            ),
            event(30, EventKind::NoteOff { key: 60 }),
            event(
                38,
                EventKind::NoteOn {
                    key: 64,
                    velocity: 90,
                },
            ),
        ];
        let mut rig = probe_rig_with(&project, timeline, true, true);
        rig.shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        let block_start = Instant::now();
        let block = Duration::from_secs_f64(MAX_BLOCK as f64 / 48_000.0);
        rig.renderer.render_chunk_at(MAX_BLOCK, block_start);
        let _ = rig.renderer.tracks[0].source.take_events();

        let live = rig.live.as_ref().expect("实时通道");
        // 实时 CC 在块 1/4 处、弯音在 3/4 处：真实块内间距必须保留。
        assert!(
            live.send_timed(
                LiveEvent::control_change(Some(TrackId(1)), 7, 40),
                Some(block_start + block / 4)
            )
            .queued
        );
        assert!(
            live.send_timed(
                LiveEvent::pitch_bend(Some(TrackId(1)), 300),
                Some(block_start + block * 3 / 4)
            )
            .queued
        );
        // 把 FIFO 塞满（2 条已入队 + 1022 条 = 容量 1024）：之后的新值进不了队列，
        // 只能靠「最终 CC/Bend 状态」补偿送达。
        for _ in 0..1022 {
            assert!(
                live.send_timed(
                    LiveEvent::note_off(Some(TrackId(1)), 63),
                    Some(block_start + block)
                )
                .queued
            );
        }
        assert!(
            !live
                .send_timed(
                    LiveEvent::control_change(Some(TrackId(1)), 7, 90),
                    Some(block_start + block)
                )
                .queued,
            "夹具必须真的把 FIFO 塞满，否则测不到最终状态补偿"
        );
        // 切轨用的可靠 NoteOff 走独立位图，队列饱和也照样送达。
        assert!(Engine::request_live_note_off(&rig.shared, 0, 62));

        rig.renderer.render_chunk_at(MAX_BLOCK, block_start + block);
        let events = rig.renderer.tracks[0].source.take_events();

        // 1. 整条流单调不减——sfizz 对同一声源的硬要求。
        let offsets: Vec<u32> = events.iter().filter_map(offset_of).collect();
        assert_eq!(offsets.len(), events.len(), "这一块不该有 AllSoundOff");
        assert!(
            offsets.windows(2).all(|pair| pair[0] <= pair[1]),
            "offset 倒退了（delay-order 被破坏）：{offsets:?}"
        );

        // 2. 时间线同一 tick 的四类事件顺序不变，也没有被实时事件插进来。
        let tick_26 = events
            .iter()
            .position(|event| {
                *event
                    == SourceEvent::NoteOff {
                        offset: 138,
                        key: 61,
                    }
            })
            .expect("时间线 Note Off 应该在 offset 138");
        assert_eq!(
            events[tick_26 + 1],
            SourceEvent::ControlChange {
                offset: 138,
                controller: 11,
                value: 40
            },
            "Note Off 之后必须紧跟同一 tick 的 CC：{events:?}"
        );
        assert_eq!(
            events[tick_26 + 2],
            SourceEvent::PitchBend {
                offset: 138,
                value: 900
            },
            "CC 之后是 Bend：{events:?}"
        );
        assert_eq!(
            events[tick_26 + 3],
            SourceEvent::NoteOn {
                offset: 138,
                key: 61,
                velocity: 80
            },
            "最后才是同一 tick 的 Note On：{events:?}"
        );

        // 3. 实时事件的块内间距保留，并按 offset 与时间线事件正确交叉。
        let live_cc = events
            .iter()
            .position(|event| {
                matches!(
                    *event,
                    SourceEvent::ControlChange {
                        offset,
                        controller: 7,
                        value: 40
                    } if (120..=136).contains(&offset)
                )
            })
            .unwrap_or_else(|| panic!("实时 CC 必须带真实块内位置（约 1/4 块）：{events:?}"));
        let at_22 = events
            .iter()
            .position(|event| {
                *event
                    == SourceEvent::NoteOn {
                        offset: 38,
                        key: 60,
                        velocity: 100,
                    }
            })
            .expect("tick 22 的 Note On 在 offset 38");
        assert!(
            at_22 < live_cc && live_cc < tick_26,
            "实时 CC 应该夹在两条时间线事件之间"
        );
        let live_bend = events
            .iter()
            .position(|event| {
                matches!(
                    *event,
                    SourceEvent::PitchBend { offset, value: 300 } if (370..=400).contains(&offset)
                )
            })
            .unwrap_or_else(|| panic!("实时弯音必须带真实块内位置（约 3/4 块）：{events:?}"));
        let at_30 = events
            .iter()
            .position(|event| {
                *event
                    == SourceEvent::NoteOff {
                        offset: 238,
                        key: 60,
                    }
            })
            .expect("tick 30 的 Note Off 在 offset 238");
        let at_38 = events
            .iter()
            .position(|event| {
                *event
                    == SourceEvent::NoteOn {
                        offset: 438,
                        key: 64,
                        velocity: 90,
                    }
            })
            .expect("tick 38 的 Note On 在 offset 438");
        assert!(
            at_30 < live_bend && live_bend < at_38,
            "实时弯音应该夹在两条时间线事件之间"
        );

        // 4. 最终 CC 状态收敛到**最新**值，而且排在排队值之后（后写者胜）。
        let cc7: Vec<(u32, u8)> = events
            .iter()
            .filter_map(|event| match *event {
                SourceEvent::ControlChange {
                    offset,
                    controller: 7,
                    value,
                } => Some((offset, value)),
                _ => None,
            })
            .collect();
        assert_eq!(cc7.len(), 2, "一条实时值 + 一条最终状态补偿：{cc7:?}");
        assert_eq!(cc7[0].1, 40);
        assert_eq!(
            cc7[1].1, 90,
            "最终状态必须是最新值，不能被同块里更早排队的旧值覆盖：{cc7:?}"
        );
        assert!(
            cc7[1].0 > cc7[0].0 && cc7[1].0 == MAX_BLOCK as u32 - 1,
            "补偿要落在段尾，才不会被排队值反过来覆盖：{cc7:?}"
        );

        // 5. 弯音的最终状态同样是实时层的最新值。
        let last_bend = events.iter().rev().find_map(|event| match *event {
            SourceEvent::PitchBend { value, .. } => Some(value),
            _ => None,
        });
        assert_eq!(last_bend, Some(300), "弯音的最终状态没收敛：{events:?}");

        // 6. 可靠 NoteOff 不丢，而且排在所有实时事件之后。
        assert_eq!(
            events.last(),
            Some(&SourceEvent::NoteOff {
                offset: MAX_BLOCK as u32 - 1,
                key: 62
            }),
            "可靠 NoteOff 必须贴在段尾（晚于本块所有实时 Note On）"
        );
    }

    /// 块里撞上循环终点：本块的实时事件、最终状态补偿、可靠 NoteOff 都不许
    /// 越过第一段——越过就落到了回绕后的采样上，甚至会盖掉回绕后的新内容。
    #[test]
    fn queued_commands_never_cross_the_loop_boundary() {
        use motiflow_core::schedule::{EventKind, TimedEvent};

        let mut project = silent_project();
        project.tracks[0].clips.clear();
        project.length = Tick(3_840);
        // 循环 0..960 tick（= 24_000 帧）。播到 956 tick 时本块被切成
        // 「100 帧 + 412 帧」两段，段尾只有 99。
        project.loop_range = Some((Tick::ZERO, Tick(960)));
        let timeline = vec![
            TimedEvent {
                at: Tick::ZERO,
                kind: EventKind::NoteOn {
                    key: 60,
                    velocity: 100,
                },
            },
            TimedEvent {
                at: Tick(957),
                kind: EventKind::NoteOn {
                    key: 61,
                    velocity: 100,
                },
            },
        ];
        let mut rig = probe_rig_with(&project, timeline, true, true);
        rig.shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        let block_start = Instant::now();
        let block = Duration::from_secs_f64(MAX_BLOCK as f64 / 48_000.0);
        rig.renderer.render_chunk_at(MAX_BLOCK, block_start);
        let _ = rig.renderer.tracks[0].source.take_events();

        // 定位到循环尾前 4 tick：走真实 seek 路径（handle_control → 轨道 reset + panic）。
        rig.shared.seek_wrap.store(false, Ordering::Relaxed);
        rig.shared.seek_milli.store(956_000, Ordering::Relaxed);
        rig.shared.seek_pending.store(true, Ordering::Release);
        let live = rig.live.as_ref().expect("实时通道");
        assert!(
            live.send_timed(
                LiveEvent::note_on(Some(TrackId(1)), 64, 100),
                Some(block_start)
            )
            .queued
        );
        assert!(
            live.send_timed(
                LiveEvent::control_change(Some(TrackId(1)), 7, 40),
                Some(block_start + block / 4)
            )
            .queued
        );
        assert!(Engine::request_live_note_off(&rig.shared, 0, 62));

        rig.renderer.render_chunk_at(MAX_BLOCK, block_start + block);
        let events = rig.renderer.tracks[0].source.take_events();

        // 回绕会清音一次（走的就是 panic）。用它把两个段切开。
        let wrap = events
            .iter()
            .rposition(|event| *event == SourceEvent::AllSoundOff)
            .unwrap_or_else(|| panic!("块里必须真的回绕并清音：{events:?}"));
        let first = &events[..wrap];
        let offsets: Vec<u32> = first.iter().filter_map(offset_of).collect();
        assert!(!offsets.is_empty(), "第一段不能是空的：{first:?}");
        assert!(
            offsets.iter().all(|offset| *offset < 100),
            "本块命令越过第一段（100 帧）：{offsets:?}"
        );
        // 第一段里：实时 Note On 夹到段首，时间线 tick 957 落在 offset 25。
        assert!(
            first.contains(&SourceEvent::NoteOn {
                offset: 0,
                key: 64,
                velocity: 100
            }),
            "实时 Note On 没进第一段：{first:?}"
        );
        assert!(
            first.contains(&SourceEvent::NoteOn {
                offset: 25,
                key: 61,
                velocity: 100
            }),
            "时间线 tick 957 应该在 offset 25：{first:?}"
        );
        // 最终状态补偿和可靠 NoteOff 都夹在段尾 99，而不是整块末尾的 511。
        assert!(
            first.contains(&SourceEvent::ControlChange {
                offset: 99,
                controller: 7,
                value: 40
            }),
            "最终 CC 状态没落到段尾：{first:?}"
        );
        assert_eq!(
            first.last(),
            Some(&SourceEvent::NoteOff {
                offset: 99,
                key: 62
            }),
            "可靠 NoteOff 必须落在段尾、且不越段：{first:?}"
        );

        // 回绕后的第二段从 offset 0 重新开始：tick 0 的时间线事件重新可调度。
        let second = &events[wrap + 1..];
        assert!(
            second.contains(&SourceEvent::NoteOn {
                offset: 0,
                key: 60,
                velocity: 100
            }),
            "回绕后 tick 0 的事件要重新发：{second:?}"
        );
        assert!(
            second
                .iter()
                .filter_map(offset_of)
                .all(|offset| offset < 412),
            "第二段的 offset 越界：{second:?}"
        );
    }

    /// 清音优先：同一块里早就排队的实时 Note On、最终状态补偿、可靠 NoteOff
    /// 都不能排在清音之后——排在后面就会把刚清掉的音重新起回来。
    #[test]
    fn panic_in_a_block_drops_everything_queued_behind_it() {
        let sustain = motiflow_core::performance::CC_SUSTAIN;
        let mut project = silent_project();
        project.tracks[0].clips.clear();
        let mut rig = probe_rig_with(&project, Vec::new(), true, true);
        rig.shared
            .monitor_track
            .store(encode_track_id(Some(TrackId(1))), Ordering::Relaxed);
        let block_start = Instant::now();
        let block = Duration::from_secs_f64(MAX_BLOCK as f64 / 48_000.0);
        rig.renderer.render_chunk_at(MAX_BLOCK, block_start);
        let _ = rig.renderer.tracks[0].source.take_events();

        let live = rig.live.as_ref().expect("实时通道");
        // 本块已经排好：实时音符 + 踩下的踏板（最终状态补偿）+ 可靠 NoteOff。
        assert!(
            live.send_timed(
                LiveEvent::note_on(Some(TrackId(1)), 60, 100),
                Some(block_start)
            )
            .queued
        );
        assert!(
            live.send_timed(
                LiveEvent::control_change(Some(TrackId(1)), sustain, 127),
                Some(block_start)
            )
            .queued
        );
        assert!(Engine::request_live_note_off(&rig.shared, 0, 62));
        // 暂停/断连：全局清音必须压过本块所有已排队的命令。
        rig.shared.silence_pending.store(true, Ordering::Release);

        rig.renderer.render_chunk_at(MAX_BLOCK, block_start + block);
        let events = rig.renderer.tracks[0].source.take_events();
        let panic_at = events
            .iter()
            .position(|event| *event == SourceEvent::AllSoundOff)
            .unwrap_or_else(|| panic!("清音必须发出：{events:?}"));
        assert!(
            !events[panic_at..]
                .iter()
                .any(|event| matches!(event, SourceEvent::NoteOn { .. })),
            "清音之后不许再有 Note On（排队的事件必须作废）：{events:?}"
        );
        assert!(
            !events[panic_at..].iter().any(|event| matches!(
                event,
                SourceEvent::ControlChange {
                    controller: 64,
                    value: 127,
                    ..
                }
            )),
            "实时踏板的旧值不许在清音之后被补偿回来：{events:?}"
        );
        assert!(
            events[panic_at..].contains(&SourceEvent::ControlChange {
                offset: 0,
                controller: sustain,
                value: 0
            }),
            "清音之后必须留下安全踏板值：{events:?}"
        );
    }
    #[test]
    fn audio_track_is_mixed_offline_and_reports_its_status() {
        use motiflow_core::project::{AudioClip, Clip, ClipId, Track};
        use motiflow_core::time::TimeSignature;

        let dir = std::env::temp_dir().join(format!("motiflow-audio-track-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("take.wav");
        let mut writer = crate::wav::Pcm24Writer::create(&path, 1, 48_000).unwrap();
        let ramp: Vec<f32> = (0..4_800)
            .map(|i| (i as f32 / 48_000.0 * 440.0 * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        writer.write(&ramp).unwrap();
        writer.finish().unwrap();

        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 1);
        let mut track = Track::new_audio(TrackId(1), "Audio");
        track.volume = 1.0;
        let audio = AudioClip {
            path: std::path::PathBuf::from("take.wav"),
            source_frame: 0,
            frames: ramp.len() as u64,
            file_frames: ramp.len() as u64,
            sample_rate: 48_000,
            channels: 1,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        };
        let length = project.audio_length_ticks(Tick::ZERO, &audio);
        track.clips.push(Clip::new_audio(
            ClipId(1),
            "take",
            Tick::ZERO,
            length,
            audio,
        ));
        project.tracks.push(track);

        let render = Engine::render_offline_with_dir(&project, Some(&dir), 48_000, 0.1).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            render.peak > 0.2,
            "音频轨没有混进输出：peak={}",
            render.peak
        );
        assert!(matches!(
            render.statuses[0].source,
            SourceStatus::Audio {
                clips: 1,
                missing: 0
            }
        ));
        // 0.1 秒横跨多个 512 帧块：每块都必须从源采样重新渲染，不能把
        // 上一块的 scratch 再累进来，否则正弦波会迅速变成削顶蜂鸣。
        let expected_gain = mono_track_gains(1.0, 1.0, 0.0).0 * DEFAULT_MASTER_GAIN;
        for (frame, (&actual, &source)) in render
            .left
            .iter()
            .zip(&ramp)
            .enumerate()
            .take(ramp.len() - 1)
        {
            let expected = source * expected_gain;
            assert!(
                (actual - expected).abs() < 0.001,
                "音频轨第 {frame} 帧失真：actual={actual}, expected={expected}"
            );
        }
    }

    fn test_renderer(tracks: Vec<TrackNode>, shared: Arc<Shared>, project: &Project) -> Renderer {
        Renderer {
            transport: Transport::new(
                Tick::ZERO,
                project.loop_range,
                project.length,
                120.0,
                48_000,
            ),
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
            resync: false,
            clock: BlockClock::default(),
            was_playing: false,
        }
    }

    #[test]
    fn shared_rebuild_moves_per_track_state_by_id_not_by_slot() {
        use motiflow_core::project::Track;

        let gains = InstrumentGains::new();
        let mut project = silent_project();
        let mut second = Track::new(TrackId(2), "Pad", Instrument::Unloaded);
        second.volume = 0.5;
        project.tracks.push(second);
        let mut old = Shared {
            live_control: Arc::new(LiveControlState::new(project.tracks.len())),
            ..Shared::default()
        };
        old.configure_tracks(&project.tracks, &gains);
        old.master_gain.store(0.75f32.to_bits(), Ordering::Relaxed);
        let (sender, _receiver) = crate::live::channel_with_control(
            Some(Arc::clone(&old.live_control)),
            vec![TrackId(1), TrackId(2)],
        );
        sender.send(LiveEvent::control_change(Some(TrackId(2)), 64, 100));
        sender.send(LiveEvent::pitch_bend(Some(TrackId(2)), 4000));

        // 顺序反过来：TrackId(2) 从槽位 1 变成槽位 0。
        project.tracks.reverse();
        let new = Shared::rebuild_for_tracks(&old, &[TrackId(1), TrackId(2)], &project, &gains);

        assert_eq!(new.live_control.cc_value(0, 64), 100);
        assert_eq!(new.live_control.take_bend(0), Some(4000));
        assert_eq!(new.live_control.cc_value(1, 64), 0, "轨道状态串槽了");
        assert_eq!(
            f32::from_bits(new.track_volume[0].load(Ordering::Relaxed)),
            0.5
        );
        assert_eq!(
            f32::from_bits(new.master_gain.load(Ordering::Relaxed)),
            0.75
        );
    }

    /// 实机回归（默认 ignored）：真开声卡，用 TestSynth 验证结构热同步后
    /// 同一个 VST3 实例还活着。跑法：
    /// `cargo test -p motiflow-audio --lib sync_project_keeps -- --ignored --nocapture`
    #[cfg(feature = "vst3")]
    #[test]
    #[ignore = "需要真实输出设备；默认测试不抢声卡"]
    fn sync_project_keeps_the_vst3_instance_alive() {
        use motiflow_core::project::Track;

        let dll = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/vst3-host-src/target/debug/vst3_host_testplug.dll");
        if !dll.is_file() {
            eprintln!("跳过：找不到 {}", dll.display());
            return;
        }
        let mut project = silent_project();
        project.tracks[0].instrument = Instrument::Vst3 {
            plugin_path: dll.clone(),
        };
        let options = EngineOptions {
            device_index: None,
            sample_rate: None,
            buffer_size: None,
            project_dir: None,
        };
        let gains = InstrumentGains::new();
        let mut engine = match Engine::new(&project, options.clone(), &gains) {
            Ok(engine) => engine,
            Err(error) => {
                eprintln!("跳过：打不开输出设备：{error}");
                return;
            }
        };
        assert!(
            engine
                .save_vst3_state(TrackId(1))
                .is_some_and(|result| result.is_ok()),
            "TestSynth 应能导出 state"
        );

        let mut next = project.clone();
        next.tracks
            .insert(0, Track::new(TrackId(9), "New", Instrument::Unloaded));
        let statuses = engine
            .sync_project(&next, &gains, None, None)
            .expect("结构热同步不能失败");
        assert_eq!(statuses.len(), 2);
        assert_eq!(statuses[1].id, TrackId(1));
        assert!(matches!(statuses[1].source, SourceStatus::Vst3 { .. }));
        assert!(
            engine
                .save_vst3_state(TrackId(1))
                .is_some_and(|result| result.is_ok()),
            "热同步后同一个实例的编辑器/状态入口必须仍然可用"
        );
    }

    /// 实机回归（默认 ignored）：换采样率后 VST3 实例还在，状态入口仍可用。
    #[cfg(feature = "vst3")]
    #[test]
    #[ignore = "需要真实输出设备；默认测试不抢声卡"]
    fn reconfigure_sample_rate_keeps_the_vst3_instance_alive() {
        let dll = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/vst3-host-src/target/debug/vst3_host_testplug.dll");
        if !dll.is_file() {
            eprintln!("跳过：找不到 {}", dll.display());
            return;
        }
        let mut project = silent_project();
        project.tracks[0].instrument = Instrument::Vst3 {
            plugin_path: dll.clone(),
        };
        let options = EngineOptions {
            device_index: None,
            sample_rate: None,
            buffer_size: None,
            project_dir: None,
        };
        let gains = InstrumentGains::new();
        let mut engine = match Engine::new(&project, options.clone(), &gains) {
            Ok(engine) => engine,
            Err(error) => {
                eprintln!("跳过：打不开输出设备：{error}");
                return;
            }
        };
        let old_rate = engine.sample_rate();
        let target = if old_rate == 48_000 { 44_100 } else { 48_000 };
        let before = engine.save_vst3_state(TrackId(1));
        assert!(before.is_some_and(|result| result.is_ok()));
        engine.play();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let position_before = engine.position();

        let next = EngineOptions {
            sample_rate: Some(target),
            ..options
        };
        if let Err(error) = engine.reconfigure_sample_rate(&project, &next) {
            eprintln!("跳过：设备不支持 {target} Hz：{error}");
            return;
        }
        assert_eq!(engine.sample_rate(), target);
        assert!(
            !engine.handoff.request.load(Ordering::Acquire),
            "新流的回调不能收到 grab 遗留的交接请求，否则会反复淡出/取回"
        );
        assert!(
            engine
                .save_vst3_state(TrackId(1))
                .is_some_and(|result| result.is_ok()),
            "换采样率后同一个实例的状态入口必须仍然可用"
        );
        // 新流必须真的在跑，而不是“装上了但回调不触发”。
        std::thread::sleep(std::time::Duration::from_millis(160));
        assert!(
            engine.position() > position_before,
            "换采样率后播放头没有前进：{:?} -> {:?}",
            position_before,
            engine.position()
        );
    }

    /// 实机回归（默认 ignored）：Kontakt getState → 新实例 setState → 再 getState。
    ///
    /// 这条测试盯的是 `MemoryStream` 的 VST3 SDK 语义：null 输出指针、越界 seek
    /// 一旦被严格拒绝，Kontakt 会“返回成功但写 0 字节”。
    ///
    /// 插件路径不写死：用 `MOTIFLOW_VST3_TEST_PLUGIN` 指定某个 Kontakt VST3 乐器；
    /// 未设置或文件不存在时打印说明并跳过。
    #[cfg(feature = "vst3")]
    #[test]
    #[ignore = "需要真实输出设备 + 环境变量 MOTIFLOW_VST3_TEST_PLUGIN 指向的 Kontakt VST3"]
    fn kontakt_state_round_trip() {
        let dll = match std::env::var_os("MOTIFLOW_VST3_TEST_PLUGIN").map(std::path::PathBuf::from)
        {
            Some(path) => path,
            None => {
                eprintln!("跳过：未设置 MOTIFLOW_VST3_TEST_PLUGIN（需要 Kontakt VST3 的绝对路径）");
                return;
            }
        };
        if !dll.is_file() {
            eprintln!("跳过：找不到 {}", dll.display());
            return;
        }
        let mut project = silent_project();
        project.tracks[0].instrument = Instrument::Vst3 {
            plugin_path: dll.clone(),
        };
        let options = EngineOptions {
            device_index: None,
            sample_rate: None,
            buffer_size: None,
            project_dir: None,
        };
        let mut engine = match Engine::new(&project, options.clone(), &InstrumentGains::new()) {
            Ok(engine) => engine,
            Err(error) => {
                eprintln!("跳过：打不开输出设备：{error}");
                return;
            }
        };
        // 编辑器打开时 Kontakt 的内部状态才完整；真实用户也是打开界面调音色。
        let opened = engine.open_vst3_editor(TrackId(1), "Kontakt");
        assert!(opened.is_ok(), "打开 Kontakt 编辑器失败: {opened:?}");
        std::thread::sleep(std::time::Duration::from_millis(800));
        let bytes = match engine.save_vst3_state(TrackId(1)) {
            None => panic!("没有编辑器/状态入口"),
            Some(Err(error)) => panic!("getState 失败: {error}"),
            Some(Ok(bytes)) => bytes,
        };
        eprintln!("Kontakt state = {} bytes", bytes.len());
        assert!(!bytes.is_empty(), "Kontakt getState 返回 0 字节");
        drop(engine);

        // 跨进程 round-trip：新实例 setState 后还能再导出非空状态。
        let mut again = match Engine::new(&project, options, &InstrumentGains::new()) {
            Ok(engine) => engine,
            Err(error) => panic!("第二次打开输出设备失败: {error}"),
        };
        again
            .restore_vst3_state(TrackId(1), &bytes)
            .expect("Kontakt setState 失败");
        let after = again
            .save_vst3_state(TrackId(1))
            .and_then(Result::ok)
            .unwrap_or_default();
        eprintln!("Kontakt state after restore = {} bytes", after.len());
        assert!(!after.is_empty(), "恢复后 Kontakt 导不出状态");
        drop(again);
        motiflow_vst3::shutdown_host();
    }

    /// 实机回归（默认 ignored）：删轨后实例进保留池，undo 回来复用同一实例，
    /// 不依赖插件能否导出/恢复 state。
    #[cfg(feature = "vst3")]
    #[test]
    #[ignore = "需要真实输出设备；默认测试不抢声卡"]
    fn sync_project_retains_deleted_vst3_for_undo() {
        let dll = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/vst3-host-src/target/debug/vst3_host_testplug.dll");
        if !dll.is_file() {
            eprintln!("跳过：找不到 {}", dll.display());
            return;
        }
        let mut project = silent_project();
        project.tracks[0].instrument = Instrument::Vst3 {
            plugin_path: dll.clone(),
        };
        project.tracks[0].uid = 1;
        let options = EngineOptions {
            device_index: None,
            sample_rate: None,
            buffer_size: None,
            project_dir: None,
        };
        let gains = InstrumentGains::new();
        let mut engine = match Engine::new(&project, options, &gains) {
            Ok(engine) => engine,
            Err(error) => {
                eprintln!("跳过：打不开输出设备：{error}");
                return;
            }
        };

        let mut without = project.clone();
        without.tracks.clear();
        engine
            .sync_project(&without, &gains, None, None)
            .expect("删轨热同步");
        assert_eq!(
            engine.retired_vst3.len(),
            1,
            "删掉的 VST3 应进保留池，而不是立即销毁"
        );

        engine
            .sync_project(&project, &gains, None, None)
            .expect("undo 热同步");
        assert!(engine.retired_vst3.is_empty(), "undo 应把实例捞回");
        assert!(
            engine
                .save_vst3_state(TrackId(1))
                .is_some_and(|result| result.is_ok()),
            "捞回的实例仍应能导出 state"
        );
    }

    #[test]
    fn renderer_handoff_round_trips_and_times_out_safely() {
        let gains = InstrumentGains::new();
        let project = silent_project();
        let (tracks, _) = build_tracks(&project, 48_000, MAX_BLOCK, &gains, Tick::ZERO);
        let shared = Arc::new(Shared::default());
        let handoff = RendererHandoff::new();

        // 控制线程交还一张新图，回调块首应该取回并淡入。
        handoff.restore(test_renderer(tracks, shared, &project));
        let mut renderer = None;
        let mut phase = CallbackPhase::Running;
        let mut fade_in = false;
        service_handoff(&handoff, &mut renderer, &mut phase, &mut fade_in);
        assert!(renderer.is_some());
        assert!(fade_in, "取回新图后必须淡入");

        // 控制线程请求交接：回调进入淡出，淡出后把旧图放进槽位。
        handoff.request.store(true, Ordering::Release);
        service_handoff(&handoff, &mut renderer, &mut phase, &mut fade_in);
        assert_eq!(phase, CallbackPhase::FadingOut);
        phase = CallbackPhase::Silent;
        release_faded_renderer(&handoff, &mut renderer);
        assert!(renderer.is_none());
        let grabbed = handoff
            .grab(Duration::from_millis(100))
            .expect("控制线程应拿到交还的 Renderer");

        // 改完图交回：回调下一次块首取回并淡入。
        handoff.restore(grabbed);
        service_handoff(&handoff, &mut renderer, &mut phase, &mut fade_in);
        assert!(renderer.is_some());
        assert_eq!(phase, CallbackPhase::Running);

        // 回调没响应时必须超时并撤销请求，不能把 Renderer 永久留在控制线程。
        let handoff = Arc::new(RendererHandoff::new());
        let grabber = Arc::clone(&handoff);
        let timed_out =
            std::thread::spawn(move || grabber.grab(Duration::from_millis(20)).is_err())
                .join()
                .expect("交接线程不能 panic");
        assert!(timed_out);
        assert!(!handoff.request.load(Ordering::Relaxed));
    }

    #[test]
    fn apply_graph_keeps_the_reused_source_and_panics_it_on_resume() {
        use motiflow_core::project::Track;

        let gains = InstrumentGains::new();
        let project = silent_project();
        let (tracks, _) = build_tracks(&project, 48_000, MAX_BLOCK, &gains, Tick::ZERO);
        let mut shared = Shared::default();
        shared.configure_tracks(&project.tracks, &gains);
        let mut renderer = test_renderer(tracks, Arc::new(shared), &project);
        renderer.tracks[0].source = Source::Probe(vec![SourceEvent::NoteOn {
            offset: 0,
            key: 60,
            velocity: 100,
        }]);

        // 新图前面插了一轨，原轨变成槽位 1；按 TrackId 把 Source 移过去。
        let mut next = project.clone();
        next.tracks
            .insert(0, Track::new(TrackId(9), "New", Instrument::Unloaded));
        let (mut next_tracks, _) = build_tracks(&next, 48_000, MAX_BLOCK, &gains, Tick::ZERO);
        next_tracks[1].source = renderer.tracks[0].take_source();
        let shared = Arc::new(Shared::rebuild_for_tracks(
            &renderer.shared,
            &[TrackId(1)],
            &next,
            &gains,
        ));

        renderer.apply_graph(next_tracks, Arc::clone(&shared), next.length, None);
        renderer.render_chunk(64);

        let Source::Probe(events) = &renderer.tracks[1].source else {
            panic!("复用轨的音源被换掉了");
        };
        assert!(
            events.contains(&SourceEvent::AllSoundOff),
            "热同步后必须 panic 复用实例，避免旧 Note On 挂在插件里：{events:?}"
        );
        assert!(!renderer.resync, "resync 只应作用一块");
        assert!(std::sync::Arc::ptr_eq(&renderer.shared, &shared));
    }
}
