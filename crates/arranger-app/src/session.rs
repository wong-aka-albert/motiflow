//! 工程编辑的事务边界。
//!
//! UI 不再直接改工程、不再自己压撤销：所有写操作都走 [`Session::apply`]，
//! 它负责「工作副本 → 换入 → 压撤销 → 分配状态编号」这一串顺序，
//! 失败时工程一次都没被碰过。
//!
//! 三件事只有这里知道：
//!
//! - **撤销栈**：一层 = 工程快照 + 当时的编辑目标（[`EditorRefs`]）。撤销是编辑的
//!   精确逆操作，编辑目标必须跟着回来，否则回来的是「旧数据 + 新位置」这个从没
//!   存在过的状态（实机报过）。
//! - **保存点**：用状态编号比较，不做全工程 `==`。这样「编辑 → 保存 → 撤销 →
//!   重做回到保存点」能正确清掉标题里的星号。
//! - **内存预算**：按层数和估算字节数裁剪，至少留最近一层。

use arranger_core::project::Project;

use crate::edit::{ChangeSet, EditError};
use crate::refs::EditorRefs;

/// 撤销层数上限。
const MAX_LAYERS: usize = 200;
/// 撤销快照的估算总字节上限（目标值，单层超了也至少留一层）。
const MAX_BYTES: usize = 256 * 1024 * 1024;

/// UI 拿到的唯一成果：有没有真的变、这次操作的返回值、以及**实际改了什么**。
///
/// `changes` 由编辑函数产出，调用方原样转给音频/引用层，不许自己再拼一份。
#[derive(Clone, Debug)]
pub struct Commit<T> {
    pub changed: bool,
    pub value: T,
    pub changes: ChangeSet,
}

/// 一层历史：工程快照 + 当时的编辑目标 + 那一步的状态编号。
struct Revision {
    project: Project,
    refs: EditorRefs,
    state: u64,
    bytes: usize,
}

/// 进行中的手势：只存一份起点，过程中不动历史。
struct GestureBase {
    project: Project,
    refs: EditorRefs,
    state: u64,
}

pub struct Session {
    project: Project,
    undo: Vec<Revision>,
    redo: Vec<Revision>,
    /// 当前工程的状态编号。每次真改动分配一个新的。
    state: u64,
    next_state: u64,
    /// 保存点所在的状态编号。`None` = 保存点已被裁掉，dirty 恒为真。
    saved: Option<u64>,
    /// 保存点那份工程。**过渡期兜底**：手势路径（`push_undo`）绕开 `apply` 直接改
    /// 工程，状态编号看不出变化，只能拿内容和保存点比一次。C 阶段全部改走 `apply`
    /// 之后，这个字段连同 `suspect` 一起删。
    baseline: Project,
    /// 上次保存/提交之后，可能有绕开 `apply` 的改动（`push_undo` 置位）。
    suspect: bool,
    undo_bytes: usize,
    /// 上次裁剪发生过。读一次就清（状态栏提示一次）。
    trimmed: bool,
    /// 进行中的手势。`Some` 期间不许 `apply` / `push_undo`：一次拖动只能记一层。
    gesture: Option<GestureBase>,
}

impl Session {
    pub fn new(project: Project) -> Self {
        let baseline = project.clone();
        Self {
            project,
            undo: Vec::new(),
            redo: Vec::new(),
            state: 1,
            next_state: 2,
            saved: Some(1),
            baseline,
            suspect: false,
            undo_bytes: 0,
            trimmed: false,
            gesture: None,
        }
    }

    // ------------------------------------------------------------ 只读

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// 自上次保存以来有没有真改动。
    ///
    /// 正常路径只比状态编号（撤销/重做回到保存点就该是干净的）；
    /// 只有过渡期手势留下 `suspect` 时才做一次全工程比较。
    pub fn is_dirty(&self) -> bool {
        if self.saved != Some(self.state) {
            return true;
        }
        self.suspect && self.project != self.baseline
    }

    #[cfg(test)]
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    // ------------------------------------------------------------ 写入口

