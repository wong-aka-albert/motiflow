//! UI/MIDI 线程到音频线程的实时演奏事件。
//!
//! 键盘不能等到下一个音频块才被 UI 轮询，所以这里用固定容量的无锁队列：
//! 生产者（UI、MIDI 回调）只做 `send`，消费者（音频回调）在每个块开头
//! `try_pop`。队列满时直接丢弃普通事件，绝不阻塞音频线程；全局清音例外，
//! 走独立原子标志，不能被 Note On/CC 饱和流量挤掉。
//!
//! 队列是 MPSC（多生产者、单消费者）。MIDI 回调和 UI 可能同时按键，
//! 因此没有用更简单的 SPSC。
//!
//! 事件是类型化的：音符、CC、弯音各带自己的字段，不再复用 `key/velocity`
//! 表达不同含义（`docs/EXPRESSION_PLAN.md` 4.5）。
//!
//! 每条事件入队时还记一个单调时刻（[`QueuedLiveEvent::enqueued`]）：只按 tick
//! 取时间的话，同一块里的所有弯音/CC/音符都会坍缩到块起点，弯音包络和录音
//! 时间戳全变成阶梯。音频线程用 [`crate::engine`] 里的块时钟把这个时刻换算成
//! 块内 sample offset；时钟读数只是数据，不参与播放头推进。
//!
//! 队列满时事件被丢弃（绝不阻塞音频线程），丢弃**按类型计数**：录音读的就是
//! 这个 FIFO，丢一条就是录音缺一条。计数用 take 语义读走并清零，避免非录音
//! 期间的旧溢出污染下一次录音的提示。

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use motiflow_core::performance::CC_EXPRESSION;
use motiflow_core::project::TrackId;

const CAPACITY: usize = 1024;
const MASK: usize = CAPACITY - 1;

/// 实时事件类型。
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LiveEventKind {
    NoteOn {
        key: u8,
        velocity: u8,
    },
    NoteOff {
        key: u8,
    },
    AllSoundOff,
    ControlChange {
        controller: u8,
        value: u8,
    },
    /// 14-bit Pitch Bend（-8192..=8191，中心 0）。
    PitchBend {
        value: i16,
    },
    /// 试听：响一下就走，长度由 `frames` 决定（音频线程按帧数收尾）。
    Audition {
        key: u8,
        velocity: u8,
        frames: u32,
    },
}

/// 一条实时演奏事件。音符/CC 的 `track = None` 表示“当前监听轨”，由音频线程解析；
/// MIDI 回调不需要知道 UI 当前选中了哪一轨。`AllSoundOff + None` 是例外：
/// 表示所有轨道全局清音，并由 `LiveSender` 转走独立原子标志。
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LiveEvent {
    pub track: Option<TrackId>,
    pub kind: LiveEventKind,
}

impl LiveEvent {
    pub fn note_on(track: Option<TrackId>, key: u8, velocity: u8) -> Self {
        Self {
            track,
            kind: LiveEventKind::NoteOn {
                key,
                velocity: velocity.clamp(1, 127),
            },
        }
    }

    pub fn note_off(track: Option<TrackId>, key: u8) -> Self {
        Self {
            track,
            kind: LiveEventKind::NoteOff { key },
        }
    }

    pub fn all_sound_off(track: Option<TrackId>) -> Self {
        Self {
            track,
            kind: LiveEventKind::AllSoundOff,
        }
    }

    pub fn control_change(track: Option<TrackId>, controller: u8, value: u8) -> Self {
        Self {
            track,
            kind: LiveEventKind::ControlChange {
                controller: controller.min(127),
                value: value.min(127),
            },
        }
    }

    pub fn pitch_bend(track: Option<TrackId>, value: i16) -> Self {
        Self {
            track,
            kind: LiveEventKind::PitchBend {
                value: value.clamp(-8192, 8191),
            },
        }
    }

    /// 试听：`frames` 是「还要响多少帧」，由调用方按采样率换算。
    pub fn audition(track: TrackId, key: u8, velocity: u8, frames: u32) -> Self {
        Self {
            track: Some(track),
            kind: LiveEventKind::Audition {
                key,
                velocity: velocity.clamp(1, 127),
                frames: frames.max(1),
            },
        }
    }
}

