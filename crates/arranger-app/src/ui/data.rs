//! UI 演示用的静态工程数据。对应 autodemo.html 第 32 步完成时的画面。
//!
//! 绘制仍使用这里的轻量数据结构；要发声时用 [`to_core_project`] 转成
//! `arranger-core` 工程，避免 UI 绘制和音频调度共用一套容易漂移的字段。

use std::path::PathBuf;

use arranger_core::project as core;
use arranger_core::time::{PPQ, Tick, TimeSignature};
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
    /// 线性增益补偿；正常音色保持 1.0。
    pub gain: f32,
    pub pan: &'static str,
    pub muted: bool,
    pub solo: bool,
    /// 录音准备。MVP 同时只允许一轨 armed。
    pub armed: bool,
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
                gain: 1.0,
                pan: "C",
                muted: false,
                solo: false,
                armed: false,
                clips: vec![drums],
            },
            Track {
                name: "Bass",
                instr: "Fingered Bass",
                color: BLUE,
                vol: 64,
                gain: 1.0,
                pan: "C",
                muted: false,
                solo: false,
                armed: true,
                clips: vec![bass],
            },
            Track {
                name: "Pad",
                instr: "Warm Pad",
                color: PURPLE,
                vol: 52,
                gain: 1.0,
                pan: "C",
                muted: false,
                solo: false,
                armed: false,
                clips: vec![pad_clip()],
            },
            Track {
                name: "Lead",
                instr: "Soft Lead",
                color: GREEN,
                vol: 70,
                gain: 1.0,
                pan: "C",
                muted: false,
                solo: false,
                armed: false,
                clips: vec![lead],
            },
        ],
        bars: 8,
    }
}

/// 把 UI 演示工程转成可交给音频引擎的 core 工程。
///
/// - 音高/力度/位置全部转成 MIDI/tick；
/// - Pad 轨可以指定一个 SFZ（默认由 App 传入 `assets/pads/warm_pad/`），
///   其余轨先用内置合成器；
/// - `sfz_path = None` 时所有轨都用内置音源，保证没有音色库也能跑。
pub fn to_core_project(project: &Project, sfz_path: Option<PathBuf>) -> core::Project {
    let ts = parse_time_signature(project.ts);
    let bar = ts.ticks_per_bar();
    let bars = project.bars.max(1) as i64;
    let mut out = core::Project::new(project.bpm as f64, ts, bars);
    out.length = Tick(bars * bar);
    out.loop_range = Some((Tick::ZERO, out.length));

    for (track_index, track) in project.tracks.iter().enumerate() {
        let instrument = if track.name == "Pad" {
            match &sfz_path {
                Some(path) => core::Instrument::Sfizz {
                    sfz_path: path.clone(),
                },
                None => core::Instrument::Internal,
            }
        } else {
            core::Instrument::Internal
        };

        let mut core_track = core::Track::new(
            core::TrackId((track_index + 1) as u64),
            track.name,
            instrument,
        );
        core_track.color = color_u32(track.color);
        core_track.volume = (track.vol as f32 / 100.0).clamp(0.0, 1.0);
        core_track.gain = track.gain.max(0.0);
        core_track.pan = match track.pan {
            "L" => -0.65,
            "R" => 0.65,
            _ => 0.0,
        };
        core_track.muted = track.muted;
        core_track.solo = track.solo;
        core_track.armed = track.armed;

        for (clip_index, clip) in track.clips.iter().enumerate() {
            let mut core_clip = core::Clip::new(
                core::ClipId((track_index * 100 + clip_index + 1) as u64),
                format!("{} {}", track.name, clip_index + 1),
                Tick(clip.start_bar as i64 * bar),
                Tick(clip.len_bars as i64 * bar),
            );
            for note in &clip.notes {
                core_clip.notes.push(core::Note {
                    at: beats_to_ticks(note.beat),
                    key: note.pitch.clamp(0, 127) as u8,
                    velocity: note.vel.clamp(1, 127),
                    length: beats_to_ticks(note.len).max(Tick(1)),
                });
            }
            core_track.clips.push(core_clip);
        }
        out.tracks.push(core_track);
    }

    out.sections = project
        .sections
        .iter()
        .map(|section| core::Section {
            start: Tick(section.start_bar as i64 * bar),
            length: Tick(section.len_bars as i64 * bar),
            name: section.name.to_owned(),
        })
        .collect();
    out.chords = project
        .chords
        .iter()
        .enumerate()
        .map(|(index, symbol)| core::Chord {
            at: Tick(index as i64 * bar),
            length: Tick(bar),
            symbol: (*symbol).to_owned(),
        })
        .collect();
    out
}

