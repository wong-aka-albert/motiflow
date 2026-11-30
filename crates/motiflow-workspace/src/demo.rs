//! headless 演示工程。
//!
//! 这里只构造 `motiflow-core` 的工程数据，不接触音频线程。真实音色由
//! `motiflow-audio` 按每轨 `Instrument` 加载；headless 用 Headroom，
//! UI 的 pad 用仓库内 `assets/pads/warm_pad/`。音色缺失时轨道离线
//! （`Instrument::Unloaded`），不会退回任何内置音源。

use std::path::{Path, PathBuf};

use motiflow_core::project::{Clip, ClipId, Instrument, Note, Project, Track, TrackId};
use motiflow_core::time::{PPQ, Tick, TimeSignature};

pub const BPM: f64 = 100.0;
pub const BARS: i64 = 8;

const DEFAULT_SFZ: &str = "vendor/pianos/headroom/Headroom Piano (NoFX).sfz";
const DEFAULT_PAD_SFZ: &str = "assets/pads/warm_pad/warm_pad.sfz";

pub struct Demo {
    pub project: Project,
    pub sfz_path: PathBuf,
}

/// 默认钢琴音色路径。可用 `MOTIFLOW_SFZ` 或命令行 `--sfz` 覆盖。
///
/// 默认路径是相对 workspace 根写的；从 IDE、`target/debug` 直接启动时
/// 当前目录未必是根目录，所以这里会从当前目录、exe 所在目录及其祖先里
/// 找第一个存在的文件。都找不到时保留原相对路径，让引擎给出可读的
/// “SFZ 加载失败”状态。
pub fn default_sfz_path() -> PathBuf {
    let requested = std::env::var_os("MOTIFLOW_SFZ")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SFZ));
    resolve_sfz_path(requested)
}

/// UI demo 的 Pad 音色。和 headless 用的 Headroom 钢琴分开。
pub fn default_pad_sfz_path() -> PathBuf {
    let requested = std::env::var_os("MOTIFLOW_PAD_SFZ")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_PAD_SFZ));
    resolve_sfz_path(requested)
}

/// 解析相对路径时依次尝试的根目录。
///
/// 依次是：当前目录 → exe 所在目录及其祖先 → 工作区根（`cargo run` 之外的
/// 开发方式兜底）。音色库扫描（[`crate::library::roots`]）也复用这套顺序，
/// 保证从 `target/debug` 直接启动时能找到同一批音色。
pub fn search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        roots.extend(dir.ancestors().take(5).map(Path::to_path_buf));
    }
    // 只有开发构建才回退到源码树。发布二进制不能把构建机的绝对路径带出去，
    // 也不能在便携包恰好放回仓库目录时误加载开发目录里的音色。
    #[cfg(debug_assertions)]
    roots.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
    roots
}

fn resolve_sfz_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        return path;
    }

    for root in search_roots() {
        let candidate = root.join(&path);
        if candidate.is_file() {
            return candidate;
        }
    }
    path
}

