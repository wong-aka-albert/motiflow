//! 音符的纯编辑。

use std::ops::Range;

use motiflow_core::project::{ClipRef, Note, Project};
use motiflow_core::time::Tick;

use super::{ChangeSet, EditError, NoteChange};

/// 在片段末尾追加一批音符，返回它们在片段内的下标区间。
///
/// 粘贴走这里：新音符排在最后，调用方拿返回的区间去设选择。
pub fn insert_notes(
    p: &mut Project,
    at: ClipRef,
    notes: &[Note],
) -> Result<(Range<usize>, ChangeSet), EditError> {
    let Some(clip) = p.clip_mut(at) else {
        return Err(EditError::ClipMissing(at));
    };
    if notes.is_empty() {
        return Ok((0..0, ChangeSet::default()));
    }
    let first = clip.notes.len();
    clip.notes.extend_from_slice(notes);
    Ok((
        first..first + notes.len(),
        ChangeSet::notes_changed(at.clip),
    ))
}

/// 删除片段内的一批音符。下标可乱序、可重复，返回实际删掉几个。
///
/// **先校验后动手**：有一个下标越界就整批不删，工程保持原样。
pub fn delete_notes(
    p: &mut Project,
    at: ClipRef,
    indices: &[usize],
) -> Result<(usize, ChangeSet), EditError> {
    let Some(clip) = p.clip(at) else {
        return Err(EditError::ClipMissing(at));
    };
    let mut targets = indices.to_vec();
    targets.sort_unstable();
    targets.dedup();
    if let Some(&index) = targets.iter().find(|index| **index >= clip.notes.len()) {
        return Err(EditError::NoteOutOfRange { at, index });
    }
    if targets.is_empty() {
        return Ok((0, ChangeSet::default()));
    }

    let count = targets.len();
    let clip = p.clip_mut(at).expect("上面刚查过存在性");
    // 从后往前删，前面的下标才不会跟着挪。
    for index in targets.into_iter().rev() {
        clip.notes.remove(index);
    }
    let changes = ChangeSet {
        notes: vec![NoteChange {
            clip: at.clip,
            // 后面的音符整体前移，旧下标已经不代表原来那批了。
            selection_invalidated: true,
        }],
        ..Default::default()
    };
    Ok((count, changes))
}

/// 一次音符更新的目标状态。`None` 表示该字段保持原值。
///
/// 字段是**目标值**，不是相对增量：多选改力度 / 长度时，每个命中的音符都会被设成
/// 同一个值；`offset` / `pitch` 在多选时会被 [`update_notes`] 拒绝。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NoteUpdate {
    /// 片段内起点（tick）。
    pub offset: Option<Tick>,
    /// MIDI 音高 0..=127。
    pub pitch: Option<u8>,
    /// 片段内长度（tick），必须大于 0。
    pub duration: Option<Tick>,
    /// MIDI 力度 1..=127（0 会让音符静音）。
    pub velocity: Option<u8>,
}

/// 把一组音符的指定字段设成目标值，返回实际改了几个。
///
/// **先校验后动手**：任一目标下标越界、字段值非法，或改完起点 / 长度后超出片段
/// 长度，整批拒绝，工程保持原样。
///
/// 多选（去重后命中超过 1 个音符）只允许改 `duration` / `velocity`；`offset` /
/// `pitch` 会把和弦或重叠音符压到一起，直接拒绝。下标不重排，选择保持有效。
pub fn update_notes(
    p: &mut Project,
    at: ClipRef,
    indices: &[usize],
    update: NoteUpdate,
) -> Result<(usize, ChangeSet), EditError> {
    let Some(clip) = p.clip(at) else {
        return Err(EditError::ClipMissing(at));
    };

    let mut targets = indices.to_vec();
    targets.sort_unstable();
    targets.dedup();
    if let Some(&index) = targets.iter().find(|index| **index >= clip.notes.len()) {
        return Err(EditError::NoteOutOfRange { at, index });
    }
    if targets.is_empty() {
        return Ok((0, ChangeSet::default()));
    }

    if targets.len() > 1 {
        if update.offset.is_some() {
            return Err(invalid_note_update(
                "多选音符时不能设置 offset（会把重叠音符压到同一位置）；整体平移请用 notes_transform.shift",
            ));
        }
        if update.pitch.is_some() {
            return Err(invalid_note_update(
                "多选音符时不能设置 pitch（会把和弦压成单音）；整体移调请用 notes_transform.transpose",
            ));
        }
    }
    validate_note_update(update)?;

    let touches_geometry = update.offset.is_some() || update.duration.is_some();
    let mut replacements = Vec::with_capacity(targets.len());
    for index in targets {
        let note = clip.notes[index];
        let offset = update.offset.unwrap_or(note.at);
        let duration = update.duration.unwrap_or(note.length);
        if touches_geometry {
            let Some(end) = offset.0.checked_add(duration.0) else {
                return Err(invalid_note_update(format!(
                    "音符结束位置溢出（起点 {} + 长度 {}）",
                    offset.0, duration.0
                )));
            };
            if end > clip.length.0 {
                return Err(invalid_note_update(format!(
                    "音符结束位置超出片段长度（{end} > {}）",
                    clip.length.0
                )));
            }
        }
        let updated = Note {
            at: offset,
            key: update.pitch.unwrap_or(note.key),
            velocity: update.velocity.unwrap_or(note.velocity),
            length: duration,
        };
        if updated != note {
            replacements.push((index, updated));
        }
    }

    if replacements.is_empty() {
        return Ok((0, ChangeSet::default()));
    }
    let changed = replacements.len();
    let clip = p.clip_mut(at).expect("上面刚查过片段存在");
    for (index, updated) in replacements {
        clip.notes[index] = updated;
    }
    Ok((changed, ChangeSet::notes_changed(at.clip)))
}