    /// 唯一的提交点。顺序不能改：
    ///
    /// 1. 在**工作副本**上跑编辑函数，失败直接 `?`——`self.project` 一次都没被碰；
    /// 2. 工程没变 → `changed = false`，不占历史、不动状态编号；
    /// 3. 变了 → 旧值直接进撤销栈（不多克隆一份），分配新状态编号，清空 redo。
    pub fn apply<T>(
        &mut self,
        refs: &mut EditorRefs,
        op: impl FnOnce(&mut Project) -> Result<(T, ChangeSet), EditError>,
    ) -> Result<Commit<T>, EditError> {
        debug_assert!(
            self.gesture.is_none(),
            "手势进行中调了 apply：一次拖动只能记一层，别在拖动里做一次性编辑"
        );
        let mut work = self.project.clone();
        let (value, changes) = op(&mut work)?;
        if work == self.project {
            return Ok(Commit {
                changed: false,
                value,
                changes,
            });
        }
        // 工程变了却报「什么也没改」：说明编辑函数少报了一条事实。
        // 测试里直接炸出来；发布版按「变了」处理，宁可多重报音频，也不漏。
        debug_assert!(
            !changes.is_empty(),
            "工程被改了但 ChangeSet 是空的：编辑函数漏报了事实"
        );
        let previous = std::mem::replace(&mut self.project, work);
        self.push(previous, refs.clone());
        self.state = self.next();
        self.suspect = false;
        Ok(Commit {
            changed: true,
            value,
            changes,
        })
    }

    /// 手势期间的写入口：直接改当前工程，历史只在 commit 时动。
    ///
    /// 它同时立起 `suspect`：这条路的改动状态编号看不见，`is_dirty` 会拿内容和
    /// 保存点比一次。调它之后调用方自己负责同步音频（手势提交/取消时统一做）。
    pub fn project_mut(&mut self) -> &mut Project {
        self.suspect = true;
        &mut self.project
    }

    // ------------------------------------------------------------ 手势事务

    /// 开始一次手势：**只在这里**拍一份工程快照，过程中不再压栈。
    ///
    /// 手势期间直接改工程（`project_mut`），历史只在 `commit_gesture` 时动。
    pub fn begin_gesture(&mut self, refs: &EditorRefs) {
        // 重复 begin 保留最早那份 base：宁可多记一点，也不能把手势起点冲掉。
        if self.gesture.is_some() {
            return;
        }
        self.gesture = Some(GestureBase {
            project: self.project.clone(),
            refs: refs.clone(),
            state: self.state,
        });
    }

    pub fn in_gesture(&self) -> bool {
        self.gesture.is_some()
    }

    /// 手势收尾：真改了才记一层，没改就什么都不留（空拖动不该出现「撤销没反应」）。
    ///
    /// 返回是否产生了历史层。
    pub fn commit_gesture(&mut self) -> bool {
        let Some(base) = self.gesture.take() else {
            return false;
        };
        if self.project == base.project {
            return false;
        }
        let bytes = base.project.undo_weight();
        self.undo.push(Revision {
            project: base.project,
            refs: base.refs,
            state: base.state,
            bytes,
        });
        self.undo_bytes += bytes;
        self.redo.clear();
        self.state = self.next();
        self.suspect = false;
        self.trim();
        true
    }

    /// 取消手势：工程和编辑目标都回起点，**不占历史**。
    ///
    /// 返回是否真的回退了（没改过就是 `false`，调用方不用刷界面）。
    pub fn cancel_gesture(&mut self, refs: &mut EditorRefs) -> bool {
        let Some(base) = self.gesture.take() else {
            return false;
        };
        if self.project == base.project {
            *refs = base.refs;
            return false;
        }
        self.project = base.project;
        *refs = base.refs;
        self.suspect = false;
        true
    }

    /// 撤销一步。成功时返回「整份工程换了」的 `ChangeSet`。
    pub fn undo(&mut self, refs: &mut EditorRefs) -> Option<ChangeSet> {
        let revision = self.undo.pop()?;
        let previous = std::mem::replace(&mut self.project, revision.project);
        let previous_refs = std::mem::replace(refs, revision.refs);
        self.redo.push(Revision {
            project: previous,
            refs: previous_refs,
            state: self.state,
            bytes: revision.bytes,
        });
        self.state = revision.state;
        self.suspect = false;
        Some(ChangeSet::replaced_everything(refs.editor_clip))
    }

    /// 重做一步。
    pub fn redo(&mut self, refs: &mut EditorRefs) -> Option<ChangeSet> {
        let revision = self.redo.pop()?;
        let previous = std::mem::replace(&mut self.project, revision.project);
        let previous_refs = std::mem::replace(refs, revision.refs);
        self.undo.push(Revision {
            project: previous,
            refs: previous_refs,
            state: self.state,
            bytes: revision.bytes,
        });
        self.undo_bytes += revision.bytes;
        self.state = revision.state;
        self.suspect = false;
        Some(ChangeSet::replaced_everything(refs.editor_clip))
    }

