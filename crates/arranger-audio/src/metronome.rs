//! 简单节拍器：按拍号在拍点生成短促的正弦 click。
//!
//! 不参与工程数据，不开线程，也不分配；由音频线程在渲染段里调用。

use arranger_core::time::{Tick, TimeSignature};

const CLICK_SEC: f32 = 0.035;
const ACCENT_FREQ: f32 = 1_500.0;
const NORMAL_FREQ: f32 = 1_000.0;

pub struct Metronome {
    sample_rate: f32,
    ticks_per_beat: f64,
    beats_per_bar: i64,
    next_beat: f64,
    click_left: u32,
    phase: f32,
    phase_inc: f32,
    env: f32,
    env_decay: f32,
    /// 总音量（0..=1，设置面板里调）。
    gain: f32,
}

impl Metronome {
    pub fn new(sample_rate: u32, ts: TimeSignature, start: Tick) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        let ticks_per_beat = ts.ticks_per_beat().max(1) as f64;
        let mut metronome = Self {
            sample_rate: sr,
            ticks_per_beat,
            beats_per_bar: ts.numerator.max(1) as i64,
            next_beat: 0.0,
            click_left: 0,
            phase: 0.0,
            phase_inc: 0.0,
            env: 0.0,
            env_decay: (-1.0 / (CLICK_SEC * sr * 0.25)).exp(),
            gain: 0.5,
        };
        metronome.reset(start);
        metronome
    }

    /// 节拍器音量（0..=1）。只改一个字段，音频线程随时可以调。
    pub fn set_gain(&mut self, gain: f32) {
        self.gain = gain.clamp(0.0, 1.0);
    }

    /// 换拍号：改「一拍多少 tick」和「一小节几拍」，然后从 `at` 重新对齐拍点。
    ///
    /// 只改字段、不分配内存，可以在音频线程的块边界直接调用。
    pub fn set_signature(&mut self, ts: TimeSignature, at: Tick) {
        self.ticks_per_beat = ts.ticks_per_beat().max(1) as f64;
        self.beats_per_bar = ts.numerator.max(1) as i64;
        self.reset(at);
    }

    /// 定位后同步到下一个拍点，避免跨段时漏拍/补拍。
    pub fn reset(&mut self, at: Tick) {
        self.click_left = 0;
        self.env = 0.0;
        self.sync(at.0 as f64);
    }

    fn sync(&mut self, at_tick: f64) {
        let beat = self.ticks_per_beat;
        self.next_beat = (at_tick / beat).ceil() * beat;
        if self.next_beat < at_tick {
            self.next_beat = at_tick;
        }
    }

    /// 在 `[start_tick, start_tick + frames*tps)` 内生成 click，并叠加到立体声。
    pub fn render(
        &mut self,
        start_tick: f64,
        frames: usize,
        ticks_per_sample: f64,
        enabled: bool,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        if !enabled || frames == 0 {
            self.click_left = 0;
            return;
        }
        if self.next_beat < start_tick - 1e-9 {
            self.sync(start_tick);
        }
        let end_tick = start_tick + frames as f64 * ticks_per_sample;
        for i in 0..frames {
            let tick = start_tick + i as f64 * ticks_per_sample;
            while self.next_beat <= tick + 1e-9 && self.next_beat < end_tick - 1e-9 {
                self.trigger(self.next_beat);
                self.next_beat += self.ticks_per_beat;
            }
            if self.click_left == 0 {
                continue;
            }
            let sample = (self.phase * std::f32::consts::TAU).sin() * self.env * self.gain;
            out_l[i] += sample;
            out_r[i] += sample;
            self.phase += self.phase_inc;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            self.env *= self.env_decay;
            self.click_left -= 1;
        }
    }

    fn trigger(&mut self, at_tick: f64) {
        let beat_index = (at_tick / self.ticks_per_beat).round() as i64;
        let accent = beat_index.rem_euclid(self.beats_per_bar) == 0;
        self.click_left = (CLICK_SEC * self.sample_rate) as u32;
        self.phase = 0.0;
        self.phase_inc = if accent {
            ACCENT_FREQ / self.sample_rate
        } else {
            NORMAL_FREQ / self.sample_rate
        };
        self.env = if accent { 0.32 } else { 0.16 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 音量是**线性乘**：0 = 完全静音，1 = 比 0.5 响一倍。设置面板就靠它。
    #[test]
    fn gain_scales_the_click() {
        let peak = |gain: f32| {
            let mut metronome = Metronome::new(48_000, TimeSignature::new(4, 4), Tick::ZERO);
            metronome.set_gain(gain);
            let mut left = vec![0.0f32; 4800];
            let mut right = vec![0.0f32; 4800];
            metronome.render(0.0, 4800, 1.0, true, &mut left, &mut right);
            left.iter().fold(0.0f32, |acc, s| acc.max(s.abs()))
        };
        assert_eq!(peak(0.0), 0.0, "音量 0 就该完全没声");
        let half = peak(0.5);
        let full = peak(1.0);
        assert!(half > 0.0, "0.5 得听得见");
        assert!(
            (full / half - 2.0).abs() < 0.05,
            "音量是线性的：{full} 应该是 {half} 的两倍"
        );
    }

    #[test]
    fn click_starts_on_first_beat() {
        let mut metronome = Metronome::new(48_000, TimeSignature::new(4, 4), Tick::ZERO);
        let mut left = vec![0.0f32; 512];
        let mut right = vec![0.0f32; 512];
        // 120 BPM：每拍 0.04 tick/sample，512 frame 还在第一拍内。
        metronome.render(0.0, 512, 0.04, true, &mut left, &mut right);
        assert!(left.iter().any(|sample| sample.abs() > 0.01));
        assert!(right.iter().any(|sample| sample.abs() > 0.01));
    }

    #[test]
    fn signature_change_moves_the_beat_grid() {
        let mut left = vec![0.0f32; 64];
        let mut right = vec![0.0f32; 64];
        // 4/4 的下一拍在 960；从 479 起渲染这一段不会有 click。
        let mut four = Metronome::new(48_000, TimeSignature::new(4, 4), Tick::ZERO);
        four.render(479.0, 64, 0.04, true, &mut left, &mut right);
        assert!(left.iter().all(|sample| *sample == 0.0));

        // 换成 6/8：一拍 480 tick，同一段正好跨过拍点。
        left.fill(0.0);
        right.fill(0.0);
        let mut six = Metronome::new(48_000, TimeSignature::new(4, 4), Tick::ZERO);
        six.set_signature(TimeSignature::new(6, 8), Tick::ZERO);
        six.render(479.0, 64, 0.04, true, &mut left, &mut right);
        assert!(
            left.iter().any(|sample| sample.abs() > 0.01),
            "6/8 的 480 tick 拍点没有 click"
        );
    }

    #[test]
    fn disabled_metronome_is_silent() {
        let mut metronome = Metronome::new(48_000, TimeSignature::new(4, 4), Tick::ZERO);
        let mut left = vec![0.0f32; 512];
        let mut right = vec![0.0f32; 512];
        metronome.render(0.0, 512, 0.04, false, &mut left, &mut right);
        assert!(left.iter().all(|sample| *sample == 0.0));
        assert!(right.iter().all(|sample| *sample == 0.0));
    }
}
