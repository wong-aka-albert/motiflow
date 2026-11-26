//! UI 进程与独立音频宿主进程之间的控制协议。
//!
//! 音频数据不经过这里：宿主进程自己持有 cpal 输出和所有插件，UI 只发控制命令、
//! 接收播放位置/电平/录音事件。这样 Kontakt 崩溃只会终止宿主进程。

use std::path::PathBuf;

use motiflow_core::performance::TrackAutomationLane;
use motiflow_core::project::{Instrument, Project, TrackId};
use motiflow_core::schedule::TimedEvent;
use motiflow_core::time::{MeterMap, TempoMap, Tick};

use crate::engine::{EngineOptions, InstrumentGains, TrackStatus};
use crate::live::{LiveDropStats, LiveEvent};
use crate::record::RecordedEvent;

/// VST3 状态目录。
///
/// `committed/` 只在用户显式保存工程时写；`autosave/` 由宿主周期写、退出时写。
/// 两者分开，周期保存就不会覆盖「已保存工程」的插件状态。
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StateDirs {
    pub committed: PathBuf,
    pub autosave: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StateTarget {
    Committed,
    Autosave,
}

/// 打开/重建引擎时优先读哪一份 state。
///
/// - `Committed`：打开工程/冷启动——工程的「已保存」事实。
/// - `Latest`：换设备、手动重启、宿主崩溃恢复——同一会话里 autosave 比上次
///   显式保存更新，用户刚调过的音色不能因为换了个声卡就退回旧版本。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StatePreference {
    Committed,
    Latest,
    /// Safe mode：不读任何插件状态，只加载插件路径。
    Skip,
}

impl StatePreference {
    pub fn candidates(self, dirs: &StateDirs) -> Vec<&std::path::PathBuf> {
        match self {
            // 正常打开工程只认 Ctrl+S 写下的 committed。autosave 是
            // 换设备/采样率/崩溃恢复用的临时交接，不能拿来冒充“工程已保存”。
            Self::Committed => vec![&dirs.committed],
            Self::Latest => vec![&dirs.autosave, &dirs.committed],
            Self::Skip => Vec::new(),
        }
    }
}

/// 生成一次保存的代号。UI 写进工程 JSON，宿主写进 state manifest。
pub fn new_state_txn() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or_default()
    )
}

impl StateTarget {
    pub fn dir(self, dirs: &StateDirs) -> &PathBuf {
        match self {
            Self::Committed => &dirs.committed,
            Self::Autosave => &dirs.autosave,
        }
    }
}

/// 一轨插件状态的结果。保存工程时用它告诉用户「哪些轨没存下来」。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PluginStateStatus {
    /// 非 VST3 轨或没有实例。
    NotApplicable,
    Saved {
        bytes: u64,
    },
    Restored {
        bytes: u64,
    },
    /// 插件没有导出任何状态（Kontakt 的常见行为）。
    Empty,
    /// 插件没有实现 getState，或者宿主拿不到实例。
    Unsupported,
    /// 状态文件损坏/插件拒绝恢复，已移入 quarantine，下一次不再重试。
    Quarantined(String),
    /// Safe mode：用户/崩溃熔断主动跳过状态恢复。
    Skipped,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrackStateReport {
    pub track: TrackId,
    /// 稳定轨道 id：UI 用它把状态挂到检查器/轨道头上，`TrackId` 复用不会串。
    #[serde(default)]
    pub track_uid: u64,
    pub name: String,
    pub status: PluginStateStatus,
}

/// 一轨一个文件的稳定文件名。
///
/// 用 FNV-1a 而不是 `DefaultHasher`：它在不同构建之间稳定，换一个 Rust 版本
/// 不会让上一次保存的插件状态全部变成孤儿文件。路径只做大小写/分隔符归一化。
pub fn state_file_name(track: TrackId, plugin_path: &std::path::Path) -> String {
    format!("{}-{:016x}.state", track.0, plugin_path_hash(plugin_path))
}

