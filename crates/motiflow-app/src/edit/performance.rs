//! 片段内 CC / Pitch Bend 的纯编辑。
//!
//! 车道编辑统一用「重建整条车道」：画笔、拖整组、删除都先得到一份新的
//! 车道事件表，再交给 [`set_lane`]。这样不会出现按索引删了一半、下标全错的
//! 中间状态，也能直接复用 `motiflow_core::performance::replace_lane`。

use motiflow_core::performance::{ExpressionTarget, PerformanceEvent, sort_by_at, validate};
use motiflow_core::project::{ClipRef, Note, Project};
use motiflow_core::time::Tick;

use super::{ChangeSet, EditError, NoteChange, PerformanceChange};

fn invalid(reason: impl Into<String>) -> EditError {
    EditError::InvalidPerformance(reason.into())
}

/// 用一份新事件表替换一条车道。其它车道不受影响。
///
/// 值域/负 tick 先校验（非法数据不写进工程）；排序用稳定排序，
/// 同一 tick 的顺序由调用方给出。内容没变时返回空 `ChangeSet`。
pub fn set_lane(
    p: &mut Project,
    at: ClipRef,
    target: ExpressionTarget,
    events: Vec<PerformanceEvent>,
) -> Result<ChangeSet, EditError> {
    let Some(clip) = p.clip_mut(at) else {
        return Err(EditError::ClipMissing(at));
    };
    for event in &events {
        if !target.matches(&event.kind) {
            return Err(invalid(format!("{} 车道里混进了别的事件", target.label())));
        }
    }
    let mut events = events;
    sort_by_at(&mut events);
    validate(&events).map_err(invalid)?;

    let before: Vec<PerformanceEvent> = clip
        .performance
        .iter()
        .copied()
        .filter(|event| target.matches(&event.kind))
        .collect();
    if before == events {
        return Ok(ChangeSet::default());
    }
    motiflow_core::performance::replace_lane(&mut clip.performance, target, events);
    let mut changes = ChangeSet::performance_changed(at.clip);
    if let Some(change) = changes.performance.first_mut() {
        // 整条车道换掉（画笔可能插在中间），旧下标一律不可信。
        change.selection_invalidated = true;
    }
    Ok(changes)
}

/// 改一条已有演奏事件的数值（双击输入框用）。`index` 是 `clip.performance` 全局下标。
pub fn set_event_value(
    p: &mut Project,
    at: ClipRef,
    index: usize,
    value: i16,
) -> Result<ChangeSet, EditError> {
    let Some(clip) = p.clip(at) else {
        return Err(EditError::ClipMissing(at));
    };
    let Some(event) = clip.performance.get(index).copied() else {
        return Err(EditError::PerformanceOutOfRange { at, index });
    };
    let Some(target) = ExpressionTarget::ALL
        .into_iter()
        .find(|target| target.matches(&event.kind))
    else {
        return Err(invalid("事件不属于可编辑的表情车道"));
    };
    let Some(replacement) = target.event(event.at, value) else {
        return Err(invalid(format!(
            "{} 的值必须在 {}..={}",
            target.label(),
            value_floor(target),
            value_ceiling(target)
        )));
    };
    let mut lane: Vec<PerformanceEvent> = clip
        .performance
        .iter()
        .copied()
        .filter(|event| target.matches(&event.kind))
        .collect();
    // 在车道里找到同一个事件：同 tick 可能有多条（保序数据），按全局下标定位。
    let lane_index = clip.performance[..index]
        .iter()
        .filter(|event| target.matches(&event.kind))
        .count();
    if lane_index >= lane.len() {
        return Err(EditError::PerformanceOutOfRange { at, index });
    }
    lane[lane_index] = replacement;
    set_lane(p, at, target, lane)
}

fn value_floor(target: ExpressionTarget) -> i16 {
    match target {
        ExpressionTarget::PitchBend => motiflow_core::performance::PITCH_BEND_MIN,
        ExpressionTarget::Sustain | ExpressionTarget::Modulation | ExpressionTarget::Expression => {
            0
        }
    }
}

fn value_ceiling(target: ExpressionTarget) -> i16 {
    match target {
        ExpressionTarget::PitchBend => motiflow_core::performance::PITCH_BEND_MAX,
        ExpressionTarget::Sustain | ExpressionTarget::Modulation | ExpressionTarget::Expression => {
            127
        }
    }
}

/// 删除一条车道里指定的事件。`indices` 是 **`clip.performance` 的全局下标**，
/// 越界或指到别的车道时整批不删（先校验、后动手）。
pub fn delete_events(
    p: &mut Project,
    at: ClipRef,
    target: ExpressionTarget,
    indices: &[usize],
) -> Result<(usize, ChangeSet), EditError> {
    let Some(clip) = p.clip_mut(at) else {
        return Err(EditError::ClipMissing(at));
    };
    let mut targets = indices.to_vec();
    targets.sort_unstable();
    targets.dedup();
    for index in &targets {
        let Some(event) = clip.performance.get(*index) else {
            return Err(EditError::PerformanceOutOfRange { at, index: *index });
        };
        if !target.matches(&event.kind) {
            return Err(EditError::PerformanceOutOfRange { at, index: *index });
        }
    }
    if targets.is_empty() {
        return Ok((0, ChangeSet::default()));
    }
    let count = targets.len();
    for index in targets.into_iter().rev() {
        clip.performance.remove(index);
    }
    let mut changes = ChangeSet::performance_changed(at.clip);
    if let Some(change) = changes.performance.first_mut() {
        change.selection_invalidated = true;
    }
    Ok((count, changes))
}

