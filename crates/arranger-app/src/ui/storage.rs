//! 工程存盘/读取。
//!
//! 文件是带版本号的 JSON：core 的 `Project` 直接序列化，不再维护第二套存档结构。
//! 采样数据不进工程，只保存 SFZ 路径。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use arranger_core::project::Project;

pub const FORMAT: &str = "arranger-project";
pub const VERSION: u32 = 1;
pub const EXTENSION: &str = "arranger";
/// 最近工程列表保留的条数。
pub const RECENT_LIMIT: usize = 8;

/// 默认工程目录。
///
/// 开发时 exe 在 `target/debug/`，回退到工作区根的 `projects/`；
/// 打包后放在 exe 同目录的 `projects/`。始终返回绝对路径，
/// 避免从不同 cwd 启动时把工程写到奇怪的位置。
pub fn default_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ARRANGER_PROJECT_DIR") {
        return PathBuf::from(dir);
    }
    let Ok(exe) = std::env::current_exe() else {
        return std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("projects");
    };
    let Some(exe_dir) = exe.parent() else {
        return PathBuf::from("projects");
    };
    if exe_dir
        .file_name()
        .is_some_and(|name| name == "debug" || name == "release")
        && exe_dir
            .parent()
            .and_then(|parent| parent.file_name())
            .is_some_and(|name| name == "target")
        && let Some(root) = exe_dir.parent().and_then(|target| target.parent())
    {
        return root.join("projects");
    }
    exe_dir.join("projects")
}

pub fn default_file(dir: &Path, name: &str) -> PathBuf {
    let name = name.trim();
    let name = if name.is_empty() {
        "未命名工程"
    } else {
        name
    };
    dir.join(format!("{name}.{EXTENSION}"))
}

/// 补上默认扩展名，避免用户输入 `demo` 时存成无后缀文件。
pub fn with_extension(path: &Path) -> PathBuf {
    if path.extension().is_some_and(|ext| ext == EXTENSION) {
        return path.to_path_buf();
    }
    let mut path = path.to_path_buf();
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未命名工程".to_owned());
    path.set_file_name(format!("{name}.{EXTENSION}"));
    path
}

pub fn save(project: &Project, path: &Path) -> Result<(), String> {
    let path = with_extension(path);
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir).map_err(|err| format!("创建目录 {} 失败：{err}", dir.display()))?;
    }
    let value = serde_json::json!({
        "format": FORMAT,
        "version": VERSION,
        "project": project,
    });
    let text =
        serde_json::to_string_pretty(&value).map_err(|err| format!("序列化工程失败：{err}"))?;
    write_atomic(&path, text.as_bytes())
}

/// 先写同目录临时文件，落盘后再原子替换目标。
///
/// 直接 `fs::write` 覆盖时，写到一半崩溃/断电会留下一个半截工程，
/// 原来那份也被毁了。临时文件名带进程号，多实例同时保存不会互相踩。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "project".to_owned());
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        // rename 之前先把数据刷到磁盘，否则断电后可能换上一个空文件。
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    };
    if let Err(err) = write() {
        let _ = fs::remove_file(&tmp);
        return Err(format!("写入 {} 失败：{err}", path.display()));
    }
    Ok(())
}

pub fn load(path: &Path) -> Result<Project, String> {
    let text =
        fs::read_to_string(path).map_err(|err| format!("读取 {} 失败：{err}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|err| format!("工程 JSON 解析失败：{err}"))?;
    let format = value
        .get("format")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    if format != FORMAT {
        return Err(format!("不是 arranger 工程文件（format={format}）"));
    }
    let version = value
        .get("version")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    if version > VERSION as u64 {
        return Err(format!(
            "工程版本 {version} 比当前程序支持的 {VERSION} 新，请升级 arranger"
        ));
    }
    let project_value = value
        .get("project")
        .ok_or_else(|| "工程文件缺少 project 字段".to_owned())?;
    let project: Project = serde_json::from_value(project_value.clone())
        .map_err(|err| format!("工程数据不完整：{err}"))?;
    project.validate()?;
    Ok(project)
}

/// 列出目录下可打开的工程文件，按文件名排序。
pub fn list(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension == EXTENSION)
        })
        .collect();
    files.sort();
    files
}

/// 尽量把路径变成绝对路径，避免从不同 cwd 启动时最近列表出现「同名不同文件」。
pub fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 配置目录：最近工程列表、以后的首选项都放这里。
///
/// 优先 `ARRANGER_CONFIG_DIR`（测试/便携模式），Windows 用 `%APPDATA%/arranger`，
/// 其它平台退回 `~/.config/arranger`。
pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("ARRANGER_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("arranger");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".config").join("arranger");
    }
    default_dir()
}

pub fn recent_file() -> PathBuf {
    config_dir().join("recent.json")
}

pub fn load_recent() -> Vec<PathBuf> {
    load_recent_from(&recent_file())
}

/// 把刚打开/保存的工程记到最近列表最前面。
pub fn remember_recent(project: &Path) -> Vec<PathBuf> {
    remember_in(&recent_file(), project)
}

pub fn load_recent_from(file: &Path) -> Vec<PathBuf> {
    let Ok(text) = fs::read_to_string(file) else {
        return Vec::new();
    };
    let Ok(values) = serde_json::from_str::<Vec<String>>(&text) else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    for value in values {
        let path = PathBuf::from(value);
        // 已删除/挪走的工程不再出现在菜单里。
        if path.is_file() && !seen.contains(&path) {
            seen.push(path);
        }
        if seen.len() >= RECENT_LIMIT {
            break;
        }
    }
    seen
}

