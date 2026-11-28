use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use motiflow_core::performance::PerformanceKind;
use motiflow_core::project::Clip;
use motiflow_core::time::Tick;

use super::{clip_id, find_clip, parse_clip_id, pitch_name, pitch_range, track_id};
use crate::api::coordinates::position;
use crate::api::document::Document;
use crate::api::dto::{Position, ValueRange};
use crate::api::error::ApiError;
use crate::api::revision::{clip_revisions, decode_cursor, encode_cursor, note_ref};

const DEFAULT_NOTE_LIMIT: usize = 512;
const MAX_NOTE_LIMIT: usize = 4096;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClipGetRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    pub clip_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ClipView {
    pub clip_id: String,
    pub track_id: String,
    pub name: String,
    pub kind: String,
    pub start: Position,
    pub end: Position,
    pub length_ticks: i64,
    pub content_rev: u64,
    pub placement_rev: u64,
    pub notes: Vec<NoteView>,
    pub note_count: usize,
    pub total: usize,
    pub truncated: bool,
    pub next_cursor: Option<String>,
    pub performance: PerformanceSummary,
    pub pitch_range: Option<ValueRange>,
    pub velocity_range: Option<ValueRange>,
    /// 按片段起点拍号折算的每小节音符数；只是事实密度，不是风格建议。
    pub density_per_bar: f64,
    pub outside_clip_count: usize,
    pub overlap_count: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct NoteView {
    pub note_ref: String,
    pub offset_tick: i64,
    /// 小节线对齐片段额外提供局部 bar.beat.tick；非对齐片段不发明残小节语义。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<String>,
    pub pitch: u8,
    pub pitch_name: String,
    pub duration: i64,
    pub velocity: u8,
    pub absolute_tick: i64,
    pub absolute: Position,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct PerformanceSummary {
    pub event_count: usize,
    pub control_change_count: usize,
    pub pitch_bend_count: usize,
    pub outside_clip_count: usize,
}

pub fn clip_get(document: &dyn Document, request: ClipGetRequest) -> Result<ClipView, ApiError> {
    let limit = request.limit.unwrap_or(DEFAULT_NOTE_LIMIT);
    if limit == 0 || limit > MAX_NOTE_LIMIT {
        return Err(ApiError::invalid_field(
            "limit",
            format!("limit 必须在 1..={MAX_NOTE_LIMIT}"),
        ));
    }
    let id = parse_clip_id(&request.clip_id)?;
    let project = document.project();
    let Some((track, clip)) = find_clip(project, id) else {
        return Err(ApiError::missing_clip(&request.clip_id));
    };
    let revisions = clip_revisions(project, clip);
    let offset = request
        .cursor
        .as_deref()
        .map(|cursor| decode_cursor(cursor, 'c', revisions.content, revisions.placement))
        .transpose()
        .map_err(|mut error| {
            if error.code == "stale_revision" {
                error.actual_content_rev = Some(revisions.content);
                error.actual_placement_rev = Some(revisions.placement);
            }
            error
        })?
        .unwrap_or(0);
    if offset > clip.notes.len() {
        return Err(ApiError::invalid_field("cursor", "游标越过音符结果末尾"));
    }

    let aligned = project
        .meter
        .bar_start(project.meter.bar_index_at(clip.start))
        == Some(clip.start);
    let mut indexed: Vec<(usize, &motiflow_core::project::Note)> =
        clip.notes.iter().enumerate().collect();
    indexed.sort_by_key(|(index, note)| (note.at, note.key, *index));
    let end = offset.saturating_add(limit).min(indexed.len());
    let notes = indexed[offset..end]
        .iter()
        .map(|(original_index, note)| {
            let absolute_tick = clip.start.0.saturating_add(note.at.0);
            let absolute = position(&project.meter, Tick(absolute_tick));
            let local = (aligned && note.at >= Tick::ZERO).then(|| {
                let musical = project.meter.position(Tick(absolute_tick));
                let local_bar = musical.bar - project.meter.bar_index_at(clip.start) + 1;
                format!("{}.{}.{}", local_bar, musical.beat + 1, musical.tick)
            });
            NoteView {
                note_ref: note_ref(revisions.content, *original_index),
                offset_tick: note.at.0,
                offset: local,
                pitch: note.key,
                pitch_name: pitch_name(note.key),
                duration: note.length.0,
                velocity: note.velocity,
                absolute_tick,
                absolute,
            }
        })
        .collect();
    let next_cursor = (end < indexed.len())
        .then(|| encode_cursor('c', revisions.content, revisions.placement, end));
    let (velocity_range, overlap_count, outside_clip_count) = note_statistics(clip);
    let performance = performance_summary(clip);
    let density_per_bar = if clip.length > Tick::ZERO {
        clip.notes.len() as f64 * project.meter.ticks_per_bar_at(clip.start) as f64
            / clip.length.0 as f64
    } else {
        0.0
    };
    Ok(ClipView {
        clip_id: clip_id(clip),
        track_id: track_id(track),
        name: clip.name.clone(),
        kind: if clip.is_audio() { "audio" } else { "midi" }.to_owned(),
        start: position(&project.meter, clip.start),
        end: position(
            &project.meter,
            Tick(clip.start.0.saturating_add(clip.length.0)),
        ),
        length_ticks: clip.length.0,
        content_rev: revisions.content,
        placement_rev: revisions.placement,
        notes,
        note_count: clip.notes.len(),
        total: clip.notes.len(),
        truncated: end < indexed.len(),
        next_cursor,
        performance,
        pitch_range: pitch_range(clip),
        velocity_range,
        density_per_bar,
        outside_clip_count,
        overlap_count,
    })
}

fn note_statistics(clip: &Clip) -> (Option<ValueRange>, usize, usize) {
    let mut velocities = clip.notes.iter().map(|note| note.velocity);
    let velocity_range = velocities.next().map(|first| {
        let (min, max) = velocities.fold((first, first), |(min, max), velocity| {
            (min.min(velocity), max.max(velocity))
        });
        ValueRange {
            min: i64::from(min),
            max: i64::from(max),
        }
    });
    let mut sorted: Vec<_> = clip.notes.iter().collect();
    sorted.sort_by_key(|note| note.at);
    // 和弦是不同音高同时发声，不是重叠错误；只比较同一 MIDI key 的前邻音符。
    // key 是 u8，保留完整 256 项也能检查超出 0..=127 的坏数据而不先 panic。
    let mut furthest_ends = [Tick(i64::MIN); 256];
    let mut overlap_count = 0;
    let mut outside_clip_count = 0;
    for note in sorted {
        let furthest_end = &mut furthest_ends[usize::from(note.key)];
        if note.at < *furthest_end {
            overlap_count += 1;
        }
        *furthest_end = (*furthest_end).max(note.end());
        if note.at < Tick::ZERO
            || note.length <= Tick::ZERO
            || note.at.0.saturating_add(note.length.0.max(1)) > clip.length.0
        {
            outside_clip_count += 1;
        }
    }
    (velocity_range, overlap_count, outside_clip_count)
}

fn performance_summary(clip: &Clip) -> PerformanceSummary {
    let mut summary = PerformanceSummary {
        event_count: clip.performance.len(),
        ..Default::default()
    };
    for event in &clip.performance {
        match event.kind {
            PerformanceKind::ControlChange { .. } => summary.control_change_count += 1,
            PerformanceKind::PitchBend { .. } => summary.pitch_bend_count += 1,
        }
        if event.at < Tick::ZERO || event.at > clip.length {
            summary.outside_clip_count += 1;
        }
    }
    summary
}