fn parse_time_signature(text: &str) -> TimeSignature {
    let (numerator, denominator) = text.split_once('/').unwrap_or(("4", "4"));
    TimeSignature::new(
        numerator.trim().parse().unwrap_or(4),
        denominator.trim().parse().unwrap_or(4),
    )
}

fn beats_to_ticks(beats: f32) -> Tick {
    Tick((beats.max(0.0) as f64 * PPQ as f64).round() as i64)
}

fn color_u32(color: Color32) -> u32 {
    let [r, g, b, _] = color.to_array();
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_project_keeps_tracks_bars_and_notes() {
        let project = demo_project();
        let core = to_core_project(&project, None);
        assert_eq!(core.tracks.len(), 4);
        assert_eq!(core.length, Tick(8 * 4 * PPQ));
        assert_eq!(core.tracks[0].name, "Drums");
        assert!(matches!(
            core.tracks[0].instrument,
            core::Instrument::Internal
        ));
        assert!(!core.tracks[0].clips[0].notes.is_empty());
        assert_eq!(core.tracks[0].clips[0].start, Tick(2 * 4 * PPQ));
        assert_eq!(core.sections.len(), 4);
        assert_eq!(core.chords.len(), 4);
    }

    #[test]
    fn core_project_copies_mute_and_solo() {
        let mut project = demo_project();
        project.tracks[2].muted = true;
        project.tracks[1].solo = true;
        let core = to_core_project(&project, None);
        assert!(core.tracks[2].muted);
        assert!(core.tracks[1].solo);
        assert!(!core.tracks[0].muted);
        assert!((core.tracks[2].gain - 1.0).abs() < 1e-6);
    }

    /// 逐轨离线渲染，确认 UI 里每一层真的能出声。
    ///
    /// 这个测试同时覆盖默认 SFZ 路径解析：测试进程的 cwd 是 crate 目录，
    /// 如果只写相对 workspace 根的路径，Pad 会变 Offline（之前就踩过）。
    #[test]
    fn ui_demo_tracks_each_make_sound() {
        let sfz = crate::demo::default_pad_sfz_path();
        let has_sfz = sfz.is_file();
        let project = demo_project();
        let core = to_core_project(&project, Some(sfz));
        for track in &core.tracks {
            let mut solo = core.clone();
            solo.tracks = vec![track.clone()];
            let out = arranger_audio::Engine::render_offline(&solo, 48_000, 12.0).unwrap();
            let offline = matches!(
                out.statuses[0].source,
                arranger_audio::SourceStatus::Offline { .. }
            );

            if track.name == "Pad" && !has_sfz {
                assert!(offline, "SFZ 文件缺失时 Pad 应降级为 Offline");
                continue;
            }
            assert!(
                !offline,
                "{} 音色离线: {:?}",
                track.name, out.statuses[0].source
            );
            assert!(
                out.peak > 1e-4,
                "{} 层离线渲染没有声音，peak={}",
                track.name,
                out.peak
            );
            if track.name == "Pad" {
                assert!(out.peak > 0.08, "Pad 电平仍太小，peak={}", out.peak);
                assert!(out.rms > 0.014, "Pad 的实际响度仍太小，rms={}", out.rms);
            }
        }

        let full = arranger_audio::Engine::render_offline(&core, 48_000, 12.0).unwrap();
        assert!(full.peak < 0.99, "UI 四轨混音削顶，peak={}", full.peak);
    }
}