/// 记住一个工程并写回 `file`。写失败只影响最近列表，不影响保存/打开本身。
pub fn remember_in(file: &Path, project: &Path) -> Vec<PathBuf> {
    let project = absolute(project);
    let mut list = load_recent_from(file);
    list.retain(|path| path != &project);
    list.insert(0, project);
    list.truncate(RECENT_LIMIT);
    let values: Vec<String> = list.iter().map(|path| path.display().to_string()).collect();
    if let Some(dir) = file.parent()
        && !dir.as_os_str().is_empty()
    {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(&values) {
        let _ = fs::write(file, text);
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use arranger_core::project as core;
    use arranger_core::time::{PPQ, Tick};

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "arranger-storage-{}-{name}.arranger",
            std::process::id()
        ))
    }

    fn sample_project() -> Project {
        let mut project = Project::new(100.0, arranger_core::time::TimeSignature::new(4, 4), 8);
        project.key = "A 小调".to_owned();
        let mut track = core::Track::new(core::TrackId(7), "Piano", core::Instrument::Internal);
        track.volume = 0.42;
        track.pan = -0.5;
        let mut clip = core::Clip::new(core::ClipId(9), "Piano 1", Tick(0), Tick(4 * PPQ));
        clip.notes.push(core::Note {
            at: Tick(PPQ / 2),
            key: 64,
            velocity: 99,
            length: Tick(PPQ),
        });
        track.clips.push(clip);
        project.tracks.push(track);
        project
    }

    #[test]
    fn save_and_load_roundtrip_keeps_everything() {
        let path = temp_path("roundtrip");
        let project = sample_project();
        save(&project, &path).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded, project);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn save_adds_extension_and_creates_directory() {
        let dir = std::env::temp_dir().join(format!("arranger-storage-dir-{}", std::process::id()));
        let path = dir.join("nested/demo");
        save(&sample_project(), &path).unwrap();
        let expected = dir.join("nested/demo.arranger");
        assert!(expected.is_file());
        assert!(list(&dir.join("nested")).contains(&expected));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_foreign_or_newer_files() {
        let path = temp_path("foreign");
        fs::write(&path, r#"{"format":"other","version":1}"#).unwrap();
        assert!(load(&path).unwrap_err().contains("不是 arranger 工程文件"));
        fs::write(
            &path,
            r#"{"format":"arranger-project","version":99,"project":{}}"#,
        )
        .unwrap();
        assert!(load(&path).unwrap_err().contains("版本"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn missing_project_field_is_an_error() {
        let path = temp_path("missing");
        fs::write(&path, r#"{"format":"arranger-project","version":1}"#).unwrap();
        assert!(load(&path).unwrap_err().contains("缺少 project"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn rejects_invalid_tempo_table() {
        let path = temp_path("bad-tempo");
        save(&sample_project(), &path).unwrap();
        let mut value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        value["project"]["tempo"]["segs"] = serde_json::json!([]);
        fs::write(&path, serde_json::to_string(&value).unwrap()).unwrap();
        assert!(load(&path).unwrap_err().contains("速度表"));
        let _ = fs::remove_file(&path);
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("arranger-storage-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn overwrite_leaves_no_temp_file_behind() {
        let dir = temp_dir("atomic");
        let path = dir.join("demo.arranger");
        let mut project = sample_project();
        save(&project, &path).unwrap();
        project.key = "C 大调".to_owned();
        save(&project, &path).unwrap();

        assert_eq!(load(&path).unwrap().key, "C 大调");
        let entries: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["demo.arranger".to_owned()], "临时文件没清掉");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_save_does_not_touch_anything() {
        let dir = temp_dir("fail");
        // 把「目录」位置占成一个文件，create_dir_all 必然失败。
        let blocker = dir.join("blocker");
        fs::write(&blocker, "not a dir").unwrap();
        let path = blocker.join("nested/demo");
        let err = save(&sample_project(), &path).unwrap_err();
        assert!(err.contains("创建目录"), "{err}");
        assert_eq!(fs::read_to_string(&blocker).unwrap(), "not a dir");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_list_keeps_newest_first_and_drops_missing_files() {
        let dir = temp_dir("recent");
        let file = dir.join("recent.json");
        let a = dir.join("a.arranger");
        let b = dir.join("b.arranger");
        save(&sample_project(), &a).unwrap();
        save(&sample_project(), &b).unwrap();

        remember_in(&file, &a);
        remember_in(&file, &b);
        // 重复打开只挪到最前面，不产生第二条。
        let list = remember_in(&file, &a);
        assert_eq!(list, vec![absolute(&a), absolute(&b)]);
        assert_eq!(load_recent_from(&file), list);

        fs::remove_file(&a).unwrap();
        assert_eq!(load_recent_from(&file), vec![absolute(&b)]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_list_is_capped() {
        let dir = temp_dir("recent-cap");
        let file = dir.join("recent.json");
        let mut last = PathBuf::new();
        for index in 0..RECENT_LIMIT + 3 {
            last = dir.join(format!("p{index}.arranger"));
            save(&sample_project(), &last).unwrap();
            remember_in(&file, &last);
        }
        let list = load_recent_from(&file);
        assert_eq!(list.len(), RECENT_LIMIT);
        assert_eq!(list[0], absolute(&last));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_recent_file_is_ignored() {
        let dir = temp_dir("recent-broken");
        let file = dir.join("recent.json");
        fs::write(&file, "not json").unwrap();
        assert!(load_recent_from(&file).is_empty());
        // 坏文件不阻止新条目写入。
        let project = dir.join("demo.arranger");
        save(&sample_project(), &project).unwrap();
        assert_eq!(remember_in(&file, &project), vec![absolute(&project)]);
        let _ = fs::remove_dir_all(&dir);
    }
}
