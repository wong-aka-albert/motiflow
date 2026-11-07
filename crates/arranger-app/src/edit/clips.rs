//! 片段的纯编辑。

use arranger_core::project::{Clip, ClipId, ClipRef, Note, Project, TrackId};
use arranger_core::time::Tick;

use super::{ChangeSet, ClipChange, EditError, NoteChange};

/// 往轨道末尾放一块片段。ID 必须没用过，否则音频层按 ID 索引会撞车。
pub fn add_clip(
    p: &mut Project,
    track: TrackId,
    clip: Clip,
) -> Result<(ClipRef, ChangeSet), EditError> {
    if p.track(track).is_none() {
        return Err(EditError::TrackMissing(track));
    }
    if find_clip_id(p, clip.id).is_some() {
        return Err(EditError::DuplicateClipId(clip.id));
    }
    // 同一轨上叠两块片段 = 两套音符同时响，这不是「更热闹」，是坏数据。
    // 首尾相接不算重叠（半开区间），判定只有 `Track::clip_overlapping` 一份。
    {
        let track_ref = p.track(track).expect("上面刚查过轨道存在");
        if let Some(other) = track_ref.clip_overlapping(clip.start, clip.end(), None) {
            let bar_ticks = p.meter.ts_at(Tick::ZERO).ticks_per_bar().max(1);
            return Err(EditError::ClipOverlap {
                bar: clip.start.0.div_euclid(bar_ticks) + 1,
                name: track_ref
                    .clip(other)
                    .map(|existing| existing.name.clone())
                    .unwrap_or_default(),
            });
        }
    }
    let at = ClipRef {
        track,
        clip: clip.id,
    };
    p.track_mut(track)
        .expect("上面刚查过轨道存在")
        .clips
        .push(clip);
    let changes = ChangeSet {
        clips: vec![ClipChange::Added { at }],
        ..Default::default()
    };
    Ok((at, changes))
}

/// 用一份新音符替换片段内容（录音收尾：预览块原地变成成品块）。
///
/// 只换音符和长度，ID / 起点 / 名字都不动——撤销之后引用还能指回同一块。
/// 长度由录音内容决定，所以这里不拿它跟旧值比。
pub fn replace_notes(
    p: &mut Project,
    at: ClipRef,
    notes: Vec<Note>,
    length: Tick,
) -> Result<ChangeSet, EditError> {
    let Some(clip) = p.clip_mut(at) else {
        return Err(EditError::ClipMissing(at));
    };
    clip.notes = notes;
    clip.length = length;
    Ok(ChangeSet {
        notes: vec![NoteChange {
            clip: at.clip,
            // 整块内容换掉，录音前选中的音符下标已经不可信。
            selection_invalidated: true,
        }],
        ..Default::default()
    })
}

/// 删掉一块片段。轨道还在、片段没了——只删片段，不碰轨道。
pub fn delete_clip(p: &mut Project, at: ClipRef) -> Result<ChangeSet, EditError> {
    let Some(track) = p.track_mut(at.track) else {
        return Err(EditError::ClipMissing(at));
    };
    let Some(index) = track.clip_index(at.clip) else {
        return Err(EditError::ClipMissing(at));
    };
    track.clips.remove(index);
    Ok(ChangeSet {
        clips: vec![ClipChange::Removed { from: at }],
        ..Default::default()
    })
}