/// 一条入队的实时事件，外加它**入队时的单调时刻**。
///
/// 音频线程需要这个时刻才能把同一块里的事件放到不同的 sample 上：
/// 只用块首 tick 会让一块内的所有弯音/CC 落在同一个采样，弯音曲线变成阶梯，
/// 录音时间戳也会全部相同。
///
/// `enqueued = None` 表示调用方没有提供时钟（离线重放/测试），按块首处理。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct QueuedLiveEvent {
    pub event: LiveEvent,
    pub enqueued: Option<Instant>,
}

impl QueuedLiveEvent {
    pub fn new(event: LiveEvent, enqueued: Option<Instant>) -> Self {
        Self { event, enqueued }
    }
}

/// [`LiveSender::send_timed`] 的详细结果。
///
/// `queued = false` 不等于「事件丢了」：CC/弯音的最终状态走独立原子量，
/// 队列饱和时听感上仍然正确。但**录音只读 FIFO**，所以这种情况也必须能被
/// 数出来（见 [`LiveDropStats`]）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LiveSendOutcome {
    /// 事件进了 FIFO：录音路径一定能看到它。
    pub queued: bool,
    /// 事件以其它通道生效（CC/弯音的最终状态原子量、全局清音标志）。
    pub state: bool,
}

impl LiveSendOutcome {
    /// 事件至少以某种方式生效了（听得见，但可能在录音里缺一条）。
    pub fn accepted(self) -> bool {
        self.queued || self.state
    }

    /// 事件彻底丢失（饱和的 FIFO 且没有状态通道）。
    pub fn lost(self) -> bool {
        !self.accepted()
    }
}

/// 实时 FIFO 因饱和丢弃的事件数，**按类型分开**。
///
/// CC/弯音即使最终状态已经落到原子量、听感上不会错，也照样计入
/// `control_events`：录音读的是 FIFO，原事件没进去就是录音缺事件。
///
/// 取值用 take 语义（读走即清零）：录音开始时先清一次，就不会被非录音期间
/// 的旧溢出污染。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LiveDropStats {
    pub note_events: u64,
    pub control_events: u64,
    pub other_events: u64,
}

impl LiveDropStats {
    pub fn total(self) -> u64 {
        self.note_events + self.control_events + self.other_events
    }

    pub fn is_empty(self) -> bool {
        self.total() == 0
    }
}

struct Slot {
    /// Vyukov bounded queue 的序号：`pos` 表示可写，`pos + 1` 表示已写。
    sequence: AtomicUsize,
    event: UnsafeCell<MaybeUninit<QueuedLiveEvent>>,
}

struct Queue {
    slots: Box<[Slot]>,
    enqueue: AtomicUsize,
    dequeue: AtomicUsize,
    /// 全局清音不占普通事件槽位：断连时队列很可能恰好已经被 Note On 塞满。
    /// 多次请求只需合并成一次，音频线程在处理完本块已排队事件后统一执行。
    all_sound_off: AtomicBool,
    /// 饱和丢弃计数。生产者只 `fetch_add`，消费者/UI 用 swap 取走并清零。
    dropped_notes: AtomicU64,
    dropped_control: AtomicU64,
    dropped_other: AtomicU64,
}

// 槽位由序号协议保护：生产者只在 `sequence == pos` 时写，消费者只在
// `sequence == pos + 1` 时读，且各自用 Release/Acquire 发布。队列容量固定，
// 不存在扩容或移动。
unsafe impl Send for Queue {}
unsafe impl Sync for Queue {}

