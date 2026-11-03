//! 跨帧状态：选中轨、编辑片段、录音目标都用稳定 ID。
//!
//! `Vec` 下标只允许出现在当帧的命中测试与绘制里。存进这里的东西必须能在
//! 「删片段 / 撤销 / 排轨道顺序」之后仍然指向同一个对象；指不到就按下面写死的
//! 规则回退，不留给各调用点自己决定。
//!
//! 迁移是分步的（`docs/BASELINE_PLAN.md` A 阶段）：现在只接了编辑片段，
//! `selected_track` / `armed_track` / `record_clip` 还留在 `App` 上，下一步搬进来。

use arranger_core::project::{ClipRef, Project};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorRefs {
    /// 钢琴卷帘的编辑目标。`None` = 没有可编辑片段（不再用 `(0, 0)` 当空值）。
    pub editor_clip: Option<ClipRef>,
    /// 上次解析出的编辑片段下标。引用失效时靠它找回「相邻的那一块」。
    ///
    /// 删除走 `Vec::remove`，被删位置正好由后一块顶上；所以拿旧下标夹一下，
    /// 得到的天然就是「下一条，没有就上一条」。
    editor_hint: Option<usize>,
}

impl EditorRefs {
    /// 从某个片段起手（打开工程 / 新建工程时用）。
    pub fn with_editor_clip(editor_clip: Option<ClipRef>) -> Self {
        Self {
            editor_clip,
            editor_hint: None,
        }
    }

    /// 每次编辑后 / 每帧调一次：引用还能解析就顺手记下位置提示。
    pub fn refresh(&mut self, project: &Project) {
        self.editor_hint = self
            .editor_clip
            .and_then(|at| project.clip_index(at))
            .map(|(_, clip)| clip);
    }

    /// 修正失效引用。回退规则写死在这里，别在调用点再写一份。
    pub fn repair(&mut self, project: &Project) {
        let Some(at) = self.editor_clip else {
            self.editor_hint = None;
            return;
        };
        if project.has_clip(at) {
            return;
        }

        // 先在同一轨里找相邻块（旧下标夹一下），再退到全工程第一块。
        let next = project
            .track(at.track)
            .filter(|track| !track.clips.is_empty())
            .map(|track| {
                let index = self.editor_hint.unwrap_or(0).min(track.clips.len() - 1);
                ClipRef {
                    track: track.id,
                    clip: track.clips[index].id,
                }
            })
            .or_else(|| {
                project.tracks.iter().find_map(|track| {
                    track.clips.first().map(|clip| ClipRef {
                        track: track.id,
                        clip: clip.id,
                    })
                })
            });

        self.editor_clip = next;
        self.refresh(project);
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

    /// 撤销/重做来回按，编辑目标要么指向存在的块，要么是 `None`，不许悬空。
    #[test]
    fn undo_and_redo_never_leave_a_dangling_target() {
        let project = project_with(&[(TrackId(1), &[ClipId(10), ClipId(11)])]);
        let mut refs = EditorRefs::with_editor_clip(Some(ClipRef {
            track: TrackId(1),
            clip: ClipId(11),
        }));
        refs.refresh(&project);
        let mut history = History::default();
        let mut editor = project;

        history.push(&editor, &refs);
        editor.tracks[0].clips.remove(1);
        refs.repair(&editor);

        for _ in 0..4 {
            assert!(history.undo(&mut editor, &mut refs));
            refs.repair(&editor);
            assert!(
                refs.editor_clip.is_none_or(|at| editor.has_clip(at)),
                "撤销后编辑目标悬空"
            );

            assert!(history.redo(&mut editor, &mut refs));
            refs.repair(&editor);
            assert!(
                refs.editor_clip.is_none_or(|at| editor.has_clip(at)),
                "重做后编辑目标悬空"
            );

            // 再撤一次，回到循环开头那一步。
            assert!(history.undo(&mut editor, &mut refs));
            refs.repair(&editor);
            assert!(
                refs.editor_clip.is_none_or(|at| editor.has_clip(at)),
                "往返之后编辑目标悬空"
            );
            history.push(&editor, &refs);
        }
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
