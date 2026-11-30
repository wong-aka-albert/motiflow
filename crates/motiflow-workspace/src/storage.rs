//! 工程路径/旧格式兼容与本地配置。
//!
//! 新工程由 [`crate::project_bundle`] 写成单文件 zip；这里保留旧 JSON 工程的
//! **只读**解析，打开后下一次保存会转成单文件。设置/最近工程仍用 JSON。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use motiflow_core::project::Project;

pub const FORMAT: &str = "motiflow-project";
/// 改名前的工程格式。只读兼容：打开旧工程照常工作，保存时写新格式。
pub const LEGACY_FORMAT: &str = "arranger-project";
pub const VERSION: u32 = 4;
pub const EXTENSION: &str = "mtfl";
/// 改名前的扩展名；打开旧工程时都认，保存时迁移为 [`EXTENSION`]，不原地覆盖旧文件。
///
/// 顺序是新的在前：`.motiflow`（上一版单文件/JSON 工程）、`.arranger`（更早的 JSON 工程）。
pub const LEGACY_EXTENSIONS: [&str; 2] = ["motiflow", "arranger"];
/// 打开对话框接受的工程后缀（当前格式 + 历史格式）。
pub const OPENABLE_EXTENSIONS: [&str; 3] = [EXTENSION, LEGACY_EXTENSIONS[0], LEGACY_EXTENSIONS[1]];
/// 最近工程列表保留的条数。
pub const RECENT_LIMIT: usize = 8;

