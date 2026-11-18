//! 可 seek 的内存 `IBStream`，用于 VST3 state 和初始化握手。

use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;

use vst3::Class;
use vst3::Steinberg::{
    IBStream, IBStream_::IStreamSeekMode_, IBStreamTrait, kInternalError, kInvalidArgument,
    kResultOk, tresult,
};

struct State {
    data: Vec<u8>,
    pos: usize,
}

pub struct MemoryStream {
    state: Mutex<State>,
}

impl MemoryStream {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State {
                data: Vec::new(),
                pos: 0,
            }),
        }
    }

    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self {
            state: Mutex::new(State { data, pos: 0 }),
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.state
            .lock()
            .map(|state| state.data.clone())
            .unwrap_or_default()
    }
}

impl Default for MemoryStream {
    fn default() -> Self {
        Self::new()
    }
}

impl Class for MemoryStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(
        &self,
        buffer: *mut c_void,
        num_bytes: i32,
        num_bytes_read: *mut i32,
    ) -> tresult {
        if buffer.is_null() || num_bytes_read.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let Ok(mut state) = self.state.lock() else {
            return kInternalError;
        };
        let available = state.data.len().saturating_sub(state.pos);
        let count = available.min(num_bytes as usize);
        unsafe {
            ptr::copy_nonoverlapping(state.data.as_ptr().add(state.pos), buffer as *mut u8, count);
            *num_bytes_read = count as i32;
        }
        state.pos += count;
        kResultOk
    }

    unsafe fn write(
        &self,
        buffer: *mut c_void,
        num_bytes: i32,
        num_bytes_written: *mut i32,
    ) -> tresult {
        if buffer.is_null() || num_bytes_written.is_null() || num_bytes < 0 {
            return kInvalidArgument;
        }
        let Ok(mut state) = self.state.lock() else {
            return kInternalError;
        };
        let count = num_bytes as usize;
        let end = state.pos.saturating_add(count);
        if state.data.len() < end {
            state.data.resize(end, 0);
        }
        unsafe {
            ptr::copy_nonoverlapping(
                buffer as *const u8,
                state.data.as_mut_ptr().add(state.pos),
                count,
            );
            *num_bytes_written = count as i32;
        }
        state.pos = end;
        kResultOk
    }

    unsafe fn seek(&self, pos: i64, mode: i32, result: *mut i64) -> tresult {
        if result.is_null() {
            return kInvalidArgument;
        }
        let Ok(mut state) = self.state.lock() else {
            return kInternalError;
        };
        let base = if mode == IStreamSeekMode_::kIBSeekSet {
            0
        } else if mode == IStreamSeekMode_::kIBSeekCur {
            state.pos as i64
        } else if mode == IStreamSeekMode_::kIBSeekEnd {
            state.data.len() as i64
        } else {
            return kInvalidArgument;
        };
        let target = (base + pos).max(0) as usize;
        state.pos = target.min(state.data.len());
        unsafe {
            *result = state.pos as i64;
        }
        kResultOk
    }

    unsafe fn tell(&self, pos: *mut i64) -> tresult {
        if pos.is_null() {
            return kInvalidArgument;
        }
        let Ok(state) = self.state.lock() else {
            return kInternalError;
        };
        unsafe {
            *pos = state.pos as i64;
        }
        kResultOk
    }
}
