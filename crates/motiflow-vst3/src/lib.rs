#![allow(unsafe_op_in_unsafe_fn)]
//! 可选 VST3 乐器宿主。
//!
//! 当前覆盖 Motiflow 音频引擎需要的垂直切片：模块/bundle 加载、component/controller
//! 初始化、多输出 bus 的 `process()`、Note On/Off、清音，以及同实例的原生 HWND
//! 编辑器。插件扫描、state 持久化和完整参数映射仍由后续层补齐。

mod editor;
mod event_list;
mod host;
mod instrument;
mod parameter_changes;
mod stream;

pub use editor::{
    Vst3Editor, Vst3EditorStatus, load_with_editor, release_instrument, shutdown_host,
};
pub use instrument::{Vst3Error, Vst3Instrument};
