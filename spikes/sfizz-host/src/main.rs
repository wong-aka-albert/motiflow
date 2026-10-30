//! sfizz C API + cpal 的最小验证工具。
//!
//! 目的：确认 sfizz.dll 能加载 SFZ、能实时渲染、能被宿主 MIDI 驱动。
//! 不做插件宿主，也不做 UI；只验证采样器链路。

use std::env;
use std::ffi::{CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use libloading::Library;

const DEFAULT_DLL: &str = r"vendor\sfizz\bin\sfizz.dll";
const DEFAULT_SFZ: &str = r"crates\arranger-sfizz\tests\fixtures\sine.sfz";

type CreateSynth = unsafe extern "C" fn() -> *mut c_void;
type FreeSynth = unsafe extern "C" fn(*mut c_void);
type SetSampleRate = unsafe extern "C" fn(*mut c_void, f32);
type SetSamplesPerBlock = unsafe extern "C" fn(*mut c_void, i32);
type LoadFile = unsafe extern "C" fn(*mut c_void, *const c_char) -> bool;
type NoteOn = unsafe extern "C" fn(*mut c_void, i32, i32, i32);
type NoteOff = unsafe extern "C" fn(*mut c_void, i32, i32, i32);
type RenderBlock = unsafe extern "C" fn(*mut c_void, *mut *mut f32, i32, i32);
type AllSoundOff = unsafe extern "C" fn(*mut c_void);
type ActiveVoices = unsafe extern "C" fn(*mut c_void) -> i32;

struct Api {
    _lib: Library,
    create: CreateSynth,
    free: FreeSynth,
    set_sample_rate: SetSampleRate,
    set_samples_per_block: SetSamplesPerBlock,
    load_file: LoadFile,
    note_on: NoteOn,
    note_off: NoteOff,
    render: RenderBlock,
    all_sound_off: AllSoundOff,
    active_voices: ActiveVoices,
}

impl Api {
    fn load(path: &Path) -> Result<Arc<Self>> {
        let lib = unsafe { Library::new(path) }
            .with_context(|| format!("加载 sfizz.dll 失败: {}", path.display()))?;
        unsafe {
            let create = *lib
                .get::<CreateSynth>(b"sfizz_create_synth\0")
                .context("缺少 sfizz_create_synth")?;
            let free = *lib
                .get::<FreeSynth>(b"sfizz_free\0")
                .context("缺少 sfizz_free")?;
            let set_sample_rate = *lib
                .get::<SetSampleRate>(b"sfizz_set_sample_rate\0")
                .context("缺少 sfizz_set_sample_rate")?;
            let set_samples_per_block = *lib
                .get::<SetSamplesPerBlock>(b"sfizz_set_samples_per_block\0")
                .context("缺少 sfizz_set_samples_per_block")?;
            let load_file = *lib
                .get::<LoadFile>(b"sfizz_load_file\0")
                .context("缺少 sfizz_load_file")?;
            let note_on = *lib
                .get::<NoteOn>(b"sfizz_send_note_on\0")
                .context("缺少 sfizz_send_note_on")?;
            let note_off = *lib
                .get::<NoteOff>(b"sfizz_send_note_off\0")
                .context("缺少 sfizz_send_note_off")?;
            let render = *lib
                .get::<RenderBlock>(b"sfizz_render_block\0")
                .context("缺少 sfizz_render_block")?;
            let all_sound_off = *lib
                .get::<AllSoundOff>(b"sfizz_all_sound_off\0")
                .context("缺少 sfizz_all_sound_off")?;
            let active_voices = *lib
                .get::<ActiveVoices>(b"sfizz_get_num_active_voices\0")
                .context("缺少 sfizz_get_num_active_voices")?;

            Ok(Arc::new(Self {
                _lib: lib,
                create,
                free,
                set_sample_rate,
                set_samples_per_block,
                load_file,
                note_on,
                note_off,
                render,
                all_sound_off,
                active_voices,
            }))
        }
    }
}

struct Sfizz {
    api: Arc<Api>,
    synth: *mut c_void,
}

// sfizz 的 C API 要求同一时间只有一个控制线程和一个实时线程；这里通过 Mutex 串行化。
unsafe impl Send for Sfizz {}

impl Sfizz {
    fn new(api: Arc<Api>, sfz: &Path, sample_rate: f32, block_size: i32) -> Result<Self> {
        let synth = unsafe { (api.create)() };
        if synth.is_null() {
            bail!("sfizz_create_synth 返回空");
        }
        unsafe {
            (api.set_sample_rate)(synth, sample_rate);
            (api.set_samples_per_block)(synth, block_size);
        }
        let path = CString::new(sfz.to_string_lossy().as_bytes())
            .with_context(|| format!("SFZ 路径包含 NUL: {}", sfz.display()))?;
        let loaded = unsafe { (api.load_file)(synth, path.as_ptr()) };
        if !loaded {
            unsafe { (api.free)(synth) };
            bail!("sfizz 加载 SFZ 失败: {}", sfz.display());
        }
        Ok(Self { api, synth })
    }

    fn note_on(&mut self, note: u8, vel: u8) {
        unsafe { (self.api.note_on)(self.synth, 0, note as i32, vel as i32) };
    }

    fn note_off(&mut self, note: u8) {
        unsafe { (self.api.note_off)(self.synth, 0, note as i32, 0) };
    }

    fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
        let mut channels = [left.as_mut_ptr(), right.as_mut_ptr()];
        unsafe {
            (self.api.render)(
                self.synth,
                channels.as_mut_ptr(),
                2,
                left.len().min(right.len()) as i32,
            )
        };
    }

    fn all_sound_off(&mut self) {
        unsafe { (self.api.all_sound_off)(self.synth) };
    }

    fn active_voices(&self) -> i32 {
        unsafe { (self.api.active_voices)(self.synth) }
    }
}

