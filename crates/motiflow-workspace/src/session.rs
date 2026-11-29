//! 工程编辑的事务边界：**工程数据的唯一写入口**都在这里。
//!
//! 只有两种写法，别处拿不到 `&mut Project`：
//!
//! - [`Session::apply`]：一次性编辑。工作副本上跑纯函数，变了才换入，
//!   压一层撤销、分配新状态号。失败时工程一次都没被碰过。
//! - [`Session::begin`] → [`Session::write`] → [`Session::commit`] / [`Session::cancel`]：
//!   连续改动（拖动、录音）。开始时拍一份起点，过程中随便改，收尾时整段只记一层。
//!   **事务外 `write` 什么也不做**——这样「Esc 取消之后指针还按着」不会偷偷
//!   继续写工程（那正是以前取消不生效的原因）。
//!
//! 三件事只有这里知道：
//!
//! - **撤销栈**：一层 = 工程快照 + 当时的编辑目标（[`EditorRefs`]）。撤销是编辑的
//!   精确逆操作，编辑目标必须跟着回来，否则回来的是「旧数据 + 新位置」这个从没
//!   存在过的状态（实机报过）。
//! - **保存点**：用状态编号比较，不做全工程 `==`。`state` 只在内容真的变了之后
//!   推进（`apply` 的成功分支、`commit` 里有变化的那些），所以「保存 → 撤销 →
//!   重做回到保存点」能正确清掉标题里的星号，而任何没走这两个入口的写法都
//!   不存在。
//! - **内存预算**：按层数和估算字节数裁剪，至少留最近一层。

use motiflow_core::project::Project;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOrigin {
    User,
    Agent,
}

/// 一层历史：工程快照 + 当时的编辑目标 + 那一步的状态编号。
struct Revision {
    project: Project,
    refs: EditorRefs,
    state: u64,
    bytes: usize,
    /// 从这份快照前进到下一状态时的命令。undo/redo 搬运快照时一起搬运，
    /// 因此「重做 AI: 写贝斯」仍然显示同一个命令，而不是变成无名用户编辑。
    label: Option<String>,
    origin: EditOrigin,
}

/// 一次事务的句柄。**谁拿到它，谁才是这段事务的写入者。**
///
/// 只判「有没有开放事务」是不够的：Esc 取消掉一次推子拖动之后指针还按着，
/// 这时按 R 开了录音事务，那个旧推子的后续帧就会把音量和进录音里——
/// 它们俩本来毫无关系。带上句柄之后，旧持有者只能对着已经不存在的事务写，
/// 一律落空。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Txn(u64);

/// 进行中的事务：只存一份起点，过程中不动历史。
struct Open {
    /// 只发给 `begin` 的调用方。
    id: Txn,
    project: Project,
    refs: EditorRefs,
    state: u64,
    /// 事务里真的写过东西。用来回答「未收尾的改动算不算脏」。
    touched: bool,
}

pub struct Session {
    project: Project,
    undo: Vec<Revision>,
    redo: Vec<Revision>,
    /// 当前工程的状态编号。只有内容真的变了才分配新的。
    state: u64,
    next_state: u64,
    /// 保存点所在的状态编号。`None` = 保存点已被裁掉，dirty 恒为真。
    saved: Option<u64>,
    /// 磁盘保存点对应的持久 ID 游标。undo 可以恢复旧 state，但游标不回退；
    /// 仅比较 state 会漏掉「保存点 → 新建 → 撤销」后仍需保存的游标。
    saved_next_track_uid: u64,
    saved_next_clip_id: u64,
    undo_bytes: usize,
    /// 上次裁剪发生过。读一次就清（状态栏提示一次）。
    trimmed: bool,
    /// 进行中的事务（拖动 / 录音）。`Some` 期间只有 [`Session::write`] 能改工程。
    open: Option<Open>,
    /// 下一个事务句柄。只增不减，绝不会复用。
    next_txn: u64,
}

impl Session {
    pub fn new(mut project: Project) -> Self {
        project.ensure_ids();
        let saved_next_track_uid = project.next_track_uid;
        let saved_next_clip_id = project.next_clip_id;
        Self {
            project,
            undo: Vec::new(),
            redo: Vec::new(),
            state: 1,
            next_state: 2,
            saved: Some(1),
            saved_next_track_uid,
            saved_next_clip_id,
            undo_bytes: 0,
            trimmed: false,
            open: None,
            next_txn: 1,
        }
    }

