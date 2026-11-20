//! UI 进程与独立音频宿主进程之间的控制协议。
//!
//! 音频数据不经过这里：宿主进程自己持有 cpal 输出和所有插件，UI 只发控制命令、
//! 接收播放位置/电平/录音事件。这样 Kontakt 崩溃只会终止宿主进程。

use motiflow_core::performance::TrackAutomationLane;
use motiflow_core::project::{Instrument, Project, TrackId};
use motiflow_core::schedule::TimedEvent;
use motiflow_core::time::{MeterMap, TempoMap, Tick};

use crate::engine::{EngineOptions, InstrumentGains, TrackStatus};
use crate::live::{LiveDropStats, LiveEvent};
use crate::record::RecordedEvent;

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
        /// 工程身份（保存路径或本次未命名会话 id），用于隔离 VST3 状态 sidecar。
        state_key: String,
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
}
