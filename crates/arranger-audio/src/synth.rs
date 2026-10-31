//! 极简复音合成器。
//!
//! 目的不是好听，是让音频链路能立刻跑起来并验证「位置准不准」。
//! 关键约束：`note_on` / `next_sample` 全程零分配、零加锁、不 panic——
//! 它们直接运行在 cpal 的实时回调里。

const MAX_VOICES: usize = 48;

/// ADSR 用固定的短包络：起音快、有衰减、松键不回抽。
const ATTACK_SEC: f32 = 0.004;
const DECAY_SEC: f32 = 0.14;
const SUSTAIN_LEVEL: f32 = 0.62;
const RELEASE_SEC: f32 = 0.22;

#[derive(Copy, Clone, PartialEq, Eq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

struct Voice {
    note: u8,
    phase: f32,
    /// 每样本相位增量（归一化频率）
    inc: f32,
    level: f32,
    /// 力度决定的包络峰值
    base_vel: f32,
    stage: Stage,
    /// 距离进入 Release 还剩多少样本（模拟音符时长）
    hold_left: u32,
}

impl Voice {
    const fn silent() -> Self {
        Self {
            note: 0,
            phase: 0.0,
            inc: 0.0,
            level: 0.0,
            base_vel: 1.0,
            stage: Stage::Idle,
            hold_left: 0,
        }
    }

    #[inline]
    fn is_free(&self) -> bool {
        matches!(self.stage, Stage::Idle)
    }

    /// PolyBLEP 锯齿：比裸 `2*phase-1` 少一大截高频混叠，代码只多几行。
    #[inline]
    fn wave(&self) -> f32 {
        let t = self.phase;
        let dt = self.inc;
        let mut v = 2.0 * t - 1.0;
        if t < dt {
            let x = t / dt;
            v -= x + x - x * x - 1.0;
        } else if t > 1.0 - dt {
            let x = (t - 1.0) / dt;
            v -= x * x + x + x + 1.0;
        }
        v
    }
}

pub struct PolySynth {
    voices: [Voice; MAX_VOICES],
    sample_rate: f32,
    atk_inc: f32,
    dec_inc: f32,
    rel_inc: f32,
    /// 一级低通，削掉锯齿最扎耳朵的谐波
    lp_state: f32,
    lp_coef: f32,
    master: f32,
}

