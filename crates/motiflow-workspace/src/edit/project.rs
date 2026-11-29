//! 工程级的纯编辑：速度、拍号、调性，以及速度/拍号变化点。
//!
//! 和 `notes` / `clips` / `tracks` 一样：只改工程、先校验后动手、返回事实。

use motiflow_core::project::{LengthReport, MAX_PROJECT_BARS, MIN_PROJECT_BARS, Project};
use motiflow_core::time::{BPM_MAX, BPM_MIN, Curve, MeterMap, Tick, TimeSignature};

use super::{ChangeSet, EditError};

/// 改速度。只改**第一个速度点**（tick 0），后面的速度点不动。
///
/// 超出 [`BPM_MIN`, `BPM_MAX`] 的输入按边界夹取——UI 的输入框允许手打任意数字，
/// 夹取规则只能有一份，放在这里。
pub fn set_tempo(p: &mut Project, bpm: f64) -> Result<ChangeSet, EditError> {
    if !bpm.is_finite() {
        return Err(EditError::InvalidTempo);
    }
    let bpm = bpm.clamp(BPM_MIN, BPM_MAX);
    if (p.tempo.bpm_at(Tick::ZERO) - bpm).abs() < 1e-9 {
        return Ok(ChangeSet::default());
    }
    p.tempo.insert(Tick::ZERO, bpm);
    p.refresh_audio_lengths();
    Ok(ChangeSet {
        tempo_map: true,
        ..Default::default()
    })
}

/// 在 `at` 处设置速度点（同一 tick 视为覆盖）。`at = 0` 就是整首的起始速度。
pub fn set_tempo_at(p: &mut Project, at: Tick, bpm: f64) -> Result<ChangeSet, EditError> {
    if !bpm.is_finite() {
        return Err(EditError::InvalidTempo);
    }
    let bpm = bpm.clamp(BPM_MIN, BPM_MAX);
    let at = Tick(at.0.max(0));
    // 只有「这个 tick 已经有速度点且值相同」才算空操作。
    // 没有点时，值等于继承的 BPM 也要插：用户靠这个「锚定」后面的段落。
    let already = p.tempo.points().any(|(point, _)| point == at);
    if already && (p.tempo.bpm_at(at) - bpm).abs() < 1e-9 {
        return Ok(ChangeSet::default());
    }
    p.tempo.insert(at, bpm);
    p.refresh_audio_lengths();
    Ok(ChangeSet {
        tempo_map: true,
        ..Default::default()
    })
}

/// 删掉一个速度点。tick 0 是整首的起始速度，删不掉（返回空 ChangeSet）。
pub fn remove_tempo_at(p: &mut Project, at: Tick) -> Result<ChangeSet, EditError> {
    if at == Tick::ZERO || !p.tempo.remove(at) {
        return Ok(ChangeSet::default());
    }
    p.refresh_audio_lengths();
    Ok(ChangeSet {
        tempo_map: true,
        ..Default::default()
    })
}

/// 整表重建速度点失败的原因。带 point index，Agent API 据此精确指向
/// `tempo[i].at` / `tempo[i].bpm`，不必再复制一份校验规则。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TempoPointsError {
    /// 空表连起始速度都没有。
    Empty,
    /// 第一点必须在 tick 0。
    FirstPointNotZero { index: usize },
    /// 点的 tick 必须严格递增（重复也算错）。
    NotIncreasing { index: usize },
    /// 该点 BPM 不是有限数，或超出 `BPM_MIN..=BPM_MAX`（不夹取）。
    InvalidBpm { index: usize },
    /// 通过逐点校验后仍拼不出合法速度表（防御性兜底，正常不可达）。
    InvalidTable,
}

impl std::fmt::Display for TempoPointsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "速度表不能为空；至少需要 tick 0 的起始速度"),
            Self::FirstPointNotZero { .. } => {
                write!(f, "第一个速度点必须放在工程起点（tick 0）")
            }
            Self::NotIncreasing { index } => write!(
                f,
                "第 {index} 个速度点的位置必须严格晚于前一个点（同一 tick 只能有一个速度点）"
            ),
            Self::InvalidBpm { index } => write!(
                f,
                "第 {index} 个速度点的 BPM 必须是 {BPM_MIN}..={BPM_MAX} 的有限数值；不会静默夹取"
            ),
            Self::InvalidTable => write!(f, "速度表结构不合法"),
        }
    }
}

impl std::error::Error for TempoPointsError {}

fn valid_tempo_bpm(bpm: f64) -> bool {
    bpm.is_finite() && (BPM_MIN..=BPM_MAX).contains(&bpm)
}

