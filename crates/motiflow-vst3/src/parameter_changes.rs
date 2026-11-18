//! 预分配的 VST3 输入参数变更列表。
//!
//! VST3 没有“输入 MIDI CC”这种事件：CC/弯音必须经 `IMidiMapping` 找到插件参数，
//! 再作为 `IParameterChanges` 送进 `process()`。这里实现的是最小可用的
//! `IParameterChanges`/`IParamValueQueue`：队列在加载时按映射预分配，音频回调里
//! 只写点，不创建 COM 对象、不扩容。
//!
//! 只由持有 `Vst3Instrument` 的音频线程串行访问，和 [`crate::event_list`] 一样用
//! `UnsafeCell` 避开回调里的锁与分配。

use std::cell::UnsafeCell;

use vst3::Steinberg::Vst::{
    IParamValueQueue, IParamValueQueueTrait, IParameterChanges, IParameterChangesTrait, ParamID,
};
use vst3::Steinberg::{kInternalError, kInvalidArgument, kResultOk, tresult};
use vst3::{Class, ComWrapper};

#[derive(Copy, Clone)]
struct ParamPoint {
    sample_offset: i32,
    value: f64,
}

struct QueueState {
    points: Vec<ParamPoint>,
}

/// 一个参数的采样点队列。COM 对象在加载时创建，音频线程只改 `state`。
pub struct ParamValueQueue {
    parameter_id: u32,
    state: UnsafeCell<QueueState>,
    capacity: usize,
}

unsafe impl Send for ParamValueQueue {}
unsafe impl Sync for ParamValueQueue {}

impl ParamValueQueue {
    fn new(parameter_id: u32, capacity: usize) -> Self {
        Self {
            parameter_id,
            state: UnsafeCell::new(QueueState {
                points: Vec::with_capacity(capacity),
            }),
            capacity,
        }
    }

    unsafe fn clear(&self) {
        unsafe {
            (*self.state.get()).points.clear();
        }
    }

    unsafe fn push(&self, sample_offset: i32, value: f64) -> bool {
        let points = unsafe { &mut (*self.state.get()).points };
        if points.len() >= self.capacity {
            debug_assert!(false, "VST3 参数队列容量不足");
            return false;
        }
        points.push(ParamPoint {
            sample_offset,
            value: value.clamp(0.0, 1.0),
        });
        true
    }
}

impl Class for ParamValueQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamValueQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.parameter_id
    }

    unsafe fn getPointCount(&self) -> i32 {
        unsafe { (*self.state.get()).points.len() as i32 }
    }

    unsafe fn getPoint(&self, index: i32, sample_offset: *mut i32, value: *mut f64) -> tresult {
        if index < 0 || sample_offset.is_null() || value.is_null() {
            return kInvalidArgument;
        }
        let points = unsafe { &(*self.state.get()).points };
        let Some(point) = points.get(index as usize) else {
            return kInvalidArgument;
        };
        unsafe {
            *sample_offset = point.sample_offset;
            *value = point.value;
        }
        kResultOk
    }

    unsafe fn addPoint(&self, sample_offset: i32, value: f64, index: *mut i32) -> tresult {
        if index.is_null() {
            return kInvalidArgument;
        }
        let points = unsafe { &mut (*self.state.get()).points };
        if points.len() >= self.capacity {
            return kInternalError;
        }
        let point_index = points.len() as i32;
        points.push(ParamPoint {
            sample_offset,
            value: value.clamp(0.0, 1.0),
        });
        unsafe {
            *index = point_index;
        }
        kResultOk
    }
}

/// `IParameterChanges` 的预分配实现。`ids` 是加载时从 `IMidiMapping` 解析出的
/// 唯一参数 id；只有真正发过点的队列才出现在 `getParameterCount()` 里。
pub struct ParameterChanges {
    queues: Vec<ComWrapper<ParamValueQueue>>,
    ids: Vec<u32>,
    active: UnsafeCell<Vec<usize>>,
}

unsafe impl Send for ParameterChanges {}
unsafe impl Sync for ParameterChanges {}

impl ParameterChanges {
    pub fn new(ids: &[u32], capacity_per_queue: usize) -> Self {
        let capacity_per_queue = capacity_per_queue.max(1);
        Self {
            queues: ids
                .iter()
                .map(|id| ComWrapper::new(ParamValueQueue::new(*id, capacity_per_queue)))
                .collect(),
            ids: ids.to_vec(),
            active: UnsafeCell::new(Vec::with_capacity(ids.len())),
        }
    }

