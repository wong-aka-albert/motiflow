//! 简单节拍器：按拍号在拍点生成短促的正弦 click。
//!
//! 不参与工程数据，不开线程，也不分配；由音频线程在渲染段里调用。

use std::sync::Arc;

use motiflow_core::time::{MeterMap, Tick, TimeSignature};

use crate::timeline::SegmentTime;

const CLICK_SEC: f32 = 0.035;
const ACCENT_FREQ: f32 = 1_500.0;
const NORMAL_FREQ: f32 = 1_000.0;

pub struct Metronome {
    sample_rate: f32,
    meter: Arc<MeterMap>,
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
        Self::with_map(sample_rate, Arc::new(MeterMap::constant(ts)), start)
    }

    /// 用完整拍号表建节拍器。Arc 在控制线程预分配；回调里只换引用，不建表。
    pub fn with_map(sample_rate: u32, meter: Arc<MeterMap>, start: Tick) -> Self {
        let sr = sample_rate.max(8_000) as f32;
        let mut metronome = Self {
            sample_rate: sr,
            meter,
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

    /// 常量拍号兼容入口。音频回调应改用 [`Self::replace_meter_map`] 并接住旧表，
    /// 否则最后一个 Arc 引用可能直接在实时线程释放。
    pub fn set_signature(&mut self, ts: TimeSignature, at: Tick) {
        drop(self.replace_meter_map(Arc::new(MeterMap::constant(ts)), at));
    }

    /// 换成完整拍号表并重新对齐，返回旧表给调用方在非实时线程释放。
    /// 本函数不分配、不克隆表，也不 drop 旧引用。
    pub fn replace_meter_map(&mut self, meter: Arc<MeterMap>, at: Tick) -> Arc<MeterMap> {
        let old = std::mem::replace(&mut self.meter, meter);
        self.reset(at);
        old
    }

    #[cfg(test)]
    pub(crate) fn meter_map(&self) -> &Arc<MeterMap> {
        &self.meter
    }

    /// 定位后同步到下一个拍点，避免跨段时漏拍/补拍。
    pub fn reset(&mut self, at: Tick) {
        self.click_left = 0;
        self.env = 0.0;
        self.sync(at.0.max(0) as f64);
    }

    fn sync(&mut self, at_tick: f64) {
        // 用 floor 找当前拍，不能 round：落在拍中间时 round 到拍点会把下一拍
        // 错算成当前位置，造成 seek 后立即多敲一次。
        let whole_tick = at_tick.floor().max(0.0) as i64;
        let position = self.meter.position(Tick(whole_tick));
        let beat = self.meter.ts_at(Tick(whole_tick)).ticks_per_beat().max(1) as f64;
        let mut next = whole_tick as f64
            + if position.tick == 0 {
                0.0
            } else {
                beat - position.tick as f64
            };
        if next < at_tick - 1e-9 {
            next += beat;
        }
        self.next_beat = self.limit_to_next_change(next, at_tick);
    }

    /// 拍号变化点本身就是新小节线；若旧段的下一拍会跨过它，先在变化点敲重音。
    fn limit_to_next_change(&self, mut next: f64, after: f64) -> f64 {
        for (start, _) in self.meter.points() {
            let start = start.0 as f64;
            if start > after + 1e-9 {
                if start < next {
                    next = start;
                }
                break;
            }
        }
        next
    }

    fn advance_beat(&mut self) {
        let at = self.next_beat;
        let tick = Tick(at.round().max(0.0) as i64);
        let beat = self.meter.ts_at(tick).ticks_per_beat().max(1) as f64;
        self.next_beat = self.limit_to_next_change(at + beat, at);
    }

    /// 在一段内生成 click，并叠加到立体声。
    ///
    /// 拍点的位置按速度表**积分**换算成段内帧号（[`SegmentTime`]），不再拿
    /// 瞬时 tick/样本乘帧数：块里若有速度点，线性外推会让拍点偏出几到十几 tick。
    pub(crate) fn render(
        &mut self,
        time: &SegmentTime,
        enabled: bool,
        out_l: &mut [f32],
        out_r: &mut [f32],
    ) {
        let frames = (time.frames() as usize).min(out_l.len()).min(out_r.len());
        if !enabled || frames == 0 {
            self.click_left = 0;
            return;
        }
        if self.next_beat < time.start_tick() - 1e-9 {
            self.sync(time.start_tick());
        }
        let mut next_offset = self.next_offset(time);
        for i in 0..frames {
            if next_offset == Some(i as u32) {
                self.trigger(self.next_beat);
                self.advance_beat();
                next_offset = self.next_offset(time);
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

    /// 下一拍落在段内第几帧；这一块没有拍点就返回 `None`。
    ///
    /// 极限速度下拍点可能比一帧还密：最多补跳 8 拍，避免病态速度表把音频线程
    /// 卡在这一个函数里。
    fn next_offset(&mut self, time: &SegmentTime) -> Option<u32> {
        for _ in 0..8 {
            let frame = time.frame_of(self.next_beat);
            if frame >= f64::from(time.frames()) {
                return None;
            }
            if frame < 0.0 {
                // 迟到的拍点（段首已经过了它）：跳过，不在块首补敲。
                self.advance_beat();
                continue;
            }
            return Some(frame.round() as u32);
        }
        None
    }

    fn trigger(&mut self, at_tick: f64) {
        let position = self.meter.position(Tick(at_tick.round().max(0.0) as i64));
        let accent = position.beat == 0 && position.tick == 0;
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
    use motiflow_core::time::{Curve, MeterMap, TempoMap};
    use std::sync::Arc;

    /// 120 BPM 常量速度表：和旧测试里的 `ticks_per_sample = 0.04` 等价。
    fn steady() -> Arc<TempoMap> {
        Arc::new(TempoMap::constant(120.0))
    }

    fn span(start_tick: f64, frames: u32) -> SegmentTime {
        SegmentTime::new(start_tick, frames, 48_000, steady())
    }

    /// 音量是**线性乘**：0 = 完全静音，1 = 比 0.5 响一倍。设置面板就靠它。
    #[test]
    fn gain_scales_the_click() {
        let peak = |gain: f32| {
            let mut metronome = Metronome::new(48_000, TimeSignature::new(4, 4), Tick::ZERO);
            metronome.set_gain(gain);
            let mut left = vec![0.0f32; 4800];
            let mut right = vec![0.0f32; 4800];
            metronome.render(&span(0.0, 4800), true, &mut left, &mut right);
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
        metronome.render(&span(0.0, 512), true, &mut left, &mut right);
        assert!(left.iter().any(|sample| sample.abs() > 0.01));
        assert!(right.iter().any(|sample| sample.abs() > 0.01));
    }

    #[test]
    fn signature_change_moves_the_beat_grid() {
        let mut left = vec![0.0f32; 64];
        let mut right = vec![0.0f32; 64];
        // 4/4 的下一拍在 960；从 479 起渲染这一段不会有 click。
        let mut four = Metronome::new(48_000, TimeSignature::new(4, 4), Tick::ZERO);
        four.render(&span(479.0, 64), true, &mut left, &mut right);
        assert!(left.iter().all(|sample| *sample == 0.0));

        // 换成 6/8：一拍 480 tick，同一段正好跨过拍点。
        left.fill(0.0);
        right.fill(0.0);
        let mut six = Metronome::new(48_000, TimeSignature::new(4, 4), Tick::ZERO);
        six.set_signature(TimeSignature::new(6, 8), Tick::ZERO);
        six.render(&span(479.0, 64), true, &mut left, &mut right);
        assert!(
            left.iter().any(|sample| sample.abs() > 0.01),
            "6/8 的 480 tick 拍点没有 click"
        );
    }

    fn changing_meter() -> MeterMap {
        let mut map = MeterMap::constant(TimeSignature::new(4, 4));
        map.insert(Tick(4 * 3_840), TimeSignature::new(6, 8));
        map
    }

    fn click_level(samples: &[f32], tick: i64) -> f32 {
        // 120 BPM 下每 frame 0.04 tick；click 的首个采样是 sin(0) = 0，取下一个。
        let frame = (tick as f64 / 0.04).round() as usize;
        samples[frame + 1].abs()
    }

    #[test]
    fn meter_map_controls_beat_spacing_and_bar_accents() {
        let map = changing_meter();
        let mut metronome = Metronome::with_map(48_000, Arc::new(map), Tick::ZERO);
        metronome.set_gain(0.5);
        let frames = 470_000;
        let mut left = vec![0.0; frames];
        let mut right = vec![0.0; frames];
        metronome.render(&span(0.0, frames as u32), true, &mut left, &mut right);

        for tick in [0, 3_840, 7_680, 11_520, 15_360, 18_240] {
            assert!(
                click_level(&left, tick) > 0.02,
                "tick {tick} 应是所在小节的重音"
            );
        }
        for tick in [
            960, 1_920, 2_880, 14_400, 15_840, 16_320, 16_800, 17_280, 17_760,
        ] {
            let level = click_level(&left, tick);
            assert!(
                (0.005..0.02).contains(&level),
                "tick {tick} 应是 6/8 或 4/4 的弱拍，level={level}"
            );
        }
    }

    #[test]
    fn reset_uses_the_beat_grid_at_the_target_tick() {
        let mut metronome = Metronome::with_map(48_000, Arc::new(changing_meter()), Tick::ZERO);
        metronome.reset(Tick(15_841));
        assert_eq!(metronome.next_beat, 16_320.0, "seek 不能沿用 4/4 拍点");
        metronome.reset(Tick(15_360));
        assert_eq!(metronome.next_beat, 15_360.0, "变化点本身就是新小节重音");
        metronome.trigger(metronome.next_beat);
        assert!(metronome.env > 0.3, "6/8 新小节不能用全局取模算重音");
    }

    /// 块从 tick 950 起、955 处 120→240 BPM，下一个拍点是 960。
    /// 积分：187.5 帧；旧写法按块首速率（0.04 tick/帧）线性外推是 250 帧。
    #[test]
    fn beat_inside_a_tempo_step_uses_integration_not_the_instant_rate() {
        let mut map = TempoMap::constant(120.0);
        assert!(map.set_points(&[
            (Tick::ZERO, 120.0, Curve::Step),
            (Tick(955), 240.0, Curve::Step),
        ]));
        let tempo = Arc::new(map);
        let mut metronome = Metronome::with_map(
            48_000,
            Arc::new(MeterMap::constant(TimeSignature::new(4, 4))),
            Tick(950),
        );
        metronome.set_gain(0.5);
        let time = SegmentTime::new(950.0, 512, 48_000, Arc::clone(&tempo));
        let mut left = vec![0.0f32; 512];
        let mut right = vec![0.0f32; 512];
        metronome.render(&time, true, &mut left, &mut right);

        let expected = (tempo.tick_to_sec(Tick(960)) - tempo.tick_to_sec(Tick(950))) * 48_000.0;
        let onset = left
            .iter()
            .position(|sample| sample.abs() > 1e-4)
            .expect("960 拍点没有 click") as f64;
        assert!(
            (onset - expected).abs() <= 2.0,
            "拍点应在 {expected:.1} 帧，实际 {onset}"
        );
        assert!(
            (onset - 250.0).abs() > 30.0,
            "线性外推会放在 250 帧，必须能区分出来（实际 {onset}）"
        );
    }

    #[test]
    fn disabled_metronome_is_silent() {
        let mut metronome = Metronome::new(48_000, TimeSignature::new(4, 4), Tick::ZERO);
        let mut left = vec![0.0f32; 512];
        let mut right = vec![0.0f32; 512];
        metronome.render(&span(0.0, 512), false, &mut left, &mut right);
        assert!(left.iter().all(|sample| *sample == 0.0));
        assert!(right.iter().all(|sample| *sample == 0.0));
    }
}
