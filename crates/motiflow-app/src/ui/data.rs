//! UI 使用的工程数据：直接使用 `motiflow-core` 的工程模型。
//!
//! 这里只保留「演示工程怎么造」以及 UI 需要的换算/显示辅助函数；
//! 不再维护一套平行的绘制结构，避免 adapter 漂移。

use std::path::Path;

use eframe::egui::Color32;
use motiflow_core::project as core;
use motiflow_core::time::{PPQ, Tick, TimeSignature};

use super::theme::{ACCENT, BLUE, CYAN, GREEN, PINK, PURPLE, RED, YELLOW};

// ---------------------------------------------------------------- 换算 / 显示

/// 工程长度折成小节（向上取整：留了半小节也要显示成一整格）。
pub fn project_bars(project: &core::Project) -> usize {
    bars_for_ticks(project, project.length).max(1)
}

/// 片段内容最靠右的 tick。**不算段落/和弦**。
fn clip_content_end(project: &core::Project) -> Tick {
    let mut end = 0i64;
    for track in &project.tracks {
        for clip in &track.clips {
            end = end.max(clip.start.0.saturating_add(clip.length.0));
        }
    }
    Tick(end)
}

/// 片段内容最靠右在第几小节结束。
pub fn clip_content_bars(project: &core::Project) -> usize {
    bars_for_ticks(project, clip_content_end(project))
}

/// 拖动片段时工程长度取多少小节：**只增不减**，且只认正在拖的那一块。
///
/// 自动延长是拖动的副产物，不是用户下的决定，所以它只能把长度撑大；
/// 一旦缩回去，工具栏上的小节数会自己往回跳——用户看到的是数字变过、
/// 又莫名其妙变回去，等于改了他没要求改的东西。要缩短工程只有长度字段一条路。
///
/// `dragged_end_bars` 是拖动中那块片段的右沿（按小节），不是全工程的内容末尾：
/// 手动缩短后留在范围外的其他片段，不该被一次无关的拖动又把长度撑回去。
pub fn drag_length_bars(current: usize, dragged_end_bars: usize) -> usize {
    current
        .max(dragged_end_bars)
        .clamp(1, motiflow_core::project::MAX_PROJECT_BARS as usize)
}

/// 工程里最靠右的内容在第几小节结束（片段 / 段落 / 和弦都算）。
///
/// 缩小工程长度之后，越界内容仍然要画出来——编排区的时间轴按
/// `project_bars.max(content_bars)` 铺，才能看见「范围外」那块。
pub fn content_bars(project: &core::Project) -> usize {
    let mut end = clip_content_end(project).0;
    for section in &project.sections {
        end = end.max(section.start.0.saturating_add(section.length.0));
    }
    for chord in &project.chords {
        end = end.max(chord.at.0.saturating_add(chord.length.0));
    }
    bars_for_ticks(project, Tick(end))
}

/// 编排区实际铺开的时间轴宽度：工程长度和内容末尾取大。
pub fn view_bars(project: &core::Project) -> usize {
    project_bars(project).max(content_bars(project))
}

/// 同轨互相叠着的片段**对**数。旧工程文件可能带着重叠（P2 之前没有这道检查），
/// 打开时既不崩也不改数据，只如实报一个数：它们会同时发声。
pub fn overlapping_clip_pairs(project: &core::Project) -> usize {
    let mut count = 0;
    for track in &project.tracks {
        for (i, clip) in track.clips.iter().enumerate() {
            for other in &track.clips[i + 1..] {
                if clip.start < other.end() && other.start < clip.end() {
                    count += 1;
                }
            }
        }
    }
    count
}

fn bars_for_ticks(project: &core::Project, ticks: Tick) -> usize {
    if ticks <= Tick::ZERO {
        return 0;
    }
    tick_to_bars(project, ticks).ceil().max(0.0) as usize
}

/// 解析工程长度输入：`16`、`16 小节`、前后空白都接受。
///
/// 范围校验在 `edit::project::set_length` 里（只有一份规则）；这里只负责
/// 把文字变成数字，失败返回 `None`。
pub fn parse_bars(text: &str) -> Option<i64> {
    let text = text.trim().trim_end_matches("小节").trim();
    text.parse::<i64>().ok()
}