/// 校验并按公开语义归一化一张速度点表（**纯函数**，不碰工程）。
///
/// 领域规则只在这里写一份：非空、首点 tick 0、tick 严格递增、BPM 有限且在
/// `BPM_MIN..=BPM_MAX`。最后一个点后面没有段，`Curve` 统一成 `Curve::Step`，
/// 与 `TempoMap::points_with_curve` 的公开读取一致——内部留着看不见的 `Ramp`
/// 会让「工程变了、`updated` 却是空」这种矛盾出现。
pub fn normalize_tempo_points(
    points: &[(Tick, f64, Curve)],
) -> Result<Vec<(Tick, f64, Curve)>, TempoPointsError> {
    let Some((first, rest)) = points.split_first() else {
        return Err(TempoPointsError::Empty);
    };
    if first.0 != Tick::ZERO {
        return Err(TempoPointsError::FirstPointNotZero { index: 0 });
    }
    if !valid_tempo_bpm(first.1) {
        return Err(TempoPointsError::InvalidBpm { index: 0 });
    }
    let mut normalized = Vec::with_capacity(points.len());
    normalized.push(*first);
    for (offset, point) in rest.iter().enumerate() {
        let index = offset + 1;
        if point.0 <= points[index - 1].0 {
            return Err(TempoPointsError::NotIncreasing { index });
        }
        if !valid_tempo_bpm(point.1) {
            return Err(TempoPointsError::InvalidBpm { index });
        }
        normalized.push(*point);
    }
    if let Some(last) = normalized.last_mut() {
        last.2 = Curve::Step;
    }
    Ok(normalized)
}

/// 整表替换速度点（车道里拖动时每帧重写）。
///
/// 校验与归一化规则在 [`normalize_tempo_points`] 里只有一份；这里只负责
/// 同值短路、调用 core 和翻译成 `ChangeSet`。
pub fn set_tempo_points(
    p: &mut Project,
    points: &[(Tick, f64, Curve)],
) -> Result<ChangeSet, EditError> {
    // 先校验再比较：非法表即使看起来和当前表一样，也必须拒绝而不是静默通过。
    let normalized = normalize_tempo_points(points).map_err(EditError::InvalidTempoPoints)?;
    // 同值短路：整表一样就什么都别做，否则每点一下都会压一层撤销。
    // 这条和 `set_tempo_at` / `set_tempo_curve` 保持一致，也让
    // `Session::apply` 的「ChangeSet 必须非空」断言真正生效。
    if p.tempo.points_with_curve().eq(normalized.iter().copied()) {
        return Ok(ChangeSet::default());
    }
    if !p.tempo.set_points(&normalized) {
        // 领域校验已经通过；core 仍拒绝说明表本身坏到拼不出来。给结构化错误，
        // 不再退回没有 index 的 `EditError::InvalidTempo`。
        return Err(EditError::InvalidTempoPoints(
            TempoPointsError::InvalidTable,
        ));
    }
    p.refresh_audio_lengths();
    Ok(ChangeSet {
        tempo_map: true,
        ..Default::default()
    })
}

/// 就地改第 `index` 个速度点（拖动每帧调用，不重建整表）。
pub fn set_tempo_point_at(
    p: &mut Project,
    index: usize,
    at: Tick,
    bpm: f64,
) -> Result<ChangeSet, EditError> {
    let bpm = bpm.clamp(BPM_MIN, BPM_MAX);
    if !p.tempo.set_point(index, at, bpm) {
        return Err(EditError::InvalidTempo);
    }
    p.refresh_audio_lengths();
    Ok(ChangeSet {
        tempo_map: true,
        ..Default::default()
    })
}

/// 改「`at` 这个速度点到下一个点」的过渡形状（阶梯 ↔ 渐变）。
///
/// 找不到点、或它是最后一个点（后面没有段）时返回空 `ChangeSet`——
/// 这两种情况下形状没有意义，静默不动比报错更接近用户意图。
pub fn set_tempo_curve(p: &mut Project, at: Tick, curve: Curve) -> Result<ChangeSet, EditError> {
    if p.tempo.curve_at(at) == Some(curve) {
        return Ok(ChangeSet::default());
    }
    if !p.tempo.set_curve(at, curve) {
        return Ok(ChangeSet::default());
    }
    p.refresh_audio_lengths();
    Ok(ChangeSet {
        tempo_map: true,
        ..Default::default()
    })
}

/// 改整首的起始拍号。只覆盖 tick 0，后面的拍号变化点不动。
pub fn set_time_signature(p: &mut Project, ts: TimeSignature) -> Result<ChangeSet, EditError> {
    if !ts.is_valid() {
        return Err(EditError::InvalidTimeSignature);
    }
    if p.meter.ts_at(Tick::ZERO) == ts {
        return Ok(ChangeSet::default());
    }
    p.meter.insert(Tick::ZERO, ts);
    Ok(ChangeSet {
        meter_map: true,
        ..Default::default()
    })
}

/// 在小节线上设置拍号变化点（同一 tick 视为覆盖）。
///
/// core 能表达小节中段的拍号表，但 UI 的产品语义只允许整小节换拍；这道校验放在
/// 编辑层，所有入口都不能绕过。没有显式点时，即使拍号等于继承值也要插入锚点。
pub fn set_time_signature_at(
    p: &mut Project,
    at: Tick,
    ts: TimeSignature,
) -> Result<ChangeSet, EditError> {
    if !ts.is_valid() {
        return Err(EditError::InvalidTimeSignature);
    }
    if at < Tick::ZERO || p.meter.bar_start(p.meter.bar_index_at(at)) != Some(at) {
        return Err(EditError::MeterChangeOffBarLine);
    }
    let already = p.meter.points().any(|(point, _)| point == at);
    if already && p.meter.ts_at(at) == ts {
        return Ok(ChangeSet::default());
    }
    p.meter.insert(at, ts);
    Ok(ChangeSet {
        meter_map: true,
        ..Default::default()
    })
}

