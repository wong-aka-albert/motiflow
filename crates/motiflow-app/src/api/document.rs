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
    /// 独立进程没有实时插件宿主；打开时读到的 state 必须在下次保存原样保留。
    states: Vec<crate::project_bundle::StateBlob>,
}

impl FileDocument {
    pub fn open(path: &Path) -> Result<Self, String> {
        let path = crate::storage::absolute(path);
        let loaded = crate::project_bundle::load_any(&path)?;
        let mut document = Self::new(loaded.project, Some(path), Registry::load());
        document.states = loaded.states;
        Ok(document)
    }

    pub fn empty() -> Self {
        Self::new(
            Project::new(120.0, TimeSignature::new(4, 4), 64),
            None,
            Registry::load(),
        )
    }

    pub fn new(project: Project, path: Option<PathBuf>, registry: Registry) -> Self {
        Self {
            session: Session::new(project),
            refs: EditorRefs::default(),
            path,
            registry,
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
        let current = self
            .path
            .as_ref()
            .map(|path| crate::storage::absolute(&crate::storage::with_extension(path)));
        let replacing_other_file = current.as_ref() != Some(&target) && target.exists();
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

        crate::project_bundle::materialize_audio_assets(&mut snapshot, self.project_dir(), &target)
            .map_err(|error| ApiError::internal(format!("整理音频素材失败：{error}")))?;
        crate::project_bundle::save(&target, &snapshot, &self.states)
            .map_err(|error| ApiError::internal(format!("写入工程失败：{error}")))?;

        // 加载会按当前速度表刷新音频缓存；对预期快照做同样的确定性规范化后，
        // 再比较完整工程，不能只凭 rename 成功就报告 verified。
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
        let bytes = std::fs::metadata(&target)
            .map_err(|error| ApiError::internal(format!("读取已保存文件信息失败：{error}")))?
            .len();
        self.path = Some(target.clone());
        self.session.replace_paths_after_save(snapshot);
        self.session.mark_saved();
        Ok(ProjectSaveResult {
            path: target,
            bytes: Some(bytes),
            verified: true,
        })
    }
}
