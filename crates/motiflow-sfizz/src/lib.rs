//! sfizz C API 的薄封装。
//!
//! 设计目标：
//! - 不把 C++/CMake 带进主工程：运行时加载官方 `sfizz.dll`。
//! - 一个 [`SfizzSynth`] 对应一轨一个 SFZ 音色；加载在控制线程，渲染在音频线程。
//! - C API 是 BSD-2-Clause，头文件在 `vendor/sfizz/include`。
//!
//! 线程约束（来自 sfizz.h）：同一时间只能有一个控制线程和一个实时线程；
//! `SfizzSynth` 因此只实现 `Send`，不实现 `Sync`。加载/换音色要在音频线程之外完成，
//! 再把所有权交给音频线程。

use std::ffi::{CString, c_char, c_void};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use libloading::Library;

type CreateSynth = unsafe extern "C" fn() -> *mut c_void;
type FreeSynth = unsafe extern "C" fn(*mut c_void);
type SetSampleRate = unsafe extern "C" fn(*mut c_void, f32);
type SetSamplesPerBlock = unsafe extern "C" fn(*mut c_void, i32);
type SetPreloadSize = unsafe extern "C" fn(*mut c_void, u32);
type GetPreloadSize = unsafe extern "C" fn(*mut c_void) -> u32;
type LoadFile = unsafe extern "C" fn(*mut c_void, *const c_char) -> bool;
type NoteOn = unsafe extern "C" fn(*mut c_void, i32, i32, i32);
type NoteOff = unsafe extern "C" fn(*mut c_void, i32, i32, i32);
type SendCc = unsafe extern "C" fn(*mut c_void, i32, i32, i32);
type PitchWheel = unsafe extern "C" fn(*mut c_void, i32, i32);
type RenderBlock = unsafe extern "C" fn(*mut c_void, *mut *mut f32, i32, i32);
type AllSoundOff = unsafe extern "C" fn(*mut c_void);
type ActiveVoices = unsafe extern "C" fn(*mut c_void) -> i32;
type NumRegions = unsafe extern "C" fn(*mut c_void) -> i32;

struct Api {
    _lib: Library,
    create: CreateSynth,
    free: FreeSynth,
    set_sample_rate: SetSampleRate,
    set_samples_per_block: SetSamplesPerBlock,
    set_preload_size: SetPreloadSize,
    get_preload_size: GetPreloadSize,
    load_file: LoadFile,
    note_on: NoteOn,
    note_off: NoteOff,
    send_cc: SendCc,
    pitch_wheel: PitchWheel,
    render: RenderBlock,
    all_sound_off: AllSoundOff,
    active_voices: ActiveVoices,
    num_regions: NumRegions,
}

impl Api {
    fn load(path: &Path) -> Result<Arc<Self>, SfizzError> {
        let lib = unsafe { Library::new(path) }
            .map_err(|e| SfizzError(format!("加载 sfizz.dll 失败 ({}): {e}", path.display())))?;
        unsafe {
            macro_rules! sym {
                ($name:literal, $ty:ty) => {
                    *lib.get::<$ty>(concat!($name, "\0").as_bytes())
                        .map_err(|e| SfizzError(format!("缺少符号 {}: {e}", $name)))?
                };
            }
            Ok(Arc::new(Self {
                create: sym!("sfizz_create_synth", CreateSynth),
                free: sym!("sfizz_free", FreeSynth),
                set_sample_rate: sym!("sfizz_set_sample_rate", SetSampleRate),
                set_samples_per_block: sym!("sfizz_set_samples_per_block", SetSamplesPerBlock),
                set_preload_size: sym!("sfizz_set_preload_size", SetPreloadSize),
                get_preload_size: sym!("sfizz_get_preload_size", GetPreloadSize),
                load_file: sym!("sfizz_load_file", LoadFile),
                note_on: sym!("sfizz_send_note_on", NoteOn),
                note_off: sym!("sfizz_send_note_off", NoteOff),
                send_cc: sym!("sfizz_send_cc", SendCc),
                pitch_wheel: sym!("sfizz_send_pitch_wheel", PitchWheel),
                render: sym!("sfizz_render_block", RenderBlock),
                all_sound_off: sym!("sfizz_all_sound_off", AllSoundOff),
                active_voices: sym!("sfizz_get_num_active_voices", ActiveVoices),
                num_regions: sym!("sfizz_get_num_regions", NumRegions),
                _lib: lib,
            }))
        }
    }
}

