//! UI/MIDI 线程到音频线程的实时演奏事件。
//!
//! 键盘不能等到下一个音频块才被 UI 轮询，所以这里用固定容量的无锁队列：
//! 生产者（UI、MIDI 回调）只做 `send`，消费者（音频回调）在每个块开头
//! `try_pop`。队列满时直接丢弃普通事件，绝不阻塞音频线程；全局清音例外，
//! 走独立原子标志，不能被 Note On/CC 饱和流量挤掉。
//!
//! 队列是 MPSC（多生产者、单消费者）。MIDI 回调和 UI 可能同时按键，
//! 因此没有用更简单的 SPSC。

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use motiflow_core::project::TrackId;

const CAPACITY: usize = 1024;
const MASK: usize = CAPACITY - 1;

/// 实时事件类型。`ControlChange` 复用 `key` 存 controller、`velocity` 存 value。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LiveEventKind {
    NoteOn,
    NoteOff,
    AllSoundOff,
    ControlChange,
    /// 试听：响一下就走，长度由 `LiveEvent::frames` 决定（音频线程按帧数收尾）。
    Audition,
}

/// 一条实时演奏事件。音符/CC 的 `track = None` 表示“当前监听轨”，由音频线程解析；
/// MIDI 回调不需要知道 UI 当前选中了哪一轨。`AllSoundOff + None` 是例外：
/// 表示所有轨道全局清音，并由 `LiveSender` 转走独立原子标志。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LiveEvent {
    pub track: Option<TrackId>,
    pub kind: LiveEventKind,
    pub key: u8,
    pub velocity: u8,
    /// 只对 [`LiveEventKind::Audition`] 有意义：还要响多少帧（0 = 立刻收）。
    pub frames: u32,
}

impl LiveEvent {
    pub fn note_on(track: Option<TrackId>, key: u8, velocity: u8) -> Self {
        Self {
            track,
            kind: LiveEventKind::NoteOn,
            key,
            velocity: velocity.clamp(1, 127),
            frames: 0,
        }
    }

    pub fn note_off(track: Option<TrackId>, key: u8) -> Self {
        Self {
            track,
            kind: LiveEventKind::NoteOff,
            key,
            velocity: 0,
            frames: 0,
        }
    }

    pub fn all_sound_off(track: Option<TrackId>) -> Self {
        Self {
            track,
            kind: LiveEventKind::AllSoundOff,
            key: 0,
            velocity: 0,
            frames: 0,
        }
    }

    pub fn control_change(track: Option<TrackId>, controller: u8, value: u8) -> Self {
        Self {
            track,
            kind: LiveEventKind::ControlChange,
            key: controller,
            velocity: value,
            frames: 0,
        }
    }

    /// 试听：`frames` 是「还要响多少帧」，由调用方按采样率换算。
    pub fn audition(track: TrackId, key: u8, velocity: u8, frames: u32) -> Self {
        Self {
            track: Some(track),
            kind: LiveEventKind::Audition,
            key,
            velocity: velocity.clamp(1, 127),
            frames: frames.max(1),
        }
    }
}

struct Slot {
    /// Vyukov bounded queue 的序号：`pos` 表示可写，`pos + 1` 表示已写。
    sequence: AtomicUsize,
    event: UnsafeCell<MaybeUninit<LiveEvent>>,
}

struct Queue {
    slots: Box<[Slot]>,
    enqueue: AtomicUsize,
    dequeue: AtomicUsize,
    /// 全局清音不占普通事件槽位：断连时队列很可能恰好已经被 Note On 塞满。
    /// 多次请求只需合并成一次，音频线程在处理完本块已排队事件后统一执行。
    all_sound_off: AtomicBool,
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
        }
    }

    fn try_push(&self, event: LiveEvent) -> bool {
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
                            (*slot.event.get()).write(event);
                        }
                        slot.sequence.store(pos.wrapping_add(1), Ordering::Release);
                        return true;
                    }
                    Err(actual) => pos = actual,
                }
            } else if difference < 0 {
                // 队列满：丢弃，不在音频/回调线程等待。
                return false;
            } else {
                pos = self.enqueue.load(Ordering::Relaxed);
            }
        }
    }

    fn try_pop(&self) -> Option<LiveEvent> {
        let pos = self.dequeue.load(Ordering::Relaxed);
        let slot = &self.slots[pos & MASK];
        let sequence = slot.sequence.load(Ordering::Acquire);
        let difference = sequence as isize - pos.wrapping_add(1) as isize;
        if difference == 0 {
            let event = unsafe { (*slot.event.get()).assume_init_read() };
            // 交还给生产者：下一轮的序号是 pos + CAPACITY。
            slot.sequence
                .store(pos.wrapping_add(CAPACITY), Ordering::Release);
            self.dequeue.store(pos.wrapping_add(1), Ordering::Relaxed);
            Some(event)
        } else {
            None
        }
    }
}

/// 可克隆的生产者句柄。UI 和 MIDI 线程各拿一个。
#[derive(Clone)]
pub struct LiveSender {
    queue: Arc<Queue>,
}

impl LiveSender {
    pub fn send(&self, event: LiveEvent) -> bool {
        if event.kind == LiveEventKind::AllSoundOff && event.track.is_none() {
            // 全局 panic 是安全控制，不是普通演奏事件：无锁原子标志永不被
            // Note On/CC 挤掉。具体轨道的 AllSoundOff 仍留在原队列里保持顺序。
            self.queue.all_sound_off.store(true, Ordering::Release);
            true
        } else {
            self.queue.try_push(event)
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
}

/// 音频线程持有的消费者。只有一个消费者。
pub struct LiveReceiver {
    queue: Arc<Queue>,
}

impl LiveReceiver {
    pub fn try_pop(&self) -> Option<LiveEvent> {
        self.queue.try_pop()
    }

    /// 取走一次全局清音请求。音频线程应在消费普通事件后调用，避免本块
    /// 早先入队的 Note On 在清音之后重新起音。
    pub(crate) fn take_all_sound_off(&self) -> bool {
        self.queue.all_sound_off.swap(false, Ordering::AcqRel)
    }

    pub fn drain(&self) -> impl Iterator<Item = LiveEvent> + '_ {
        std::iter::from_fn(|| self.try_pop())
    }
}

/// 创建一对实时事件端点。
pub fn channel() -> (LiveSender, LiveReceiver) {
    let queue = Arc::new(Queue::new());
    (
        LiveSender {
            queue: Arc::clone(&queue),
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
    fn targeted_all_sound_off_keeps_fifo_order() {
        let (tx, rx) = channel();
        let track = Some(TrackId(7));
        assert!(tx.note_on(track, 60, 100));
        assert!(tx.all_sound_off(track));
        assert!(tx.note_off(track, 60));

        assert!(!rx.take_all_sound_off(), "单轨清音不该升级成全局清音");
        assert_eq!(rx.try_pop(), Some(LiveEvent::note_on(track, 60, 100)));
        assert_eq!(rx.try_pop(), Some(LiveEvent::all_sound_off(track)));
        assert_eq!(rx.try_pop(), Some(LiveEvent::note_off(track, 60)));
    }

    #[test]
    fn multiple_producers_are_safe() {
        let (tx, rx) = channel();
        let mut threads = Vec::new();
        for producer in 0..4u8 {
            let tx = tx.clone();
            threads.push(std::thread::spawn(move || {
                for index in 0..100u8 {
                    tx.note_on(None, producer * 32 + index % 32, 100);
                }
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        let mut count = 0;
        while rx.try_pop().is_some() {
            count += 1;
        }
        assert_eq!(count, 400);
    }
}
