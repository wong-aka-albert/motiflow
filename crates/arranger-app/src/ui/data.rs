//! UI 使用的工程数据：直接使用 `arranger-core` 的工程模型。
//!
//! 这里只保留「演示工程怎么造」以及 UI 需要的换算/显示辅助函数；
//! 不再维护一套平行的绘制结构，避免 adapter 漂移。

use std::path::Path;

use arranger_core::project as core;
use arranger_core::time::{PPQ, Tick, TimeSignature};
use eframe::egui::Color32;

use super::theme::{ACCENT, BLUE, GREEN, PURPLE};

// ---------------------------------------------------------------- 换算 / 显示

/// UI 目前固定按 4/4 排版；真正的小节边界仍以 core 的拍号表为准。
pub fn bar_ticks(project: &core::Project) -> i64 {
    project.meter.ts_at(Tick::ZERO).ticks_per_bar().max(1)
}

pub fn project_bars(project: &core::Project) -> usize {
    (project.length.0.div_euclid(bar_ticks(project)).max(1)) as usize
}

pub fn tick_to_bars(project: &core::Project, tick: Tick) -> f32 {
    tick.0 as f32 / bar_ticks(project) as f32
}

pub fn bars_to_ticks(project: &core::Project, bars: f32) -> Tick {
    Tick((bars * bar_ticks(project) as f32).round() as i64)
}

pub fn beats_to_ticks(beats: f32) -> Tick {
    Tick((beats.max(0.0) as f64 * PPQ as f64).round() as i64)
}

pub fn ticks_to_beats(ticks: Tick) -> f32 {
    ticks.0 as f32 / PPQ as f32
}