/// 一轨一个 SFZ 采样器实例。
pub struct SfizzSynth {
    api: Arc<Api>,
    synth: *mut c_void,
    max_block: usize,
}

// sfizz 的 C API 允许控制/实时任务在不同线程间转移，只要同一时间不并发；
// SfizzSynth 在加载完成后整体移交给音频线程，因此只需 Send。
unsafe impl Send for SfizzSynth {}

/// sfizz 默认只预载 8192 个 float（约 0.09 秒立体声）。
///
/// 超出预载的部分要靠流式读盘；长钢琴采样在默认值下播到约 0.2 秒就会断掉，
/// 听起来正是「某些音特别弱」。这里把起音段预载到约 0.7 秒（44.1 kHz 立体声），
/// 尾音再流式读。实测 32768 起不再断流，65536 留一倍余量；再调大加载时间
/// 会线性增长（1M floats 时 Headroom 要 2.4 秒），不值得。
pub const PRELOAD_FLOATS: u32 = 65_536;

impl SfizzSynth {
    /// 创建并加载一个 SFZ。必须在控制线程调用；返回后可以把所有权移到音频线程。
    pub fn load(
        library: &SfizzLibrary,
        sfz_path: impl AsRef<Path>,
        sample_rate: f32,
        max_block: usize,
    ) -> Result<Self, SfizzError> {
        if max_block == 0 {
            return Err(SfizzError("max_block 不能为 0".to_owned()));
        }
        let synth = unsafe { (library.api.create)() };
        if synth.is_null() {
            return Err(SfizzError("sfizz_create_synth 返回空".to_owned()));
        }
        unsafe {
            (library.api.set_sample_rate)(synth, sample_rate);
            (library.api.set_samples_per_block)(synth, max_block.min(i32::MAX as usize) as i32);
            // 先把预载调到能覆盖起音段，再读 SFZ：`load_file` 会按这个值决定
            // 每个采样预载多少。默认 8192 会让长采样在 0.2 秒后断流。
            (library.api.set_preload_size)(synth, PRELOAD_FLOATS);
        }
        let path = sfz_path.as_ref();
        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| SfizzError(format!("SFZ 路径包含 NUL: {}", path.display())))?;
        let loaded = unsafe { (library.api.load_file)(synth, c_path.as_ptr()) };
        if !loaded {
            unsafe { (library.api.free)(synth) };
            return Err(SfizzError(format!(
                "sfizz 加载 SFZ 失败: {}",
                path.display()
            )));
        }
        Ok(Self {
            api: Arc::clone(&library.api),
            synth,
            max_block,
        })
    }

    /// 原位改采样率：保留已加载的 SFZ 和区域，不重新读盘。
    ///
    /// 调用方必须先让这个实例停止发声（`all_sound_off`），并且不能在音频
    /// 回调里调用。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if sample_rate == 0 {
            return;
        }
        unsafe {
            (self.api.set_sample_rate)(self.synth, sample_rate as f32);
        }
    }

    /// 触发一个音符；`delay_frames` 是当前块内的采样偏移。
    pub fn note_on(&mut self, delay_frames: u32, key: u8, velocity: u8) {
        unsafe {
            (self.api.note_on)(
                self.synth,
                delay_frames.min(i32::MAX as u32) as i32,
                key as i32,
                velocity as i32,
            )
        };
    }

    pub fn note_off(&mut self, delay_frames: u32, key: u8, velocity: u8) {
        unsafe {
            (self.api.note_off)(
                self.synth,
                delay_frames.min(i32::MAX as u32) as i32,
                key as i32,
                velocity as i32,
            )
        };
    }

    pub fn cc(&mut self, delay_frames: u32, controller: u8, value: u8) {
        unsafe {
            (self.api.send_cc)(
                self.synth,
                delay_frames.min(i32::MAX as u32) as i32,
                controller as i32,
                value as i32,
            )
        };
    }

    /// 14-bit Pitch Bend（-8192..=8191，中心 0）。
    ///
    /// 与 CC/音符一样带块内 sample offset；同一块里的顺序由调度层保证。
    pub fn pitch_bend(&mut self, delay_frames: u32, value: i16) {
        let value = i32::from(value.clamp(-8192, 8191));
        unsafe {
            (self.api.pitch_wheel)(self.synth, delay_frames.min(i32::MAX as u32) as i32, value)
        };
    }

    /// 渲染一个立体声块。左右长度必须一致，且不超过 `max_block`。
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) -> Result<(), SfizzError> {
        if left.len() != right.len() {
            return Err(SfizzError("左右声道长度不一致".to_owned()));
        }
        if left.len() > self.max_block {
            return Err(SfizzError(format!(
                "渲染块 {} 超过 max_block {}",
                left.len(),
                self.max_block
            )));
        }
        let mut channels = [left.as_mut_ptr(), right.as_mut_ptr()];
        unsafe { (self.api.render)(self.synth, channels.as_mut_ptr(), 2, left.len() as i32) };
        Ok(())
    }

    pub fn all_sound_off(&mut self) {
        unsafe { (self.api.all_sound_off)(self.synth) };
    }

    pub fn active_voices(&self) -> i32 {
        unsafe { (self.api.active_voices)(self.synth) }
    }

    /// 当前 SFZ 有效 region 数；0 通常意味着采样路径/映射有问题。
    pub fn num_regions(&self) -> i32 {
        unsafe { (self.api.num_regions)(self.synth) }
    }

    /// 当前预载大小（float 数）；用于回归测试确认长采样不会断流。
    pub fn preload_size(&self) -> u32 {
        unsafe { (self.api.get_preload_size)(self.synth) }
    }
}