    /// 记下当前状态就是保存点。
    pub fn mark_saved(&mut self) {
        self.saved = Some(self.state);
        self.baseline = self.project.clone();
        self.suspect = false;
    }

    /// 换工程（新建 / 打开）：历史、状态编号、裁剪提示全部重置。
    pub fn reset(&mut self, project: Project) {
        self.project = project;
        self.undo.clear();
        self.redo.clear();
        self.undo_bytes = 0;
        self.trimmed = false;
        self.state = self.next();
        self.saved = Some(self.state);
        self.baseline = self.project.clone();
        self.suspect = false;
    }

    /// 取走「撤销被裁剪过」的提示（读一次就清）。
    pub fn take_trimmed_notice(&mut self) -> bool {
        std::mem::take(&mut self.trimmed)
    }

    // ------------------------------------------------------------ 内部

    fn next(&mut self) -> u64 {
        let state = self.next_state;
        self.next_state += 1;
        state
    }

    /// 把一份旧状态压进撤销栈，并清空 redo、按预算裁剪。
    fn push(&mut self, project: Project, refs: EditorRefs) {
        let bytes = project.undo_weight();
        let state = self.state;
        self.undo.push(Revision {
            project,
            refs,
            state,
            bytes,
        });
        self.undo_bytes += bytes;
        self.redo.clear();
        self.trim();
    }

    /// 从最老的开始裁，**至少保留最近一层**（单层可以超预算）。
    fn trim(&mut self) {
        while self.undo.len() > 1 && (self.undo.len() > MAX_LAYERS || self.undo_bytes > MAX_BYTES) {
            let dropped = self.undo.remove(0);
            self.undo_bytes = self.undo_bytes.saturating_sub(dropped.bytes);
            self.trimmed = true;
            // 保存点所在的快照被裁掉：再也回不到「干净」那个状态了，
            // 只能等下次保存。不能因为「差不多」就把星号去掉。
            if self.saved == Some(dropped.state) {
                self.saved = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arranger_core::project::{
        Clip, ClipId, ClipRef, Instrument, Note, Project, Track, TrackId,
    };
    use arranger_core::time::{Tick, TimeSignature};

    use crate::edit;

    fn project() -> Project {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut track = Track::new(TrackId(1), "Bass", Instrument::Unloaded);
        track
            .clips
            .push(Clip::new(ClipId(10), "Bass 1", Tick::ZERO, Tick(3840)));
        project.tracks.push(track);
        project
    }

    fn clip() -> ClipRef {
        ClipRef {
            track: TrackId(1),
            clip: ClipId(10),
        }
    }

    /// 模拟一次「改了再提交」的手势：只记一层。
    fn gesture(session: &mut Session, refs: &EditorRefs, edit: impl FnOnce(&mut Project)) {
        session.begin_gesture(refs);
        edit(session.project_mut());
        session.commit_gesture();
    }

    fn rename(to: &'static str) -> impl FnOnce(&mut Project) -> Result<((), ChangeSet), EditError> {
        move |project| {
            edit::tracks::rename_track(project, TrackId(1), to).map(|changes| ((), changes))
        }
    }

    #[test]
    fn one_apply_produces_exactly_one_undo_entry() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();

        let commit = session.apply(&mut refs, rename("Kick")).unwrap();

        assert!(commit.changed);
        assert_eq!(session.undo_depth(), 1);
        assert_eq!(session.project().track(TrackId(1)).unwrap().name, "Kick");
    }

    #[test]
    fn noop_does_not_push_undo_or_change_state() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();

        // 改成同样的名字：编辑函数报空 ChangeSet，工程没变。
        let commit = session.apply(&mut refs, rename("Bass")).unwrap();

        assert!(!commit.changed);
        assert_eq!(session.undo_depth(), 0);
        assert!(!session.is_dirty());
    }

    #[test]
    fn failed_edit_does_not_push_undo_and_leaves_project_unchanged() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let before = session.project().clone();

        let result = session.apply(&mut refs, |project| {
            edit::tracks::rename_track(project, TrackId(9), "Ghost").map(|changes| ((), changes))
        });

        assert_eq!(result.unwrap_err(), EditError::TrackMissing(TrackId(9)));
        assert_eq!(session.undo_depth(), 0);
        assert_eq!(session.project(), &before);
        assert!(!session.is_dirty());
    }

