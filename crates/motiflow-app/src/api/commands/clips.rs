use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use motiflow_core::project::{Clip, ClipRef, Note, Project};
use motiflow_core::time::Tick;

use crate::api::WriteExecution;
use crate::api::coordinates::{
    parse_clip_offset, parse_duration_text, parse_pitch_text, parse_position, position,
    uses_bar_coordinates,
};
use crate::api::document::Document;
use crate::api::dto::{ChangeCounts, MutationReport, PositionInput, RangeView, UndoView};
use crate::api::error::{ApiError, BlockingClip};
use crate::api::queries::{clip_id, find_clip, parse_clip_id, parse_track_id, track_id};
use crate::api::revision::{ClipRevisions, clip_revisions};
use crate::edit::{self, ChangeSet};

const MAX_WRITE_NOTES: usize = 4096;

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum DurationInput {
    Ticks(i64),
    Text(String),
}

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

pub fn clip_create(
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

pub fn clip_write(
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

fn ensure_meter(project: &Project) -> Result<(), ApiError> {
    if project.meter.is_valid() {
        Ok(())
    } else {
        Err(ApiError::invalid_meter_map())
    }
}

fn check_note_limit(count: usize) -> Result<(), ApiError> {
    if count > MAX_WRITE_NOTES {
        Err(ApiError::too_large(format!(
            "单次最多写 {MAX_WRITE_NOTES} 只音符，收到 {count}；不会静默截断"
        )))
    } else {
        Ok(())
    }
}

fn command_label(label: Option<&str>, fallback: &str) -> Result<String, ApiError> {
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

fn parse_duration(input: &DurationInput, field: &str) -> Result<Tick, ApiError> {
    let duration = match input {
        DurationInput::Ticks(ticks) => Tick(*ticks),
        DurationInput::Text(text) => parse_duration_text(text, field)?,
    };
    if duration <= Tick::ZERO {
        return Err(ApiError::invalid_field(field, "duration 必须大于 0"));
    }
    Ok(duration)
}

fn convert_notes(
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
    })
}

fn clip_range(project: &Project, at: ClipRef) -> Result<RangeView, ApiError> {
    let clip = project
        .clip(at)
        .ok_or_else(|| ApiError::missing_clip(&format!("c{}", at.clip.0)))?;
    Ok(RangeView {
        from: position(&project.meter, clip.start),
        to: position(&project.meter, clip.end()),
    })
}
