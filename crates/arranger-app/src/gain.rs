//! 增益换算：dB ↔ 线性 ↔ 推子位置。
//!
//! 这套换算不属于 UI：`storage.rs` 读 `instruments.json` 时要把 `gain_db`
//! 换成线性增益，CLI 和音频侧用的是同一套定义。所以放在 crate 根，
//! 由 `ui::data` re-export 给界面层用（界面各处仍写 `data::db_to_gain(..)`）。

/// 音源校准增益的下限/上限（dB）。
///
/// 增益是**音源**的属性：同一个 `.sfz` 不管挂到哪条轨，天生电平都一样，所以校准值
/// 跟着音源走（`instruments.json` 里每条一个），挂到轨道时写进 `Track.gain`。
/// 音轨之间的平衡由各自的推子负责，不再重复一条轨道增益。
/// 范围要比 DAW 的推子宽——Ableton 推子只到 +6 dB（靠 Utility ±35 dB 补）、
/// Pro Tools +12 dB；实测 Headroom 钢琴比内置音源低 19 dB，要一次覆盖到这种极端情况。
/// 再要更宽就加数值输入框，而不是继续拉长滑块。
pub const GAIN_MIN_DB: f32 = -36.0;
pub const GAIN_MAX_DB: f32 = 36.0;

/// 线性增益 → dB（1.0 = 0 dB）。坏值当 0 dB，避免把 `-inf` 画进界面。
pub fn gain_db(gain: f32) -> f32 {
    if !(gain.is_finite() && gain > 0.0) {
        return 0.0;
    }
    20.0 * gain.log10()
}

/// dB → 线性增益，夹在 [`GAIN_MIN_DB`]..=[`GAIN_MAX_DB`]。
pub fn db_to_gain(db: f32) -> f32 {
    let db = if db.is_finite() { db } else { 0.0 };
    10f32.powf(db.clamp(GAIN_MIN_DB, GAIN_MAX_DB) / 20.0)
}

/// `+8.0 dB` / `0.0 dB` / `-3.5 dB`。
pub fn gain_text(gain: f32) -> String {
    let db = gain_db(gain);
    if db.abs() < 0.05 {
        "0.0 dB".to_owned()
    } else {
        format!("{db:+.1} dB")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_helpers_roundtrip_and_clamp() {
        assert!((gain_db(1.0)).abs() < 1e-6);
        assert!((gain_db(10.0) - 20.0).abs() < 1e-4);
        assert!((db_to_gain(0.0) - 1.0).abs() < 1e-6);
        assert!((db_to_gain(6.0) - 1.9953).abs() < 1e-3);

        // 超出 ±36 dB 一律夹住（音源校准不允许把推子推到爆）。
        assert!(db_to_gain(-100.0) >= db_to_gain(GAIN_MIN_DB) - 1e-6);
        assert!(db_to_gain(100.0) <= db_to_gain(GAIN_MAX_DB) + 1e-6);

        assert_eq!(gain_text(1.0), "0.0 dB");
        assert_eq!(gain_text(2.0), "+6.0 dB");
        assert_eq!(gain_text(0.5), "-6.0 dB");
    }
}
