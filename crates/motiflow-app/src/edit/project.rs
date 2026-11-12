//! 工程级的纯编辑：速度、拍号、调性这些「整份工程一个值」的东西。
//!
//! 和 `notes` / `clips` / `tracks` 一样：只改工程、先校验后动手、返回事实。

use motiflow_core::project::{LengthReport, MAX_PROJECT_BARS, MIN_PROJECT_BARS, Project};
use motiflow_core::time::{BPM_MAX, BPM_MIN, MeterMap, Tick, TimeSignature};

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
    Ok(ChangeSet {
        tempo_map: true,
        ..Default::default()
    })
}

/// 改拍号。MVP 只有一段拍号（整首一个），所以直接换成常量表。
pub fn set_time_signature(p: &mut Project, ts: TimeSignature) -> Result<ChangeSet, EditError> {
    if !ts.is_valid() {
        return Err(EditError::InvalidTimeSignature);
    }
    if p.meter.ts_at(motiflow_core::time::Tick::ZERO) == ts {
        return Ok(ChangeSet::default());
    }
    p.meter = MeterMap::constant(ts);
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
    let bar = p.meter.ts_at(Tick::ZERO).ticks_per_bar().max(1);
    let before = p.length;
    let before_loop = p.loop_range;
    let report = p.set_length(Tick(bars * bar));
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
