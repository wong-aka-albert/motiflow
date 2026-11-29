//! 只读阶段的局部版本与稳定游标。
//!
//! token 是 session-scoped 的不透明值。这里用内容指纹而不是 Vec 下标：撤销/重做
//! 恢复到完全相同的状态时 token 可以恢复，不同内容绝不会因为下标相同而共用句柄。

use motiflow_core::performance::PerformanceKind;
use motiflow_core::project::{Clip, Project};
use motiflow_core::time::MeterMap;

use super::error::{ApiError, ErrorCode, Recovery};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipRevisions {
    pub content: u64,
    pub placement: u64,
}

pub fn clip_revisions(project: &Project, clip: &Clip) -> ClipRevisions {
    ClipRevisions {
        content: content_revision(clip),
        placement: placement_revision(&project.meter, clip),
    }
}

fn content_revision(clip: &Clip) -> u64 {
    let mut hash = Fingerprint::new();
    hash.u64(clip.id.0);
    hash.usize(clip.notes.len());
    for note in &clip.notes {
        hash.i64(note.at.0);
        hash.u64(u64::from(note.key));
        hash.u64(u64::from(note.velocity));
        hash.i64(note.length.0);
    }
    hash.usize(clip.performance.len());
    for event in &clip.performance {
        hash.i64(event.at.0);
        match event.kind {
            PerformanceKind::ControlChange { controller, value } => {
                hash.u64(0);
                hash.u64(u64::from(controller));
                hash.u64(u64::from(value));
            }
            PerformanceKind::PitchBend { value } => {
                hash.u64(1);
                hash.i64(i64::from(value));
            }
        }
    }
    hash.finish()
}

fn placement_revision(meter: &MeterMap, clip: &Clip) -> u64 {
    let mut hash = Fingerprint::new();
    hash.u64(clip.id.0);
    hash.i64(clip.start.0);
    hash.i64(clip.length.0);
    let start_bar = meter.bar_index_at(clip.start);
    hash.i64(start_bar);
    hash.i64(meter.bar_start(start_bar).unwrap_or(clip.start).0);
    let ts = meter.ts_at(clip.start);
    hash.u64(u64::from(ts.numerator));
    hash.u64(u64::from(ts.denominator));
    // 只有片段覆盖范围内的拍号点参与音乐坐标解释。范围外的 meter 编辑不应
    // 误伤这个局部 token。
    for (at, ts) in meter.points() {
        if at > clip.start && at.0 < clip.start.0.saturating_add(clip.length.0) {
            hash.i64(at.0);
            hash.u64(u64::from(ts.numerator));
            hash.u64(u64::from(ts.denominator));
        }
    }
    hash.finish()
}

pub fn note_ref(content_rev: u64, original_index: usize) -> String {
    format!("n{content_rev:016x}_{original_index}")
}

/// 解析本轮 content_rev 下的音符引用。格式只在服务端边界解析，客户端仍把它
/// 当作 opaque 字符串；不同内容指纹的引用绝不退化成数组下标。
pub fn parse_note_ref(
    reference: &str,
    actual_content_rev: u64,
    field: &str,
    clip_id: &str,
) -> Result<usize, ApiError> {
    let malformed =
        || ApiError::invalid_field(field, "note_ref 格式无效；请重新调用 clip_get 获取当前引用");
    let Some((revision, index)) = reference
        .strip_prefix('n')
        .and_then(|value| value.split_once('_'))
    else {
        return Err(malformed());
    };
    if revision.len() != 16 || index.is_empty() {
        return Err(malformed());
    }
    let revision = u64::from_str_radix(revision, 16).map_err(|_| malformed())?;
    let index = index.parse::<usize>().map_err(|_| malformed())?;
    if revision != actual_content_rev {
        return Err(ApiError::stale_note_ref(field, clip_id, actual_content_rev));
    }
    Ok(index)
}

