//! 文件与 GUI 文档的适配边界。
//!
//! Agent API 只依赖这个同步接口，不知道 MCP runtime、UI 或音频设备存在。

use std::path::{Path, PathBuf};

use motiflow_core::project::Project;
use motiflow_core::time::TimeSignature;

use crate::refs::EditorRefs;
use crate::session::Session;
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

/// 独立 stdio 进程拥有的文档。P0 只读；后续写命令仍须通过同一个 Session。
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
}
