//! 文件与 GUI 文档的适配边界。
//!
//! Agent API 只依赖这个同步接口，不知道 MCP runtime、UI 或音频设备存在。

use std::path::{Path, PathBuf};

use motiflow_core::project::Project;
use motiflow_core::time::TimeSignature;

use super::error::ApiError;
use crate::edit::{ChangeSet, EditError};
use crate::refs::EditorRefs;
use crate::session::{Commit, Session};
use crate::storage::Registry;

#[derive(Clone, Debug)]
pub struct RegisteredInstrument {
    pub name: String,
    pub path: PathBuf,
    pub gain_db: f32,
}

#[derive(Clone, Debug)]
pub struct ProjectSaveResult {
    pub path: PathBuf,
    pub bytes: Option<u64>,
    /// 只有实际写入后重读并比对成功才为 true；dry-run 不伪造验证结果。
    pub verified: bool,
}

pub trait Document {
    fn project(&self) -> &Project;
    fn revision(&self) -> u64;
    fn is_dirty(&self) -> bool;
    fn project_path(&self) -> Option<&Path>;
    fn instruments(&self) -> Vec<RegisteredInstrument>;

    /// dry-run 也遵守 busy：预览不能绕过正在进行的 UI 手势。
    fn ensure_writable(&self) -> Result<(), ApiError>;

    /// 唯一对象安全的 Agent 提交入口。闭包只接触 Session 提供的工作副本；
    /// 返回后由 Session 比较、压一层带标签撤销并推进全局 rev。
    fn apply(
        &mut self,
        label: &str,
        operation: &mut dyn FnMut(&mut Project) -> Result<ChangeSet, ApiError>,
    ) -> Result<Commit<()>, ApiError>;

    /// 显式保存当前工程。GUI attach 可用独立实现做权限拒绝；headless 在这里
    /// 完成路径保护、原子写入、重读校验和保存点更新。
    fn save_project(
        &mut self,
        path: Option<&Path>,
        overwrite: bool,
        dry_run: bool,
    ) -> Result<ProjectSaveResult, ApiError>;

    /// 切换当前文档到另一个工程文件。成功后旧工程的 rev、note_ref、撤销栈
    /// 全部作废；当前工程有未保存修改且 discard_changes 为 false 时 fail-closed。
    /// 只有 headless 文件文档支持；GUI attach 阶段需要另行定义权限语义。
    fn open_project(&mut self, path: &Path, discard_changes: bool) -> Result<(), ApiError> {
        let _ = (path, discard_changes);
        Err(ApiError::not_supported("当前宿主不支持 project_open"))
    }

    /// 把一个音源文件登记进本机音色表，返回（条目, 是否新登记）。
    /// 同一路径重复登记是幂等的。这不是工程修改：不推进 rev、不占撤销。
    /// 默认不支持；FileDocument 只在真实启动路径开启登记表持久化。
    fn register_instrument(
        &mut self,
        path: &Path,
    ) -> Result<(RegisteredInstrument, bool), ApiError> {
        let _ = path;
        Err(ApiError::not_supported("当前宿主不支持 instrument_add"))
    }

    /// 新建一个未命名工程并切换当前文档。成功后路径、撤销/重做、编辑目标与
    /// VST3 state 全部作废，音源登记表保留；rev 由 Session::reset 单调推进，
    /// 旧 if_rev 不会撞上新工程。当前工程有未保存修改且 discard_changes 为
    /// false 时 fail-closed。默认不支持，GUI attach 阶段需明确实现权限语义。
    ///
    /// `dry_run` 也必须进这道门：预览与正式执行共用同一套能力/守卫检查，
    /// 不支持该能力的宿主不能靠 `dry_run` 谎报 `would_create`。
    fn create_project(
        &mut self,
        project: Project,
        discard_changes: bool,
        dry_run: bool,
    ) -> Result<(), ApiError> {
        let _ = (project, discard_changes, dry_run);
        Err(ApiError::not_supported("当前宿主不支持 project_create"))
    }

    fn project_name(&self) -> String {
        self.project_path()
            .and_then(Path::file_stem)
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名工程".to_owned())
    }

    fn project_dir(&self) -> Option<&Path> {
        self.project_path().and_then(Path::parent)
    }
}

