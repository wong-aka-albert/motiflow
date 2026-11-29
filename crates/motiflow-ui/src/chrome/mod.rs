//! 窗口外壳：菜单栏、工具栏、活动栏、浏览器、检查器、底部键盘、状态栏。
//!
//! 「chrome」是 UI 术语里的外壳件——框住内容区（编排区 / 钢琴卷帘）的一切。
//! 原来是单个 2500 行的 `chrome.rs`，按区域拆成几个文件；对外只暴露
//! `menubar` / `toolbar` / `statusbar` 这些入口，调用点不用改。

mod dialogs;
mod export_dialog;
mod keyboard;
mod menus;
mod panels;
mod settings;
mod statusbar;
mod toolbar;

pub use dialogs::{
    confirm_plugin_state, confirm_unsaved, inline_editor, key_menu, time_signature_menu,
    value_editor,
};
pub use export_dialog::{export_audio, export_overwrite_confirm};
pub use keyboard::keyboard;
pub use menus::menubar;
pub use panels::{activity_bar, inspector, sidebar};
pub use statusbar::statusbar;
pub use toolbar::toolbar;