/// 默认工程目录。
///
/// 开发时 exe 在 `target/debug/`，回退到工作区根的 `projects/`；
/// 打包后放在 exe 同目录的 `projects/`。始终返回绝对路径，
/// 避免从不同 cwd 启动时把工程写到奇怪的位置。
pub fn default_dir() -> PathBuf {
    if let Ok(dir) =
        std::env::var("MOTIFLOW_PROJECT_DIR").or_else(|_| std::env::var("ARRANGER_PROJECT_DIR"))
    {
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

/// 路径后缀是否命中给定集合（不区分大小写）。
fn has_extension(path: &Path, known: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| known.iter().any(|known| ext.eq_ignore_ascii_case(known)))
}

/// 补上默认扩展名，避免用户输入 `demo` 时存成无后缀文件。
///
/// 旧 `.motiflow` / `.arranger` 路径保存到同名 `.mtfl`：新格式不原地写进旧扩展名，
/// 旧文件保留。后缀比较不区分大小写，避免 `DEMO.MTFL` 被叠成双后缀。
pub fn with_extension(path: &Path) -> PathBuf {
    if has_extension(path, &[EXTENSION]) {
        return path.to_path_buf();
    }
    let mut path = path.to_path_buf();
    if has_extension(&path, &LEGACY_EXTENSIONS) {
        path.set_extension(EXTENSION);
        return path;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未命名工程".to_owned());
    path.set_file_name(format!("{name}.{EXTENSION}"));
    path
}

/// 只给测试造旧 JSON 工程用；产品保存统一走 `project_bundle::save`。
#[cfg(test)]
pub fn save(project: &Project, path: &Path) -> Result<(), String> {
    // 旧工程/测试里手工搭的工程可能还没有 uid；落盘前补齐，保证下次打开
    // 插件 state 仍能按同一个 uid 找回。
    let mut project = project.clone();
    project.ensure_ids();
    let project = &project;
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

/// 读旧 JSON 工程（只读兼容）。新工程请走 `project_bundle::load`。
pub fn load(path: &Path) -> Result<Project, String> {
    let text =
        fs::read_to_string(path).map_err(|err| format!("读取 {} 失败：{err}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|err| format!("工程 JSON 解析失败：{err}"))?;
    let format = value
        .get("format")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    if format != FORMAT && format != LEGACY_FORMAT {
        return Err(format!(
            "不是 Motiflow 工程文件（format={format}；旧 arranger 工程也认）"
        ));
    }
    let version = value
        .get("version")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    if version > VERSION as u64 {
        return Err(format!(
            "工程版本 {version} 比当前程序支持的 {VERSION} 新，请升级 motiflow"
        ));
    }
    let project_value = value
        .get("project")
        .cloned()
        .ok_or_else(|| "工程文件缺少 project 字段".to_owned())?;
    let mut project: Project =
        serde_json::from_value(project_value).map_err(|err| format!("工程数据不完整：{err}"))?;
    // 音频片段的 tick 长度是缓存：按文件里的速度表重算，不能信任旧文件。
    project.refresh_audio_lengths();
    // 旧工程没有 Track.uid；先补再校验（校验会拒绝重复 uid）。
    project.ensure_ids();
    project.validate()?;
    Ok(project)
}

/// 尽量把路径变成绝对路径，避免从不同 cwd 启动时最近列表出现「同名不同文件」。
pub fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// 配置目录：最近工程列表、以后的首选项都放这里。
///
/// 优先 `MOTIFLOW_CONFIG_DIR`（测试/便携模式），Windows 用 `%APPDATA%/motiflow`，
/// 其它平台退回 `~/.config/motiflow`。
pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("MOTIFLOW_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    // 旧脚本/便携模式还在用旧变量名：认，但不主动写回去。
    if let Ok(dir) = std::env::var("ARRANGER_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    let dir = if let Ok(appdata) = std::env::var("APPDATA") {
        PathBuf::from(appdata)
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".config")
    } else {
        return default_dir();
    };
    let new = dir.join("motiflow");
    // 单元测试可能顺手调到这里：别让 `cargo test` 搬走开发者真实的配置目录。
    #[cfg(not(test))]
    migrate_legacy_config(&dir, &new);
    new
}

/// 首次启动时把 `%APPDATA%/arranger` 整个挪到 `motiflow`。
///
/// 只在新目录**不存在**时做：用户已经在新目录里改过设置，就不能再被旧数据覆盖。
/// 同一父目录下 `rename` 是原子的；失败就留在旧目录，不冒险复制半份。
fn migrate_legacy_config(base: &Path, new: &Path) {
    if new.exists() {
        return;
    }
    let old = base.join("arranger");
    if old.is_dir() {
        let _ = fs::rename(&old, new);
    }
}

pub fn recent_file() -> PathBuf {
    config_dir().join("recent.json")
}

pub fn load_recent() -> Vec<PathBuf> {
    load_recent_from(&recent_file())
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

/// 清掉超过 `max_age` 的未命名工程 staging 目录（崩溃/直接关掉留下的）。
/// 返回删除的目录数。当前会话的 staging id 每次启动都是新的，不会被误删。
pub fn cleanup_old_staging(max_age: std::time::Duration) -> usize {
    let root = config_dir().join("staging");
    let Ok(entries) = fs::read_dir(&root) else {
        return 0;
    };
    let mut removed = 0;
    for item in entries.flatten() {
        let path = item.path();
        if !path.is_dir() {
            continue;
        }
        let old = item
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age >= max_age);
        if old && fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 工程 id → state 目录的映射。工程改名/移动后，路径算出的新目录不存在，
/// 但 id 还能找回旧目录；下次保存再把 state 迁到新路径。
#[cfg(not(test))]
pub fn projects_file() -> PathBuf {
    config_dir().join("projects.json")
}

pub fn project_state_dir(project_id: &str) -> Option<PathBuf> {
    #[cfg(test)]
    {
        let _ = project_id;
        None
    }
    #[cfg(not(test))]
    {
        project_state_dir_in(&projects_file(), project_id)
    }
}

pub fn register_project_state_dir(project_id: &str, state_dir: &Path) -> Result<(), String> {
    // 单测不碰开发者真实配置目录；写路径由 `_in` 版本单独测。
    #[cfg(test)]
    {
        let _ = (project_id, state_dir);
        Ok(())
    }
    #[cfg(not(test))]
    {
        register_project_state_dir_in(&projects_file(), project_id, state_dir)
    }
}

fn project_state_dir_in(file: &Path, project_id: &str) -> Option<PathBuf> {
    if project_id.is_empty() {
        return None;
    }
    let text = fs::read_to_string(file).ok()?;
    let value = serde_json::from_str::<serde_json::Value>(&text).ok()?;
    value
        .get("projects")?
        .as_array()?
        .iter()
        .find(|entry| entry.get("id").and_then(|id| id.as_str()) == Some(project_id))?
        .get("state_dir")
        .and_then(|dir| dir.as_str())
        .map(PathBuf::from)
}

fn register_project_state_dir_in(
    file: &Path,
    project_id: &str,
    state_dir: &Path,
) -> Result<(), String> {
    if project_id.is_empty() {
        return Ok(());
    }
    let state_dir = absolute(state_dir);
    let mut entries: Vec<(String, PathBuf, u64)> = fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| {
            value
                .get("projects")
                .and_then(|projects| projects.as_array())
                .map(|projects| {
                    projects
                        .iter()
                        .filter_map(|entry| {
                            let id = entry.get("id")?.as_str()?.to_owned();
                            let dir = PathBuf::from(entry.get("state_dir")?.as_str()?);
                            let at = entry.get("updated_at")?.as_u64().unwrap_or(0);
                            Some((id, dir, at))
                        })
                        .collect()
                })
        })
        .unwrap_or_default();
    entries.retain(|(id, _, _)| id != project_id);
    entries.insert(0, (project_id.to_owned(), state_dir, now_secs()));
    entries.truncate(256);
    let projects: Vec<serde_json::Value> = entries
        .into_iter()
        .map(|(id, dir, updated_at)| {
            serde_json::json!({
                "id": id,
                "state_dir": dir.display().to_string(),
                "updated_at": updated_at,
            })
        })
        .collect();
    let value = serde_json::json!({
        "version": 1,
        "projects": projects,
    });
    let text = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("序列化工程目录表失败：{err}"))?;
    if let Some(dir) = file.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir).map_err(|err| format!("创建配置目录失败：{err}"))?;
    }
    write_atomic(file, text.as_bytes())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------- VST3 插件

/// VST3 插件的扩展名（小写）。Windows 上 `.vst3` 是单个文件，macOS 上是
/// bundle 目录，两边同名；少数旧打包用 `.vst3plugin`。
pub const VST3_EXTENSIONS: [&str; 2] = ["vst3", "vst3plugin"];

/// 这个路径是不是 VST3 插件。
///
/// **只看扩展名**，不看 `is_file()` / `is_dir()`：Windows 的 `.vst3` 是文件，
/// macOS 的 `.vst3` 是 bundle 目录，两种都得认；用户挑的路径也可能暂时不存在
/// （插件装在没挂载的盘上），类型不能因此变。
///
/// 登记表里没有「类型」字段（不动 JSON schema，见 [`Entry`]），
/// 所以 `.vst3` / `.vst3plugin` 一律当 VST3，其余照旧当 SFZ。
pub fn is_vst3_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            VST3_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

// ---------------------------------------------------------------- 已导入音源

/// 增益按 0.1 dB 存：滑块本来就调不到比这更细，落盘时顺手抹掉浮点噪声
/// （不然文件里会出现 `5.9999847` 这种）。
fn round_tenth(db: f32) -> f32 {
    let db = if db.is_finite() { db } else { 0.0 };
    let clamped = db.clamp(crate::gain::GAIN_MIN_DB, crate::gain::GAIN_MAX_DB);
    (clamped * 10.0).round() / 10.0
}

/// 已导入的音源登记表。
///
/// 「导入」只**登记路径**，不复制采样：工程文件和登记表都只存路径，
/// 和 `docs/MVP_PLAN.md` §2.1 的约束一致。音色库被挪走/删除时条目保留，
/// 挂到轨道上时由引擎报「离线」，UI 标红。
///
/// **增益放在音源这一维**：同一个 `.sfz` 不管挂到哪条轨，天生的电平都是同一个，
/// 所以校准值跟着音源走；音轨之间的平衡由各自的推子负责。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Registry {
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// 显示名：`.sfz` / `.vst3` 文件名去掉扩展名。
    pub name: String,
    pub path: PathBuf,
    /// 这个音源的校准增益（dB）。0 = 不补偿。
    ///
    /// 只存在这一处：工程文件里没有增益字段，引擎建轨时按音源路径查表。
    pub gain_db: f32,
}

impl Entry {
    /// 是不是 VST3 插件。类型从路径推出来，登记表不多存一个字段。
    pub fn is_vst3(&self) -> bool {
        is_vst3_path(&self.path)
    }

    /// 浏览器搜索：名字或完整路径里有这个关键词就算命中（忽略大小写）。
    ///
    /// 名字和路径都查是有原因的：同名音色很常见（`X.sfz` 与 `X (NoFX).sfz`），
    /// 光搜名字分不出来，搜路径能。
    pub fn matches_query(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        self.name.to_lowercase().contains(&query)
            || self.path.to_string_lossy().to_lowercase().contains(&query)
    }
}

pub fn instruments_file() -> PathBuf {
    config_dir().join("instruments.json")
}

impl Registry {
    /// 从配置目录读。坏文件/坏条目直接跳过，不让一个手改坏的 JSON 挡住启动。
    pub fn load() -> Self {
        Self::load_from(&instruments_file())
    }

    pub fn load_from(file: &Path) -> Self {
        let Ok(text) = fs::read_to_string(file) else {
            return Self::default();
        };
        let Ok(values) = serde_json::from_str::<Vec<serde_json::Value>>(&text) else {
            return Self::default();
        };
        let mut registry = Self::default();
        for value in values {
            // 这里不校验文件存在：音色库可能放在没挂载的移动硬盘上，
            // 条目丢了比标红更烦人。
            let Some(fields) = value.as_object() else {
                continue;
            };
            let Some(path) = fields.get("path").and_then(|path| path.as_str()) else {
                continue;
            };
            let gain_db = fields
                .get("gain_db")
                .and_then(|gain| gain.as_f64())
                .unwrap_or(0.0) as f32;
            registry.push_with_gain(PathBuf::from(path), gain_db);
        }
        registry
    }

    /// 写回配置目录。失败只影响下次启动的列表，不影响当前会话。
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&instruments_file())
    }

    pub fn save_to(&self, file: &Path) -> Result<(), String> {
        let values: Vec<serde_json::Value> = self
            .entries
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "path": entry.path.display().to_string(),
                    "gain_db": entry.gain_db,
                })
            })
            .collect();
        let text = serde_json::to_string_pretty(&values).map_err(|err| err.to_string())?;
        if let Some(dir) = file.parent()
            && !dir.as_os_str().is_empty()
        {
            fs::create_dir_all(dir)
                .map_err(|err| format!("创建目录 {} 失败：{err}", dir.display()))?;
        }
        write_atomic(file, text.as_bytes())
    }

    /// 登记一个音源（`.sfz` 文件，或 `.vst3` 插件文件 / bundle 目录）。
    /// 已经登记过（同一路径）返回 `false`。
    pub fn insert(&mut self, path: &Path) -> bool {
        let before = self.entries.len();
        self.push(path.to_path_buf());
        self.entries.len() != before
    }

    /// 改某个音源的校准增益（dB）。音源不在表里返回 `false`。
    pub fn set_gain(&mut self, path: &Path, gain_db: f32) -> bool {
        let path = absolute(path);
        let gain_db = if gain_db.is_finite() { gain_db } else { 0.0 };
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.path == path) else {
            return false;
        };
        entry.gain_db = round_tenth(gain_db);
        true
    }

    /// 某个音源的校准增益（dB）。没登记过返回 `None`。
    pub fn gain_db_of(&self, path: &Path) -> Option<f32> {
        let path = absolute(path);
        self.entries
            .iter()
            .find(|entry| entry.path == path)
            .map(|entry| entry.gain_db)
    }

    /// 某个音源的校准增益（线性）。没登记过按 0 dB 处理。
    pub fn gain_of(&self, path: &Path) -> f32 {
        crate::gain::db_to_gain(self.gain_db_of(path).unwrap_or(0.0))
    }

    /// 一条轨道应该用多大的增益（线性）：认它的音源路径，没挂音源按 1.0。
    ///
    /// VST3 和 SFZ 一样是「音源」：增益跟着插件路径走，不能只对 SFZ 生效。
    pub fn gain_of_track(&self, track: &motiflow_core::project::Track) -> f32 {
        match &track.instrument {
            motiflow_core::project::Instrument::Sfizz { sfz_path } => self.gain_of(sfz_path),
            motiflow_core::project::Instrument::Vst3 { plugin_path } => self.gain_of(plugin_path),
            motiflow_core::project::Instrument::Unloaded => 1.0,
        }
    }

    /// 引擎用的增益表（路径 → 线性）。
    pub fn engine_gains(&self) -> motiflow_audio::InstrumentGains {
        let mut gains = motiflow_audio::InstrumentGains::new();
        for entry in &self.entries {
            gains.insert(entry.path.clone(), crate::gain::db_to_gain(entry.gain_db));
        }
        gains
    }

    /// 取消登记。工程里已经挂上的轨道不受影响。
    pub fn remove(&mut self, path: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.path != path);
        self.entries.len() != before
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.entries.iter().any(|entry| entry.path == path)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 首次启动时把随程序自带的音色登记进来（现在只有项目内的 warm_pad）。
    ///
    /// 自带音源可以带出厂校准增益——这正是「音源维度」的意义：
    /// 谁用这个文件，电平都是同一个基准。
    pub fn seed(&mut self, defaults: &[(PathBuf, f32)]) -> bool {
        let mut changed = false;
        for (path, gain_db) in defaults {
            if !path.is_file() || self.contains(&absolute(path)) {
                continue;
            }
            self.push_with_gain(path.clone(), *gain_db);
            changed = true;
        }
        changed
    }

    /// 去重 + 按名字排序。路径统一成绝对路径，避免同一个音色用不同写法登记两次。
    fn push(&mut self, path: PathBuf) {
        self.push_with_gain(path, 0.0);
    }

    fn push_with_gain(&mut self, path: PathBuf, gain_db: f32) {
        let path = absolute(&path);
        if self.contains(&path) {
            return;
        }
        let name = path
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let gain_db = if gain_db.is_finite() { gain_db } else { 0.0 };
        self.entries.push(Entry {
            name,
            path,
            gain_db: round_tenth(gain_db),
        });
        self.entries.sort_by_key(|entry| entry.name.to_lowercase());
    }
}

