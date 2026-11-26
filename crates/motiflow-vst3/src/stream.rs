//! 可 seek 的内存 `IBStream`，用于 VST3 state 和初始化握手。

use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;

use vst3::Class;
use vst3::Steinberg::{
    IBStream, IBStream_::IStreamSeekMode_, IBStreamTrait, kInternalError, kInvalidArgument,
    kResultTrue, tresult,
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
        // 对照 VST3 SDK 的 MemoryStream：`numBytesRead` 允许为空，缓冲区为空
        // 只在确实要读字节时才算错。Kontakt 会用 `seek(..., nullptr)` 和
        // 空计数指针，严格拒绝会让它把 state 写成 0 字节。
        if num_bytes < 0 || (num_bytes > 0 && buffer.is_null()) {
            return kInvalidArgument;
        }
        let Ok(mut state) = self.state.lock() else {
            return kInternalError;
        };
        let available = state.data.len().saturating_sub(state.pos);
        let count = available.min(num_bytes as usize);
        if count > 0 {
            unsafe {
                ptr::copy_nonoverlapping(
                    state.data.as_ptr().add(state.pos),
                    buffer as *mut u8,
                    count,
                );
            }
        }
        if !num_bytes_read.is_null() {
            unsafe { *num_bytes_read = count as i32 };
        }
        state.pos += count;
        kResultTrue
    }

    unsafe fn write(
        &self,
        buffer: *mut c_void,
        num_bytes: i32,
        num_bytes_written: *mut i32,
    ) -> tresult {
        if num_bytes < 0 || (num_bytes > 0 && buffer.is_null()) {
            return kInvalidArgument;
        }
        let Ok(mut state) = self.state.lock() else {
            return kInternalError;
        };
        let count = num_bytes as usize;
        let end = state.pos.saturating_add(count);
        if count > 0 {
            if state.data.len() < end {
                state.data.resize(end, 0);
            }
            unsafe {
                ptr::copy_nonoverlapping(
                    buffer as *const u8,
                    state.data.as_mut_ptr().add(state.pos),
                    count,
                );
            }
        }
        if !num_bytes_written.is_null() {
            unsafe { *num_bytes_written = count as i32 };
        }
        state.pos = end;
        kResultTrue
    }

    unsafe fn seek(&self, pos: i64, mode: i32, result: *mut i64) -> tresult {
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
        // SDK 允许 seek 超出当前长度（随后 write 会扩容），也允许 result 为空。
        state.pos = (base + pos).max(0) as usize;
        if !result.is_null() {
            unsafe { *result = state.pos as i64 };
        }
        kResultTrue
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
        kResultTrue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_and_write_allow_null_out_params_and_past_end() {
        let stream = MemoryStream::new();
        unsafe {
            assert_eq!(
                stream.seek(16, IStreamSeekMode_::kIBSeekSet, ptr::null_mut()),
                kResultTrue
            );
            let data = [1u8, 2, 3];
            assert_eq!(
                stream.write(
                    data.as_ptr() as *mut c_void,
                    data.len() as i32,
                    ptr::null_mut()
                ),
                kResultTrue
            );
            let bytes = stream.bytes();
            assert_eq!(bytes.len(), 19);
            assert_eq!(&bytes[16..], &data);
        }
    }

    #[test]
    fn read_without_count_pointer_still_advances() {
        let stream = MemoryStream::from_bytes(vec![7, 8, 9]);
        let mut out = [0u8; 2];
        unsafe {
            assert_eq!(
                stream.read(out.as_mut_ptr() as *mut c_void, 2, ptr::null_mut()),
                kResultTrue
            );
        }
        assert_eq!(out, [7, 8]);
        let mut tell = 0i64;
        unsafe { assert_eq!(stream.tell(&mut tell), kResultTrue) };
        assert_eq!(tell, 2);
    }
}