pub fn color32(color: u32) -> Color32 {
    Color32::from_rgb(
        ((color >> 16) & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        (color & 0xff) as u8,
    )
}

pub fn color_u32(color: Color32) -> u32 {
    let [r, g, b, _] = color.to_array();
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

pub fn instrument_label(instrument: &core::Instrument) -> String {
    match instrument {
        core::Instrument::Unloaded => "未加载音源".to_owned(),
        core::Instrument::Sfizz { sfz_path } => sfz_path
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "SFZ".to_owned()),
    }
}

pub fn pan_text(pan: f32) -> String {
    if pan.abs() < 0.005 {
        "C".to_owned()
    } else if pan < 0.0 {
        format!("L{:.0}", -pan * 100.0)
    } else {
        format!("R{:.0}", pan * 100.0)
    }
}

pub fn volume_percent(volume: f32) -> u8 {
    (volume.clamp(0.0, 1.0) * 100.0).round() as u8
}

// ---------------------------------------------------------------- 增益（采样库补偿）

/// 音源校准增益的下限/上限（dB）。
///
/// 增益是**音源**的属性：同一个 `.sfz` 不管挂到哪条轨，天生电平都一样，所以校准值
/// 跟着音源走（`instruments.json` 里每条一个），挂到轨道时写进 `Track.gain`。
/// 音轨之间的平衡由各自的推子负责，不再重复一条轨道增益。
/// 范围要比 DAW 的推子宽——Ableton 推子只到 +6 dB（靠 Utility ±35 dB 补）、
/// Pro Tools +12 dB；实测 Headroom 钢琴比内置音源低 19 dB，要一次覆盖到这种极端情况。
/// 再要更宽就加数值输入框，而不是继续拉长滑块。
pub const GAIN_MIN_DB: f32 = -36.0;
pub const GAIN_MAX_DB: f32 = 36.0;

/// 线性增益 → dB（1.0 = 0 dB）。坏值当 0 dB，避免把 `-inf` 画进界面。
pub fn gain_db(gain: f32) -> f32 {
    if !(gain.is_finite() && gain > 0.0) {
        return 0.0;
    }
    20.0 * gain.log10()
}

/// dB → 线性增益，夹在 [`GAIN_MIN_DB`]..=[`GAIN_MAX_DB`]。
pub fn db_to_gain(db: f32) -> f32 {
    let db = if db.is_finite() { db } else { 0.0 };
    10f32.powf(db.clamp(GAIN_MIN_DB, GAIN_MAX_DB) / 20.0)
}

/// 线性增益 → 0..1 的滑块位置。
pub fn gain_fraction(gain: f32) -> f32 {
    ((gain_db(gain) - GAIN_MIN_DB) / (GAIN_MAX_DB - GAIN_MIN_DB)).clamp(0.0, 1.0)
}

/// 0..1 的滑块位置 → 线性增益。
pub fn gain_from_fraction(fraction: f32) -> f32 {
    let fraction = if fraction.is_finite() { fraction } else { 0.5 };
    db_to_gain(GAIN_MIN_DB + fraction.clamp(0.0, 1.0) * (GAIN_MAX_DB - GAIN_MIN_DB))
}

/// `+8.0 dB` / `0.0 dB` / `-3.5 dB`。
pub fn gain_text(gain: f32) -> String {
    let db = gain_db(gain);
    if db.abs() < 0.05 {
        "0.0 dB".to_owned()
    } else {
        format!("{db:+.1} dB")
    }
}

/// 线性增益 → 带符号的 dB 文本；0 / 坏值显示 `-∞`。
///
/// 和 [`gain_text`] 的区别：那个是音源校准增益，0 dB 时不带符号；
/// 这个是电平/推子的读数，静音要能看出来，正负都要带符号。
pub fn db_text(linear: f32) -> String {
    if !(linear.is_finite() && linear > 0.0) {
        return "-∞".to_owned();
    }
    format!("{:+.1}", 20.0 * linear.log10())
}

pub fn next_track_id(project: &core::Project) -> core::TrackId {
    core::TrackId(
        project
            .tracks
            .iter()
            .map(|track| track.id.0)
            .max()
            .unwrap_or(0)
            + 1,
    )
}

pub fn next_clip_id(project: &core::Project) -> core::ClipId {
    core::ClipId(
        project
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .map(|clip| clip.id.0)
            .max()
            .unwrap_or(0)
            + 1,
    )
}

// ---------------------------------------------------------------- 演示工程

fn note(pitch: i32, beat: f32, len: f32, velocity: u8) -> core::Note {
    core::Note {
        at: beats_to_ticks(beat),
        key: pitch.clamp(0, 127) as u8,
        velocity: velocity.clamp(1, 127),
        length: beats_to_ticks(len).max(Tick(1)),
    }
}

fn clip(
    id: u64,
    name: impl Into<String>,
    start_bar: i64,
    len_bars: i64,
    notes: Vec<core::Note>,
    bar_ticks: i64,
) -> core::Clip {
    core::Clip {
        id: core::ClipId(id),
        name: name.into(),
        start: Tick(start_bar * bar_ticks),
        length: Tick(len_bars.max(1) * bar_ticks),
        notes,
    }
}

fn pad_notes() -> Vec<core::Note> {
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
            notes.push(note(pitch, bar as f32 * 4.0, 3.85, 72));
        }
    }
    notes
}

fn drum_notes() -> Vec<core::Note> {
    let mut notes = Vec::new();
    for beat in [0.0, 2.0] {
        notes.push(note(36, beat, 0.25, 112));
    }
    for beat in [1.0, 3.0] {
        notes.push(note(38, beat, 0.25, 96));
    }
    for beat in [0.5, 1.5, 2.5, 3.5] {
        notes.push(note(42, beat, 0.12, 64));
    }
    notes
}

fn bass_notes() -> Vec<core::Note> {
    vec![
        note(41, 0.0, 1.8, 104),
        note(41, 2.0, 1.8, 84),
        note(48, 4.0, 1.8, 104),
        note(43, 6.0, 1.8, 84),
    ]
}

fn lead_notes() -> Vec<core::Note> {
    vec![
        note(76, 0.0, 0.9, 104),
        note(74, 1.0, 0.9, 92),
        note(72, 2.0, 1.8, 100),
        note(69, 4.0, 0.9, 88),
        note(72, 5.0, 0.9, 94),
        note(76, 6.0, 1.8, 104),
    ]
}

