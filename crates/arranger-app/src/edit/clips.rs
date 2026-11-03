//! 片段的纯编辑。

use arranger_core::project::{Clip, ClipId, ClipRef, Project, TrackId};

use super::{ChangeSet, ClipChange, EditError};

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