/// 改一段音符的力度。只动选中的下标；值夹到 1..=127（0 会让音符静音）。
pub fn set_velocity(
    p: &mut Project,
    at: ClipRef,
    indices: &[usize],
    velocity: u8,
) -> Result<(usize, ChangeSet), EditError> {
    let velocity = velocity.clamp(1, 127);
    let values: Vec<(usize, u8)> = indices.iter().map(|index| (*index, velocity)).collect();
    set_velocities(p, at, &values)
}

/// 按「每个音符各自的值」改力度（整组拖动时每个音的偏移量不同）。
pub fn set_velocities(
    p: &mut Project,
    at: ClipRef,
    values: &[(usize, u8)],
) -> Result<(usize, ChangeSet), EditError> {
    let Some(clip) = p.clip_mut(at) else {
        return Err(EditError::ClipMissing(at));
    };
    for (index, _) in values {
        if *index >= clip.notes.len() {
            return Err(EditError::NoteOutOfRange { at, index: *index });
        }
    }
    let mut changed = 0;
    for (index, velocity) in values.iter().copied() {
        if let Some(note) = clip.notes.get_mut(index) {
            let velocity = velocity.clamp(1, 127);
            if note.velocity != velocity {
                note.velocity = velocity;
                changed += 1;
            }
        }
    }
    if changed == 0 {
        return Ok((0, ChangeSet::default()));
    }
    Ok((
        changed,
        ChangeSet {
            notes: vec![NoteChange {
                clip: at.clip,
                selection_invalidated: false,
            }],
            ..Default::default()
        },
    ))
}

/// 整块替换 MIDI 片段内容。ID / 起点 / 名字 / **长度**都不动。
///
/// 这个签名刻意不接收 length：Agent 的 `clip_write` 从类型边界上就不可能把
/// 内容长度误当成片段的新时间线长度。音频片段也在领域层拒绝，不能只靠 API 拦截。
pub fn set_clip_content(
    p: &mut Project,
    at: ClipRef,
    notes: Vec<Note>,
    performance: Vec<PerformanceEvent>,
) -> Result<ChangeSet, EditError> {
    replace_content(p, at, notes, performance, None)
}

/// 录音收尾专用的「内容 + 长度」入口。只有这条路径能同时改长度，并显式
/// 产生 `ClipChange::Resized`；普通内容替换不能复用它冒充摆放编辑。
pub fn set_recorded_clip_content(
    p: &mut Project,
    at: ClipRef,
    notes: Vec<Note>,
    performance: Vec<PerformanceEvent>,
    length: Tick,
) -> Result<ChangeSet, EditError> {
    if length <= Tick::ZERO {
        return Err(EditError::InvalidClipLength(at));
    }
    replace_content(p, at, notes, performance, Some(length))
}

