//! 一个最小的 Win32 父窗口，用来挂 VST2 编辑器的子窗口。
//!
//! 只服务 spike：创建窗口、泵消息、按插件报告的尺寸调整客户区。

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};

use anyhow::{Result, bail};
use winapi::shared::minwindef::{HINSTANCE, LPARAM, LRESULT, UINT, WPARAM};
use winapi::shared::windef::{HBRUSH, HWND, RECT};
use winapi::um::libloaderapi::GetModuleHandleW;
use winapi::um::winuser::{
    AdjustWindowRect, COLOR_WINDOW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW,
    DefWindowProcW, DestroyWindow, DispatchMessageW, IDC_ARROW, LoadCursorW, MSG, PM_REMOVE,
    PeekMessageW, PostQuitMessage, RegisterClassExW, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER,
    SetWindowPos, ShowWindow, TranslateMessage, UpdateWindow, WM_CLOSE, WM_DESTROY, WM_QUIT,
    WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};

pub struct HostWindow {
    hwnd: HWND,
}

impl HostWindow {
    pub fn create(title: &str, client_w: i32, client_h: i32) -> Result<Self> {
        let class = wide("arranger_kontakt_spike");
        let title = wide(title);
        let instance = unsafe { GetModuleHandleW(null()) } as HINSTANCE;

        let mut wc: WNDCLASSEXW = unsafe { std::mem::zeroed() };
        wc.cbSize = size_of::<WNDCLASSEXW>() as UINT;
        wc.style = CS_HREDRAW | CS_VREDRAW;
        wc.lpfnWndProc = Some(window_proc);
        wc.hInstance = instance;
        wc.hCursor = unsafe { LoadCursorW(null_mut(), IDC_ARROW) };
        wc.hbrBackground = (COLOR_WINDOW + 1) as HBRUSH;
        wc.lpszClassName = class.as_ptr();

        unsafe {
            RegisterClassExW(&wc);
        }

        let mut rect = RECT {
            left: 0,
            top: 0,
            right: client_w.max(200),
            bottom: client_h.max(120),
        };
        unsafe {
            AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, 0);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                rect.right - rect.left,
                rect.bottom - rect.top,
                null_mut(),
                null_mut(),
                instance,
                null_mut(),
            )
        };
        if hwnd.is_null() {
            bail!("CreateWindowExW 失败");
        }

        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
        }
        Ok(Self { hwnd })
    }

    pub fn hwnd(&self) -> *mut c_void {
        self.hwnd as *mut c_void
    }

    /// 按客户区尺寸调整窗口（含标题栏/边框）。
    pub fn resize_client(&self, client_w: i32, client_h: i32) {
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: client_w.max(200),
            bottom: client_h.max(120),
        };
        unsafe {
            AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, 0);
            SetWindowPos(
                self.hwnd,
                null_mut(),
                80,
                80,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// 泵一轮消息；返回 false 表示用户关闭了窗口。
    pub fn pump(&self) -> bool {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        loop {
            let has = unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) };
            if has == 0 {
                return true;
            }
            if msg.message == WM_QUIT {
                return false;
            }
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

impl Drop for HostWindow {
    fn drop(&mut self) {
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            // 先让消息循环退出，编辑器/子窗口的关闭由调用方按顺序做。
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
