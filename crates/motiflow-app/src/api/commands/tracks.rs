use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use motiflow_core::project::Project;

use crate::api::WriteExecution;
use crate::api::commands::clips::command_label;
use crate::api::document::Document;
use crate::api::dto::{MutationReport, UndoView};
use crate::api::error::ApiError;
use crate::api::queries::{parse_track_id, track_id};
use crate::edit::{self, ChangeSet};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackReorderRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub track_id: String,
    /// 重排完成后的零基轨道位置；身份始终由 track_id 指定。
    pub to_index: usize,
    pub if_rev: u64,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackReorderView {
    pub track_id: String,
    pub from_index: usize,
    pub to_index: usize,
    pub track_order: Vec<String>,
    pub dry_run: bool,
    pub would_change: bool,
}

pub fn track_reorder(
    document: &mut dyn Document,
    request: TrackReorderRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request.if_rev != document.revision() {
        return Err(ApiError::stale_revision(document.revision()));
    }
    let label = command_label(request.label.as_deref(), "AI: 重排轨道")?;
    let dry_run = request.dry_run;
    let uid = parse_track_id(&request.track_id).map_err(|mut error| {
        error.field = Some("track_id".to_owned());
        error
    })?;
    let mut result = None;

    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        let Some(track) = project.tracks.iter().find(|track| track.uid == uid) else {
            let mut error = ApiError::missing_track(&request.track_id);
            error.field = Some("track_id".to_owned());
            return Err(error);
        };
        let id = track.id;
        let from_index = project.track_index(id).expect("刚按稳定 uid 找到轨道");
        if request.to_index >= project.tracks.len() {
            return Err(ApiError::invalid_field(
                "to_index",
                format!(
                    "目标位置 {} 超出当前轨道数 {}；有效范围为 0..{}",
                    request.to_index,
                    project.tracks.len(),
                    project.tracks.len().saturating_sub(1)
                ),
            ));
        }
        let changes = edit::tracks::move_track(project, id, request.to_index)?;
        result = Some((from_index, request.to_index));
        Ok(changes)
    };

    let (project, would_change, changed, undo) = if dry_run {
        let before = document.project().clone();
        let mut work = before.clone();
        operation(&mut work)?;
        let would_change = work != before;
        (
            work,
            would_change,
            false,
            UndoView {
                layers: 0,
                label: None,
            },
        )
    } else {
        let commit = document.apply(&label, &mut operation)?;
        let undo = UndoView {
            layers: usize::from(commit.changed),
            label: commit.changed.then_some(label),
        };
        (
            document.project().clone(),
            commit.changed,
            commit.changed,
            undo,
        )
    };
    let (from_index, to_index) = result.expect("成功的 track_reorder 必须返回位置");
    let data = serde_json::to_value(TrackReorderView {
        track_id: request.track_id,
        from_index,
        to_index,
        track_order: project.tracks.iter().map(track_id).collect(),
        dry_run,
        would_change,
    })
    .map_err(|error| ApiError::internal(format!("序列化轨道重排结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        changed,
        dry_run,
        report: MutationReport::default(),
        undo,
        warnings: Vec::new(),
    })
}
