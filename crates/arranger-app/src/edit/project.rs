//! 工程级的纯编辑：速度、拍号、调性这些「整份工程一个值」的东西。
//!
//! 和 `notes` / `clips` / `tracks` 一样：只改工程、先校验后动手、返回事实。

use arranger_core::project::Project;
use arranger_core::time::{BPM_MAX, BPM_MIN, MeterMap, TimeSignature};

use super::{ChangeSet, EditError};

/// 改速度。MVP 没有速度轨：只改第一段（`set_constant`）。
///
/// 超出 [`BPM_MIN`, `BPM_MAX`] 的输入按边界夹取——UI 的输入框允许手打任意数字，
/// 夹取规则只能有一份，放在这里。
pub fn set_tempo(p: &mut Project, bpm: f64) -> Result<ChangeSet, EditError> {
    if !bpm.is_finite() {
        return Err(EditError::InvalidTempo);
    }
    let bpm = bpm.clamp(BPM_MIN, BPM_MAX);
    if (p.tempo.bpm_at(arranger_core::time::Tick::ZERO) - bpm).abs() < 1e-9 {
        return Ok(ChangeSet::default());
    }
    p.tempo.set_constant(bpm);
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
    if p.meter.ts_at(arranger_core::time::Tick::ZERO) == ts {
        return Ok(ChangeSet::default());
    }
    p.meter = MeterMap::constant(ts);
    Ok(ChangeSet {
        meter_map: true,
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
    use arranger_core::project::Project;
    use arranger_core::time::Tick;

    fn project() -> Project {
        Project::new(120.0, TimeSignature::new(4, 4), 8)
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
