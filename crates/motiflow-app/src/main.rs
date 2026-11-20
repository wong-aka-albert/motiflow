//! 编曲工作台主程序。
//!
//! 默认开图形界面；加 `--headless` 则只跑音频链路并在控制台打印播放头，
//! 这个模式在排查音频问题时很有用（不受 UI 干扰）。

mod audio_client;
mod audio_controller;
mod audio_host;
mod audio_loader;
mod demo;
mod dialogs;
mod edit;
mod gain;
mod library;
mod logging;
mod midi;
mod refs;
mod session;
mod settings_controller;
mod storage;
mod ui;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use motiflow_audio::{Engine, EngineOptions, OutputDeviceInfo, SourceStatus, TrackStatus};
use motiflow_core::project::{Instrument, Project, TrackId};
use motiflow_core::time::Tick;

fn main() {
    // 独立音频宿主：同一个可执行文件的子进程模式。必须在日志/UI 初始化前处理，
    // stdout 只用于向主进程报告控制端口。
    if std::env::args().any(|arg| arg == "--audio-host") {
        audio_host::run();
    }
    // 先装日志：wgpu/egui 的内部错误默认是静默的，出问题时只有这一条通路。
    logging::init();
    let cli = match Cli::parse() {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("参数错误: {err}");
            eprintln!();
            print_usage();
            std::process::exit(2);
        }
    };

    if cli.help {
        print_usage();
        return;
    }
    if cli.list_devices {
        print_output_devices();
        return;
    }
    if cli.list_patches {
        print_patches();
        return;
    }

    if cli.offline {
        run_offline(cli);
    } else if cli.headless {
        run_headless(cli);
    } else {
        run_gui(cli.project);
    }
}

fn print_usage() {
    println!(
        "Motiflow — MIDI 编曲工作台

用法:
  motiflow                       打开 UI
  motiflow <工程.motiflow>       打开指定工程
  motiflow --headless            跑 4 轨音频 demo
  motiflow --offline             离线渲染，不开声卡
  motiflow --list-devices        列出音频输出设备
  motiflow --list-patches        列出已导入的音源

音频选项（headless / offline）:
  --device <下标>                选择输出设备（默认系统设备）
  --sample-rate <Hz>             覆盖采样率
  --buffer <frames>              固定缓冲帧数
  --seconds <秒>                 播放/渲染指定时长后退出
  --sfz <path>                   覆盖 demo 的 SFZ 音色路径
  --vst3 <path>                  把 Piano 轨换成 VST3 乐器

环境变量:
  MOTIFLOW_SFIZZ_DLL             sfizz.dll 路径
  MOTIFLOW_SFZ                   headless demo 的钢琴 SFZ 路径
  MOTIFLOW_PAD_SFZ               UI demo 的 Pad SFZ 路径"
    );
}

#[derive(Debug, Default)]
struct Cli {
    headless: bool,
    offline: bool,
    list_devices: bool,
    help: bool,
    device: Option<usize>,
    list_patches: bool,
    sample_rate: Option<u32>,
    buffer: Option<u32>,
    seconds: Option<f32>,
    sfz: Option<PathBuf>,
    vst3: Option<PathBuf>,
    /// 命令行直接打开的工程（`motiflow foo.motiflow`）。
    project: Option<PathBuf>,
}

