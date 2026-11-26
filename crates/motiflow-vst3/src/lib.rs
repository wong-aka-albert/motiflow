#![allow(unsafe_op_in_unsafe_fn)]
//! 可选 VST3 乐器宿主。
//!
//! 当前覆盖 Motiflow 音频引擎需要的垂直切片：模块/bundle 加载、component/controller
//! 初始化、多输出 bus 的 `process()`、Note On/Off、清音、同实例的原生 HWND
//! 编辑器，以及带插件身份的 `getState`/`setState` 往返。完整参数映射仍由后续层补齐。

mod editor;
mod event_list;
mod host;
mod instrument;
mod parameter_changes;
mod state;
mod stream;

pub use editor::{
    Vst3Editor, Vst3EditorStatus, load_with_editor, release_instrument, shutdown_host,
};
pub use instrument::{Vst3Error, Vst3Instrument};
pub use state::{PluginStateParts, StateError, StateIdentity, plugin_path_hash};

use std::sync::atomic::{AtomicBool, Ordering};

/// 插件是否在宿主不知情的情况下改过状态（GUI 调参数/换音色）。
///
/// 宿主进程里所有实例共用这一位：UI 只需要「该提示保存了」，不需要精确到哪条轨。
/// 音频宿主控制循环取走后通过 `Event::PluginEdited` 通知主进程。
static PLUGIN_EDITED: AtomicBool = AtomicBool::new(false);

pub(crate) fn mark_plugin_edited() {
    PLUGIN_EDITED.store(true, Ordering::Release);
}

/// 取走并清零「插件编辑过」标志。
pub fn take_plugin_edited() -> bool {
    PLUGIN_EDITED.swap(false, Ordering::AcqRel)
}
