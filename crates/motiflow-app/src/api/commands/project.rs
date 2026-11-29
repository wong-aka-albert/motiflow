use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::api::WriteExecution;
use crate::api::document::Document;
use crate::api::dto::{MutationReport, UndoView};
use crate::api::error::ApiError;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectSaveRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    /// 省略时保存到当前工程路径；未命名工程必须提供。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// 只保护“另存为已有文件”；保存当前工程本身就是显式覆盖当前保存点。
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectSaveView {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    pub saved: bool,
    pub verified: bool,
    pub dry_run: bool,
    pub would_write: bool,
}

pub fn project_save(
    document: &mut dyn Document,
    request: ProjectSaveRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request
        .path
        .as_deref()
        .is_some_and(|path| path.trim().is_empty())
    {
        return Err(ApiError::invalid_field("path", "保存路径不能为空"));
    }
    let dry_run = request.dry_run;
    let saved = document.save_project(
        request.path.as_deref().map(Path::new),
        request.overwrite,
        dry_run,
    )?;
    let data = serde_json::to_value(ProjectSaveView {
        path: saved.path.to_string_lossy().into_owned(),
        bytes: saved.bytes,
        saved: !dry_run,
        verified: saved.verified,
        dry_run,
        would_write: true,
    })
    .map_err(|error| ApiError::internal(format!("序列化保存结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        // 保存是文件副作用，不是 score 变更；rev 与 undo 均保持不变。
        changed: false,
        dry_run,
        report: MutationReport::default(),
        undo: UndoView {
            layers: 0,
            label: None,
        },
        warnings: Vec::new(),
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectOpenRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    /// 要切换到的工程文件路径（.mtfl；建议绝对路径）。
    pub path: String,
    /// 当前工程有未保存修改时，显式 true 才允许放弃它们。
    #[serde(default)]
    pub discard_changes: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectOpenView {
    pub path: String,
    pub name: String,
    pub discarded_changes: bool,
}

pub fn project_open(
    document: &mut dyn Document,
    request: ProjectOpenRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request.path.trim().is_empty() {
        return Err(ApiError::invalid_field("path", "工程路径不能为空"));
    }
    let discarded_changes = document.is_dirty();
    document.open_project(Path::new(&request.path), request.discard_changes)?;
    let data = serde_json::to_value(ProjectOpenView {
        path: document
            .project_path()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
        name: document.project_name(),
        discarded_changes,
    })
    .map_err(|error| ApiError::internal(format!("序列化打开结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        // 切换的是文档身份，不是 score 变更；rev 已由 Session::reset 单调推进。
        changed: false,
        dry_run: false,
        report: MutationReport::default(),
        undo: UndoView {
            layers: 0,
            label: None,
        },
        warnings: Vec::new(),
    })
}