impl Cli {
    fn parse() -> Result<Self, String> {
        let mut cli = Self::default();
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--headless" => cli.headless = true,
                "--offline" => cli.offline = true,
                "--list-devices" => cli.list_devices = true,
                "--list-patches" => cli.list_patches = true,
                "--help" | "-h" => cli.help = true,
                "--device" => {
                    let value = next_value(&mut args, "--device")?;
                    cli.device = Some(
                        value
                            .parse()
                            .map_err(|_| format!("--device 需要非负整数，收到 {value:?}"))?,
                    );
                }
                "--sample-rate" => {
                    let value = next_value(&mut args, "--sample-rate")?;
                    cli.sample_rate = Some(
                        value
                            .parse()
                            .map_err(|_| format!("--sample-rate 需要整数，收到 {value:?}"))?,
                    );
                }
                "--buffer" => {
                    let value = next_value(&mut args, "--buffer")?;
                    cli.buffer = Some(
                        value
                            .parse()
                            .map_err(|_| format!("--buffer 需要整数，收到 {value:?}"))?,
                    );
                }
                "--seconds" => {
                    let value = next_value(&mut args, "--seconds")?;
                    let seconds: f32 = value
                        .parse()
                        .map_err(|_| format!("--seconds 需要数字，收到 {value:?}"))?;
                    if !seconds.is_finite() || seconds <= 0.0 {
                        return Err("--seconds 必须是正数".to_owned());
                    }
                    cli.seconds = Some(seconds);
                }
                "--sfz" => {
                    cli.sfz = Some(PathBuf::from(next_value(&mut args, "--sfz")?));
                }
                "--vst3" => {
                    cli.vst3 = Some(PathBuf::from(next_value(&mut args, "--vst3")?));
                }
                other if !other.starts_with('-') => {
                    if cli.project.is_some() {
                        return Err(format!("只能打开一个工程，又收到 {other:?}"));
                    }
                    cli.project = Some(PathBuf::from(other));
                }
                other => return Err(format!("未知参数 {other:?}")),
            }
        }
        Ok(cli)
    }
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next().ok_or_else(|| format!("{flag} 后面缺少参数"))
}

fn print_output_devices() {
    match Engine::output_devices() {
        Ok(devices) => print_device_list(&devices),
        Err(err) => eprintln!("枚举输出设备失败: {err}"),
    }
}

/// 打印已导入的音源。排查「浏览器里为什么没有我的音色」时先跑这个：
/// 音源必须先导入（文件 → 导入音源…）才会进列表。
fn print_patches() {
    let registry = storage::Registry::load();
    println!("登记表: {}", storage::instruments_file().display());
    if registry.is_empty() {
        println!("还没有导入音源：UI 里 文件 → 导入音源…，或把 .sfz 路径写进上面的文件。");
        return;
    }
    println!("已导入音源（{} 个）:", registry.entries.len());
    for entry in &registry.entries {
        let state = if entry.path.is_file() {
            ""
        } else {
            "  [文件不在了]"
        };
        println!("    {:<28} {}{state}", entry.name, entry.path.display());
    }
}

fn print_device_list(devices: &[OutputDeviceInfo]) {
    if devices.is_empty() {
        println!("没有找到输出设备");
        return;
    }
    println!("输出设备:");
    for device in devices {
        println!(
            "  {:>2}: {}{}",
            device.index,
            if device.is_default { "[默认] " } else { "" },
            device.name
        );
    }
}

fn run_gui(project: Option<PathBuf>) {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_position([60.0, 60.0])
            .with_inner_size([1440.0, 880.0])
            .with_min_inner_size([1000.0, 700.0])
            .with_decorations(false)
            .with_transparent(false)
            .with_title("Motiflow"),
        ..Default::default()
    };

    let result = eframe::run_native(
        "motiflow",
        options,
        Box::new(move |cc| {
            let mut app = ui::App::new(cc);
            // 命令行给了工程就直接替换掉启动时的 demo；失败时不退出，
            // 保留 demo 并把原因打到 stderr（状态栏也会显示失败信息）。
            if let Some(path) = project.as_deref()
                && !app.open_project(path)
            {
                eprintln!("打开工程失败：{}", path.display());
            }
            Ok(Box::new(app))
        }),
    );

    if let Err(e) = result {
        eprintln!("GUI 启动失败: {e}");
        eprintln!("可以改用 `cargo run -p motiflow-app -- --headless` 只跑音频链路");
        std::process::exit(1);
    }
}

fn apply_vst3(demo: &mut demo::Demo, path: Option<PathBuf>) {
    let Some(path) = path else {
        return;
    };
    for track in &mut demo.project.tracks {
        if track.id == TrackId(1) {
            println!("VST3: {} → {}", path.display(), track.name);
            track.instrument = Instrument::Vst3 { plugin_path: path };
            break;
        }
    }
}

