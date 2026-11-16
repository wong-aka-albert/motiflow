//! 实时音频引擎。
//!
//! 这个 crate 是唯一允许知道「采样率」和「秒」的地方。
//! 上层所有位置都是 [`motiflow_core::time::Tick`]。

pub mod audition;
pub mod engine;
mod limiter;
pub mod live;
pub mod metronome;
pub mod record;
pub mod timeline;

pub use engine::{
    DEFAULT_MASTER_GAIN, Engine, EngineError, EngineOptions, InstrumentGains, OfflineRender,
    OutputDeviceInfo, SourceStatus, TrackStatus,
};
pub use live::{
    LiveDropStats, LiveEvent, LiveEventKind, LiveSendOutcome, LiveSender, QueuedLiveEvent,
};
pub use record::{RecordedEvent, RecordedKind};
pub use timeline::{Segment, TrackTimeline, Transport};