// ---------------------------------------------------------------- 应用设置

/// 主输出推子的范围（线性）。0 = 静音，2.0 = +6 dB。
pub const MASTER_MIN: f32 = 0.0;
pub const MASTER_MAX: f32 = 2.0;

/// 固定缓冲帧数的可选项。太小会爆音，太大延迟明显；设备默认通常最稳。
pub const BUFFER_CHOICES: [u32; 4] = [128, 256, 512, 1024];

/// 节拍器出厂音量：能听清真拍点，又不至于盖住素材。
pub const DEFAULT_METRO_GAIN: f32 = 0.5;

/// 采样率选项。`None`（默认）= 让设备自己挑。
pub const SAMPLE_RATE_CHOICES: [u32; 3] = [44_100, 48_000, 96_000];

/// 应用级设置。**不属于工程**：换工程、新建工程都保持不变。
///
/// 输出设备存的是**名字**不是下标：设备列表的顺序在插拔/换驱动后会变，
/// 存下标下次启动可能开到另一个设备。名字找不到时回落到系统默认设备。
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub device: Option<String>,
    /// `None` = 用设备默认缓冲。
    pub buffer_size: Option<u32>,
    /// 采样率。`None` = 用设备默认。
    pub sample_rate: Option<u32>,
    /// 主输出增益（线性）。
    pub master_gain: f32,
    /// 主总线限幅器。
    pub limiter: bool,
    /// 节拍器音量（0..=1）。
    pub metro_gain: f32,
    /// 音源导入对话框的起始目录（也用来「扫描导入」）。
    pub instrument_dir: Option<PathBuf>,
    /// 最近用过的音源（最近的在最前，最多 [`MAX_RECENT_INSTRUMENTS`] 条）。
    pub recent_instruments: Vec<PathBuf>,
    /// 录音输入设备名；`None` = 系统默认。
    pub input_device: Option<String>,
    /// 录音预备拍小节数（0 = 不预备）。
    pub count_in_bars: u32,
    /// 录音延迟补偿，毫秒。正数表示把录音整体**提前**（丢掉开头）。
    pub record_offset_ms: i32,
    /// 上次导出用的采样率 / 位深 / 格式 / 收尾余量 / 分轨开关。
    pub export_sample_rate: u32,
    pub export_bits: u16,
    pub export_format: String,
    pub export_tail: f32,
    pub export_stems: bool,
}