pub fn encode_cursor(kind: char, first: u64, second: u64, offset: usize) -> String {
    format!("{kind}1.{first:016x}.{second:016x}.{offset}")
}

pub fn decode_cursor(cursor: &str, kind: char, first: u64, second: u64) -> Result<usize, ApiError> {
    let mut parts = cursor.split('.');
    let valid_prefix = parts.next().and_then(|prefix| prefix.strip_prefix(kind)) == Some("1");
    let parsed = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(actual_first), Some(actual_second), Some(offset), None) => {
            let actual_first = u64::from_str_radix(actual_first, 16).ok();
            let actual_second = u64::from_str_radix(actual_second, 16).ok();
            let offset = offset.parse::<usize>().ok();
            (actual_first, actual_second, offset)
        }
        _ => (None, None, None),
    };
    if !valid_prefix {
        return Err(ApiError::invalid_field(
            "cursor",
            "游标格式无效；请使用上一次响应返回的 next_cursor",
        ));
    }
    let (Some(actual_first), Some(actual_second), Some(offset)) = parsed else {
        return Err(ApiError::invalid_field("cursor", "游标内容无效"));
    };
    if actual_first != first || actual_second != second {
        let mut error = ApiError::new(
            ErrorCode::StaleRevision,
            "分页期间内容或查询条件已变化",
            Recovery::Reread,
        );
        error.field = Some("cursor".to_owned());
        error.hint = Some("丢弃游标并重新发起第一页查询".to_owned());
        return Err(error);
    }
    Ok(offset)
}

/// 游标 token 用的 FNV-1a 累加器（起点是 offset basis，即「空指纹」）。
///
/// **只在 crate 内部用**：对外暴露的是 [`encode_cursor`] 编出来的字符串，这个类型
/// 属于实现细节。原来它跟着整棵树住在二进制 crate 里、`pub` 等于私有；搬进库里
/// 之后 `pub` 会变成真正的公开 API（还会招来 `new_without_default`），所以收紧成
/// `pub(crate)`。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fingerprint(u64);

impl Fingerprint {
    pub fn new() -> Self {
        Self(0xcbf29ce484222325)
    }

    pub fn u64(&mut self, value: u64) {
        for byte in value.to_le_bytes() {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }

    pub fn i64(&mut self, value: i64) {
        self.u64(value as u64);
    }

    pub fn usize(&mut self, value: usize) {
        self.u64(value as u64);
    }

    pub fn string(&mut self, value: &str) {
        self.usize(value.len());
        for byte in value.as_bytes() {
            self.u64(u64::from(*byte));
        }
    }

    pub fn finish(self) -> u64 {
        // 0 保留给未来「尚未分配」的内部表示，对外 token 永不为 0。
        self.0.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::project::{ClipId, Note};
    use motiflow_core::time::{Tick, TimeSignature};

    #[test]
    fn placement_ignores_tempo_and_unrelated_meter_ranges() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 16);
        let clip = Clip::new(ClipId(7), "C", Tick(3840), Tick(3840));
        let before = clip_revisions(&project, &clip);
        project.tempo.set_constant(90.0);
        assert_eq!(clip_revisions(&project, &clip), before);
        project
            .meter
            .insert(Tick(12 * 3840), TimeSignature::new(3, 4));
        assert_eq!(clip_revisions(&project, &clip), before);
        project.meter.insert(Tick(3840), TimeSignature::new(6, 8));
        assert_ne!(clip_revisions(&project, &clip), before);
    }

    #[test]
    fn sorted_output_does_not_change_original_note_identity() {
        let mut clip = Clip::new(ClipId(7), "C", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick(960),
            key: 60,
            velocity: 90,
            length: Tick(240),
        });
        let rev = content_revision(&clip);
        assert_eq!(note_ref(rev, 0), format!("n{rev:016x}_0"));
        clip.notes[0].velocity = 91;
        assert_ne!(content_revision(&clip), rev);
    }
}
