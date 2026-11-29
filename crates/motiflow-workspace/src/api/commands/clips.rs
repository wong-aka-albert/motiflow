use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use motiflow_core::project::{Clip, ClipRef, Note, Project};
use motiflow_core::time::Tick;

use crate::api::WriteExecution;
use crate::api::coordinates::{
    parse_clip_offset, parse_duration_text, parse_pitch_text, parse_position, position,
    uses_bar_coordinates,
};
use crate::api::document::Document;
use crate::api::dto::{
    ChangeCounts, MutationReport, Position, PositionInput, RangeView, TickInput, UndoView,
};
use crate::api::error::{ApiError, BlockingClip};
use crate::api::queries::{clip_id, find_clip, parse_clip_id, parse_track_id, track_id};
use crate::api::revision::{ClipRevisions, clip_revisions};
use crate::edit::{self, ChangeSet, EditError};

const MAX_WRITE_NOTES: usize = 4096;

/// 片段长度 / 音符时值。三种等价写法：裸整数 tick、`{"tick":N}` 对象、
/// `1/16`、`1/8.`、`1/8T` 这类时值文本。
///
/// 手写 `Deserialize` 是为了不再把 serde 的
/// `data did not match any variant of untagged enum DurationInput` 直接抛给调用方：
/// 那条信息既没说要什么，也看不出 `{"tick":N}` 本来就在协议里。
/// 三种形态都在 `JsonSchema` 里（untagged 派生 → anyOf），模型照 schema 写即可。
#[derive(Clone, Debug, JsonSchema)]
#[serde(untagged)]
pub enum DurationInput {
    Ticks(i64),
    Object(TickInput),
    Text(String),
}

impl<'de> Deserialize<'de> for DurationInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::Number(number) => number
                .as_i64()
                .map(Self::Ticks)
                .ok_or_else(|| serde::de::Error::custom(INVALID_DURATION_SHAPE)),
            value @ serde_json::Value::Object(_) => serde_json::from_value(value)
                .map(Self::Object)
                .map_err(serde::de::Error::custom),
            serde_json::Value::String(text) => Ok(Self::Text(text)),
            _ => Err(serde::de::Error::custom(INVALID_DURATION_SHAPE)),
        }
    }
}