/// 删除一个拍号变化点。tick 0 是整首的起始拍号，删不掉（返回空 ChangeSet）。
pub fn remove_time_signature_at(p: &mut Project, at: Tick) -> Result<ChangeSet, EditError> {
    if at == Tick::ZERO || !p.meter.remove(at) {
        return Ok(ChangeSet::default());
    }
    Ok(ChangeSet {
        meter_map: true,
        ..Default::default()
    })
}

/// 整表重建拍号表失败的原因。带 point index / tick，Agent API 据此精确指向
/// `meter[i].at` / `meter[i].time_signature`，不必再复制一份校验规则。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeterPointsError {
    /// 空表连起始拍号都没有。
    Empty,
    /// 第一点必须在 tick 0。
    FirstPointNotZero { index: usize },
    /// 点的 tick 必须严格递增（重复也算错）。
    NotIncreasing { index: usize },
    /// 该点拍号不合法（见 [`TimeSignature::is_valid`]）。
    InvalidTimeSignature { index: usize },
    /// 该非零点不在**新表**的小节线上。
    OffBarLine { index: usize, at: Tick },
    /// 通过逐点校验后仍拼不出合法表（防御性兜底，正常不可达）。
    InvalidTable,
}

impl std::fmt::Display for MeterPointsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "拍号表不能为空；至少需要 tick 0 的起始拍号"),
            Self::FirstPointNotZero { .. } => {
                write!(f, "第一个拍号点必须放在工程起点（tick 0）")
            }
            Self::NotIncreasing { index } => write!(
                f,
                "第 {index} 个拍号点的位置必须严格晚于前一个点（同一 tick 只能有一个拍号）"
            ),
            Self::InvalidTimeSignature { index } => {
                write!(f, "第 {index} 个拍号点的拍号不合法")
            }
            Self::OffBarLine { index, at } => write!(
                f,
                "第 {index} 个拍号点 tick {} 不在新拍号表的小节线上；换拍只能发生在小节线",
                at.0
            ),
            Self::InvalidTable => write!(f, "拍号表结构不合法"),
        }
    }
}

impl std::error::Error for MeterPointsError {}

/// 按点表重建一张拍号表（**纯函数**，不碰工程）。
///
/// 领域规则只在这里写一份：空表、首点不在 0、tick 不严格递增、非法拍号、
/// 非零点不在新表小节线上。Agent API 只负责把外部坐标/文本换成 tick 和
/// [`TimeSignature`]，再把这里的错误翻译成字段，不再保留第二套结构校验。
pub fn meter_map_from_points(
    points: &[(Tick, TimeSignature)],
) -> Result<MeterMap, MeterPointsError> {
    let Some(((first_at, first_ts), rest)) = points.split_first() else {
        return Err(MeterPointsError::Empty);
    };
    if *first_at != Tick::ZERO {
        return Err(MeterPointsError::FirstPointNotZero { index: 0 });
    }
    if !first_ts.is_valid() {
        return Err(MeterPointsError::InvalidTimeSignature { index: 0 });
    }
    let mut map = MeterMap::constant(*first_ts);
    for (offset, (at, ts)) in rest.iter().enumerate() {
        let index = offset + 1;
        if !ts.is_valid() {
            return Err(MeterPointsError::InvalidTimeSignature { index });
        }
        if *at <= points[index - 1].0 {
            return Err(MeterPointsError::NotIncreasing { index });
        }
        // 非零点必须是新表的小节线：否则 `MeterMap::insert` 会把前一拍号的
        // 一小节截成两段，小节号从此失真。
        if map.bar_start(map.bar_index_at(*at)) != Some(*at) {
            return Err(MeterPointsError::OffBarLine { index, at: *at });
        }
        map.insert(*at, *ts);
    }
    if !map.is_valid() {
        return Err(MeterPointsError::InvalidTable);
    }
    Ok(map)
}

/// 整表替换拍号点。同表是 no-op（不换对象、不产 ChangeSet）；失败原表不变。
pub fn set_time_signature_points(
    p: &mut Project,
    points: &[(Tick, TimeSignature)],
) -> Result<ChangeSet, EditError> {
    // 先按领域规则重建并校验，再比较：即使点看起来和当前表一样，非法点也必须拒绝。
    let map = meter_map_from_points(points).map_err(EditError::InvalidMeterPoints)?;
    if p.meter == map {
        return Ok(ChangeSet::default());
    }
    p.meter = map;
    Ok(ChangeSet {
        meter_map: true,
        ..Default::default()
    })
}

/// 设置循环区间失败的原因。Agent API 据此指向 `loop_range.start` / `loop_range.end`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopRangeIssue {
    /// 起点为负。
    NegativeStart { start: Tick },
    /// 终点必须严格晚于起点。
    EndNotAfterStart { start: Tick, end: Tick },
    /// 终点超出工程末尾。
    EndBeyondLength { end: Tick, length: Tick },
}

impl std::fmt::Display for LoopRangeIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NegativeStart { start } => {
                write!(f, "循环起点不能为负（{}）", start.0)
            }
            Self::EndNotAfterStart { start, end } => {
                write!(f, "循环区间必须满足 start < end（{}..{}）", start.0, end.0)
            }
            Self::EndBeyondLength { end, length } => write!(
                f,
                "循环终点 {} 超出工程末尾 {}；不会静默夹取",
                end.0, length.0
            ),
        }
    }
}

impl std::error::Error for LoopRangeIssue {}

