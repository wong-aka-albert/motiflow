//! 手工验收用的 UI 轨迹日志。
//!
//! 焦点、叠层、按键这些事在截图上看不出来（截图还会滞后一两帧），
//! 排查「输入框为什么没拿到焦点」这类问题时，一行一行的日志才是真相。
//!
//! 默认**完全不写**：只有设置环境变量 `MOTIFLOW_UI_TRACE=<文件路径>` 时才追加。
//! 例：`MOTIFLOW_UI_TRACE=C:/tmp/ui.log ./target/debug/motiflow.exe`

use std::io::Write;

/// 追加一行轨迹。没设环境变量时是空操作，不留文件、不影响性能。
pub fn trace(message: impl AsRef<str>) {
    let Some(path) =
        std::env::var_os("MOTIFLOW_UI_TRACE").or_else(|| std::env::var_os("ARRANGER_UI_TRACE"))
    else {
        return;
    };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let line = format!("{stamp:.3} {}\n", message.as_ref());
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(line.as_bytes()));
}