    // ------------------------------------------------------------ 只读

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// 当前工程状态号。对外只作为 session-scoped 的乐观并发 token，不能暴露保存点语义。
    pub fn state(&self) -> u64 {
        self.state
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    #[cfg(test)]
    pub fn last_undo_label(&self) -> Option<&str> {
        self.undo
            .last()
            .and_then(|revision| revision.label.as_deref())
    }

    #[cfg(test)]
    pub fn last_undo_origin(&self) -> Option<EditOrigin> {
        self.undo.last().map(|revision| revision.origin)
    }

    /// 自上次保存以来有没有真改动。
    ///
    /// 两路都在这里收敛：
    /// - 事务收尾了：比较状态号和持久 ID 游标。撤销/重做回到保存点通常干净，
    ///   但若新建后撤销留下了领先磁盘的游标，仍必须保存才能防止重开复用 ID；
    /// - 事务还开着：写过东西就算脏。内容此刻不是任何历史状态，
    ///   哪怕最后拖回原点，也是 `commit` 时才发现「没变」，那会儿自然会变干净。
    pub fn is_dirty(&self) -> bool {
        if let Some(open) = &self.open
            && open.touched
        {
            return true;
        }
        self.saved != Some(self.state)
            || self.project.next_track_uid != self.saved_next_track_uid
            || self.project.next_clip_id != self.saved_next_clip_id
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    #[cfg(test)]
    pub fn undo_bytes(&self) -> usize {
        self.undo_bytes
    }

    // ------------------------------------------------------------ 写入口

    /// 一次性编辑的**唯一**提交点。顺序不能改：
    ///
    /// 1. 有事务开着就直接拒绝（`EditError::Busy`）——拖动/录音期间做一次性编辑
    ///    会把那一段历史劈成两半，撤销顺序就再也理不清了；
    /// 2. 在**工作副本**上跑编辑函数，失败直接 `?`——`self.project` 一次都没被碰；
    /// 3. 工程没变 → `changed = false`，不占历史、不动状态编号；
    /// 4. 变了 → 旧值直接进撤销栈（不多克隆一份），分配新状态编号，清空 redo。
    pub fn apply<T>(
        &mut self,
        refs: &mut EditorRefs,
        op: impl FnOnce(&mut Project) -> Result<(T, ChangeSet), EditError>,
    ) -> Result<Commit<T>, EditError> {
        self.apply_labelled_with(refs, None, EditOrigin::User, op)
    }

    /// Agent 的一次性编辑。标签直接随本次调用进入历史，不使用可能残留到下一
    /// 命令的 `set_next_label` 全局状态。
    pub fn apply_labelled<T, E>(
        &mut self,
        refs: &mut EditorRefs,
        label: &str,
        op: impl FnOnce(&mut Project) -> Result<(T, ChangeSet), E>,
    ) -> Result<Commit<T>, E>
    where
        E: From<EditError>,
    {
        self.apply_labelled_with(refs, Some(label), EditOrigin::Agent, op)
    }

    /// Document 适配层可以把 ApiError 直接带出工作副本；UI 仍使用 EditError。
    /// 两种错误类型都收敛到这一个私有提交路径。
    pub(crate) fn apply_labelled_with<T, E>(
        &mut self,
        refs: &mut EditorRefs,
        label: Option<&str>,
        origin: EditOrigin,
        op: impl FnOnce(&mut Project) -> Result<(T, ChangeSet), E>,
    ) -> Result<Commit<T>, E>
    where
        E: From<EditError>,
    {
        if self.open.is_some() {
            return Err(E::from(EditError::Busy));
        }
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
        self.push(previous, refs.clone(), label, origin);
        self.state = self.next();
        Ok(Commit {
            changed: true,
            value,
            changes,
        })
    }

    // ------------------------------------------------------------ 事务（拖动 / 录音）

    /// 开一次事务：**只在这里**拍一份工程快照，过程中不再压栈。
    ///
    /// 已经有事务开着时返回 `None` 并保留最早那份起点：宁可多记一点，
    /// 也不能把起点冲掉（那会让撤销回不到拖动之前）。
    pub fn begin(&mut self, refs: &EditorRefs) -> Option<Txn> {
        if self.open.is_some() {
            return None;
        }
        let id = Txn(self.next_txn);
        self.next_txn += 1;
        self.open = Some(Open {
            id,
            project: self.project.clone(),
            refs: refs.clone(),
            state: self.state,
            touched: false,
        });
        Some(id)
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// 事务里改工程的**唯一**入口，且必须拿对句柄。
    ///
    /// 句柄不对（事务已经取消/提交，或者当前开放的是另一个事务）就返回 `None`、
    /// 什么也不改。两条实际故障都靠这个挡住：
    /// - Esc 取消之后指针还按着，后续帧的 `dragged()` 写入落空；
    /// - 取消之后又开了录音事务，那只旧推子的写入同样落空——
    ///   它属于上一段事务，不能把值混进录音里。
    ///
    /// 返回被闭包包着的返回值，调用方据此更新自己的拖动状态。
    pub fn write<R>(&mut self, txn: Txn, f: impl FnOnce(&mut Project) -> R) -> Option<R> {
        let open = self.open.as_mut()?;
        if open.id != txn {
            return None;
        }
        open.touched = true;
        Some(f(&mut self.project))
    }

    /// 收尾：真改了才记一层，没改就什么都不留（空拖动不该出现「撤销没反应」）。
    /// 这是只需要布尔值的录音/测试路径包装；需要最终事实时调用
    /// [`Session::commit_with_changes`]。
    pub fn commit(&mut self, txn: Txn) -> bool {
        self.commit_with_changes(txn).changed
    }

    /// 从事务真正的起点计算一次最终 diff，不在逐帧拖动中发中间 Moved/Resized。
    /// 句柄不对时不关掉别人的事务；`changed` 独立于 placement diff 是否为空，
    /// 因为同一个事务入口也服务音符、表情等其他编辑。
    pub fn commit_with_changes(&mut self, txn: Txn) -> Commit<()> {
        let unchanged = || Commit {
            changed: false,
            value: (),
            changes: ChangeSet::default(),
        };
        if !self.owns(txn) {
            return unchanged();
        }
        let Some(open) = self.open.take() else {
            return unchanged();
        };
        if self.project == open.project {
            return unchanged();
        }
        let mut changes = crate::edit::clips::clip_placement_diff(&open.project, &self.project);
        changes.project_length = open.project.length != self.project.length;
        changes.loop_range = open.project.loop_range != self.project.loop_range;
        let bytes = open.project.undo_weight();
        self.undo.push(Revision {
            project: open.project,
            refs: open.refs,
            state: open.state,
            bytes,
            label: None,
            origin: EditOrigin::User,
        });
        self.undo_bytes += bytes;
        self.redo.clear();
        self.state = self.next();
        self.trim();
        Commit {
            changed: true,
            value: (),
            changes,
        }
    }

    /// 取消：工程和编辑目标都回起点，**不占历史**。
    ///
    /// 返回是否真的回退了（没改过就是 `false`，调用方不用刷界面）。
    pub fn cancel(&mut self, txn: Txn, refs: &mut EditorRefs) -> bool {
        if !self.owns(txn) {
            return false;
        }
        let Some(open) = self.open.take() else {
            return false;
        };
        if self.project == open.project {
            *refs = open.refs;
            return false;
        }
        self.project = open.project;
        *refs = open.refs;
        true
    }

    /// 句柄是不是当前这次事务的。
    fn owns(&self, txn: Txn) -> bool {
        self.open.as_ref().is_some_and(|open| open.id == txn)
    }

    /// 撤销一步。成功时返回「整份工程换了」的 `ChangeSet`。
    ///
    /// 事务开着时直接拒绝：那会把工程在手势底下换掉，拖动状态里存的值
    /// 立刻指向另一份内容。App 层也会拦，这里是 API 自己的防线。
    pub fn undo(&mut self, refs: &mut EditorRefs) -> Option<ChangeSet> {
        if self.open.is_some() {
            return None;
        }
        let revision = self.undo.pop()?;
        // uid 游标必须单调：撤销一次「加轨」后如果再新建轨，不能把刚撤销
        // 那条的 uid 再发出去——保留池/state manifest 会把它当成同一条轨。
        let next_uid = self.project.next_track_uid;
        let next_clip_id = self.project.next_clip_id;
        let project_id = self.project.project_id.clone();
        let label = revision.label.clone();
        let origin = revision.origin;
        let previous = std::mem::replace(&mut self.project, revision.project);
        self.project.next_track_uid = self.project.next_track_uid.max(next_uid);
        self.project.next_clip_id = self.project.next_clip_id.max(next_clip_id);
        // 保存前的撤销快照没有 project_id；撤销后仍留在同一个工程文件里，
        // 不能把 id 清掉让下一次保存变成“另一个工程”。
        if self.project.project_id.is_empty() {
            self.project.project_id = project_id;
        }
        let previous_refs = std::mem::replace(refs, revision.refs);
        // 计费跟着栈走：弹出的这份不再占内存，放回 redo 的那份要按自己的重量算。
        self.undo_bytes = self.undo_bytes.saturating_sub(revision.bytes);
        let bytes = previous.undo_weight();
        self.redo.push(Revision {
            project: previous,
            refs: previous_refs,
            state: self.state,
            bytes,
            label,
            origin,
        });
        self.state = revision.state;
        Some(ChangeSet::replaced_everything(refs.editor_clip))
    }

    /// 重做一步。事务开着时同样拒绝（理由见 [`Session::undo`]）。
    pub fn redo(&mut self, refs: &mut EditorRefs) -> Option<ChangeSet> {
        if self.open.is_some() {
            return None;
        }
        let revision = self.redo.pop()?;
        let next_uid = self.project.next_track_uid;
        let next_clip_id = self.project.next_clip_id;
        let project_id = self.project.project_id.clone();
        let label = revision.label.clone();
        let origin = revision.origin;
        let previous = std::mem::replace(&mut self.project, revision.project);
        self.project.next_track_uid = self.project.next_track_uid.max(next_uid);
        self.project.next_clip_id = self.project.next_clip_id.max(next_clip_id);
        if self.project.project_id.is_empty() {
            self.project.project_id = project_id;
        }
        let previous_refs = std::mem::replace(refs, revision.refs);
        let bytes = previous.undo_weight();
        self.undo.push(Revision {
            project: previous,
            refs: previous_refs,
            state: self.state,
            bytes,
            label,
            origin,
        });
        self.undo_bytes += bytes;
        self.state = revision.state;
        Some(ChangeSet::replaced_everything(refs.editor_clip))
    }

    /// 记下当前状态就是保存点。
    ///
    /// 事务没收尾就不许动：保存点会记在拖动**之前**那个状态号上，而磁盘上写的
    /// 却是拖动中的内容，之后撤销/星号全对不上。App 层会先拒；这里是 API 自己
    /// 的防线，release 版也生效。
    pub fn mark_saved(&mut self) {
        if self.open.is_some() {
            return;
        }
        self.saved = Some(self.state);
        self.saved_next_track_uid = self.project.next_track_uid;
        self.saved_next_clip_id = self.project.next_clip_id;
    }

    /// 换工程（新建 / 打开）：历史、状态编号、裁剪提示全部重置。
    ///
    /// 事务没收尾就不换：起点快照指的是**旧工程**，换掉之后它既撤不回去也
    /// 回滚不了，而句柄持有者还以为自己握着一整段事务。App 在调用前会先
    /// 收录音、取消手势；这里是 API 自己的防线，release 版同样生效。
    ///
    /// 返回是否真的换了工程。
    #[must_use]
    pub fn reset(&mut self, mut project: Project) -> bool {
        if self.open.is_some() {
            return false;
        }
        project.ensure_ids();
        self.project = project;
        self.undo.clear();
        self.redo.clear();
        self.undo_bytes = 0;
        self.trimmed = false;
        self.state = self.next();
        self.saved = Some(self.state);
        self.saved_next_track_uid = self.project.next_track_uid;
        self.saved_next_clip_id = self.project.next_clip_id;
        true
    }

    /// 保存时把音频素材路径规范化成新目录下的相对路径。
    ///
    /// 只允许内容完全相同的换入（片段 ID/位置/内容都不变），所以不压撤销、
    /// 不动状态号；撤销栈里的旧快照仍然指向旧路径，但旧路径依然有效。
    pub fn replace_paths_after_save(&mut self, project: Project) {
        debug_assert_eq!(project.tracks.len(), self.project.tracks.len());
        self.project = project;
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
    fn push(
        &mut self,
        project: Project,
        refs: EditorRefs,
        label: Option<&str>,
        origin: EditOrigin,
    ) {
        let bytes = project.undo_weight();
        let state = self.state;
        self.undo.push(Revision {
            project,
            refs,
            state,
            bytes,
            label: label.map(str::to_owned),
            origin,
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
    use motiflow_core::project::{
        Clip, ClipId, ClipRef, Instrument, Note, Project, Track, TrackId,
    };
    use motiflow_core::time::{Tick, TimeSignature};

    use crate::edit::{self, ClipChange};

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

    /// 开一次事务并拿到句柄（拿不到就是测试自己的前提错了）。
    fn begin(session: &mut Session, refs: &EditorRefs) -> Txn {
        session.begin(refs).expect("事务应当能打开")
    }

    /// 模拟一次「改了再提交」的事务：只记一层。
    fn gesture(session: &mut Session, refs: &EditorRefs, edit: impl FnOnce(&mut Project)) {
        let txn = begin(session, refs);
        session.write(txn, edit).unwrap();
        session.commit(txn);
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

    /// 建拍号点、改首段、删点各是一层；同值空操作不占历史。
    #[test]
    fn meter_point_edits_are_individually_undoable() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let at = Tick(4 * 3840);

        let inserted = session
            .apply(&mut refs, |project| {
                edit::project::set_time_signature_at(project, at, TimeSignature::new(3, 4))
                    .map(|changes| ((), changes))
            })
            .unwrap();
        assert!(inserted.changed && inserted.changes.meter_map);
        assert_eq!(session.undo_depth(), 1);

        let noop = session
            .apply(&mut refs, |project| {
                edit::project::set_time_signature_at(project, at, TimeSignature::new(3, 4))
                    .map(|changes| ((), changes))
            })
            .unwrap();
        assert!(!noop.changed);
        assert_eq!(session.undo_depth(), 1);

        session
            .apply(&mut refs, |project| {
                edit::project::set_time_signature(project, TimeSignature::new(6, 8))
                    .map(|changes| ((), changes))
            })
            .unwrap();
        assert_eq!(session.undo_depth(), 2);
        session
            .apply(&mut refs, |project| {
                edit::project::remove_time_signature_at(project, at).map(|changes| ((), changes))
            })
            .unwrap();
        assert_eq!(session.undo_depth(), 3);
        assert_eq!(session.project().meter.points().count(), 1);

        assert!(session.undo(&mut refs).unwrap().project_replaced);
        assert_eq!(
            session.project().meter.ts_at(Tick::ZERO),
            TimeSignature::new(6, 8)
        );
        assert_eq!(session.project().meter.ts_at(at), TimeSignature::new(3, 4));
        session.undo(&mut refs).unwrap();
        assert_eq!(
            session.project().meter.ts_at(Tick::ZERO),
            TimeSignature::new(4, 4)
        );
        assert_eq!(session.project().meter.ts_at(at), TimeSignature::new(3, 4));
        session.undo(&mut refs).unwrap();
        assert_eq!(session.project().meter.points().count(), 1);
        assert!(!session.can_undo() && !session.is_dirty());

        for _ in 0..3 {
            session.redo(&mut refs).unwrap();
        }
        assert_eq!(
            session.project().meter.ts_at(Tick::ZERO),
            TimeSignature::new(6, 8)
        );
        assert_eq!(session.project().meter.points().count(), 1);
        assert!(!session.can_redo());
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

    /// 长度没变、循环被夹回来：工程确实变了，`ChangeSet` 不能是空的
    /// （否则 `apply` 里的 `debug_assert` 直接炸，发布版还会漏同步音频）。
    #[test]
    fn trimming_the_loop_without_changing_the_length_still_counts_as_a_change() {
        // 载入的工程允许循环越界（`validate` 只要求 end > start）。
        let mut loaded = project();
        loaded.loop_range = Some((Tick(6 * 3840), Tick(10 * 3840)));
        let mut session = Session::new(loaded);
        let mut refs = EditorRefs::default();

        let commit = session
            .apply(&mut refs, |project| {
                edit::project::set_length(project, 8).map(|(_, changes)| ((), changes))
            })
            .unwrap();

        assert!(commit.changed);
        assert!(commit.changes.loop_range);
        assert_eq!(
            session.project().loop_range,
            Some((Tick(6 * 3840), Tick(8 * 3840)))
        );
        assert_eq!(session.undo_depth(), 1);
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

        assert!(session.reset(project()), "没有事务时换工程要成功");

        assert!(!session.can_undo() && !session.can_redo());
        assert!(!session.is_dirty());
    }

    /// 复核 5.2：事务没收尾时 `reset` 必须拒绝，**release 版也一样**。
    ///
    /// 这里以前只有 `debug_assert`：调试版崩，发布版把起点快照连同工程一起丢掉，
    /// 句柄持有者还握着一份说不清属于谁的事务。现在两条路径行为一致。
    #[test]
    fn reset_is_refused_while_a_transaction_is_open() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let txn = begin(&mut session, &refs);
        session.write(txn, |p| p.tracks[0].volume = 0.3).unwrap();

        assert!(!session.reset(project()), "事务没收尾不许换工程");
        assert!(session.is_open(), "事务还开着");
        assert_eq!(
            session.project().tracks[0].volume,
            0.3,
            "拒绝就要一点都不改，工程还是事务里那个"
        );

        assert!(session.cancel(txn, &mut refs));
        assert_eq!(session.project().tracks[0].volume, 0.8, "取消回起点");
        assert!(session.reset(project()), "收尾之后才允许换");
        assert!(!session.is_open());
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
        let txn = begin(&mut session, &refs);
        session.write(txn, |p| p.tracks[0].clips.clear()).unwrap();
        session.commit(txn);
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

        let txn = begin(&mut session, &refs);
        session.write(txn, |p| p.tracks[0].clips.clear()).unwrap();
        session.commit(txn);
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
            let txn = begin(&mut session, &refs);
            session
                .write(txn, |p| p.tracks[0].name = format!("改名{round}"))
                .unwrap();
            session.commit(txn);
        }
    }

    /// 撤销「加轨」不能把 uid 游标倒回去；否则下一条新轨会复用刚撤销那条的
    /// uid，保留池/state manifest 会把两者当成同一条。
    #[test]
    fn undo_does_not_rewind_the_track_uid_cursor() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        refs.refresh(session.project());
        assert_eq!(session.project().next_track_uid, 2);

        let txn = begin(&mut session, &refs);
        let uid = session
            .write(txn, |p| {
                let mut track = Track::new(TrackId(2), "New", Instrument::Unloaded);
                track.uid = p.take_track_uid().expect("测试工程应有可用 TrackUid");
                p.tracks.push(track.clone());
                track.uid
            })
            .unwrap();
        session.commit(txn);
        assert_eq!(uid, 2);
        assert_eq!(session.project().next_track_uid, 3);

        assert!(session.undo(&mut refs).is_some());
        assert_eq!(
            session.project().next_track_uid,
            3,
            "撤销后游标必须保持单调"
        );

        let txn = begin(&mut session, &refs);
        let next_uid = session
            .write(txn, |p| {
                let mut track = Track::new(TrackId(2), "New 2", Instrument::Unloaded);
                track.uid = p.take_track_uid().expect("测试工程应有可用 TrackUid");
                p.tracks.push(track.clone());
                track.uid
            })
            .unwrap();
        session.commit(txn);
        assert_eq!(next_uid, 3, "不能复用刚撤销那条轨的 uid");
    }

    #[test]
    fn agent_label_follows_the_same_revision_through_undo_and_redo() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let commit = session
            .apply_labelled(&mut refs, "AI: 写贝斯", rename("Agent Bass"))
            .unwrap();
        assert!(commit.changed);
        assert_eq!(session.last_undo_label(), Some("AI: 写贝斯"));
        assert_eq!(session.last_undo_origin(), Some(EditOrigin::Agent));

        session.undo(&mut refs).unwrap();
        session.redo(&mut refs).unwrap();
        assert_eq!(session.last_undo_label(), Some("AI: 写贝斯"));
        assert_eq!(session.last_undo_origin(), Some(EditOrigin::Agent));

        let depth = session.undo_depth();
        let noop = session
            .apply_labelled(&mut refs, "AI: 空操作", rename("Agent Bass"))
            .unwrap();
        assert!(!noop.changed);
        assert_eq!(session.undo_depth(), depth);
        assert_eq!(session.last_undo_label(), Some("AI: 写贝斯"));
    }

    #[test]
    fn clip_id_cursor_never_rewinds_across_delete_undo_or_redo() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let first = session
            .apply(&mut refs, |project| {
                let id = project.take_clip_id().expect("测试工程应有可用 ClipId");
                let clip = Clip::new(id, "new", Tick(3840), Tick(3840));
                edit::clips::add_clip(project, TrackId(1), clip)
            })
            .unwrap()
            .value;
        assert_eq!(first.clip, ClipId(11));

        session
            .apply(&mut refs, |project| {
                edit::clips::delete_clip(project, first).map(|changes| ((), changes))
            })
            .unwrap();
        session.undo(&mut refs).unwrap();
        session.undo(&mut refs).unwrap();
        session.redo(&mut refs).unwrap();
        assert_eq!(session.project().next_clip_id, 12);

        let second = session
            .apply(&mut refs, |project| {
                let id = project.take_clip_id().expect("测试工程应有可用 ClipId");
                let clip = Clip::new(id, "next", Tick(2 * 3840), Tick(3840));
                edit::clips::add_clip(project, TrackId(1), clip)
            })
            .unwrap()
            .value;
        assert_eq!(second.clip, ClipId(12));
    }

    #[test]
    fn clip_cursor_ahead_of_the_savepoint_is_dirty_until_saved() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.mark_saved();
        session
            .apply(&mut refs, |project| {
                let id = project.take_clip_id().expect("测试工程应有可用 ClipId");
                edit::clips::add_clip(
                    project,
                    TrackId(1),
                    Clip::new(id, "temporary", Tick(3840), Tick(3840)),
                )
            })
            .unwrap();
        session.undo(&mut refs).unwrap();
        assert_eq!(session.saved, Some(session.state), "确实回到了内容保存点");
        assert_eq!(session.project().next_clip_id, 12);
        assert!(session.is_dirty(), "领先磁盘的 ClipId 游标也必须标脏");

        let mut reloaded = session.project().clone();
        session.mark_saved();
        assert!(!session.is_dirty());
        reloaded.ensure_ids();
        assert_eq!(
            reloaded.take_clip_id(),
            Some(ClipId(12)),
            "重开仍不能复用 c11"
        );
    }

    #[test]
    fn track_uid_cursor_ahead_of_the_savepoint_is_also_dirty() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.mark_saved();
        session
            .apply(&mut refs, |project| {
                let mut track = Track::new(TrackId(2), "temporary", Instrument::Unloaded);
                track.uid = project.take_track_uid().expect("测试工程应有可用 TrackUid");
                edit::tracks::add_track(project, track)
            })
            .unwrap();
        session.undo(&mut refs).unwrap();
        assert_eq!(session.saved, Some(session.state));
        assert_eq!(session.project().next_track_uid, 3);
        assert!(session.is_dirty());

        let mut reloaded = session.project().clone();
        session.mark_saved();
        assert!(!session.is_dirty());
        reloaded.ensure_ids();
        assert_eq!(
            reloaded.take_track_uid(),
            Some(3),
            "TrackUid 使用同一条持久规则"
        );
    }

    /// 删轨 → 撤销：选中轨要回到被恢复的那条，而不是停在顶上来的邻居。
    #[test]
    fn undo_restores_the_selected_track() {
        let mut session = Session::new(two_track_project());
        let mut refs = EditorRefs::default();
        refs.selected_track = Some(TrackId(2));
        refs.refresh(session.project());

        let txn = begin(&mut session, &refs);
        session.write(txn, |p| p.tracks.remove(1)).unwrap();
        session.commit(txn);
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

        let txn = begin(&mut session, &refs);
        session.write(txn, |p| p.tracks.clear()).unwrap();
        session.commit(txn);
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

    /// 事务外面的写一律丢弃：这条是「Esc 取消之后指针还按着」不再改工程的保证。
    #[test]
    fn writes_outside_a_transaction_are_dropped() {
        let mut session = Session::new(project());
        let before = session.project().clone();

        assert!(
            session
                .write(Txn(999), |p| p.tracks[0].armed = true)
                .is_none()
        );
        assert_eq!(session.project(), &before, "没有事务就该一点都没改");
        assert!(!session.is_dirty());

        // 取消之后再写（指针还按着的后续帧）同样写不进去。
        let mut refs = EditorRefs::default();
        let txn = begin(&mut session, &refs);
        session.write(txn, |p| p.tracks[0].armed = true).unwrap();
        assert!(session.cancel(txn, &mut refs));
        assert!(session.write(txn, |p| p.tracks[0].armed = true).is_none());
        assert_eq!(session.project(), &before);
        assert!(!session.is_dirty(), "取消之后必须还是干净的");
    }

    /// 录音那种长事务：空录音 = 取消 = 工程和保存点都不动。
    #[test]
    fn an_empty_transaction_leaves_no_trace() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let before = session.project().clone();

        let txn = begin(&mut session, &refs);
        session
            .write(txn, |p| {
                p.tracks[0]
                    .clips
                    .push(Clip::new(ClipId(99), "录音", Tick::ZERO, Tick(3840)));
            })
            .unwrap();
        assert!(session.is_dirty(), "事务里写过东西，标题该有星号");

        assert!(session.cancel(txn, &mut refs));

        assert_eq!(session.project(), &before);
        assert_eq!(session.undo_depth(), 0, "空录音不许占历史");
        assert!(!session.is_dirty(), "空录音不该让工程变成未保存");
    }

    /// 保存点之后又来一次空手势：还是干净的。
    #[test]
    fn a_noop_gesture_after_save_stays_clean() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();
        session.mark_saved();

        let txn = begin(&mut session, &refs);
        session.commit(txn);
        let txn = begin(&mut session, &refs);
        session.commit(txn);

        assert!(!session.is_dirty());
    }