/// 独立 stdio 进程拥有的文档。查询与写入共享同一个 Session；`project_save`
/// 写入真实 `.mtfl`，但不会自动保存，退出前未保存的内容仍会丢失。
pub struct FileDocument {
    session: Session,
    #[allow(dead_code)]
    refs: EditorRefs,
    path: Option<PathBuf>,
    registry: Registry,
    /// 只有真实启动路径（open/empty）才持久化音源登记表；测试用 new/open_for_test
    /// 构造的文档保持纯内存，不写用户级 instruments.json。
    persist_registry: bool,
    /// 独立进程没有实时插件宿主；打开时读到的 state 必须在下次保存原样保留。
    states: Vec<crate::project_bundle::StateBlob>,
}

impl FileDocument {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_registry(path, Registry::load(), true)
    }

    fn open_with_registry(
        path: &Path,
        registry: Registry,
        persist_registry: bool,
    ) -> Result<Self, String> {
        let path = crate::storage::absolute(path);
        let loaded = crate::project_bundle::load_any(&path)?;
        // bundle 加载会补 `.mtfl`；文档必须记录实际读取的文件，否则无后缀打开后，
        // 保存当前工程会被误判成覆盖另一个文件。旧 JSON 则保留原路径以维持迁移保护。
        let path = if loaded.legacy_json {
            path
        } else {
            crate::storage::with_extension(&path)
        };
        let mut document = Self::new(loaded.project, Some(path), registry);
        document.states = loaded.states;
        document.persist_registry = persist_registry;
        Ok(document)
    }

    #[cfg(test)]
    pub fn open_for_test(path: &Path) -> Result<Self, String> {
        Self::open_with_registry(path, Registry::default(), false)
    }

    pub fn empty() -> Self {
        let mut document = Self::new(
            Project::new(120.0, TimeSignature::new(4, 4), 64),
            None,
            Registry::load(),
        );
        document.persist_registry = true;
        document
    }

    pub fn new(project: Project, path: Option<PathBuf>, registry: Registry) -> Self {
        Self {
            session: Session::new(project),
            refs: EditorRefs::default(),
            path,
            registry,
            persist_registry: false,
            states: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn undo_for_test(&mut self) -> bool {
        self.session.undo(&mut self.refs).is_some()
    }

    #[cfg(test)]
    pub fn last_undo_label_for_test(&self) -> Option<&str> {
        self.session.last_undo_label()
    }

    #[cfg(test)]
    pub fn begin_busy_for_test(&mut self) {
        let refs = self.refs.clone();
        assert!(self.session.begin(&refs).is_some());
    }
}

impl Document for FileDocument {
    fn project(&self) -> &Project {
        self.session.project()
    }

    fn revision(&self) -> u64 {
        self.session.state()
    }

    fn is_dirty(&self) -> bool {
        self.session.is_dirty()
    }

    fn project_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn instruments(&self) -> Vec<RegisteredInstrument> {
        self.registry
            .entries
            .iter()
            .map(|entry| RegisteredInstrument {
                name: entry.name.clone(),
                path: entry.path.clone(),
                gain_db: entry.gain_db,
            })
            .collect()
    }

    fn ensure_writable(&self) -> Result<(), ApiError> {
        if self.session.is_open() {
            Err(ApiError::from(EditError::Busy))
        } else {
            Ok(())
        }
    }

    fn apply(
        &mut self,
        label: &str,
        operation: &mut dyn FnMut(&mut Project) -> Result<ChangeSet, ApiError>,
    ) -> Result<Commit<()>, ApiError> {
        self.session
            .apply_labelled(&mut self.refs, label, |project| {
                operation(project).map(|changes| ((), changes))
            })
    }

    fn save_project(
        &mut self,
        path: Option<&Path>,
        overwrite: bool,
        dry_run: bool,
    ) -> Result<ProjectSaveResult, ApiError> {
        self.ensure_writable()?;
        let requested = match path {
            Some(path) if path.as_os_str().is_empty() => {
                return Err(ApiError::invalid_field("path", "保存路径不能为空"));
            }
            Some(path) => path.to_path_buf(),
            None => self.path.clone().ok_or_else(|| {
                ApiError::invalid_field("path", "未命名工程必须提供 project_save.path")
            })?,
        };
        let target = crate::storage::absolute(&crate::storage::with_extension(&requested));
        if requested.file_name().is_none() {
            return Err(ApiError::invalid_field(
                "path",
                "保存路径必须包含文件名，不能是目录或盘符",
            ));
        }
        if target.is_dir() {
            return Err(ApiError::invalid_field(
                "path",
                format!("{} 是已存在的目录，不能作为工程文件写入", target.display()),
            ));
        }
        // 免 overwrite 只认“当前打开的同一个磁盘文件”。bundle 的 self.path 已在打开时
        // 规范化为实际读取的 .mtfl；旧格式（.motiflow/.arranger）仍保留原始路径，
        // 否则迁移保存会绕过对既有 .mtfl 的覆盖保护。
        let replacing_other_file = self.path.as_ref().is_none_or(|current| {
            !crate::api::queries::same_file_path(&crate::storage::absolute(current), &target)
        }) && target.exists();
        if replacing_other_file && !overwrite {
            let mut error = ApiError::invalid_field(
                "overwrite",
                "目标文件已经存在；另存到其他文件时默认不覆盖",
            );
            error.hint = Some("选择新路径，或核对后显式设置 overwrite:true".to_owned());
            return Err(error);
        }

        let mut snapshot = self.project().clone();
        snapshot.ensure_ids();
        snapshot.ensure_project_id();
        snapshot
            .validate()
            .map_err(|error| ApiError::internal(format!("保存前工程校验失败：{error}")))?;
        if dry_run {
            return Ok(ProjectSaveResult {
                path: target,
                bytes: None,
                verified: false,
            });
        }

        // 只保留仍然有效的 VST3 state：轨道必须还在，且仍挂着同一个插件。
        // 删轨或换插件后，旧 state 写进去就是孤儿数据，甚至把 A 的 state 错挂给 B。
        let states = valid_vst3_states(&snapshot, &self.states);
        crate::project_bundle::materialize_audio_assets(&mut snapshot, self.project_dir(), &target)
            .map_err(|error| ApiError::internal(format!("整理音频素材失败：{error}")))?;
        crate::project_bundle::save(&target, &snapshot, &states)
            .map_err(|error| ApiError::internal(format!("写入工程失败：{error}")))?;

        // 加载会按当前速度表刷新音频缓存；对预期快照做同样的确定性规范化后，
        // 再比较完整工程与全部 state，不能只凭 rename 成功就报告 verified。
        let loaded = crate::project_bundle::load_any(&target).map_err(|error| {
            ApiError::internal(format!("工程已写入，但保存后重读失败：{error}"))
        })?;
        let mut expected = snapshot.clone();
        expected.refresh_audio_lengths();
        expected.ensure_ids();
        expected.ensure_project_id();
        if loaded.project != expected {
            return Err(ApiError::internal(
                "工程已写入，但保存后重读内容不一致；请保留现场并检查文件",
            ));
        }
        if !same_states(&states, &loaded.states) {
            return Err(ApiError::internal(
                "工程已写入，但保存后重读的 VST3 state 不一致；请保留现场并检查文件",
            ));
        }
        let bytes = std::fs::metadata(&target)
            .map_err(|error| ApiError::internal(format!("读取已保存文件信息失败：{error}")))?
            .len();
        self.path = Some(target.clone());
        self.states = states;
        self.session.replace_paths_after_save(snapshot);
        self.session.mark_saved();
        Ok(ProjectSaveResult {
            path: target,
            bytes: Some(bytes),
            verified: true,
        })
    }

    fn open_project(&mut self, path: &Path, discard_changes: bool) -> Result<(), ApiError> {
        self.ensure_writable()?;
        if path.as_os_str().is_empty() {
            return Err(ApiError::invalid_field("path", "工程路径不能为空"));
        }
        if self.is_dirty() && !discard_changes {
            return Err(ApiError::project_unsaved());
        }
        // 只换工程内容，不换宿主身份：registry / persist_registry 必须保留——
        // 否则测试文档会读进真实用户登记表，后续 instrument_add 还会写穿它。
        // Session::reset 清空撤销栈并单调推进 rev，旧工程的 if_rev 永远不会
        // 撞上切换后的新 rev（整对象替换会重置回 1，那是引用碰撞）。
        let target = crate::storage::absolute(path);
        let loaded = crate::project_bundle::load_any(&target)
            .map_err(|error| ApiError::invalid_field("path", format!("打开工程失败：{error}")))?;
        let target = if loaded.legacy_json {
            target
        } else {
            crate::storage::with_extension(&target)
        };
        if !self.session.reset(loaded.project) {
            return Err(ApiError::busy());
        }
        self.path = Some(target);
        self.states = loaded.states;
        self.refs = EditorRefs::default();
        Ok(())
    }

    fn create_project(
        &mut self,
        project: Project,
        discard_changes: bool,
        dry_run: bool,
    ) -> Result<(), ApiError> {
        self.ensure_writable()?;
        if self.is_dirty() && !discard_changes {
            return Err(ApiError::project_unsaved());
        }
        // 预览只走能力和守卫，不碰文档身份：rev、路径、states、refs 一个都不许动，
        // 否则 dry-run 会悄悄把旧工程作废。
        if dry_run {
            return Ok(());
        }
        // 只换工程内容，不换宿主身份：registry / persist_registry 保留，否则测试
        // 文档会重新读进真实用户登记表、后续 instrument_add 还会写穿它。
        // Session::reset 清空撤销/重做并单调推进 rev，保存点回到「干净」；
        // 新工程没有文件路径，旧工程的 VST3 state 也必须一起丢掉。
        if !self.session.reset(project) {
            return Err(ApiError::busy());
        }
        self.path = None;
        self.states.clear();
        self.refs = EditorRefs::default();
        Ok(())
    }

    fn register_instrument(
        &mut self,
        path: &Path,
    ) -> Result<(RegisteredInstrument, bool), ApiError> {
        let path = crate::storage::absolute(path);
        // 先按平台语义判重（Windows 忽略大小写/分隔符），命中直接返回原条目。
        // Registry::insert 是精确路径判重，直接插会让同一文件出现两条目、两个 ID。
        if let Some(entry) = self
            .registry
            .entries
            .iter()
            .find(|entry| crate::api::queries::same_file_path(&entry.path, &path))
        {
            return Ok((
                RegisteredInstrument {
                    name: entry.name.clone(),
                    path: entry.path.clone(),
                    gain_db: entry.gain_db,
                },
                false,
            ));
        }
        self.registry.insert(&path);
        let entry = self
            .registry
            .entries
            .iter()
            .find(|entry| entry.path == path)
            .expect("insert 之后条目必须存在");
        let registered = RegisteredInstrument {
            name: entry.name.clone(),
            path: entry.path.clone(),
            gain_db: entry.gain_db,
        };
        if self.persist_registry
            && let Err(error) = self.registry.save()
        {
            // 落盘失败必须回滚内存条目，内存与磁盘不能各说各话。
            self.registry.entries.retain(|entry| entry.path != path);
            return Err(ApiError::internal(format!("音源登记表写入失败：{error}")));
        }
        Ok((registered, true))
    }
}

/// 只保留对当前快照仍然有效的 VST3 state：轨道必须还在，且仍挂着同一个插件。
/// 删轨或换插件后，旧 state 写进新工程就是孤儿数据，甚至把 A 的 state 错挂给 B。
fn valid_vst3_states(
    project: &Project,
    states: &[crate::project_bundle::StateBlob],
) -> Vec<crate::project_bundle::StateBlob> {
    states
        .iter()
        .filter(|state| {
            project.tracks.iter().any(|track| {
                track.uid == state.track_uid
                    && matches!(
                        &track.instrument,
                        motiflow_core::project::Instrument::Vst3 { plugin_path }
                            if crate::api::queries::same_file_path(plugin_path, &state.plugin_path)
                    )
            })
        })
        .cloned()
        .collect()
}

/// 按 (track_uid, plugin_path, bytes) 比较两份 state 集合，与写入顺序无关。
fn same_states(
    expected: &[crate::project_bundle::StateBlob],
    actual: &[crate::project_bundle::StateBlob],
) -> bool {
    if expected.len() != actual.len() {
        return false;
    }
    let mut expected: Vec<_> = expected.iter().collect();
    let mut actual: Vec<_> = actual.iter().collect();
    expected.sort_by_key(|state| state.track_uid);
    actual.sort_by_key(|state| state.track_uid);
    expected.iter().zip(actual.iter()).all(|(left, right)| {
        left.track_uid == right.track_uid
            && crate::api::queries::same_file_path(&left.plugin_path, &right.plugin_path)
            && left.bytes == right.bytes
    })
}

#[cfg(test)]
mod tests {
    use motiflow_core::project::TrackId;

    use super::same_states;
    use crate::project_bundle::StateBlob;

    fn state(track_uid: u64, plugin: &str, bytes: &[u8]) -> StateBlob {
        StateBlob {
            track_uid,
            track_id: TrackId(track_uid),
            plugin_path: plugin.into(),
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn state_reread_comparison_ignores_order_but_not_identity_or_bytes() {
        let expected = vec![state(1, "A.vst3", &[1]), state(2, "B.vst3", &[2])];
        let reordered = vec![state(2, "B.vst3", &[2]), state(1, "A.vst3", &[1])];
        assert!(same_states(&expected, &reordered));

        let wrong_bytes = vec![state(1, "A.vst3", &[1]), state(2, "B.vst3", &[9])];
        assert!(!same_states(&expected, &wrong_bytes));
        let wrong_plugin = vec![state(1, "A.vst3", &[1]), state(2, "C.vst3", &[2])];
        assert!(!same_states(&expected, &wrong_plugin));
        assert!(!same_states(&expected, &expected[..1]));
    }

    #[test]
    fn create_project_drops_the_path_and_plugin_states_but_keeps_the_registry() {
        use std::sync::atomic::{AtomicU64, Ordering};

        use motiflow_core::project::{Instrument, Project, Track};
        use motiflow_core::time::{Tick, TimeSignature};

        use super::{Document, FileDocument};
        use crate::storage::Registry;

        static NEXT: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "motiflow-document-create-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");

        let mut old = Project::new(120.0, TimeSignature::new(4, 4), 4);
        let mut track = Track::new(
            TrackId(1),
            "Vln",
            Instrument::Vst3 {
                plugin_path: dir.join("Strings.vst3"),
            },
        );
        track.clips.push(motiflow_core::project::Clip::new(
            motiflow_core::project::ClipId(1),
            "Old clip",
            Tick::ZERO,
            Tick(3840),
        ));
        old.tracks.push(track);
        old.key = "A 小调".to_owned();
        old.ensure_ids();
        old.ensure_project_id();
        let old_project_id = old.project_id.clone();
        let old_path = dir.join("old.mtfl");
        crate::project_bundle::save(&old_path, &old, &[]).expect("写旧工程");

        let mut registry = Registry::default();
        assert!(registry.insert(&dir.join("Strings.sfz")));
        let mut document =
            FileDocument::open_with_registry(&old_path, registry, false).expect("打开旧工程");
        assert!(document.project_path().is_some());
        assert!(!document.is_dirty());
        // 伪造一份旧工程的 VST3 state：create 之后必须清空，否则下一次保存会把
        // 孤儿 state 写进新工程。
        document.states.push(state(1, "./Strings.vst3", &[1, 2, 3]));
        let rev_before = document.revision();

        let mut new_project = Project::new(34.0, TimeSignature::new(4, 4), 24);
        new_project.key = "D 大调".to_owned();
        document
            .create_project(new_project.clone(), false, false)
            .expect("新建工程");

        assert_eq!(document.project_path(), None, "不能沿用旧工程路径");
        assert!(document.states.is_empty(), "旧工程 state 不能跟过来");
        assert!(document.revision() > rev_before, "reset 必须单调推进 rev");
        assert!(!document.is_dirty(), "新工程是干净保存点");
        assert_eq!(document.project(), &new_project, "旧工程内容不能泄露");
        assert!(document.project().project_id.is_empty());
        assert_ne!(document.project().project_id, old_project_id);
        assert_eq!(document.instruments().len(), 1, "registry 身份不能重建");
        assert_eq!(
            document.instruments()[0].path,
            crate::storage::absolute(&dir.join("Strings.sfz"))
        );

        // 真存一次：新工程、零 state、新身份。
        let saved = document
            .save_project(Some(&dir.join("new.mtfl")), true, false)
            .expect("保存新工程");
        assert!(saved.verified);
        let loaded = crate::project_bundle::load_any(&saved.path).expect("重读新工程");
        assert!(loaded.states.is_empty());
        assert!(loaded.project.tracks.is_empty());
        assert_eq!(loaded.project.key, "D 大调");
        assert_eq!(loaded.project.length, Tick(24 * 3840));
        assert_ne!(loaded.project.project_id, old_project_id);
        assert_eq!(document.project_path(), Some(saved.path.as_path()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `dry_run` 只走能力/守卫检查：预览不能 reset Session、不能清路径/states/refs，
    /// 也不能推进 rev——否则「什么都不做」的预览会把旧工程作废。
    #[test]
    fn create_project_dry_run_checks_guards_without_touching_the_document() {
        use std::sync::atomic::{AtomicU64, Ordering};

        use motiflow_core::project::{Instrument, Project, Track};
        use motiflow_core::time::TimeSignature;

        use super::{Document, FileDocument};
        use crate::edit::ChangeSet;
        use crate::refs::EditorRefs;
        use crate::storage::Registry;

        static NEXT: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "motiflow-document-create-dry-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");

        let mut old = Project::new(120.0, TimeSignature::new(4, 4), 4);
        old.tracks
            .push(Track::new(TrackId(1), "Vln", Instrument::Unloaded));
        old.ensure_ids();
        old.ensure_project_id();
        let old_path = dir.join("old.mtfl");
        crate::project_bundle::save(&old_path, &old, &[]).expect("写旧工程");

        let mut document = FileDocument::open_with_registry(&old_path, Registry::default(), false)
            .expect("打开旧工程");
        // 把身份类状态都设成非默认值：dry-run 之后必须逐项保持不变。
        document.states.push(state(1, "./Strings.vst3", &[1, 2, 3]));
        document.refs = EditorRefs::with_editor_clip(None);
        document.refs.selected_track = Some(TrackId(1));

        let project_before = document.project().clone();
        let path_before = document.project_path().map(std::path::Path::to_path_buf);
        // StateBlob 没有 PartialEq：按身份+字节取签名，断言「一个都没被清掉」。
        fn state_signature(document: &FileDocument) -> Vec<(u64, std::path::PathBuf, Vec<u8>)> {
            document
                .states
                .iter()
                .map(|state| {
                    (
                        state.track_uid,
                        state.plugin_path.clone(),
                        state.bytes.clone(),
                    )
                })
                .collect()
        }
        let states_before = state_signature(&document);
        let refs_before = document.refs.clone();
        let rev_before = document.revision();
        assert!(!document.is_dirty());

        let preview = Project::new(34.0, TimeSignature::new(3, 4), 24);
        document
            .create_project(preview.clone(), false, true)
            .expect("干净文档的 dry-run 只做守卫检查");
        assert_eq!(document.project(), &project_before, "dry-run 不换工程内容");
        assert_eq!(document.project_path(), path_before.as_deref(), "不丢路径");
        assert_eq!(state_signature(&document), states_before, "不丢 VST3 state");
        assert_eq!(document.refs, refs_before, "不重置编辑目标");
        assert_eq!(
            document.revision(),
            rev_before,
            "不 reset Session / 不推进 rev"
        );
        assert!(!document.is_dirty());

        // 脏文档 + 未授权丢弃：dry-run 与正式执行共用同一套 guard，必须同样拒绝。
        document
            .apply("测试写入", &mut |project| {
                project.key = "A 小调".to_owned();
                Ok(ChangeSet {
                    key: true,
                    ..Default::default()
                })
            })
            .expect("制造未保存修改");
        assert!(document.is_dirty());
        let dirty_project = document.project().clone();
        let dirty_rev = document.revision();
        let refused = document
            .create_project(preview.clone(), false, true)
            .unwrap_err();
        assert_eq!(refused.code, "project.unsaved");
        assert_eq!(refused.field.as_deref(), Some("discard_changes"));
        assert_eq!(document.project(), &dirty_project, "被拒的预览不改工程");
        assert_eq!(document.revision(), dirty_rev, "被拒的预览不推进 rev");

        document
            .create_project(preview.clone(), true, true)
            .expect("显式丢弃未保存修改后，dry-run 通过");
        assert_eq!(document.project(), &dirty_project, "dry-run 仍不改工程");
        assert_eq!(document.project_path(), path_before.as_deref());
        assert_eq!(state_signature(&document), states_before);
        assert_eq!(document.refs, refs_before);
        assert_eq!(document.revision(), dirty_rev);
        assert!(document.is_dirty(), "dry-run 不改变保存点状态");

        // busy 守卫同样不能被 dry-run 绕过。
        document.begin_busy_for_test();
        assert_eq!(
            document
                .create_project(preview, true, true)
                .unwrap_err()
                .code,
            "busy"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
