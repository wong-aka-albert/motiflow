//! 片段的纯编辑。

use motiflow_core::performance::split_at;
use motiflow_core::project::{Clip, ClipId, ClipRef, Note, Project, TrackId};
use motiflow_core::time::Tick;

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
        if track_ref.is_audio() != clip.is_audio() {
            return Err(EditError::ClipKindMismatch {
                track,
                audio: clip.is_audio(),
            });
        }
        if let Some(other) = track_ref.clip_overlapping(clip.start, clip.end(), None) {
            return Err(EditError::ClipOverlap {
                bar: p.meter.bar_index_at(clip.start) + 1,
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
    // API 用 take_clip_id 分配；旧 UI/导入路径可能显式传入 ID。两条路都在
    // 真正落位时推进同一个持久游标，后续删除/撤销才不会把 ID 再发出去。
    p.reserve_clip_id(clip.id);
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

/// 用一份新音符替换片段内容（只换音符，演奏事件原样保留）。
///
/// ID / 起点 / 名字 / CC 都不动——撤销之后引用还能指回同一块。
/// 录音收尾需要连 CC 和长度一起换，走 `edit::performance::set_recorded_clip_content`。
pub fn replace_notes(
    p: &mut Project,
    at: ClipRef,
    notes: Vec<Note>,
) -> Result<ChangeSet, EditError> {
    let performance = p
        .clip(at)
        .map(|clip| clip.performance.clone())
        .ok_or(EditError::ClipMissing(at))?;
    super::performance::set_clip_content(p, at, notes, performance)
}

/// 补录完成后替换同一片段的音频引用。ID、起点、名字和选区都保持不变，
/// 旧 WAV 不删除；撤销由 Session 的工程快照恢复旧引用。
pub fn replace_audio(
    p: &mut Project,
    at: ClipRef,
    audio: motiflow_core::project::AudioClip,
    length: Tick,
) -> Result<ChangeSet, EditError> {
    if length <= Tick::ZERO {
        return Err(EditError::InvalidClipLength(at));
    }
    let Some(clip) = p.clip_mut(at) else {
        return Err(EditError::ClipMissing(at));
    };
    clip.audio = Some(audio);
    clip.length = length;
    Ok(ChangeSet {
        clips: vec![ClipChange::AudioChanged { at }],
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

/// 批量删除。已经不存在的引用跳过；一块都没删到就是空 `ChangeSet`。
///
/// 一次事务里删多块，撤销只需一层——用户按的是「删除选中的片段」，
/// 不该变成 N 次撤销。
pub fn delete_clips(p: &mut Project, refs: &[ClipRef]) -> Result<ChangeSet, EditError> {
    let mut changes = ChangeSet::default();
    for at in refs {
        if p.clip(*at).is_none() {
            continue;
        }
        changes.clips.extend(delete_clip(p, *at)?.clips);
    }
    Ok(changes)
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

/// 把想要的拆分点吸附到网格上，并要求结果严格落在片段内部。
///
/// 吸附**相对片段起点**算，不是相对时间轴原点：片段不是从网格线上起手时
/// （改过长度、从别的工程打开），按绝对时间轴吸附会把切点推到片段外面去，
/// 而用户想切的是「这块里的第 n 格」。
///
/// 返回 `None` = 吸附后仍然切在边上或外面，调用方拿 [`EditError::SplitOutsideClip`]
/// 或者自己那句提示；这里不返回 `Result`，因为它不碰工程。
pub fn snapped_cut(clip: &Clip, desired: Tick, grid: Tick) -> Option<Tick> {
    let grid = grid.0.max(1);
    let rel = desired.0 - clip.start.0;
    // `round()` 对负数是四舍五入；播放头在片段左边时结果会 <= 0，下面自然被拒。
    let snapped = (rel as f64 / grid as f64).round() as i64 * grid;
    let cut = clip.start + Tick(snapped);
    (clip.start < cut && cut < clip.end()).then_some(cut)
}

/// 按切点把一段音符分到两半（片段内坐标）。
///
/// 三分类，一次遍历：
/// - `end <= cut`：整只留左；
/// - `at >= cut`：整只进右，`at` 减去切点；
/// - 其余 = 跨界：两边各留一段。切点严格落在片段内部，所以两段都至少 1 tick，
///   不用再补 `max(1)`；也**不**把跨界音符吸附到网格——那会把音符变短或变长。
fn split_notes(notes: &[Note], cut: Tick) -> (Vec<Note>, Vec<Note>) {
    let mut left = Vec::with_capacity(notes.len());
    let mut right = Vec::new();
    for note in notes {
        if note.end() <= cut {
            left.push(*note);
        } else if note.at >= cut {
            right.push(Note {
                at: note.at - cut,
                ..*note
            });
        } else {
            left.push(Note {
                length: cut - note.at,
                ..*note
            });
            right.push(Note {
                at: Tick::ZERO,
                length: note.end() - cut,
                ..*note
            });
        }
    }
    (left, right)
}

/// 在 `cut` 处把片段拆成两块。
///
/// 规则（`docs/BASELINE_PLAN.md` 3.1）：
/// 1. 左块 ID、起点、名字都不变，只把长度收到切点；右块 `start = cut`，
///    长度 = 原终点 - 切点，ID 用调用方给的 `right_id`（新 ID 只能由调用方
///    从整个工程里算，编辑函数不许自己发明）；
/// 2. 音符见 [`split_notes`]；
/// 3. 拆出来的右块紧跟在左块后面，同一轨仍按起点有序。
///
/// 拆不改变片段占用的总区间，所以**不需要**再查一遍重叠：拆之前不叠，拆之后也不会叠。
/// 贴边（`cut <= start || cut >= end`）会被拒——切在边上等于没切，只是白占一层撤销。
pub fn split_clip(
    p: &mut Project,
    at: ClipRef,
    cut: Tick,
    right_id: ClipId,
) -> Result<ChangeSet, EditError> {
    let Some(track) = p.track(at.track) else {
        return Err(EditError::ClipMissing(at));
    };
    let Some(index) = track.clip_index(at.clip) else {
        return Err(EditError::ClipMissing(at));
    };
    let clip = &track.clips[index];
    if cut <= clip.start || cut >= clip.end() {
        return Err(EditError::SplitOutsideClip { at, cut });
    }
    if find_clip_id(p, right_id).is_some() {
        return Err(EditError::DuplicateClipId(right_id));
    }
    let cut_rel = cut - clip.start;
    let (left_notes, right_notes) = split_notes(&clip.notes, cut_rel);
    let (left_performance, right_performance) = split_at(&clip.performance, cut_rel);
    // 音频按「切点换算成源文件帧」拆，左右两半共用同一个文件区间。
    let (left_audio, right_audio) = if let Some(audio) = &clip.audio {
        let left_half = Tick(cut_rel.0 / 2);
        let right_half = Tick((clip.end() - cut).0 / 2);
        if audio.is_empty() {
            // 空白区域没有源帧可切；两块仍各自表示一段时间线范围。
            let mut left = audio.clone();
            left.fade_in = left.fade_in.clamp(Tick::ZERO, left_half);
            left.fade_out = left.fade_out.clamp(Tick::ZERO, left_half);
            let mut right = audio.clone();
            right.fade_in = right.fade_in.clamp(Tick::ZERO, right_half);
            right.fade_out = right.fade_out.clamp(Tick::ZERO, right_half);
            (Some(left), Some(right))
        } else {
            if audio.frames < 2 {
                return Err(EditError::SplitOutsideClip { at, cut });
            }
            let cut_sec = p.tempo.tick_to_sec(cut) - p.tempo.tick_to_sec(clip.start);
            let left_frames = ((cut_sec * f64::from(audio.sample_rate)).round() as u64)
                .clamp(1, audio.frames.saturating_sub(1));
            let mut left = audio.clone();
            left.frames = left_frames;
            left.fade_in = left.fade_in.clamp(Tick::ZERO, left_half);
            left.fade_out = left.fade_out.clamp(Tick::ZERO, left_half);
            let mut right = audio.clone();
            right.source_frame = audio.source_frame.saturating_add(left_frames);
            right.frames = audio.frames - left_frames;
            right.fade_in = right.fade_in.clamp(Tick::ZERO, right_half);
            right.fade_out = right.fade_out.clamp(Tick::ZERO, right_half);
            (Some(left), Some(right))
        }
    } else {
        (None, None)
    };
    let right = Clip {
        id: right_id,
        name: clip.name.clone(),
        start: cut,
        length: clip.end() - cut,
        notes: right_notes,
        performance: right_performance,
        audio: right_audio,
    };

    p.reserve_clip_id(right_id);
    let track = p.track_mut(at.track).expect("上面刚查过轨道存在");
    {
        let clip = &mut track.clips[index];
        clip.length = cut_rel;
        clip.notes = left_notes;
        clip.performance = left_performance;
        clip.audio = left_audio;
    }
    track.clips.insert(index + 1, right);

    let right = ClipRef {
        track: at.track,
        clip: right_id,
    };
    Ok(ChangeSet {
        clips: vec![ClipChange::Split {
            source: at,
            left: at,
            right,
        }],
        // 两块的内容都变了，两块的片段内下标都不可信。
        notes: vec![
            NoteChange {
                clip: at.clip,
                selection_invalidated: true,
            },
            NoteChange {
                clip: right_id,
                selection_invalidated: true,
            },
        ],
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::testing::{at, project_with};
    use motiflow_core::project::Track;
    use motiflow_core::time::Tick;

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
    fn overlap_error_uses_the_meter_map_for_its_bar_number() {
        let mut project = project_with(TrackId(1), &[]);
        let change = project.meter.bar_start(4).unwrap();
        project
            .meter
            .insert(change, motiflow_core::time::TimeSignature::new(6, 8));
        let at = project.meter.bar_start(5).unwrap();
        add_clip(
            &mut project,
            TrackId(1),
            Clip::new(ClipId(10), "existing", at, Tick(6 * 480)),
        )
        .unwrap();

        let err = add_clip(
            &mut project,
            TrackId(1),
            Clip::new(ClipId(11), "new", at, Tick(6 * 480)),
        )
        .unwrap_err();

        assert_eq!(
            err,
            EditError::ClipOverlap {
                bar: 6,
                name: "existing".to_owned()
            }
        );
    }

    #[test]
    fn add_rejects_a_duplicate_clip_id_even_on_another_track() {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        project.tracks.push(motiflow_core::project::Track::new(
            TrackId(2),
            "T2",
            motiflow_core::project::Instrument::Unloaded,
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
        let changes = replace_notes(&mut project, at, notes.clone()).unwrap();

        let after = project.clip(at).unwrap();
        assert_eq!(after.id, before.id);
        assert_eq!(after.start, before.start);
        assert_eq!(after.name, before.name);
        assert_eq!(after.notes, notes);
        assert_eq!(after.length, before.length, "内容替换不能改变片段长度");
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
        let err = replace_notes(&mut project, missing, Vec::new()).unwrap_err();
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

    // ---------------------------------------------------------------- 拆分

    /// 一块 1 小节的片段（`[0, 3840)`），塞进去一段音符。
    fn project_with_notes(notes: &[Note]) -> (Project, ClipRef) {
        let mut project = project_with(TrackId(1), &[ClipId(10)]);
        project.track_mut(TrackId(1)).expect("刚才造过这条轨").clips[0].notes = notes.to_vec();
        (project, at(TrackId(1), ClipId(10)))
    }

    fn note(at: i64, length: i64) -> Note {
        Note {
            at: Tick(at),
            key: 60,
            velocity: 100,
            length: Tick(length),
        }
    }

    #[test]
    fn split_moves_whole_notes_to_the_right_half() {
        let (mut project, clip) =
            project_with_notes(&[note(0, 480), note(1920, 480), note(2400, 480)]);

        split_clip(&mut project, clip, Tick(1920), ClipId(11)).unwrap();

        let left = project.clip(clip).unwrap();
        let right = project
            .clip(ClipRef {
                track: clip.track,
                clip: ClipId(11),
            })
            .unwrap();
        assert_eq!(left.notes, vec![note(0, 480)], "切点左边的整只音符不动");
        assert_eq!(
            right.notes,
            vec![note(0, 480), note(480, 480)],
            "右边的音符位置相对新片段起点重算"
        );
    }

    #[test]
    fn split_cuts_crossing_note_into_two() {
        let (mut project, clip) = project_with_notes(&[note(1440, 960)]);
        let whole = 960;

        split_clip(&mut project, clip, Tick(1920), ClipId(11)).unwrap();

        let left = project.clip(clip).unwrap();
        let right = project
            .clip(ClipRef {
                track: clip.track,
                clip: ClipId(11),
            })
            .unwrap();
        assert_eq!(left.notes, vec![note(1440, 480)], "跨界音符左半收到切点");
        assert_eq!(right.notes, vec![note(0, 480)], "右半从新片段起点开始");
        assert_eq!(
            left.notes[0].length.0 + right.notes[0].length.0,
            whole,
            "跨界的音符拆完总长不变，接缝听不出来"
        );
    }

    #[test]
    fn split_rejects_tick_outside_clip() {
        let (mut project, clip) = project_with_notes(&[note(0, 480)]);
        let before = project.clone();

        for cut in [Tick(0), Tick(3840), Tick(9999)] {
            assert_eq!(
                split_clip(&mut project, clip, cut, ClipId(11)).unwrap_err(),
                EditError::SplitOutsideClip { at: clip, cut },
                "切在边上或外面都不行（{cut:?}）"
            );
            assert_eq!(project, before, "拒绝时不能改工程");
        }
    }

    #[test]
    fn split_ids_are_unique() {
        let (mut project, clip) = project_with_notes(&[]);
        // 右块想用已经存在的 ID：音频层按 ID 索引会撞车。
        let before = project.clone();
        assert_eq!(
            split_clip(&mut project, clip, Tick(1920), ClipId(10)).unwrap_err(),
            EditError::DuplicateClipId(ClipId(10))
        );
        assert_eq!(project, before);

        // 正常拆分之后，工程里每块片段的 ID 仍然唯一。
        split_clip(&mut project, clip, Tick(1920), ClipId(11)).unwrap();
        let ids: Vec<ClipId> = project
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .map(|clip| clip.id)
            .collect();
        let mut unique = ids.clone();
        unique.sort_by_key(|id| id.0);
        unique.dedup();
        assert_eq!(ids.len(), unique.len(), "拆分不能制造重复 ID");
    }

    #[test]
    fn split_reports_left_and_right_ids() {
        let (mut project, clip) = project_with_notes(&[note(0, 480)]);
        let original = project.clip(clip).unwrap().clone();

        let changes = split_clip(&mut project, clip, Tick(1920), ClipId(11)).unwrap();

        let right = ClipRef {
            track: clip.track,
            clip: ClipId(11),
        };
        assert_eq!(
            changes.clips,
            vec![ClipChange::Split {
                source: clip,
                left: clip,
                right
            }]
        );
        // 报的两块都得真的在工程里，而且首尾相接铺满原来的区间。
        let left = project.clip(clip).unwrap();
        let right_clip = project.clip(right).unwrap();
        assert_eq!(left.id, original.id, "左块保留原 ID：撤销/引用都还指它");
        assert_eq!(left.start, original.start);
        assert_eq!(left.length, Tick(1920));
        assert_eq!(right_clip.start, Tick(1920));
        assert_eq!(right_clip.end(), original.end());
        assert_eq!(left.end(), right_clip.start, "两块首尾相接，不留空也不叠");
        assert_eq!(project.track(clip.track).unwrap().clips.len(), 2);
    }

    #[test]
    fn snapped_cut_rounds_to_the_grid_and_stays_inside() {
        let mut clip = Clip::new(ClipId(10), "c", Tick::ZERO, Tick(3840));
        let grid = Tick(240); // 1/16

        assert_eq!(snapped_cut(&clip, Tick(1000), grid), Some(Tick(960)));
        assert_eq!(snapped_cut(&clip, Tick(1100), grid), Some(Tick(1200)));
        assert_eq!(snapped_cut(&clip, Tick(-500), grid), None, "片段左边不行");
        assert_eq!(snapped_cut(&clip, Tick(4000), grid), None, "片段右边不行");
        assert_eq!(
            snapped_cut(&clip, Tick(3840), grid),
            None,
            "正好切在末尾不算"
        );

        // 片段自己不在网格线上时，按「片段里的第 n 格」吸附，而不是按时间轴原点。
        clip.start = Tick(100);
        clip.length = Tick(3840);
        assert_eq!(snapped_cut(&clip, Tick(350), grid), Some(Tick(340)));
    }
    #[test]
    fn splitting_an_audio_clip_splits_its_source_range() {
        use motiflow_core::project::{AudioClip, TrackKind};

        let mut project = project_with(TrackId(1), &[]);
        let mut track = Track::new_audio(TrackId(1), "Audio");
        track.kind = TrackKind::Audio;
        let audio = AudioClip {
            path: "take.wav".into(),
            source_frame: 100,
            frames: 1000,
            file_frames: 2000,
            sample_rate: 1000,
            channels: 1,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        };
        let length = project.audio_length_ticks(Tick::ZERO, &audio);
        let clip = Clip::new_audio(ClipId(10), "take", Tick::ZERO, length, audio.clone());
        track.clips.push(clip);
        project.tracks = vec![track];

        let cut = Tick(length.0 / 2);
        let changes =
            split_clip(&mut project, at(TrackId(1), ClipId(10)), cut, ClipId(11)).unwrap();
        let left = project.track(TrackId(1)).unwrap().clips[0]
            .audio
            .as_ref()
            .unwrap();
        let right = project.track(TrackId(1)).unwrap().clips[1]
            .audio
            .as_ref()
            .unwrap();
        assert_eq!(left.frames + right.frames, audio.frames);
        assert_eq!(right.source_frame, audio.source_frame + left.frames);
        assert_eq!(left.frames, 500, "半秒应切在源文件中间");
        assert!(matches!(changes.clips[0], ClipChange::Split { .. }));
    }

    #[test]
    fn empty_audio_regions_split_on_the_timeline_without_source_frames() {
        let mut project = project_with(TrackId(1), &[]);
        let mut track = Track::new_audio(TrackId(1), "Audio");
        track.clips.push(Clip::new_audio(
            ClipId(10),
            "empty",
            Tick::ZERO,
            Tick(3840),
            motiflow_core::project::AudioClip::empty(),
        ));
        project.tracks = vec![track];

        split_clip(
            &mut project,
            at(TrackId(1), ClipId(10)),
            Tick(1920),
            ClipId(11),
        )
        .unwrap();

        let clips = &project.track(TrackId(1)).unwrap().clips;
        assert_eq!(clips[0].length, Tick(1920));
        assert_eq!(clips[1].start, Tick(1920));
        assert_eq!(clips[1].length, Tick(1920));
        assert!(
            clips
                .iter()
                .all(|clip| clip.audio.as_ref().unwrap().is_empty())
        );
    }

    #[test]
    fn audio_clips_cannot_be_added_to_a_midi_track() {
        let mut project = project_with(TrackId(1), &[]);
        let audio = motiflow_core::project::AudioClip {
            path: "take.wav".into(),
            source_frame: 0,
            frames: 10,
            file_frames: 10,
            sample_rate: 1000,
            channels: 1,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        };
        let clip = Clip::new_audio(ClipId(12), "take", Tick::ZERO, Tick(10), audio);
        assert!(matches!(
            add_clip(&mut project, TrackId(1), clip),
            Err(EditError::ClipKindMismatch { .. })
        ));
    }
}
