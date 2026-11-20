//! 麦克风 / 系统内录 → wav。
//!
//! 这是音频轨功能的验证入口：先确认两种输入都能稳定落盘，再把采样接进工程。
//! 识别实验已移除，这里不碰 MIDI/工程。

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use motiflow_audio::capture;

fn main() {
    if let Err(err) = run() {
        eprintln!("失败：{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_usage();
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--list-inputs") {
        return list_inputs();
    }

    let mut seconds = 8.0f32;
    let mut out: Option<PathBuf> = None;
    let mut loopback = false;
    let mut device: Option<usize> = None;
    let mut countdown = 3.0f32;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--seconds" => {
                seconds = next(&args, &mut index, "--seconds")?
                    .parse()
                    .map_err(|_| "--seconds 需要数字".to_owned())?;
            }
            "--out" => out = Some(PathBuf::from(next(&args, &mut index, "--out")?)),
            "--input" => {
                device = Some(
                    next(&args, &mut index, "--input")?
                        .parse()
                        .map_err(|_| "--input 需要设备下标".to_owned())?,
                );
            }
            "--countdown" => {
                countdown = next(&args, &mut index, "--countdown")?
                    .parse()
                    .map_err(|_| "--countdown 需要秒数".to_owned())?;
            }
            "--loopback" => loopback = true,
            other => return Err(format!("未知参数 {other:?}（--help 看用法）")),
        }
        index += 1;
    }
    if !(seconds > 0.0 && seconds <= 600.0) {
        return Err("--seconds 必须在 0..=600 之间".to_owned());
    }
    if loopback && device.is_some() {
        return Err("--loopback 走系统输出，不要再给 --input".to_owned());
    }
    let out = out.unwrap_or_else(|| PathBuf::from(format!("take-{}.wav", timestamp())));

    countdown_to(countdown);
    let source = if loopback {
        println!("内录 {seconds:.1} 秒（系统正在播放的声音）…");
        capture::RecordSource::Loopback
    } else {
        println!("录音 {seconds:.1} 秒（麦克风）…");
        capture::RecordSource::Mic(device)
    };
    let capture = capture::record_once(source, seconds)?;
    if capture.samples.is_empty() {
        return Err("没录到任何采样".to_owned());
    }

    capture::write_mono_pcm24(&out, &capture.samples, capture.sample_rate)?;
    println!(
        "已写入 {}：{} / {} Hz / {:.2} 秒 / 峰值 {:.3}",
        out.display(),
        capture.device_name,
        capture.sample_rate,
        capture.duration_sec(),
        capture.peak()
    );
    if capture.clipped > 0 {
        eprintln!("提示：{} 个采样削顶", capture.clipped);
    }
    if capture.xruns > 0 {
        eprintln!("提示：输入流报了 {} 次缓冲欠载/溢出", capture.xruns);
    }
    if let Some(warning) = &capture.warning {
        eprintln!("提示：输入流报告过错误（{warning}）");
    }
    Ok(())
}

fn next(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("{flag} 后面缺少参数"))
}

fn list_inputs() -> Result<(), String> {
    let devices = capture::input_devices()?;
    if devices.is_empty() {
        println!("没有找到麦克风输入设备");
    } else {
        println!("输入设备（--input <下标> 选择）：");
        for device in devices {
            println!(
                "  {:>2}: {}{}",
                device.index,
                if device.is_default { "[默认] " } else { "" },
                device.name
            );
        }
    }
    println!("\n内录（系统正在播放的声音）：--loopback（Windows WASAPI）");
    Ok(())
}

fn countdown_to(seconds: f32) {
    if seconds <= 0.0 {
        return;
    }
    for remaining in (1..=(seconds.ceil() as u32).min(60)).rev() {
        print!("  {remaining}…");
        use std::io::Write;
        let _ = std::io::stdout().flush();
        std::thread::sleep(Duration::from_secs(1));
    }
    println!();
}

fn timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    let days = (seconds / 86_400) as i64;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rest / 3_600,
        (rest % 3_600) / 60,
        rest % 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn print_usage() {
    println!(
        "motiflow-record — 麦克风 / 系统内录 → wav

用法:
  motiflow-record [--out take.wav] [--seconds 8] [--countdown 3]
  motiflow-record --loopback [--seconds 8]     # 内录系统正在播放的声音
  motiflow-record --list-inputs

选项:
  --out <路径>       输出 wav（默认 take-<UTC 时间>.wav）
  --seconds <秒>     录多久（默认 8，上限 600）
  --countdown <秒>   开录前倒计时（默认 3）
  --input <下标>     麦克风设备，见 --list-inputs
  --loopback         走 WASAPI loopback 内录（Windows）
  -h, --help         显示本帮助"
    );
}
