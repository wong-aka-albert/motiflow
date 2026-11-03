//! 跨帧状态：选中轨、编辑片段、录音目标都用稳定 ID。
//!
//! `Vec` 下标只允许出现在当帧的命中测试与绘制里。存进这里的东西必须能在
//! 「删片段 / 删轨 / 撤销 / 排轨道顺序」之后仍然指向同一个对象；指不到就按下面
//! 写死的规则回退，不留给各调用点自己决定。
//!
//! 两处故意不在这里：
//! - `armed_track`：`Track::armed` 就是唯一事实，再缓存一份 ID 只是多一个会不同步的
//!   副本，所以按需从工程里查（`App::armed_track_id`）。
//! - `selected_notes`：片段内下标，换了编辑目标就没有意义；撤销后
//!   `after_project_change` 也会清掉，放进快照只会多存一份立刻失效的数据。

use arranger_core::project::{ClipRef, Project, TrackId};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorRefs {
    /// 选中轨。`None` = 空工程 / 没选中。
    pub selected_track: Option<TrackId>,
    /// 钢琴卷帘的编辑目标。`None` = 没有可编辑片段（不再用 `(0, 0)` 当空值）。
    pub editor_clip: Option<ClipRef>,
    /// 录音期间临时放进工程的那块预览片段。停止录音时按它原地换成正式片段。
    pub record_clip: Option<ClipRef>,
    /// 上次解析出的编辑片段下标。引用失效时靠它找回「相邻的那一块」。
    ///
    /// 删除走 `Vec::remove`，被删位置正好由后一块顶上；所以拿旧下标夹一下，
    /// 得到的天然就是「下一条，没有就上一条」。
    editor_hint: Option<usize>,
    /// 上次解析出的选中轨下标。删轨后靠它落到「同位置的下一条」。
    track_hint: Option<usize>,
}

impl EditorRefs {
    /// 从某个片段起手（打开工程 / 新建工程时用）。
    pub fn with_editor_clip(editor_clip: Option<ClipRef>) -> Self {
        Self {
            editor_clip,
            ..Default::default()
        }
    }

    /// 每次编辑后 / 每帧调一次：引用还能解析就顺手记下位置提示。
    pub fn refresh(&mut self, project: &Project) {
        self.track_hint = self.selected_track.and_then(|id| project.track_index(id));
        self.editor_hint = self
            .editor_clip
            .and_then(|at| project.clip_index(at))
            .map(|(_, clip)| clip);
    }

    /// 修正失效引用。回退规则写死在这里，别在调用点再写一份。
    pub fn repair(&mut self, project: &Project) {
        self.repair_selected_track(project);
        self.repair_editor_clip(project);
        // 录音目标不回退：目标没了就是没有预览块，停止录音时按「新建一块」处理
        // （`stop_recording` 里 preview 为空的分支），不去猜用户想录哪儿。
        if let Some(at) = self.record_clip
            && !project.has_clip(at)
        {
            self.record_clip = None;
        }
        self.refresh(project);
    }

    fn repair_selected_track(&mut self, project: &Project) {
        let Some(id) = self.selected_track else {
            return;
        };
        if project.track(id).is_some() {
            return;
        }
        // 删轨：落到同位置的下一条（没有就最后一条），全删光 → `None`。
        let index = self
            .track_hint
            .unwrap_or(0)
            .min(project.tracks.len().saturating_sub(1));
        self.selected_track = project.tracks.get(index).map(|track| track.id);
    }

    fn repair_editor_clip(&mut self, project: &Project) {
        let Some(at) = self.editor_clip else {
            return;
        };
        if project.has_clip(at) {
            return;
        }

        // 回退分三步，每步都有明确理由：
        // 1. 同一轨的相邻块（旧下标夹一下）——删一块，别把人跳走；
        // 2. 选中轨的第一块——整轨没了，就编你选中的那条；
        // 3. 工程第一块——兜底，别让卷帘空着；工程也空了就是 `None`。
        let same_track = project
            .track(at.track)
            .filter(|track| !track.clips.is_empty())
            .map(|track| {
                let index = self.editor_hint.unwrap_or(0).min(track.clips.len() - 1);
                ClipRef {
                    track: track.id,
                    clip: track.clips[index].id,
                }
            });
        let selected_track_first = self
            .selected_track
            .and_then(|id| project.track(id))
            .and_then(|track| {
                track.clips.first().map(|clip| ClipRef {
                    track: track.id,
                    clip: clip.id,
                })
            });
        let project_first = project.tracks.iter().find_map(|track| {
            track.clips.first().map(|clip| ClipRef {
                track: track.id,
                clip: clip.id,
            })
        });

        self.editor_clip = same_track.or(selected_track_first).or(project_first);
    }
}

