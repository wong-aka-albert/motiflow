//! 轨道混音自动化（X4）：音量 / 声像，时间是工程绝对 tick。
//!
//! 与片段里的 CC 不同：自动化属于 `Track`，移动/裁剪/删除片段都不碰它。
//! 首版只做 Read + 手工断点，没有 Write/Touch/Latch；推子仍是手动基准值，
//! 有线道点时由自动化值在播放时接管（见 `Track::automation_at`）。

use motiflow_core::performance::{
    AutomationPoint, AutomationTarget, TrackAutomationLane, validate_automation,
};
use motiflow_core::project::{Project, TrackId};

use super::{ChangeSet, EditError};

/// 用一组新断点替换某轨某条自动化车道。
///
/// - 同 tick 的后一个点覆盖前一个（UI 点击同位置就是改值）；
/// - 空列表 = 删掉这条车道，播放时回落到推子/声像的手动值；
/// - 内容没变返回空 `ChangeSet`，不占撤销。
pub fn set_points(
    p: &mut Project,
    track: TrackId,
    target: AutomationTarget,
    points: Vec<AutomationPoint>,
) -> Result<ChangeSet, EditError> {
    let Some(track) = p.track_mut(track) else {
        return Err(EditError::TrackMissing(track));
    };

    let mut sorted = points;
    sorted.sort_by_key(|point| point.at.0);
    let mut cleaned: Vec<AutomationPoint> = Vec::with_capacity(sorted.len());
    for point in sorted {
        if cleaned.last().is_some_and(|last| last.at == point.at) {
            cleaned.pop();
        }
        cleaned.push(point);
    }

    let lane = TrackAutomationLane {
        target,
        points: cleaned,
    };
    validate_automation(std::slice::from_ref(&lane)).map_err(EditError::InvalidAutomation)?;

    let before = track
        .automation_lane(target)
        .map_or_else(Vec::new, |lane| lane.points.clone());
    if before == lane.points {
        return Ok(ChangeSet::default());
    }

    track.automation.retain(|lane| lane.target != target);
    if !lane.points.is_empty() {
        track.automation.push(lane);
    }
    // 存盘顺序固定：音量在前、声像在后，和 UI 的车道顺序一致。
    track.automation.sort_by_key(|lane| lane.target.index());
    Ok(ChangeSet::automation_changed(track.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::TrackChange;
    use crate::edit::testing::project_with;
    use motiflow_core::project::{ClipId, TrackId};
    use motiflow_core::time::Tick;

    fn point(at: i64, value: f32) -> AutomationPoint {
        AutomationPoint {
            at: Tick(at),
            value,
            shape: motiflow_core::performance::AutomationShape::Linear,
        }
    }

    #[test]
    fn set_points_creates_sorts_and_replaces_a_lane() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let id = TrackId(1);
        let changes = set_points(
            &mut project,
            id,
            AutomationTarget::Volume,
            vec![point(960, 0.3), point(0, 1.0)],
        )
        .unwrap();
        assert_eq!(changes.tracks, vec![TrackChange::AutomationChanged { id }]);

        let lane = project
            .track(id)
            .unwrap()
            .automation_lane(AutomationTarget::Volume)
            .unwrap();
        assert_eq!(
            lane.points
                .iter()
                .map(|p| (p.at.0, p.value))
                .collect::<Vec<_>>(),
            vec![(0, 1.0), (960, 0.3)]
        );

        // 同 tick 后一个点覆盖前一个。
        set_points(
            &mut project,
            id,
            AutomationTarget::Volume,
            vec![point(0, 0.5), point(0, 0.8), point(960, 0.3)],
        )
        .unwrap();
        let lane = project
            .track(id)
            .unwrap()
            .automation_lane(AutomationTarget::Volume)
            .unwrap();
        assert_eq!(lane.points.len(), 2);
        assert_eq!(lane.points[0].value, 0.8);
    }

    #[test]
    fn empty_points_remove_the_lane_so_the_fader_takes_over() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let id = TrackId(1);
        set_points(
            &mut project,
            id,
            AutomationTarget::Pan,
            vec![point(0, -1.0), point(480, 1.0)],
        )
        .unwrap();
        assert!(
            project
                .track(id)
                .unwrap()
                .automation_lane(AutomationTarget::Pan)
                .is_some()
        );
        let changes = set_points(&mut project, id, AutomationTarget::Pan, Vec::new()).unwrap();
        assert_eq!(changes.tracks, vec![TrackChange::AutomationChanged { id }]);
        assert!(
            project
                .track(id)
                .unwrap()
                .automation_lane(AutomationTarget::Pan)
                .is_none()
        );
    }

    #[test]
    fn invalid_points_are_rejected_without_touching_the_project() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let before = project.clone();
        let err = set_points(
            &mut project,
            TrackId(1),
            AutomationTarget::Volume,
            vec![point(0, 1.5)],
        )
        .unwrap_err();
        assert!(matches!(err, EditError::InvalidAutomation(_)));
        assert_eq!(project, before);
    }

    #[test]
    fn missing_track_errors_and_keeps_the_project() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let before = project.clone();
        let err = set_points(
            &mut project,
            TrackId(9),
            AutomationTarget::Volume,
            vec![point(0, 0.5)],
        )
        .unwrap_err();
        assert_eq!(err, EditError::TrackMissing(TrackId(9)));
        assert_eq!(project, before);
    }

    #[test]
    fn automation_is_not_owned_by_any_clip() {
        // 自动化仅挂在 Track 上；删掉全部片段后它仍然在。
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let id = TrackId(1);
        set_points(
            &mut project,
            id,
            AutomationTarget::Volume,
            vec![point(0, 0.25), point(960, 0.75)],
        )
        .unwrap();
        project.tracks[0].clips.clear();
        assert_eq!(
            project
                .track(id)
                .unwrap()
                .automation_lane(AutomationTarget::Volume)
                .unwrap()
                .points
                .len(),
            2
        );
    }
}
