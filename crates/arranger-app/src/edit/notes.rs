//! 音符的纯编辑。

use std::ops::Range;

use arranger_core::project::{ClipRef, Note, Project};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::testing::{at, project_with};
    use arranger_core::project::{ClipId, TrackId};
    use arranger_core::time::Tick;

    fn note(at_tick: i64, key: u8) -> Note {
        Note {
            at: Tick(at_tick),
            key,
            velocity: 100,
            length: Tick(240),
        }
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
}
