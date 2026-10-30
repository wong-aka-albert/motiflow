//! 只用于验证宿主的最小 VST2 正弦波乐器。
#![allow(deprecated)]

#[macro_use]
extern crate vst;

use std::f32::consts::TAU;

use vst::buffer::AudioBuffer;
use vst::event::Event;
use vst::plugin::{HostCallback, Info, Plugin};

struct Sine {
    sample_rate: f32,
    phase: f32,
    active: bool,
}

impl Default for Sine {
    fn default() -> Self {
        Self {
            sample_rate: 48_000.0,
            phase: 0.0,
            active: false,
        }
    }
}

impl Plugin for Sine {
    fn new(_host: HostCallback) -> Self {
        Self::default()
    }

    fn get_info(&self) -> Info {
        Info {
            name: "Sine Test".to_owned(),
            vendor: "arranger spike".to_owned(),
            unique_id: 0x53494e45,
            inputs: 0,
            outputs: 2,
            ..Default::default()
        }
    }

    fn set_sample_rate(&mut self, rate: f32) {
        self.sample_rate = rate;
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let (_, mut outputs) = buffer.split();
        for output in &mut outputs {
            for sample in output.iter_mut() {
                *sample = if self.active {
                    let value = (self.phase * TAU).sin() * 0.2;
                    self.phase = (self.phase + 440.0 / self.sample_rate).fract();
                    value
                } else {
                    0.0
                };
            }
        }
    }

    fn process_events(&mut self, events: &vst::api::Events) {
        for event in events.events() {
            if let Event::Midi(midi) = event {
                match midi.data[0] & 0xF0 {
                    0x90 if midi.data[2] > 0 => self.active = true,
                    0x80 | 0x90 => self.active = false,
                    _ => {}
                }
            }
        }
    }
}

plugin_main!(Sine);
