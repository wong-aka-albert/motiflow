//! 预分配的 VST3 输入事件列表。
//!
//! 只有音频线程读写；用 `UnsafeCell` 避免在回调里加锁或分配。

use std::cell::UnsafeCell;

use vst3::Class;
use vst3::Steinberg::Vst::{Event, IEventList, IEventListTrait};
use vst3::Steinberg::{kInternalError, kInvalidArgument, kResultOk, tresult};

pub struct MidiEventList {
    events: UnsafeCell<Vec<Event>>,
    capacity: usize,
}

// 这个对象只在持有 Vst3Instrument 的线程上访问；COM 的 `&self` 约定
// 不代表可以多线程同时读写。
unsafe impl Send for MidiEventList {}
unsafe impl Sync for MidiEventList {}

impl MidiEventList {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            events: UnsafeCell::new(Vec::with_capacity(capacity)),
            capacity,
        }
    }

    /// # Safety
    /// 只能在音频/控制线程串行调用，且此时没有插件在读取该列表。
    pub unsafe fn clear(&self) {
        unsafe {
            (*self.events.get()).clear();
        }
    }

    /// # Safety
    /// 同上。容量不足时丢弃，绝不在音频线程扩容。
    pub unsafe fn push(&self, event: Event) {
        let events = unsafe { &mut *self.events.get() };
        if events.len() < self.capacity {
            events.push(event);
        } else {
            debug_assert!(false, "VST3 EventList 容量不足");
        }
    }

    pub fn len(&self) -> usize {
        unsafe { (*self.events.get()).len() }
    }
}

impl Class for MidiEventList {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for MidiEventList {
    unsafe fn getEventCount(&self) -> i32 {
        self.len() as i32
    }

    unsafe fn getEvent(&self, index: i32, event: *mut Event) -> tresult {
        if event.is_null() || index < 0 {
            return kInvalidArgument;
        }
        let events = unsafe { &*self.events.get() };
        let Some(source) = events.get(index as usize) else {
            return kInvalidArgument;
        };
        unsafe {
            *event = *source;
        }
        kResultOk
    }

    unsafe fn addEvent(&self, event: *mut Event) -> tresult {
        if event.is_null() {
            return kInvalidArgument;
        }
        let events = unsafe { &mut *self.events.get() };
        if events.len() < self.capacity {
            events.push(unsafe { *event });
            kResultOk
        } else {
            kInternalError
        }
    }
}
