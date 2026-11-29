//! 独立、有界的工程事实检查器。风格建议永远不进这里的 severity。

use std::collections::{BTreeSet, HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use motiflow_core::performance;
use motiflow_core::project::{Instrument, Project, Track, TrackKind};
use motiflow_core::time::Tick;

use super::{QueryRange, clip_id, range_view, resolve_path, selected_tracks, track_id};
use crate::api::document::Document;
use crate::api::dto::RangeView;
use crate::api::error::ApiError;
use crate::api::revision::{Fingerprint, clip_revisions, decode_cursor, encode_cursor, note_ref};

const DEFAULT_ISSUE_LIMIT: usize = 256;
const MAX_ISSUE_LIMIT: usize = 1024;
const MAX_COLLECTED_ISSUES: usize = 4096;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectCheckRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[allow(dead_code)]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<QueryRange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub track_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ProjectCheckView {
    pub range: RangeView,
    pub issues: Vec<Issue>,
    pub total: usize,
    pub truncated: bool,
    pub next_cursor: Option<String>,
    pub error_count: usize,
    pub warning_count: usize,
}

#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Issue {
    pub severity: String,
    pub code: String,
    pub r#where: IssueLocation,
    pub count: usize,
    pub hint: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, JsonSchema)]
pub struct IssueLocation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clip_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note_ref: Option<String>,
}

