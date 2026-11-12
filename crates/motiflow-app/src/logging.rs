//! 一条只在你开口要的时候才出声的日志桥。
//!
//! wgpu / egui 把内部错误都往 `log` 里送，但项目里没装 logger——于是它们
//! **静默消失**。实机上 `egui-wgpu` 就因为「申请不到暂存缓冲」直接 panic，
//! 而真正的原因（Device is lost / Out of memory / Validation Error）一句都没打出来。
//!
//! 所以这里做一个 20 行的 `log::Log`：
//!
//! - 默认**完全静默**（不设环境变量就什么都不写，和 `ui/trace.rs` 一个路子）；
//! - `MOTIFLOW_LOG=warn`（或 info/debug/trace）打开，写到 stderr；
//! - 不引第三方 crate，`log` 本来就在依赖树里（eframe/wgpu 带进来的）。
//!
//! 例：`MOTIFLOW_LOG=warn ./target/debug/motiflow.exe`

use std::io::Write;

struct StderrLogger {
    level: log::Level,
}

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= self.level
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let _ = writeln!(
            std::io::stderr(),
            "[{}] {}: {}",
            record.level(),
            record.target(),
            record.args()
        );
    }

    fn flush(&self) {
        let _ = std::io::stderr().flush();
    }
}

/// 按 `MOTIFLOW_LOG` 装日志。没设就什么都不做（保持零输出）。
pub fn init() {
    let Ok(level) = std::env::var("MOTIFLOW_LOG").or_else(|_| std::env::var("ARRANGER_LOG")) else {
        return;
    };
    let level = match level.to_ascii_lowercase().as_str() {
        "trace" => log::Level::Trace,
        "debug" => log::Level::Debug,
        "info" => log::Level::Info,
        // 认不出来的值一律当 warn：宁可少说，也别把窗口日志刷满。
        _ => log::Level::Warn,
    };
    let logger = Box::leak(Box::new(StderrLogger { level }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(level.to_level_filter());
    }
}