/// 预备拍可选的小节数。
pub const COUNT_IN_CHOICES: [u32; 3] = [0, 1, 2];
/// 延迟补偿范围：±500ms 足够覆盖常见声卡/蓝牙延迟。
pub const RECORD_OFFSET_LIMIT_MS: i32 = 500;

/// 「最近使用」最多记多少条。
pub const MAX_RECENT_INSTRUMENTS: usize = 12;

impl Default for Settings {
    fn default() -> Self {
        Self {
            device: None,
            buffer_size: None,
            sample_rate: None,
            master_gain: motiflow_audio::DEFAULT_MASTER_GAIN,
            limiter: false,
            metro_gain: DEFAULT_METRO_GAIN,
            instrument_dir: None,
            recent_instruments: Vec::new(),
            input_device: None,
            count_in_bars: 0,
            record_offset_ms: 0,
            export_sample_rate: 48_000,
            export_bits: 24,
            export_format: "wav".to_owned(),
            export_tail: 2.0,
            export_stems: false,
        }
    }
}

pub fn settings_file() -> PathBuf {
    config_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        Self::load_from(&settings_file())
    }

    /// 坏文件/坏字段退回默认值，不让一个手改坏的 JSON 挡住启动。
    pub fn load_from(file: &Path) -> Self {
        let Ok(text) = fs::read_to_string(file) else {
            return Self::default();
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            return Self::default();
        };
        let Some(fields) = value.as_object() else {
            return Self::default();
        };
        let defaults = Self::default();
        let device = fields
            .get("device")
            .and_then(|device| device.as_str())
            .map(str::to_owned)
            .filter(|device| !device.trim().is_empty());
        let buffer_size = fields
            .get("buffer_size")
            .and_then(|size| size.as_u64())
            .map(|size| size as u32)
            .filter(|size| (16..=8192).contains(size));
        let master_gain = fields
            .get("master_gain")
            .and_then(|gain| gain.as_f64())
            .filter(|gain| gain.is_finite())
            .map(|gain| (gain as f32).clamp(MASTER_MIN, MASTER_MAX))
            .unwrap_or(defaults.master_gain);
        let limiter = fields
            .get("limiter")
            .and_then(|limiter| limiter.as_bool())
            .unwrap_or(defaults.limiter);
        // 采样率只认三个档位：手改出来的 12345 一律当「默认」。
        let sample_rate = fields
            .get("sample_rate")
            .and_then(|rate| rate.as_u64())
            .map(|rate| rate as u32)
            .filter(|rate| SAMPLE_RATE_CHOICES.contains(rate));
        let metro_gain = fields
            .get("metro_gain")
            .and_then(|gain| gain.as_f64())
            .filter(|gain| gain.is_finite())
            .map(|gain| (gain as f32).clamp(0.0, 1.0))
            .unwrap_or(defaults.metro_gain);
        let instrument_dir = fields
            .get("instrument_dir")
            .and_then(|dir| dir.as_str())
            .map(str::trim)
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        let input_device = fields
            .get("input_device")
            .and_then(|device| device.as_str())
            .map(str::to_owned)
            .filter(|device| !device.trim().is_empty());
        let count_in_bars = fields
            .get("count_in_bars")
            .and_then(|bars| bars.as_u64())
            .map(|bars| bars as u32)
            .filter(|bars| COUNT_IN_CHOICES.contains(bars))
            .unwrap_or(defaults.count_in_bars);
        let export_sample_rate = fields
            .get("export_sample_rate")
            .and_then(|value| value.as_u64())
            .map(|value| value as u32)
            .filter(|rate| [44_100, 48_000, 96_000].contains(rate))
            .unwrap_or(defaults.export_sample_rate);
        let export_bits = fields
            .get("export_bits")
            .and_then(|value| value.as_u64())
            .map(|value| value as u16)
            .filter(|bits| [16, 24, 32].contains(bits))
            .unwrap_or(defaults.export_bits);
        let export_format = fields
            .get("export_format")
            .and_then(|value| value.as_str())
            .filter(|value| ["wav", "mp3"].contains(value))
            .map(str::to_owned)
            .unwrap_or_else(|| defaults.export_format.clone());
        let export_tail = fields
            .get("export_tail")
            .and_then(|value| value.as_f64())
            .filter(|value| value.is_finite())
            .map(|value| (value as f32).clamp(0.0, 30.0))
            .unwrap_or(defaults.export_tail);
        let export_stems = fields
            .get("export_stems")
            .and_then(|value| value.as_bool())
            .unwrap_or(defaults.export_stems);
        let record_offset_ms = fields
            .get("record_offset_ms")
            .and_then(|ms| ms.as_i64())
            .map(|ms| ms as i32)
            .filter(|ms| ms.abs() <= RECORD_OFFSET_LIMIT_MS)
            .unwrap_or(defaults.record_offset_ms);
        let recent_instruments = fields
            .get("recent_instruments")
            .and_then(|list| list.as_array())
            .map(|list| {
                let mut recent: Vec<PathBuf> = Vec::new();
                for item in list {
                    let Some(path) = item.as_str().map(PathBuf::from) else {
                        continue;
                    };
                    if !recent.contains(&path) {
                        recent.push(path);
                    }
                    if recent.len() >= MAX_RECENT_INSTRUMENTS {
                        break;
                    }
                }
                recent
            })
            .unwrap_or_default();
        Self {
            device,
            buffer_size,
            sample_rate,
            master_gain,
            limiter,
            metro_gain,
            instrument_dir,
            recent_instruments,
            input_device,
            count_in_bars,
            record_offset_ms,
            export_sample_rate,
            export_bits,
            export_format,
            export_tail,
            export_stems,
        }
    }

    /// 写回配置目录。失败只影响下次启动的设置，不影响当前会话。
    pub fn save(&self) -> Result<(), String> {
        self.save_to(&settings_file())
    }

    pub fn save_to(&self, file: &Path) -> Result<(), String> {
        let value = serde_json::json!({
            "device": self.device,
            "buffer_size": self.buffer_size,
            // 推子的浮点噪声没有必要写进文件（0.800000011920929 这种）。
            // 先转 f64 再取整：f32 → f64 会把误差原样带出来。
            "master_gain": ((self.master_gain.clamp(MASTER_MIN, MASTER_MAX) as f64) * 1000.0).round() / 1000.0,
            "limiter": self.limiter,
            "sample_rate": self.sample_rate,
            "metro_gain": ((self.metro_gain.clamp(0.0, 1.0) as f64) * 1000.0).round() / 1000.0,
            "instrument_dir": self.instrument_dir.as_ref().map(|dir| dir.display().to_string()),
            "input_device": self.input_device,
            "count_in_bars": self.count_in_bars,
            "export_sample_rate": self.export_sample_rate,
            "export_bits": self.export_bits,
            "export_format": self.export_format,
            "export_tail": self.export_tail,
            "export_stems": self.export_stems,
            "record_offset_ms": self.record_offset_ms,
            "recent_instruments": self
                .recent_instruments
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>(),
        });
        let text = serde_json::to_string_pretty(&value).map_err(|err| err.to_string())?;
        if let Some(dir) = file.parent()
            && !dir.as_os_str().is_empty()
        {
            fs::create_dir_all(dir)
                .map_err(|err| format!("创建目录 {} 失败：{err}", dir.display()))?;
        }
        write_atomic(file, text.as_bytes())
    }

    /// 记一次「用过这个音源」：去重、放最前、截到 [`MAX_RECENT_INSTRUMENTS`]。
    pub fn remember_instrument(&mut self, path: &Path) {
        let path = absolute(path);
        self.recent_instruments.retain(|old| old != &path);
        self.recent_instruments.insert(0, path);
        self.recent_instruments.truncate(MAX_RECENT_INSTRUMENTS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::project as core;
    use motiflow_core::time::{Curve, PPQ, Tick, TimeSignature};

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "motiflow-storage-{}-{name}.mtfl",
            std::process::id()
        ))
    }

    #[test]
    fn project_state_registry_finds_dirs_across_renames() {
        let file = std::env::temp_dir().join(format!(
            "motiflow-storage-{}-projects.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&file);
        let old = std::env::temp_dir().join("old/song.motiflow-data/vst3");
        let new = std::env::temp_dir().join("new/song.motiflow-data/vst3");

        assert!(project_state_dir_in(&file, "p1").is_none());
        register_project_state_dir_in(&file, "p1", &old).unwrap();
        assert_eq!(project_state_dir_in(&file, "p1"), Some(absolute(&old)));

        // 同一个 id 换目录（Save As）以最新一次为准。
        register_project_state_dir_in(&file, "p1", &new).unwrap();
        assert_eq!(project_state_dir_in(&file, "p1"), Some(absolute(&new)));
        assert!(project_state_dir_in(&file, "").is_none());

        let _ = fs::remove_file(&file);
    }

    fn sample_project() -> Project {
        let mut project = Project::new(100.0, motiflow_core::time::TimeSignature::new(4, 4), 8);
        project.key = "A 小调".to_owned();
        let mut track = core::Track::new(core::TrackId(7), "Piano", core::Instrument::Unloaded);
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
        track
            .automation
            .push(motiflow_core::performance::TrackAutomationLane {
                target: motiflow_core::performance::AutomationTarget::Volume,
                points: vec![
                    motiflow_core::performance::AutomationPoint {
                        at: Tick(0),
                        value: 1.0,
                        shape: motiflow_core::performance::AutomationShape::Linear,
                    },
                    motiflow_core::performance::AutomationPoint {
                        at: Tick(4 * PPQ),
                        value: 0.4,
                        shape: motiflow_core::performance::AutomationShape::Linear,
                    },
                ],
            });
        project.tracks.push(track);
        project
    }

    #[test]
    fn save_and_load_roundtrip_keeps_everything() {
        let path = temp_path("roundtrip");
        let mut project = sample_project();
        project.ensure_ids();
        save(&project, &path).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded, project);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn save_and_load_roundtrip_keeps_meter_changes() {
        let path = temp_path("meter-changes");
        let mut project = sample_project();
        let at = project.meter.bar_start(4).unwrap();
        project.meter.insert(at, TimeSignature::new(6, 8));
        project.ensure_ids();

        save(&project, &path).unwrap();
        let loaded = load(&path).unwrap();

        assert_eq!(loaded, project);
        assert_eq!(loaded.meter.points().count(), 2);
        assert_eq!(loaded.meter.ts_at(at), TimeSignature::new(6, 8));
        let _ = fs::remove_file(&path);
    }

    /// 渐变速度点要原样存回来：形状、以及依赖它的前缀秒数都不能丢。
    #[test]
    fn save_and_load_roundtrip_keeps_tempo_ramp() {
        let path = temp_path("tempo-ramp");
        let mut project = sample_project();
        // 100 BPM 下一小节 2.4 秒；从 100 渐慢到 60 跨这一小节。
        project.tempo.insert(Tick(4 * PPQ), 60.0);
        assert!(project.tempo.set_curve(Tick::ZERO, Curve::Ramp));
        let ramp_sec = project.tempo.tick_to_sec(Tick(4 * PPQ));
        assert!(ramp_sec > 2.4, "渐慢必须比匀速晚到：{ramp_sec}");
        project.ensure_ids();

        save(&project, &path).unwrap();
        let loaded = load(&path).unwrap();

        assert_eq!(loaded, project);
        assert_eq!(loaded.tempo.curve_at(Tick::ZERO), Some(Curve::Ramp));
        assert!((loaded.tempo.tick_to_sec(Tick(4 * PPQ)) - ramp_sec).abs() < 1e-9);
        let _ = fs::remove_file(&path);
    }

    /// `curve` 字段出现之前写出的工程：读进来必须是阶梯，
    /// 时长和旧算法（拍数 × 60/bpm）完全一致。
    #[test]
    fn legacy_project_without_curve_field_loads_as_step() {
        let path = temp_path("no-curve");
        let mut project = sample_project();
        project.tempo.insert(Tick(4 * PPQ), 60.0);
        save(&project, &path).unwrap();

        // 把字段抹掉、版本退回 2，装成是一个 tempo 带 curve 之前的文件。
        let text = fs::read_to_string(&path).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&text).unwrap();
        value["version"] = serde_json::json!(2);
        let segs = value["project"]["tempo"]["segs"]
            .as_array_mut()
            .expect("速度点数组");
        for seg in segs {
            seg.as_object_mut().expect("段是对象").remove("curve");
        }
        fs::write(&path, value.to_string()).unwrap();

        let loaded = load(&path).unwrap();
        assert_eq!(loaded.tempo.curve_at(Tick::ZERO), Some(Curve::Step));
        // 100 BPM 走一小节 = 2.4 秒，和积分结果一致（阶梯段斜率是 0）。
        assert!((loaded.tempo.tick_to_sec(Tick(4 * PPQ)) - 2.4).abs() < 1e-9);
        let _ = fs::remove_file(&path);
    }

    /// 改名前的 `.arranger` / `.motiflow` / 旧 `arranger-project` 仍能打开；保存迁移到同名新扩展名。
    #[test]
    fn loads_legacy_arranger_projects_and_save_migrates_their_extension() {
        let path = std::env::temp_dir().join(format!(
            "motiflow-storage-legacy-{}.arranger",
            std::process::id()
        ));
        let converted = path.with_extension(EXTENSION);
        let mut expected = sample_project();
        expected.ensure_ids();
        let value = serde_json::json!({
            "format": LEGACY_FORMAT,
            "version": VERSION,
            "project": expected,
        });
        fs::write(&path, value.to_string()).unwrap();
        let project = load(&path).unwrap();
        assert_eq!(project, expected);
        assert_eq!(
            with_extension(&path),
            converted,
            "保存旧工程要写同名 .mtfl，不能原地覆盖或叠成双后缀"
        );

        save(&project, &path).expect("保存时迁移旧扩展名");
        assert!(converted.is_file());
        assert_eq!(load(&converted).unwrap(), project);
        let old_value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(old_value["format"], LEGACY_FORMAT, "旧文件必须原样保留");
        let _ = fs::remove_file(path);
        let _ = fs::remove_file(converted);
    }

    /// 后缀识别：当前后缀原样保留，两个历史后缀迁到 `.mtfl`，其他名字补后缀。
    #[test]
    fn extension_normalization_handles_current_legacy_and_case() {
        assert_eq!(
            with_extension(Path::new("demo.mtfl")),
            PathBuf::from("demo.mtfl")
        );
        assert_eq!(
            with_extension(Path::new("DEMO.MTFL")),
            PathBuf::from("DEMO.MTFL"),
            "大小写不同的当前后缀不能再叠一层"
        );
        assert_eq!(
            with_extension(Path::new("song.motiflow")),
            PathBuf::from("song.mtfl")
        );
        assert_eq!(
            with_extension(Path::new("song.arranger")),
            PathBuf::from("song.mtfl")
        );
        assert_eq!(
            with_extension(Path::new("song.MOTIFLOW")),
            PathBuf::from("song.mtfl"),
            "历史后缀也该不区分大小写"
        );
        assert_eq!(
            with_extension(Path::new("song")),
            PathBuf::from("song.mtfl")
        );
        assert_eq!(
            with_extension(Path::new("song.wav")),
            PathBuf::from("song.wav.mtfl"),
            "非工程后缀只追加，不改写用户文件名"
        );
    }

    /// 上一版 `.motiflow` 路径保存时迁到同名 `.mtfl`，旧文件保留。
    #[test]
    fn legacy_motiflow_path_saves_as_mtfl_without_touching_old_file() {
        let path = std::env::temp_dir().join(format!(
            "motiflow-storage-legacy-motiflow-{}.motiflow",
            std::process::id()
        ));
        let converted = path.with_extension(EXTENSION);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&converted);
        fs::write(&path, "old project").unwrap();

        save(&sample_project(), &path).expect("保存旧 .motiflow");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "old project",
            "旧 .motiflow 必须原样保留"
        );
        assert!(converted.is_file(), "新文件要落在同名 .mtfl");
        assert_eq!(load(&converted).unwrap(), {
            let mut expected = sample_project();
            expected.ensure_ids();
            expected
        });

        let _ = fs::remove_file(path);
        let _ = fs::remove_file(converted);
    }

    #[test]
    fn legacy_project_can_be_saved_as_a_new_mtfl_file() {
        let legacy = std::env::temp_dir().join(format!(
            "motiflow-storage-convert-{}.arranger",
            std::process::id()
        ));
        // 故意不给扩展名：实际落盘路径必须经过产品的 with_extension，而不是测试自己拼好后缀。
        let converted_base =
            std::env::temp_dir().join(format!("motiflow-storage-{}-converted", std::process::id()));
        let converted = converted_base.with_extension(EXTENSION);
        let legacy_value = serde_json::json!({
            "format": LEGACY_FORMAT,
            "version": VERSION,
            "project": sample_project(),
        });
        fs::write(&legacy, legacy_value.to_string()).unwrap();
        let project = load(&legacy).expect("打开旧 .arranger");

        save(&project, &converted_base).expect("另存为 .mtfl");
        assert!(converted.is_file(), "保存必须真正补上 .mtfl");
        let converted_value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&converted).unwrap()).unwrap();
        assert_eq!(converted_value["format"], FORMAT);
        assert_eq!(
            converted.extension().and_then(|ext| ext.to_str()),
            Some(EXTENSION)
        );
        assert_eq!(load(&converted).unwrap(), project);
        let old_value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&legacy).unwrap()).unwrap();
        assert_eq!(old_value["format"], LEGACY_FORMAT, "另存为不能改写旧文件");

        let _ = fs::remove_file(legacy);
        let _ = fs::remove_file(converted);
    }

    /// 旧配置目录只在新目录不存在时整体迁移；已有新目录时不许覆盖。
    #[test]
    fn legacy_config_dir_is_migrated_once() {
        let base =
            std::env::temp_dir().join(format!("motiflow-config-migrate-{}", std::process::id()));
        let old = base.join("arranger");
        let new = base.join("motiflow");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.json"), "old").unwrap();

        migrate_legacy_config(&base, &new);
        assert!(new.join("settings.json").is_file(), "旧配置该整体迁移");
        assert!(!old.exists(), "迁移之后旧目录不该留下");

        // 新目录已经有数据：旧目录就算又出现，也不能覆盖。
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.json"), "stale").unwrap();
        fs::write(new.join("settings.json"), "new").unwrap();
        migrate_legacy_config(&base, &new);
        assert_eq!(
            fs::read_to_string(new.join("settings.json")).unwrap(),
            "new"
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn save_adds_extension_and_creates_directory() {
        let dir = std::env::temp_dir().join(format!("motiflow-storage-dir-{}", std::process::id()));
        let path = dir.join("nested/demo");
        save(&sample_project(), &path).unwrap();
        let expected = dir.join("nested/demo.mtfl");
        assert!(expected.is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_foreign_or_newer_files() {
        let path = temp_path("foreign");
        fs::write(&path, r#"{"format":"other","version":1}"#).unwrap();
        assert!(load(&path).unwrap_err().contains("不是 Motiflow 工程文件"));
        fs::write(
            &path,
            r#"{"format":"motiflow-project","version":99,"project":{}}"#,
        )
        .unwrap();
        assert!(load(&path).unwrap_err().contains("版本"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn missing_project_field_is_an_error() {
        let path = temp_path("missing");
        fs::write(&path, r#"{"format":"motiflow-project","version":1}"#).unwrap();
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
            std::env::temp_dir().join(format!("motiflow-storage-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn overwrite_leaves_no_temp_file_behind() {
        let dir = temp_dir("atomic");
        let path = dir.join("demo.mtfl");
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
        assert_eq!(entries, vec!["demo.mtfl".to_owned()], "临时文件没清掉");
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
        let a = dir.join("a.mtfl");
        let b = dir.join("b.mtfl");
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
            last = dir.join(format!("p{index}.mtfl"));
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
        let project = dir.join("demo.mtfl");
        save(&sample_project(), &project).unwrap();
        assert_eq!(remember_in(&file, &project), vec![absolute(&project)]);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 登记表：去重、按名字排序、取消登记。
    #[test]
    fn registry_dedupes_sorts_and_removes() {
        let dir = temp_dir("registry");
        let file = dir.join("instruments.json");
        let a = dir.join("Pads/Warm Pad.sfz");
        let b = dir.join("Pianos/Piano.sfz");
        fs::create_dir_all(a.parent().unwrap()).unwrap();
        fs::create_dir_all(b.parent().unwrap()).unwrap();
        fs::write(&a, b"//").unwrap();
        fs::write(&b, b"//").unwrap();

        let mut registry = Registry::default();
        assert!(registry.insert(&b));
        assert!(registry.insert(&a));
        assert!(!registry.insert(&a), "同一路径不能登记两次");
        registry.save_to(&file).unwrap();

        let loaded = Registry::load_from(&file);
        assert_eq!(loaded.entries.len(), 2);
        assert_eq!(loaded.entries[0].name, "Piano", "按名字排序");
        assert_eq!(loaded.entries[1].name, "Warm Pad");
        assert!(loaded.contains(&absolute(&b)));

        let mut loaded = loaded;
        assert!(loaded.remove(&absolute(&b)));
        assert!(!loaded.remove(&absolute(&b)));
        assert_eq!(loaded.entries.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 音源增益跟着登记表走：读写、夹范围、没登记的音源按 0 dB。
    #[test]
    fn registry_gain_roundtrips_and_clamps() {
        let dir = temp_dir("registry-gain");
        let file = dir.join("instruments.json");
        let path = dir.join("Piano.sfz");
        fs::write(&path, b"//").unwrap();

        let mut registry = Registry::default();
        assert!(registry.insert(&path));
        assert_eq!(registry.gain_db_of(&path), Some(0.0));
        assert!(registry.set_gain(&path, 18.0));
        registry.save_to(&file).unwrap();

        let loaded = Registry::load_from(&file);
        assert_eq!(loaded.gain_db_of(&path), Some(18.0));
        assert!((loaded.gain_of(&path) - crate::gain::db_to_gain(18.0)).abs() < 1e-5);

        let mut loaded = loaded;
        loaded.set_gain(&path, 999.0);
        assert_eq!(loaded.gain_db_of(&path), Some(crate::gain::GAIN_MAX_DB));
        // 没登记的音源没有增益，但按 0 dB 用。
        assert_eq!(loaded.gain_db_of(&dir.join("nope.sfz")), None);
        assert_eq!(loaded.gain_of(&dir.join("nope.sfz")), 1.0);
        let _ = fs::remove_dir_all(&dir);
    }

    /// VST3 和 SFZ 共用同一套音源增益：按插件路径查表，不是一律 1.0。
    #[test]
    fn vst3_instrument_gain_follows_registry() {
        let dir = temp_dir("registry-vst3-gain");
        let plugin = dir.join("Kontakt 8.vst3");
        fs::write(&plugin, b"//").unwrap();
        let mut registry = Registry::default();
        assert!(registry.insert(&plugin));
        assert!(registry.set_gain(&plugin, -4.6));

        let track = motiflow_core::project::Track::new(
            motiflow_core::project::TrackId(1),
            "Kontakt",
            motiflow_core::project::Instrument::Vst3 {
                plugin_path: plugin.clone(),
            },
        );
        let gain = registry.gain_of_track(&track);
        assert!(
            (gain - crate::gain::db_to_gain(-4.6)).abs() < 1e-5,
            "VST3 轨必须按插件路径拿到登记表增益，实际 {gain}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn registry_load_tolerates_broken_files() {
        let dir = temp_dir("registry-broken");
        let file = dir.join("instruments.json");
        fs::write(&file, "not json").unwrap();
        assert!(Registry::load_from(&file).is_empty());
        // 不存在的文件同样当空表。
        assert!(Registry::load_from(&dir.join("nope.json")).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    /// VST3 只看扩展名：文件和 bundle 目录都得认，且大小写不敏感。
    #[test]
    fn vst3_paths_are_recognised_by_extension_only() {
        // Windows 上实际装的插件是文件（目录层级可以很深）。
        assert!(is_vst3_path(Path::new(
            r"C:\Plugins\Kontakt 8\x64\VST3\Kontakt 8.vst3"
        )));
        assert!(is_vst3_path(Path::new("C:/Plugins/Foo.VST3")));
        assert!(is_vst3_path(Path::new("C:/Plugins/Foo.vst3plugin")));
        // macOS 的 bundle 是目录，同一个后缀。路径不存在也得认（类型不能看文件在不在）。
        assert!(is_vst3_path(Path::new(
            "/Library/Audio/Plug-Ins/VST3/Foo.vst3"
        )));
        // 扩展名不是 `.sfz` 一类的普通音色。
        assert!(!is_vst3_path(Path::new("C:/sfz/piano.sfz")));
        assert!(!is_vst3_path(Path::new("C:/Plugins/Foo")));
        assert!(!is_vst3_path(Path::new(
            "C:/Plugins/Foo.vst3/Contents/x86_64-win"
        )));
    }

    /// `.vst3` bundle 目录整体登记成一条，名字取目录名去掉后缀。
    #[test]
    fn registry_registers_a_vst3_bundle_as_one_entry() {
        let dir = temp_dir("registry-vst3");
        let file = dir.join("instruments.json");
        // 模拟 Windows 的插件文件 + macOS 的 bundle 目录两种布局。
        let plugin = dir.join("Kontakt 8 Bundle.vst3");
        fs::write(&plugin, b"stub").unwrap();
        let bundle = dir.join("Kontakt 8.vst3");
        let inner = bundle.join("Contents/x86_64-win");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("Kontakt 8.vst3"), b"stub").unwrap();

        let mut registry = Registry::default();
        assert!(registry.insert(&plugin));
        assert!(registry.insert(&bundle));
        assert!(!registry.insert(&bundle), "同一路径不能登记两次");
        registry.save_to(&file).unwrap();

        let loaded = Registry::load_from(&file);
        assert_eq!(loaded.entries.len(), 2);
        assert_eq!(
            loaded.entries[0].name, "Kontakt 8",
            "bundle 目录名去掉 .vst3"
        );
        assert_eq!(loaded.entries[1].name, "Kontakt 8 Bundle");
        assert!(loaded.entries.iter().all(Entry::is_vst3));
        // bundle 目录得靠 exists() 判断在不在，is_file() 永远为假。
        assert!(loaded.contains(&absolute(&bundle)));
        assert!(absolute(&bundle).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_roundtrip_keeps_device_gain_and_limiter() {
        let dir = temp_dir("settings");
        let file = dir.join("settings.json");
        let settings = Settings {
            sample_rate: Some(48_000),
            metro_gain: 0.8,
            device: Some("Speakers (Realtek)".to_owned()),
            buffer_size: Some(256),
            master_gain: 0.65,
            limiter: true,
            instrument_dir: Some(PathBuf::from("C:/sfz")),
            recent_instruments: vec![PathBuf::from("C:/sfz/a.sfz"), PathBuf::from("C:/sfz/b.sfz")],
            input_device: Some("Microphone (USB)".to_owned()),
            count_in_bars: 1,
            record_offset_ms: -40,
            export_sample_rate: 96_000,
            export_bits: 16,
            export_format: "mp3".to_owned(),
            export_tail: 0.5,
            export_stems: true,
        };
        settings.save_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file), settings);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 「最近使用」：新的在前、重复的挪到最前、超过上限截掉最旧的。
    #[test]
    fn recent_instruments_are_moved_to_front_and_capped() {
        let mut settings = Settings::default();
        settings.remember_instrument(Path::new("C:/sfz/a.sfz"));
        settings.remember_instrument(Path::new("C:/sfz/b.sfz"));
        assert_eq!(
            settings.recent_instruments,
            vec![PathBuf::from("C:/sfz/b.sfz"), PathBuf::from("C:/sfz/a.sfz")]
        );

        // 再用一次 a：挪到最前，不重复。
        settings.remember_instrument(Path::new("C:/sfz/a.sfz"));
        assert_eq!(
            settings.recent_instruments,
            vec![PathBuf::from("C:/sfz/a.sfz"), PathBuf::from("C:/sfz/b.sfz")]
        );

        for i in 0..MAX_RECENT_INSTRUMENTS + 3 {
            settings.remember_instrument(&PathBuf::from(format!("C:/sfz/{i}.sfz")));
        }
        assert_eq!(
            settings.recent_instruments.len(),
            MAX_RECENT_INSTRUMENTS,
            "最近使用要截断"
        );
    }

    #[test]
    fn settings_fall_back_to_defaults_on_junk() {
        let dir = temp_dir("settings-junk");
        let file = dir.join("settings.json");
        fs::write(&file, "not json").unwrap();
        assert_eq!(Settings::load_from(&file), Settings::default());
        // 不存在的文件同样给默认值。
        assert_eq!(
            Settings::load_from(&dir.join("nope.json")),
            Settings::default()
        );

        // 手改坏的字段逐项退回，不影响其它字段。
        fs::write(
            &file,
            r#"{"device":"  ","buffer_size":3,"master_gain":99,"limiter":"yes","count_in_bars":7,"record_offset_ms":9999,"input_device":"  "}"#,
        )
        .unwrap();
        let loaded = Settings::load_from(&file);
        assert_eq!(loaded.device, None, "空白设备名不算选择");
        assert_eq!(loaded.buffer_size, None, "3 帧缓冲是坏值");
        assert_eq!(loaded.master_gain, MASTER_MAX, "增益要夹到范围里");
        assert!(!loaded.limiter, "非布尔值按默认关闭");
        assert_eq!(loaded.count_in_bars, 0, "不认识的预备拍小节数按关");
        assert_eq!(loaded.record_offset_ms, 0, "超范围补偿按 0");
        assert_eq!(loaded.input_device, None, "空白输入设备名不算选择");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn registry_seed_only_takes_existing_files() {
        let dir = temp_dir("registry-seed");
        let real = dir.join("real.sfz");
        fs::write(&real, b"//").unwrap();
        let missing = dir.join("missing.sfz");

        let mut registry = Registry::default();
        assert!(registry.seed(&[(real.clone(), 6.0), (missing, 0.0)]));
        assert_eq!(registry.entries.len(), 1);
        assert!(registry.contains(&absolute(&real)));
        assert_eq!(registry.entries[0].gain_db, 6.0, "自带音源带出厂校准");
        // 第二次种同样的东西不再变（不会把用户改过的校准冲掉）。
        assert!(!registry.seed(&[(real, 6.0)]));
        let _ = fs::remove_dir_all(&dir);
    }
}