    /// 在音频线程开始一个新块时调用：丢掉上一块的点，保留队列对象 id。
    pub unsafe fn clear(&self) {
        let active = unsafe { &mut *self.active.get() };
        for index in active.drain(..) {
            unsafe {
                self.queues[index].clear();
            }
        }
    }

    /// 给一个已映射参数追加采样点。未知参数/容量不足直接忽略，绝不阻塞回调。
    pub unsafe fn push(&self, parameter_id: u32, sample_offset: i32, value: f64) -> bool {
        let Some(index) = self
            .ids
            .iter()
            .position(|candidate| *candidate == parameter_id)
        else {
            return false;
        };
        let active = unsafe { &mut *self.active.get() };
        if !active.contains(&index) && active.len() < self.queues.len() {
            active.push(index);
        }
        unsafe { self.queues[index].push(sample_offset, value) }
    }

    fn queue_pointer(&self, index: usize) -> *mut IParamValueQueue {
        self.queues
            .get(index)
            .and_then(|queue| queue.as_com_ref::<IParamValueQueue>())
            .map_or(std::ptr::null_mut(), |queue| queue.as_ptr())
    }
}

impl Class for ParameterChanges {
    type Interfaces = (IParameterChanges,);
}

impl IParameterChangesTrait for ParameterChanges {
    unsafe fn getParameterCount(&self) -> i32 {
        unsafe { (*self.active.get()).len() as i32 }
    }

    unsafe fn getParameterData(&self, index: i32) -> *mut IParamValueQueue {
        if index < 0 {
            return std::ptr::null_mut();
        }
        let active = unsafe { &*self.active.get() };
        active
            .get(index as usize)
            .map_or(std::ptr::null_mut(), |queue| self.queue_pointer(*queue))
    }

    unsafe fn addParameterData(&self, id: *const u32, index: *mut i32) -> *mut IParamValueQueue {
        if id.is_null() || index.is_null() {
            return std::ptr::null_mut();
        }
        let id = unsafe { *id };
        let Some(index_in_queues) = self.ids.iter().position(|candidate| *candidate == id) else {
            return std::ptr::null_mut();
        };
        let active = unsafe { &mut *self.active.get() };
        let active_index =
            if let Some(index) = active.iter().position(|slot| *slot == index_in_queues) {
                index
            } else if active.len() < self.queues.len() {
                active.push(index_in_queues);
                active.len() - 1
            } else {
                return std::ptr::null_mut();
            };
        unsafe {
            *index = active_index as i32;
        }
        self.queue_pointer(index_in_queues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vst3::ComRef;

    #[test]
    fn queues_are_dense_and_keep_points_in_order() {
        let changes = ComWrapper::new(ParameterChanges::new(&[10, 20], 8));
        unsafe {
            assert!(changes.push(20, 3, 0.25));
            assert!(changes.push(10, 0, 0.5));
            assert!(changes.push(10, 2, 0.75));
            assert!(!changes.push(99, 0, 1.0));
        }
        let ptr = changes.to_com_ptr::<IParameterChanges>().unwrap();
        unsafe {
            assert_eq!(ptr.getParameterCount(), 2);
            let first = ComRef::<IParamValueQueue>::from_raw(ptr.getParameterData(0)).unwrap();
            assert_eq!(first.getParameterId(), 20);
            assert_eq!(first.getPointCount(), 1);
            let second = ComRef::<IParamValueQueue>::from_raw(ptr.getParameterData(1)).unwrap();
            assert_eq!(second.getParameterId(), 10);
            assert_eq!(second.getPointCount(), 2);
            let mut offset = -1;
            let mut value = -1.0;
            assert_eq!(second.getPoint(1, &mut offset, &mut value), kResultOk);
            assert_eq!((offset, value), (2, 0.75));
        }
        unsafe {
            changes.clear();
            assert_eq!(ptr.getParameterCount(), 0);
            assert_eq!(ptr.getParameterData(0), std::ptr::null_mut());
        }
    }

    #[test]
    fn unknown_mapped_parameter_is_ignored() {
        let changes = ParameterChanges::new(&[10], 4);
        unsafe {
            assert!(!changes.push(20, 0, 0.5));
            assert_eq!(changes.getParameterCount(), 0);
        }
    }
}