impl Drop for Sfizz {
    fn drop(&mut self) {
        if !self.synth.is_null() {
            unsafe { (self.api.free)(self.synth) };
            self.synth = std::ptr::null_mut();
        }
    }
}

fn main() -> Result<()> {
    let mut dll = PathBuf::from(env::var_os("SFIZZ_DLL").unwrap_or_else(|| DEFAULT_DLL.into()));
    let mut sfz = env::var_os("SFIZZ_SFZ").map(PathBuf::from);
    let mut seconds = 5u64;
    let mut note = 60u8;
    let mut device_index: Option<usize> = None;
    let mut list_devices = false;
    let mut gain = 1.0f32;
    let mut it = env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dll" => dll = PathBuf::from(it.next().context("--dll 缺路径")?),
            "--sfz" => sfz = Some(PathBuf::from(it.next().context("--sfz 缺路径")?)),
            "--seconds" => seconds = it.next().context("--seconds 缺数值")?.parse()?,
            "--note" => note = it.next().context("--note 缺数值")?.parse()?,
            "--device" => {
                device_index = Some(it.next().context("--device 缺索引")?.parse()?);
            }
            "--list-devices" => list_devices = true,
            "--gain" => gain = it.next().context("--gain 缺数值")?.parse()?,
            other => bail!("未知参数: {other}"),
        }
    }

    let host = cpal::default_host();
    if list_devices {
        for (i, device) in host.output_devices()?.enumerate() {
            println!(
                "{i}: {}",
                device
                    .description()
                    .map(|d| d.name().to_owned())
                    .unwrap_or_else(|_| "<unknown>".to_owned())
            );
            if let Ok(configs) = device.supported_output_configs() {
                for cfg in configs {
                    println!(
                        "   {:?} ch={} {}..{} Hz",
                        cfg.sample_format(),
                        cfg.channels(),
                        cfg.min_sample_rate(),
                        cfg.max_sample_rate()
                    );
                }
            }
        }
        return Ok(());
    }

    if !dll.exists() {
        bail!("sfizz.dll 不存在: {}", dll.display());
    }
    let sfz = sfz.unwrap_or_else(|| {
        let headroom = PathBuf::from(
            "vendor/pianos/headroom/Headroom Piano (NoFX).sfz",
        );
        let ivory = PathBuf::from("spikes/sfizz-test/piano.sfz");
        if headroom.exists() {
            headroom
        } else if ivory.exists() {
            ivory
        } else {
            PathBuf::from(DEFAULT_SFZ)
        }
    });
    if !sfz.exists() {
        bail!("SFZ 不存在: {}", sfz.display());
    }

    let device = match device_index {
        Some(index) => host
            .output_devices()?
            .nth(index)
            .with_context(|| format!("没有第 {index} 个输出设备"))?,
        None => host.default_output_device().context("没有默认输出设备")?,
    };
    let supported = device.default_output_config()?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        bail!("设备默认不是 f32: {:?}", supported.sample_format());
    }
    let config = supported.config();
    let sample_rate = config.sample_rate;
    let device_channels = config.channels as usize;
    println!(
        "[audio] {:?} rate={} ch={}",
        device.description().map(|d| d.name().to_owned()).unwrap_or_default(),
        sample_rate,
        device_channels
    );

    let api = Api::load(&dll)?;
    println!("[sfizz] dll loaded: {}", dll.display());
    let sfizz = Sfizz::new(Arc::clone(&api), &sfz, sample_rate as f32, 2048)?;
    println!("[sfizz] sfz loaded: {}", sfz.display());
    let sfizz = Arc::new(Mutex::new(sfizz));
    let midi: Arc<Mutex<Vec<[u8; 3]>>> = Arc::new(Mutex::new(Vec::new()));
    let peaks: Arc<Vec<AtomicU32>> = Arc::new((0..2).map(|_| AtomicU32::new(0)).collect());

    let cb_sfizz = Arc::clone(&sfizz);
    let cb_midi = Arc::clone(&midi);
    let cb_peaks = Arc::clone(&peaks);
    let stream = device.build_output_stream(
        config,
        move |data: &mut [f32], _| {
            let frames = data.len() / device_channels.max(1);
            let mut left = vec![0.0f32; frames];
            let mut right = vec![0.0f32; frames];
            let mut synth = cb_sfizz.lock().unwrap();
            for message in cb_midi.lock().unwrap().drain(..) {
                match message[0] & 0xF0 {
                    0x90 if message[2] > 0 => synth.note_on(message[1], message[2]),
                    0x80 | 0x90 => synth.note_off(message[1]),
                    _ => {}
                }
            }
            synth.render(&mut left, &mut right);
            drop(synth);
            if gain != 1.0 {
                for sample in left.iter_mut().chain(right.iter_mut()) {
                    *sample = (*sample * gain).clamp(-1.0, 1.0);
                }
            }

            let mut peak_l = 0.0f32;
            let mut peak_r = 0.0f32;
            for i in 0..frames {
                peak_l = peak_l.max(left[i].abs());
                peak_r = peak_r.max(right[i].abs());
            }
            cb_peaks[0].fetch_max(peak_l.to_bits(), Ordering::Relaxed);
            cb_peaks[1].fetch_max(peak_r.to_bits(), Ordering::Relaxed);

            for frame in 0..frames {
                for ch in 0..device_channels {
                    let v = match ch {
                        0 => left[frame],
                        1 => right[frame],
                        _ => 0.0,
                    };
                    data[frame * device_channels + ch] = v;
                }
            }
        },
        |err| eprintln!("[audio] {err}"),
        None,
    )?;
    stream.play()?;

    let start = Instant::now();
    let mut sent_on = false;
    let mut sent_off = false;
    let mut last_report = Instant::now();
    println!("[run] {seconds}s, note {note}");
    while start.elapsed() < Duration::from_secs(seconds) {
        let elapsed = start.elapsed();
        if !sent_on && elapsed >= Duration::from_millis(500) {
            midi.lock().unwrap().push([0x90, note, 100]);
            sent_on = true;
            println!("[midi] note on {note}");
        }
        if !sent_off && elapsed >= Duration::from_millis(2_500) {
            midi.lock().unwrap().push([0x80, note, 0]);
            sent_off = true;
            println!("[midi] note off {note}");
        }
        if last_report.elapsed() >= Duration::from_millis(500) {
            let l = f32::from_bits(peaks[0].swap(0, Ordering::Relaxed));
            let r = f32::from_bits(peaks[1].swap(0, Ordering::Relaxed));
            let voices = sfizz.lock().unwrap().active_voices();
            println!("[peak] L={l:.4} R={r:.4} voices={voices}");
            last_report = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    sfizz.lock().unwrap().all_sound_off();
    std::thread::sleep(Duration::from_millis(100));
    stream.pause()?;
    drop(stream);
    println!("[done]");
    Ok(())
}
