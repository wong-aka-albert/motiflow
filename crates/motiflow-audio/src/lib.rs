//! 实时音频引擎。
//!
//! 这个 crate 是唯一允许知道「采样率」和「秒」的地方。
//! 上层所有位置都是 [`motiflow_core::time::Tick`]。

pub mod audition;
pub mod capture;
pub mod decode;
pub mod engine;
pub mod export;
pub mod ipc;
mod limiter;
pub mod live;
pub mod metronome;
pub mod mp3;
pub mod record;
pub mod state_store;
pub mod timeline;
pub mod wav;

pub use capture::{Capture, CaptureProgress, InputDeviceInfo};
pub use engine::{
    DEFAULT_MASTER_GAIN, Engine, EngineError, EngineOptions, InstrumentGains, OfflineRender,
    OutputDeviceInfo, SourceStatus, TrackStatus,
};
pub use export::{
    ExportError, ExportOptions, ExportPlan, ExportProgress, ExportRange, ExportSummary,
    StemsSummary, export_mixdown, export_stems, plan as plan_export, planned_frames,
};
pub use live::{
    LiveDropStats, LiveEvent, LiveEventKind, LiveSendOutcome, LiveSender, QueuedLiveEvent,
};
#[cfg(feature = "vst3")]
pub use motiflow_vst3::take_plugin_edited;
pub use record::{RecordedEvent, RecordedKind};
pub use timeline::{Segment, TrackTimeline, Transport};
pub use wav::{AudioPeaks, DecodedAudio, Pcm24Writer, WavEncoding, WavWriter, resample};

/// 在进程退出前停掉 VST3 UI 线程。未启用 VST3 时是空操作。
pub fn shutdown_vst3_host() {
    #[cfg(feature = "vst3")]
    motiflow_vst3::shutdown_host();
}
