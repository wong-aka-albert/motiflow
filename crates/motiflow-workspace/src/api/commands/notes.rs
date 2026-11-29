use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use motiflow_core::project::{Clip, ClipId, ClipRef, Project};
use motiflow_core::time::Tick;

use crate::api::WriteExecution;
use crate::api::coordinates::{parse_clip_offset, parse_pitch_text, uses_bar_coordinates};
use crate::api::document::Document;
use crate::api::dto::{MutationReport, UndoView, WriteWarning};
use crate::api::error::ApiError;
use crate::api::queries::{clip_id, find_clip, parse_clip_id, track_id};
use crate::api::revision::{clip_revisions, note_ref, parse_note_ref};
use crate::edit::{self, ChangeSet};

use super::clips::{
    DurationInput, NoteInput, PitchInput, check_note_limit, clip_range, command_label,
    convert_notes, ensure_meter, parse_duration,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotesAddRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub clip_id: String,
    pub if_content_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_placement_rev: Option<u64>,
    pub notes: Vec<NoteInput>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotesUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub clip_id: String,
    pub if_content_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_placement_rev: Option<u64>,
    pub selection: NoteSelection,
    pub set: NoteSetInput,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotesDeleteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub clip_id: String,
    pub if_content_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_placement_rev: Option<u64>,
    pub selection: NoteSelection,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// selection 使用 serde 默认的 externally-tagged 表示，线上正好是
/// {"all":{}}、{"refs":[...]} 或 {"filter":{...}}，三种天然互斥。
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoteSelection {
    All(SelectionAll),
    Refs(Vec<String>),
    Filter(NoteFilter),
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SelectionAll {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoteFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<PositionInputAlias>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<PositionInputAlias>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitches: Option<Vec<PitchInput>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch_range: Option<(PitchInput, PitchInput)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity_min: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity_max: Option<u8>,
}

// 让过滤器 schema 与公共 PositionInput 完全一致，不在此处复制坐标 DTO。
use crate::api::dto::PositionInput as PositionInputAlias;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoteSetInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<PositionInputAlias>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pitch: Option<PitchInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<DurationInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub velocity: Option<u8>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct NotesMutationView {
    pub clip_id: String,
    pub content_rev: u64,
    pub placement_rev: u64,
    pub note_count: usize,
    pub matched: usize,
    /// dry-run 会产生新内容时不发放预览 refs；真实/no-op 文档才返回可用 refs。
    pub note_refs: Option<Vec<String>>,
    pub dry_run: bool,
    pub would_change: bool,
}

struct CommonNotesRequest {
    clip_id: String,
    if_content_rev: u64,
    if_placement_rev: Option<u64>,
    dry_run: bool,
    label: Option<String>,
}

enum NotesAction {
    Add(Vec<NoteInput>),
    Update {
        selection: NoteSelection,
        set: NoteSetInput,
    },
    Delete(NoteSelection),
}

impl NotesAction {
    fn uses_bars(&self) -> bool {
        match self {
            Self::Add(notes) => notes.iter().any(|note| uses_bar_coordinates(&note.offset)),
            Self::Update { selection, set } => {
                selection_uses_bars(selection)
                    || set.offset.as_ref().is_some_and(uses_bar_coordinates)
            }
            Self::Delete(selection) => selection_uses_bars(selection),
        }
    }

    fn validate(&self) -> Result<(), ApiError> {
        match self {
            Self::Add(notes) => check_note_limit(notes.len()),
            Self::Update { set, .. }
                if set.offset.is_none()
                    && set.pitch.is_none()
                    && set.duration.is_none()
                    && set.velocity.is_none() =>
            {
                Err(ApiError::invalid_field(
                    "set",
                    "set 至少包含 offset/pitch/duration/velocity 之一",
                ))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Default)]
struct NoteOutcome {
    indices: Vec<usize>,
    matched: usize,
    added: usize,
    updated: usize,
    removed: usize,
    selection_empty: bool,
}

pub(crate) fn notes_add(
    document: &mut dyn Document,
    request: NotesAddRequest,
) -> Result<WriteExecution, ApiError> {
    execute_notes(
        document,
        CommonNotesRequest {
            clip_id: request.clip_id,
            if_content_rev: request.if_content_rev,
            if_placement_rev: request.if_placement_rev,
            dry_run: request.dry_run,
            label: request.label,
        },
        NotesAction::Add(request.notes),
        "AI: 添加音符",
    )
}

pub(crate) fn notes_update(
    document: &mut dyn Document,
    request: NotesUpdateRequest,
) -> Result<WriteExecution, ApiError> {
    execute_notes(
        document,
        CommonNotesRequest {
            clip_id: request.clip_id,
            if_content_rev: request.if_content_rev,
            if_placement_rev: request.if_placement_rev,
            dry_run: request.dry_run,
            label: request.label,
        },
        NotesAction::Update {
            selection: request.selection,
            set: request.set,
        },
        "AI: 更新音符",
    )
}

pub(crate) fn notes_delete(
    document: &mut dyn Document,
    request: NotesDeleteRequest,
) -> Result<WriteExecution, ApiError> {
    execute_notes(
        document,
        CommonNotesRequest {
            clip_id: request.clip_id,
            if_content_rev: request.if_content_rev,
            if_placement_rev: request.if_placement_rev,
            dry_run: request.dry_run,
            label: request.label,
        },
        NotesAction::Delete(request.selection),
        "AI: 删除音符",
    )
}

fn execute_notes(
    document: &mut dyn Document,
    common: CommonNotesRequest,
    action: NotesAction,
    fallback_label: &str,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    ensure_meter(document.project())?;
    action.validate()?;
    if action.uses_bars() && common.if_placement_rev.is_none() {
        let mut error = ApiError::invalid_field(
            "if_placement_rev",
            "使用 bar.beat.tick 读取选择集或写入音符时必须提供 placement_rev",
        );
        error.hint = Some("先调用 clip_get；纯 {tick} 或 beat:tick 不需要此字段".to_owned());
        return Err(error);
    }
    let id = parse_clip_id(&common.clip_id)?;
    let label = command_label(common.label.as_deref(), fallback_label)?;
    let dry_run = common.dry_run;
    let mut outcome = None;

    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        let Some((track, clip)) = find_clip(project, id) else {
            return Err(ApiError::missing_clip(&common.clip_id));
        };
        let at = ClipRef {
            track: track.id,
            clip: clip.id,
        };
        let revisions = clip_revisions(project, clip);
        if revisions.content != common.if_content_rev {
            return Err(ApiError::stale_content_revision(
                &common.clip_id,
                revisions.content,
            ));
        }
        if let Some(expected) = common.if_placement_rev
            && expected != revisions.placement
        {
            return Err(ApiError::stale_placement_revision(
                &common.clip_id,
                revisions.placement,
            ));
        }
        if clip.audio.is_some() {
            return Err(ApiError::clip_kind_mismatch(
                Some(track_id(track)),
                Some(common.clip_id.clone()),
                "音频片段不能写 MIDI notes",
            ));
        }

        let result = match &action {
            NotesAction::Add(inputs) => {
                let total = clip
                    .notes
                    .len()
                    .checked_add(inputs.len())
                    .ok_or_else(|| ApiError::too_large("片段音符总数超出可表示范围"))?;
                check_note_limit(total)?;
                let notes = convert_notes(project, at, inputs)?;
                let (range, changes) = edit::notes::insert_notes(project, at, &notes)?;
                let matched = inputs.len();
                (
                    NoteOutcome {
                        indices: range.collect(),
                        matched,
                        added: matched,
                        ..Default::default()
                    },
                    changes,
                )
            }
            NotesAction::Update { selection, set } => {
                let targets = resolve_selection(project, clip, &common.clip_id, selection)?;
                let update = parse_note_set(project, clip, set)?;
                validate_note_update(clip, &common.clip_id, &targets, &update)?;
                let selection_empty = targets.is_empty();
                let matched = targets.len();
                let (updated, changes) = edit::notes::update_notes(project, at, &targets, update)?;
                (
                    NoteOutcome {
                        indices: targets,
                        matched,
                        updated,
                        selection_empty,
                        ..Default::default()
                    },
                    changes,
                )
            }
            NotesAction::Delete(selection) => {
                let targets = resolve_selection(project, clip, &common.clip_id, selection)?;
                let selection_empty = targets.is_empty();
                let matched = targets.len();
                let (removed, changes) = edit::notes::delete_notes(project, at, &targets)?;
                (
                    NoteOutcome {
                        matched,
                        removed,
                        selection_empty,
                        ..Default::default()
                    },
                    changes,
                )
            }
        };
        outcome = Some(result.0);
        Ok(result.1)
    };

    if dry_run {
        let before = document.project().clone();
        let mut work = before.clone();
        operation(&mut work)?;
        notes_execution(
            &work,
            &before,
            id,
            outcome.expect("成功的音符命令必须返回结果"),
            NoteMutationState {
                dry_run: true,
                would_change: work != before,
                changed: false,
            },
        )
    } else {
        let commit = document.apply(&label, &mut operation)?;
        notes_execution(
            document.project(),
            document.project(),
            id,
            outcome.expect("成功的音符命令必须返回结果"),
            NoteMutationState {
                dry_run: false,
                would_change: commit.changed,
                changed: commit.changed,
            },
        )
        .map(|mut execution| {
            execution.undo = UndoView {
                layers: usize::from(commit.changed),
                label: commit.changed.then_some(label),
            };
            execution
        })
    }
}

fn resolve_selection(
    project: &Project,
    clip: &Clip,
    external_clip: &str,
    selection: &NoteSelection,
) -> Result<Vec<usize>, ApiError> {
    let revisions = clip_revisions(project, clip);
    match selection {
        NoteSelection::All(_) => Ok((0..clip.notes.len()).collect()),
        NoteSelection::Refs(refs) => {
            let mut targets = BTreeSet::new();
            for (position, reference) in refs.iter().enumerate() {
                let field = format!("selection.refs[{position}]");
                let index = parse_note_ref(reference, revisions.content, &field, external_clip)?;
                if index >= clip.notes.len() {
                    return Err(ApiError::note_ref_out_of_range(
                        &field,
                        external_clip,
                        revisions.content,
                    ));
                }
                targets.insert(index);
            }
            Ok(targets.into_iter().collect())
        }
        NoteSelection::Filter(filter) => resolve_filter(project, clip, filter),
    }
}

fn resolve_filter(
    project: &Project,
    clip: &Clip,
    filter: &NoteFilter,
) -> Result<Vec<usize>, ApiError> {
    if filter.from.is_none()
        && filter.to.is_none()
        && filter.pitches.is_none()
        && filter.pitch_range.is_none()
        && filter.velocity_min.is_none()
        && filter.velocity_max.is_none()
    {
        return Err(ApiError::invalid_field(
            "selection.filter",
            "空 filter 不允许；选择全部音符请显式使用 {\"all\":{}}",
        ));
    }
    if filter.pitches.is_some() && filter.pitch_range.is_some() {
        return Err(ApiError::invalid_field(
            "selection.filter.pitch_range",
            "pitches 与 pitch_range 不能同时使用",
        ));
    }
    let from = filter
        .from
        .as_ref()
        .map(|value| parse_clip_offset(value, &project.meter, clip, "selection.filter.from"))
        .transpose()?;
    let to = filter
        .to
        .as_ref()
        .map(|value| parse_clip_offset(value, &project.meter, clip, "selection.filter.to"))
        .transpose()?;
    if let (Some(from), Some(to)) = (from, to)
        && to <= from
    {
        return Err(ApiError::invalid_field(
            "selection.filter.to",
            "选择范围必须满足 from < to（按音符起点、半开区间）",
        ));
    }
    let pitches = filter
        .pitches
        .as_ref()
        .map(|values| {
            values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    parse_pitch(value, &format!("selection.filter.pitches[{index}]"))
                })
                .collect::<Result<BTreeSet<_>, _>>()
        })
        .transpose()?;
    let pitch_range = filter
        .pitch_range
        .as_ref()
        .map(|(min, max)| {
            let min = parse_pitch(min, "selection.filter.pitch_range[0]")?;
            let max = parse_pitch(max, "selection.filter.pitch_range[1]")?;
            if min > max {
                return Err(ApiError::invalid_field(
                    "selection.filter.pitch_range",
                    "pitch_range 必须满足 min <= max",
                ));
            }
            Ok((min, max))
        })
        .transpose()?;
    validate_velocity_filter(filter.velocity_min, filter.velocity_max, "selection.filter")?;
    if let (Some(min), Some(max)) = (filter.velocity_min, filter.velocity_max)
        && min > max
    {
        return Err(ApiError::invalid_field(
            "selection.filter.velocity_max",
            "velocity_min 不能大于 velocity_max",
        ));
    }

    Ok(clip
        .notes
        .iter()
        .enumerate()
        .filter(|(_, note)| {
            from.is_none_or(|from| note.at >= from)
                && to.is_none_or(|to| note.at < to)
                && pitches
                    .as_ref()
                    .is_none_or(|pitches| pitches.contains(&note.key))
                && pitch_range.is_none_or(|(min, max)| (min..=max).contains(&note.key))
                && filter.velocity_min.is_none_or(|min| note.velocity >= min)
                && filter.velocity_max.is_none_or(|max| note.velocity <= max)
        })
        .map(|(index, _)| index)
        .collect())
}

fn parse_note_set(
    project: &Project,
    clip: &Clip,
    set: &NoteSetInput,
) -> Result<edit::notes::NoteUpdate, ApiError> {
    let offset = set
        .offset
        .as_ref()
        .map(|value| parse_clip_offset(value, &project.meter, clip, "set.offset"))
        .transpose()?;
    let pitch = set
        .pitch
        .as_ref()
        .map(|value| parse_pitch(value, "set.pitch"))
        .transpose()?;
    let duration = set
        .duration
        .as_ref()
        .map(|value| parse_duration(value, "set.duration"))
        .transpose()?;
    if let Some(velocity) = set.velocity {
        validate_velocity(velocity, "set.velocity")?;
    }
    Ok(edit::notes::NoteUpdate {
        offset,
        pitch,
        duration,
        velocity: set.velocity,
    })
}

fn validate_note_update(
    clip: &Clip,
    external_clip: &str,
    targets: &[usize],
    update: &edit::notes::NoteUpdate,
) -> Result<(), ApiError> {
    if targets.len() > 1 {
        for (present, field, hint) in [
            (
                update.offset.is_some(),
                "set.offset",
                "notes_transform.shift",
            ),
            (
                update.pitch.is_some(),
                "set.pitch",
                "notes_transform.transpose",
            ),
        ] {
            if present {
                let mut error = ApiError::invalid_field(
                    field,
                    "多选目标状态不能把多只音符压到同一 offset/pitch",
                );
                error.hint = Some(format!(
                    "整体移动或移调请使用 {hint}；多选可设置 duration/velocity"
                ));
                return Err(error);
            }
        }
    }
    for &index in targets {
        // 纯 velocity/pitch 修改不动几何：既有越界音符（如非破坏缩短片段后的残留）
        // 必须仍然可以改力度，与 edit::notes::update_notes 的放行规则一致。
        if update.offset.is_none() && update.duration.is_none() {
            continue;
        }
        let note = &clip.notes[index];
        let offset = update.offset.unwrap_or(note.at);
        let duration = update.duration.unwrap_or(note.length);
        let end = offset.0.checked_add(duration.0);
        if duration <= Tick::ZERO || end.is_none_or(|end| end > clip.length.0) {
            // 归因给真正越界的字段：只有起点本身出界、或未提供 duration 时
            // 才报 set.offset；其余（含双字段终點越界）都归 set.duration。
            let field = if update.offset.is_some()
                && (offset.0 >= clip.length.0 || update.duration.is_none())
            {
                "set.offset"
            } else {
                "set.duration"
            };
            return Err(ApiError::note_outside_clip(
                field,
                external_clip,
                format!(
                    "音符范围 {} + {} 超出片段长度 {}；不会静默夹取",
                    offset.0, duration.0, clip.length.0
                ),
            ));
        }
    }
    Ok(())
}

fn parse_pitch(input: &PitchInput, field: &str) -> Result<u8, ApiError> {
    let pitch = match input {
        PitchInput::Number(pitch) => *pitch,
        PitchInput::Name(name) => parse_pitch_text(name, field)?,
    };
    if pitch > 127 {
        return Err(ApiError::invalid_field(field, "MIDI 音高必须在 0..=127"));
    }
    Ok(pitch)
}

fn validate_velocity_filter(
    min: Option<u8>,
    max: Option<u8>,
    prefix: &str,
) -> Result<(), ApiError> {
    if let Some(min) = min {
        validate_velocity(min, &format!("{prefix}.velocity_min"))?;
    }
    if let Some(max) = max {
        validate_velocity(max, &format!("{prefix}.velocity_max"))?;
    }
    Ok(())
}

fn validate_velocity(velocity: u8, field: &str) -> Result<(), ApiError> {
    if (1..=127).contains(&velocity) {
        Ok(())
    } else {
        Err(ApiError::invalid_field(
            field,
            "力度必须在 1..=127；不会静默夹取",
        ))
    }
}

fn selection_uses_bars(selection: &NoteSelection) -> bool {
    let NoteSelection::Filter(filter) = selection else {
        return false;
    };
    filter.from.as_ref().is_some_and(uses_bar_coordinates)
        || filter.to.as_ref().is_some_and(uses_bar_coordinates)
}

#[derive(Clone, Copy)]
struct NoteMutationState {
    dry_run: bool,
    would_change: bool,
    changed: bool,
}

fn notes_execution(
    project: &Project,
    token_project: &Project,
    id: ClipId,
    outcome: NoteOutcome,
    state: NoteMutationState,
) -> Result<WriteExecution, ApiError> {
    let (track, clip) =
        find_clip(project, id).ok_or_else(|| ApiError::internal("音符命令提交后无法读回片段"))?;
    let (_, token_clip) = find_clip(token_project, id)
        .ok_or_else(|| ApiError::internal("dry-run 后真实片段无法读回"))?;
    let revisions = clip_revisions(token_project, token_clip);
    let mut report = MutationReport::default();
    if state.would_change {
        report.updated.clips = 1;
        report.added.notes = outcome.added;
        report.updated.notes = outcome.updated;
        report.removed.notes = outcome.removed;
        report.affected_range = Some(clip_range(
            project,
            ClipRef {
                track: track.id,
                clip: clip.id,
            },
        )?);
    }
    let note_refs = (!(state.dry_run && state.would_change)).then(|| {
        outcome
            .indices
            .iter()
            .map(|index| note_ref(revisions.content, *index))
            .collect()
    });
    let warnings = if outcome.selection_empty {
        vec![WriteWarning {
            code: "selection.empty".to_owned(),
            message: "选择集没有命中音符；未提交变化".to_owned(),
        }]
    } else {
        Vec::new()
    };
    let data = serde_json::to_value(NotesMutationView {
        clip_id: clip_id(clip),
        content_rev: revisions.content,
        placement_rev: revisions.placement,
        note_count: clip.notes.len(),
        matched: outcome.matched,
        note_refs,
        dry_run: state.dry_run,
        would_change: state.would_change,
    })
    .map_err(|error| ApiError::internal(format!("序列化音符写入结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        changed: state.changed,
        dry_run: state.dry_run,
        report,
        undo: UndoView {
            layers: 0,
            label: None,
        },
        warnings,
    })
}
