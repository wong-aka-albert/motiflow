//! 系统原生文件对话框。
//!
//! 打开工程 / 另存为 / 导入音源都走 Windows 自带的 `IFileOpenDialog`（经 `rfd`）：
//! 最近位置、网络盘、搜索、按类型过滤、多显示器缩放、无障碍，全是系统替你做的，
//! 自绘一套永远追不上。菜单和自定义弹层仍然自绘（见 `AGENTS.md` §4）。
//!
//! 约定：这些函数在 UI 线程阻塞执行，返回 `None` 表示用户取消。

use std::path::{Path, PathBuf};

use crate::storage;

/// 工程文件的显示名。
const PROJECT_FILTER: &str = "Motiflow 工程";

/// 选一个工程打开。
///
/// 起始目录优先用最近工程的目录，没有就用默认工程目录。
pub fn pick_project() -> Option<PathBuf> {
    let dir = storage::default_dir();
    rfd::FileDialog::new()
        .set_title("打开工程")
        .set_directory(&dir)
        .add_filter(
            PROJECT_FILTER,
            &[storage::EXTENSION, storage::LEGACY_EXTENSION],
        )
        .pick_file()
}

/// 选另存为路径。`name` 是不带扩展名的工程名，会预填进文件名框。
pub fn pick_save_path(name: &str) -> Option<PathBuf> {
    let dir = storage::default_dir();
    let name = if name.trim().is_empty() {
        "未命名工程"
    } else {
        name.trim()
    };
    rfd::FileDialog::new()
        .set_title("另存为")
        .set_directory(&dir)
        .set_file_name(format!("{name}.{}", storage::EXTENSION))
        .add_filter(PROJECT_FILTER, &[storage::EXTENSION])
        .save_file()
}

/// 选一个 `.sfz` 导入。
///
/// `start` 是设置里存的「音源目录」；它不存在/没设置时退回随程序自带的音色目录。
pub fn pick_instrument(start: Option<&Path>) -> Option<PathBuf> {
    let dir = instrument_start_dir(start);
    rfd::FileDialog::new()
        .set_title("导入音源（.sfz）")
        .set_directory(dir)
        .add_filter("SFZ 音色", &["sfz"])
        .pick_file()
}

/// 选一个目录，把里面的 `.sfz` 全部导入。
pub fn pick_instrument_dir(start: Option<&Path>) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("导入音源目录")
        .set_directory(instrument_start_dir(start))
        .pick_folder()
}

/// 音源对话框的起始目录：设置里的目录优先，否则随程序自带的音色目录。
///
/// 目录可能被用户删了/挪了，`is_dir()` 挡一下，别让对话框开在一个不存在的路径上。
fn instrument_start_dir(start: Option<&Path>) -> PathBuf {
    start
        .filter(|dir| dir.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| {
            crate::demo::default_pad_sfz_path()
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(storage::default_dir)
        })
}

/// 在系统文件管理器里选中这个文件。
///
/// Windows 用 `explorer /select,<path>`；其它平台打开它所在的目录。
/// 只负责拉起进程，不等它退出——用户可能要在里面翻很久。
pub fn reveal_in_file_manager(path: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .is_ok()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .is_ok()
    }
}
