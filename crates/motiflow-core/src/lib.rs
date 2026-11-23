//! 编曲核心。
//!
//! 分层约定：
//! - 这里的代码不碰 IO，不碰音频，不知道采样率的存在。
//! - 所有位置都是整数 [`time::Tick`]，秒只由 [`time::TempoMap`] 换算得出。
//! - 纯函数优先，方便单测——乐理和调度的 bug 在音频线程里几乎无法调试。

pub mod midi;
pub mod performance;
pub mod project;
pub mod quantize;
pub mod schedule;
pub mod time;