/// 插件路径的稳定指纹（FNV-1a，跨 Rust 构建不变）。
pub fn plugin_path_hash(plugin_path: &std::path::Path) -> u64 {
    let text = plugin_path
        .to_string_lossy()
        .replace('/', "\\")
        .to_lowercase();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub fn state_file_path(
    dir: &std::path::Path,
    track: TrackId,
    plugin_path: &std::path::Path,
) -> PathBuf {
    dir.join(state_file_name(track, plugin_path))
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LoadedInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub device_name: String,
    pub statuses: Vec<TrackStatus>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Status {
    pub position: Tick,
    pub playing: bool,
    pub master_peaks: (f32, f32),
    pub track_peaks: Vec<f32>,
    pub active_voices: u32,
    /// 音频线程认为还按着的键数（挂音判定用，见 `Engine::held_keys`）。
    pub held_keys: u32,
    pub limiter_gain_reduction_db: f32,
    pub recorded_dropped: usize,
    pub live_dropped: LiveDropStats,
    pub recorded: Vec<RecordedEvent>,
    pub statuses: Vec<TrackStatus>,
    pub stream_error: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Command {
    Load {
        generation: u64,
        project: Box<Project>,
        options: EngineOptions,
        gains: InstrumentGains,
        /// VST3 状态目录。
        state_dirs: StateDirs,
        /// 优先读 committed（打开工程）还是 autosave（设备切换/恢复）。
        state_preference: StatePreference,
        /// 工程 JSON 里记的 state txn；committed manifest 对不上就不恢复。
        state_txn: Option<String>,
    },
    /// 只换采样率：音频宿主里的 VST3/SFZ 实例和窗口保留。
    ReconfigureSampleRate {
        project: Box<Project>,
        options: EngineOptions,
        gains: InstrumentGains,
    },
    Play,
    Pause,
    Stop,
    Seek {
        tick: Tick,
    },
    SeekUnwrapped {
        tick: Tick,
    },
    SetLoopEnabled {
        on: bool,
    },
    SetLoopRange {
        range: Option<(Tick, Tick)>,
    },
    SetTempoMap {
        map: TempoMap,
    },
    SetMeterMap {
        map: MeterMap,
    },
    SetTrackMuted {
        id: TrackId,
        muted: bool,
    },
    SetTrackSolo {
        id: TrackId,
        solo: bool,
    },
    SetTrackMix {
        id: TrackId,
        volume: f32,
        gain: f32,
        pan: f32,
    },
    SetTrackAutomation {
        id: TrackId,
        lanes: Vec<TrackAutomationLane>,
    },
    SetMasterGain {
        gain: f32,
    },
    SetLimiter {
        on: bool,
    },
    SetMetronome {
        on: bool,
    },
    SetMetronomeGain {
        gain: f32,
    },
    SetMonitorTrack {
        id: Option<TrackId>,
    },
    SetRecording {
        id: Option<TrackId>,
    },
    SetRecordMute {
        on: bool,
    },
    StartCountIn {
        start: i64,
        end: i64,
    },
    CancelCountIn,
    Live {
        event: LiveEvent,
    },
    Audition {
        track: TrackId,
        key: u8,
        velocity: u8,
        frames: u32,
    },
    ReleaseLiveNote {
        track: TrackId,
        key: u8,
    },
    OpenEditor {
        request: u64,
        track: TrackId,
        /// UI 当前轨道名；窗口标题用它，重命名后重新打开也能跟上。
        track_name: String,
    },
    /// 只换一条轨的音源，不重建音频宿主里的引擎和其它轨道实例。
    ReplaceInstrument {
        request: u64,
        track: TrackId,
        instrument: Instrument,
        gain: f32,
    },
    /// 只换一条轨的调度表，不重建引擎、不重载音源。
    SetTrackTimeline {
        track: TrackId,
        events: Vec<TimedEvent>,
    },
    /// 结构对账：加/删/重排轨道、改工程长度、音源变化。
    ///
    /// 音频宿主复用未受影响的插件实例（按 `TrackId + Instrument` 匹配），
    /// 只有新增/换源才加载；不做 `Command::Load` 的整引擎重建。
    SyncProject {
        request: u64,
        project: Box<Project>,
        gains: InstrumentGains,
        /// 音频片段相对路径的新基准；另存为/换目录后同步时一起更新。
        project_dir: Option<PathBuf>,
    },
    /// 首次保存/另存为后切换状态目录（旧目录已由 UI 侧复制过去）。
    SetStateDirs {
        dirs: StateDirs,
    },
    /// 显式抓取所有 VST3 轨的 state 并写盘（Ctrl+S 用）。
    SaveVst3States {
        request: u64,
        target: StateTarget,
        /// 显式保存时由 UI 生成，并同时写进工程 JSON；两者对不上就说明
        /// 上一次保存没有把 state 和工程文件一起落盘。
        txn: String,
        /// 首次保存/另存为时宿主还没切目录，这次保存直接写到 UI 算好的
        /// 新目录；`None` 用宿主当前目录。
        dirs: Option<StateDirs>,
    },
    /// 两阶段提交的第二步：工程 JSON 写成功后，把 staged manifest 提升为
    /// committed。崩溃在 JSON 和这一步之间时，下次打开会按工程里的 txn 找回。
    CommitVst3States {
        txn: String,
        dirs: Option<StateDirs>,
    },
    CloseEditors,
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::schedule::{EventKind, TimedEvent};

    #[test]
    fn set_track_timeline_roundtrips_over_json() {
        let command = Command::SetTrackTimeline {
            track: TrackId(7),
            events: vec![TimedEvent {
                at: Tick(960),
                kind: EventKind::NoteOn {
                    key: 60,
                    velocity: 100,
                },
            }],
        };
        let json = serde_json::to_string(&command).expect("序列化时间线命令");
        let decoded: Command = serde_json::from_str(&json).expect("反序列化时间线命令");
        let Command::SetTrackTimeline { track, events } = decoded else {
            panic!("命令类型变了");
        };
        assert_eq!(track, TrackId(7));
        assert_eq!(
            events,
            vec![TimedEvent {
                at: Tick(960),
                kind: EventKind::NoteOn {
                    key: 60,
                    velocity: 100
                }
            }]
        );
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum Event {
    Loaded {
        generation: u64,
        result: Result<LoadedInfo, String>,
    },
    Status(Status),
    EditorResult {
        request: u64,
        result: Result<(), String>,
    },
    InstrumentResult {
        request: u64,
        result: Result<TrackStatus, String>,
    },
    /// 结构热同步完成。`Err` 时宿主里的旧图仍在继续播。
    SyncApplied {
        request: u64,
        result: Result<Vec<TrackStatus>, String>,
    },
    /// 一次显式或周期保存的插件状态结果。
    StateReport {
        request: u64,
        target: StateTarget,
        reports: Vec<TrackStateReport>,
    },
    /// 插件 GUI 改了参数/音色：工程需要提示保存（不进入 undo）。
    PluginEdited,
}