/// 这个片段 ID 在工程里出现过没有（跨轨也算）。
pub fn find_clip_id(p: &Project, id: ClipId) -> Option<ClipRef> {
    p.tracks.iter().find_map(|track| {
        track
            .clips
            .iter()
            .any(|clip| clip.id == id)
            .then_some(ClipRef {
                track: track.id,
                clip: id,
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::testing::{at, project_with};
    use arranger_core::time::Tick;

    #[test]
    fn add_counts_as_an_added_clip() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let clip = Clip::new(ClipId(11), "new", Tick(7680), Tick(3840));

        let (added, changes) = add_clip(&mut project, TrackId(1), clip).unwrap();

        assert_eq!(added, at(TrackId(1), ClipId(11)));
        assert_eq!(changes.clips, vec![ClipChange::Added { at: added }]);
        assert_eq!(project.track(TrackId(1)).unwrap().clips.len(), 2);
    }

    #[test]
    fn add_rejects_a_clip_that_overlaps_an_existing_one() {
        // 已有的那块是 [0, 1) 小节。
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let before = project.clone();

        let err = add_clip(
            &mut project,
            TrackId(1),
            Clip::new(ClipId(11), "new", Tick(960), Tick(3840)),
        )
        .unwrap_err();

        assert_eq!(
            err,
            EditError::ClipOverlap {
                bar: 1,
                name: "c".to_owned()
            }
        );
        assert_eq!(project, before, "拒绝时不能改工程");
        assert_eq!(err.to_string(), "第 1 小节已有「c」，先删掉它或换个位置");

        // 首尾相接（贴住下一小节）不算重叠。
        assert!(
            add_clip(
                &mut project,
                TrackId(1),
                Clip::new(ClipId(11), "new", Tick(3840), Tick(3840)),
            )
            .is_ok()
        );
    }

    #[test]
    fn add_rejects_a_duplicate_clip_id_even_on_another_track() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        project.tracks.push(arranger_core::project::Track::new(
            TrackId(2),
            "T2",
            arranger_core::project::Instrument::Unloaded,
        ));
        let before = project.clone();

        let err = add_clip(
            &mut project,
            TrackId(2),
            Clip::new(ClipId(10), "dup", Tick(7680), Tick(3840)),
        )
        .unwrap_err();

        assert_eq!(err, EditError::DuplicateClipId(ClipId(10)));
        assert_eq!(project, before);
    }

    #[test]
    fn add_to_a_missing_track_errors() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let err = add_clip(
            &mut project,
            TrackId(9),
            Clip::new(ClipId(11), "x", Tick::ZERO, Tick(1)),
        )
        .unwrap_err();
        assert_eq!(err, EditError::TrackMissing(TrackId(9)));
    }

    #[test]
    fn replace_notes_swaps_content_and_keeps_the_identity() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let at = at(TrackId(1), ClipId(10));
        let before = project.clip(at).unwrap().clone();

        let notes = vec![Note {
            at: Tick(0),
            key: 60,
            velocity: 100,
            length: Tick(480),
        }];
        let changes = replace_notes(&mut project, at, notes.clone(), Tick(960)).unwrap();

        let after = project.clip(at).unwrap();
        assert_eq!(after.id, before.id);
        assert_eq!(after.start, before.start);
        assert_eq!(after.name, before.name);
        assert_eq!(after.notes, notes);
        assert_eq!(after.length, Tick(960));
        assert_eq!(
            changes.notes,
            vec![NoteChange {
                clip: ClipId(10),
                selection_invalidated: true,
            }]
        );
        assert!(
            changes.clips.is_empty(),
            "换内容是音符变化，不新增/删除片段"
        );
    }

    #[test]
    fn replace_notes_on_a_missing_clip_errors() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let missing = at(TrackId(1), ClipId(11));
        let err = replace_notes(&mut project, missing, Vec::new(), Tick(1)).unwrap_err();
        assert_eq!(err, EditError::ClipMissing(missing));
    }

    #[test]
    fn delete_reports_the_removed_clip_and_nothing_else() {
        let mut project = project_with(TrackId(1), &[ClipId(10), ClipId(11)]);
        let target = at(TrackId(1), ClipId(10));

        let changes = delete_clip(&mut project, target).unwrap();

        assert_eq!(changes.clips, vec![ClipChange::Removed { from: target }]);
        assert!(changes.tracks.is_empty(), "删片段不该报轨道变化");
        assert_eq!(project.track(TrackId(1)).unwrap().clips.len(), 1);
        assert_eq!(project.track(TrackId(1)).unwrap().clips[0].id, ClipId(11));
    }

    #[test]
    fn delete_of_a_missing_clip_errors_and_changes_nothing() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let before = project.clone();
        let ghost = at(TrackId(1), ClipId(99));

        assert_eq!(
            delete_clip(&mut project, ghost).unwrap_err(),
            EditError::ClipMissing(ghost)
        );
        assert_eq!(project, before);

        // 片段在、轨道不在，同样报「片段不存在」。
        let wrong_track = at(TrackId(7), ClipId(10));
        assert_eq!(
            delete_clip(&mut project, wrong_track).unwrap_err(),
            EditError::ClipMissing(wrong_track)
        );
        assert_eq!(project, before);
    }

    #[test]
    fn changeset_matches_the_actual_mutation() {
        let mut project = project_with(TrackId(1), &[ClipId(10), ClipId(11)]);
        let target = at(TrackId(1), ClipId(11));
        let survivor = at(TrackId(1), ClipId(10));
        assert!(project.has_clip(target));

        let changes = delete_clip(&mut project, target).unwrap();

        // 报的正好是「少一块、少的就是它」，别的一块没动。
        assert_eq!(changes.clips, vec![ClipChange::Removed { from: target }]);
        assert!(project.has_clip(survivor));
        assert!(!project.has_clip(target));
    }
}
