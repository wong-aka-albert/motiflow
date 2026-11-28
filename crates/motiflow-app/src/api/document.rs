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

/// 独立 stdio 进程拥有的文档。查询与写入共享同一个 Session；没有音频宿主，
/// 因此写入只改变内存工程，显式 project_save 在后续 P1 切片开放。
pub struct FileDocument {
    session: Session,
    #[allow(dead_code)]
    refs: EditorRefs,
    path: Option<PathBuf>,
    registry: Registry,
}

impl FileDocument {
    pub fn open(path: &Path) -> Result<Self, String> {
        let path = crate::storage::absolute(path);
        let loaded = crate::project_bundle::load_any(&path)?;
        Ok(Self::new(loaded.project, Some(path), Registry::load()))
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
}