impl PolySynth {
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        // 一级低通的系数：1 - e^(-2π fc / fs)，fc 固定 3.2 kHz
        let fc = 3_200.0_f32.min(sr * 0.45);
        Self {
            voices: [const { Voice::silent() }; MAX_VOICES],
            sample_rate: sr,
            atk_inc: 1.0 / (ATTACK_SEC * sr).max(1.0),
            dec_inc: (1.0 - SUSTAIN_LEVEL) / (DECAY_SEC * sr).max(1.0),
            rel_inc: SUSTAIN_LEVEL.max(0.05) / (RELEASE_SEC * sr).max(1.0),
            lp_state: 0.0,
            lp_coef: 1.0 - (-std::f32::consts::TAU * fc / sr).exp(),
            master: 0.22,
        }
    }

    /// 触发一个音符。`hold_samples` 之后自动进入释放段，所以不需要 note-off 事件。
    pub fn note_on(&mut self, note: u8, velocity: u8, hold_samples: u32) {
        let idx = match self.voices.iter().position(Voice::is_free) {
            Some(i) => i,
            // 声部满了就抢最弱的那个，绝不等待、绝不过载
            None => {
                let mut weakest = 0;
                let mut min = f32::MAX;
                for (i, v) in self.voices.iter().enumerate() {
                    if v.level < min {
                        min = v.level;
                        weakest = i;
                    }
                }
                weakest
            }
        };

        let freq = 440.0 * 2.0_f32.powf((note as f32 - 69.0) / 12.0);
        // 限幅到奈奎斯特以下，避免 inc >= 0.5 时 PolyBLEP 公式失去意义
        let inc = (freq / self.sample_rate).clamp(1e-6, 0.45);

        let v = &mut self.voices[idx];
        v.note = note;
        v.phase = 0.0;
        v.inc = inc;
        v.level = 0.0;
        v.stage = Stage::Attack;
        v.hold_left = hold_samples;
        // 力度进包络峰值：0.25~1.0，弱的音符不至于听不见
        v.base_vel = 0.25 + 0.75 * (velocity as f32 / 127.0);
    }

    /// 显式松开一个音符。传 `hold_samples = u32::MAX` 的 `note_on` 用它结尾，
    /// 与 sfizz 的 note-off 事件语义保持一致。
    pub fn note_off(&mut self, note: u8) {
        for v in self.voices.iter_mut() {
            if v.note == note && !v.is_free() {
                v.stage = Stage::Release;
            }
        }
    }

    /// 所有声部立即静音。停止/定位/循环回绕时调用。
    pub fn all_sound_off(&mut self) {
        for v in self.voices.iter_mut() {
            *v = Voice::silent();
        }
        self.lp_state = 0.0;
    }

    /// 生成一个采样。所有通道共用（单声道进调音台之前）。
    #[inline]
    pub fn next_sample(&mut self) -> f32 {
        let mut sum = 0.0;
        for v in self.voices.iter_mut() {
            if v.stage == Stage::Idle {
                continue;
            }
            v.phase += v.inc;
            if v.phase >= 1.0 {
                v.phase -= 1.0;
            }

            match v.stage {
                Stage::Attack => {
                    v.level += self.atk_inc;
                    if v.level >= 1.0 {
                        v.level = 1.0;
                        v.stage = Stage::Decay;
                    }
                }
                Stage::Decay => {
                    v.level -= self.dec_inc;
                    if v.level <= SUSTAIN_LEVEL {
                        v.level = SUSTAIN_LEVEL;
                        v.stage = Stage::Sustain;
                    }
                }
                Stage::Sustain => {
                    if v.hold_left == 0 {
                        v.stage = Stage::Release;
                    } else {
                        v.hold_left -= 1;
                    }
                }
                Stage::Release => {
                    v.level -= self.rel_inc;
                    if v.level <= 0.0 {
                        v.level = 0.0;
                        v.stage = Stage::Idle;
                        continue;
                    }
                }
                Stage::Idle => {}
            }

            sum += v.wave() * v.level * v.base_vel;
        }

        self.lp_state += (sum - self.lp_state) * self.lp_coef;
        // 软限幅：和声叠起来也不会数字削顶
        (self.lp_state * self.master).tanh()
    }

    /// 批量生成单声道采样。输出长度必须由调音台预先分配好。
    #[inline]
    pub fn render(&mut self, out: &mut [f32]) {
        for sample in out {
            *sample = self.next_sample();
        }
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| !v.is_free()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sustained_note_keeps_sounding() {
        let mut s = PolySynth::new(48000.0);
        // 1 秒的音符
        s.note_on(69, 100, 48000);

        // 跳过 attack / decay（约 150ms）
        for _ in 0..7200 {
            s.next_sample();
        }

        // 之后 100ms 内的平均幅度必须还是个像样的值
        let mut acc = 0.0f32;
        for _ in 0..4800 {
            acc += s.next_sample().abs();
        }
        let avg = acc / 4800.0;
        assert!(avg > 0.02, "150ms 后电平只剩 {avg}，音符没撑住");
    }

    #[test]
    fn silence_after_release() {
        let mut s = PolySynth::new(48000.0);
        s.note_on(69, 100, 480); // 10ms 的短音
        // 10ms 音符 + 220ms 释放，多给一倍余量
        for _ in 0..48_000 {
            s.next_sample();
        }
        assert_eq!(s.active_voices(), 0, "包络结束后声部没回收");
    }

    #[test]
    fn explicit_note_off_releases_held_note() {
        let mut s = PolySynth::new(48000.0);
        s.note_on(69, 100, u32::MAX);
        for _ in 0..4800 {
            s.next_sample();
        }
        assert!(s.active_voices() > 0);
        s.note_off(69);
        for _ in 0..24_000 {
            s.next_sample();
        }
        assert_eq!(s.active_voices(), 0, "显式 note-off 后声部没回收");
    }

    #[test]
    fn all_sound_off_clears_voices_and_filter() {
        let mut s = PolySynth::new(48000.0);
        s.note_on(60, 100, u32::MAX);
        s.note_on(64, 100, u32::MAX);
        for _ in 0..1000 {
            s.next_sample();
        }
        s.all_sound_off();
        assert_eq!(s.active_voices(), 0);
        for _ in 0..100 {
            assert_eq!(s.next_sample(), 0.0);
        }
    }
}