/// tick → 连续小节坐标。每小节在屏幕上等宽，但 tick 长度可以随拍号段改变。
pub fn tick_to_bars(project: &core::Project, tick: Tick) -> f32 {
    let meter = &project.meter;
    let position = meter.position(tick);
    let Some(bar_start) = meter.bar_start(position.bar) else {
        return position.bar as f32;
    };
    let bar_len = meter.ticks_per_bar_at(bar_start).max(1);
    let offset = tick.0.saturating_sub(bar_start.0);
    position.bar as f32 + offset as f32 / bar_len as f32
}

/// 连续小节坐标 → tick，与 [`tick_to_bars`] 使用同一份 MeterMap。
///
/// 调用方必须先把 `bars` 夹在工程/内容需要的、`MeterMap::bar_start` 可表达的范围内。
/// 超出时返回 `Tick(i64::MIN/MAX)` 作为夹取哨兵，不能直接用于编辑、存盘或音频；
/// 非有限浮点输入返回 tick 0。
pub fn bars_to_ticks(project: &core::Project, bars: f32) -> Tick {
    if !bars.is_finite() {
        return Tick::ZERO;
    }
    let bars = f64::from(bars);
    let whole = bars.floor();
    let Some(start) = project.meter.bar_start(whole as i64) else {
        return Tick(if bars < 0.0 { i64::MIN } else { i64::MAX });
    };
    let fraction = (bars - whole).clamp(0.0, 1.0);
    let bar_len = project.meter.ticks_per_bar_at(start).max(1);
    let offset = (fraction * bar_len as f64).round() as i64;
    Tick(start.0.saturating_add(offset))
}

/// 一个 tick 区间在小节坐标里的宽度。必须用终点减起点，不能把长度当绝对位置。
pub fn tick_span_to_bars(project: &core::Project, start: Tick, length: Tick) -> f32 {
    let end = Tick(start.0.saturating_add(length.0));
    tick_to_bars(project, end) - tick_to_bars(project, start)
}

pub fn beats_to_ticks(beats: f32) -> Tick {
    Tick((beats.max(0.0) as f64 * PPQ as f64).round() as i64)
}

pub fn ticks_to_beats(ticks: Tick) -> f32 {
    ticks.0 as f32 / PPQ as f32
}

/// 把 tick 吸到网格上（四舍五入到最近的格线）。
///
/// 和画音符、拆分切点用的是同一把尺子；半个格子向上取整，保证「往右推一点」
/// 一定落到右边那一格里，不会停在原处不动。
pub fn snap_tick(ticks: Tick, grid: Tick) -> Tick {
    let grid = grid.0.max(1);
    Tick((ticks.0 as f64 / grid as f64).round() as i64 * grid)
}

/// 吸附步长的显示名（1/16 · 1/8 · 1/4 拍）。
///
/// 工具栏的网格档位和状态栏提示共用：两处各写一份的话，改档位时一定漏一边。
pub fn snap_label(beats: f32) -> &'static str {
    if beats <= 0.25 {
        "1/16"
    } else if beats <= 0.5 {
        "1/8"
    } else {
        "1/4"
    }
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
        core::Instrument::Vst3 { plugin_path } => plugin_path
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "VST3".to_owned()),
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

// 换算定义搬到了 `crate::gain`：`storage.rs` 读 `instruments.json` 的 `gain_db` 也要用，
// 不能让 crate 根反向依赖 UI。这里只 re-export 界面层还在用的两个名字，
// 其余（下限/上限、gain_db、gain_fraction、gain_from_fraction）直接用 `crate::gain::*`。
pub use crate::gain::{db_to_gain, gain_text};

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

