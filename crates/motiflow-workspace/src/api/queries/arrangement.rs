use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use motiflow_core::project::{Clip, Track};
use motiflow_core::time::Tick;

use super::check::{self, Issue};
use super::{clip_id, pitch_range, selected_tracks, track_id};
use crate::api::coordinates::{parse_position, position};
use crate::api::document::Document;
use crate::api::dto::{Position, PositionInput, RangeView, ValueRange};
use crate::api::error::ApiError;

const MAX_RANGE_BARS: i64 = 512;
const MAX_CLIPS: usize = 512;
const MAX_GAPS: usize = 512;
const MAX_MARKERS: usize = 256;
const MAX_WARNINGS: usize = 256;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArrangementGetRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    /// 省略 = 工程起点；显式 bar.beat.tick / {tick} 仍按当前拍号表解析。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<PositionInput>,
    /// 省略 = 当前工程末尾（长度为 0 的空工程退到一小节安全窗口）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<PositionInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub track_ids: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ArrangementView {
    pub range: RangeView,
    pub sections: Vec<MarkerBlock>,
    pub chords: Vec<ChordBlock>,
    pub tracks: Vec<TrackArrangement>,
    pub warnings: Vec<Issue>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct MarkerBlock {
    pub name: String,
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ChordBlock {
    pub symbol: String,
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct TrackArrangement {
    pub track_id: String,
    pub name: String,
    pub clips: Vec<ClipBlock>,
    /// 当前查询范围内的空白区间，已按轨合并相邻片段之间的空隙。
    pub gaps: Vec<RangeView>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ClipBlock {
    pub clip_id: String,
    pub name: String,
    pub start: Position,
    pub end: Position,
    pub length_ticks: i64,
    pub note_count: usize,
    pub pitch_range: Option<ValueRange>,
    pub has_audio: bool,
}

pub fn arrangement_get(
    document: &dyn Document,
    request: ArrangementGetRequest,
) -> Result<ArrangementView, ApiError> {
    let project = document.project();
    let from = request
        .from
        .as_ref()
        .map(|input| parse_position(input, &project.meter, "from"))
        .transpose()?
        .unwrap_or(Tick::ZERO);
    // 省略 to 就是「读到当前工程末尾」。空工程（length == 0）没有末尾可读，
    // 用一小节当安全窗口；否则 from == to == 0 会让「读整首」直接报错。
    let default_to = if project.length > Tick::ZERO {
        project.length
    } else {
        project
            .meter
            .bar_start(1)
            .unwrap_or(Tick(project.meter.ts_at(Tick::ZERO).ticks_per_bar().max(1)))
    };
    let to = request
        .to
        .as_ref()
        .map(|input| parse_position(input, &project.meter, "to"))
        .transpose()?
        .unwrap_or(default_to);
    if to <= from {
        return Err(ApiError::invalid_field("to", "范围必须满足 from < to"));
    }
    let from_bar = project.meter.bar_index_at(from);
    let to_bar = project.meter.bar_index_at(to - Tick(1)) + 1;
    if to_bar.saturating_sub(from_bar) > MAX_RANGE_BARS {
        let mut error = ApiError::too_large(format!("一次最多读取 {MAX_RANGE_BARS} 小节"));
        error.field = Some("to".to_owned());
        error.hint = Some("缩小范围后分批读取".to_owned());
        return Err(error);
    }
    let range = RangeView {
        from: position(&project.meter, from),
        to: position(&project.meter, to),
    };
    let tracks = selected_tracks(document, &request.track_ids)?;

    let mut sections: Vec<_> = project
        .sections
        .iter()
        .filter(|section| section.start < to && from < section.start + section.length)
        .collect();
    sections.sort_by_key(|section| (section.start, &section.name));
    if sections.len() > MAX_MARKERS {
        return Err(list_too_large("sections", MAX_MARKERS));
    }
    let sections = sections
        .into_iter()
        .map(|section| MarkerBlock {
            name: section.name.clone(),
            start: position(&project.meter, section.start),
            end: position(&project.meter, section.start + section.length),
        })
        .collect();
    let mut chords: Vec<_> = project
        .chords
        .iter()
        .filter(|chord| chord.at < to && from < chord.at + chord.length)
        .collect();
    chords.sort_by_key(|chord| (chord.at, &chord.symbol));
    if chords.len() > MAX_MARKERS {
        return Err(list_too_large("chords", MAX_MARKERS));
    }
    let chords = chords
        .into_iter()
        .map(|chord| ChordBlock {
            symbol: chord.symbol.clone(),
            start: position(&project.meter, chord.at),
            end: position(&project.meter, chord.at + chord.length),
        })
        .collect();

    let mut clip_total = 0usize;
    let mut gap_total = 0usize;
    let mut track_views = Vec::with_capacity(tracks.len());
    for track in &tracks {
        let view = track_arrangement(project, track, from, to)?;
        clip_total += view.clips.len();
        gap_total += view.gaps.len();
        if clip_total > MAX_CLIPS {
            return Err(list_too_large("clips", MAX_CLIPS));
        }
        if gap_total > MAX_GAPS {
            return Err(list_too_large("gaps", MAX_GAPS));
        }
        track_views.push(view);
    }
    let selected_uids: Vec<u64> = tracks.iter().map(|track| track.uid).collect();
    let warnings = check::collect_summary(document, from, to, &selected_uids)?;
    if warnings.len() > MAX_WARNINGS {
        return Err(list_too_large("warnings", MAX_WARNINGS));
    }
    Ok(ArrangementView {
        range,
        sections,
        chords,
        tracks: track_views,
        warnings,
    })
}

fn track_arrangement(
    project: &motiflow_core::project::Project,
    track: &Track,
    from: Tick,
    to: Tick,
) -> Result<TrackArrangement, ApiError> {
    let mut clips: Vec<&Clip> = track
        .clips
        .iter()
        .filter(|clip| clip.start < to && from < clip.end())
        .collect();
    clips.sort_by_key(|clip| (clip.start, clip.id));
    let mut gaps = Vec::new();
    let mut cursor = from;
    let blocks = clips
        .into_iter()
        .map(|clip| {
            let clip_start = clip.start.max(from);
            let clip_end = clip.end().min(to);
            if clip_start > cursor {
                gaps.push(RangeView {
                    from: position(&project.meter, cursor),
                    to: position(&project.meter, clip_start),
                });
            }
            if clip_end > cursor {
                cursor = clip_end;
            }
            ClipBlock {
                clip_id: clip_id(clip),
                name: clip.name.clone(),
                start: position(&project.meter, clip.start),
                end: position(&project.meter, clip.end()),
                length_ticks: clip.length.0,
                note_count: clip.notes.len(),
                pitch_range: pitch_range(clip),
                has_audio: clip.is_audio(),
            }
        })
        .collect();
    if cursor < to {
        gaps.push(RangeView {
            from: position(&project.meter, cursor),
            to: position(&project.meter, to),
        });
    }
    Ok(TrackArrangement {
        track_id: track_id(track),
        name: track.name.clone(),
        clips: blocks,
        gaps,
    })
}

fn list_too_large(field: &str, limit: usize) -> ApiError {
    let mut error = ApiError::too_large(format!("{field} 超过单次上限 {limit}"));
    error.field = Some(field.to_owned());
    error.hint = Some("缩小时间范围或用 track_ids 过滤；服务不会静默截断列表".to_owned());
    error
}
