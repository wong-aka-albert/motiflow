//! 音频线程到 UI 线程的录音事件。
//!
//! 音符时间戳必须由音频线程按播放头打，不能用 UI 帧时间换算。这里用固定
//! 容量的 SPSC 队列：生产者是音频回调，消费者是 UI；UI 慢一帧不会阻塞音频。
//! 队列满时丢弃事件，并记录丢弃数量供 UI 提示。

use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use motiflow_core::time::Tick;

const CAPACITY: usize = 2048;
const MASK: usize = CAPACITY - 1;

/// 录音事件的类型。与实时队列同构，但不含试听/全局清音这类非演奏事件。
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RecordedKind {
    NoteOn { key: u8, velocity: u8 },
    NoteOff { key: u8 },
    ControlChange { controller: u8, value: u8 },
    PitchBend { value: i16 },
}

/// 一条录音事件。UI 负责把 NoteOn/NoteOff 配对成 `Note`，
/// CC/弯音按片段内 tick 直接落进演奏事件表。
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecordedEvent {
    pub at: Tick,
    pub kind: RecordedKind,
}

struct Queue {
    slots: Box<[UnsafeCell<MaybeUninit<RecordedEvent>>]>,
    /// 消费者推进。
    head: AtomicUsize,
    /// 生产者推进。
    tail: AtomicUsize,
    dropped: AtomicUsize,
}

unsafe impl Send for Queue {}
unsafe impl Sync for Queue {}

impl Queue {
    fn new() -> Self {
        let slots = (0..CAPACITY)
            .map(|_| UnsafeCell::new(MaybeUninit::uninit()))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
        }
    }

    fn try_push(&self, event: RecordedEvent) -> bool {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= CAPACITY {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        unsafe {
            (*self.slots[tail & MASK].get()).write(event);
        }
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        true
    }

    fn try_pop(&self) -> Option<RecordedEvent> {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let event = unsafe { (*self.slots[head & MASK].get()).assume_init_read() };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(event)
    }
}

/// 音频线程持有的录音事件生产者。
pub struct RecordSender {
    queue: Arc<Queue>,
}

impl RecordSender {
    pub fn send(&self, event: RecordedEvent) -> bool {
        self.queue.try_push(event)
    }
}

/// UI 线程持有的录音事件消费者。
pub struct RecordReceiver {
    queue: Arc<Queue>,
}

impl RecordReceiver {
    pub fn try_recv(&self) -> Option<RecordedEvent> {
        self.queue.try_pop()
    }

    pub fn drain(&self) -> impl Iterator<Item = RecordedEvent> + '_ {
        std::iter::from_fn(|| self.try_recv())
    }

    pub fn dropped(&self) -> usize {
        self.queue.dropped.load(Ordering::Relaxed)
    }
}

/// 创建一对录音事件端点。
pub fn channel() -> (RecordSender, RecordReceiver) {
    let queue = Arc::new(Queue::new());
    (
        RecordSender {
            queue: Arc::clone(&queue),
        },
        RecordReceiver { queue },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(tick: i64) -> RecordedEvent {
        RecordedEvent {
            at: Tick(tick),
            kind: RecordedKind::NoteOn {
                key: 60,
                velocity: 100,
            },
        }
    }

    #[test]
    fn preserves_audio_timestamps() {
        let (tx, rx) = channel();
        assert!(tx.send(event(120)));
        assert!(tx.send(event(480)));
        assert_eq!(rx.try_recv().unwrap().at, Tick(120));
        assert_eq!(rx.try_recv().unwrap().at, Tick(480));
        assert!(rx.try_recv().is_none());
    }

    #[test]
    fn dropped_events_are_counted() {
        let (tx, rx) = channel();
        for index in 0..CAPACITY + 4 {
            tx.send(event(index as i64));
        }
        assert_eq!(rx.dropped(), 4);
        let count = rx.drain().count();
        assert_eq!(count, CAPACITY);
    }
}
