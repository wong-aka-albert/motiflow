//! 编曲工作台主程序。
//!
//! 默认开图形界面（`gui` feature，默认开启，界面在 `motiflow-ui`）；加 `--headless`
//! 则只跑音频链路并在控制台打印播放头，这个模式在排查音频问题时很有用（不受 UI 干扰）。
//! `--no-default-features` 构建没有任何窗口依赖（`motiflow-ui`/`eframe`/`rfd` 都不在
//! 依赖树里），命令行导出、MCP stdio、`--audio-host` 照常可用；不带参数启动会明确
//! 报「这个构建没有图形界面」并以非零码退出。

// 双击 exe 时系统不再先给它开一个黑窗：发布构建用 **windows** 子系统。
// 命令行模式的那点输出由 `console::attach_parent` 把父进程的控制台接回来。
// 调试构建（以及 `cargo test` 的测试二进制）保持控制台子系统，
// `cargo run` / `cargo test` 的输出和 panic 照旧。
#![cfg_attr(
    all(windows, not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]

mod audio_host;
mod console;
mod logging;
mod mcp;

// 应用服务（编辑事务、工程文件、音频控制、MIDI、Agent API）在 `motiflow-workspace`，
// 界面在 `motiflow-ui`（可选 `gui` feature）。二进制这里只留 CLI、GUI 组装、
// MCP 传输层和 `--audio-host` 子进程，并且**一律写全路径**（`motiflow_workspace::x`）：
// 再用一组根部 `use motiflow_workspace::{edit, session, ...}` 当别名，会让
// `crate::edit::*` 这种旧路径看起来像是本地模块，下一个改代码的人会照着写。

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

    // 先解析 CLI，MCP stdio 模式不能 attach 父控制台，也不能让普通 println! 污染协议。
    let mcp_requested = std::env::args().any(|arg| arg == "--mcp-stdio");
    let cli = match Cli::parse() {
        Ok(cli) => cli,
        Err(err) => {
            // Windows Release 是 windows 子系统；普通 CLI 必须先接回父控制台，
            // 否则第一条「参数错误」会丢进不可见的 stderr。
            if !mcp_requested {
                console::attach_parent();
            }
            eprintln!("参数错误: {err}");
            if mcp_requested {
                eprintln!("MCP stdio 模式不向 stdout 打印用法；请单独运行 motiflow --help");
            } else {
                eprintln!();
                print_usage();
            }
            std::process::exit(2);
        }
    };
    if !cli.mcp_stdio {
        // 发布构建是 windows 子系统（双击不弹黑框），从终端启动时接回父控制台。
        console::attach_parent();
    }
    // 日志实现只写 stderr，因此 MCP 和普通模式共用这一条初始化。
    logging::init();

    if cli.mcp_stdio {
        run_mcp_stdio(cli);
        return;
    }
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

    if cli.export_midi.is_some() {
        run_export_midi(cli);
    } else if cli.render_stems.is_some() {
        run_render_stems(cli);
    } else if cli.render.is_some() {
        run_render(cli);
    } else if cli.offline {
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
  motiflow <工程.mtfl>           打开指定工程
  motiflow --headless            跑 4 轨音频 demo
  motiflow --mcp-stdio [工程.mtfl] 启动 MCP stdio 服务（支持读写；stdout 仅供协议）
  motiflow --offline             离线渲染，不开声卡
  motiflow --render <out.wav>    渲染成 WAV（可带工程：motiflow --render a.wav x.mtfl）
  motiflow --render-stems <dir>  分轨导出：00_Mix.wav + 每轨 NN_轨名.wav
  motiflow --export-midi <out.mid>  导出 MIDI（type 1，含速度/拍号/段落/和弦）
  motiflow --list-devices        列出音频输出设备
  motiflow --list-patches        列出已导入的音源

音频选项（headless / offline）:
  --device <下标>                选择输出设备（默认系统设备）
  --sample-rate <Hz>             覆盖采样率
  --buffer <frames>              固定缓冲帧数
  --seconds <秒>                 播放/渲染指定时长后退出
  --sfz <path>                   覆盖 demo 的 SFZ 音色路径
  --vst3 <path>                  把 Piano 轨换成 VST3 乐器

导出选项（--render）:
  --sample-rate <Hz>             导出采样率（默认 48 kHz）
  --render-bits <16|24|32f>      位深（默认 24）
  --render-range <whole|loop>    整首或循环区（默认整首）
  --render-tail <秒>             收尾余量，0–30 秒（默认 0）
  --sfz / --vst3                 同上，只影响没有指定工程时的 demo

环境变量:
  MOTIFLOW_SFIZZ_DLL             sfizz.dll 路径
  MOTIFLOW_SFZ                   headless demo 的钢琴 SFZ 路径
  MOTIFLOW_PAD_SFZ               UI demo 的 Pad SFZ 路径"
    );
}