/// 设计稿里的 4 轨 / 8 小节演示工程。`pad_sfz` 存在时才给 Pad 接真实音色。
pub fn demo_project(pad_sfz: Option<&Path>) -> core::Project {
    let ts = TimeSignature::new(4, 4);
    let bar = ts.ticks_per_bar();
    let mut project = core::Project::new(100.0, ts, 8);
    project.length = Tick(8 * bar);
    project.loop_range = Some((Tick::ZERO, project.length));
    project.key = "A 小调".to_owned();

    let mut drums = core::Track::new(core::TrackId(1), "Drums", core::Instrument::Unloaded);
    drums.color = color_u32(ACCENT);
    drums.volume = 0.78;
    drums.clips = vec![clip(1, "Drums 1", 2, 1, drum_notes(), bar)];

    let mut bass = core::Track::new(core::TrackId(2), "Bass", core::Instrument::Unloaded);
    bass.color = color_u32(BLUE);
    bass.volume = 0.64;
    bass.armed = true;
    bass.clips = vec![clip(2, "Bass 1", 1, 2, bass_notes(), bar)];

    let pad_instrument = match pad_sfz {
        Some(path) => core::Instrument::Sfizz {
            sfz_path: path.to_path_buf(),
        },
        None => core::Instrument::Unloaded,
    };
    let mut pad = core::Track::new(core::TrackId(3), "Pad", pad_instrument);
    pad.color = color_u32(PURPLE);
    pad.volume = 0.52;
    // 音源校准（warm_pad 的 +6 dB）由 `App::new` 从登记表写进 `gain`，这里不猜数字。
    pad.clips = vec![clip(3, "Pad 1", 0, 8, pad_notes(), bar)];

    let mut lead = core::Track::new(core::TrackId(4), "Lead", core::Instrument::Unloaded);
    lead.color = color_u32(GREEN);
    lead.volume = 0.70;
    lead.clips = vec![clip(4, "Lead 1", 4, 2, lead_notes(), bar)];

    project.tracks = vec![drums, bass, pad, lead];

    let section_names = ["前奏", "主歌", "副歌", "尾奏"];
    project.sections = section_names
        .iter()
        .enumerate()
        .map(|(index, name)| core::Section {
            start: Tick(index as i64 * 2 * bar),
            length: Tick(2 * bar),
            name: (*name).to_owned(),
        })
        .collect();
    project.chords = ["Am7", "Fmaj7", "C", "G"]
        .iter()
        .enumerate()
        .map(|(index, symbol)| core::Chord {
            at: Tick(index as i64 * bar),
            length: Tick(bar),
            symbol: (*symbol).to_owned(),
        })
        .collect();
    project
}