impl Queue {
    fn new() -> Self {
        let slots = (0..CAPACITY)
            .map(|index| Slot {
                sequence: AtomicUsize::new(index),
                event: UnsafeCell::new(MaybeUninit::uninit()),
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            enqueue: AtomicUsize::new(0),
            dequeue: AtomicUsize::new(0),
            all_sound_off: AtomicBool::new(false),
            dropped_notes: AtomicU64::new(0),
            dropped_control: AtomicU64::new(0),
            dropped_other: AtomicU64::new(0),
        }
    }

    fn try_push(&self, payload: QueuedLiveEvent) -> bool {
        let mut pos = self.enqueue.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[pos & MASK];
            let sequence = slot.sequence.load(Ordering::Acquire);
            let difference = sequence as isize - pos as isize;
            if difference == 0 {
                match self.enqueue.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        // 拿到槽位后没有其它生产者能写它；用 Release 发布内容。
                        unsafe {
                            (*slot.event.get()).write(payload);
                        }
                        slot.sequence.store(pos.wrapping_add(1), Ordering::Release);
                        return true;
                    }
                    Err(actual) => pos = actual,
                }
            } else if difference < 0 {
                // 队列满：丢弃，不在音频/回调线程等待。按类型计数：
                // 录音只读 FIFO，丢一条就是录音缺一条。
                self.count_drop(payload.event.kind);
                return false;
            } else {
                pos = self.enqueue.load(Ordering::Relaxed);
            }
        }
    }

    fn count_drop(&self, kind: LiveEventKind) {
        let counter = match kind {
            LiveEventKind::NoteOn { .. } | LiveEventKind::NoteOff { .. } => &self.dropped_notes,
            LiveEventKind::ControlChange { .. } | LiveEventKind::PitchBend { .. } => {
                &self.dropped_control
            }
            LiveEventKind::AllSoundOff | LiveEventKind::Audition { .. } => &self.dropped_other,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn dropped(&self) -> LiveDropStats {
        LiveDropStats {
            note_events: self.dropped_notes.load(Ordering::Relaxed),
            control_events: self.dropped_control.load(Ordering::Relaxed),
            other_events: self.dropped_other.load(Ordering::Relaxed),
        }
    }

    fn take_dropped(&self) -> LiveDropStats {
        LiveDropStats {
            note_events: self.dropped_notes.swap(0, Ordering::AcqRel),
            control_events: self.dropped_control.swap(0, Ordering::AcqRel),
            other_events: self.dropped_other.swap(0, Ordering::AcqRel),
        }
    }

    fn try_pop(&self) -> Option<QueuedLiveEvent> {
        let pos = self.dequeue.load(Ordering::Relaxed);
        let slot = &self.slots[pos & MASK];
        let sequence = slot.sequence.load(Ordering::Acquire);
        let difference = sequence as isize - pos.wrapping_add(1) as isize;
        if difference == 0 {
            let payload = unsafe { (*slot.event.get()).assume_init_read() };
            // 交还给生产者：下一轮的序号是 pos + CAPACITY。
            slot.sequence
                .store(pos.wrapping_add(CAPACITY), Ordering::Release);
            self.dequeue.store(pos.wrapping_add(1), Ordering::Relaxed);
            Some(payload)
        } else {
            None
        }
    }
}

/// 实时 CC / Pitch Bend 的**最终状态**。
///
/// 普通无锁队列饱和时连续控制的中间值可以丢，但最后一条值必须可靠送达：
/// 踏板抬起、弯音回中属于安全状态，不能因为 FIFO 满而失效。这里为每条轨
/// 保存一份原子值，`LiveSender` 在入队的同时写它，音频线程每块把脏位取走。
///
/// 每条轨 128 个控制器 + 一个弯音值；UI 线程只在发送时写，音频线程只在块边界
/// swap 脏位，无锁、无分配。
pub struct LiveControlState {
    cc: Vec<[AtomicU8; 128]>,
    cc_dirty: Vec<[AtomicU64; 2]>,
    bend: Vec<AtomicI32>,
    bend_dirty: Vec<AtomicBool>,
    /// 没有显式轨道（MIDI/电脑键盘）时的落点状态：音频线程每块按当前监听轨解析。
    monitor_cc: [AtomicU8; 128],
    monitor_dirty: [AtomicU64; 2],
    monitor_bend: AtomicI32,
    monitor_bend_dirty: AtomicBool,
}

impl LiveControlState {
    pub fn new(tracks: usize) -> Self {
        let cc: Vec<[AtomicU8; 128]> = (0..tracks)
            .map(|_| std::array::from_fn(|controller| AtomicU8::new(default_cc(controller as u8))))
            .collect();
        Self {
            cc_dirty: (0..tracks)
                .map(|_| std::array::from_fn(|_| AtomicU64::new(0)))
                .collect(),
            cc,
            bend: (0..tracks).map(|_| AtomicI32::new(0)).collect(),
            bend_dirty: (0..tracks).map(|_| AtomicBool::new(false)).collect(),
            monitor_cc: std::array::from_fn(|controller| {
                AtomicU8::new(default_cc(controller as u8))
            }),
            monitor_dirty: std::array::from_fn(|_| AtomicU64::new(0)),
            monitor_bend: AtomicI32::new(0),
            monitor_bend_dirty: AtomicBool::new(false),
        }
    }

    pub fn track_count(&self) -> usize {
        self.cc.len()
    }

    fn set_cc(&self, track: Option<usize>, controller: u8, value: u8) {
        if controller > 127 {
            return;
        }
        let index = controller as usize;
        match track {
            Some(track) if track < self.cc.len() => {
                self.cc[track][index].store(value.min(127), Ordering::Release);
                self.cc_dirty[track][index / 64].fetch_or(1u64 << (index % 64), Ordering::Release);
            }
            _ => {
                self.monitor_cc[index].store(value.min(127), Ordering::Release);
                self.monitor_dirty[index / 64].fetch_or(1u64 << (index % 64), Ordering::Release);
            }
        }
    }

    fn set_bend(&self, track: Option<usize>, value: i16) {
        let value = i32::from(value.clamp(-8192, 8191));
        match track {
            Some(track) if track < self.bend.len() => {
                self.bend[track].store(value, Ordering::Release);
                self.bend_dirty[track].store(true, Ordering::Release);
            }
            _ => {
                self.monitor_bend.store(value, Ordering::Release);
                self.monitor_bend_dirty.store(true, Ordering::Release);
            }
        }
    }

    pub(crate) fn take_cc(&self, track: usize) -> Option<[u64; 2]> {
        let words = self.cc_dirty.get(track)?;
        let first = words[0].swap(0, Ordering::AcqRel);
        let second = words[1].swap(0, Ordering::AcqRel);
        (first != 0 || second != 0).then_some([first, second])
    }

    pub(crate) fn cc_value(&self, track: usize, controller: u8) -> u8 {
        self.cc
            .get(track)
            .map(|values| values[controller.min(127) as usize].load(Ordering::Acquire))
            .unwrap_or(0)
    }

    pub(crate) fn take_bend(&self, track: usize) -> Option<i16> {
        let dirty = self.bend_dirty.get(track)?;
        if !dirty.swap(false, Ordering::AcqRel) {
            return None;
        }
        Some(self.bend.get(track)?.load(Ordering::Acquire) as i16)
    }

    pub(crate) fn take_monitor_cc(&self) -> Option<[u64; 2]> {
        let first = self.monitor_dirty[0].swap(0, Ordering::AcqRel);
        let second = self.monitor_dirty[1].swap(0, Ordering::AcqRel);
        (first != 0 || second != 0).then_some([first, second])
    }

    pub(crate) fn monitor_cc_value(&self, controller: u8) -> u8 {
        self.monitor_cc[controller.min(127) as usize].load(Ordering::Acquire)
    }

    pub(crate) fn take_monitor_bend(&self) -> Option<i16> {
        if !self.monitor_bend_dirty.swap(false, Ordering::AcqRel) {
            return None;
        }
        Some(self.monitor_bend.load(Ordering::Acquire) as i16)
    }

    /// 结构热同步时把一条旧轨的最终 CC/弯音状态搬到新轨。
    ///
    /// 轨道顺序会变，但用户手里的踏板/弯音棒不会因此松开。复制值的同时置脏位，
    /// 新渲染器的第一个块就会把这组状态下发给（可能是新加载的）插件实例。
    pub(crate) fn copy_track_state(&self, from: &LiveControlState, from_index: usize, to: usize) {
        if from_index >= from.cc.len() || to >= self.cc.len() {
            return;
        }
        for controller in 0..128usize {
            let value = from.cc[from_index][controller].load(Ordering::Acquire);
            self.cc[to][controller].store(value, Ordering::Release);
            if value != default_cc(controller as u8) {
                self.cc_dirty[to][controller / 64]
                    .fetch_or(1u64 << (controller % 64), Ordering::Release);
            }
        }
        let bend = from.bend[from_index].load(Ordering::Acquire);
        self.bend[to].store(bend, Ordering::Release);
        if bend != 0 {
            self.bend_dirty[to].store(true, Ordering::Release);
        }
    }

    /// 没有显式轨道的实时状态（电脑键盘/MIDI 键盘）也跟着图重建走。
    pub(crate) fn copy_monitor_state(&self, from: &LiveControlState) {
        for controller in 0..128usize {
            let value = from.monitor_cc[controller].load(Ordering::Acquire);
            self.monitor_cc[controller].store(value, Ordering::Release);
            if value != default_cc(controller as u8) {
                self.monitor_dirty[controller / 64]
                    .fetch_or(1u64 << (controller % 64), Ordering::Release);
            }
        }
        let bend = from.monitor_bend.load(Ordering::Acquire);
        self.monitor_bend.store(bend, Ordering::Release);
        if bend != 0 {
            self.monitor_bend_dirty.store(true, Ordering::Release);
        }
    }
}

/// Expression（CC11）默认满值，其余控制器默认 0。与 `ExpressionTarget` 一致：
/// 没收到过 CC 时，chase / 实时监听都从确定值开始。
fn default_cc(controller: u8) -> u8 {
    if controller == CC_EXPRESSION { 127 } else { 0 }
}

/// 可克隆的生产者句柄。UI 和 MIDI 线程各拿一个。
///
/// 除了普通队列，它还写 [`LiveControlState`]：队列饱和时连续控制的中间值可以丢，
/// 但**最终状态**必须可靠送达（踏板抬起不能因为满队列而失效）。两条通道都写：
/// 队列保证录音保真，原子量保证听得见的状态收敛。
#[derive(Clone)]
pub struct LiveSender {
    queue: Arc<Queue>,
    control: Option<Arc<LiveControlState>>,
    track_ids: Arc<[TrackId]>,
}

impl LiveSender {
    /// 发一条事件，入队时刻取调用当下的单调时钟。
    ///
    /// 返回 `true` 表示事件被接受（进了 FIFO，或 CC/弯音的最终状态落到原子量）。
    /// 需要区分「进了 FIFO」和「只落了状态」时用 [`Self::send_timed`]。
    pub fn send(&self, event: LiveEvent) -> bool {
        self.send_timed(event, Some(Instant::now())).accepted()
    }

    /// 发一条事件，并显式给出入队时刻。
    ///
    /// MIDI 回调可以把自己收到消息的时刻传进来（比在这里取时间少一次抖动）；
    /// 普通 UI 路径直接用 [`Self::send`] 就够。音频线程会把 `enqueued` 换算成
    /// 块内 sample offset，所以同一块里连续弯音不会挤在同一个采样上。
    pub fn send_timed(&self, event: LiveEvent, enqueued: Option<Instant>) -> LiveSendOutcome {
        if event.kind == LiveEventKind::AllSoundOff && event.track.is_none() {
            // 全局 panic 是安全控制，不是普通演奏事件：无锁原子标志永不被
            // Note On/CC 挤掉。具体轨道的 AllSoundOff 仍留在原队列里保持顺序。
            self.queue.all_sound_off.store(true, Ordering::Release);
            return LiveSendOutcome {
                queued: false,
                state: true,
            };
        }
        let track_index = event
            .track
            .and_then(|id| self.track_ids.iter().position(|candidate| *candidate == id));
        let mut state = false;
        if let Some(control) = &self.control {
            match event.kind {
                LiveEventKind::ControlChange { controller, value } => {
                    control.set_cc(track_index, controller, value);
                    state = true;
                }
                LiveEventKind::PitchBend { value } => {
                    control.set_bend(track_index, value);
                    state = true;
                }
                _ => {}
            }
        }
        LiveSendOutcome {
            queued: self.queue.try_push(QueuedLiveEvent::new(event, enqueued)),
            state,
        }
    }

    /// 换一张「TrackId → 轨道槽位」映射，共用同一条队列。
    ///
    /// 结构热同步后轨道顺序变了，但已经入队的事件是安全的（它们存 TrackId）；
    /// 只有最终 CC/弯音状态按槽位存，需要跟着新图重建。保留同一个 `Queue`，
    /// 音频线程的接收端不需要换。
    pub fn with_routing(
        &self,
        control: Option<Arc<LiveControlState>>,
        track_ids: Vec<TrackId>,
    ) -> Self {
        Self {
            queue: Arc::clone(&self.queue),
            control,
            track_ids: Arc::from(track_ids),
        }
    }

    pub fn note_on(&self, track: Option<TrackId>, key: u8, velocity: u8) -> bool {
        self.send(LiveEvent::note_on(track, key, velocity))
    }

    pub fn note_off(&self, track: Option<TrackId>, key: u8) -> bool {
        self.send(LiveEvent::note_off(track, key))
    }

    pub fn all_sound_off(&self, track: Option<TrackId>) -> bool {
        self.send(LiveEvent::all_sound_off(track))
    }

    /// 取走饱和丢弃计数并清零。
    ///
    /// 取走语义是刻意的：UI 录音开始时先调一次，非录音期间积下来的旧溢出
    /// 就不会污染本次录音的提示；录音中每帧再取一次，就是「这一段丢了多少」。
    pub fn take_dropped(&self) -> LiveDropStats {
        self.queue.take_dropped()
    }

    /// 只读查看累计丢弃计数（不清零）。
    pub fn dropped(&self) -> LiveDropStats {
        self.queue.dropped()
    }
}

/// 音频线程持有的消费者。只有一个消费者。
pub struct LiveReceiver {
    queue: Arc<Queue>,
}

impl LiveReceiver {
    /// 取一条事件（丢掉入队时刻）。块内定位请用 [`Self::try_pop_timed`]。
    pub fn try_pop(&self) -> Option<LiveEvent> {
        self.queue.try_pop().map(|payload| payload.event)
    }

    /// 取一条事件并带上它的入队时刻，音频线程用它算块内 offset。
    pub fn try_pop_timed(&self) -> Option<QueuedLiveEvent> {
        self.queue.try_pop()
    }

    /// 取走一次全局清音请求。音频线程应在消费普通事件后调用，避免本块
    /// 早先入队的 Note On 在清音之后重新起音。
    pub fn take_all_sound_off(&self) -> bool {
        self.queue.all_sound_off.swap(false, Ordering::AcqRel)
    }

    pub fn drain(&self) -> impl Iterator<Item = LiveEvent> + '_ {
        std::iter::from_fn(|| self.try_pop())
    }
}