#[derive(Debug, Default)]
struct Cli {
    headless: bool,
    mcp_stdio: bool,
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
    /// `--render <path>`：离线渲染并写成 WAV，不开窗、不开声卡。
    render: Option<PathBuf>,
    /// `--render-stems <dir>`：分轨导出（混音 + 每轨一个文件）。
    render_stems: Option<PathBuf>,
    /// `--export-midi <path>`：写 type 1 的 .mid。
    export_midi: Option<PathBuf>,
    /// 导出位深：16 / 24 / 32f。
    render_bits: motiflow_audio::WavEncoding,
    render_bits_explicit: bool,
    /// 导出范围：整首或循环区。
    render_range: motiflow_audio::ExportRange,
    render_range_explicit: bool,
    /// 收尾余量（秒）。
    render_tail: Option<f32>,
    /// 命令行直接打开的工程（`motiflow foo.mtfl`）。
    project: Option<PathBuf>,
}

impl Cli {
    fn parse() -> Result<Self, String> {
        let mut cli = Self::default();
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--headless" => cli.headless = true,
                "--mcp-stdio" => cli.mcp_stdio = true,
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
                "--render" => {
                    cli.render = Some(PathBuf::from(next_value(&mut args, "--render")?));
                }
                "--render-stems" => {
                    cli.render_stems =
                        Some(PathBuf::from(next_value(&mut args, "--render-stems")?));
                }
                "--export-midi" => {
                    cli.export_midi = Some(PathBuf::from(next_value(&mut args, "--export-midi")?));
                }
                "--render-bits" => {
                    cli.render_bits_explicit = true;
                    let value = next_value(&mut args, "--render-bits")?;
                    cli.render_bits = match value.as_str() {
                        "16" => motiflow_audio::WavEncoding::Pcm16,
                        "24" => motiflow_audio::WavEncoding::Pcm24,
                        "32f" | "32" => motiflow_audio::WavEncoding::Float32,
                        other => {
                            return Err(format!(
                                "--render-bits 只认 16 / 24 / 32f，收到 {other:?}"
                            ));
                        }
                    };
                }
                "--render-range" => {
                    cli.render_range_explicit = true;
                    let value = next_value(&mut args, "--render-range")?;
                    cli.render_range = match value.as_str() {
                        "whole" | "project" | "all" => motiflow_audio::ExportRange::Project,
                        "loop" => motiflow_audio::ExportRange::Loop,
                        other => {
                            return Err(format!(
                                "--render-range 只认 whole / loop，收到 {other:?}"
                            ));
                        }
                    };
                }
                "--render-tail" => {
                    let value = next_value(&mut args, "--render-tail")?;
                    let seconds: f32 = value
                        .parse()
                        .map_err(|_| format!("--render-tail 需要数字，收到 {value:?}"))?;
                    if !seconds.is_finite() || !(0.0..=30.0).contains(&seconds) {
                        return Err("--render-tail 必须在 0 到 30 秒之间".to_owned());
                    }
                    cli.render_tail = Some(seconds);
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

fn run_mcp_stdio(cli: Cli) {
    if cli.help {
        eprintln!("--mcp-stdio 的 stdout 仅供 JSON-RPC；请单独运行 motiflow --help");
        std::process::exit(2);
    }
    if cli.headless
        || cli.offline
        || cli.list_devices
        || cli.list_patches
        || cli.render.is_some()
        || cli.render_stems.is_some()
        || cli.export_midi.is_some()
        || cli.device.is_some()
        || cli.sample_rate.is_some()
        || cli.buffer.is_some()
        || cli.seconds.is_some()
        || cli.sfz.is_some()
        || cli.vst3.is_some()
        || cli.render_tail.is_some()
        || cli.render_bits_explicit
        || cli.render_range_explicit
    {
        eprintln!("--mcp-stdio 是独立模式，不能与播放、设备枚举或导出选项混用");
        std::process::exit(2);
    }
    let document = match cli.project.as_deref() {
        Some(path) => motiflow_workspace::api::document::FileDocument::open(path),
        None => Ok(motiflow_workspace::api::document::FileDocument::empty()),
    };
    let document = match document {
        Ok(document) => document,
        Err(error) => {
            eprintln!("MCP 打开工程失败：{error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = mcp::run_stdio(document) {
        eprintln!("MCP 服务失败：{error}");
        std::process::exit(1);
    }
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
    let registry = motiflow_workspace::storage::Registry::load();
    println!(
        "登记表: {}",
        motiflow_workspace::storage::instruments_file().display()
    );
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

/// 开窗口跑 GUI。
///
/// `gui` feature 打开时走 eframe + `motiflow_ui`；关掉时这个函数只剩一句明确的
/// 报错——**不能**静默退出，也不能引用没编进来的 eframe 符号。
#[cfg(feature = "gui")]
fn run_gui(project: Option<PathBuf>) {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_position([60.0, 60.0])
            .with_inner_size([1440.0, 880.0])
            .with_min_inner_size([1000.0, 700.0])
            .with_decorations(false)
            .with_transparent(false)
            .with_title("Motiflow"),
        // 跨屏拖动会改窗口尺寸（DPI 变化），而 eframe 默认的 wgpu 表面配置是
        // `SurfaceConfig::HIGH_THROUGHPUT`（`desired_maximum_frame_latency = 2`）：
        // 队列里多留一帧，尺寸/缩放切换的那几帧更容易看到「旧内容被拉扁一下」。
        // 改成 LOW_LATENCY（Fifo + latency 1）让切换帧更紧跟窗口尺寸。
        wgpu_options: eframe::WgpuConfiguration {
            surface: eframe::SurfaceConfig::LOW_LATENCY,
            ..Default::default()
        },
        ..Default::default()
    };

    let result = eframe::run_native(
        "motiflow",
        options,
        Box::new(move |cc| {
            let mut app = motiflow_ui::App::new(cc);
            // 命令行给了工程就直接替换掉启动时的空工程；失败时不退出，
            // 保留空工程并把原因打到 stderr（状态栏也会显示失败信息）。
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
        // 发布构建没有控制台（见文件头的 `windows_subsystem`），双击启动时
        // stderr 无人可读。至少弹一句，别让「双击了没反应」无从查起。
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Motiflow 启动失败")
            .set_description(format!("{e}\n\n命令行模式：motiflow --headless"))
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
        std::process::exit(1);
    }
}

/// 没有 `gui` feature 时的默认启动：说清楚为什么没有窗口、有哪些命令行模式可用。
///
/// 这是 `--no-default-features` 构建的**默认路径**（用户直接双击或只敲 `motiflow`）：
/// 静默退出等于「双击了没反应」，所以明确报错并以非零码退出。
#[cfg(not(feature = "gui"))]
fn run_gui(_project: Option<PathBuf>) {
    eprintln!("这个 motiflow 构建没有图形界面（缺少 `gui` feature）。");
    eprintln!("可以用命令行模式：");
    eprintln!("  motiflow --headless              跑 4 轨音频 demo（会打开声卡）");
    eprintln!("  motiflow --offline               离线渲染，不开声卡");
    eprintln!("  motiflow --render out.wav [工程]  导出 WAV");
    eprintln!("  motiflow --mcp-stdio [工程]       MCP stdio 服务");
    eprintln!("重新编译带界面的版本：cargo build -p motiflow-app（默认包含 gui + vst3）。");
    std::process::exit(2);
}

fn apply_vst3(demo: &mut motiflow_workspace::demo::Demo, path: Option<PathBuf>) {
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

/// `--render <path>`：整首/循环区渲染成 WAV，打印进度与结果。
///
/// 和 UI 导出共用 `motiflow_audio::export_mixdown`（离线渲染 → WAV），
/// 所以两边写出来的文件是同一套代码。命令行没有 UI，不给取消入口。
/// 命令行导出用的工程：给了路径就打开，没给就用 demo（和 `--offline` 同一个）。
fn cli_project(cli: &Cli) -> (Project, Option<PathBuf>) {
    match cli.project.as_deref() {
        Some(file) => match motiflow_workspace::project_bundle::load_any(file) {
            Ok(loaded) => {
                if loaded.legacy_json {
                    eprintln!("旧 JSON 工程：保存后会转成单文件，插件音色可能需要重选");
                }
                println!("工程: {}", file.display());
                (loaded.project, file.parent().map(Path::to_path_buf))
            }
            Err(err) => {
                eprintln!("打开工程失败: {err}");
                std::process::exit(1);
            }
        },
        None => {
            let mut d = motiflow_workspace::demo::build(cli.sfz.clone());
            apply_vst3(&mut d, cli.vst3.clone());
            print_project(&d.project, &d.sfz_path);
            (d.project, None)
        }
    }
}

/// 命令行导出参数：和播放一致的主输出增益/限幅。
fn cli_export_options(cli: &Cli) -> motiflow_audio::ExportOptions {
    let settings = motiflow_workspace::storage::Settings::load();
    motiflow_audio::ExportOptions {
        sample_rate: cli.sample_rate.unwrap_or(48_000),
        encoding: cli.render_bits,
        range: cli.render_range,
        tail_seconds: cli.render_tail.unwrap_or(0.0),
        master_gain: settings.master_gain,
        limiter: settings.limiter,
        // GUI 的 state 在 `.mtfl` bundle 里；CLI 渲染目前只保留旧 sidecar
        // 兼容，还没接 bundle → 临时 handoff 的恢复路径。
        state_dirs: cli.project.as_ref().map(|path| {
            let base = path.with_extension("motiflow-data").join("vst3");
            motiflow_audio::ipc::StateDirs {
                committed: base.join("committed"),
                autosave: base.join("autosave"),
            }
        }),
    }
}

fn run_render(cli: Cli) {
    let Some(path) = cli.render.clone() else {
        return;
    };
    let (project, project_dir) = cli_project(&cli);
    let options = cli_export_options(&cli);
    let plan = match motiflow_audio::plan_export(&project, &options) {
        Ok(plan) => plan,
        Err(err) => {
            eprintln!("导出范围不可用: {err}");
            std::process::exit(1);
        }
    };
    println!(
        "导出: {} / {} / {} / {:.1}s（{} 帧）{}",
        path.display(),
        options.encoding.label(),
        options.sample_rate,
        plan.duration_sec,
        plan.frames,
        if options.limiter { " / 限幅开" } else { "" },
    );

    let gains = motiflow_workspace::storage::Registry::load().engine_gains();
    let mut last_printed = u64::MAX;
    let result = motiflow_audio::export_mixdown(
        &project,
        project_dir.as_deref(),
        &gains,
        &path,
        options.clone(),
        |progress| {
            // 每 5% 打一行，避免刷屏；最后一块一定打（100%）。
            let pct = (progress.frames_done * 100)
                .checked_div(progress.frames_total)
                .unwrap_or(100);
            if pct >= last_printed.saturating_add(5) || pct == 100 && last_printed != 100 {
                last_printed = pct;
                println!(
                    "  {pct:>3}%  {:.1}s  peak {:.3}",
                    progress.frames_done as f64 / f64::from(options.sample_rate),
                    progress.peak
                );
            }
            true
        },
    );
    match result {
        Ok(summary) => {
            println!(
                "完成: {} frames / {:.2}s / peak {:.3} / rms {:.4} / {}",
                summary.frames,
                summary.duration_sec,
                summary.peak,
                summary.rms,
                summary.path.display()
            );
            let silent: Vec<&TrackStatus> = summary
                .statuses
                .iter()
                .filter(|status| {
                    !status.audible || matches!(status.source, SourceStatus::Offline { .. })
                })
                .collect();
            print_track_statuses(&summary.statuses);
            if !silent.is_empty() {
                eprintln!(
                    "注意: {} 条轨在导出里是静音/离线（音源没加载成功），文件里不会有它们",
                    silent.len()
                );
            }
            if summary.peak <= 1e-6 {
                eprintln!("注意: 导出峰值是 0，所有轨都没出声（检查音源路径或工程内容）");
            }
        }
        Err(err) => {
            eprintln!("导出失败: {err}");
            std::process::exit(1);
        }
    }
}

/// `--render-stems <dir>`：分轨导出。混音一份，每轨一份，全部走同一条离线渲染路径。
fn run_render_stems(cli: Cli) {
    let Some(dir) = cli.render_stems.clone() else {
        return;
    };
    let (project, project_dir) = cli_project(&cli);
    let options = cli_export_options(&cli);
    let plan = match motiflow_audio::plan_export(&project, &options) {
        Ok(plan) => plan,
        Err(err) => {
            eprintln!("导出范围不可用: {err}");
            std::process::exit(1);
        }
    };
    println!(
        "分轨: {} / {} 个文件 / {} / {} / {:.1}s（每轨 {} 帧）",
        dir.display(),
        project.tracks.len() + 1,
        options.encoding.label(),
        options.sample_rate,
        plan.duration_sec,
        plan.frames,
    );

    let gains = motiflow_workspace::storage::Registry::load().engine_gains();
    let mut last_printed = u64::MAX;
    let result = motiflow_audio::export_stems(
        &project,
        project_dir.as_deref(),
        &gains,
        &dir,
        options.clone(),
        |progress| {
            let pct = (progress.frames_done * 100)
                .checked_div(progress.frames_total)
                .unwrap_or(100);
            if pct >= last_printed.saturating_add(5) || pct == 100 && last_printed != 100 {
                last_printed = pct;
                println!(
                    "  {pct:>3}%  {:.1}s  peak {:.3}",
                    progress.frames_done as f64 / f64::from(options.sample_rate),
                    progress.peak
                );
            }
            true
        },
    );
    match result {
        Ok(stems) => {
            println!(
                "完成: 混音 + {} 条轨 / 共 {} 帧",
                stems.stems.len(),
                stems.frames_total
            );
            println!(
                "  {} · peak {:.3} / rms {:.4}",
                stems.mix.path.display(),
                stems.mix.peak,
                stems.mix.rms
            );
            for stem in &stems.stems {
                println!(
                    "  {} · peak {:.3} / rms {:.4}{}",
                    stem.path.display(),
                    stem.peak,
                    stem.rms,
                    if stem.peak <= 1e-6 {
                        "  ← 静音（音源没加载？）"
                    } else {
                        ""
                    }
                );
            }
        }
        Err(err) => {
            eprintln!("分轨导出失败: {err}");
            std::process::exit(1);
        }
    }
}

/// `--export-midi <path>`：写 type 1 的 .mid（和 UI 菜单同一条转换）。
fn run_export_midi(cli: Cli) {
    let Some(path) = cli.export_midi.clone() else {
        return;
    };
    let (project, _) = cli_project(&cli);
    let (bytes, report) = motiflow_core::midi::smf(&project);
    match std::fs::write(&path, &bytes) {
        Ok(()) => {
            println!(
                "完成: {} 条 MIDI 轨 / {:.1} KB / {}",
                report.tracks,
                bytes.len() as f64 / 1024.0,
                path.display()
            );
            if report.audio_tracks > 0 {
                println!(
                    "跳过: {} 条音频轨（{} 个波形片段）——MIDI 表示不了采样",
                    report.audio_tracks, report.audio_clips
                );
            }
        }
        Err(err) => {
            eprintln!("写 MIDI 失败: {}（{err}）", path.display());
            std::process::exit(1);
        }
    }
}

fn run_offline(cli: Cli) {
    let mut d = motiflow_workspace::demo::build(cli.sfz.clone());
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
    let mut d = motiflow_workspace::demo::build(cli.sfz.clone());
    apply_vst3(&mut d, cli.vst3.clone());
    let project = &d.project;
    print_project(project, &d.sfz_path);
    let gains = motiflow_workspace::storage::Registry::load().engine_gains();

    println!("正在加载音源并打开输出设备…（大钢琴库可能需要几秒）");
    let engine = match motiflow_workspace::audio_controller::open_engine(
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

/// 命令行摘要里的工程行。
///
/// 小节数走 `motiflow_workspace::project_metrics`（纯工程计算，和 UI 共用同一份），
/// **不要**再回头调 `motiflow-ui` 的数据 helper：二进制不该为了打印一行摘要
/// 把整个界面 crate 拉进依赖。
fn print_project(project: &Project, sfz_path: &Path) {
    let bars = motiflow_workspace::project_metrics::project_bars(project);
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