/// 构造 8 小节、4 轨的演示工程。
///
/// 两轨用 Headroom Piano（同一音色，便于验证多实例），两轨用项目自带的
/// `assets/pads/warm_pad/`；音色缺失时对应轨道离线，不再有内置兜底音源。
pub fn build(sfz_path: Option<PathBuf>) -> Demo {
    let ts = TimeSignature::new(4, 4);
    let bar = ts.ticks_per_bar();
    let sfz_path = sfz_path
        .map(resolve_sfz_path)
        .unwrap_or_else(default_sfz_path);

    let mut project = Project::new(BPM, ts, BARS);
    let bar_tick = Tick(bar);
    let length = Tick(BARS * bar);
    project.length = length;
    project.loop_range = Some((Tick::ZERO, length));

    let chords: [[u8; 4]; 4] = [
        [57, 60, 64, 67], // Am7
        [53, 57, 60, 64], // Fmaj7
        [48, 52, 55, 59], // Cmaj7
        [55, 59, 62, 65], // G7
    ];
    let roots: [u8; 4] = [45, 41, 48, 43]; // A2 F2 C3 G2

    let mut piano = Clip::new(ClipId(1), "Piano Chords", Tick::ZERO, length);
    let mut bass = Clip::new(ClipId(2), "Bass Roots", Tick::ZERO, length);
    let mut pad = Clip::new(ClipId(3), "Pad", Tick::ZERO, length);
    let mut lead = Clip::new(ClipId(4), "Lead", Tick::ZERO, length);

    for bar_index in 0..BARS {
        let base = bar_index as f32 * 4.0;
        let chord = chords[(bar_index as usize) % chords.len()];
        let root = roots[(bar_index as usize) % roots.len()];

        // 钢琴：每小节四音和弦，留一点空隙避免循环边界糊在一起。
        for key in chord {
            piano.notes.push(Note {
                at: beats_to_ticks(base),
                key,
                velocity: 78,
                length: beats_to_ticks(3.85),
            });
        }

        // 贝斯：每小节两个二分音。
        bass.notes.push(Note {
            at: beats_to_ticks(base),
            key: root,
            velocity: 104,
            length: beats_to_ticks(1.8),
        });
        bass.notes.push(Note {
            at: beats_to_ticks(base + 2.0),
            key: root,
            velocity: 82,
            length: beats_to_ticks(1.8),
        });

        // 铺底：高八度的和弦长音，落在 Pad 轨（warm_pad）。
        for key in chord {
            pad.notes.push(Note {
                at: beats_to_ticks(base),
                key: key + 12,
                velocity: 46,
                length: beats_to_ticks(3.9),
            });
        }
    }

    // 主音只在后四小节出现，避免和钢琴抢得太满。
    for (beat, key, len) in [
        (16.0, 76, 0.9),
        (17.0, 74, 0.9),
        (18.0, 72, 1.8),
        (20.0, 69, 0.9),
        (21.0, 72, 0.9),
        (22.0, 76, 1.8),
    ] {
        lead.notes.push(Note {
            at: beats_to_ticks(beat),
            key,
            velocity: 92,
            length: beats_to_ticks(len),
        });
    }

    // 第一部分：真实 SFZ 钢琴 + SFZ 贝斯（同一音色，验证多实例）。
    let mut piano_track = Track::new(
        TrackId(1),
        "Piano",
        Instrument::Sfizz {
            sfz_path: sfz_path.clone(),
        },
    );
    piano_track.color = 0xd6a84a;
    piano_track.volume = 0.85;
    piano_track.pan = -0.18;
    piano_track.clips.push(piano);

    let mut bass_track = Track::new(
        TrackId(2),
        "Bass",
        Instrument::Sfizz {
            sfz_path: sfz_path.clone(),
        },
    );
    bass_track.color = 0x5aa7d6;
    bass_track.volume = 0.7;
    bass_track.pan = 0.12;
    bass_track.clips.push(bass);

    // 内置合成器已经去掉：pad/lead 用项目自带的 warm_pad，没有就留空。
    let pad_sfz_path = default_pad_sfz_path();
    let pad_instrument = if pad_sfz_path.is_file() {
        Instrument::Sfizz {
            sfz_path: pad_sfz_path,
        }
    } else {
        Instrument::Unloaded
    };

    let mut pad_track = Track::new(TrackId(3), "Pad", pad_instrument.clone());
    pad_track.color = 0x9a7ad6;
    pad_track.volume = 0.32;
    pad_track.pan = 0.35;
    pad_track.clips.push(pad);

    let mut lead_track = Track::new(TrackId(4), "Lead", pad_instrument);
    lead_track.color = 0x5ad68a;
    lead_track.volume = 0.42;
    lead_track.pan = -0.35;
    lead_track.clips.push(lead);

    project.tracks = vec![piano_track, bass_track, pad_track, lead_track];
    project.sections = vec![
        motiflow_core::project::Section {
            start: Tick::ZERO,
            length: Tick(2 * bar),
            name: "前奏".to_owned(),
        },
        motiflow_core::project::Section {
            start: Tick(2 * bar),
            length: Tick(2 * bar),
            name: "主歌".to_owned(),
        },
        motiflow_core::project::Section {
            start: Tick(4 * bar),
            length: Tick(2 * bar),
            name: "副歌".to_owned(),
        },
        motiflow_core::project::Section {
            start: Tick(6 * bar),
            length: Tick(2 * bar),
            name: "尾奏".to_owned(),
        },
    ];
    project.chords = vec![
        motiflow_core::project::Chord {
            at: Tick::ZERO,
            length: bar_tick,
            symbol: "Am7".to_owned(),
        },
        motiflow_core::project::Chord {
            at: bar_tick,
            length: bar_tick,
            symbol: "Fmaj7".to_owned(),
        },
        motiflow_core::project::Chord {
            at: Tick(2 * bar),
            length: bar_tick,
            symbol: "Cmaj7".to_owned(),
        },
        motiflow_core::project::Chord {
            at: Tick(3 * bar),
            length: bar_tick,
            symbol: "G7".to_owned(),
        },
    ];

    Demo { project, sfz_path }
}

fn beats_to_ticks(beats: f32) -> Tick {
    Tick((beats as f64 * PPQ as f64).round() as i64)
}
