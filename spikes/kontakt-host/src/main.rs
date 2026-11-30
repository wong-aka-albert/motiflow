//! Kontakt 对接验证工具（独立 spike）。
//!
//! 阶段 1：加载 VST2 插件、打印信息（`--probe`）。
//! 阶段 2：用 cpal 起音频，送 MIDI note，打印各输出通道峰值（默认）。
//! 阶段 3：打开 Kontakt 编辑器（下一步）。
#![allow(deprecated)] // vst 0.4 整体已弃用，这里只做取证

mod editor_window;

use std::env;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use editor_window::HostWindow;
use vst::api;
use vst::host::{Host, HostBuffer, PluginLoader};
use vst::plugin::Plugin;

/// 插件路径不写进仓库：用 `--plugin` 或环境变量 `MOTIFLOW_VST2_TEST_PLUGIN` 指定；
/// 两者都没有时打印说明并退出，不做任何本机路径假设。
const PLUGIN_ENV: &str = "MOTIFLOW_VST2_TEST_PLUGIN";

#[derive(Default)]
struct SpikeHost {
    block_size: AtomicI64,
    sample_rate: AtomicU32,
}

impl Host for SpikeHost {
    fn get_block_size(&self) -> isize {
        self.block_size.load(Ordering::Relaxed) as isize
    }

    fn get_sample_rate(&self) -> f32 {
        self.sample_rate.load(Ordering::Relaxed) as f32
    }

    fn get_current_process_level(&self) -> isize {
        // kVstProcessLevelRealtime
        2
    }

    fn get_info(&self) -> (isize, String, String) {
        (1, "motiflow".to_owned(), "kontakt-host spike".to_owned())
    }

    fn get_time_info(&self, _mask: i32) -> Option<api::TimeInfo> {
        Some(api::TimeInfo {
            sample_pos: 0.0,
            sample_rate: self.get_sample_rate() as f64,
            nanoseconds: 0.0,
            ppq_pos: 0.0,
            tempo: 120.0,
            bar_start_pos: 0.0,
            cycle_start_pos: 0.0,
            cycle_end_pos: 0.0,
            time_sig_numerator: 4,
            time_sig_denominator: 4,
            smpte_offset: 0,
            smpte_frame_rate: api::SmpteFrameRate::Smpte30fps,
            samples_to_next_clock: 0,
            flags: (api::TimeInfoFlags::TEMPO_VALID
                | api::TimeInfoFlags::PPQ_POS_VALID
                | api::TimeInfoFlags::BARS_VALID
                | api::TimeInfoFlags::TIME_SIG_VALID)
                .bits(),
        })
    }

    fn automate(&self, index: i32, value: f32) {
        println!("[host] parameter {index} -> {value:.4}");
    }
}

#[derive(Debug)]
struct Args {
    plugin: PathBuf,
    probe: bool,
    seconds: u64,
    note: u8,
    no_midi: bool,
    editor: bool,
    repeat: bool,
    log: Option<PathBuf>,
    trigger: Option<PathBuf>,
}

