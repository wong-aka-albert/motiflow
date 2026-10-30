//! 实时音频引擎。
//!
//! 这个 crate 是唯一允许知道「采样率」和「秒」的地方。
//! 上层所有位置都是 [`arranger_core::time::Tick`]。

pub mod engine;
pub mod schedule;
pub mod synth;

pub use engine::{Engine, EngineError, Note};
pub use schedule::Scheduler;
pub use synth::PolySynth;
