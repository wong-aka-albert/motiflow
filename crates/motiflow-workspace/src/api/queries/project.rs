use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use motiflow_core::project::{Instrument, Track, TrackKind};
use motiflow_core::time::{Curve, Tick};

use super::{instrument_id, normalized_path, resolve_path, same_file_path, track_id};
use crate::api::coordinates::position;
use crate::api::document::Document;
use crate::api::dto::{LoopView, PROTOCOL, Position};
use crate::api::error::ApiError;
use crate::api::revision::{Fingerprint, decode_cursor, encode_cursor};

const SECTION_LIMIT: usize = 256;
const DEFAULT_INSTRUMENT_LIMIT: usize = 256;
const MAX_INSTRUMENT_LIMIT: usize = 1024;
const FEATURES: [&str; 22] = [
    "project_get",
    "arrangement_get",
    "clip_get",
    "instruments_list",
    "instrument_add",
    "project_check",
    "clip_create",
    "clip_write",
    "clip_update",
    "clip_delete",
    "track_reorder",
    "track_add",
    "track_update",
    "track_delete",
    "notes_add",
    "notes_update",
    "notes_delete",
    "project_save",
    "project_open",
    "project_create",
    "project_update",
    "stdio",
];

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectGetRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    /// headless 文件模式默认返回路径；显式 false 可减少上下文中的本机信息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_path: Option<bool>,
    /// run journal 尚未开放，因此请求时返回确定性的空列表。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_recent_runs: Option<bool>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectView {
    pub protocol: String,
    pub features: Vec<String>,
    pub name: String,
    pub dirty: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub ppq: i64,
    pub length: Position,
    pub length_bars: i64,
    pub tempo: Vec<TempoPoint>,
    pub meter: Vec<MeterPoint>,
    pub key: String,
    pub loop_range: Option<LoopView>,
    pub sections: SectionList,
    pub tracks: Vec<TrackSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recent_ai_runs: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TempoPoint {
    pub at: Position,
    pub bpm: f64,
    pub curve: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MeterPoint {
    pub at: Position,
    pub time_signature: String,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SectionList {
    pub total: usize,
    pub truncated: bool,
    pub items: Vec<SectionSummary>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct SectionSummary {
    pub name: String,
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackSummary {
    pub track_id: String,
    pub name: String,
    pub kind: String,
    pub color: u32,
    pub instrument: InstrumentStatus,
    pub mix: MixSummary,
    pub clip_count: usize,
    pub note_count: usize,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct InstrumentStatus {
    pub kind: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instrument_id: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MixSummary {
    pub volume: f32,
    pub pan: f32,
    pub muted: bool,
    pub solo: bool,
    pub armed: bool,
}

pub fn project_get(document: &dyn Document, request: ProjectGetRequest) -> ProjectView {
    let project = document.project();
    let registry = document.instruments();
    let include_path = request.include_path.unwrap_or(true);
    let length_bars = length_bars(project);
    let tempo = tempo_points(project);
    let meter = meter_points(project);
    let mut sections: Vec<_> = project.sections.iter().collect();
    sections.sort_by_key(|section| (section.start, &section.name));
    let section_total = sections.len();
    let sections = sections
        .into_iter()
        .take(SECTION_LIMIT)
        .map(|section| SectionSummary {
            name: section.name.clone(),
            start: position(&project.meter, section.start),
            end: position(&project.meter, section.start + section.length),
        })
        .collect();
    let tracks = project
        .tracks
        .iter()
        .map(|track| track_summary(document, track, &registry))
        .collect();
    ProjectView {
        protocol: PROTOCOL.to_owned(),
        features: FEATURES
            .iter()
            .map(|feature| (*feature).to_owned())
            .collect(),
        name: document.project_name(),
        dirty: document.is_dirty(),
        path: include_path
            .then(|| {
                document
                    .project_path()
                    .map(|path| path.display().to_string())
            })
            .flatten(),
        ppq: crate::api::dto::PPQ,
        length: position(&project.meter, project.length),
        length_bars,
        tempo,
        meter,
        key: project.key.clone(),
        loop_range: project.loop_range.map(|(start, end)| LoopView {
            start: position(&project.meter, start),
            end: position(&project.meter, end),
        }),
        sections: SectionList {
            total: section_total,
            truncated: section_total > SECTION_LIMIT,
            items: sections,
        },
        tracks,
        recent_ai_runs: request.include_recent_runs.unwrap_or(false).then(Vec::new),
    }
}

fn track_summary(
    document: &dyn Document,
    track: &Track,
    registry: &[crate::api::document::RegisteredInstrument],
) -> TrackSummary {
    let (kind, status, path) = match &track.instrument {
        Instrument::Unloaded => ("none", "unloaded", None),
        Instrument::Sfizz { sfz_path } => ("sfz", path_status(document, sfz_path), Some(sfz_path)),
        Instrument::Vst3 { plugin_path } => (
            "vst3",
            path_status(document, plugin_path),
            Some(plugin_path),
        ),
    };
    let registered_id = path.and_then(|path| {
        let project_path = resolve_path(document, path);
        registry
            .iter()
            .find(|entry| same_file_path(&project_path, &entry.path))
            .map(|entry| instrument_id(&entry.path))
    });
    TrackSummary {
        track_id: track_id(track),
        name: track.name.clone(),
        kind: match track.kind {
            TrackKind::Midi => "midi",
            TrackKind::Audio => "audio",
        }
        .to_owned(),
        color: track.color,
        instrument: InstrumentStatus {
            kind: kind.to_owned(),
            status: status.to_owned(),
            instrument_id: registered_id,
        },
        mix: MixSummary {
            volume: track.volume,
            pan: track.pan,
            muted: track.muted,
            solo: track.solo,
            armed: track.armed,
        },
        clip_count: track.clips.len(),
        note_count: track.clips.iter().map(|clip| clip.notes.len()).sum(),
    }
}

fn path_status(document: &dyn Document, path: &Path) -> &'static str {
    if resolve_path(document, path).exists() {
        "ready"
    } else {
        "offline"
    }
}

/// 工程总长（小节，向上取整）。`project_get` 与工程级写入共用这一份换算。
pub(crate) fn length_bars(project: &motiflow_core::project::Project) -> i64 {
    if project.length <= Tick::ZERO {
        0
    } else {
        project.meter.bar_index_at(project.length - Tick(1)) + 1
    }
}

pub(crate) fn tempo_points(project: &motiflow_core::project::Project) -> Vec<TempoPoint> {
    project
        .tempo
        .points_with_curve()
        .map(|(at, bpm, curve)| TempoPoint {
            at: position(&project.meter, at),
            bpm,
            curve: match curve {
                Curve::Step => "step",
                Curve::Ramp => "ramp",
            }
            .to_owned(),
        })
        .collect()
}

pub(crate) fn meter_points(project: &motiflow_core::project::Project) -> Vec<MeterPoint> {
    project
        .meter
        .points()
        .map(|(at, ts)| MeterPoint {
            at: position(&project.meter, at),
            time_signature: ts.to_string(),
        })
        .collect()
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstrumentsListRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct InstrumentsView {
    pub total: usize,
    pub truncated: bool,
    pub next_cursor: Option<String>,
    pub instruments: Vec<InstrumentSummary>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct InstrumentSummary {
    pub instrument_id: String,
    pub name: String,
    pub kind: String,
    pub path_status: String,
    pub gain_db: f32,
}

pub fn instruments_list(
    document: &dyn Document,
    request: InstrumentsListRequest,
) -> Result<InstrumentsView, ApiError> {
    let limit = request.limit.unwrap_or(DEFAULT_INSTRUMENT_LIMIT);
    if limit == 0 || limit > MAX_INSTRUMENT_LIMIT {
        return Err(ApiError::invalid_field(
            "limit",
            format!("limit 必须在 1..={MAX_INSTRUMENT_LIMIT}"),
        ));
    }
    let mut entries = document.instruments();
    entries.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    let mut fingerprint = Fingerprint::new();
    for entry in &entries {
        fingerprint.string(&entry.path.to_string_lossy());
        fingerprint.string(&entry.name);
    }
    let fingerprint = fingerprint.finish();
    let offset = request
        .cursor
        .as_deref()
        .map(|cursor| decode_cursor(cursor, 'i', fingerprint, 0))
        .transpose()?
        .unwrap_or(0);
    if offset > entries.len() {
        return Err(ApiError::invalid_field("cursor", "游标越过结果末尾"));
    }
    let end = offset.saturating_add(limit).min(entries.len());
    let instruments = entries[offset..end]
        .iter()
        .map(|entry| {
            // Registry 是全局表：相对条目按进程/登记语义转绝对路径，
            // 绝不能因为当前打开了另一个工程就改挂到该工程目录。
            let path = normalized_path(&entry.path);
            InstrumentSummary {
                instrument_id: instrument_id(&entry.path),
                name: entry.name.clone(),
                kind: if crate::storage::is_vst3_path(&entry.path) {
                    "vst3"
                } else {
                    "sfz"
                }
                .to_owned(),
                path_status: if path.exists() {
                    "available"
                } else {
                    "missing"
                }
                .to_owned(),
                gain_db: entry.gain_db,
            }
        })
        .collect();
    let next_cursor = (end < entries.len()).then(|| encode_cursor('i', fingerprint, 0, end));
    Ok(InstrumentsView {
        total: entries.len(),
        truncated: end < entries.len(),
        next_cursor,
        instruments,
    })
}
