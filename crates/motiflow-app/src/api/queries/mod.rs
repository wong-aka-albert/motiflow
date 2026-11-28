pub mod arrangement;
pub mod check;
pub mod clip;
pub mod project;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::Deserialize;

use motiflow_core::project::{Clip, ClipId, Project, Track};
use motiflow_core::time::Tick;

use super::coordinates::{parse_position, position};
use super::document::Document;
use super::dto::{PositionInput, RangeView, ValueRange};
use super::error::ApiError;
use super::revision::Fingerprint;

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryRange {
    pub from: PositionInput,
    pub to: PositionInput,
}

pub fn range_view(
    project: &Project,
    range: Option<&QueryRange>,
) -> Result<(Tick, Tick, RangeView), ApiError> {
    let (from, to) = match range {
        Some(range) => (
            parse_position(&range.from, &project.meter, "range.from")?,
            parse_position(&range.to, &project.meter, "range.to")?,
        ),
        None => {
            let fallback_end = project.meter.bar_start(1).unwrap_or(Tick(4 * 960));
            (Tick::ZERO, project.length.max(fallback_end))
        }
    };
    if to <= from {
        return Err(ApiError::invalid_field(
            "range.to",
            "范围必须满足 from < to（半开区间）",
        ));
    }
    let view = RangeView {
        from: position(&project.meter, from),
        to: position(&project.meter, to),
    };
    Ok((from, to, view))
}

pub fn selected_tracks<'a>(
    document: &'a dyn Document,
    track_ids: &[String],
) -> Result<Vec<&'a Track>, ApiError> {
    let project = document.project();
    let mut wanted = BTreeSet::new();
    for external in track_ids {
        let uid = parse_track_id(external).map_err(|mut error| {
            error.field = Some("track_ids".to_owned());
            error
        })?;
        if !project.tracks.iter().any(|track| track.uid == uid) {
            return Err(ApiError::missing_track(external));
        }
        wanted.insert(uid);
    }
    Ok(project
        .tracks
        .iter()
        .filter(|track| track_ids.is_empty() || wanted.contains(&track.uid))
        .collect())
}

pub fn parse_track_id(value: &str) -> Result<u64, ApiError> {
    parse_external_id(value, 't', "track_id")
}

pub fn parse_clip_id(value: &str) -> Result<ClipId, ApiError> {
    parse_external_id(value, 'c', "clip_id").map(ClipId)
}

fn parse_external_id(value: &str, prefix: char, field: &str) -> Result<u64, ApiError> {
    let id = value
        .strip_prefix(prefix)
        .and_then(|number| number.parse::<u64>().ok())
        .filter(|id| *id > 0 && format!("{prefix}{id}") == value)
        .ok_or_else(|| {
            ApiError::invalid_field(
                field,
                format!("ID `{value}` 格式无效；应为 `{prefix}<正整数>`"),
            )
        })?;
    Ok(id)
}

pub fn track_id(track: &Track) -> String {
    format!("t{}", track.uid)
}

pub fn clip_id(clip: &Clip) -> String {
    format!("c{}", clip.id.0)
}

pub fn find_clip(project: &Project, id: ClipId) -> Option<(&Track, &Clip)> {
    project.tracks.iter().find_map(|track| {
        track
            .clips
            .iter()
            .find(|clip| clip.id == id)
            .map(|clip| (track, clip))
    })
}

pub fn pitch_name(key: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let octave = i32::from(key) / 12 - 1;
    format!("{}{octave}", NAMES[usize::from(key % 12)])
}

pub fn pitch_range(clip: &Clip) -> Option<ValueRange> {
    let mut pitches = clip.notes.iter().map(|note| note.key);
    let first = pitches.next()?;
    let (min, max) = pitches.fold((first, first), |(min, max), key| {
        (min.min(key), max.max(key))
    });
    Some(ValueRange {
        min: i64::from(min),
        max: i64::from(max),
    })
}

pub fn resolve_path(document: &dyn Document, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(dir) = document.project_dir() {
        dir.join(path)
    } else {
        path.to_path_buf()
    }
}

pub fn normalized_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| crate::storage::absolute(path))
}

/// 登记表是全局绝对路径，工程内路径则先由 resolve_path 按工程目录解析。
/// 存在的文件用 canonicalize 消除 `.`、符号链接和 Windows 盘符/分隔符差异；
/// 缺失文件退回绝对路径，Windows 比较时再按平台的大小写不敏感语义处理。
pub fn same_file_path(left: &Path, right: &Path) -> bool {
    let left = normalized_path(left);
    let right = normalized_path(right);
    #[cfg(windows)]
    {
        left.to_string_lossy().replace('/', "\\").to_lowercase()
            == right.to_string_lossy().replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

pub fn instrument_id(path: &Path) -> String {
    let kind = if crate::storage::is_vst3_path(path) {
        "vst3"
    } else {
        "sfz"
    };
    let mut fingerprint = Fingerprint::new();
    fingerprint.string(&path.to_string_lossy());
    format!("{kind}:{:016x}", fingerprint.finish())
}
