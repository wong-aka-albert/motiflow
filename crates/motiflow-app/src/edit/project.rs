//! 工程级的纯编辑：速度、拍号、调性，以及速度/拍号变化点。
//!
//! 和 `notes` / `clips` / `tracks` 一样：只改工程、先校验后动手、返回事实。

use motiflow_core::project::{LengthReport, MAX_PROJECT_BARS, MIN_PROJECT_BARS, Project};
use motiflow_core::time::{BPM_MAX, BPM_MIN, Curve, Tick, TimeSignature};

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

/// 整表替换速度点（车道里拖动时每帧重写）。
///
/// 校验规则在 [`motiflow_core::time::TempoMap::set_points`] 里只有一份；
/// 这里只负责把它翻译成 `ChangeSet`。
pub fn set_tempo_points(
    p: &mut Project,
    points: &[(Tick, f64, Curve)],
) -> Result<ChangeSet, EditError> {
    // 同值短路：整表一样就什么都别做，否则每点一下都会压一层撤销。
    // 这条和 `set_tempo_at` / `set_tempo_curve` 保持一致，也让
    // `Session::apply` 的「ChangeSet 必须非空」断言真正生效。
    if p.tempo.points_with_curve().eq(points.iter().copied()) {
        return Ok(ChangeSet::default());
    }
    if !p.tempo.set_points(points) {
        return Err(EditError::InvalidTempo);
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
}