    #[test]
    fn apply_clears_redo() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();
        session.undo(&mut refs).unwrap();
        assert!(session.can_redo());

        session.apply(&mut refs, rename("Snare")).unwrap();

        assert!(!session.can_redo(), "新编辑之后旧的重做链就该作废");
    }

    #[test]
    fn undo_restores_engine_state_and_refs() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::with_editor_clip(Some(clip()));

        session.apply(&mut refs, rename("Kick")).unwrap();
        let changes = session.undo(&mut refs).unwrap();

        assert_eq!(session.project().track(TrackId(1)).unwrap().name, "Bass");
        assert!(changes.project_replaced, "换快照必须报「整份换了」");
        assert!(!session.is_dirty(), "回到保存点应该是干净的");
    }

    #[test]
    fn undo_marks_the_editor_selection_as_invalidated() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::with_editor_clip(Some(clip()));
        session.apply(&mut refs, rename("Kick")).unwrap();

        let changes = session.undo(&mut refs).unwrap();

        assert!(
            changes
                .notes
                .iter()
                .any(|change| change.selection_invalidated),
            "整份快照换入后，片段内下标不可信，必须让上层清选择"
        );
    }

    #[test]
    fn dirty_returns_false_when_redo_reaches_savepoint() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();
        session.mark_saved();
        assert!(!session.is_dirty());

        session.apply(&mut refs, rename("Snare")).unwrap();
        assert!(session.is_dirty());

        session.undo(&mut refs).unwrap();
        assert!(!session.is_dirty(), "撤销回到保存点就该干净");

        session.undo(&mut refs).unwrap();
        assert!(session.is_dirty(), "退到保存点之前是脏的");

        session.redo(&mut refs).unwrap();
        assert!(!session.is_dirty(), "重做回到保存点也该干净");
    }

    #[test]
    fn undo_trimmed_is_reported_once() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();

        assert!(!session.take_trimmed_notice(), "没裁剪过就别提示");
        // 手工塞进超预算的历史：只验提示语义，不真造 256 MB。
        session.undo_bytes = MAX_BYTES + 1;
        gesture(&mut session, &refs, |project| {
            project.tracks[0].name = "Snare".to_owned();
        });

        assert!(session.take_trimmed_notice());
        assert!(!session.take_trimmed_notice(), "提示只报一次");
    }

    #[test]
    fn trimming_keeps_at_least_the_newest_layer() {
        let mut session = Session::new(project());
        let refs = EditorRefs::default();
        session.undo_bytes = MAX_BYTES + 1;

        gesture(&mut session, &refs, |project| {
            project.tracks[0].name = "Kick".to_owned();
        });

        assert_eq!(session.undo_depth(), 1, "单层可以超预算，但不许裁空");
    }

    #[test]
    fn dirty_stays_true_after_savepoint_is_trimmed() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap(); // 这一步是保存点
        session.mark_saved();
        session.apply(&mut refs, rename("Snare")).unwrap();
        assert!(session.is_dirty());

        // 现在把保存点那一层裁掉：再也回不去了，dirty 必须一直是真。
        // 把预算撑到远超上限，保证裁剪一路裁到只剩最近一层。
        session.undo_bytes = MAX_BYTES * 2;
        gesture(&mut session, &refs, |project| {
            project.tracks[0].name = "Lead".to_owned();
        });

        assert!(session.is_dirty());
        assert_eq!(session.saved, None);
    }

    #[test]
    fn reset_clears_history_and_starts_clean() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();

        session.reset(project());

        assert!(!session.can_undo() && !session.can_redo());
        assert!(!session.is_dirty());
    }

    #[test]
    fn snapshots_are_deep_copies() {
        // 压栈之后继续改工程，历史里那份不受影响。
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let note = Note {
            at: Tick(0),
            key: 60,
            velocity: 100,
            length: Tick(240),
        };
        session
            .apply(&mut refs, |project| {
                edit::notes::insert_notes(project, clip(), &[note])
            })
            .unwrap();

        session.undo(&mut refs).unwrap();

        assert!(
            session.project().clip(clip()).unwrap().notes.is_empty(),
            "撤销后音符该没了"
        );
    }

    /// 两条轨：1 号带片段 10，2 号带片段 20。
    fn two_track_project() -> Project {
        let mut project = project();
        let mut second = Track::new(TrackId(2), "Lead", Instrument::Unloaded);
        second
            .clips
            .push(Clip::new(ClipId(20), "Lead 1", Tick::ZERO, Tick(3840)));
        project.tracks.push(second);
        project
    }

    /// 实机报过的那一步：Bass 只有一块，删掉后退到别的轨；撤销要把目标指回来。
    #[test]
    fn undo_restores_the_editor_target_after_delete() {
        let mut session = Session::new(two_track_project());
        let target = ClipRef {
            track: TrackId(1),
            clip: ClipId(10),
        };
        let lead = ClipRef {
            track: TrackId(2),
            clip: ClipId(20),
        };
        let mut refs = EditorRefs::with_editor_clip(Some(target));
        refs.refresh(session.project());

        // 删除 = 一次手势：起点快照里还带着那块。
        session.begin_gesture(&refs);
        session.project_mut().tracks[0].clips.clear();
        session.commit_gesture();
        refs.repair(session.project());
        assert_eq!(refs.editor_clip, Some(lead), "删完先退到别的轨");

        assert!(session.undo(&mut refs).is_some());
        refs.repair(session.project());
        assert_eq!(
            refs.editor_clip,
            Some(target),
            "撤销要把编辑目标指回恢复的块"
        );
        assert!(session.project().has_clip(target), "指回去的块必须真的存在");
    }

    /// 撤销/重做来回按：编辑目标和选中轨要么指向存在的对象，要么是 `None`，不许悬空。
    #[test]
    fn undo_and_redo_never_leave_a_dangling_target() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::with_editor_clip(Some(clip()));
        refs.selected_track = Some(TrackId(1));
        refs.refresh(session.project());

        session.begin_gesture(&refs);
        session.project_mut().tracks[0].clips.clear();
        session.commit_gesture();
        refs.repair(session.project());

        for round in 0..4 {
            assert!(session.undo(&mut refs).is_some(), "第 {round} 轮撤销没了");
            refs.repair(session.project());
            assert!(
                refs.editor_clip
                    .is_none_or(|at| session.project().has_clip(at)),
                "第 {round} 轮撤销后编辑目标悬空"
            );
            assert!(
                refs.selected_track
                    .is_none_or(|id| session.project().track(id).is_some()),
                "第 {round} 轮撤销后选中轨悬空"
            );

            assert!(session.redo(&mut refs).is_some());
            refs.repair(session.project());
            assert!(
                refs.editor_clip
                    .is_none_or(|at| session.project().has_clip(at)),
                "第 {round} 轮重做后编辑目标悬空"
            );

            assert!(session.undo(&mut refs).is_some());
            refs.repair(session.project());
            session.begin_gesture(&refs);
            session.project_mut().tracks[0].name = format!("改名{round}");
            session.commit_gesture();
        }
    }

    /// 删轨 → 撤销：选中轨要回到被恢复的那条，而不是停在顶上来的邻居。
    #[test]
    fn undo_restores_the_selected_track() {
        let mut session = Session::new(two_track_project());
        let mut refs = EditorRefs::default();
        refs.selected_track = Some(TrackId(2));
        refs.refresh(session.project());

        session.begin_gesture(&refs);
        session.project_mut().tracks.remove(1);
        session.commit_gesture();
        refs.repair(session.project());
        assert_eq!(refs.selected_track, Some(TrackId(1)), "删完先落到邻居");

        assert!(session.undo(&mut refs).is_some());
        refs.repair(session.project());
        assert_eq!(refs.selected_track, Some(TrackId(2)));
        assert!(session.project().track(TrackId(2)).is_some());
    }

    /// 重做要把「删除之后」的样子原样还回来（含退到别的轨的目标）。
    #[test]
    fn redo_brings_back_the_post_delete_state() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::with_editor_clip(Some(clip()));
        refs.refresh(session.project());

        session.begin_gesture(&refs);
        session.project_mut().tracks.clear();
        session.commit_gesture();
        refs.repair(session.project());
        let after_delete = refs.clone();

        assert!(session.undo(&mut refs).is_some());
        refs.repair(session.project());
        assert!(session.redo(&mut refs).is_some());
        refs.repair(session.project());

        assert_eq!(refs, after_delete, "重做要回到删除后的状态");
        assert!(session.project().tracks.is_empty());
    }

    /// 手势提交之后 dirty 必须是脏的（状态编号在 commit 时才换）。
    #[test]
    fn a_committed_gesture_marks_the_project_dirty() {
        let mut session = Session::new(project());
        let refs = EditorRefs::default();

        gesture(&mut session, &refs, |project| {
            project.tracks[0].name = "Kick".to_owned();
        });

        assert!(session.is_dirty(), "内容变了就必须是脏的");
    }

    /// 不进撤销的改动（arm/mute 这类）也要算脏：`project_mut` 会立 `suspect`。
    #[test]
    fn a_mutation_outside_a_gesture_still_counts_as_dirty() {
        let mut session = Session::new(project());
        session.project_mut().tracks[0].armed = true;
        assert!(session.is_dirty());
    }

    /// 保存点之后又来一次空手势：还是干净的。
    #[test]
    fn a_noop_gesture_after_save_stays_clean() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();
        session.mark_saved();

        session.begin_gesture(&refs);
        session.commit_gesture();
        session.begin_gesture(&refs);
        session.commit_gesture();

        assert!(!session.is_dirty());
    }

    // ------------------------------------------------------------ 手势事务

    /// 一次拖动只记一层：过程中改多少次都不进历史。
    #[test]
    fn one_gesture_produces_exactly_one_undo_entry() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let before = session.project().clone();

        session.begin_gesture(&refs);
        for bar in 1..=5 {
            session.project_mut().tracks[0].clips[0].start = Tick(bar * 3840);
        }
        assert_eq!(session.undo_depth(), 0, "拖动过程中不许进历史");
        assert!(session.commit_gesture());

        assert_eq!(session.undo_depth(), 1);
        session.undo(&mut refs).unwrap();
        assert_eq!(session.project(), &before, "撤销要回到拖动开始前");
    }

    /// 挪了 2 像素又挪回来：没有变化就不该留下「按了没反应」的一层。
    #[test]
    fn a_gesture_that_changes_nothing_leaves_no_history() {
        let mut session = Session::new(project());
        let refs = EditorRefs::default();

        session.begin_gesture(&refs);
        session.project_mut().tracks[0].clips[0].start = Tick(3840);
        session.project_mut().tracks[0].clips[0].start = Tick(0);
        assert!(!session.commit_gesture());

        assert_eq!(session.undo_depth(), 0);
        assert!(!session.can_undo());
        assert!(!session.is_dirty());
    }

    /// Esc：回起点、不占历史、编辑目标也一起回去。
    #[test]
    fn cancel_gesture_restores_base_without_history() {
        let mut session = Session::new(two_track_project());
        let mut refs = EditorRefs::with_editor_clip(Some(clip()));
        let before = session.project().clone();
        let refs_before = refs.clone();

        session.begin_gesture(&refs);
        session.project_mut().tracks[0].clips[0].start = Tick(7680);
        refs.selected_track = Some(TrackId(2));
        assert!(session.cancel_gesture(&mut refs));

        assert_eq!(session.project(), &before);
        assert_eq!(refs, refs_before, "取消也要把编辑目标送回起点");
        assert_eq!(session.undo_depth(), 0);
        assert!(!session.is_dirty());
    }

    /// 没改过就取消：不报「回退了」，也不该占历史。
    #[test]
    fn cancelling_an_untouched_gesture_reports_no_change() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();

        session.begin_gesture(&refs);
        assert!(!session.cancel_gesture(&mut refs));
        assert!(!session.can_undo());
    }

    /// commit 之后手势就结束了：再 commit / cancel 都是空操作。
    #[test]
    fn a_finished_gesture_cannot_be_committed_twice() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();

        session.begin_gesture(&refs);
        session.project_mut().tracks[0].name = "Kick".to_owned();
        assert!(session.commit_gesture());
        assert!(!session.commit_gesture());
        assert!(!session.cancel_gesture(&mut refs));
        assert_eq!(session.undo_depth(), 1);
    }

    /// 重复 begin：保留最早那份 base，撤销仍然回到这次拖动最开始的位置。
    #[test]
    fn a_second_begin_keeps_the_first_base() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let before = session.project().clone();

        session.begin_gesture(&refs);
        session.project_mut().tracks[0].clips[0].start = Tick(3840);
        // 第二次 begin（比如拖动中途又触发了一次 hit）不该把起点冲掉。
        session.begin_gesture(&refs);
        session.project_mut().tracks[0].clips[0].start = Tick(7680);
        assert!(session.commit_gesture());

        session.undo(&mut refs).unwrap();
        assert_eq!(session.project(), &before);
    }
}