    // ------------------------------------------------------------ 手势事务

    /// 一次拖动只记一层：过程中改多少次都不进历史。
    #[test]
    fn one_gesture_produces_exactly_one_undo_entry() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let before = session.project().clone();

        let txn = begin(&mut session, &refs);
        for bar in 1..=5 {
            session
                .write(txn, |p| p.tracks[0].clips[0].start = Tick(bar * 3840))
                .unwrap();
        }
        assert_eq!(session.undo_depth(), 0, "拖动过程中不许进历史");
        assert!(session.commit(txn));

        assert_eq!(session.undo_depth(), 1);
        session.undo(&mut refs).unwrap();
        assert_eq!(session.project(), &before, "撤销要回到拖动开始前");
    }

    #[test]
    fn commit_reports_only_the_final_cross_track_placement() {
        let mut session = Session::new(two_track_project());
        let refs = EditorRefs::default();
        let txn = begin(&mut session, &refs);
        session
            .write(txn, |p| p.tracks[0].clips[0].start = Tick(3840))
            .unwrap();
        session
            .write(txn, |p| {
                let mut clip = p.tracks[0].clips.remove(0);
                clip.start = Tick(7680);
                clip.length = Tick(1920);
                p.tracks[1].clips.push(clip);
            })
            .unwrap();

        let commit = session.commit_with_changes(txn);
        let at = ClipRef {
            track: TrackId(2),
            clip: ClipId(10),
        };
        assert!(commit.changed);
        assert_eq!(
            commit.changes.clips,
            vec![ClipChange::Moved { at }, ClipChange::Resized { at }],
            "只能报告事务起点到终点的最终事实，不能泄露中间位置"
        );
    }

    #[test]
    fn commit_reports_project_growth_and_loop_changes() {
        let mut session = Session::new(project());
        let refs = EditorRefs::default();
        let txn = begin(&mut session, &refs);
        session
            .write(txn, |p| {
                let length = p.meter.bar_start(9).unwrap();
                p.set_length(length);
            })
            .unwrap();
        let commit = session.commit_with_changes(txn);
        assert!(commit.changed);
        assert!(commit.changes.project_length);
        assert!(commit.changes.loop_range);
    }

    /// 挪了 2 像素又挪回来：没有变化就不该留下「按了没反应」的一层。
    #[test]
    fn a_gesture_that_changes_nothing_leaves_no_history() {
        let mut session = Session::new(project());
        let refs = EditorRefs::default();

        let txn = begin(&mut session, &refs);
        session
            .write(txn, |p| p.tracks[0].clips[0].start = Tick(3840))
            .unwrap();
        session
            .write(txn, |p| p.tracks[0].clips[0].start = Tick(0))
            .unwrap();
        let commit = session.commit_with_changes(txn);
        assert!(!commit.changed);
        assert!(commit.changes.is_empty());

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

        let txn = begin(&mut session, &refs);
        session
            .write(txn, |p| p.tracks[0].clips[0].start = Tick(7680))
            .unwrap();
        refs.selected_track = Some(TrackId(2));
        assert!(session.cancel(txn, &mut refs));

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

        let txn = begin(&mut session, &refs);
        assert!(!session.cancel(txn, &mut refs));
        assert!(!session.can_undo());
    }

    /// commit 之后手势就结束了：再 commit / cancel 都是空操作。
    #[test]
    fn a_finished_gesture_cannot_be_committed_twice() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();

        let txn = begin(&mut session, &refs);
        session
            .write(txn, |p| p.tracks[0].name = "Kick".to_owned())
            .unwrap();
        assert!(session.commit(txn));
        assert!(!session.commit(txn));
        assert!(!session.cancel(txn, &mut refs));
        assert_eq!(session.undo_depth(), 1);
    }

    /// 重复 begin：保留最早那份 base，撤销仍然回到这次拖动最开始的位置。
    #[test]
    fn a_second_begin_keeps_the_first_base() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let before = session.project().clone();

        let txn = begin(&mut session, &refs);
        session
            .write(txn, |p| p.tracks[0].clips[0].start = Tick(3840))
            .unwrap();
        // 第二次 begin（比如拖动中途又触发了一次 hit）不该把起点冲掉。
        assert!(
            session.begin(&refs).is_none(),
            "已经有事务开着，后开的必须让路"
        );
        session
            .write(txn, |p| p.tracks[0].clips[0].start = Tick(7680))
            .unwrap();
        assert!(session.commit(txn));

        session.undo(&mut refs).unwrap();
        assert_eq!(session.project(), &before);
    }

    // ------------------------------------------------------------ 保存点 / 计费回归

    /// 回归（review 2.1）：撤销掉后面那次编辑，不能把前面那次没进撤销链的
    /// 改动一起「洗白」。以前 mute 走 `project_mut` 不推状态号，撤销重命名
    /// 之后回到保存点号，标题星号消失，可磁盘上还是没静音的样子。
    #[test]
    fn undoing_a_later_edit_does_not_hide_an_earlier_one() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.mark_saved();

        session
            .apply(&mut refs, |project| {
                edit::tracks::set_muted(project, TrackId(1), true).map(|changes| ((), changes))
            })
            .unwrap();
        assert!(session.is_dirty(), "静音也是改动，标题必须有星号");

        session.apply(&mut refs, rename("Kick")).unwrap();
        session.undo(&mut refs).unwrap();

        let track = session.project().track(TrackId(1)).unwrap();
        assert_eq!(track.name, "Bass", "重命名撤销回去了");
        assert!(track.muted, "静音还开着");
        assert!(
            session.is_dirty(),
            "工程和磁盘不一样（静音），标题星号不许消失"
        );
    }

    /// 回归（review 2.3）：事务没结束就做一次性编辑，必须被拒——发布版也拒绝，
    /// 不能只靠 `debug_assert`。
    #[test]
    fn apply_is_rejected_while_a_transaction_is_open() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        let before = session.project().clone();

        let txn = begin(&mut session, &refs);
        assert_eq!(
            session.apply(&mut refs, rename("Kick")).unwrap_err(),
            EditError::Busy
        );
        assert_eq!(session.undo_depth(), 0, "被拒的编辑不许占历史");
        assert_eq!(session.project(), &before);

        assert!(!session.commit(txn), "什么都没改，收尾也不该记一层");
    }

    /// 回归（review 3.3）：undo/redo 来回按，计费必须回到原值。
    #[test]
    fn undo_redo_round_trip_keeps_the_byte_budget() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();
        session.apply(&mut refs, rename("Snare")).unwrap();
        let before = session.undo_bytes();
        assert!(before > 0, "两层快照总得占点字节");

        for _ in 0..5 {
            session.undo(&mut refs).unwrap();
            session.redo(&mut refs).unwrap();
        }

        assert_eq!(session.undo_bytes(), before, "往返不该让计费膨胀");
    }

    /// 撤销到底时计费要归零：以前 undo 弹出不扣，空栈也还记着一截。
    #[test]
    fn undoing_everything_zeroes_the_byte_budget() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();
        session.apply(&mut refs, rename("Snare")).unwrap();

        while session.undo(&mut refs).is_some() {}

        assert_eq!(session.undo_bytes(), 0, "栈空了就不该再记着字节");
    }

    // ------------------------------------------------------------ 事务所有权

    /// 复核 2.4 的复合路径：Esc 取消掉推子拖动 → 按 R 开录音 →
    /// 那只旧推子还在按着，后续帧继续写。它手里的句柄属于上一段事务，
    /// 必须一个字节也写不进录音。
    #[test]
    fn a_stale_transaction_cannot_write_into_the_next_one() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();

        let fader = begin(&mut session, &refs);
        session.write(fader, |p| p.tracks[0].volume = 0.3).unwrap();
        assert!(session.cancel(fader, &mut refs), "Esc 取消这次拖动");

        // 同一帧之后用户按 R：录音开了新事务。
        let record = begin(&mut session, &refs);
        assert_ne!(fader, record);

        assert!(
            session.write(fader, |p| p.tracks[0].volume = 0.9).is_none(),
            "旧推子的写入必须落空"
        );
        assert_eq!(session.project().tracks[0].volume, 0.8, "音量保持原值");

        // 旧句柄也不许把别人的事务提交/取消掉。
        assert!(!session.commit(fader), "旧句柄不能提交录音事务");
        assert!(
            !session.cancel(fader, &mut refs),
            "旧句柄也不能取消录音事务"
        );
        assert!(session.is_open(), "录音事务还开着");
        assert_eq!(
            session.project().tracks[0].volume,
            0.8,
            "旧句柄的取消没生效，工程没被它拖回上一段起点"
        );
        session
            .write(record, |p| p.tracks[0].clips[0].start = Tick(3840))
            .unwrap();
        assert!(session.commit(record));
        assert_eq!(session.undo_depth(), 1, "只该有录音那一层");
    }

    /// 复核 2.1：事务开着时 Session 自己的 undo/redo 也不能动历史。
    ///
    /// 撤销和重做各有栈，两条防线分开试：先造出「撤销栈一层 + 重做栈一层」，
    /// 否则 redo 那条永远是空栈返回 `None`，测不出防线在不在。
    #[test]
    fn undo_and_redo_are_refused_while_a_transaction_is_open() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();
        session.apply(&mut refs, rename("Snare")).unwrap();
        session.undo(&mut refs).expect("撤销回 Kick");
        assert!(session.can_redo(), "重做栈里有一层供后面试");

        let txn = begin(&mut session, &refs);
        session
            .write(txn, |p| p.tracks[0].name = "Lead".to_owned())
            .unwrap();

        assert!(session.undo(&mut refs).is_none(), "事务中撤销要落空");
        assert!(session.redo(&mut refs).is_none(), "事务中重做也要落空");
        assert_eq!(session.undo_depth(), 1, "撤销栈没被动过");
        assert!(session.can_redo(), "重做栈没被动过");
        assert_eq!(
            session.project().track(TrackId(1)).unwrap().name,
            "Lead",
            "工程还是事务里那个状态"
        );

        assert!(session.commit(txn));
        assert!(session.undo(&mut refs).is_some(), "收尾之后才允许撤销");
    }

    /// 复核 2.1：事务开着时不许把保存点挪到「拖动之前那个状态号」。
    #[test]
    fn mark_saved_is_refused_while_a_transaction_is_open() {
        let mut session = Session::new(project());
        let mut refs = EditorRefs::default();
        session.apply(&mut refs, rename("Kick")).unwrap();
        let saved_before = session.saved;

        let txn = begin(&mut session, &refs);
        session
            .write(txn, |p| p.tracks[0].name = "Snare".to_owned())
            .unwrap();
        session.mark_saved();

        assert_eq!(session.saved, saved_before, "保存点不许被事务中的保存挪走");
        assert!(session.is_dirty(), "工程还是没保存过的样子");

        assert!(session.commit(txn));
        session.mark_saved();
        assert!(!session.is_dirty(), "收尾之后保存才算数");
    }
}