/// 旧 UI 路径先预览一个 ID，真正落位时 `add_clip`/`split_clip` 会登记它。
/// 游标由 Project 持久化；不能再从当前最大 ID 推算，否则删除或撤销后会复用。
pub fn next_clip_id(project: &core::Project) -> core::ClipId {
    // 少数测试/导入构造器尚未经过 Session::new 的 ensure_ids；预览仍须避开
    // 当前已有 ID。经过 Session 后 next_clip_id 总是不小于这个下界。
    let occupied_next = project
        .tracks
        .iter()
        .flat_map(|track| track.clips.iter())
        .map(|clip| clip.id.0)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    core::ClipId(project.next_clip_id.max(occupied_next).max(1))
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
        performance: Vec::new(),
        audio: None,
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

/// 新轨道的候选颜色。前 16 条轨能拿到互不重复的颜色，之后才循环。
///
/// 前 8 支来自 `theme`，后 8 支是为了让「多轨工程」也有足够的区分度：
/// 4×4 的调色板刚好铺满，不会出现两条相近的蓝挤在一起。
pub const TRACK_COLORS: [Color32; 16] = [
    ACCENT,
    BLUE,
    PURPLE,
    GREEN,
    PINK,
    YELLOW,
    CYAN,
    RED,
    Color32::from_rgb(0x9b, 0xcf, 0x5a), // 青柠
    Color32::from_rgb(0x3f, 0xb6, 0xa8), // 青绿
    Color32::from_rgb(0x7a, 0x7a, 0xe0), // 靛蓝
    Color32::from_rgb(0xd9, 0x6a, 0xc8), // 品红
    Color32::from_rgb(0xf0, 0x7a, 0x5a), // 珊瑚
    Color32::from_rgb(0xc9, 0xa8, 0x7c), // 沙色
    Color32::from_rgb(0x6f, 0xb6, 0xe8), // 天蓝
    Color32::from_rgb(0x8e, 0x9c, 0xb8), // 灰蓝
];

/// 给新轨挑颜色：优先用工程里还没出现过的颜色；全用过了就按轨道数循环。
///
/// 只比较 `Track::color` 的数值，不知道「哪种颜色更好看」——调色板本身就是设计稿的
/// 那几支颜色，顺序已经按对比度排过。
pub fn next_track_color(project: &core::Project) -> Color32 {
    TRACK_COLORS
        .iter()
        .copied()
        .find(|color| {
            let value = color_u32(*color);
            project.tracks.iter().all(|track| track.color != value)
        })
        .unwrap_or_else(|| TRACK_COLORS[project.tracks.len() % TRACK_COLORS.len()])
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

/// 新建/启动用的空工程：8 小节、一轨待挂音源（已 armed，挂上音色就能录）。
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
        assert_eq!(project.meter.ts_at(Tick::ZERO).ticks_per_bar(), 4 * PPQ);
        assert_eq!(project_bars(&project), 8);
        assert_eq!(tick_to_bars(&project, Tick(2 * 4 * PPQ)), 2.0);
        assert_eq!(bars_to_ticks(&project, 2.5), Tick(2 * 4 * PPQ + 2 * PPQ));
        assert!((ticks_to_beats(beats_to_ticks(0.25)) - 0.25).abs() < 1e-6);
    }

    #[test]
    fn meter_aware_bar_coordinates_roundtrip() {
        let mut project = core::Project::new(120.0, TimeSignature::new(4, 4), 12);
        let change = Tick(4 * 4 * PPQ);
        project.meter.insert(change, TimeSignature::new(6, 8));

        assert_eq!(tick_to_bars(&project, Tick(2 * 4 * PPQ)), 2.0);
        assert_eq!(tick_to_bars(&project, change), 4.0);
        assert_eq!(tick_to_bars(&project, change + Tick(3 * 480)), 4.5);
        assert_eq!(tick_to_bars(&project, change + Tick(6 * 480)), 5.0);
        assert_eq!(bars_to_ticks(&project, 3.5), Tick(3 * 4 * PPQ + 2 * PPQ));
        assert_eq!(bars_to_ticks(&project, 4.5), change + Tick(3 * 480));
        for bars in [0.0, 0.5, 3.5, 4.0, 4.5, 5.75, 7.0] {
            let tick = bars_to_ticks(&project, bars);
            assert!(
                (tick_to_bars(&project, tick) - bars).abs() < 1e-5,
                "小节坐标 {bars} 经 {tick:?} 往返后变成 {}",
                tick_to_bars(&project, tick)
            );
        }
    }

    #[test]
    fn meter_aware_lengths_and_spans_use_their_actual_position() {
        let mut project = core::Project::new(120.0, TimeSignature::new(4, 4), 12);
        let change = Tick(4 * 4 * PPQ);
        project.meter.insert(change, TimeSignature::new(6, 8));
        project.set_length(change + Tick(2 * 6 * 480));
        assert_eq!(project_bars(&project), 6);

        // 从变化点前半个 4/4 小节开始，到变化点后 2/3 个 6/8 小节结束。
        let start = change - Tick(2 * PPQ);
        let length = Tick(4 * PPQ);
        let span = tick_span_to_bars(&project, start, length);
        assert!((span - (0.5 + 2.0 / 3.0)).abs() < 1e-5, "span={span}");
        assert!(
            (tick_to_bars(&project, start + length) - tick_to_bars(&project, start) - span).abs()
                < 1e-6
        );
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
            let out = motiflow_audio::Engine::render_offline(&solo, 48_000, 12.0).unwrap();
            match track.instrument {
                core::Instrument::Sfizz { .. } => {
                    assert!(
                        !matches!(
                            out.statuses[0].source,
                            motiflow_audio::SourceStatus::Offline { .. }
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
                core::Instrument::Vst3 { .. } => {
                    // demo 不构造 VST3 轨；该测试只覆盖 SFZ/空轨。
                }
                core::Instrument::Unloaded => {
                    assert!(matches!(
                        out.statuses[0].source,
                        motiflow_audio::SourceStatus::Unloaded
                    ));
                    assert_eq!(out.peak, 0.0, "{} 没挂音源却有声音", track.name);
                }
            }
        }

        let full = motiflow_audio::Engine::render_offline(&project, 48_000, 12.0).unwrap();
        assert!(full.peak < 0.99, "四轨混音削顶，peak={}", full.peak);
    }

    #[test]
    fn bars_input_accepts_digits_and_optional_unit() {
        assert_eq!(parse_bars("16"), Some(16));
        assert_eq!(parse_bars(" 16 "), Some(16));
        assert_eq!(parse_bars("4 小节"), Some(4));
        assert_eq!(parse_bars(" 4小节 "), Some(4));
        assert_eq!(parse_bars("abc"), None);
        assert_eq!(parse_bars(""), None);
        // 范围不是解析的事：0 能解析出来，交给 edit::project 拒绝。
        assert_eq!(parse_bars("0"), Some(0));
    }

    #[test]
    fn view_bars_covers_content_beyond_the_project_length() {
        let mut project = demo_project(None);
        project.set_length(Tick(2 * 4 * PPQ));
        assert_eq!(project_bars(&project), 2);
        assert!(
            view_bars(&project) >= 8,
            "缩小长度后，编排区仍要铺到内容末尾"
        );
    }

    #[test]
    fn overlapping_clip_pairs_counts_pairs_and_ignores_touching_edges() {
        let bar = 4 * PPQ;
        let mut project = core::Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut track = core::Track::new(core::TrackId(1), "T", core::Instrument::Unloaded);
        // 两块首尾相接：一处都不算。
        track.clips = vec![
            core::Clip::new(core::ClipId(1), "a", Tick::ZERO, Tick(bar)),
            core::Clip::new(core::ClipId(2), "b", Tick(bar), Tick(bar)),
        ];
        project.tracks.push(track);
        assert_eq!(overlapping_clip_pairs(&project), 0);
        // 第二块往回挪半小节：一处重叠。
        project.tracks[0].clips[1].start = Tick(bar / 2);
        assert_eq!(overlapping_clip_pairs(&project), 1);
    }

    #[test]
    fn drag_length_only_grows_and_never_pulls_the_length_back() {
        // 内容撑出末尾：跟着变长。
        assert_eq!(drag_length_bars(10, 12), 12);
        // 拖回来：长度留在 12，不跟着缩——缩回去等于替用户改长度。
        assert_eq!(drag_length_bars(12, 6), 12);
        // 内容在范围内：一点不动。
        assert_eq!(drag_length_bars(10, 8), 10);
        // 上下限照旧。
        assert_eq!(drag_length_bars(1, 0), 1);
        assert_eq!(drag_length_bars(4, 99_999), 2048);
    }
}