pub fn project_check(
    document: &dyn Document,
    request: ProjectCheckRequest,
) -> Result<ProjectCheckView, ApiError> {
    let limit = request.limit.unwrap_or(DEFAULT_ISSUE_LIMIT);
    if limit == 0 || limit > MAX_ISSUE_LIMIT {
        return Err(ApiError::invalid_field(
            "limit",
            format!("limit 必须在 1..={MAX_ISSUE_LIMIT}"),
        ));
    }
    let project = document.project();
    if !project.meter.is_valid() {
        return Err(ApiError::invalid_meter_map());
    }
    let range_limited = request.range.is_some();
    let revision = document.revision();
    let (from, to, range) = range_view(project, request.range.as_ref())?;
    // 即使调用方只关心 issue 分页，也先解析全部轨道 ID，不能让不存在的 ID 悄悄变成空结果。
    let tracks = selected_tracks(document, &request.track_ids)?;
    let selected: Vec<u64> = tracks.iter().map(|track| track.uid).collect();
    let mut issues = collect_impl(document, from, to, &selected, range_limited, false)?;
    issues.sort_by(|a, b| {
        a.code
            .cmp(&b.code)
            .then_with(|| a.r#where.track_id.cmp(&b.r#where.track_id))
            .then_with(|| a.r#where.clip_id.cmp(&b.r#where.clip_id))
            .then_with(|| a.r#where.note_ref.cmp(&b.r#where.note_ref))
    });
    let error_count = issues
        .iter()
        .filter(|issue| issue.severity == "error")
        .count();
    let warning_count = issues.len() - error_count;
    let mut query_hash = Fingerprint::new();
    query_hash.i64(from.0);
    query_hash.i64(to.0);
    query_hash.u64(u64::from(range_limited));
    for id in &selected {
        query_hash.u64(*id);
    }
    let query_hash = query_hash.finish();
    let offset = request
        .cursor
        .as_deref()
        .map(|cursor| decode_cursor(cursor, 'p', revision, query_hash))
        .transpose()
        .map_err(|mut error| {
            if error.code == "stale_revision" {
                error.actual_rev = Some(revision);
            }
            error
        })?
        .unwrap_or(0);
    if offset > issues.len() {
        return Err(ApiError::invalid_field("cursor", "游标越过检查结果末尾"));
    }
    let end = offset.saturating_add(limit).min(issues.len());
    let next_cursor = (end < issues.len()).then(|| encode_cursor('p', revision, query_hash, end));
    Ok(ProjectCheckView {
        range,
        issues: issues[offset..end].to_vec(),
        total: issues.len(),
        truncated: end < issues.len(),
        next_cursor,
        error_count,
        warning_count,
    })
}

/// 给 arrangement_get 复用同一个检查器，但把同一片段的逐音符问题聚成摘要。
/// project_check 仍走逐音符明细；两种视图共享检查规则，不共享输出粒度。
pub fn collect_summary(
    document: &dyn Document,
    from: Tick,
    to: Tick,
    selected_uids: &[u64],
) -> Result<Vec<Issue>, ApiError> {
    collect_impl(document, from, to, selected_uids, true, true)
}

fn collect_impl(
    document: &dyn Document,
    from: Tick,
    to: Tick,
    selected_uids: &[u64],
    range_limited: bool,
    summarize_notes: bool,
) -> Result<Vec<Issue>, ApiError> {
    let mut collector = CheckCollector {
        document,
        project: document.project(),
        from,
        to,
        selected: selected_uids.iter().copied().collect(),
        filter_tracks: !selected_uids.is_empty(),
        range_limited,
        summarize_notes,
        summary_indices: HashMap::new(),
        issues: Vec::new(),
        overflow: false,
    };
    collector.run();
    if collector.overflow {
        let mut error = ApiError::too_large(format!(
            "检查结果超过 {MAX_COLLECTED_ISSUES} 条；请缩小 range 或使用 track_ids"
        ));
        error.hint = Some("检查器不会静默丢弃后续问题".to_owned());
        return Err(error);
    }
    Ok(collector.issues)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct IssueSummaryKey {
    severity: String,
    code: String,
    location: IssueLocation,
    hint: String,
}

struct CheckCollector<'a> {
    document: &'a dyn Document,
    project: &'a Project,
    from: Tick,
    to: Tick,
    selected: BTreeSet<u64>,
    filter_tracks: bool,
    range_limited: bool,
    summarize_notes: bool,
    summary_indices: HashMap<IssueSummaryKey, usize>,
    issues: Vec<Issue>,
    overflow: bool,
}

impl CheckCollector<'_> {
    fn run(&mut self) {
        if !self.project.tempo.is_valid() {
            self.global(
                "project.invalid_tempo",
                "速度表为空、顺序非法或含非正/非有限 BPM",
            );
        }
        if !self.project.meter.is_valid() {
            self.global("project.invalid_meter", "拍号表结构或小节前缀非法");
        }
        if self.project.length < Tick::ZERO {
            self.global("project.invalid_length", "工程长度不能为负");
        }
        if let Some((start, end)) = self.project.loop_range
            && (end <= start || start < Tick::ZERO || end > self.project.length)
        {
            self.global("loop.invalid", "循环区间必须位于工程内且满足 start < end");
        }

        // 身份冲突必须先看全工程，再按调用方过滤输出。否则短路求值和轨道顺序
        // 会让「范围内轨道与范围外轨道撞 ID」从结果里消失。
        let mut seen_track_ids = HashSet::new();
        let mut seen_track_uids = HashSet::new();
        let mut seen_clip_ids = HashSet::new();
        let mut duplicate_track_ids = HashSet::new();
        let mut duplicate_track_uids = HashSet::new();
        let mut duplicate_clip_ids = HashSet::new();
        for track in &self.project.tracks {
            if !seen_track_ids.insert(track.id) {
                duplicate_track_ids.insert(track.id);
            }
            if track.uid != 0 && !seen_track_uids.insert(track.uid) {
                duplicate_track_uids.insert(track.uid);
            }
            for clip in &track.clips {
                if !seen_clip_ids.insert(clip.id) {
                    duplicate_clip_ids.insert(clip.id);
                }
            }
        }
        for track in &self.project.tracks {
            if !self.in_scope(track) {
                continue;
            }
            if duplicate_track_ids.contains(&track.id) {
                self.track(
                    track,
                    "error",
                    "track.duplicate_id",
                    "轨道内部 ID 与另一条轨道重复；重新加载或修复工程",
                );
            }
            if track.uid != 0 && duplicate_track_uids.contains(&track.uid) {
                self.track(
                    track,
                    "error",
                    "track.duplicate_uid",
                    "轨道持久 uid 与另一条轨道重复；重新加载或修复工程",
                );
            }
            for clip in &track.clips {
                if duplicate_clip_ids.contains(&clip.id) {
                    self.clip(
                        track,
                        clip,
                        "error",
                        "clip.duplicate_id",
                        "片段 ID 与另一条片段重复；重新加载或修复工程",
                    );
                }
            }
        }

        for track in &self.project.tracks {
            if self.in_scope(track) {
                self.check_track(track);
            }
        }
    }

    fn check_track(&mut self, track: &Track) {
        match &track.instrument {
            Instrument::Unloaded if track.kind == TrackKind::Midi => self.track(
                track,
                "warning",
                "track.no_instrument",
                "片段可编辑但不会发声；从 instruments_list 选择已导入音源",
            ),
            Instrument::Sfizz { sfz_path } => {
                if track.kind == TrackKind::Audio {
                    self.track(
                        track,
                        "error",
                        "track.instrument_on_audio",
                        "音频轨不能挂 MIDI 音源",
                    );
                }
                if !resolve_path(self.document, sfz_path).exists() {
                    self.track(
                        track,
                        "warning",
                        "instrument.offline",
                        "SFZ 文件不存在；恢复文件或改选音源",
                    );
                }
            }
            Instrument::Vst3 { plugin_path } => {
                if track.kind == TrackKind::Audio {
                    self.track(
                        track,
                        "error",
                        "track.instrument_on_audio",
                        "音频轨不能挂 MIDI 音源",
                    );
                }
                if !resolve_path(self.document, plugin_path).exists() {
                    self.track(
                        track,
                        "warning",
                        "instrument.offline",
                        "VST3 插件不存在；恢复文件或改选音源",
                    );
                }
            }
            Instrument::Unloaded => {}
        }
        if let Err(reason) = performance::validate_automation(&track.automation) {
            self.track(track, "error", "automation.invalid", &reason);
        }

        let mut clips: Vec<_> = track.clips.iter().collect();
        clips.sort_by_key(|clip| (clip.start, clip.id));
        let mut furthest: Option<(Tick, String)> = None;
        for clip in clips {
            let clip_start = clip.start;
            let clip_end = Tick(clip.start.0.saturating_add(clip.length.0));
            let intersects = clip_start < self.to && self.from < clip_end;
            if self.range_limited && !intersects && clip.length > Tick::ZERO {
                continue;
            }
            if let Some((end, blocking)) = &furthest
                && *end > clip.start
            {
                self.clip(
                    track,
                    clip,
                    "error",
                    "clip.overlap",
                    &format!("与同轨片段 {blocking} 重叠；片段区间采用半开语义"),
                );
            }
            if furthest.as_ref().is_none_or(|(end, _)| clip_end > *end) {
                furthest = Some((clip_end, clip_id(clip)));
            }
            self.check_clip(track, clip);
        }
    }

    fn check_clip(&mut self, track: &Track, clip: &motiflow_core::project::Clip) {
        if clip.length <= Tick::ZERO {
            self.clip(
                track,
                clip,
                "error",
                "clip.invalid_length",
                "片段长度必须大于 0",
            );
        }
        if clip.start < Tick::ZERO
            || Tick(clip.start.0.saturating_add(clip.length.0)) > self.project.length
        {
            self.clip(
                track,
                clip,
                "warning",
                "clip.outside_project",
                "片段超出工程边界；工程数据保留，播放/导出可能截断",
            );
        }
        match (track.kind, clip.audio.is_some()) {
            (TrackKind::Midi, true) | (TrackKind::Audio, false) => self.clip(
                track,
                clip,
                "error",
                "clip.kind_mismatch",
                "片段类型与轨道类型不一致",
            ),
            _ => {}
        }
        if !clip.is_audio() && clip.notes.is_empty() && clip.performance.is_empty() {
            self.clip(
                track,
                clip,
                "warning",
                "clip.empty",
                "MIDI 片段没有音符或演奏事件",
            );
        }
        if clip.is_audio() && (!clip.notes.is_empty() || !clip.performance.is_empty()) {
            self.clip(
                track,
                clip,
                "error",
                "clip.audio_has_midi",
                "音频片段不能同时包含音符或演奏事件",
            );
        }
        if let Some(audio) = &clip.audio
            && !audio.is_empty()
            && !resolve_path(self.document, &audio.path).is_file()
        {
            self.clip(
                track,
                clip,
                "warning",
                "audio.file_missing",
                "音频文件不存在；恢复文件后重新检查",
            );
        }
        if let Err(reason) = performance::validate(&clip.performance) {
            self.clip(track, clip, "error", "performance.invalid", &reason);
        }

        let revisions = clip_revisions(self.project, clip);
        for (index, note) in clip.notes.iter().enumerate() {
            let absolute = Tick(clip.start.0.saturating_add(note.at.0));
            if self.range_limited
                && note.at >= Tick::ZERO
                && (absolute < self.from || absolute >= self.to)
            {
                continue;
            }
            let location = IssueLocation {
                track_id: Some(track_id(track)),
                clip_id: Some(clip_id(clip)),
                note_ref: Some(note_ref(revisions.content, index)),
            };
            if note.key > 127 {
                self.push(
                    "error",
                    "note.invalid_pitch",
                    location.clone(),
                    "MIDI 音高必须在 0..=127",
                );
            }
            if note.velocity == 0 || note.velocity > 127 {
                self.push(
                    "error",
                    "note.invalid_velocity",
                    location.clone(),
                    "MIDI 力度必须在 1..=127",
                );
            }
            if note.at < Tick::ZERO
                || note.length <= Tick::ZERO
                || note.at.0.saturating_add(note.length.0.max(1)) > clip.length.0
            {
                self.push(
                    "error",
                    "note.outside_clip",
                    location,
                    "音符起点/长度必须落在当前片段边界内",
                );
            }
        }
    }

    fn in_scope(&self, track: &Track) -> bool {
        !self.filter_tracks || self.selected.contains(&track.uid)
    }

    fn global(&mut self, code: &str, hint: &str) {
        self.push("error", code, IssueLocation::default(), hint);
    }

    fn track(&mut self, track: &Track, severity: &str, code: &str, hint: &str) {
        self.push(
            severity,
            code,
            IssueLocation {
                track_id: Some(track_id(track)),
                ..Default::default()
            },
            hint,
        );
    }

    fn clip(
        &mut self,
        track: &Track,
        clip: &motiflow_core::project::Clip,
        severity: &str,
        code: &str,
        hint: &str,
    ) {
        self.push(
            severity,
            code,
            IssueLocation {
                track_id: Some(track_id(track)),
                clip_id: Some(clip_id(clip)),
                note_ref: None,
            },
            hint,
        );
    }

    fn push(&mut self, severity: &str, code: &str, r#where: IssueLocation, hint: &str) {
        let mut location = r#where;
        if self.summarize_notes && location.note_ref.is_some() {
            // 摘要定位到片段，count 保留实际音符数；不能把某一只 note_ref
            // 留在聚合后的 Issue 上，让它看起来代表整组问题。
            location.note_ref = None;
            let key = IssueSummaryKey {
                severity: severity.to_owned(),
                code: code.to_owned(),
                location: location.clone(),
                hint: hint.to_owned(),
            };
            if let Some(&index) = self.summary_indices.get(&key) {
                self.issues[index].count += 1;
                return;
            }
            if self.issues.len() < MAX_COLLECTED_ISSUES {
                self.summary_indices.insert(key, self.issues.len());
            }
        }
        if self.issues.len() >= MAX_COLLECTED_ISSUES {
            self.overflow = true;
            return;
        }
        self.issues.push(Issue {
            severity: severity.to_owned(),
            code: code.to_owned(),
            r#where: location,
            count: 1,
            hint: hint.to_owned(),
        });
    }
}
