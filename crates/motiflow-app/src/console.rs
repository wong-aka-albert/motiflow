//! 控制台窗口：双击不弹黑框，从终端跑还能看到输出。
//!
//! Windows 上 Rust 默认把可执行文件编成**控制台**子系统：双击 exe 时系统先给它
//! 开一个控制台窗口，于是「先弹一个黑窗、再开主窗口」。发布构建改成 **windows**
//! 子系统（见 `main.rs` 顶部的 `windows_subsystem`），这个黑框就没有了。
//!
//! 代价是 windows 子系统进程默认**没有**控制台，`motiflow --render out.wav`
//! 里那一堆 `println!` 会无处可去。所以进程一起来就先挂到父进程的控制台
//! （`AttachConsole`），只补那些**空**的标准句柄，原来那条命令行的输出照旧。
//!
//! 三种启动方式：
//!
//! | 启动方式 | 结果 |
//! |---|---|
//! | 资源管理器双击 | 父进程没有控制台 → `AttachConsole` 失败 → 什么都不做 |
//! | cmd / PowerShell 里手敲 | 挂上父进程那个窗口，`--headless` 等模式照常打印 |
//! | 输出被重定向（`> log.txt`） | 句柄非空，不碰，还是写文件 |
//!
//! 非 Windows 平台整个模块是空操作。

/// 挂到父进程的控制台（如果有）。
///
/// 必须赶在第一条 `println!` 之前调——Rust 每次打印都现取标准句柄，
/// 但接晚了就已经有一条输出掉进虚空了。
pub fn attach_parent() {
    #[cfg(windows)]
    win::attach_parent();
}

#[cfg(windows)]
mod win {
    use std::fs::OpenOptions;
    use std::os::windows::io::{AsRawHandle, RawHandle};

    /// `AttachConsole` 的特殊 pid：挂到父进程的控制台。
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(which: u32) -> RawHandle;
        fn SetStdHandle(which: u32, handle: RawHandle) -> i32;
    }

    pub fn attach_parent() {
        // 失败只有两种可能：父进程没有控制台（双击启动），或者本进程已经有控制台
        // （调试构建、`cargo run` 的终端）。两种都不需要处理。
        if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
            return;
        }
        bind(STD_OUTPUT_HANDLE, "CONOUT$", true);
        bind(STD_ERROR_HANDLE, "CONOUT$", true);
        bind(STD_INPUT_HANDLE, "CONIN$", false);
    }

    /// 句柄是空的才补。非空说明父进程给了东西（重定向的文件、管道），不能抢。
    fn bind(which: u32, device: &str, write: bool) {
        let current = unsafe { GetStdHandle(which) };
        if !current.is_null() && current as isize != -1 {
            return;
        }
        let mut options = OpenOptions::new();
        let file = if write {
            options.write(true).open(device)
        } else {
            options.read(true).open(device)
        };
        let Ok(file) = file else {
            return;
        };
        // 句柄要活到进程结束：这里只能 `forget`，否则 `File` drop 时把句柄关了。
        let handle = file.as_raw_handle();
        std::mem::forget(file);
        unsafe {
            SetStdHandle(which, handle);
        }
    }
}
