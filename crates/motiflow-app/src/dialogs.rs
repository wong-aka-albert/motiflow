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

/// 选导出音频的保存路径。
///
/// 起始目录优先工程所在目录（导出的文件通常就该和工程放一起），
/// 没有工程路径时用默认工程目录。
pub fn pick_export_path(
    name: &str,
    extension: &str,
    project_dir: Option<&Path>,
) -> Option<PathBuf> {
    let dir = project_dir
        .filter(|dir| dir.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(storage::default_dir);
    let name = if name.trim().is_empty() {
        "未命名工程"
    } else {
        name.trim()
    };
    let extension = extension.trim_start_matches('.');
    let (title, filter) = match extension {
        "flac" => ("导出 FLAC", "FLAC 无损音频"),
        "mp3" => ("导出 MP3", "MP3 音频"),
        _ => ("导出音频", "WAV 音频"),
    };
    rfd::FileDialog::new()
        .set_title(title)
        .set_directory(&dir)
        .set_file_name(format!("{name}.{extension}"))
        .add_filter(filter, &[extension])
        .save_file()
}

/// 选导出 MIDI 的保存路径。和音频导出一样，优先落在工程目录。
pub fn pick_midi_path(name: &str, project_dir: Option<&Path>) -> Option<PathBuf> {
    let dir = project_dir
        .filter(|dir| dir.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(storage::default_dir);
    let name = if name.trim().is_empty() {
        "未命名工程"
    } else {
        name.trim()
    };
    rfd::FileDialog::new()
        .set_title("导出 MIDI")
        .set_directory(&dir)
        .set_file_name(format!("{name}.mid"))
        .add_filter("MIDI 文件", &["mid", "midi"])
        .save_file()
}

/// 选分轨导出的目录。
pub fn pick_stems_dir(name: &str, project_dir: Option<&Path>) -> Option<PathBuf> {
    let dir = project_dir
        .filter(|dir| dir.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(storage::default_dir);
    let name = if name.trim().is_empty() {
        "未命名工程"
    } else {
        name.trim()
    };
    rfd::FileDialog::new()
        .set_title("选择分轨导出目录")
        .set_directory(&dir)
        .set_file_name(format!("{name}_stems"))
        .pick_folder()
}

/// 选一个音源文件导入：`.sfz` 音色，或 `.vst3` 插件文件。
///
/// `start` 是设置里存的「音源目录」；它不存在/没设置时退回随程序自带的音色目录。
/// 过滤器两种都给：用户不必先想清楚「这是插件还是音色」，选了哪个由扩展名决定
/// （见 [`crate::storage::is_vst3_path`]）。
pub fn pick_instrument(start: Option<&Path>) -> Option<PathBuf> {
    let dir = instrument_start_dir(start);
    rfd::FileDialog::new()
        .set_title("导入音源或 VST3 插件")
        .set_directory(dir)
        .add_filter("SFZ 音色", &["sfz"])
        .add_filter("VST3 插件", &storage::VST3_EXTENSIONS)
        .pick_file()
}

/// 选一个音频文件导入。v1 只认 WAV；其它格式在导入时给出明确提示。
pub fn pick_audio() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("导入音频")
        .add_filter(
            "音频文件",
            &[
                "wav", "mp3", "flac", "m4a", "aac", "aif", "aiff", "ogg", "opus", "wma",
            ],
        )
        .pick_file()
}

/// 选一个 VST3 插件**文件**导入（Windows 上 `.vst3` 就是一个文件）。
///
/// 起始目录优先用「音源目录」设置，否则用系统的 VST3 安装目录——
/// 用户十有八九是从那里挑。
pub fn pick_vst3_plugin(start: Option<&Path>) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("导入 VST3 插件")
        .set_directory(vst3_start_dir(start))
        .add_filter("VST3 插件", &storage::VST3_EXTENSIONS)
        .pick_file()
}

/// 选一个 VST3 **bundle 目录**（`Foo.vst3/`）导入。
///
/// macOS 上 `.vst3` 都是 bundle 目录，Windows 也有按目录分发的安装包，
/// 所以除了选文件还要能选目录。
pub fn pick_vst3_bundle(start: Option<&Path>) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("导入 VST3 插件目录（.vst3 bundle）")
        .set_directory(vst3_start_dir(start))
        .pick_folder()
}

/// VST3 对话框的起始目录：设置的音源目录 → 系统 VST3 安装目录 → 自带音色目录。
fn vst3_start_dir(start: Option<&Path>) -> PathBuf {
    if let Some(dir) = start.filter(|dir| dir.is_dir()) {
        return dir.to_path_buf();
    }
    system_vst3_dir().unwrap_or_else(|| instrument_start_dir(None))
}

/// 系统的 VST3 安装目录。没有就返回 `None`（交给 [`instrument_start_dir`] 兜底）。
fn system_vst3_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        // 标准位置是 `C:\Program Files\Common Files\VST3`，跟着 CommonProgramFiles 走。
        let common = std::env::var("CommonProgramFiles").ok()?;
        let dir = PathBuf::from(common).join("VST3");
        dir.is_dir().then_some(dir)
    }
    #[cfg(target_os = "macos")]
    {
        let dir = PathBuf::from("/Library/Audio/Plug-Ins/VST3");
        dir.is_dir().then_some(dir)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let home = std::env::var("HOME").ok()?;
        let dir = PathBuf::from(home).join(".vst3");
        dir.is_dir().then_some(dir)
    }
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