/// 设置或清除循环区间。`None` 清除；重复清除是 no-op。
///
/// `Some` 要求 start >= 0、end > start、end <= 工程长度；非法时不修改工程。
pub fn set_loop_range(
    p: &mut Project,
    range: Option<(Tick, Tick)>,
) -> Result<ChangeSet, EditError> {
    let Some((start, end)) = range else {
        if p.loop_range.is_none() {
            return Ok(ChangeSet::default());
        }
        p.loop_range = None;
        return Ok(ChangeSet {
            loop_range: true,
            ..Default::default()
        });
    };
    if start < Tick::ZERO {
        return Err(EditError::InvalidLoopRange(LoopRangeIssue::NegativeStart {
            start,
        }));
    }
    if end <= start {
        return Err(EditError::InvalidLoopRange(
            LoopRangeIssue::EndNotAfterStart { start, end },
        ));
    }
    if end > p.length {
        return Err(EditError::InvalidLoopRange(
            LoopRangeIssue::EndBeyondLength {
                end,
                length: p.length,
            },
        ));
    }
    if p.loop_range == Some((start, end)) {
        return Ok(ChangeSet::default());
    }
    p.loop_range = Some((start, end));
    Ok(ChangeSet {
        loop_range: true,
        ..Default::default()
    })
}

/// 改工程长度（小节）。**非破坏**：只动边界，越界内容原样保留并在报告里计数。
///
/// 范围夹取的规则只在这里写一份（UI 只负责把文字解析成数字）。
pub fn set_length(p: &mut Project, bars: i64) -> Result<(LengthReport, ChangeSet), EditError> {
    if !(MIN_PROJECT_BARS..=MAX_PROJECT_BARS).contains(&bars) {
        return Err(EditError::InvalidProjectLength(bars));
    }
    let Some(length) = p.meter.bar_start(bars) else {
        return Err(EditError::InvalidProjectLength(bars));
    };
    let before = p.length;
    let before_loop = p.loop_range;
    let report = p.set_length(length);
    // `set_length` 同时管长度和循环区间：只按长度报事实会漏掉「长度没变、
    // 循环被夹」那种提交（载入的越界循环遇到同一个长度），`Session::apply`
    // 就会在调试版炸「工程变了但 ChangeSet 是空的」、发布版漏同步音频。
    let mut changes = ChangeSet::default();
    if p.length != before {
        changes.project_length = true;
    }
    if p.loop_range != before_loop {
        changes.loop_range = true;
    }
    Ok((report, changes))
}

/// 给没有循环区间的工程补一个整首循环（工具栏循环键用）。
///
/// `loop_range` 是 `Option`：载入一份 `null` 的存盘（旧版本缩小长度会把区间
/// 清成 `None`）之后，光点循环键只会把按钮点亮——引擎的 `has_loop` 来自区间，
/// 没有区间就没有循环可开。所以先补区间，再谈开关。
pub fn ensure_loop_range(p: &mut Project) -> Result<ChangeSet, EditError> {
    if p.is_looping() {
        return Ok(ChangeSet::default());
    }
    p.loop_range = Some((Tick::ZERO, p.length));
    Ok(ChangeSet {
        loop_range: true,
        ..Default::default()
    })
}