const INVALID_DURATION_SHAPE: &str = "duration 应为整数 tick、{\"tick\":N} 对象或 \
     `1/16`、`1/8.`、`1/8T` 时值文本";

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PitchInput {
    Number(u8),
    Name(String),
}

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoteInput {
    pub offset: PositionInput,
    pub pitch: PitchInput,
    pub duration: DurationInput,
    pub velocity: u8,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClipCreateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub track_id: String,
    pub name: String,
    pub at: PositionInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_bars: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<DurationInput>,
    #[serde(default)]
    pub notes: Vec<NoteInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_rev: Option<u64>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PerformancePolicy {
    Keep,
    Clear,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClipWriteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub clip_id: String,
    pub if_content_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_placement_rev: Option<u64>,
    pub performance: PerformancePolicy,
    pub notes: Vec<NoteInput>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClipUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub clip_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<PositionInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_bars: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<DurationInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_track_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_rev: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_placement_rev: Option<u64>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ClipUpdateView {
    pub clip_id: String,
    pub track_id: String,
    pub name: String,
    pub start: Position,
    pub end: Position,
    pub length_ticks: i64,
    pub content_rev: u64,
    pub placement_rev: u64,
    pub note_count: usize,
    pub performance_event_count: usize,
    pub dry_run: bool,
    pub would_change: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ClipMutationView {
    pub clip_id: String,
    pub track_id: String,
    /// dry-run 读回真实文档 token；新建预览尚不存在真实对象，返回 null。
    pub content_rev: Option<u64>,
    pub placement_rev: Option<u64>,
    pub note_count: usize,
    pub performance_event_count: usize,
    pub dry_run: bool,
    pub would_change: bool,
}

pub(crate) fn clip_create(
    document: &mut dyn Document,
    request: ClipCreateRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    ensure_meter(document.project())?;
    check_note_limit(request.notes.len())?;
    if request.length_bars.is_some() == request.length.is_some() {
        return Err(ApiError::invalid_field(
            "length",
            "length_bars 与 length 必须且只能提供一个",
        ));
    }
    if let Some(expected) = request.if_rev
        && expected != document.revision()
    {
        return Err(ApiError::stale_revision(document.revision()));
    }
    let label = command_label(request.label.as_deref(), "AI: 创建片段")?;
    let dry_run = request.dry_run;
    let mut created = None;

    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        let uid = parse_track_id(&request.track_id)?;
        let Some(track) = project.tracks.iter().find(|track| track.uid == uid) else {
            let mut error = ApiError::missing_track(&request.track_id);
            error.field = Some("track_id".to_owned());
            return Err(error);
        };
        let track = track.id;
        if project.track(track).is_some_and(|track| track.is_audio()) {
            return Err(ApiError::clip_kind_mismatch(
                Some(request.track_id.clone()),
                None,
                "clip_create 当前只创建 MIDI 片段，目标轨是音频轨",
            ));
        }

        let start = parse_position(&request.at, &project.meter, "at")?;
        let length_field = if request.length_bars.is_some() {
            "length_bars"
        } else {
            "length"
        };
        if start >= project.length {
            let mut error = ApiError::invalid_field(
                "at",
                format!(
                    "片段起点 {} 已达到或超出工程末尾 {}；不会创建工程外的隐藏片段",
                    start.0, project.length.0
                ),
            );
            error.hint = Some("把 at 移到工程内，或先通过后续 timeline API 扩展工程".to_owned());
            return Err(error);
        }
        let length = match (request.length_bars, request.length.as_ref()) {
            (Some(bars), None) => length_from_bars(project, start, bars)?,
            (None, Some(length)) => parse_duration(length, "length")?,
            _ => unreachable!("入口已校验两种长度互斥"),
        };
        let end =
            start.0.checked_add(length.0).map(Tick).ok_or_else(|| {
                ApiError::invalid_field(length_field, "片段终点超出 Tick 可表示范围")
            })?;
        if end > project.length {
            let mut error = ApiError::invalid_field(
                length_field,
                format!(
                    "片段范围 [{}, {}) 超出工程末尾 {}；不会创建工程外的隐藏片段",
                    start.0, end.0, project.length.0
                ),
            );
            error.hint = Some("缩短片段、调整 at，或先通过后续 timeline API 扩展工程".to_owned());
            return Err(error);
        }

        let track_ref = project.track(track).expect("上面刚解析过轨道");
        if let Some(blocking_id) = track_ref.clip_overlapping(start, end, None) {
            let blocking_clip = track_ref.clip(blocking_id).expect("重叠查询刚返回此片段");
            let blocking_ref = ClipRef {
                track,
                clip: blocking_id,
            };
            let blocking = BlockingClip {
                clip_id: clip_id(blocking_clip),
                range: clip_range(project, blocking_ref)?,
            };
            return Err(ApiError::clip_overlap(
                request.track_id.clone(),
                blocking,
                format!("目标范围与片段「{}」重叠", blocking_clip.name),
            ));
        }

        let id = project
            .take_clip_id()
            .ok_or_else(|| ApiError::internal("ClipId 空间已耗尽；不会回绕或复用历史片段身份"))?;
        let clip = Clip::new(id, request.name.clone(), start, length);
        let (at, mut changes) = edit::clips::add_clip(project, track, clip)?;
        let notes = convert_notes(project, at, &request.notes)?;
        if !notes.is_empty() {
            changes.merge(edit::clips::replace_notes(project, at, notes)?);
        }
        created = Some(at);
        Ok(changes)
    };

    if dry_run {
        let before = document.project().clone();
        let mut work = before.clone();
        operation(&mut work)?;
        let at = created.expect("成功的 clip_create 必须返回新片段");
        create_execution(&work, at, true, work != before, false)
    } else {
        let commit = document.apply(&label, &mut operation)?;
        let at = created.expect("成功的 clip_create 必须返回新片段");
        create_execution(
            document.project(),
            at,
            false,
            commit.changed,
            commit.changed,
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

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClipDeleteRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub clip_id: String,
    /// 删除是破坏性操作：必须带当前结构 rev。
    pub if_rev: u64,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ClipDeleteView {
    pub clip_id: String,
    pub dry_run: bool,
    pub would_change: bool,
}

pub(crate) fn clip_delete(
    document: &mut dyn Document,
    request: ClipDeleteRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    if request.if_rev != document.revision() {
        return Err(ApiError::stale_revision(document.revision()));
    }
    let id = parse_clip_id(&request.clip_id)?;
    let label = command_label(request.label.as_deref(), "AI: 删除片段")?;
    let dry_run = request.dry_run;
    let mut removed_notes = 0usize;
    let mut range = None;

    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        let Some((track, clip)) = find_clip(project, id) else {
            let mut error = ApiError::missing_clip(&request.clip_id);
            error.field = Some("clip_id".to_owned());
            return Err(error);
        };
        let at = ClipRef {
            track: track.id,
            clip: clip.id,
        };
        removed_notes = clip.notes.len();
        // 被删片段的范围也是受影响范围：复查/试听不能只剩新增侧的记录。
        range = Some(clip_range(project, at)?);
        Ok(edit::clips::delete_clip(project, at)?)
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
    let data = serde_json::to_value(ClipDeleteView {
        clip_id: request.clip_id,
        dry_run,
        would_change,
    })
    .map_err(|error| ApiError::internal(format!("序列化删除片段结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        changed,
        dry_run,
        report: MutationReport {
            affected_range: range,
            removed: ChangeCounts {
                clips: 1,
                notes: removed_notes,
            },
            ..Default::default()
        },
        undo,
        warnings: Vec::new(),
    })
}

pub(crate) fn clip_write(
    document: &mut dyn Document,
    request: ClipWriteRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    ensure_meter(document.project())?;
    check_note_limit(request.notes.len())?;
    let id = parse_clip_id(&request.clip_id)?;
    let uses_bars = request
        .notes
        .iter()
        .any(|note| uses_bar_coordinates(&note.offset));
    if uses_bars && request.if_placement_rev.is_none() {
        let mut error = ApiError::invalid_field(
            "if_placement_rev",
            "使用 bar.beat.tick 写入时必须提供 placement_rev",
        );
        error.hint = Some("先调用 clip_get；纯 {tick} 或 beat:tick 不需要此字段".to_owned());
        return Err(error);
    }
    let label = command_label(request.label.as_deref(), "AI: 重写片段")?;
    let dry_run = request.dry_run;
    let mut target = None;
    let mut before_notes = 0;
    let mut before_performance = 0;

    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        let Some((track, clip)) = find_clip(project, id) else {
            return Err(ApiError::missing_clip(&request.clip_id));
        };
        let at = ClipRef {
            track: track.id,
            clip: clip.id,
        };
        if clip.audio.is_some() {
            return Err(ApiError::clip_kind_mismatch(
                Some(track_id(track)),
                Some(request.clip_id.clone()),
                "音频片段不能写 MIDI notes/performance",
            ));
        }
        let revisions = clip_revisions(project, clip);
        if revisions.content != request.if_content_rev {
            return Err(ApiError::stale_content_revision(
                &request.clip_id,
                revisions.content,
            ));
        }
        if let Some(expected) = request.if_placement_rev
            && expected != revisions.placement
        {
            return Err(ApiError::stale_placement_revision(
                &request.clip_id,
                revisions.placement,
            ));
        }

        before_notes = clip.notes.len();
        before_performance = clip.performance.len();
        let original_length = clip.length;
        let notes = convert_notes(project, at, &request.notes)?;
        let changes = match request.performance {
            PerformancePolicy::Keep => edit::clips::replace_notes(project, at, notes)?,
            PerformancePolicy::Clear => {
                edit::performance::set_clip_content(project, at, notes, Vec::new())?
            }
        };
        if project.clip(at).map(|clip| clip.length) != Some(original_length) {
            return Err(ApiError::internal(
                "clip_write 内容入口意外改变了片段长度；工作副本已丢弃",
            ));
        }
        target = Some(at);
        Ok(changes)
    };

    if dry_run {
        let before = document.project().clone();
        let mut work = before.clone();
        operation(&mut work)?;
        let at = target.expect("成功的 clip_write 必须保留目标片段");
        write_execution(
            &work,
            &before,
            at,
            request.performance,
            before_notes,
            before_performance,
            true,
            work != before,
            false,
        )
    } else {
        let commit = document.apply(&label, &mut operation)?;
        let at = target.expect("成功的 clip_write 必须保留目标片段");
        write_execution(
            document.project(),
            document.project(),
            at,
            request.performance,
            before_notes,
            before_performance,
            false,
            commit.changed,
            commit.changed,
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

pub(crate) fn clip_update(
    document: &mut dyn Document,
    request: ClipUpdateRequest,
) -> Result<WriteExecution, ApiError> {
    document.ensure_writable()?;
    ensure_meter(document.project())?;
    let id = parse_clip_id(&request.clip_id)?;
    if request.length_bars.is_some() && request.length.is_some() {
        return Err(ApiError::invalid_field(
            "length",
            "length_bars 与 length 最多只能提供一个",
        ));
    }
    let has_placement = request.at.is_some()
        || request.length_bars.is_some()
        || request.length.is_some()
        || request.target_track_id.is_some();
    if has_placement && request.if_rev.is_none() {
        return Err(ApiError::invalid_field(
            "if_rev",
            "修改片段摆放或目标轨时必须提供工程 rev",
        ));
    }
    if has_placement && request.if_placement_rev.is_none() {
        return Err(ApiError::invalid_field(
            "if_placement_rev",
            "修改片段摆放或目标轨时必须提供 placement_rev",
        ));
    }
    if let Some(expected) = request.if_rev
        && expected != document.revision()
    {
        return Err(ApiError::stale_revision(document.revision()));
    }
    let length_field = if request.length_bars.is_some() {
        "length_bars"
    } else {
        "length"
    };
    let label = command_label(request.label.as_deref(), "AI: 更新片段摆放")?;
    let dry_run = request.dry_run;
    let mut target = None;
    let mut requested_length = None;
    let mut before_clip = None;

    let mut operation = |project: &mut Project| -> Result<ChangeSet, ApiError> {
        let Some((source_track, clip)) = find_clip(project, id) else {
            return Err(ApiError::missing_clip(&request.clip_id));
        };
        before_clip = Some(ClipUpdateBefore::new(clip));
        let source_at = ClipRef {
            track: source_track.id,
            clip: clip.id,
        };
        let revisions = clip_revisions(project, clip);
        if let Some(expected) = request.if_placement_rev
            && expected != revisions.placement
        {
            return Err(ApiError::stale_placement_revision(
                &request.clip_id,
                revisions.placement,
            ));
        }
        let target_track = match request.target_track_id.as_deref() {
            Some(external) => {
                let uid = parse_track_id(external).map_err(|mut error| {
                    error.field = Some("target_track_id".to_owned());
                    error
                })?;
                let Some(track) = project.tracks.iter().find(|track| track.uid == uid) else {
                    let mut error = ApiError::missing_track(external);
                    error.field = Some("target_track_id".to_owned());
                    return Err(error);
                };
                track.id
            }
            None => source_track.id,
        };
        let overlap_track = request
            .target_track_id
            .clone()
            .unwrap_or_else(|| track_id(source_track));
        let start = request
            .at
            .as_ref()
            .map(|at| parse_position(at, &project.meter, "at"))
            .transpose()?
            .unwrap_or(clip.start);
        if has_placement && start >= project.length {
            let mut error = ApiError::invalid_field(
                "at",
                format!(
                    "片段新起点 {} 已达到或超出工程末尾 {}",
                    start.0, project.length.0
                ),
            );
            error.hint = Some("把 at 移到工程内，或先通过后续 timeline API 扩展工程".to_owned());
            return Err(error);
        }
        let new_length = match (request.length_bars, request.length.as_ref()) {
            (Some(bars), None) => Some(length_from_bars(project, start, bars)?),
            (None, Some(length)) => Some(parse_duration(length, length_field)?),
            (None, None) => None,
            _ => unreachable!("入口已拒绝两种长度同时出现"),
        };
        requested_length = new_length;

        // Agent 的缩短操作不能顺手把已有音符变成越界数据；纯移动和 DAW 的
        // 非破坏手势不受影响。真实音频没有 MIDI notes，走源窗口校验。
        if let Some(length) = new_length
            && length < clip.length
            && let Some((index, note)) = clip
                .notes
                .iter()
                .enumerate()
                .find(|(_, note)| note.end() > length)
        {
            return Err(ApiError::note_outside_clip(
                length_field,
                &request.clip_id,
                format!(
                    "新长度 {} 会使 notes[{index}] 的范围 [{}, {}) 越界；不会静默截断",
                    length.0,
                    note.at.0,
                    note.end().0
                ),
            ));
        }

        let mut changes = ChangeSet::default();
        if let Some(name) = request.name.as_deref() {
            changes.merge(edit::clips::rename_clip(project, source_at, name)?);
        }
        let new_at = if has_placement {
            let (new_at, placed) =
                edit::clips::place(project, source_at, target_track, start, new_length).map_err(
                    |error| {
                        clip_place_error(
                            project,
                            error,
                            &request.clip_id,
                            &overlap_track,
                            length_field,
                            new_length.is_some(),
                        )
                    },
                )?;
            changes.merge(placed);
            new_at
        } else {
            source_at
        };
        target = Some(new_at);
        Ok(changes)
    };

    if dry_run {
        let before = document.project().clone();
        let mut work = before.clone();
        operation(&mut work)?;
        let at = target.expect("成功的 clip_update 必须保留目标片段");
        update_execution(
            &work,
            &before,
            at,
            before_clip.expect("成功的 clip_update 必须记录修改前片段"),
            requested_length,
            MutationState {
                dry_run: true,
                would_change: work != before,
                changed: false,
            },
        )
    } else {
        let commit = document.apply(&label, &mut operation)?;
        let at = target.expect("成功的 clip_update 必须保留目标片段");
        update_execution(
            document.project(),
            document.project(),
            at,
            before_clip.expect("成功的 clip_update 必须记录修改前片段"),
            requested_length,
            MutationState {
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

fn clip_place_error(
    project: &Project,
    error: EditError,
    clip: &str,
    target_track: &str,
    length_field: &str,
    has_explicit_length: bool,
) -> ApiError {
    match error {
        EditError::ClipOutsideProject(_) => {
            let field = if has_explicit_length {
                length_field
            } else {
                "at"
            };
            let mut error = ApiError::invalid_field(
                field,
                "片段新范围必须完整位于当前工程内；不会隐式延长工程",
            );
            error.hint = Some("调整 at/长度，或先通过后续 timeline API 扩展工程".to_owned());
            error
        }
        EditError::AudioSourceOutOfRange(_) => {
            let mut error = ApiError::invalid_field(
                length_field,
                "目标长度超出音频素材剩余范围；不会静默夹到素材末尾",
            );
            error.hint = Some("缩短 length，或先在外部编辑器中准备更长的音频素材".to_owned());
            error
        }
        EditError::ClipOverlap { name, blocking, .. } => {
            let Ok(range) = clip_range(project, blocking) else {
                return ApiError::internal("重叠错误返回后无法读回阻挡片段");
            };
            let blocking_clip = project
                .clip(blocking)
                .expect("clip_range 刚验证了阻挡片段存在");
            ApiError::clip_overlap(
                target_track.to_owned(),
                BlockingClip {
                    clip_id: clip_id(blocking_clip),
                    range,
                },
                format!("目标范围与片段「{name}」重叠"),
            )
        }
        EditError::ClipKindMismatch { audio, .. } => ApiError::clip_kind_mismatch(
            Some(target_track.to_owned()),
            Some(clip.to_owned()),
            if audio {
                "音频片段只能移到音频轨"
            } else {
                "MIDI 片段只能移到 MIDI 轨"
            },
        ),
        other => other.into(),
    }
}

fn update_execution(
    project: &Project,
    token_project: &Project,
    at: ClipRef,
    before: ClipUpdateBefore,
    requested_length: Option<Tick>,
    state: MutationState,
) -> Result<WriteExecution, ApiError> {
    let clip = project
        .clip(at)
        .ok_or_else(|| ApiError::internal("片段摆放提交后无法读回"))?;
    let track = project
        .track(at.track)
        .ok_or_else(|| ApiError::internal("片段目标轨提交后无法读回"))?;
    let (_, token_clip) = find_clip(token_project, at.clip)
        .ok_or_else(|| ApiError::internal("dry-run 后真实片段无法读回"))?;
    let revisions = clip_revisions(token_project, token_clip);
    // 移走或缩短也会改变旧区间；报告外包范围，客户端才不会只复查新位置。
    let affected_from = before.start.min(clip.start);
    let affected_to = before.end.max(clip.end());
    let mut report = MutationReport {
        affected_range: Some(RangeView {
            from: position(&project.meter, affected_from),
            to: position(&project.meter, affected_to),
        }),
        ..Default::default()
    };
    if state.would_change {
        report.updated.clips = 1;
    }
    if let Some(requested) = requested_length
        && requested != clip.length
    {
        report.adjustments.push(format!(
            "时间线长度按源帧与速度换算为 {} tick（请求 {} tick）",
            clip.length.0, requested.0
        ));
    }
    if let Some(audio) = clip.audio.as_ref() {
        for (label, previous, current) in [
            ("淡入", before.fade_in, audio.fade_in),
            ("淡出", before.fade_out, audio.fade_out),
        ] {
            if let Some(previous) = previous
                && previous != current
            {
                report.adjustments.push(format!(
                    "{label}按新片段长度夹取为 {} tick（原 {} tick）",
                    current.0, previous.0
                ));
            }
        }
    }
    let view = ClipUpdateView {
        clip_id: clip_id(clip),
        track_id: track_id(track),
        name: clip.name.clone(),
        start: position(&project.meter, clip.start),
        end: position(&project.meter, clip.end()),
        length_ticks: clip.length.0,
        content_rev: revisions.content,
        placement_rev: revisions.placement,
        note_count: clip.notes.len(),
        performance_event_count: clip.performance.len(),
        dry_run: state.dry_run,
        would_change: state.would_change,
    };
    let data = serde_json::to_value(view)
        .map_err(|error| ApiError::internal(format!("序列化摆放结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        changed: state.changed,
        dry_run: state.dry_run,
        report,
        undo: UndoView {
            layers: 0,
            label: None,
        },
        warnings: Vec::new(),
    })
}

pub(crate) fn ensure_meter(project: &Project) -> Result<(), ApiError> {
    if project.meter.is_valid() {
        Ok(())
    } else {
        Err(ApiError::invalid_meter_map())
    }
}

pub(crate) fn check_note_limit(count: usize) -> Result<(), ApiError> {
    if count > MAX_WRITE_NOTES {
        Err(ApiError::too_large(format!(
            "单次最多写 {MAX_WRITE_NOTES} 只音符，收到 {count}；不会静默截断"
        )))
    } else {
        Ok(())
    }
}

pub(crate) fn command_label(label: Option<&str>, fallback: &str) -> Result<String, ApiError> {
    let label = label.unwrap_or(fallback).trim();
    if label.is_empty() {
        return Err(ApiError::invalid_field("label", "label 不能为空字符串"));
    }
    if label.chars().count() > 160 {
        return Err(ApiError::invalid_field("label", "label 最多 160 个字符"));
    }
    Ok(label.to_owned())
}

fn length_from_bars(project: &Project, start: Tick, bars: u32) -> Result<Tick, ApiError> {
    if bars == 0 {
        return Err(ApiError::invalid_field(
            "length_bars",
            "length_bars 必须大于 0",
        ));
    }
    let start_bar = project.meter.bar_index_at(start);
    if project.meter.bar_start(start_bar) != Some(start) {
        let mut error =
            ApiError::invalid_field("length_bars", "length_bars 要求 at 精确落在小节线上");
        error.hint = Some("非小节线起点请改用 length（整数 tick 或分数 duration）".to_owned());
        return Err(error);
    }
    let end_bar = start_bar
        .checked_add(i64::from(bars))
        .ok_or_else(|| ApiError::invalid_field("length_bars", "小节数超出可表示范围"))?;
    let end = project
        .meter
        .bar_start(end_bar)
        .ok_or_else(|| ApiError::invalid_field("length_bars", "小节数超出拍号表可表示范围"))?;
    let length = end - start;
    if length <= Tick::ZERO {
        return Err(ApiError::invalid_field("length_bars", "片段长度必须大于 0"));
    }
    Ok(length)
}

pub(crate) fn parse_duration(input: &DurationInput, field: &str) -> Result<Tick, ApiError> {
    let duration = match input {
        DurationInput::Ticks(ticks) => Tick(*ticks),
        DurationInput::Object(input) => Tick(input.tick),
        DurationInput::Text(text) => parse_duration_text(text, field)?,
    };
    if duration <= Tick::ZERO {
        return Err(ApiError::invalid_field(field, "duration 必须大于 0"));
    }
    Ok(duration)
}

pub(crate) fn convert_notes(
    project: &Project,
    at: ClipRef,
    inputs: &[NoteInput],
) -> Result<Vec<Note>, ApiError> {
    let clip = project
        .clip(at)
        .ok_or_else(|| ApiError::missing_clip(&format!("c{}", at.clip.0)))?;
    let external_clip = clip_id(clip);
    inputs
        .iter()
        .enumerate()
        .map(|(index, input)| {
            let offset = parse_clip_offset(
                &input.offset,
                &project.meter,
                clip,
                &format!("notes[{index}].offset"),
            )?;
            let duration = parse_duration(&input.duration, &format!("notes[{index}].duration"))?;
            let pitch = match &input.pitch {
                PitchInput::Number(pitch) => *pitch,
                PitchInput::Name(name) => parse_pitch_text(name, &format!("notes[{index}].pitch"))?,
            };
            if pitch > 127 {
                return Err(ApiError::invalid_field(
                    format!("notes[{index}].pitch"),
                    "MIDI 音高必须在 0..=127",
                ));
            }
            if !(1..=127).contains(&input.velocity) {
                return Err(ApiError::invalid_field(
                    format!("notes[{index}].velocity"),
                    "力度必须在 1..=127；不会静默夹取或把 0 改成 1",
                ));
            }
            let end = offset.0.checked_add(duration.0).ok_or_else(|| {
                ApiError::invalid_field(
                    format!("notes[{index}].duration"),
                    "音符终点超出 Tick 可表示范围",
                )
            })?;
            if end > clip.length.0 {
                return Err(ApiError::note_outside_clip(
                    format!("notes[{index}].duration"),
                    &external_clip,
                    format!(
                        "音符范围 [{}, {end}) 超出片段长度 {}；不会自动延长片段",
                        offset.0, clip.length.0
                    ),
                ));
            }
            Ok(Note {
                at: offset,
                key: pitch,
                velocity: input.velocity,
                length: duration,
            })
        })
        .collect()
}

#[derive(Clone, Copy)]
struct ClipUpdateBefore {
    start: Tick,
    end: Tick,
    fade_in: Option<Tick>,
    fade_out: Option<Tick>,
}

impl ClipUpdateBefore {
    fn new(clip: &Clip) -> Self {
        Self {
            start: clip.start,
            end: clip.end(),
            fade_in: clip.audio.as_ref().map(|audio| audio.fade_in),
            fade_out: clip.audio.as_ref().map(|audio| audio.fade_out),
        }
    }
}

#[derive(Clone, Copy)]
struct MutationState {
    dry_run: bool,
    would_change: bool,
    changed: bool,
}

fn create_execution(
    project: &Project,
    at: ClipRef,
    dry_run: bool,
    would_change: bool,
    changed: bool,
) -> Result<WriteExecution, ApiError> {
    let clip = project
        .clip(at)
        .ok_or_else(|| ApiError::internal("新建片段提交后无法读回"))?;
    let mut report = MutationReport {
        affected_range: Some(clip_range(project, at)?),
        ..Default::default()
    };
    if would_change {
        report.added = ChangeCounts {
            clips: 1,
            notes: clip.notes.len(),
        };
    }
    // 新对象 dry-run 只有预览 ID，没有可供后续命令使用的真实局部 token。
    let revisions = (!dry_run).then(|| clip_revisions(project, clip));
    execution(
        project,
        at,
        clip,
        revisions,
        report,
        MutationState {
            dry_run,
            would_change,
            changed,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn write_execution(
    project: &Project,
    token_project: &Project,
    at: ClipRef,
    performance: PerformancePolicy,
    before_notes: usize,
    before_performance: usize,
    dry_run: bool,
    would_change: bool,
    changed: bool,
) -> Result<WriteExecution, ApiError> {
    let clip = project
        .clip(at)
        .ok_or_else(|| ApiError::internal("重写片段提交后无法读回"))?;
    let mut report = MutationReport {
        affected_range: Some(clip_range(project, at)?),
        performance_events_kept: matches!(performance, PerformancePolicy::Keep)
            .then_some(before_performance),
        performance_events_cleared: matches!(performance, PerformancePolicy::Clear)
            .then_some(before_performance),
        ..Default::default()
    };
    if would_change {
        report.updated.clips = 1;
        report.added.notes = clip.notes.len();
        report.removed.notes = before_notes;
    }
    // 预览数据来自 work，但 token 必须来自未提交的真实文档；否则客户端拿
    // 预览指纹正式写入会得到必然过期的前置条件。
    let token_clip = token_project
        .clip(at)
        .ok_or_else(|| ApiError::internal("dry-run 后真实片段无法读回"))?;
    let revisions = Some(clip_revisions(token_project, token_clip));
    execution(
        project,
        at,
        clip,
        revisions,
        report,
        MutationState {
            dry_run,
            would_change,
            changed,
        },
    )
}

fn execution(
    project: &Project,
    at: ClipRef,
    clip: &Clip,
    revisions: Option<ClipRevisions>,
    report: MutationReport,
    state: MutationState,
) -> Result<WriteExecution, ApiError> {
    let track = project
        .track(at.track)
        .ok_or_else(|| ApiError::internal("片段所属轨道提交后无法读回"))?;
    let view = ClipMutationView {
        clip_id: clip_id(clip),
        track_id: track_id(track),
        content_rev: revisions.map(|revisions| revisions.content),
        placement_rev: revisions.map(|revisions| revisions.placement),
        note_count: clip.notes.len(),
        performance_event_count: clip.performance.len(),
        dry_run: state.dry_run,
        would_change: state.would_change,
    };
    let data = serde_json::to_value(view)
        .map_err(|error| ApiError::internal(format!("序列化写入结果失败：{error}")))?;
    Ok(WriteExecution {
        data,
        changed: state.changed,
        dry_run: state.dry_run,
        report,
        undo: UndoView {
            layers: 0,
            label: None,
        },
        warnings: Vec::new(),
    })
}

pub(crate) fn clip_range(project: &Project, at: ClipRef) -> Result<RangeView, ApiError> {
    let clip = project
        .clip(at)
        .ok_or_else(|| ApiError::missing_clip(&format!("c{}", at.clip.0)))?;
    Ok(RangeView {
        from: position(&project.meter, clip.start),
        to: position(&project.meter, clip.end()),
    })
}
