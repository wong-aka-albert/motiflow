//! 主总线限幅器。
//!
//! 没有 look-ahead：实时演奏时任何预读都会变成可听延迟，所以这里是
//! 「瞬时压低 + 慢释放」的峰值限幅器——峰值一进来立刻把增益压下去，
//! 之后按指数恢复到 1.0。包络（`env`）自己带保持/释放，不是逐采样跟波形，
//! 所以对持续音只是整体增益，不会把正弦波削成方波。
//!
//! 它不参与工程数据，也不在音频线程分配；每个采样调一次 [`Limiter::process`]。

/// 限幅阈值（线性）。≈ -0.26 dBFS：给设备端的采样格式转换留一点点余量。
pub const THRESHOLD: f32 = 0.97;

/// 释放时间（秒）。慢了会「压住不放」，快了会在低频上听到抖动；
/// 250ms 配合包络的瞬时起音，100 Hz 上的增益纹波 < 0.2 dB。
const RELEASE_SEC: f32 = 0.25;

pub struct Limiter {
    /// 每采样的包络衰减系数（`exp(-1 / (RELEASE_SEC * sr))`）。
    decay: f32,
    /// 峰值包络：瞬时上升、指数释放。增益由它算出来。
    env: f32,
    /// 自上次 [`Self::take_gain_reduction_db`] 以来的最小增益（1.0 = 没压）。
    min_gain: f32,
    /// 当前采样的增益。只是给 UI 读数用，不影响处理。
    gain: f32,
}

impl Limiter {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        Self {
            decay: (-1.0 / (RELEASE_SEC * sr)).exp(),
            env: 0.0,
            min_gain: 1.0,
            gain: 1.0,
        }
    }

    /// 定位/重启后清掉包络，避免上一段的压低状态带过来。
    pub fn reset(&mut self) {
        self.env = 0.0;
        self.min_gain = 1.0;
        self.gain = 1.0;
    }

    /// 处理一个立体声采样。左右共用同一个增益（否则声像会漂）。
    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        let peak = left.abs().max(right.abs());
        // 坏采样（NaN/inf）当成静音：让它进包络会把增益永久压死。
        let peak = if peak.is_finite() { peak } else { 0.0 };
        self.env = peak.max(self.env * self.decay);
        self.gain = if self.env > THRESHOLD {
            THRESHOLD / self.env
        } else {
            1.0
        };
        self.min_gain = self.min_gain.min(self.gain);
        (left * self.gain, right * self.gain)
    }

    /// 取走「自上次调用以来最多压了多少 dB」，并把统计清零。
    ///
    /// 音频线程按发布间隔（~10ms）调一次，UI 才不会在两帧之间漏掉瞬态。
    pub fn take_gain_reduction_db(&mut self) -> f32 {
        let g = self.min_gain.max(1e-6);
        self.min_gain = 1.0;
        if g >= 1.0 { 0.0 } else { 20.0 * g.log10() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn sine(amp: f32, hz: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| amp * (i as f32 / SR as f32 * hz * std::f32::consts::TAU).sin())
            .collect()
    }

    #[test]
    fn quiet_signal_passes_through_untouched() {
        let mut limiter = Limiter::new(SR);
        for sample in sine(0.2, 220.0, 4800) {
            let (l, r) = limiter.process(sample, sample);
            assert!((l - sample).abs() < 1e-6, "低电平不该被压");
            assert!((r - sample).abs() < 1e-6);
        }
        assert_eq!(limiter.take_gain_reduction_db(), 0.0);
    }

    #[test]
    fn loud_signal_is_held_under_threshold() {
        let mut limiter = Limiter::new(SR);
        let mut peak = 0.0f32;
        for sample in sine(1.5, 220.0, SR as usize) {
            let (l, r) = limiter.process(sample, sample);
            peak = peak.max(l.abs()).max(r.abs());
        }
        assert!(peak <= THRESHOLD + 1e-6, "限幅后峰值 {peak} 超过阈值");
        assert!(peak > THRESHOLD * 0.9, "压过头了：peak={peak}");

        let gr = limiter.take_gain_reduction_db();
        // 1.5 → 0.97 大约 -3.8 dB。
        assert!(gr < -3.0 && gr > -5.0, "增益衰减读数不对：{gr}");
    }

    #[test]
    fn gain_recovers_after_loud_part_ends() {
        let mut limiter = Limiter::new(SR);
        for sample in sine(1.5, 220.0, 4800) {
            limiter.process(sample, sample);
        }
        // 一秒静音后包络应回到阈值以下，增益回到 1.0。
        for _ in 0..SR {
            limiter.process(0.0, 0.0);
        }
        let (l, _) = limiter.process(0.5, 0.5);
        assert!((l - 0.5).abs() < 1e-6, "释放后仍有残留压制：{l}");
    }

    #[test]
    fn stereo_is_linked() {
        let mut limiter = Limiter::new(SR);
        // 只让左声道过载：右声道必须按同样比例压，不能只压一边。
        let (l, r) = limiter.process(2.0, 0.5);
        assert!(l <= THRESHOLD + 1e-6);
        assert!((l / r - 4.0).abs() < 1e-5, "左右比例变了：l={l} r={r}");
    }

    #[test]
    fn junk_samples_do_not_wedge_the_limiter() {
        let mut limiter = Limiter::new(SR);
        limiter.process(f32::NAN, 1.0);
        limiter.process(f32::INFINITY, 0.0);
        for _ in 0..SR {
            limiter.process(0.0, 0.0);
        }
        let (l, _) = limiter.process(0.4, 0.4);
        assert!((l - 0.4).abs() < 1e-6, "坏采样把增益压死了：{l}");
    }
}
