//! 演示曲目数据。UI 和 headless 共用。

use arranger_audio::Note;
use arranger_core::time::{PPQ, Tick, TimeSignature};

pub const BPM: f64 = 100.0;

pub struct Demo {
    pub notes: Vec<Note>,
    pub loop_range: (Tick, Tick),
    pub bars: i64,
    pub ts: TimeSignature,
}

/// Am - F - C - G，每和弦一小节。
pub fn build() -> Demo {
    let ts = TimeSignature::new(4, 4);
    let bar = ts.ticks_per_bar();

    let chords: [[u8; 3]; 4] = [
        [60, 64, 69], // Am
        [60, 65, 69], // F
        [60, 64, 67], // C
        [59, 62, 67], // G
    ];
    let roots: [u8; 4] = [45, 41, 48, 43]; // A2 F2 C3 G2

    let mut notes = Vec::new();
    for (i, (chord, root)) in chords.iter().zip(roots).enumerate() {
        let base = Tick(i as i64 * bar);

        // pad：整小节长音
        for &k in chord {
            notes.push(Note {
                at: base,
                key: k,
                velocity: 78,
                len: Tick(bar),
            });
        }

        // bass：每小节两个二分音，第二个轻一点
        notes.push(Note {
            at: base,
            key: root,
            velocity: 108,
            len: Tick(2 * PPQ),
        });
        notes.push(Note {
            at: base + Tick(2 * PPQ),
            key: root,
            velocity: 88,
            len: Tick(2 * PPQ),
        });
    }

    Demo {
        notes,
        loop_range: (Tick::ZERO, Tick(4 * bar)),
        bars: 4,
        ts,
    }
}