fn replace_content(
    p: &mut Project,
    at: ClipRef,
    notes: Vec<Note>,
    performance: Vec<PerformanceEvent>,
    length: Option<Tick>,
) -> Result<ChangeSet, EditError> {
    let Some(clip) = p.clip(at) else {
        return Err(EditError::ClipMissing(at));
    };
    if clip.audio.is_some() {
        return Err(EditError::ClipKindMismatch {
            track: at.track,
            audio: true,
        });
    }
    validate(&performance).map_err(invalid)?;
    let notes_changed = clip.notes != notes;
    let performance_changed = clip.performance != performance;
    let resized = length.is_some_and(|length| length != clip.length);
    if !notes_changed && !performance_changed && !resized {
        return Ok(ChangeSet::default());
    }

    let mut changes = ChangeSet::default();
    let clip = p.clip_mut(at).expect("上面刚查过片段存在");
    if notes_changed {
        clip.notes = notes;
        changes.notes.push(NoteChange {
            clip: at.clip,
            selection_invalidated: true,
        });
    }
    if performance_changed {
        clip.performance = performance;
        changes.performance.push(PerformanceChange {
            clip: at.clip,
            selection_invalidated: true,
        });
    }
    if let Some(length) = length.filter(|_| resized) {
        clip.length = length;
        changes.clips.push(super::ClipChange::Resized { at });
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::testing::{at, project_with};
    use motiflow_core::performance::{CC_MODULATION, CC_SUSTAIN, PerformanceKind};
    use motiflow_core::project::{ClipId, TrackId};

    fn cc(tick: i64, controller: u8, value: u8) -> PerformanceEvent {
        PerformanceEvent::new(
            Tick(tick),
            PerformanceKind::control_change(controller, value).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn set_lane_only_touches_its_target_and_reports_the_clip() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().performance =
            vec![cc(0, CC_SUSTAIN, 127), cc(0, CC_MODULATION, 10)];

        let changes = set_lane(
            &mut project,
            clip,
            ExpressionTarget::Modulation,
            vec![cc(240, CC_MODULATION, 20)],
        )
        .unwrap();

        assert_eq!(changes.performance.len(), 1);
        assert!(changes.performance[0].selection_invalidated);
        let events = &project.clip(clip).unwrap().performance;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], cc(0, CC_SUSTAIN, 127));
        assert_eq!(events[1], cc(240, CC_MODULATION, 20));
    }

    #[test]
    fn set_lane_is_a_noop_when_nothing_changed() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().performance = vec![cc(0, CC_SUSTAIN, 127)];
        let changes = set_lane(
            &mut project,
            clip,
            ExpressionTarget::Sustain,
            vec![cc(0, CC_SUSTAIN, 127)],
        )
        .unwrap();
        assert!(changes.is_empty());
    }

    #[test]
    fn set_lane_rejects_events_from_another_lane() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        let err = set_lane(
            &mut project,
            clip,
            ExpressionTarget::Sustain,
            vec![cc(0, CC_MODULATION, 10)],
        )
        .unwrap_err();
        assert!(matches!(err, EditError::InvalidPerformance(_)));
        assert!(project.clip(clip).unwrap().performance.is_empty());
    }

    #[test]
    fn delete_events_checks_every_index_before_removing() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().performance =
            vec![cc(0, CC_SUSTAIN, 127), cc(240, CC_SUSTAIN, 0)];

        // 第二个下标越界（指到别的车道同理）→ 一个都不删。
        let err =
            delete_events(&mut project, clip, ExpressionTarget::Sustain, &[0, 9]).unwrap_err();
        assert_eq!(err, EditError::PerformanceOutOfRange { at: clip, index: 9 });
        assert_eq!(project.clip(clip).unwrap().performance.len(), 2);

        let (count, changes) =
            delete_events(&mut project, clip, ExpressionTarget::Sustain, &[1, 0]).unwrap();
        assert_eq!(count, 2);
        assert_eq!(changes.performance.len(), 1);
        assert!(project.clip(clip).unwrap().performance.is_empty());
    }

    #[test]
    fn velocity_edits_clamp_and_skip_unchanged_notes() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().notes = vec![
            Note {
                at: Tick(0),
                key: 60,
                velocity: 100,
                length: Tick(120),
            },
            Note {
                at: Tick(240),
                key: 62,
                velocity: 100,
                length: Tick(120),
            },
        ];
        let (changed, changes) = set_velocity(&mut project, clip, &[0, 1], 0).unwrap();
        assert_eq!(changed, 2);
        assert_eq!(changes.notes.len(), 1);
        assert_eq!(project.clip(clip).unwrap().notes[0].velocity, 1);
        // 再设同一个值：没有变化，不占撤销。
        let (changed, changes) = set_velocity(&mut project, clip, &[0], 1).unwrap();
        assert_eq!(changed, 0);
        assert!(changes.is_empty());
    }

    #[test]
    fn set_clip_content_replaces_content_without_accepting_a_new_length() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        let original_length = project.clip(clip).unwrap().length;
        project.clip_mut(clip).unwrap().performance = vec![cc(0, CC_SUSTAIN, 127)];
        project.clip_mut(clip).unwrap().notes.push(Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 90,
            length: Tick(240),
        });
        let changes =
            set_clip_content(&mut project, clip, Vec::new(), vec![cc(0, CC_SUSTAIN, 0)]).unwrap();
        assert_eq!(changes.notes.len(), 1);
        assert_eq!(changes.performance.len(), 1);
        assert!(changes.clips.is_empty());
        let stored = project.clip(clip).unwrap();
        assert_eq!(stored.length, original_length);
        assert!(stored.notes.is_empty());
        assert_eq!(stored.performance, vec![cc(0, CC_SUSTAIN, 0)]);
    }

    #[test]
    fn recorded_content_is_the_only_content_entry_that_reports_resize() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        let changes =
            set_recorded_clip_content(&mut project, clip, Vec::new(), Vec::new(), Tick(1920))
                .unwrap();
        assert_eq!(project.clip(clip).unwrap().length, Tick(1920));
        assert_eq!(
            changes.clips,
            vec![crate::edit::ClipChange::Resized { at: clip }]
        );
        assert!(changes.notes.is_empty());
        assert!(changes.performance.is_empty());
    }

    #[test]
    fn content_replacement_rejects_audio_without_mutating_it() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().audio = Some(motiflow_core::project::AudioClip::empty());
        let before = project.clone();
        let error = set_clip_content(
            &mut project,
            clip,
            vec![Note {
                at: Tick::ZERO,
                key: 60,
                velocity: 90,
                length: Tick(240),
            }],
            Vec::new(),
        )
        .unwrap_err();
        assert_eq!(
            error,
            EditError::ClipKindMismatch {
                track: TrackId(1),
                audio: true
            }
        );
        assert_eq!(project, before);
    }
}