fn run_offline(cli: Cli) {
    let mut d = demo::build(cli.sfz.clone());
    apply_vst3(&mut d, cli.vst3.clone());
    print_project(&d.project, &d.sfz_path);

    let sample_rate = cli.sample_rate.unwrap_or(48_000);
    let seconds = cli.seconds.unwrap_or(2.0);
    println!("离线渲染 {seconds:.1}s / {sample_rate} Hz，不打开声卡…");
    let out = match Engine::render_offline(&d.project, sample_rate, seconds) {
        Ok(out) => out,
        Err(err) => {
            eprintln!("离线渲染失败: {err}");
            std::process::exit(1);
        }
    };
    println!(
        "离线结果: {} frames / peak {:.3} / rms {:.4}",
        out.frames, out.peak, out.rms
    );
    print_track_statuses(&out.statuses);
}

fn run_headless(cli: Cli) {
    let mut d = demo::build(cli.sfz.clone());
    apply_vst3(&mut d, cli.vst3.clone());
    let project = &d.project;
    print_project(project, &d.sfz_path);
    let gains = storage::Registry::load().engine_gains();

    println!("正在加载音源并打开输出设备…（大钢琴库可能需要几秒）");
    let engine = match audio_controller::open_engine(
        project,
        &EngineOptions {
            device_index: cli.device,
            sample_rate: cli.sample_rate,
            buffer_size: cli.buffer,
            project_dir: None,
        },
        &gains,
    ) {
        Ok(engine) => engine,
        Err(err) => {
            eprintln!("音频引擎启动失败: {err}");
            println!();
            print_output_devices();
            std::process::exit(1);
        }
    };

    println!(
        "输出: {} / {} Hz / {} ch",
        engine.device_name(),
        engine.sample_rate(),
        engine.channels()
    );
    print_track_statuses(engine.track_statuses());
    if let Some(seconds) = cli.seconds {
        println!("播放 {seconds:.1} 秒…");
    } else {
        println!("播放中…（Ctrl+C 退出）");
    }
    engine.play();

    let started = Instant::now();
    let mut last = String::new();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(error) = engine.take_stream_error() {
            eprintln!("\n输出流中断：{error}");
            engine.stop();
            std::thread::sleep(Duration::from_millis(80));
            std::process::exit(1);
        }
        if let Some(seconds) = cli.seconds
            && started.elapsed().as_secs_f32() >= seconds
        {
            engine.stop();
            // 让音频线程处理 seek/all_sound_off，再打印最终状态。
            std::thread::sleep(Duration::from_millis(80));
            println!();
            println!(
                "已停止：位置 {}，电平 {:.3}，声部 {}",
                project.meter.position(engine.position()),
                engine.level(),
                engine.active_voices()
            );
            break;
        }

        let pos = project.meter.position(engine.position());
        let cells = ((engine.level() * 150.0) as usize).min(32);
        let now = format!(
            "{pos}  [{}] v={}",
            "█".repeat(cells),
            engine.active_voices()
        );
        if now != last {
            print!("\r  {:<64}", now);
            use std::io::Write;
            let _ = std::io::stdout().flush();
            last = now;
        }
    }
}

fn print_project(project: &Project, sfz_path: &Path) {
    let bars = ui::data::project_bars(project);
    println!(
        "工程: {} 轨 / {} 小节 / {} BPM",
        project.tracks.len(),
        bars,
        project.tempo.bpm_at(Tick::ZERO)
    );
    println!("SFZ: {}", sfz_path.display());
}

fn print_track_statuses(statuses: &[TrackStatus]) {
    for status in statuses {
        let audible = if status.audible { "on " } else { "off" };
        match &status.source {
            SourceStatus::Sfizz { regions } => {
                println!(
                    "  [{audible}] {:<8} SFZ  regions={regions}  {}",
                    status.name, status.instrument
                );
            }
            SourceStatus::Vst3 { name, latency } => {
                println!(
                    "  [{audible}] {:<8} VST3 {name} latency={latency}  {}",
                    status.name, status.instrument
                );
            }
            SourceStatus::Unloaded => {
                println!("  [{audible}] {:<8} 未加载音源", status.name);
            }
            SourceStatus::Audio { clips, missing } => {
                println!(
                    "  [{audible}] {:<8} 音频  clips={clips} missing={missing}",
                    status.name
                );
            }
            SourceStatus::Offline { error } => {
                println!("  [{audible}] {:<8} 离线: {error}", status.name);
            }
        }
    }
}
