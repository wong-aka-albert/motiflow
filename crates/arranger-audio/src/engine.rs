//! 实时引擎。
//!
//! 线程模型（整个项目的命脉，动这里之前先想清楚）：
//!
//! ```text
//!   UI 线程 ──── AtomicBool play/pause ───▶ 音频线程 (cpal 回调)
//!          ◀─── 播放头 / 电平 / 声部数 ────
//! ```
//!
//! - 播放头**由音频线程拥有**。UI 只读，绝不驱动。否则拖窗口 / 重绘就会卡音。
//! - 回调里不做分配、不加锁、不打印、不 panic。
//! - 具体调度逻辑在 [`crate::schedule`]，那里可以离线单测；这里只负责
//!   把 `Scheduler` 接到 cpal 上，并做采样格式转换。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use arranger_core::time::Tick;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};

use crate::schedule::Scheduler;
use crate::synth::PolySynth;

/// 一个已经定好绝对位置的音符。引擎只管播，不关心它来自哪条轨。
#[derive(Clone, Copy, Debug)]
pub struct Note {
    pub at: Tick,
    pub key: u8,
    pub velocity: u8,
    pub len: Tick,
}

#[derive(Debug)]
pub enum EngineError {
    NoOutputDevice,
    /// cpal 0.18 把各操作的错误统一成了一个 `Error`，靠 `ErrorKind` 区分
    Audio(cpal::Error),
    UnsupportedSampleFormat(cpal::SampleFormat),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoOutputDevice => write!(f, "找不到音频输出设备"),
            Self::Audio(e) => write!(f, "音频后端错误: {e}"),
            Self::UnsupportedSampleFormat(sf) => write!(f, "暂不支持的采样格式: {sf}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// 音频线程与 UI 线程之间唯一的共享面。
#[derive(Default)]
struct Shared {
    playing: AtomicBool,
    /// 播放头，单位 tick × 1000（原子只能存整数，避免浮点原子）
    pos_milli: AtomicU64,
    /// 最近一段的平均绝对幅度 × 1e6。既是电平表的数据源，
    /// 也是「链路到底有没有出声」的自检口。
    level_micros: AtomicU64,
    /// 当前活跃声部数（调试 / 电平表用）
    voices: AtomicU32,
    /// 调度游标，已触发到第几个音符（调试用，能一眼看出回绕是否漏音）
    next_idx: AtomicU32,
}

/// 音频回调的全部状态。只在音频线程里被触碰。
struct Renderer {
    synth: PolySynth,
    sched: Scheduler,
    shared: Arc<Shared>,
    frames_since_publish: u64,
    level_acc: f32,
    was_playing: bool,
}

impl Renderer {
    /// 产出一个采样，并推进一次调度。这是热路径，任何分配都会变成爆音。
    #[inline]
    fn next_sample(&mut self) -> f32 {
        let s = self.synth.next_sample();
        self.level_acc += s.abs();

        if self.shared.playing.load(Ordering::Relaxed) {
            // 停止→播放的瞬间回到循环起点，避免从半路开始
            if !self.was_playing {
                self.was_playing = true;
                self.sched.rewind();
            }
            // 分离借用：sched 与 synth 是不同字段，可以同时可变借用
            let Self { sched, synth, .. } = self;
            sched.advance(|n, hold| synth.note_on(n.key, n.velocity, hold));
        } else {
            self.was_playing = false;
        }

        self.frames_since_publish += 1;
        if self.frames_since_publish >= 64 {
            let frames = self.frames_since_publish as f32;
            self.shared
                .level_micros
                .store((self.level_acc / frames * 1e6) as u64, Ordering::Relaxed);
            self.shared
                .pos_milli
                .store((self.sched.tick_f64() * 1000.0) as u64, Ordering::Relaxed);
            self.shared
                .voices
                .store(self.synth.active_voices() as u32, Ordering::Relaxed);
            self.shared
                .next_idx
                .store(self.sched.cursor() as u32, Ordering::Relaxed);
            self.frames_since_publish = 0;
            self.level_acc = 0.0;
        }

        s
    }
}

pub struct Engine {
    _stream: cpal::Stream,
    shared: Arc<Shared>,
    sample_rate: u32,
}

impl Engine {
    /// 建流并启动输出（此时尚未播放，是静音运行的）。
    pub fn new(
        mut notes: Vec<Note>,
        bpm: f64,
        loop_range: (Tick, Tick),
    ) -> Result<Self, EngineError> {
        notes.sort_by_key(|n| n.at.0);
        let notes = Arc::new(notes);

        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or(EngineError::NoOutputDevice)?;
        let supported = device.default_output_config().map_err(EngineError::Audio)?;

        let sample_format = supported.sample_format();
        let config = supported.config();
        let sample_rate = config.sample_rate;
        let channels = config.channels as usize;

        let shared = Arc::new(Shared::default());

        let renderer = Renderer {
            synth: PolySynth::new(sample_rate as f32),
            sched: Scheduler::new(Arc::clone(&notes), bpm, sample_rate, loop_range),
            shared: Arc::clone(&shared),
            frames_since_publish: 0,
            level_acc: 0.0,
            was_playing: false,
        };

        let stream = match sample_format {
            cpal::SampleFormat::F32 => {
                Self::build_stream::<f32>(&device, config, renderer, channels)
            }
            cpal::SampleFormat::I16 => {
                Self::build_stream::<i16>(&device, config, renderer, channels)
            }
            cpal::SampleFormat::U16 => {
                Self::build_stream::<u16>(&device, config, renderer, channels)
            }
            other => return Err(EngineError::UnsupportedSampleFormat(other)),
        }
        .map_err(EngineError::Audio)?;

        stream.play().map_err(EngineError::Audio)?;

        Ok(Self {
            _stream: stream,
            shared,
            sample_rate,
        })
    }

    fn build_stream<T>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        mut renderer: Renderer,
        channels: usize,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: Sample + SizedSample + FromSample<f32>,
    {
        device.build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    // clamp 必须在转换之前：溢出的 f32 转整数会炸成反相尖刺
                    let v: T = T::from_sample(renderer.next_sample().clamp(-1.0, 1.0));
                    for sample in frame.iter_mut() {
                        *sample = v;
                    }
                }
            },
            |e| eprintln!("[audio] 流错误: {e}"),
            None,
        )
    }

    pub fn play(&self) {
        self.shared.playing.store(true, Ordering::Relaxed);
    }

    pub fn pause(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// 当前播放头。UI 每帧读一次即可。
    pub fn position(&self) -> Tick {
        Tick(self.shared.pos_milli.load(Ordering::Relaxed) as i64 / 1000)
    }

    /// 当前输出电平（平均绝对幅度，0.0..1.0）。用来画电平表，也用来判断链路是否出声。
    pub fn level(&self) -> f32 {
        self.shared.level_micros.load(Ordering::Relaxed) as f32 / 1e6
    }

    /// 调试用：当前活跃声部数。
    pub fn active_voices(&self) -> u32 {
        self.shared.voices.load(Ordering::Relaxed)
    }

    /// 调试用：调度游标（已触发到第几个音符）。
    pub fn cursor(&self) -> u32 {
        self.shared.next_idx.load(Ordering::Relaxed)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
}