/// 创建一对实时事件端点。没有控制状态（测试/离线用）。
pub fn channel() -> (LiveSender, LiveReceiver) {
    channel_with_control(None, Vec::new())
}

/// 带「每轨最终 CC / 弯音状态」的端点。实时引擎用。
pub fn channel_with_control(
    control: Option<Arc<LiveControlState>>,
    track_ids: Vec<TrackId>,
) -> (LiveSender, LiveReceiver) {
    let queue = Arc::new(Queue::new());
    (
        LiveSender {
            queue: Arc::clone(&queue),
            control,
            track_ids: Arc::from(track_ids),
        },
        LiveReceiver { queue },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_and_pops_in_order() {
        let (tx, rx) = channel();
        assert!(tx.note_on(None, 60, 100));
        assert!(tx.note_off(None, 60));
        assert_eq!(rx.try_pop(), Some(LiveEvent::note_on(None, 60, 100)));
        assert_eq!(rx.try_pop(), Some(LiveEvent::note_off(None, 60)));
        assert_eq!(rx.try_pop(), None);
    }

    #[test]
    fn queue_is_bounded_and_drops_when_full() {
        let (tx, rx) = channel();
        for index in 0..CAPACITY {
            assert!(tx.note_on(None, (index % 128) as u8, 100));
        }
        assert!(!tx.note_on(None, 60, 100), "满队列必须立刻返回 false");
        let mut count = 0;
        while rx.try_pop().is_some() {
            count += 1;
        }
        assert_eq!(count, CAPACITY);
    }

    #[test]
    fn global_all_sound_off_survives_a_saturated_note_queue() {
        let (tx, rx) = channel();
        for index in 0..CAPACITY {
            assert!(tx.note_on(None, (index % 128) as u8, 100));
        }

        assert!(
            tx.all_sound_off(None),
            "断连/停止的全局清音不能被满队列丢弃"
        );
        assert!(
            rx.take_all_sound_off(),
            "即使普通事件还没消费，音频线程也必须看到全局清音"
        );
        assert!(!rx.take_all_sound_off(), "一次清音请求只能消费一次");
    }

    #[test]
    fn control_events_keep_controller_and_value() {
        assert_eq!(
            LiveEvent::control_change(Some(TrackId(3)), 64, 127).kind,
            LiveEventKind::ControlChange {
                controller: 64,
                value: 127
            }
        );
        assert_eq!(
            LiveEvent::pitch_bend(None, -8192).kind,
            LiveEventKind::PitchBend { value: -8192 }
        );
    }

    #[test]
    fn control_state_survives_a_saturated_queue() {
        let control = Arc::new(LiveControlState::new(1));
        let (tx, rx) = channel_with_control(Some(Arc::clone(&control)), vec![TrackId(7)]);
        for index in 0..CAPACITY {
            assert!(tx.note_on(None, (index % 128) as u8, 100));
        }
        assert!(
            tx.send(LiveEvent::control_change(Some(TrackId(7)), 64, 0)),
            "满队列时 CC 仍应落到原子状态"
        );
        assert_eq!(control.cc_value(0, 64), 0);
        assert!(control.take_cc(0).is_some());
        assert!(control.take_cc(0).is_none(), "脏位只取一次");
        // 普通事件确实被丢掉了（这里只验证状态通道独立可靠）。
        assert!(rx.try_pop().is_some());
    }

    #[test]
    fn monitor_control_state_uses_the_default_expression_value() {
        let control = LiveControlState::new(0);
        assert_eq!(control.monitor_cc_value(11), 127);
        assert_eq!(control.monitor_cc_value(64), 0);
    }

    /// 入队时刻要跟着事件走到消费者手里：音频线程靠它算块内 offset。
    #[test]
    fn enqueue_timestamps_survive_the_queue() {
        let (tx, rx) = channel();
        let early = Instant::now();
        let late = early + std::time::Duration::from_micros(500);
        assert!(
            tx.send_timed(LiveEvent::pitch_bend(None, 1234), Some(early))
                .queued
        );
        assert!(
            tx.send_timed(LiveEvent::pitch_bend(None, 5678), Some(late))
                .queued
        );

        let first = rx.try_pop_timed().expect("第一条");
        let second = rx.try_pop_timed().expect("第二条");
        assert_eq!(first.enqueued, Some(early));
        assert_eq!(second.enqueued, Some(late));
        assert_eq!(first.event.kind, LiveEventKind::PitchBend { value: 1234 });
        assert_eq!(second.event.kind, LiveEventKind::PitchBend { value: 5678 });
        assert!(rx.try_pop_timed().is_none());
    }

    /// 普通 `send` 也必须带上时钟（普通 UI live_sender 路径）。
    #[test]
    fn plain_send_records_an_enqueue_timestamp() {
        let (tx, rx) = channel();
        let before = Instant::now();
        assert!(tx.note_on(None, 60, 100));
        let after = Instant::now();
        let at = rx.try_pop_timed().expect("事件").enqueued.expect("时钟");
        assert!(at >= before && at <= after, "入队时刻必须落在发送区间内");
    }

    /// 满队列丢弃要按类型计数，而且能把计数取走清零。
    #[test]
    fn saturated_queue_counts_drops_by_kind_and_can_be_taken() {
        let control = Arc::new(LiveControlState::new(1));
        let (tx, _rx) = channel_with_control(Some(control), vec![TrackId(7)]);
        for index in 0..CAPACITY {
            assert!(tx.note_on(None, (index % 128) as u8, 100));
        }
        assert!(!tx.note_on(None, 60, 100), "满队列");
        assert!(!tx.note_off(None, 60), "满队列");
        assert!(
            tx.send(LiveEvent::control_change(None, 64, 0)),
            "CC 仍应落到状态通道（accepted 语义不变）"
        );
        assert!(
            tx.send(LiveEvent::pitch_bend(None, 0)),
            "弯音仍应落到状态通道"
        );

        let dropped = tx.take_dropped();
        assert_eq!(dropped.note_events, 2, "两条音符事件丢了");
        assert_eq!(
            dropped.control_events, 2,
            "CC/弯音即使状态送达，没进 FIFO 也要计数（录音会缺）"
        );
        assert_eq!(dropped.other_events, 0);
        assert_eq!(dropped.total(), 4);
        assert!(
            tx.take_dropped().is_empty(),
            "take 之后计数必须清零，避免污染下一次录音"
        );
        assert!(tx.dropped().is_empty());
    }

    /// 全局清音走独立标志：不算「丢失」，也不占计数。
    #[test]
    fn global_all_sound_off_is_accepted_without_queueing() {
        let (tx, _rx) = channel();
        let outcome = tx.send_timed(LiveEvent::all_sound_off(None), None);
        assert!(!outcome.queued, "全局清音不占普通槽位");
        assert!(outcome.state, "但它确实生效了");
        assert!(outcome.accepted() && !outcome.lost());
        assert!(tx.take_dropped().is_empty());
    }
}
