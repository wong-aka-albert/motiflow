//! 轨道的纯编辑。

use arranger_core::project::{Instrument, Project, Track, TrackId};

use super::{ChangeSet, EditError, TrackChange};

/// 轨道改名。名字没变就算没改（空 `ChangeSet`），别白占一层撤销。
pub fn rename_track(p: &mut Project, id: TrackId, name: &str) -> Result<ChangeSet, EditError> {
    let Some(track) = p.track_mut(id) else {
        return Err(EditError::TrackMissing(id));
    };
    if track.name == name {
        return Ok(ChangeSet::default());
    }
    track.name = name.to_owned();
    Ok(ChangeSet {
        tracks: vec![TrackChange::Renamed { id }],
        ..Default::default()
    })
}

/// 换一条轨的音源。换成同一个就是空改动。
pub fn set_instrument(
    p: &mut Project,
    id: TrackId,
    instrument: Instrument,
) -> Result<ChangeSet, EditError> {
    let Some(track) = p.track_mut(id) else {
        return Err(EditError::TrackMissing(id));
    };
    if track.instrument == instrument {
        return Ok(ChangeSet::default());
    }
    track.instrument = instrument;
    Ok(ChangeSet {
        tracks: vec![TrackChange::InstrumentChanged { id }],
        ..Default::default()
    })
}

/// 追加一条轨道。ID 必须没用过。
pub fn add_track(p: &mut Project, track: Track) -> Result<(TrackId, ChangeSet), EditError> {
    if p.track(track.id).is_some() {
        return Err(EditError::DuplicateTrackId(track.id));
    }
    let id = track.id;
    p.tracks.push(track);
    let changes = ChangeSet {
        tracks: vec![TrackChange::Added { id }],
        ..Default::default()
    };
    Ok((id, changes))
}

/// 删掉一条轨道（连同它的片段）。
pub fn delete_track(p: &mut Project, id: TrackId) -> Result<ChangeSet, EditError> {
    let Some(index) = p.track_index(id) else {
        return Err(EditError::TrackMissing(id));
    };
    p.tracks.remove(index);
    Ok(ChangeSet {
        tracks: vec![TrackChange::Removed { id }],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::testing::project_with;
    use arranger_core::project::{ClipId, Instrument};

    fn another_track(id: u64, name: &str) -> Track {
        Track::new(TrackId(id), name, Instrument::Unloaded)
    }

    #[test]
    fn rename_reports_only_the_track() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);

        let changes = rename_track(&mut project, TrackId(1), "Bass").unwrap();

        assert_eq!(
            changes.tracks,
            vec![TrackChange::Renamed { id: TrackId(1) }]
        );
        assert!(changes.clips.is_empty() && changes.notes.is_empty());
        assert_eq!(project.track(TrackId(1)).unwrap().name, "Bass");
    }

    #[test]
    fn renaming_to_the_same_name_is_a_noop() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let before = project.clone();

        let changes = rename_track(&mut project, TrackId(1), "T").unwrap();

        assert!(changes.is_empty(), "名字没变不该占一层撤销");
        assert_eq!(project, before);
    }

    #[test]
    fn rename_of_a_missing_track_errors() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let before = project.clone();
        assert_eq!(
            rename_track(&mut project, TrackId(9), "x").unwrap_err(),
            EditError::TrackMissing(TrackId(9))
        );
        assert_eq!(project, before);
    }

    #[test]
    fn add_track_appends_with_a_fresh_id() {
        let mut project = project_with(TrackId(1), &[]);

        let (id, changes) = add_track(&mut project, another_track(2, "Pad")).unwrap();

        assert_eq!(id, TrackId(2));
        assert_eq!(changes.tracks, vec![TrackChange::Added { id }]);
        assert_eq!(project.tracks.len(), 2);
        assert_eq!(project.tracks[1].name, "Pad");
    }

    #[test]
    fn add_track_rejects_a_duplicate_id() {
        let mut project = project_with(TrackId(1), &[]);
        let before = project.clone();
        assert_eq!(
            add_track(&mut project, another_track(1, "Dup")).unwrap_err(),
            EditError::DuplicateTrackId(TrackId(1))
        );
        assert_eq!(project, before);
    }

    #[test]
    fn delete_track_takes_its_clips_with_it() {
        let mut project = project_with(TrackId(1), &[ClipId(10), ClipId(11)]);
        project.tracks.push(another_track(2, "Pad"));

        let changes = delete_track(&mut project, TrackId(1)).unwrap();

        assert_eq!(
            changes.tracks,
            vec![TrackChange::Removed { id: TrackId(1) }]
        );
        assert!(changes.clips.is_empty(), "片段是跟着轨道一起走的，不单独报");
        assert_eq!(project.tracks.len(), 1);
        assert_eq!(project.tracks[0].id, TrackId(2));
    }

    #[test]
    fn delete_of_a_missing_track_errors() {
        let mut project = project_with(TrackId(1), &[]);
        let before = project.clone();
        assert_eq!(
            delete_track(&mut project, TrackId(9)).unwrap_err(),
            EditError::TrackMissing(TrackId(9))
        );
        assert_eq!(project, before);
    }

    #[test]
    fn set_instrument_reports_the_track() {
        use std::path::PathBuf;
        let mut project = project_with(TrackId(1), &[]);

        let changes = set_instrument(
            &mut project,
            TrackId(1),
            Instrument::Sfizz {
                sfz_path: PathBuf::from("pad.sfz"),
            },
        )
        .unwrap();

        assert_eq!(
            changes.tracks,
            vec![TrackChange::InstrumentChanged { id: TrackId(1) }]
        );
        assert!(project.track(TrackId(1)).unwrap().instrument.is_loaded());
    }

    #[test]
    fn set_instrument_to_the_same_source_is_a_noop() {
        let mut project = project_with(TrackId(1), &[]);

        let changes = set_instrument(&mut project, TrackId(1), Instrument::Unloaded).unwrap();

        assert!(changes.is_empty());
    }

    #[test]
    fn set_instrument_on_a_missing_track_errors() {
        let mut project = project_with(TrackId(1), &[]);
        assert_eq!(
            set_instrument(&mut project, TrackId(9), Instrument::Unloaded).unwrap_err(),
            EditError::TrackMissing(TrackId(9))
        );
    }
}