/// 改调性。工程里存的是显示文本（`A 小调`），空串 = 未设置。
pub fn set_key(p: &mut Project, key: &str) -> Result<ChangeSet, EditError> {
    if p.key == key {
        return Ok(ChangeSet::default());
    }
    p.key = key.to_owned();
    Ok(ChangeSet {
        key: true,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::project::{Clip, ClipId, Instrument, Project, Track, TrackId};
    use motiflow_core::time::Tick;

    fn project() -> Project {
        Project::new(120.0, TimeSignature::new(4, 4), 8)
    }

    fn project_with_clip_at(bar: i64) -> Project {
        let mut project = project();
        let mut track = Track::new(TrackId(1), "T", Instrument::Unloaded);
        track
            .clips
            .push(Clip::new(ClipId(1), "c", Tick(bar * 3840), Tick(3840)));
        project.tracks.push(track);
        project
    }

    #[test]
    fn set_length_reports_out_of_range_and_flags_project_length() {
        let mut project = project_with_clip_at(6);

        let (report, changes) = set_length(&mut project, 4).unwrap();

        assert!(changes.project_length);
        assert_eq!(project.length, Tick(4 * 3840));
        assert_eq!(report.out_of_range_clips, 1);
        assert_eq!(
            project.tracks[0].clips[0].start,
            Tick(6 * 3840),
            "缩短长度不许搬片段"
        );
    }

    #[test]
    fn set_length_uses_the_bar_start_from_the_meter_map() {
        let mut project = project();
        let change = Tick(4 * 3840);
        project.meter.insert(change, TimeSignature::new(6, 8));

        let (_, changes) = set_length(&mut project, 6).unwrap();

        assert!(changes.project_length);
        assert_eq!(project.length, change + Tick(2 * 6 * 480));
    }

    #[test]
    fn set_length_rejects_out_of_range_bars() {
        for bars in [0, -1, MAX_PROJECT_BARS + 1] {
            let mut project = project();
            let before = project.length;
            assert_eq!(
                set_length(&mut project, bars).unwrap_err(),
                EditError::InvalidProjectLength(bars)
            );
            assert_eq!(project.length, before, "拒绝时工程不变");
        }
    }

    #[test]
    fn setting_the_same_length_reports_no_change() {
        let mut project = project();
        let (report, changes) = set_length(&mut project, 8).unwrap();
        assert!(changes.is_empty());
        assert_eq!(report.out_of_range_clips, 0);
    }

    #[test]
    fn trimming_a_stale_loop_reports_loop_range_even_if_the_length_is_unchanged() {
        // 载入的工程允许循环越界（`validate` 只要求 end > start）。
        let mut project = project();
        project.loop_range = Some((Tick(6 * 3840), Tick(10 * 3840)));

        let (_, changes) = set_length(&mut project, 8).unwrap();

        assert!(!changes.project_length, "长度没变");
        assert!(changes.loop_range, "循环被夹回来了，得报出来");
        assert_eq!(project.loop_range, Some((Tick(6 * 3840), Tick(8 * 3840))));
    }

    #[test]
    fn ensure_loop_range_rebuilds_a_missing_loop() {
        let mut project = project();
        project.loop_range = None;

        let changes = ensure_loop_range(&mut project).unwrap();

        assert!(changes.loop_range);
        assert_eq!(project.loop_range, Some((Tick::ZERO, Tick(8 * 3840))));

        // 已经有区间：什么都不改，也不占撤销层。
        assert!(ensure_loop_range(&mut project).unwrap().is_empty());
    }

    #[test]
    fn set_tempo_changes_the_first_segment() {
        let mut project = project();

        let changes = set_tempo(&mut project, 140.0).unwrap();

        assert!(changes.tempo_map);
        assert_eq!(project.tempo.bpm_at(Tick::ZERO), 140.0);
    }

    #[test]
    fn set_tempo_clamps_out_of_range_input() {
        let mut project = project();
        set_tempo(&mut project, 5000.0).unwrap();
        assert_eq!(project.tempo.bpm_at(Tick::ZERO), BPM_MAX);

        set_tempo(&mut project, -1.0).unwrap();
        assert_eq!(project.tempo.bpm_at(Tick::ZERO), BPM_MIN);
    }

    #[test]
    fn set_tempo_rejects_nan_and_leaves_the_project_alone() {
        let mut project = project();
        let before = project.clone();
        assert_eq!(
            set_tempo(&mut project, f64::NAN).unwrap_err(),
            EditError::InvalidTempo
        );
        assert_eq!(project, before);
    }

    #[test]
    fn setting_the_same_tempo_is_a_noop() {
        let mut project = project();
        assert!(set_tempo(&mut project, 120.0).unwrap().is_empty());
    }

    /// 改起始速度不能把后面的速度点抹掉（`set_constant` 以前会）。
    #[test]
    fn set_tempo_keeps_later_tempo_points() {
        let mut project = project();
        set_tempo_at(&mut project, Tick(4 * 3840), 60.0).unwrap();

        let changes = set_tempo(&mut project, 150.0).unwrap();

        assert!(changes.tempo_map);
        assert_eq!(project.tempo.bpm_at(Tick::ZERO), 150.0);
        assert_eq!(project.tempo.bpm_at(Tick(4 * 3840)), 60.0);
        assert_eq!(project.tempo.points().count(), 2);
    }

    /// 在任意 tick 设速度点；同 tick 再设就是覆盖，值没变是空 ChangeSet。
    #[test]
    fn set_tempo_at_inserts_and_overwrites() {
        let mut project = project();
        let at = Tick(2 * 3840);
        let changes = set_tempo_at(&mut project, at, 90.0).unwrap();
        assert!(changes.tempo_map);
        assert_eq!(project.tempo.bpm_at(at), 90.0);
        assert_eq!(project.tempo.bpm_at(Tick::ZERO), 120.0);

        set_tempo_at(&mut project, at, 100.0).unwrap();
        assert_eq!(project.tempo.bpm_at(at), 100.0);
        assert!(set_tempo_at(&mut project, at, 100.0).unwrap().is_empty());
    }

    /// 整表替换：内容一模一样时必须返回空 ChangeSet，否则每点一下都压一层撤销。
    #[test]
    fn set_tempo_points_is_a_noop_when_identical() {
        let mut project = project();
        set_tempo_at(&mut project, Tick(2 * 3840), 90.0).unwrap();
        let points: Vec<_> = project.tempo.points_with_curve().collect();

        assert!(set_tempo_points(&mut project, &points).unwrap().is_empty());

        // 改一个值就真的上报。
        let mut changed = points.clone();
        changed[1].1 = 80.0;
        assert!(set_tempo_points(&mut project, &changed).unwrap().tempo_map);
        assert_eq!(project.tempo.bpm_at(Tick(2 * 3840)), 80.0);
    }

    #[test]
    fn normalize_tempo_points_validates_tables_and_forces_the_last_curve_to_step() {
        let at = Tick(2 * 3840);
        assert_eq!(
            normalize_tempo_points(&[]).unwrap_err(),
            TempoPointsError::Empty
        );
        assert_eq!(
            normalize_tempo_points(&[(at, 90.0, Curve::Step)]).unwrap_err(),
            TempoPointsError::FirstPointNotZero { index: 0 }
        );
        let duplicate = [
            (Tick::ZERO, 90.0, Curve::Step),
            (Tick::ZERO, 100.0, Curve::Step),
        ];
        assert_eq!(
            normalize_tempo_points(&duplicate).unwrap_err(),
            TempoPointsError::NotIncreasing { index: 1 }
        );
        let descending = [
            (Tick::ZERO, 90.0, Curve::Step),
            (at, 100.0, Curve::Step),
            (Tick(3840), 110.0, Curve::Step),
        ];
        assert_eq!(
            normalize_tempo_points(&descending).unwrap_err(),
            TempoPointsError::NotIncreasing { index: 2 }
        );
        for bpm in [19.0, 401.0, f64::NAN, f64::INFINITY] {
            let only = [(Tick::ZERO, bpm, Curve::Step)];
            assert_eq!(
                normalize_tempo_points(&only).unwrap_err(),
                TempoPointsError::InvalidBpm { index: 0 },
                "bpm={bpm}"
            );
            let later = [(Tick::ZERO, 120.0, Curve::Step), (at, bpm, Curve::Step)];
            assert_eq!(
                normalize_tempo_points(&later).unwrap_err(),
                TempoPointsError::InvalidBpm { index: 1 },
                "bpm={bpm}"
            );
        }

        // 合法表：只有最后一点的 curve 被统一成 step，前面的形状原样保留。
        let points = [(Tick::ZERO, 120.0, Curve::Ramp), (at, 90.0, Curve::Ramp)];
        assert_eq!(
            normalize_tempo_points(&points).unwrap(),
            vec![(Tick::ZERO, 120.0, Curve::Ramp), (at, 90.0, Curve::Step)]
        );
    }

    /// 领域层自己拒绝坏表：失败时工程一个字节都不变，且错误带 point index。
    #[test]
    fn set_tempo_points_validates_at_the_domain_layer_without_touching_the_project() {
        let at = Tick(2 * 3840);
        let cases = [
            (vec![], TempoPointsError::Empty),
            (
                vec![(at, 90.0, Curve::Step)],
                TempoPointsError::FirstPointNotZero { index: 0 },
            ),
            (
                vec![
                    (Tick::ZERO, 90.0, Curve::Step),
                    (Tick::ZERO, 100.0, Curve::Step),
                ],
                TempoPointsError::NotIncreasing { index: 1 },
            ),
            (
                vec![(Tick::ZERO, 19.0, Curve::Step)],
                TempoPointsError::InvalidBpm { index: 0 },
            ),
            (
                vec![(Tick::ZERO, 401.0, Curve::Step)],
                TempoPointsError::InvalidBpm { index: 0 },
            ),
            (
                vec![(Tick::ZERO, f64::NAN, Curve::Step)],
                TempoPointsError::InvalidBpm { index: 0 },
            ),
        ];
        for (points, expected) in cases {
            let mut project = project();
            let before = project.clone();
            assert_eq!(
                set_tempo_points(&mut project, &points).unwrap_err(),
                EditError::InvalidTempoPoints(expected),
                "points={points:?}"
            );
            assert_eq!(project, before, "失败时速度表不能变");
        }
    }

    /// 末点 curve 归一化：同一张表只是末点形状不同 → no-op；中间 ramp 保留。
    #[test]
    fn set_tempo_points_normalizes_the_last_curve_and_keeps_middle_ramps() {
        let mut project = project();
        let at = Tick(2 * 3840);
        let later = Tick(4 * 3840);
        let points = [
            (Tick::ZERO, 100.0, Curve::Step),
            (at, 80.0, Curve::Ramp),
            (later, 90.0, Curve::Ramp),
        ];
        assert!(set_tempo_points(&mut project, &points).unwrap().tempo_map);
        let stored: Vec<_> = project.tempo.points_with_curve().collect();
        assert_eq!(stored[1].2, Curve::Ramp, "中间点 ramp 必须保留");
        assert_eq!(stored[2].2, Curve::Step, "末点必须归一化为 step");

        let mut same_last_ramp = points;
        same_last_ramp[2].2 = Curve::Ramp;
        assert!(
            set_tempo_points(&mut project, &same_last_ramp)
                .unwrap()
                .is_empty(),
            "仅末点 curve 不同不能制造隐藏提交"
        );
        assert_eq!(
            project.tempo.points_with_curve().collect::<Vec<_>>(),
            stored
        );
    }

    /// 过渡形状：`Step` ↔ `Ramp` 都能改，改完要上报 `tempo_map` 变化；
    /// 最后一段（后面没有点）和没有点的 tick 都是空操作。
    #[test]
    fn set_tempo_curve_switches_shape_and_reports_change() {
        let mut project = project();
        let at = Tick(2 * 3840);
        set_tempo_at(&mut project, at, 90.0).unwrap();

        let changes = set_tempo_curve(&mut project, Tick::ZERO, Curve::Ramp).unwrap();
        assert!(changes.tempo_map);
        assert_eq!(project.tempo.curve_at(Tick::ZERO), Some(Curve::Ramp));
        // 改状态之前记一下时长：渐变必须比匀速晚到。
        let ramp_sec = project.tempo.tick_to_sec(at);
        assert!(ramp_sec > 4.0, "120 → 90 渐慢要比匀速 4 秒长：{ramp_sec}");

        // 同一个形状再设一次是空操作。
        assert!(
            set_tempo_curve(&mut project, Tick::ZERO, Curve::Ramp)
                .unwrap()
                .is_empty()
        );

        // 改回阶梯：时长回到匀速。
        let changes = set_tempo_curve(&mut project, Tick::ZERO, Curve::Step).unwrap();
        assert!(changes.tempo_map);
        assert!((project.tempo.tick_to_sec(at) - 4.0).abs() < 1e-9);

        // 最后一个点后面没有段，改不动。
        assert!(
            set_tempo_curve(&mut project, at, Curve::Ramp)
                .unwrap()
                .is_empty()
        );
        // 没有速度点的 tick 也改不动。
        assert!(
            set_tempo_curve(&mut project, Tick(999), Curve::Ramp)
                .unwrap()
                .is_empty()
        );
    }

    /// 没有速度点时，哪怕输入值等于继承的 BPM，也要真的建一个点。
    #[test]
    fn set_tempo_at_creates_a_point_even_when_bpm_matches_inherited() {
        let mut project = project();
        let at = Tick(2 * 3840);
        let before = project.tempo.points().count();
        let changes = set_tempo_at(&mut project, at, 120.0).unwrap();
        assert!(changes.tempo_map, "同值但没点：必须插入并上报变化");
        assert_eq!(project.tempo.points().count(), before + 1);
        // 点已经存在、值也一样，才是空操作。
        assert!(set_tempo_at(&mut project, at, 120.0).unwrap().is_empty());
    }

    /// 删速度点：tick 0 删不掉，别的删了之后回到前一段速度。
    #[test]
    fn remove_tempo_at_only_deletes_real_points() {
        let mut project = project();
        let at = Tick(2 * 3840);
        set_tempo_at(&mut project, at, 90.0).unwrap();

        assert!(
            remove_tempo_at(&mut project, Tick::ZERO)
                .unwrap()
                .is_empty()
        );
        let changes = remove_tempo_at(&mut project, at).unwrap();
        assert!(changes.tempo_map);
        assert_eq!(project.tempo.bpm_at(at), 120.0);
        assert!(remove_tempo_at(&mut project, at).unwrap().is_empty());
    }

    #[test]
    fn set_time_signature_reports_meter_map() {
        let mut project = project();

        let changes = set_time_signature(&mut project, TimeSignature::new(6, 8)).unwrap();

        assert!(changes.meter_map);
        assert_eq!(project.meter.ts_at(Tick::ZERO), TimeSignature::new(6, 8));
    }

    /// 顶栏改起始拍号只覆盖 tick 0，后面的变化点必须保留。
    #[test]
    fn set_time_signature_keeps_later_meter_points() {
        let mut project = project();
        let at = Tick(4 * 3840);
        set_time_signature_at(&mut project, at, TimeSignature::new(3, 4)).unwrap();

        let changes = set_time_signature(&mut project, TimeSignature::new(6, 8)).unwrap();

        assert!(changes.meter_map);
        assert_eq!(project.meter.ts_at(Tick::ZERO), TimeSignature::new(6, 8));
        assert_eq!(project.meter.ts_at(at), TimeSignature::new(3, 4));
        assert_eq!(project.meter.points().count(), 2);
    }

    /// 小节线上可以建点/覆盖；同值但没有显式点时也要建立锚点。
    #[test]
    fn set_time_signature_at_inserts_overwrites_and_anchors() {
        let mut edited = project();
        let at = Tick(2 * 3840);
        let changes = set_time_signature_at(&mut edited, at, TimeSignature::new(3, 4)).unwrap();
        assert!(changes.meter_map);
        assert_eq!(edited.meter.ts_at(at), TimeSignature::new(3, 4));
        assert_eq!(edited.meter.ts_at(Tick::ZERO), TimeSignature::new(4, 4));

        set_time_signature_at(&mut edited, at, TimeSignature::new(6, 8)).unwrap();
        assert_eq!(edited.meter.ts_at(at), TimeSignature::new(6, 8));
        assert!(
            set_time_signature_at(&mut edited, at, TimeSignature::new(6, 8))
                .unwrap()
                .is_empty()
        );

        let mut anchored = project();
        let before = anchored.meter.points().count();
        let changes = set_time_signature_at(&mut anchored, at, TimeSignature::new(4, 4)).unwrap();
        assert!(changes.meter_map, "同值但没点：必须插入并上报变化");
        assert_eq!(anchored.meter.points().count(), before + 1);
        assert!(
            set_time_signature_at(&mut anchored, at, TimeSignature::new(4, 4))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn meter_changes_require_a_valid_signature_on_a_bar_line() {
        let mut project = project();
        let before = project.clone();
        for at in [Tick(-1), Tick(960)] {
            assert_eq!(
                set_time_signature_at(&mut project, at, TimeSignature::new(3, 4)).unwrap_err(),
                EditError::MeterChangeOffBarLine
            );
            assert_eq!(project, before);
        }
        assert_eq!(
            set_time_signature_at(&mut project, Tick(3840), TimeSignature::new(0, 4)).unwrap_err(),
            EditError::InvalidTimeSignature
        );
        assert_eq!(project, before);
    }

    /// 删拍号点：tick 0 删不掉，别的删了之后回到前一段拍号。
    #[test]
    fn remove_time_signature_at_only_deletes_real_points() {
        let mut project = project();
        let at = Tick(2 * 3840);
        set_time_signature_at(&mut project, at, TimeSignature::new(3, 4)).unwrap();

        assert!(
            remove_time_signature_at(&mut project, Tick::ZERO)
                .unwrap()
                .is_empty()
        );
        let changes = remove_time_signature_at(&mut project, at).unwrap();
        assert!(changes.meter_map);
        assert_eq!(project.meter.ts_at(at), TimeSignature::new(4, 4));
        assert!(
            remove_time_signature_at(&mut project, at)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn invalid_time_signature_is_rejected() {
        let mut project = project();
        let before = project.clone();
        assert_eq!(
            set_time_signature(&mut project, TimeSignature::new(0, 4)).unwrap_err(),
            EditError::InvalidTimeSignature
        );
        assert_eq!(project, before);
    }

    #[test]
    fn set_key_only_touches_the_text() {
        let mut project = project();

        let changes = set_key(&mut project, "A 小调").unwrap();

        assert!(changes.key);
        assert!(!changes.tempo_map && !changes.meter_map);
        assert_eq!(project.key, "A 小调");
        assert!(set_key(&mut project, "A 小调").unwrap().is_empty());
    }

    #[test]
    fn set_time_signature_points_rebuilds_the_map_and_is_a_noop_when_identical() {
        let mut project = project();
        let points = [
            (Tick::ZERO, TimeSignature::new(4, 4)),
            (Tick(2 * 3840), TimeSignature::new(3, 4)),
        ];

        let changes = set_time_signature_points(&mut project, &points).unwrap();

        assert!(changes.meter_map);
        assert_eq!(project.meter.points().collect::<Vec<_>>(), points.to_vec());
        assert_eq!(
            project.meter.ts_at(Tick(2 * 3840)),
            TimeSignature::new(3, 4)
        );
        // 3/4 从第 3 小节起：下一个小节线是 7680 + 2880。
        assert_eq!(project.meter.bar_start(3), Some(Tick(2 * 3840 + 2880)));

        // 同表 no-op：不产 ChangeSet，表值也不动。
        assert!(
            set_time_signature_points(&mut project, &points)
                .unwrap()
                .is_empty()
        );
        assert_eq!(project.meter.points().collect::<Vec<_>>(), points.to_vec());
    }

    #[test]
    fn set_time_signature_points_rejects_bad_tables_without_touching_the_project() {
        let cases = [
            (vec![], MeterPointsError::Empty),
            (
                vec![(Tick(3840), TimeSignature::new(4, 4))],
                MeterPointsError::FirstPointNotZero { index: 0 },
            ),
            (
                vec![
                    (Tick::ZERO, TimeSignature::new(4, 4)),
                    (Tick::ZERO, TimeSignature::new(3, 4)),
                ],
                MeterPointsError::NotIncreasing { index: 1 },
            ),
            (
                vec![
                    (Tick::ZERO, TimeSignature::new(4, 4)),
                    (Tick(2 * 3840), TimeSignature::new(5, 7)),
                ],
                MeterPointsError::InvalidTimeSignature { index: 1 },
            ),
            (
                // 3/4 从第 3 小节起后，旧 4/4 表的 3*3840 落在新表小节中间。
                vec![
                    (Tick::ZERO, TimeSignature::new(4, 4)),
                    (Tick(2 * 3840), TimeSignature::new(3, 4)),
                    (Tick(3 * 3840), TimeSignature::new(4, 4)),
                ],
                MeterPointsError::OffBarLine {
                    index: 2,
                    at: Tick(3 * 3840),
                },
            ),
        ];
        for (points, expected) in cases {
            let mut project = project();
            let before = project.clone();
            assert_eq!(
                set_time_signature_points(&mut project, &points).unwrap_err(),
                EditError::InvalidMeterPoints(expected),
                "points={points:?}"
            );
            assert_eq!(project, before, "失败时拍号表不能变");
        }
    }

    #[test]
    fn set_loop_range_sets_clears_and_reports_only_real_changes() {
        let mut project = project();
        assert_eq!(project.loop_range, Some((Tick::ZERO, Tick(8 * 3840))));

        let changes = set_loop_range(&mut project, Some((Tick(3840), Tick(7680)))).unwrap();
        assert!(changes.loop_range);
        assert_eq!(project.loop_range, Some((Tick(3840), Tick(7680))));
        assert!(
            set_loop_range(&mut project, Some((Tick(3840), Tick(7680))))
                .unwrap()
                .is_empty()
        );

        let cleared = set_loop_range(&mut project, None).unwrap();
        assert!(cleared.loop_range);
        assert_eq!(project.loop_range, None);
        assert!(set_loop_range(&mut project, None).unwrap().is_empty());
    }

    #[test]
    fn set_loop_range_rejects_invalid_ranges_without_touching_the_project() {
        let cases = [
            (
                Some((Tick(-1), Tick(3840))),
                LoopRangeIssue::NegativeStart { start: Tick(-1) },
            ),
            (
                Some((Tick(3840), Tick(3840))),
                LoopRangeIssue::EndNotAfterStart {
                    start: Tick(3840),
                    end: Tick(3840),
                },
            ),
            (
                Some((Tick(3840), Tick(9 * 3840))),
                LoopRangeIssue::EndBeyondLength {
                    end: Tick(9 * 3840),
                    length: Tick(8 * 3840),
                },
            ),
        ];
        for (range, issue) in cases {
            let mut project = project();
            let before = project.clone();
            assert_eq!(
                set_loop_range(&mut project, range).unwrap_err(),
                EditError::InvalidLoopRange(issue)
            );
            assert_eq!(project, before, "失败时循环区间不能变");
        }
    }
}