/// 一层撤销历史：工程快照 + **当时的编辑目标**。
///
/// 引用必须跟工程一起进历史。否则「删掉正在编辑的片段 → 撤销」会把工程恢复，
/// 而编辑目标已经在上一步退到别的片段上了，回不来（实机报过）。
#[derive(Clone)]
pub struct Snapshot {
    pub project: Project,
    pub refs: EditorRefs,
}

/// 撤销/重做栈。
///
/// 眼下还是「整份工程快照 + 引用」；B 阶段会搬进 `Session`，并把按层数裁剪
/// 改成按字节预算。**语义先定死**：一步撤销 = 工程和编辑目标一起回到操作前。
pub struct History {
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    limit: usize,
}

impl Default for History {
    fn default() -> Self {
        Self::new(64)
    }
}

impl History {
    pub fn new(limit: usize) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            limit: limit.max(1),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// 记录一步：当前状态进 undo，redo 作废。
    pub fn push(&mut self, project: &Project, refs: &EditorRefs) {
        self.undo.push(Snapshot {
            project: project.clone(),
            refs: refs.clone(),
        });
        if self.undo.len() > self.limit {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// 回退一步：工程和编辑目标一起换回去。没有历史时返回 `false`。
    pub fn undo(&mut self, project: &mut Project, refs: &mut EditorRefs) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.redo.push(Snapshot {
            project: std::mem::replace(project, previous.project),
            refs: std::mem::replace(refs, previous.refs),
        });
        true
    }

    /// 前进一步。没有历史时返回 `false`。
    pub fn redo(&mut self, project: &mut Project, refs: &mut EditorRefs) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(Snapshot {
            project: std::mem::replace(project, next.project),
            refs: std::mem::replace(refs, next.refs),
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arranger_core::project::{Clip, ClipId, Instrument, Track, TrackId};
    use arranger_core::time::{Tick, TimeSignature};

    fn project_with(clips: &[(TrackId, &[ClipId])]) -> Project {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        for (id, ids) in clips {
            let mut track = Track::new(*id, "T", Instrument::Unloaded);
            for (index, clip) in ids.iter().enumerate() {
                track
                    .clips
                    .push(Clip::new(*clip, "c", Tick(index as i64 * 3840), Tick(3840)));
            }
            project.tracks.push(track);
        }
        project
    }

    #[test]
    fn repair_picks_the_next_clip_in_the_same_track() {
        let mut project = project_with(&[(TrackId(1), &[ClipId(10), ClipId(11), ClipId(12)])]);
        let mut refs = EditorRefs {
            editor_clip: Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(10),
            }),
            ..Default::default()
        };
        refs.refresh(&project);
        assert_eq!(refs.editor_hint, Some(0));

        // 删掉第一块：后一块顶上来，旧下标 0 夹一下正好是它。
        project.tracks[0].clips.remove(0);
        refs.repair(&project);

        assert_eq!(
            refs.editor_clip,
            Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(11)
            }),
            "应该落到相邻的下一条，而不是第一块"
        );
    }

    #[test]
    fn repair_keeps_the_target_when_it_still_resolves() {
        let project = project_with(&[(TrackId(1), &[ClipId(10), ClipId(11)])]);
        let mut refs = EditorRefs {
            editor_clip: Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(11),
            }),
            ..Default::default()
        };
        refs.repair(&project);
        assert_eq!(
            refs.editor_clip,
            Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(11)
            })
        );
    }

    #[test]
    fn repair_falls_back_to_another_track_when_the_track_is_gone() {
        let mut project = project_with(&[(TrackId(1), &[ClipId(10)]), (TrackId(2), &[ClipId(20)])]);
        let mut refs = EditorRefs {
            editor_clip: Some(ClipRef {
                track: TrackId(2),
                clip: ClipId(20),
            }),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks.remove(1);
        refs.repair(&project);

        assert_eq!(
            refs.editor_clip,
            Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(10)
            }),
            "整轨没了就退到第一块"
        );
    }

    #[test]
    fn repair_clears_everything_when_no_clip_survives() {
        let mut project = project_with(&[(TrackId(1), &[ClipId(10)])]);
        let mut refs = EditorRefs {
            editor_clip: Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(10),
            }),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks.clear();
        refs.repair(&project);

        assert_eq!(refs.editor_clip, None);
        assert_eq!(refs.editor_hint, None);
    }

    /// 撤销是整份快照换入：只要片段还在，引用必须指回同一个对象，
    /// 不能因为"删过一次"就落到别的片段上（这是 A 阶段最直接的用户可见收益）。
    #[test]
    fn undo_style_restore_keeps_the_same_clip() {
        let project = project_with(&[(TrackId(1), &[ClipId(10), ClipId(11)])]);
        let target = ClipRef {
            track: TrackId(1),
            clip: ClipId(11),
        };
        let mut refs = EditorRefs::with_editor_clip(Some(target));
        refs.refresh(&project);

        // 删掉前一块再撤销：中间 repair 过，但引用的 ID 一直没变。
        let mut edited = project.clone();
        edited.tracks[0].clips.remove(0);
        refs.repair(&edited);
        assert_eq!(refs.editor_clip, Some(target), "删别的块不能动编辑目标");

        let restored = project;
        refs.repair(&restored);
        assert_eq!(refs.editor_clip, Some(target));
        assert_eq!(restored.clip_index(target), Some((0, 1)));
    }

    /// 实机报过的那一步：Bass 只有一块，删掉后退到别的轨；撤销要把目标指回来。
    #[test]
    fn undo_restores_the_editor_target_after_delete() {
        let project = project_with(&[(TrackId(1), &[ClipId(10)]), (TrackId(2), &[ClipId(20)])]);
        let target = ClipRef {
            track: TrackId(1),
            clip: ClipId(10),
        };
        let mut refs = EditorRefs::with_editor_clip(Some(target));
        refs.refresh(&project);
        let mut history = History::default();
        let mut editor = project;

        // `push_undo` 在删除之前压栈：快照里的工程还带着那块。
        history.push(&editor, &refs);
        editor.tracks[0].clips.clear();
        refs.repair(&editor);
        assert_eq!(
            refs.editor_clip,
            Some(ClipRef {
                track: TrackId(2),
                clip: ClipId(20)
            }),
            "删完先退到别的轨"
        );

        assert!(history.undo(&mut editor, &mut refs));
        refs.repair(&editor);
        assert_eq!(
            refs.editor_clip,
            Some(target),
            "撤销要把编辑目标指回恢复的块"
        );
        assert!(editor.has_clip(target), "指回去的块必须真的存在");
    }

    /// 撤销/重做来回按：编辑目标和选中轨要么指向存在的对象，要么是 `None`，不许悬空。
    #[test]
    fn undo_and_redo_never_leave_a_dangling_target() {
        let project = project_with(&[(TrackId(1), &[ClipId(10), ClipId(11)])]);
        let mut refs = EditorRefs::with_editor_clip(Some(ClipRef {
            track: TrackId(1),
            clip: ClipId(11),
        }));
        refs.selected_track = Some(TrackId(1));
        refs.refresh(&project);
        let mut history = History::default();
        let mut editor = project;

        history.push(&editor, &refs);
        editor.tracks[0].clips.remove(1);
        refs.repair(&editor);

        let check = |refs: &EditorRefs, editor: &Project, when: &str| {
            assert!(
                refs.editor_clip.is_none_or(|at| editor.has_clip(at)),
                "{when}编辑目标悬空"
            );
            assert!(
                refs.selected_track
                    .is_none_or(|id| editor.track(id).is_some()),
                "{when}选中轨悬空"
            );
        };

        for _ in 0..4 {
            assert!(history.undo(&mut editor, &mut refs));
            refs.repair(&editor);
            check(&refs, &editor, "撤销后");

            assert!(history.redo(&mut editor, &mut refs));
            refs.repair(&editor);
            check(&refs, &editor, "重做后");

            // 再撤一次，回到循环开头那一步。
            assert!(history.undo(&mut editor, &mut refs));
            refs.repair(&editor);
            check(&refs, &editor, "往返之后");
            history.push(&editor, &refs);
        }
    }

    /// 编辑目标所在轨被删：编辑目标跟着（已经修好的）选中轨走，而不是全工程第一块。
    #[test]
    fn deleting_the_edited_track_falls_back_to_the_selected_track() {
        let mut project = project_with(&[
            (TrackId(1), &[ClipId(10)]),
            (TrackId(2), &[ClipId(20)]),
            (TrackId(3), &[ClipId(30)]),
        ]);
        let mut refs = EditorRefs {
            selected_track: Some(TrackId(3)),
            editor_clip: Some(ClipRef {
                track: TrackId(3),
                clip: ClipId(30),
            }),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks.remove(2);
        refs.repair(&project);

        assert_eq!(refs.selected_track, Some(TrackId(2)), "选中轨落到上一条");
        assert_eq!(
            refs.editor_clip,
            Some(ClipRef {
                track: TrackId(2),
                clip: ClipId(20)
            }),
            "编辑目标跟着选中轨，不是跳回工程第一块"
        );
    }

    // ---------------------------------------------------------------- 选中轨

    #[test]
    fn deleting_the_selected_track_selects_the_next_one() {
        let mut project = project_with(&[(TrackId(1), &[]), (TrackId(2), &[]), (TrackId(3), &[])]);
        let mut refs = EditorRefs {
            selected_track: Some(TrackId(2)),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks.remove(1);
        refs.repair(&project);

        assert_eq!(
            refs.selected_track,
            Some(TrackId(3)),
            "删掉的选中轨由同位置的下一条顶上"
        );
    }

    #[test]
    fn deleting_the_last_selected_track_selects_the_previous_one() {
        let mut project = project_with(&[(TrackId(1), &[]), (TrackId(2), &[]), (TrackId(3), &[])]);
        let mut refs = EditorRefs {
            selected_track: Some(TrackId(3)),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks.remove(2);
        refs.repair(&project);

        assert_eq!(refs.selected_track, Some(TrackId(2)));
    }

    #[test]
    fn deleting_another_track_keeps_the_selection() {
        let mut project = project_with(&[(TrackId(1), &[]), (TrackId(2), &[]), (TrackId(3), &[])]);
        let mut refs = EditorRefs {
            selected_track: Some(TrackId(3)),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks.remove(0);
        refs.repair(&project);

        assert_eq!(
            refs.selected_track,
            Some(TrackId(3)),
            "删的是前面的轨，选中的对象没变，只是位置前移了"
        );
        assert_eq!(
            refs.selected_track.and_then(|id| project.track_index(id)),
            Some(1)
        );
    }

    #[test]
    fn deleting_every_track_clears_the_refs() {
        let mut project = project_with(&[(TrackId(1), &[ClipId(10)])]);
        let mut refs = EditorRefs {
            selected_track: Some(TrackId(1)),
            editor_clip: Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(10),
            }),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks.clear();
        refs.repair(&project);

        assert_eq!(refs.selected_track, None);
        assert_eq!(refs.editor_clip, None);
    }

    /// 排轨道顺序只动 `Vec` 位置，选中轨和编辑目标必须还指着同一对象。
    #[test]
    fn track_reorder_keeps_every_ref_pointing_at_the_same_objects() {
        let mut project = project_with(&[(TrackId(1), &[ClipId(10)]), (TrackId(2), &[ClipId(20)])]);
        let mut refs = EditorRefs {
            selected_track: Some(TrackId(2)),
            editor_clip: Some(ClipRef {
                track: TrackId(2),
                clip: ClipId(20),
            }),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks.swap(0, 1);
        refs.repair(&project);

        assert_eq!(refs.selected_track, Some(TrackId(2)));
        assert_eq!(
            refs.editor_clip.and_then(|at| project.clip_index(at)),
            Some((0, 0)),
            "对象没变，只是换到了第一个位置"
        );
    }

    // ---------------------------------------------------------------- 录音目标

    #[test]
    fn deleting_the_record_clip_clears_it() {
        let mut project = project_with(&[(TrackId(1), &[ClipId(10), ClipId(11)])]);
        let mut refs = EditorRefs {
            record_clip: Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(11),
            }),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks[0].clips.remove(1);
        refs.repair(&project);

        assert_eq!(refs.record_clip, None);
    }

    /// 删别的片段不影响录音目标——这正是下标版本要手工 `-1`、还错过的那一步。
    #[test]
    fn deleting_another_clip_keeps_the_record_target() {
        let mut project = project_with(&[(TrackId(1), &[ClipId(10), ClipId(11), ClipId(12)])]);
        let mut refs = EditorRefs {
            record_clip: Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(12),
            }),
            ..Default::default()
        };
        refs.refresh(&project);

        project.tracks[0].clips.remove(0);
        refs.repair(&project);

        assert_eq!(
            refs.record_clip.and_then(|at| project.clip_index(at)),
            Some((0, 1)),
            "引用没变，位置前移了一格"
        );
    }

    // ---------------------------------------------------------------- 其它

    /// 旧文件/异常输入：解析不到就是 `None` + 不 panic。
    #[test]
    fn unresolved_refs_are_none_not_panic() {
        let project = project_with(&[(TrackId(1), &[ClipId(10)])]);
        let mut refs = EditorRefs {
            selected_track: Some(TrackId(99)),
            editor_clip: Some(ClipRef {
                track: TrackId(99),
                clip: ClipId(99),
            }),
            record_clip: Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(99),
            }),
            ..Default::default()
        };

        refs.repair(&project);

        assert_eq!(refs.selected_track, Some(TrackId(1)), "退到第一轨");
        assert_eq!(
            refs.editor_clip,
            Some(ClipRef {
                track: TrackId(1),
                clip: ClipId(10)
            }),
            "退到第一块"
        );
        assert_eq!(refs.record_clip, None);
    }

    /// 删轨 → 撤销：选中轨要回到被恢复的那条，而不是停在顶上来的邻居。
    #[test]
    fn undo_restores_the_selected_track() {
        let project = project_with(&[(TrackId(1), &[]), (TrackId(2), &[])]);
        let mut refs = EditorRefs {
            selected_track: Some(TrackId(2)),
            ..Default::default()
        };
        refs.refresh(&project);
        let mut history = History::default();
        let mut editor = project;

        history.push(&editor, &refs);
        editor.tracks.remove(1);
        refs.repair(&editor);
        assert_eq!(refs.selected_track, Some(TrackId(1)), "删完先落到邻居");

        assert!(history.undo(&mut editor, &mut refs));
        refs.repair(&editor);
        assert_eq!(refs.selected_track, Some(TrackId(2)));
        assert!(editor.track(TrackId(2)).is_some());
    }

    /// 重做要把「删除之后」的样子原样还回来（含退到别的轨的目标）。
    #[test]
    fn redo_brings_back_the_post_delete_state() {
        let project = project_with(&[(TrackId(1), &[ClipId(10)])]);
        let mut refs = EditorRefs::with_editor_clip(Some(ClipRef {
            track: TrackId(1),
            clip: ClipId(10),
        }));
        refs.refresh(&project);
        let mut history = History::default();
        let mut editor = project;

        history.push(&editor, &refs);
        editor.tracks.clear();
        refs.repair(&editor);
        let after_delete = refs.clone();

        assert!(history.undo(&mut editor, &mut refs));
        refs.repair(&editor);
        assert!(history.redo(&mut editor, &mut refs));
        refs.repair(&editor);

        assert_eq!(refs, after_delete, "重做要回到删除后的状态");
        assert!(editor.tracks.is_empty());
    }
}
