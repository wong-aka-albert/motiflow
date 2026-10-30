//! 编曲工作台主程序。
//!
//! 默认开图形界面；加 `--headless` 则只跑音频链路并在控制台打印播放头，
//! 这个模式在排查音频问题时很有用（不受 UI 干扰）。

mod demo;
mod ui;

use std::time::Duration;

use arranger_audio::Engine;
use arranger_core::time::MeterMap;

fn main() {
    if std::env::args().any(|a| a == "--headless") {
        run_headless();
    } else {
        run_gui();
    }
}

fn run_gui() {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_position([60.0, 60.0])
            .with_inner_size([1440.0, 880.0])
            .with_min_inner_size([1000.0, 700.0])
            .with_decorations(false)
            .with_transparent(false)
            .with_title("arranger"),
        ..Default::default()
    };

    let result = eframe::run_native(
        "arranger",
        options,
        Box::new(|cc| Ok(Box::new(ui::App::new(cc)))),
    );

    if let Err(e) = result {
        eprintln!("GUI 启动失败: {e}");
        eprintln!("可以改用 `cargo run -p arranger-app -- --headless` 只跑音频链路");
        std::process::exit(1);
    }
}

fn run_headless() {
    let d = demo::build();
    let meter = MeterMap::constant(d.ts);

    let engine = Engine::new(d.notes.clone(), demo::BPM, d.loop_range).expect("音频引擎启动失败");
    println!(
        "输出已就绪：{} Hz，{} BPM，循环 {} 小节",
        engine.sample_rate(),
        demo::BPM,
        d.bars
    );
    println!("播放中… （Ctrl+C 退出）");
    engine.play();

    use std::io::Write;
    let mut last = String::new();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let pos = meter.position(engine.position());
        let cells = ((engine.level() * 150.0) as usize).min(32);
        let now = format!(
            "{pos}  [{}] v={} i={}",
            "█".repeat(cells),
            engine.active_voices(),
            engine.cursor()
        );
        if now != last {
            print!("\r  {:<64}", now);
            let _ = std::io::stdout().flush();
            last = now;
        }
    }
}
