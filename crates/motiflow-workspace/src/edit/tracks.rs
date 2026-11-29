//! 轨道的纯编辑。

use motiflow_core::project::{AudioInputSource, Instrument, Project, Track, TrackId};

use super::{ChangeSet, EditError, TrackChange};

/// 新轨道的运行期 ID：当前最大 ID + 1。这是旧工程兼容规则（删掉最大号轨会复用
/// 同一个值），跨会话身份请用 `Track::uid`。Agent API 与 UI 共用这一份分配规则。
pub fn next_track_id(p: &Project) -> TrackId {
    TrackId(p.tracks.iter().map(|track| track.id.0).max().unwrap_or(0) + 1)
}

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

/// 改轨道颜色。只影响显示和存盘，音频侧不需要同步。
pub fn set_track_color(p: &mut Project, id: TrackId, color: u32) -> Result<ChangeSet, EditError> {
    let Some(track) = p.track_mut(id) else {
        return Err(EditError::TrackMissing(id));
    };
    if track.color == color {
        return Ok(ChangeSet::default());
    }
    track.color = color;
    Ok(ChangeSet {
        tracks: vec![TrackChange::ColorChanged { id }],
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
    if track.kind == motiflow_core::project::TrackKind::Audio {
        return Err(EditError::AudioTrackHasNoInstrument(id));
    }
    if track.instrument == instrument {
        return Ok(ChangeSet::default());
    }
    track.instrument = instrument;
    Ok(ChangeSet {
        tracks: vec![TrackChange::InstrumentChanged { id }],
        ..Default::default()
    })
}

/// 改音频轨输入（麦克风/系统内录）。只影响下一次录音；MIDI 轨忽略。
pub fn set_audio_input(
    p: &mut Project,
    id: TrackId,
    input: AudioInputSource,
) -> Result<ChangeSet, EditError> {
    let Some(track) = p.track_mut(id) else {
        return Err(EditError::TrackMissing(id));
    };
    if track.kind != motiflow_core::project::TrackKind::Audio || track.input == input {
        return Ok(ChangeSet::default());
    }
    track.input = input;
    Ok(ChangeSet {
        tracks: vec![TrackChange::AudioInputChanged { id }],
        ..Default::default()
    })
}

/// 静音。值没变就是空改动。
pub fn set_muted(p: &mut Project, id: TrackId, muted: bool) -> Result<ChangeSet, EditError> {
    let Some(track) = p.track_mut(id) else {
        return Err(EditError::TrackMissing(id));
    };
    if track.muted == muted {
        return Ok(ChangeSet::default());
    }
    track.muted = muted;
    Ok(ChangeSet {
        tracks: vec![TrackChange::MixChanged { id }],
        ..Default::default()
    })
}

/// 独奏。
pub fn set_solo(p: &mut Project, id: TrackId, solo: bool) -> Result<ChangeSet, EditError> {
    let Some(track) = p.track_mut(id) else {
        return Err(EditError::TrackMissing(id));
    };
    if track.solo == solo {
        return Ok(ChangeSet::default());
    }
    track.solo = solo;
    Ok(ChangeSet {
        tracks: vec![TrackChange::MixChanged { id }],
        ..Default::default()
    })
}

/// 录音准备。同一时间只有一条轨 armed：`arm` 时其它轨一律取消。
///
/// `armed` 存在工程里（跟着文件走），所以它也是一次真编辑，要进撤销、要标脏。
pub fn set_armed(p: &mut Project, id: TrackId, arm: bool) -> Result<ChangeSet, EditError> {
    if p.track(id).is_none() {
        return Err(EditError::TrackMissing(id));
    }
    let mut changes = ChangeSet::default();
    for track in &mut p.tracks {
        let want = arm && track.id == id;
        if track.armed != want {
            track.armed = want;
            changes
                .tracks
                .push(TrackChange::ArmedChanged { id: track.id });
        }
    }
    Ok(changes)
}

/// 推子音量。值没变就是空改动；非有限值或越界直接拒绝，不写坏工程。
pub fn set_volume(p: &mut Project, id: TrackId, volume: f32) -> Result<ChangeSet, EditError> {
    if !(volume.is_finite() && (0.0..=1.0).contains(&volume)) {
        return Err(EditError::InvalidMixValue("volume"));
    }
    let Some(track) = p.track_mut(id) else {
        return Err(EditError::TrackMissing(id));
    };
    if track.volume == volume {
        return Ok(ChangeSet::default());
    }
    track.volume = volume;
    Ok(ChangeSet {
        tracks: vec![TrackChange::MixChanged { id }],
        ..Default::default()
    })
}

/// 声像（-1.0 左 ..= 1.0 右）。值没变就是空改动；非法值直接拒绝。
pub fn set_pan(p: &mut Project, id: TrackId, pan: f32) -> Result<ChangeSet, EditError> {
    if !(pan.is_finite() && (-1.0..=1.0).contains(&pan)) {
        return Err(EditError::InvalidMixValue("pan"));
    }
    let Some(track) = p.track_mut(id) else {
        return Err(EditError::TrackMissing(id));
    };
    if track.pan == pan {
        return Ok(ChangeSet::default());
    }
    track.pan = pan;
    Ok(ChangeSet {
        tracks: vec![TrackChange::MixChanged { id }],
        ..Default::default()
    })
}

/// 追加一条轨道。ID 必须没用过，**轨道里的片段 ID 也不行**。
pub fn add_track(p: &mut Project, mut track: Track) -> Result<(TrackId, ChangeSet), EditError> {
    if p.track(track.id).is_some() {
        return Err(EditError::DuplicateTrackId(track.id));
    }
    // 片段 ID 跨轨唯一：`ClipRef` / `Project::clip()` 都只认 ID，
    // 放一条重复的进来，那两个本来指向别人的引用会静默改指。
    for (index, clip) in track.clips.iter().enumerate() {
        let repeated_inside = track.clips[..index].iter().any(|other| other.id == clip.id);
        let taken = p
            .tracks
            .iter()
            .any(|existing| existing.clips.iter().any(|c| c.id == clip.id));
        if repeated_inside || taken {
            return Err(EditError::DuplicateClipId(clip.id));
        }
    }
    // uid 是插件 state / 保留池的主键，必须跨会话稳定；调用方没填就从工程
    // 游标里取一个，填了但撞车就拒绝（撤销回来的是同一个 uid，应该复用）。
    if track.uid == 0 {
        track.uid = p.take_track_uid().ok_or(EditError::TrackUidExhausted)?;
    } else if p.tracks.iter().any(|existing| existing.uid == track.uid) {
        return Err(EditError::DuplicateTrackUid(track.uid));
    }
    let id = track.id;
    for clip in &track.clips {
        p.reserve_clip_id(clip.id);
    }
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

/// 把一条轨道挪到第 `to` 个位置（按**挪完之后**的顺序算，越界夹到最后一位）。
///
/// 引用层一个都不用改：选中轨、编辑片段、arm、录音目标全是 ID，重排只是换了
/// `Vec` 位置。要跟着动的只有两样——`meters.tracks` 的重排（UI 侧）和音频重建
/// （混音顺序变了，调度表按新顺序生成）。
pub fn move_track(p: &mut Project, id: TrackId, to: usize) -> Result<ChangeSet, EditError> {
    let Some(from) = p.track_index(id) else {
        return Err(EditError::TrackMissing(id));
    };
    let to = to.min(p.tracks.len().saturating_sub(1));
    if from == to {
        return Ok(ChangeSet::default());
    }
    let track = p.tracks.remove(from);
    p.tracks.insert(to, track);
    Ok(ChangeSet {
        tracks: vec![TrackChange::Reordered { id }],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::testing::project_with;
    use motiflow_core::project::{ClipId, Instrument};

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
    fn set_track_color_changes_the_value_and_noops_on_same() {
        let mut project = project_with(TrackId(1), &[]);
        let changes = set_track_color(&mut project, TrackId(1), 0x12_34_56).unwrap();
        assert_eq!(
            changes.tracks,
            vec![TrackChange::ColorChanged { id: TrackId(1) }]
        );
        assert_eq!(project.track(TrackId(1)).unwrap().color, 0x12_34_56);
        assert!(
            set_track_color(&mut project, TrackId(1), 0x12_34_56)
                .unwrap()
                .is_empty()
        );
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

    // ---------------------------------------------------------- 排序

    fn three_tracks() -> Project {
        let mut project = project_with(TrackId(1), &[ClipId(10), ClipId(11)]);
        project.tracks.push(track_with_clips(2, &[20]));
        project.tracks.push(track_with_clips(3, &[30]));
        project
    }

    fn order(project: &Project) -> Vec<u64> {
        project.tracks.iter().map(|track| track.id.0).collect()
    }

    #[test]
    fn move_track_reorders_and_reports_the_id() {
        let mut project = three_tracks();

        let changes = move_track(&mut project, TrackId(1), 2).unwrap();

        assert_eq!(order(&project), vec![2, 3, 1], "挪到最后一位");
        assert_eq!(
            changes.tracks,
            vec![TrackChange::Reordered { id: TrackId(1) }]
        );
        assert!(changes.clips.is_empty(), "片段跟着轨道走，不单独报");
    }

    #[test]
    fn move_track_clamps_to_the_last_position() {
        let mut project = three_tracks();
        move_track(&mut project, TrackId(2), 99).unwrap();
        assert_eq!(order(&project), vec![1, 3, 2]);
    }

    #[test]
    fn moving_a_track_to_its_own_position_is_a_noop() {
        let mut project = three_tracks();
        let before = project.clone();

        let changes = move_track(&mut project, TrackId(2), 1).unwrap();

        assert!(changes.is_empty(), "位置没变不该占一层撤销");
        assert_eq!(project, before);
    }

    #[test]
    fn move_track_of_a_missing_track_errors() {
        let mut project = three_tracks();
        let before = project.clone();
        assert_eq!(
            move_track(&mut project, TrackId(9), 0).unwrap_err(),
            EditError::TrackMissing(TrackId(9))
        );
        assert_eq!(project, before);
    }

    /// 重排之后每块片段仍然能按 `(track_id, clip_id)` 解析到——引用层不用改，
    /// 这正是 A 阶段把下标换成 ID 的红利。
    #[test]
    fn clips_still_resolve_after_a_reorder() {
        let mut project = three_tracks();

        move_track(&mut project, TrackId(3), 0).unwrap();

        for id in [ClipId(10), ClipId(20), ClipId(30)] {
            let at = crate::edit::clips::find_clip_id(&project, id).expect("片段还在");
            assert_eq!(
                project.clip_index(at).map(|(track, _)| track),
                project.track_index(at.track),
                "解析出来的轨道位置和工程里一致"
            );
        }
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

    // ---------------------------------------------------------- 静音 / 独奏 / arm

    #[test]
    fn set_muted_reports_a_mix_change_and_is_idempotent() {
        let mut project = project_with(TrackId(1), &[]);

        let changes = set_muted(&mut project, TrackId(1), true).unwrap();
        assert_eq!(
            changes.tracks,
            vec![TrackChange::MixChanged { id: TrackId(1) }]
        );
        assert!(project.track(TrackId(1)).unwrap().muted);

        let again = set_muted(&mut project, TrackId(1), true).unwrap();
        assert!(again.is_empty(), "已经是这个值就不该占一层撤销");
    }

    #[test]
    fn set_armed_leaves_only_one_track_armed() {
        let mut project = project_with(TrackId(1), &[]);
        project.tracks.push(another_track(2, "Pad"));
        project.track_mut(TrackId(1)).unwrap().armed = true;

        let changes = set_armed(&mut project, TrackId(2), true).unwrap();

        assert!(project.track(TrackId(2)).unwrap().armed);
        assert!(
            !project.track(TrackId(1)).unwrap().armed,
            "同时只有一轨 armed"
        );
        assert_eq!(
            changes.tracks,
            vec![
                TrackChange::ArmedChanged { id: TrackId(1) },
                TrackChange::ArmedChanged { id: TrackId(2) },
            ],
            "两条轨的状态都变了，都要报"
        );
    }

    #[test]
    fn set_armed_on_missing_track_errors() {
        let mut project = project_with(TrackId(1), &[]);
        assert_eq!(
            set_armed(&mut project, TrackId(9), true).unwrap_err(),
            EditError::TrackMissing(TrackId(9))
        );
    }

    // ---------------------------------------------------------- 片段 ID 唯一性

    fn track_with_clips(id: u64, clips: &[u64]) -> Track {
        let mut track = another_track(id, "Extra");
        for (index, clip) in clips.iter().enumerate() {
            track.clips.push(motiflow_core::project::Clip::new(
                ClipId(*clip),
                "c",
                motiflow_core::time::Tick(index as i64 * 3840),
                motiflow_core::time::Tick(3840),
            ));
        }
        track
    }

    #[test]
    fn add_track_rejects_a_clip_id_used_on_another_track() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        let before = project.clone();

        assert_eq!(
            add_track(&mut project, track_with_clips(2, &[10])).unwrap_err(),
            EditError::DuplicateClipId(ClipId(10)),
            "跨轨重复的 ClipId 会让 ClipRef 静默改指"
        );
        assert_eq!(project, before);
    }

    #[test]
    fn add_track_rejects_a_clip_id_repeated_inside_the_new_track() {
        let mut project = project_with(TrackId(1), &[]);
        let before = project.clone();

        assert_eq!(
            add_track(&mut project, track_with_clips(2, &[7, 7])).unwrap_err(),
            EditError::DuplicateClipId(ClipId(7))
        );
        assert_eq!(project, before);
    }

    #[test]
    fn mix_setters_reject_non_finite_and_out_of_range_values() {
        let mut project = project_with(TrackId(1), &[]);
        let before = project.clone();
        for (result, field) in [
            (set_volume(&mut project, TrackId(1), f32::NAN), "volume"),
            (set_volume(&mut project, TrackId(1), 1.5), "volume"),
            (set_volume(&mut project, TrackId(1), -0.1), "volume"),
            (set_pan(&mut project, TrackId(1), f32::INFINITY), "pan"),
            (set_pan(&mut project, TrackId(1), -1.5), "pan"),
        ] {
            assert_eq!(result.unwrap_err(), EditError::InvalidMixValue(field));
        }
        assert_eq!(project, before, "非法值不能写进工程");

        assert_eq!(
            set_volume(&mut project, TrackId(1), 0.5)
                .unwrap()
                .tracks
                .len(),
            1
        );
        assert_eq!(project.tracks[0].volume, 0.5);
        assert!(
            set_volume(&mut project, TrackId(1), 0.5)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            set_pan(&mut project, TrackId(1), -0.5)
                .unwrap()
                .tracks
                .len(),
            1
        );
        assert_eq!(project.tracks[0].pan, -0.5);
        assert!(set_pan(&mut project, TrackId(1), -0.5).unwrap().is_empty());
    }
}