impl Drop for SfizzSynth {
    fn drop(&mut self) {
        if !self.synth.is_null() {
            unsafe { (self.api.free)(self.synth) };
            self.synth = std::ptr::null_mut();
        }
    }
}

/// 已加载的 sfizz 动态库。多个 `SfizzSynth` 可以共享同一个 Library。
pub struct SfizzLibrary {
    api: Arc<Api>,
}

impl SfizzLibrary {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, SfizzError> {
        Ok(Self {
            api: Api::load(path.as_ref())?,
        })
    }

    /// 依次查找：`MOTIFLOW_SFIZZ_DLL`（兼容旧名 `ARRANGER_SFIZZ_DLL`）、
    /// exe 同目录、开发目录 `vendor/sfizz/bin`。
    pub fn load_default() -> Result<Self, SfizzError> {
        if let Some(path) = std::env::var_os("MOTIFLOW_SFIZZ_DLL")
            .or_else(|| std::env::var_os("ARRANGER_SFIZZ_DLL"))
        {
            return Self::load(PathBuf::from(path));
        }

        let mut candidates = Vec::new();
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            candidates.push(dir.join("sfizz.dll"));
        }
        candidates.push(PathBuf::from("vendor/sfizz/bin/sfizz.dll"));
        // 开发构建的兜底；发布二进制不能嵌入构建机的源码树绝对路径。
        #[cfg(debug_assertions)]
        candidates
            .push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/sfizz/bin/sfizz.dll"));

        let mut last = None;
        for path in candidates {
            if path.exists() {
                match Self::load(&path) {
                    Ok(lib) => return Ok(lib),
                    Err(e) => last = Some(e),
                }
            }
        }
        Err(last.unwrap_or_else(|| {
            SfizzError("找不到 sfizz.dll；设置 MOTIFLOW_SFIZZ_DLL 或放到 exe 同目录".to_owned())
        }))
    }

    pub fn create(
        &self,
        sfz_path: impl AsRef<Path>,
        sample_rate: f32,
        max_block: usize,
    ) -> Result<SfizzSynth, SfizzError> {
        SfizzSynth::load(self, sfz_path, sample_rate, max_block)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SfizzError(pub String);

impl fmt::Display for SfizzError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SfizzError {}