/// 新建工程：8 小节、一轨内置音源，立刻可以弹/录。
pub fn new_project() -> core::Project {
    let ts = TimeSignature::new(4, 4);
    let mut project = core::Project::new(120.0, ts, 8);
    project.key = "C 大调".to_owned();
    let mut track = core::Track::new(core::TrackId(1), "轨道 1", core::Instrument::Unloaded);
    track.armed = true;
    project.tracks.push(track);
    project
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_project_is_a_full_four_track_arrangement() {
        let project = demo_project(None);
        assert_eq!(project.tracks.len(), 4);
        assert_eq!(project.length, Tick(8 * 4 * PPQ));
        assert_eq!(project.tracks[0].name, "Drums");
        assert!(matches!(
            project.tracks[0].instrument,
            core::Instrument::Unloaded
        ));
        assert!(!project.tracks[0].clips[0].notes.is_empty());
        assert_eq!(project.tracks[0].clips[0].start, Tick(2 * 4 * PPQ));
        assert_eq!(project.sections.len(), 4);
        assert_eq!(project.chords.len(), 4);
        assert_eq!(project.key, "A 小调");
    }

    #[test]
    fn pad_uses_sfz_only_when_a_path_is_given() {
        let project = demo_project(None);
        assert!(matches!(
            project.tracks[2].instrument,
            core::Instrument::Unloaded
        ));
        let project = demo_project(Some(Path::new("assets/pads/warm_pad/warm_pad.sfz")));
        assert!(matches!(
            project.tracks[2].instrument,
            core::Instrument::Sfizz { .. }
        ));
    }

    #[test]
    fn bar_and_beat_helpers_roundtrip() {
        let project = demo_project(None);
        assert_eq!(bar_ticks(&project), 4 * PPQ);
        assert_eq!(project_bars(&project), 8);
        assert_eq!(tick_to_bars(&project, Tick(2 * 4 * PPQ)), 2.0);
        assert_eq!(bars_to_ticks(&project, 2.5), Tick(2 * 4 * PPQ + 2 * PPQ));
        assert!((ticks_to_beats(beats_to_ticks(0.25)) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn ids_are_unique_after_creation() {
        let mut project = demo_project(None);
        let track_id = next_track_id(&project);
        assert!(project.tracks.iter().all(|track| track.id != track_id));
        let clip_id = next_clip_id(&project);
        assert!(
            project
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter())
                .all(|clip| clip.id != clip_id)
        );
        project.tracks.push(core::Track::new(
            track_id,
            "New",
            core::Instrument::Unloaded,
        ));
    }

    #[test]
    fn gain_helpers_roundtrip_and_clamp() {
        assert!((gain_db(1.0)).abs() < 1e-6);
        assert!((gain_db(10.0) - 20.0).abs() < 1e-4);
        assert!((db_to_gain(0.0) - 1.0).abs() < 1e-6);
        assert!((db_to_gain(6.0) - 1.9953).abs() < 1e-3);

        // 0 dB 落在滑块正中，两端夹住。
        assert!((gain_fraction(1.0) - 0.5).abs() < 1e-3);
        assert!((gain_from_fraction(0.5) - 1.0).abs() < 1e-4);
        assert!(db_to_gain(-100.0) >= db_to_gain(GAIN_MIN_DB) - 1e-6);
        assert!(db_to_gain(100.0) <= db_to_gain(GAIN_MAX_DB) + 1e-6);
        assert!(gain_fraction(1e-9) < 0.01);
        assert!(gain_fraction(f32::NAN).is_finite());

        assert_eq!(gain_text(1.0), "0.0 dB");
        assert_eq!(gain_text(2.0), "+6.0 dB");
        assert_eq!(gain_text(0.5), "-6.0 dB");
    }

    #[test]
    fn instrument_and_pan_labels_are_readable() {
        assert_eq!(instrument_label(&core::Instrument::Unloaded), "未加载音源");
        assert_eq!(
            instrument_label(&core::Instrument::Sfizz {
                sfz_path: "a/b/warm_pad.sfz".into()
            }),
            "warm_pad"
        );
        assert_eq!(pan_text(0.0), "C");
        assert_eq!(pan_text(-0.5), "L50");
        assert_eq!(pan_text(0.25), "R25");
    }

    /// 逐轨离线渲染：挂了音源的轨道必须出声，没挂音源的必须**安静**——
    /// 不能出现「界面上没音源、实际有声音」这种假象。
    #[test]
    fn only_loaded_tracks_make_sound() {
        let sfz = crate::demo::default_pad_sfz_path();
        let has_sfz = sfz.is_file();
        let project = demo_project(has_sfz.then_some(sfz.as_path()));
        for track in &project.tracks {
            let mut solo = project.clone();
            solo.tracks = vec![track.clone()];
            let out = arranger_audio::Engine::render_offline(&solo, 48_000, 12.0).unwrap();
            match track.instrument {
                core::Instrument::Sfizz { .. } => {
                    assert!(
                        !matches!(
                            out.statuses[0].source,
                            arranger_audio::SourceStatus::Offline { .. }
                        ),
                        "{} 音色离线: {:?}",
                        track.name,
                        out.statuses[0].source
                    );
                    assert!(
                        out.peak > 1e-4,
                        "{} 层离线渲染没有声音，peak={}",
                        track.name,
                        out.peak
                    );
                }
                core::Instrument::Unloaded => {
                    assert!(matches!(
                        out.statuses[0].source,
                        arranger_audio::SourceStatus::Unloaded
                    ));
                    assert_eq!(out.peak, 0.0, "{} 没挂音源却有声音", track.name);
                }
            }
        }

        let full = arranger_audio::Engine::render_offline(&project, 48_000, 12.0).unwrap();
        assert!(full.peak < 0.99, "四轨混音削顶，peak={}", full.peak);
    }
}