fn parse_args() -> Result<Args> {
    let mut plugin = env::var_os(PLUGIN_ENV).map(PathBuf::from);
    let mut probe = false;
    let mut seconds = 6u64;
    let mut note = 60u8;
    let mut no_midi = false;
    let mut editor = false;
    let mut repeat = false;
    let mut log = None;
    let mut trigger = None;

    let mut it = env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--plugin" => {
                plugin = Some(PathBuf::from(it.next().context("--plugin 缺少路径")?));
            }
            "--probe" => probe = true,
            "--no-midi" => no_midi = true,
            "--editor" => editor = true,
            "--repeat" => repeat = true,
            "--log" => {
                log = Some(PathBuf::from(it.next().context("--log 缺少路径")?));
            }
            "--trigger-file" => {
                trigger = Some(PathBuf::from(
                    it.next().context("--trigger-file 缺少路径")?,
                ));
            }
            "--seconds" => {
                let s = it.next().context("--seconds 缺少数值")?;
                seconds = s.parse().context("--seconds 需要整数")?;
            }
            "--note" => {
                let s = it.next().context("--note 缺少数值")?;
                note = s.parse().context("--note 需要 0..127")?;
            }
            "-h" | "--help" => {
                println!(
                    "用法: kontakt-host [--plugin <vst2.dll>] [--probe] [--seconds N] [--note MIDI]\n\
                     环境变量: {} 可指定插件路径（不写死任何本机路径）\n\
                     --no-midi 只跑音频、不送音符\n\
                     --editor 打开 Kontakt 编辑器窗口\n\
                     --repeat 每 2 秒自动 Note On/Off\n\
                     --log <file> 把 MIDI/峰值写日志\n\
                     --trigger-file <file> 该文件出现后才开始发音\n\
                     默认: 无，必须给 --plugin 或 {}",
                    PLUGIN_ENV, PLUGIN_ENV
                );
                std::process::exit(0);
            }
            other => bail!("未知参数: {other}"),
        }
    }

    if !(0..=127).contains(&note) {
        bail!("--note 必须在 0..=127");
    }
    let Some(plugin) = plugin else {
        bail!(
            "没有指定插件路径：用 --plugin <vst2.dll> 或环境变量 {} 指定 Kontakt 的 VST2 DLL",
            PLUGIN_ENV
        );
    };
    if !plugin.exists() {
        bail!(
            "插件不存在: {}\n用 --plugin 或 {} 指定 Kontakt 的 VST2 DLL",
            plugin.display(),
            PLUGIN_ENV
        );
    }

    Ok(Args {
        plugin,
        probe,
        seconds,
        note,
        no_midi,
        editor,
        repeat,
        log,
        trigger,
    })
}

struct Loaded {
    plugin: Arc<Mutex<vst::host::PluginInstance>>,
    info: vst::plugin::Info,
}

fn load_plugin(path: &Path, sample_rate: f32) -> Result<Loaded> {
    println!("[load] {}", path.display());

    let host = Arc::new(Mutex::new(SpikeHost {
        block_size: AtomicI64::new(2048),
        sample_rate: AtomicU32::new(sample_rate.round() as u32),
    }));

    let mut loader = PluginLoader::load(path, host).with_context(|| {
        format!(
            "加载失败: {}（确认是 64 位 VST2 DLL，且依赖 DLL 在同目录）",
            path.display()
        )
    })?;

    let mut instance = loader.instance().context("VSTPluginMain 返回空实例")?;
    let info = instance.get_info();

    println!(
        "[info] name={:?} vendor={:?} presets={} params={} in={} out={} midi_in={} midi_out={} id={:#x} version={} chunks={}",
        info.name,
        info.vendor,
        info.presets,
        info.parameters,
        info.inputs,
        info.outputs,
        info.midi_inputs,
        info.midi_outputs,
        info.unique_id,
        info.version,
        info.preset_chunks
    );

    instance.init();
    instance.set_sample_rate(sample_rate);
    instance.set_block_size(2048);
    instance.resume();
    println!("[info] initialized / resumed @ {sample_rate} Hz");

    Ok(Loaded {
        plugin: Arc::new(Mutex::new(instance)),
        info,
    })
}

fn send_midi(plugin: &mut vst::host::PluginInstance, message: [u8; 3]) {
    let midi = api::MidiEvent {
        event_type: api::EventType::Midi,
        byte_size: std::mem::size_of::<api::MidiEvent>() as i32,
        delta_frames: 0,
        flags: 0,
        note_length: 0,
        note_offset: 0,
        midi_data: message,
        _midi_reserved: 0,
        detune: 0,
        note_off_velocity: 0,
        _reserved1: 0,
        _reserved2: 0,
    };
    // vst-rs 自己也用 transmute 在 Event/MidiEvent 之间转换；两者都是 32 字节、repr(C)。
    let mut event: api::Event = unsafe { std::mem::transmute(midi) };
    let events = api::Events {
        num_events: 1,
        _reserved: 0,
        events: [&mut event as *mut _, std::ptr::null_mut()],
    };
    plugin.process_events(&events);
}

