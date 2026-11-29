use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use motiflow_core::project::{Instrument, Project, Track};

use crate::api::WriteExecution;
use crate::api::commands::clips::command_label;
use crate::api::document::Document;
use crate::api::dto::{MutationReport, UndoView};
use crate::api::error::ApiError;
use crate::api::queries::{instrument_id, parse_track_id, track_id};
use crate::edit::{self, ChangeSet};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackKindInput {
    #[default]
    Midi,
    Audio,
}

impl TrackKindInput {
    fn as_str(self) -> &'static str {
        match self {
            Self::Midi => "midi",
            Self::Audio => "audio",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackAddRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub name: String,
    /// midi（默认，可挂 instrument_id）或 audio（采样片段轨，不挂音源）。
    #[serde(default)]
    pub kind: TrackKindInput,
    /// 只能取 instruments_list 返回的 instrument_id；省略则轨道暂不发声。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_rev: Option<u64>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackAddView {
    pub track_id: String,
    pub name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instrument_id: Option<String>,
    pub track_count: usize,
    pub dry_run: bool,
    pub would_change: bool,
}

pub(crate) fn track_add(
    document: &mut dyn Document,
    request: TrackAddRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request.name.trim().is_empty() {
        return Err(ApiError::invalid_field("name", "轨道名不能为空"));
    }
    if let Some(expected) = request.if_rev
        && expected != document.revision()
    {
        return Err(ApiError::stale_revision(document.revision()));
    }
    let kind = request.kind;
    // 音源解析在提交前完成：未知 ID 直接拒绝，不进入 dry-run/apply 分支。
    let instrument = match (kind, request.instrument_id.as_deref()) {
        (TrackKindInput::Audio, Some(_)) => {
            return Err(ApiError::invalid_field(
                "instrument_id",
                "音频轨不挂音源；请省略 instrument_id 或改用 midi 轨",
            ));
        }
        (_, None) => Instrument::Unloaded,
        (TrackKindInput::Midi, Some(id)) => resolve_instrument(document, id)?,
    };
    let label = command_label(request.label.as_deref(), "AI: 新建轨道")?;
    let dry_run = request.dry_run;
    let name = request.name.clone();
    let instrument_id = request.instrument_id.clone();
    let mut result = None;

    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        let id = edit::tracks::next_track_id(project);
        let mut track = match kind {
            TrackKindInput::Midi => Track::new(id, name.clone(), instrument.clone()),
            TrackKindInput::Audio => Track::new_audio(id, name.clone()),
        };
        track.volume = match kind {
            TrackKindInput::Midi => 0.75,
            TrackKindInput::Audio => 1.0,
        };
        let (added, changes) = edit::tracks::add_track(project, track)?;
        let uid = project.track(added).expect("刚添加的轨道必须存在").uid;
        result = Some(uid);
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
    let uid = result.expect("成功的 track_add 必须返回稳定 uid");
    let data = serde_json::to_value(TrackAddView {
        track_id: format!("t{uid}"),
        name,
        kind: kind.as_str().to_owned(),
        instrument_id,
        track_count: project.tracks.len(),
        dry_run,
        would_change,
    })
    .map_err(|error| ApiError::internal(format!("序列化新建轨道结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        changed,
        dry_run,
        report: MutationReport::default(),
        undo,
        warnings: Vec::new(),
    })
}

/// instrument_id 是本机登记表的指纹，不是文件路径；未登记的 ID 一律拒绝。
fn resolve_instrument(document: &dyn Document, id: &str) -> Result<Instrument, ApiError> {
    let entry = document
        .instruments()
        .into_iter()
        .find(|entry| instrument_id(&entry.path) == id)
        .ok_or_else(|| {
            let mut error =
                ApiError::invalid_field("instrument_id", format!("音源 `{id}` 不在本机登记表里"));
            error.hint = Some("用 instruments_list 获取有效 instrument_id".to_owned());
            error
        })?;
    Ok(if crate::storage::is_vst3_path(&entry.path) {
        Instrument::Vst3 {
            plugin_path: entry.path,
        }
    } else {
        Instrument::Sfizz {
            sfz_path: entry.path,
        }
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub track_id: String,
    /// 以下字段都是可选的，至少提供一个；一次命令合并成一层撤销。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solo: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armed: Option<bool>,
    /// 0.0..=1.0，越界拒绝而不是夹取。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    /// -1.0（左）..=1.0（右）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pan: Option<f64>,
    /// 0xRRGGBB。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_rev: Option<u64>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackUpdateView {
    pub track_id: String,
    pub updated: Vec<String>,
    pub dry_run: bool,
    pub would_change: bool,
}

pub(crate) fn track_update(
    document: &mut dyn Document,
    request: TrackUpdateRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request
        .name
        .as_deref()
        .is_some_and(|name| name.trim().is_empty())
    {
        return Err(ApiError::invalid_field("name", "轨道名不能为空"));
    }
    if let Some(color) = request.color
        && color > 0x00FF_FFFF
    {
        return Err(ApiError::invalid_field(
            "color",
            "颜色必须是 0xRRGGBB（0..=0xFFFFFF）",
        ));
    }
    if let Some(expected) = request.if_rev
        && expected != document.revision()
    {
        return Err(ApiError::stale_revision(document.revision()));
    }
    if request.name.is_none()
        && request.muted.is_none()
        && request.solo.is_none()
        && request.armed.is_none()
        && request.volume.is_none()
        && request.pan.is_none()
        && request.color.is_none()
        && request.instrument_id.is_none()
    {
        return Err(ApiError::invalid_arg(
            "track_update 至少需要一个修改字段：name/muted/solo/armed/volume/pan/color/instrument_id",
        ));
    }
    let instrument = request
        .instrument_id
        .as_deref()
        .map(|id| resolve_instrument(document, id))
        .transpose()?;
    let label = command_label(request.label.as_deref(), "AI: 更新轨道")?;
    let dry_run = request.dry_run;
    let uid = parse_track_id(&request.track_id).map_err(|mut error| {
        error.field = Some("track_id".to_owned());
        error
    })?;
    let mut updated = Vec::new();

    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        updated.clear();
        let Some(track) = project.tracks.iter().find(|track| track.uid == uid) else {
            let mut error = ApiError::missing_track(&request.track_id);
            error.field = Some("track_id".to_owned());
            return Err(error);
        };
        let id = track.id;
        let kind = track.kind;
        let mut merged = ChangeSet::default();
        // updated 只报真正发生变化的字段：setter 返回空 ChangeSet = no-op。
        if let Some(name) = request.name.as_deref() {
            let changes = edit::tracks::rename_track(project, id, name)?;
            if !changes.is_empty() {
                updated.push("name".to_owned());
            }
            merged.merge(changes);
        }
        if let Some(muted) = request.muted {
            let changes = edit::tracks::set_muted(project, id, muted)?;
            if !changes.is_empty() {
                updated.push("muted".to_owned());
            }
            merged.merge(changes);
        }
        if let Some(solo) = request.solo {
            let changes = edit::tracks::set_solo(project, id, solo)?;
            if !changes.is_empty() {
                updated.push("solo".to_owned());
            }
            merged.merge(changes);
        }
        if let Some(armed) = request.armed {
            let changes = edit::tracks::set_armed(project, id, armed)?;
            if !changes.is_empty() {
                updated.push("armed".to_owned());
            }
            merged.merge(changes);
        }
        if let Some(volume) = request.volume {
            let changes = edit::tracks::set_volume(project, id, volume as f32)?;
            if !changes.is_empty() {
                updated.push("volume".to_owned());
            }
            merged.merge(changes);
        }
        if let Some(pan) = request.pan {
            let changes = edit::tracks::set_pan(project, id, pan as f32)?;
            if !changes.is_empty() {
                updated.push("pan".to_owned());
            }
            merged.merge(changes);
        }
        if let Some(color) = request.color {
            let changes = edit::tracks::set_track_color(project, id, color)?;
            if !changes.is_empty() {
                updated.push("color".to_owned());
            }
            merged.merge(changes);
        }
        if let Some(instrument) = instrument.clone() {
            // 音频轨挂音源：用稳定外部 track_id 报错，不把内部 TrackId 漏进文案。
            if kind == motiflow_core::project::TrackKind::Audio {
                return Err(ApiError::invalid_field(
                    "instrument_id",
                    format!("轨道 {} 是音频轨，不挂音源", request.track_id),
                ));
            }
            let changes = edit::tracks::set_instrument(project, id, instrument)?;
            if !changes.is_empty() {
                updated.push("instrument_id".to_owned());
            }
            merged.merge(changes);
        }
        Ok(merged)
    };

    let (would_change, changed, undo) = if dry_run {
        let before = document.project().clone();
        let mut work = before.clone();
        operation(&mut work)?;
        (
            work != before,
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
        (commit.changed, commit.changed, undo)
    };
    let data = serde_json::to_value(TrackUpdateView {
        track_id: request.track_id,
        updated,
        dry_run,
        would_change,
    })
    .map_err(|error| ApiError::internal(format!("序列化轨道更新结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        changed,
        dry_run,
        report: MutationReport::default(),
        undo,
        warnings: Vec::new(),
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackDeleteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub track_id: String,
    /// 删除是破坏性操作：必须带当前结构 rev。
    pub if_rev: u64,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackDeleteView {
    pub track_id: String,
    pub removed_clips: usize,
    pub dry_run: bool,
    pub would_change: bool,
}

pub(crate) fn track_delete(
    document: &mut dyn Document,
    request: TrackDeleteRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request.if_rev != document.revision() {
        return Err(ApiError::stale_revision(document.revision()));
    }
    let label = command_label(request.label.as_deref(), "AI: 删除轨道")?;
    let dry_run = request.dry_run;
    let uid = parse_track_id(&request.track_id).map_err(|mut error| {
        error.field = Some("track_id".to_owned());
        error
    })?;
    let mut removed = (0usize, 0usize);

    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        let Some(track) = project.tracks.iter().find(|track| track.uid == uid) else {
            let mut error = ApiError::missing_track(&request.track_id);
            error.field = Some("track_id".to_owned());
            return Err(error);
        };
        let id = track.id;
        removed = (
            track.clips.len(),
            track.clips.iter().map(|clip| clip.notes.len()).sum(),
        );
        Ok(edit::tracks::delete_track(project, id)?)
    };

    let (would_change, changed, undo) = if dry_run {
        let mut work = document.project().clone();
        operation(&mut work)?;
        (
            true,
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
        (commit.changed, commit.changed, undo)
    };
    let data = serde_json::to_value(TrackDeleteView {
        track_id: request.track_id,
        removed_clips: removed.0,
        dry_run,
        would_change,
    })
    .map_err(|error| ApiError::internal(format!("序列化删除轨道结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        changed,
        dry_run,
        report: MutationReport {
            removed: crate::api::dto::ChangeCounts {
                clips: removed.0,
                notes: removed.1,
            },
            ..Default::default()
        },
        undo,
        warnings: Vec::new(),
    })
}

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

pub(crate) fn track_reorder(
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
                    "目标位置 {} 超出当前轨道数 {}；有效范围为 0..={}",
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
