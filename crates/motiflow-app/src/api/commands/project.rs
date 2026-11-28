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