fn invalid_note_update(reason: impl Into<String>) -> EditError {
    EditError::InvalidNoteUpdate(reason.into())
}

fn validate_note_update(update: NoteUpdate) -> Result<(), EditError> {
    if let Some(duration) = update.duration
        && duration <= Tick::ZERO
    {
        return Err(invalid_note_update(format!(
            "音符长度必须大于 0（当前 {}）",
            duration.0
        )));
    }
    if let Some(velocity) = update.velocity
        && !(1..=127).contains(&velocity)
    {
        return Err(invalid_note_update(format!(
            "力度必须在 1..=127（当前 {velocity}）"
        )));
    }
    if let Some(pitch) = update.pitch
        && pitch > 127
    {
        return Err(invalid_note_update(format!(
            "音高必须在 0..=127（当前 {pitch}）"
        )));
    }
    if let Some(offset) = update.offset
        && offset < Tick::ZERO
    {
        return Err(invalid_note_update(format!(
            "音符起点不能为负（当前 {}）",
            offset.0
        )));
    }
    Ok(())
}

/// 把选中的音符量化到网格上，返回真被改动的个数。
///
/// **下标不重排**，所以调用方的选择原样有效——`notes_changed` 不带
/// `selection_invalidated` 正是这个场景（P4 的量化要在原地看结果，量化完还得
/// 继续拖着同一批音符微调）。
///
/// `indices` 为空时由调用方决定是「整块」还是「什么都不做」：这里只认具体下标，
/// 越界的忽略。
pub fn quantize(
    p: &mut Project,
    at: ClipRef,
    indices: &[usize],
    grid: Tick,
) -> Result<(usize, ChangeSet), EditError> {
    let Some(clip) = p.clip_mut(at) else {
        return Err(EditError::ClipMissing(at));
    };
    if grid.0 <= 0 {
        return Ok((0, ChangeSet::default()));
    }
    let selected: std::collections::BTreeSet<usize> = indices
        .iter()
        .copied()
        .filter(|index| *index < clip.notes.len())
        .collect();
    let changed =
        motiflow_core::quantize::quantize_selected(&mut clip.notes, &selected, grid, clip.length);
    if changed == 0 {
        return Ok((0, ChangeSet::default()));
    }
    Ok((changed, ChangeSet::notes_changed(at.clip)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::testing::{at, project_with};
    use motiflow_core::project::{ClipId, TrackId};
    use motiflow_core::time::Tick;

    fn note(at_tick: i64, key: u8) -> Note {
        Note {
            at: Tick(at_tick),
            key,
            velocity: 100,
            length: Tick(240),
        }
    }

    /// 一个 1 小节（3840 tick）的 MIDI 片段，装好给定音符。
    fn clip_with_notes(notes: Vec<Note>) -> (Project, ClipRef) {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().notes = notes;
        (project, clip)
    }

    fn assert_invalid(project: &mut Project, clip: ClipRef, indices: &[usize], update: NoteUpdate) {
        let before = project.clone();
        let err = update_notes(project, clip, indices, update).unwrap_err();
        let message = err.to_string();
        assert!(
            matches!(&err, EditError::InvalidNoteUpdate(_)),
            "期望 InvalidNoteUpdate，得到 {err:?}"
        );
        assert_eq!(*project, before, "校验失败时工程必须原样：{message}");
    }

    /// P4 量化：只动选中的，**下标不重排**，所以选择保持有效。
    #[test]
    fn quantize_keeps_note_selection() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        {
            let notes = &mut project.clip_mut(clip).unwrap().notes;
            notes.push(note(10, 60));
            notes.push(note(361, 62));
        }

        let (changed, changes) = quantize(&mut project, clip, &[0], Tick(240)).unwrap();

        assert_eq!(changed, 1);
        assert_eq!(
            changes.notes,
            vec![NoteChange {
                clip: ClipId(10),
                selection_invalidated: false
            }],
            "量化不改下标，选择必须留着"
        );
        let notes = &project.clip(clip).unwrap().notes;
        assert_eq!(notes.len(), 2, "一个音符都不许少");
        assert_eq!(notes[0].at, Tick(0), "第 0 个被量化");
        assert_eq!(notes[1].at, Tick(361), "没选中的不动");
    }

    #[test]
    fn quantize_with_no_selection_changes_nothing() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().notes.push(note(10, 60));

        // 空下标 = 什么都不量化（「整块」由 App 层决定，编辑函数不猜）。
        let (changed, changes) = quantize(&mut project, clip, &[], Tick(240)).unwrap();
        assert_eq!(changed, 0);
        assert!(changes.is_empty());
        assert_eq!(project.clip(clip).unwrap().notes[0].at, Tick(10));
    }

    #[test]
    fn insert_appends_and_reports_the_range() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().notes.push(note(0, 60));

        let (range, changes) =
            insert_notes(&mut project, clip, &[note(240, 62), note(480, 64)]).unwrap();

        assert_eq!(range, 1..3);
        assert_eq!(project.clip(clip).unwrap().notes.len(), 3);
        assert_eq!(
            changes.notes,
            vec![NoteChange {
                clip: ClipId(10),
                selection_invalidated: false
            }],
            "粘贴不改旧下标，不该声称选择失效"
        );
    }

    #[test]
    fn insert_into_missing_clip_errors_without_touching_anything() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let before = project.clone();
        let gone = at(TrackId(1), ClipId(99));

        let err = insert_notes(&mut project, gone, &[note(0, 60)]).unwrap_err();

        assert_eq!(err, EditError::ClipMissing(gone));
        assert_eq!(project, before);
    }

    #[test]
    fn delete_removes_deduplicated_indices_in_any_order() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().notes =
            vec![note(0, 60), note(240, 62), note(480, 64), note(720, 65)];

        // 乱序 + 重复：只该删掉 0 和 2，留下 62 / 65。
        let (count, changes) = delete_notes(&mut project, clip, &[2, 0, 2]).unwrap();

        assert_eq!(count, 2);
        let keys: Vec<u8> = project
            .clip(clip)
            .unwrap()
            .notes
            .iter()
            .map(|note| note.key)
            .collect();
        assert_eq!(keys, vec![62, 65]);
        assert_eq!(changes.notes.len(), 1);
        assert!(changes.notes[0].selection_invalidated);
    }

    #[test]
    fn delete_with_any_out_of_range_index_leaves_every_note() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        project.clip_mut(clip).unwrap().notes = vec![note(0, 60), note(240, 62)];
        let before = project.clone();

        let err = delete_notes(&mut project, clip, &[0, 5]).unwrap_err();

        assert_eq!(err, EditError::NoteOutOfRange { at: clip, index: 5 });
        assert_eq!(project, before, "有一个下标越界就整批不删");
    }

    #[test]
    fn deleting_nothing_is_a_noop_change() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));

        let (count, changes) = delete_notes(&mut project, clip, &[]).unwrap();

        assert_eq!(count, 0);
        assert!(changes.is_empty());
    }

    #[test]
    fn delete_works_on_an_empty_clip() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = at(TrackId(1), ClipId(10));
        // 空片段上删任何下标都是越界，不是 panic。
        let err = delete_notes(&mut project, clip, &[0]).unwrap_err();
        assert_eq!(err, EditError::NoteOutOfRange { at: clip, index: 0 });
        // 但空列表仍然是空操作。
        assert!(delete_notes(&mut project, clip, &[]).unwrap().1.is_empty());
    }

    #[test]
    fn a_clip_with_a_different_id_is_still_missing() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        project.clip_mut(at(TrackId(1), ClipId(10))).unwrap().notes = vec![note(0, 60)];
        // 片段 ID 对但轨道不对，也算找不到。
        let other_track = at(TrackId(2), ClipId(10));
        assert_eq!(
            delete_notes(&mut project, other_track, &[0]).unwrap_err(),
            EditError::ClipMissing(other_track)
        );
    }

    #[test]
    fn update_sets_all_fields_on_one_note_and_keeps_selection() {
        let (mut project, clip) = clip_with_notes(vec![note(0, 60)]);

        // 乱序 + 重复：同一个目标只改一次。
        let (changed, changes) = update_notes(
            &mut project,
            clip,
            &[0, 0],
            NoteUpdate {
                offset: Some(Tick(240)),
                pitch: Some(62),
                duration: Some(Tick(480)),
                velocity: Some(90),
            },
        )
        .unwrap();

        assert_eq!(changed, 1);
        assert_eq!(
            project.clip(clip).unwrap().notes,
            vec![Note {
                at: Tick(240),
                key: 62,
                velocity: 90,
                length: Tick(480),
            }]
        );
        assert_eq!(
            changes.notes,
            vec![NoteChange {
                clip: ClipId(10),
                selection_invalidated: false,
            }],
            "只改字段不重排，选择必须保持有效"
        );
    }

    #[test]
    fn multi_target_offset_or_pitch_is_rejected_atomically() {
        let (mut project, clip) = clip_with_notes(vec![note(0, 60), note(0, 64), note(480, 67)]);
        let before = project.clone();

        for update in [
            NoteUpdate {
                offset: Some(Tick(240)),
                ..Default::default()
            },
            NoteUpdate {
                pitch: Some(65),
                ..Default::default()
            },
        ] {
            let err = update_notes(&mut project, clip, &[0, 1], update).unwrap_err();
            let message = err.to_string();
            assert!(
                matches!(&err, EditError::InvalidNoteUpdate(_)),
                "期望 InvalidNoteUpdate，得到 {err:?}"
            );
            let field = if update.offset.is_some() {
                "offset"
            } else {
                "pitch"
            };
            assert!(
                message.contains(field),
                "错误里要指出字段 {field}：{message}"
            );
            assert_eq!(project, before, "多选改位置字段必须整批拒绝");
        }
    }

    #[test]
    fn multi_target_duration_and_velocity_are_legal() {
        let (mut project, clip) = clip_with_notes(vec![note(0, 60), note(0, 64), note(480, 67)]);

        let (changed, changes) = update_notes(
            &mut project,
            clip,
            // 下标乱序也得按去重后的目标逐个改。
            &[1, 0],
            NoteUpdate {
                duration: Some(Tick(480)),
                velocity: Some(80),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(changed, 2);
        let notes = &project.clip(clip).unwrap().notes;
        assert_eq!(
            notes[0],
            Note {
                at: Tick(0),
                key: 60,
                velocity: 80,
                length: Tick(480),
            }
        );
        assert_eq!(
            notes[1],
            Note {
                at: Tick(0),
                key: 64,
                velocity: 80,
                length: Tick(480),
            }
        );
        assert_eq!(notes[2], note(480, 67), "没命中的音符不动");
        assert_eq!(
            changes.notes,
            vec![NoteChange {
                clip: ClipId(10),
                selection_invalidated: false,
            }]
        );
    }

    #[test]
    fn update_allows_a_note_ending_exactly_at_the_clip_end() {
        let (mut project, clip) = clip_with_notes(vec![note(0, 60)]);

        let (changed, _) = update_notes(
            &mut project,
            clip,
            &[0],
            NoteUpdate {
                offset: Some(Tick(3600)),
                duration: Some(Tick(240)),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(changed, 1);
        assert_eq!(project.clip(clip).unwrap().notes[0].at, Tick(3600));
        assert_eq!(project.clip(clip).unwrap().notes[0].length, Tick(240));
    }

    #[test]
    fn invalid_field_values_are_rejected_before_any_note_changes() {
        let (mut project, clip) = clip_with_notes(vec![note(0, 60)]);

        for update in [
            NoteUpdate {
                duration: Some(Tick(0)),
                ..Default::default()
            },
            NoteUpdate {
                duration: Some(Tick(-240)),
                ..Default::default()
            },
            NoteUpdate {
                velocity: Some(0),
                ..Default::default()
            },
            NoteUpdate {
                velocity: Some(128),
                ..Default::default()
            },
            NoteUpdate {
                pitch: Some(128),
                ..Default::default()
            },
            NoteUpdate {
                offset: Some(Tick(-1)),
                ..Default::default()
            },
            // 起点 + 长度溢出 i64。
            NoteUpdate {
                offset: Some(Tick(i64::MAX)),
                duration: Some(Tick(1)),
                ..Default::default()
            },
            // 起点 + 现有长度超出片段末尾。
            NoteUpdate {
                offset: Some(Tick(3840)),
                ..Default::default()
            },
        ] {
            assert_invalid(&mut project, clip, &[0], update);
        }
    }

    #[test]
    fn one_out_of_bounds_target_rejects_the_whole_batch() {
        let (mut project, clip) = clip_with_notes(vec![note(0, 60), note(3600, 64)]);
        let before = project.clone();

        let err = update_notes(
            &mut project,
            clip,
            &[0, 1],
            NoteUpdate {
                duration: Some(Tick(480)),
                ..Default::default()
            },
        )
        .unwrap_err();
        let message = err.to_string();

        assert!(
            matches!(&err, EditError::InvalidNoteUpdate(_)),
            "期望 InvalidNoteUpdate，得到 {err:?}"
        );
        assert!(message.contains("超出片段长度"), "{message}");
        assert_eq!(project, before, "第二个目标越界时，第一个也不能先改");
    }

    #[test]
    fn out_of_range_index_rejects_the_whole_batch() {
        let (mut project, clip) = clip_with_notes(vec![note(0, 60)]);
        let before = project.clone();

        let err = update_notes(
            &mut project,
            clip,
            &[0, 7],
            NoteUpdate {
                velocity: Some(90),
                ..Default::default()
            },
        )
        .unwrap_err();

        assert_eq!(err, EditError::NoteOutOfRange { at: clip, index: 7 });
        assert_eq!(project, before);
    }

    #[test]
    fn unchanged_targets_are_a_noop() {
        let (mut project, clip) = clip_with_notes(vec![note(0, 60), note(240, 64)]);
        let before = project.clone();

        // 目标值和现状一致：改 0 个，ChangeSet 为空。
        let (changed, changes) = update_notes(
            &mut project,
            clip,
            &[0],
            NoteUpdate {
                offset: Some(Tick(0)),
                pitch: Some(60),
                duration: Some(Tick(240)),
                velocity: Some(100),
            },
        )
        .unwrap();
        assert_eq!(changed, 0);
        assert!(changes.is_empty());
        assert_eq!(project, before);

        // 空 NoteUpdate 也是空操作。
        let (changed, changes) =
            update_notes(&mut project, clip, &[0, 1], NoteUpdate::default()).unwrap();
        assert_eq!(changed, 0);
        assert!(changes.is_empty());

        // 空目标即使带着值也不改任何东西。
        let (changed, changes) = update_notes(
            &mut project,
            clip,
            &[],
            NoteUpdate {
                velocity: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(changed, 0);
        assert!(changes.is_empty());
        assert_eq!(project, before);
    }

    #[test]
    fn changed_count_only_includes_notes_that_actually_changed() {
        let mut loud = note(0, 60);
        loud.velocity = 100;
        let mut soft = note(240, 64);
        soft.velocity = 80;
        let (mut project, clip) = clip_with_notes(vec![loud, soft]);

        let (changed, changes) = update_notes(
            &mut project,
            clip,
            &[0, 1],
            NoteUpdate {
                velocity: Some(100),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(changed, 1);
        let notes = &project.clip(clip).unwrap().notes;
        assert_eq!(notes[0].velocity, 100, "本来就是 100，不算改动");
        assert_eq!(notes[1].velocity, 100);
        assert_eq!(changes.notes.len(), 1);
        assert!(!changes.notes[0].selection_invalidated);
    }

    #[test]
    fn update_on_a_missing_clip_errors_without_touching_the_project() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let before = project.clone();
        let gone = at(TrackId(1), ClipId(99));

        let err = update_notes(
            &mut project,
            gone,
            &[0],
            NoteUpdate {
                velocity: Some(80),
                ..Default::default()
            },
        )
        .unwrap_err();

        assert_eq!(err, EditError::ClipMissing(gone));
        assert_eq!(project, before);
    }
}
