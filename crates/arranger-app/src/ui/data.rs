//! UI 演示用的静态工程数据。对应 autodemo.html 第 32 步完成时的画面。

use eframe::egui::Color32;

use super::theme::{ACCENT, BLUE, GREEN, PURPLE};

#[derive(Clone, Copy, Debug)]
pub struct ClipNote {
    pub pitch: i32,
    pub beat: f32,
    pub len: f32,
    pub vel: u8,
}

#[derive(Clone, Debug)]
pub struct Clip {
    pub start_bar: usize,
    pub len_bars: usize,
    pub notes: Vec<ClipNote>,
}

impl Clip {
    pub fn beats(&self) -> f32 {
        self.len_bars as f32 * 4.0
    }
}

#[derive(Clone, Debug)]
pub struct Track {
    pub name: &'static str,
    pub instr: &'static str,
    pub color: Color32,
    pub vol: u8,
    pub pan: &'static str,
    pub clips: Vec<Clip>,
}

#[derive(Clone, Debug)]
pub struct Section {
    pub start_bar: usize,
    pub len_bars: usize,
    pub name: &'static str,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub bpm: u32,
    pub ts: &'static str,
    pub key: &'static str,
    pub sections: Vec<Section>,
    pub chords: Vec<&'static str>,
    pub tracks: Vec<Track>,
    pub bars: usize,
}

fn chord(beats: &[(f32, f32)], pitches: &[i32], vel: u8) -> Vec<ClipNote> {
    let mut out = Vec::new();
    for &(beat, len) in beats {
        for &pitch in pitches {
            out.push(ClipNote {
                pitch,
                beat,
                len,
                vel,
            });
        }
    }
    out
}

fn pad_clip() -> Clip {
    // 8 小节：Am7 | Fmaj7 | C | G | Am7 | Fmaj7 | C | G
    // 声部压低到 C2–C4，和设计稿里卷帘的可见音域一致。
    let voicings: [&[i32]; 8] = [
        &[45, 48, 52, 55, 60],
        &[41, 45, 48, 52],
        &[36, 40, 43],
        &[43, 47, 50],
        &[45, 48, 52, 55, 60],
        &[41, 45, 48, 52],
        &[36, 40, 43],
        &[43, 47, 50],
    ];
    let mut notes = Vec::new();
    for (bar, pitches) in voicings.iter().enumerate() {
        for &pitch in *pitches {
            notes.push(ClipNote {
                pitch,
                beat: bar as f32 * 4.0,
                len: 3.85,
                vel: 72,
            });
        }
    }
    Clip {
        start_bar: 0,
        len_bars: 8,
        notes,
    }
}

pub fn demo_project() -> Project {
    let drums = Clip {
        start_bar: 2,
        len_bars: 1,
        notes: {
            let mut n = Vec::new();
            for beat in [0.0, 2.0] {
                n.push(ClipNote {
                    pitch: 36,
                    beat,
                    len: 0.25,
                    vel: 112,
                });
            }
            for beat in [1.0, 3.0] {
                n.push(ClipNote {
                    pitch: 38,
                    beat,
                    len: 0.25,
                    vel: 96,
                });
            }
            for beat in [0.5, 1.5, 2.5, 3.5] {
                n.push(ClipNote {
                    pitch: 42,
                    beat,
                    len: 0.12,
                    vel: 64,
                });
            }
            n
        },
    };

    let bass = Clip {
        start_bar: 1,
        len_bars: 2,
        notes: vec![
            ClipNote {
                pitch: 41,
                beat: 0.0,
                len: 1.8,
                vel: 104,
            },
            ClipNote {
                pitch: 41,
                beat: 2.0,
                len: 1.8,
                vel: 84,
            },
            ClipNote {
                pitch: 48,
                beat: 4.0,
                len: 1.8,
                vel: 104,
            },
            ClipNote {
                pitch: 43,
                beat: 6.0,
                len: 1.8,
                vel: 84,
            },
        ],
    };

    let lead = Clip {
        start_bar: 4,
        len_bars: 2,
        notes: vec![
            ClipNote {
                pitch: 76,
                beat: 0.0,
                len: 0.9,
                vel: 104,
            },
            ClipNote {
                pitch: 74,
                beat: 1.0,
                len: 0.9,
                vel: 92,
            },
            ClipNote {
                pitch: 72,
                beat: 2.0,
                len: 1.8,
                vel: 100,
            },
            ClipNote {
                pitch: 69,
                beat: 4.0,
                len: 0.9,
                vel: 88,
            },
            ClipNote {
                pitch: 72,
                beat: 5.0,
                len: 0.9,
                vel: 94,
            },
            ClipNote {
                pitch: 76,
                beat: 6.0,
                len: 1.8,
                vel: 104,
            },
        ],
    };

    Project {
        bpm: 100,
        ts: "4/4",
        key: "A 小调",
        sections: vec![
            Section {
                start_bar: 0,
                len_bars: 2,
                name: "前奏",
            },
            Section {
                start_bar: 2,
                len_bars: 2,
                name: "主歌",
            },
            Section {
                start_bar: 4,
                len_bars: 2,
                name: "副歌",
            },
            Section {
                start_bar: 6,
                len_bars: 2,
                name: "尾奏",
            },
        ],
        chords: vec!["Am7", "Fmaj7", "C", "G"],
        tracks: vec![
            Track {
                name: "Drums",
                instr: "Acoustic Kit",
                color: ACCENT,
                vol: 78,
                pan: "C",
                clips: vec![drums],
            },
            Track {
                name: "Bass",
                instr: "Fingered Bass",
                color: BLUE,
                vol: 64,
                pan: "C",
                clips: vec![bass],
            },
            Track {
                name: "Pad",
                instr: "Warm Pad",
                color: PURPLE,
                vol: 52,
                pan: "C",
                clips: vec![pad_clip()],
            },
            Track {
                name: "Lead",
                instr: "Soft Lead",
                color: GREEN,
                vol: 70,
                pan: "C",
                clips: vec![lead],
            },
        ],
        bars: 8,
    }
}

pub struct BrowserGroup {
    pub name: &'static str,
    pub items: &'static [&'static str],
}

pub const BROWSER: &[BrowserGroup] = &[
    BrowserGroup {
        name: "鼓组",
        items: &["Acoustic Kit", "Electronic Kit"],
    },
    BrowserGroup {
        name: "贝斯",
        items: &["Fingered Bass", "Sub Bass"],
    },
    BrowserGroup {
        name: "键盘 / 铺底",
        items: &["Warm Pad", "Glass Pad"],
    },
    BrowserGroup {
        name: "合成器主音",
        items: &["Soft Lead", "Square Lead"],
    },
];
