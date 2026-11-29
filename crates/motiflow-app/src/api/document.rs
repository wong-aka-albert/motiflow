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
}