fn log_line(log: &mut Option<File>, line: String) {
    println!("{line}");
    if let Some(file) = log.as_mut() {
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}

fn main() -> Result<()> {
    let args = parse_args()?;
    let mut log = match &args.log {
        Some(path) => Some(
            File::create(path)
                .with_context(|| format!("创建日志失败: {}", path.display()))?,
        ),
        None => None,
    };

    if args.probe {
        let _loaded = load_plugin(&args.plugin, 48_000.0)?;
        println!("[probe] 加载成功，退出");
        return Ok(());
    }

    if let Some(path) = &args.trigger {
        let _ = std::fs::remove_file(path);
    }
    let mut armed = args.trigger.is_none();

    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .context("找不到默认音频输出设备")?;
    let supported = device
        .default_output_config()
        .map_err(|e| anyhow::anyhow!("读取默认输出配置失败: {e}"))?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        bail!("当前设备默认不是 f32: {:?}", supported.sample_format());
    }
    let config = supported.config();
    let sample_rate = config.sample_rate;
    let device_channels = config.channels as usize;
    println!(
        "[audio] device={:?} rate={} Hz channels={}",
        device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_default(),
        sample_rate,
        device_channels
    );

    let loaded = load_plugin(&args.plugin, sample_rate as f32)?;
    // Kontakt 声明 0 输入，但部分 VST2 乐器在 processReplacing 里仍会读 input 指针；
    // 给 2 个静音输入比给空数组安全。
    let in_channels = (loaded.info.inputs.max(0) as usize).max(2);
    let out_channels = loaded.info.outputs.max(0) as usize;
    if out_channels == 0 {
        bail!("插件没有输出通道");
    }
    println!("[audio] plugin in={in_channels} out={out_channels}");

    let plugin = Arc::clone(&loaded.plugin);
    let midi_queue: Arc<Mutex<Vec<[u8; 3]>>> = Arc::new(Mutex::new(Vec::new()));
    let peaks: Arc<Vec<AtomicU32>> = Arc::new((0..out_channels).map(|_| AtomicU32::new(0)).collect());

    let callback_plugin = Arc::clone(&plugin);
    let callback_midi = Arc::clone(&midi_queue);
    let callback_peaks = Arc::clone(&peaks);

    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [f32], _| {
                let frames = data.len() / device_channels.max(1);
                let mut guard = callback_plugin.lock().unwrap();

                // 这个 spike 用 Mutex 传 MIDI，够验证；真正工程换无锁队列。
                let messages = {
                    let mut q = callback_midi.lock().unwrap();
                    std::mem::take(&mut *q)
                };
                for message in messages {
                    send_midi(&mut guard, message);
                }

                let inputs = vec![vec![0.0f32; frames]; in_channels];
                let mut outputs = vec![vec![0.0f32; frames]; out_channels];
                let mut host_buffer = HostBuffer::<f32>::new(in_channels, out_channels);
                let mut audio_buffer = host_buffer.bind(&inputs, &mut outputs);
                guard.process(&mut audio_buffer);

                for ch in 0..out_channels {
                    let mut peak = 0.0f32;
                    for &sample in &outputs[ch] {
                        peak = peak.max(sample.abs());
                    }
                    callback_peaks[ch].fetch_max(peak.to_bits(), Ordering::Relaxed);
                }

                for frame in 0..frames {
                    for ch in 0..device_channels {
                        let value = outputs.get(ch).map(|buf| buf[frame]).unwrap_or(0.0);
                        data[frame * device_channels + ch] = value;
                    }
                }
            },
            |err| eprintln!("[audio] stream error: {err}"),
            None,
        )
        .map_err(|e| anyhow::anyhow!("创建输出流失败: {e}"))?;
    stream.play().map_err(|e| anyhow::anyhow!("启动输出流失败: {e}"))?;

    let mut editor = if args.editor {
        let mut guard = plugin.lock().unwrap();
        Some(
            guard
                .get_editor()
                .context("Kontakt 没有返回编辑器（VST2 editor）")?,
        )
    } else {
        None
    };

    let mut window = if let Some(editor) = editor.as_mut() {
        let (w, h) = editor.size();
        let (w, h) = if w > 200 && h > 120 {
            (w, h)
        } else {
            (1000, 700)
        };
        println!("[editor] create window, requested {w}x{h}");
        let window = HostWindow::create("Kontakt — motiflow spike", w, h)?;
        if !editor.open(window.hwnd()) {
            bail!("editor.open() 返回 false");
        }
        let (ew, eh) = editor.size();
        println!("[editor] opened, plugin size {ew}x{eh}");
        if ew > 200 && eh > 120 {
            window.resize_client(ew, eh);
        }
        Some(window)
    } else {
        None
    };

    let start = Instant::now();
    let note_on_at = Duration::from_millis(500);
    let note_off_at = Duration::from_millis(2_500);
    let deadline = if args.seconds == 0 {
        None
    } else {
        Some(Duration::from_secs(args.seconds))
    };
    let mut sent_on = false;
    let mut sent_off = false;
    let mut next_repeat_on = Duration::from_millis(500);
    let mut repeat_off_at: Option<Duration> = None;
    let mut last_peak_report = Instant::now();

    let run_text = if args.repeat {
        "每 2 秒自动 Note On/Off".to_owned()
    } else {
        "0.5s Note On，2.5s Note Off".to_owned()
    };
    let trigger_text = args
        .trigger
        .as_ref()
        .map(|p| format!("；等待触发文件 {}", p.display()))
        .unwrap_or_default();
    log_line(
        &mut log,
        format!(
            "[run] {run_text}；{}；插件 {}{trigger_text}",
            deadline
                .map(|d| format!("{} 秒后退出", d.as_secs()))
                .unwrap_or_else(|| "关窗口退出".to_owned()),
            args.plugin.display()
        ),
    );

    loop {
        if let Some(window) = &window {
            if !window.pump() {
                println!("[editor] window closed");
                break;
            }
        }
        if let Some(editor) = editor.as_mut() {
            editor.idle();
        }

        let elapsed = start.elapsed();
        if !armed {
            if let Some(path) = &args.trigger {
                if path.exists() {
                    armed = true;
                    next_repeat_on = elapsed;
                    log_line(
                        &mut log,
                        format!("[{:>6.2}s][trigger] 收到触发文件", elapsed.as_secs_f32()),
                    );
                }
            }
        }
        if !args.no_midi && armed {
            if args.repeat {
                if elapsed >= next_repeat_on {
                    midi_queue.lock().unwrap().push([0x90, args.note, 100]);
                    repeat_off_at = Some(elapsed + Duration::from_millis(1_000));
                    next_repeat_on += Duration::from_secs(2);
                    log_line(
                        &mut log,
                        format!("[{:>6.2}s][midi] note on {}", elapsed.as_secs_f32(), args.note),
                    );
                }
                if repeat_off_at.is_some_and(|off| elapsed >= off) {
                    midi_queue.lock().unwrap().push([0x80, args.note, 0]);
                    repeat_off_at = None;
                    log_line(
                        &mut log,
                        format!("[{:>6.2}s][midi] note off {}", elapsed.as_secs_f32(), args.note),
                    );
                }
            } else {
                if !sent_on && elapsed >= note_on_at {
                    midi_queue.lock().unwrap().push([0x90, args.note, 100]);
                    sent_on = true;
                    log_line(
                        &mut log,
                        format!("[{:>6.2}s][midi] note on {}", elapsed.as_secs_f32(), args.note),
                    );
                }
                if !sent_off && elapsed >= note_off_at {
                    midi_queue.lock().unwrap().push([0x80, args.note, 0]);
                    sent_off = true;
                    log_line(
                        &mut log,
                        format!("[{:>6.2}s][midi] note off {}", elapsed.as_secs_f32(), args.note),
                    );
                }
            }
        }

        if last_peak_report.elapsed() >= Duration::from_millis(500) {
            let values: Vec<(usize, f32)> = peaks
                .iter()
                .enumerate()
                .map(|(i, p)| (i, f32::from_bits(p.swap(0, Ordering::Relaxed))))
                .filter(|(_, v)| *v > 0.0001)
                .collect();
            let text = if values.is_empty() {
                "静音".to_owned()
            } else {
                values
                    .iter()
                    .take(8)
                    .map(|(i, v)| format!("out{i}={v:.3}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            log_line(
                &mut log,
                format!("[{:>6.2}s][peak] {text}", elapsed.as_secs_f32()),
            );
            last_peak_report = Instant::now();
        }

        if deadline.is_some_and(|d| elapsed >= d) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    // 收尾：先关编辑器，再停音频流。
    midi_queue.lock().unwrap().push([0xB0, 123, 0]);
    std::thread::sleep(Duration::from_millis(100));

    if let Some(mut editor) = editor.take() {
        editor.close();
        drop(editor);
    }
    drop(window.take());

    eprintln!("[shutdown] pause stream");
    stream
        .pause()
        .map_err(|e| anyhow::anyhow!("暂停输出流失败: {e}"))?;
    eprintln!("[shutdown] suspend plugin");
    plugin.lock().unwrap().suspend();
    eprintln!("[shutdown] drop stream");
    drop(stream);
    eprintln!("[done]");

    Ok(())
}
