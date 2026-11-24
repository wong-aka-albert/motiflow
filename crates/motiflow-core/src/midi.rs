//! 标准 MIDI 文件（SMF）导出：把工程写成 type 1、PPQ 960 的字节流。
//!
//! 只做数据转换，不碰文件系统——写文件由调用方决定（app 的菜单、CLI 都用它）。
//!
//! 约定：
//! - 第 0 轨放速度、拍号、段落/和弦标记（conductor track），其余每轨一条 MIDI 轨；
//! - 通道按轨道顺序取 0..15，第 17 条轨折回 0（工程里超过 16 轨本来就是极端情况）；
//! - 渐变速度在 SMF 里没有原生表示：按 1/4 拍（240 tick）离散成多个 tempo 事件，
//!   和 `TempoMap::points_with_curve` 的语义一致；
//! - 力度、CC、14-bit 弯音原样写出；不做 MPE、不做音符量化。

use crate::project::{Project, Track, TrackKind};
use crate::schedule::{EventKind, flatten_track};
use crate::time::{Curve, PPQ, Tick};

/// 一小节的 tick 数只取决于拍号，这里用 1/4 拍做速度离散化的步长。
const TEMPO_STEP_TICKS: i64 = PPQ / 4;

/// MIDI 导出里被丢掉的东西。音频是采样，SMF 表示不了，只能跳过并说清楚。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MidiReport {
    /// 写进文件的 MIDI 轨数（不含 conductor 轨）。
    pub tracks: usize,
    /// 被跳过的音频轨数。
    pub audio_tracks: usize,
    /// 被跳过的音频片段数。
    pub audio_clips: usize,
}

/// 把工程写成 .mid 文件的字节（详见 [`smf`]）。
pub fn smf_bytes(project: &Project) -> Vec<u8> {
    smf(project).0
}

/// 把工程写成 .mid 文件的字节，并报告哪些内容没能进去。
///
/// **音频轨整条跳过**：波形片段在 MIDI 里没有对应表示，写一条空轨只会让人以为
/// 导出漏了事件。调用方拿 [`MidiReport`] 在状态栏/终端里说明。
pub fn smf(project: &Project) -> (Vec<u8>, MidiReport) {
    let mut report = MidiReport::default();
    let mut tracks = Vec::with_capacity(project.tracks.len() + 1);
    tracks.push(conductor_track(project));
    for track in &project.tracks {
        if track.kind == TrackKind::Audio {
            report.audio_tracks += 1;
            report.audio_clips += track
                .clips
                .iter()
                .filter(|clip| clip.audio.is_some())
                .count();
            continue;
        }
        report.tracks += 1;
        tracks.push(music_track(project, track, report.tracks - 1));
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"MThd");
    out.extend_from_slice(&6u32.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // format 1：多轨、共用一个时间轴
    out.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
    out.extend_from_slice(&(PPQ as u16).to_be_bytes());
    for track in tracks {
        out.extend_from_slice(b"MTrk");
        out.extend_from_slice(&(track.len() as u32).to_be_bytes());
        out.extend_from_slice(&track);
    }
    (out, report)
}

fn conductor_track(project: &Project) -> Vec<u8> {
    let mut writer = TrackWriter::default();
    writer.text(0, 0x03, "Motiflow");
    // 调性文本也放进来：别的 DAW 不一定认，但人能看见。
    if !project.key.is_empty() {
        writer.text(0, 0x01, &format!("调性：{}", project.key));
    }

    let points: Vec<(Tick, f64, Curve)> = project.tempo.points_with_curve().collect();
    for (index, (start, bpm, curve)) in points.iter().enumerate() {
        match curve {
            Curve::Step => writer.tempo(start.0, *bpm),
            Curve::Ramp => {
                // 渐变：从本段起点一直采样到下一个点（最后一个点没有下一段，按 Step 处理）。
                let Some((next, _, _)) = points.get(index + 1) else {
                    writer.tempo(start.0, *bpm);
                    continue;
                };
                let span = (next.0 - start.0).max(1);
                let steps = (span / TEMPO_STEP_TICKS).max(1);
                for step in 0..steps {
                    let at = Tick(start.0 + span * step / steps);
                    writer.tempo(at.0, project.tempo.bpm_at(at));
                }
            }
        }
    }

    for (at, ts) in project.meter.points() {
        writer.meter(at.0, ts.numerator, ts.denominator);
    }
    for section in &project.sections {
        if !section.name.is_empty() {
            writer.text(section.start.0, 0x06, &section.name);
        }
    }
    for chord in &project.chords {
        if !chord.symbol.is_empty() {
            writer.text(chord.at.0, 0x06, &chord.symbol);
        }
    }
    writer.finish()
}

fn music_track(project: &Project, track: &Track, index: usize) -> Vec<u8> {
    let mut writer = TrackWriter::default();
    let channel = (index % 16) as u8;
    writer.text(0, 0x03, &track.name);
    if let Some(name) = instrument_name(track) {
        writer.text(0, 0x04, &name);
    }

    for event in flatten_track(track, project.length) {
        match event.kind {
            EventKind::NoteOn { key, velocity } => {
                writer.event(event.at.0, &[0x90 | channel, key, velocity]);
            }
            EventKind::NoteOff { key } => {
                writer.event(event.at.0, &[0x80 | channel, key, 0]);
            }
            EventKind::ControlChange { controller, value } => {
                writer.event(event.at.0, &[0xB0 | channel, controller, value]);
            }
            EventKind::PitchBend { value } => {
                // 工程里是 -8192..=8191，SMF 是 0..=16383（中点是 8192）。
                let bend = (i32::from(value) + 8192).clamp(0, 16_383) as u16;
                writer.event(
                    event.at.0,
                    &[0xE0 | channel, (bend & 0x7F) as u8, (bend >> 7) as u8],
                );
            }
        }
    }
    writer.finish()
}

/// 音源的显示名：SFZ/VST3 取文件名，没了就退到「音源」。
fn instrument_name(track: &Track) -> Option<String> {
    let path = match &track.instrument {
        crate::project::Instrument::Sfizz { sfz_path } => sfz_path,
        crate::project::Instrument::Vst3 { plugin_path } => plugin_path,
        crate::project::Instrument::Unloaded => return None,
    };
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
}

#[derive(Default)]
struct TrackWriter {
    data: Vec<u8>,
    last_tick: i64,
}

impl TrackWriter {
    fn event(&mut self, tick: i64, bytes: &[u8]) {
        let delta = (tick - self.last_tick).max(0);
        self.last_tick = self.last_tick.max(tick);
        write_var_len(&mut self.data, delta as u64);
        self.data.extend_from_slice(bytes);
    }

    fn meta(&mut self, tick: i64, kind: u8, payload: &[u8]) {
        let delta = (tick - self.last_tick).max(0);
        self.last_tick = self.last_tick.max(tick);
        write_var_len(&mut self.data, delta as u64);
        self.data.push(0xFF);
        self.data.push(kind);
        write_var_len(&mut self.data, payload.len() as u64);
        self.data.extend_from_slice(payload);
    }

    fn text(&mut self, tick: i64, kind: u8, text: &str) {
        self.meta(tick, kind, text.as_bytes());
    }

    fn tempo(&mut self, tick: i64, bpm: f64) {
        let bpm = if bpm.is_finite() && bpm > 0.0 {
            bpm
        } else {
            120.0
        };
        let micros = (60_000_000.0 / bpm).round().clamp(1.0, 16_777_215.0) as u32;
        let bytes = micros.to_be_bytes();
        self.meta(tick, 0x51, &bytes[1..]);
    }

    fn meter(&mut self, tick: i64, numerator: u8, denominator: u8) {
        let denominator = denominator.max(1);
        let power = (denominator as f32).log2().round() as u8;
        // 24 clocks/quarter 与 8 个 32 分音符/quarter 是 SMF 的默认惯例。
        self.meta(tick, 0x58, &[numerator.max(1), power, 24, 8]);
    }

    fn finish(mut self) -> Vec<u8> {
        self.meta(self.last_tick, 0x2F, &[]);
        self.data
    }
}

fn write_var_len(out: &mut Vec<u8>, mut value: u64) {
    let mut buffer = [0u8; 10];
    let mut index = buffer.len() - 1;
    buffer[index] = (value & 0x7F) as u8;
    value >>= 7;
    while value > 0 {
        index -= 1;
        buffer[index] = ((value & 0x7F) as u8) | 0x80;
        value >>= 7;
    }
    out.extend_from_slice(&buffer[index..]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Chord, Clip, ClipId, Instrument, Note, Section, TrackId};
    use crate::time::TimeSignature;

    #[derive(Debug, Clone, PartialEq)]
    enum Parsed {
        NoteOn(u8, u8),
        NoteOff(u8),
        Control(u8, u8),
        Bend(u16),
        Tempo(u32),
        Meter(u8, u8),
        Marker(String),
        Name(String),
    }

    struct Smf {
        format: u16,
        division: u16,
        tracks: Vec<Vec<(i64, Parsed)>>,
    }

    fn parse(bytes: &[u8]) -> Smf {
        assert_eq!(&bytes[..4], b"MThd");
        let format = u16::from_be_bytes([bytes[8], bytes[9]]);
        let count = u16::from_be_bytes([bytes[10], bytes[11]]);
        let division = u16::from_be_bytes([bytes[12], bytes[13]]);
        let mut pos = 14;
        let mut tracks = Vec::new();
        for _ in 0..count {
            assert_eq!(&bytes[pos..pos + 4], b"MTrk");
            let len = u32::from_be_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]) as usize;
            let body = &bytes[pos + 8..pos + 8 + len];
            pos += 8 + len;
            tracks.push(parse_track(body));
        }
        Smf {
            format,
            division,
            tracks,
        }
    }

    fn parse_track(body: &[u8]) -> Vec<(i64, Parsed)> {
        let mut out = Vec::new();
        let mut at = 0usize;
        let mut tick = 0i64;
        let mut running: Option<u8> = None;
        while at < body.len() {
            let (delta, used) = read_var_len(&body[at..]);
            at += used;
            tick += delta as i64;
            let status = body[at];
            if status == 0xFF {
                at += 1;
                let kind = body[at];
                at += 1;
                let (len, used) = read_var_len(&body[at..]);
                at += used;
                let payload = &body[at..at + len as usize];
                at += len as usize;
                match kind {
                    0x51 => out.push((
                        tick,
                        Parsed::Tempo(
                            (u32::from(payload[0]) << 16)
                                | (u32::from(payload[1]) << 8)
                                | u32::from(payload[2]),
                        ),
                    )),
                    0x58 => out.push((tick, Parsed::Meter(payload[0], payload[1]))),
                    0x06 => out.push((
                        tick,
                        Parsed::Marker(String::from_utf8_lossy(payload).into_owned()),
                    )),
                    0x03 => out.push((
                        tick,
                        Parsed::Name(String::from_utf8_lossy(payload).into_owned()),
                    )),
                    _ => {}
                }
                continue;
            }
            let status = if status < 0x80 {
                running.expect("running status")
            } else {
                at += 1;
                running = Some(status);
                status
            };
            match status & 0xF0 {
                0x90 => {
                    out.push((tick, Parsed::NoteOn(body[at], body[at + 1])));
                    at += 2;
                }
                0x80 => {
                    out.push((tick, Parsed::NoteOff(body[at])));
                    at += 2;
                }
                0xB0 => {
                    out.push((tick, Parsed::Control(body[at], body[at + 1])));
                    at += 2;
                }
                0xE0 => {
                    let value = u16::from(body[at]) | (u16::from(body[at + 1]) << 7);
                    out.push((tick, Parsed::Bend(value)));
                    at += 2;
                }
                other => panic!("未知状态字节 {other:#x}"),
            }
        }
        out
    }

    fn read_var_len(bytes: &[u8]) -> (u32, usize) {
        let mut value = 0u32;
        for (index, byte) in bytes.iter().enumerate() {
            value = (value << 7) | u32::from(byte & 0x7F);
            if byte & 0x80 == 0 {
                return (value, index + 1);
            }
        }
        panic!("坏的变长数");
    }

    fn project() -> Project {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 2);
        let mut track = Track::new(TrackId(1), "Piano", Instrument::Unloaded);
        let mut clip = Clip::new(ClipId(1), "Clip", Tick::ZERO, Tick(3840));
        clip.notes.push(Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 100,
            length: Tick(960),
        });
        clip.performance.push(crate::performance::PerformanceEvent {
            at: Tick(240),
            kind: crate::performance::PerformanceKind::PitchBend { value: -8192 },
        });
        track.clips.push(clip);
        project.tracks.push(track);
        project.sections.push(Section {
            start: Tick::ZERO,
            length: Tick(3840),
            name: "主歌".to_owned(),
        });
        project.chords.push(Chord {
            at: Tick(1920),
            length: Tick(1920),
            symbol: "Am7".to_owned(),
        });
        project
    }

    #[test]
    fn writes_a_type_1_file_with_one_track_per_track() {
        let smf = parse(&smf_bytes(&project()));
        assert_eq!(smf.format, 1);
        assert_eq!(smf.division, 960);
        assert_eq!(smf.tracks.len(), 2, "conductor + 每个工程轨一条");
    }

    #[test]
    fn notes_bend_and_markers_survive_the_roundtrip() {
        let smf = parse(&smf_bytes(&project()));
        let conductor = &smf.tracks[0];
        assert!(conductor.contains(&(0, Parsed::Name("Motiflow".to_owned()))));
        assert!(conductor.contains(&(0, Parsed::Tempo(500_000))), "120 BPM");
        assert!(conductor.contains(&(0, Parsed::Meter(4, 2))), "4/4");
        assert!(conductor.contains(&(0, Parsed::Marker("主歌".to_owned()))));
        assert!(conductor.contains(&(1920, Parsed::Marker("Am7".to_owned()))));

        let music = &smf.tracks[1];
        assert!(music.contains(&(0, Parsed::Name("Piano".to_owned()))));
        assert!(music.contains(&(0, Parsed::NoteOn(60, 100))));
        assert!(music.contains(&(960, Parsed::NoteOff(60))));
        assert!(
            music.contains(&(240, Parsed::Bend(0))),
            "弯音 -8192 应写成 0"
        );
    }

    #[test]
    fn note_off_comes_before_note_on_on_the_same_tick() {
        let mut project = project();
        let clip = &mut project.tracks[0].clips[0];
        // 第一只在 960 结束，第二只从 960 开始：输出顺序必须是 off → on。
        clip.notes.push(Note {
            at: Tick(960),
            key: 60,
            velocity: 90,
            length: Tick(480),
        });
        let smf = parse(&smf_bytes(&project));
        let music = &smf.tracks[1];
        let off = music
            .iter()
            .position(|(tick, event)| *tick == 960 && matches!(event, Parsed::NoteOff(60)))
            .expect("note off");
        let on = music
            .iter()
            .position(|(tick, event)| *tick == 960 && matches!(event, Parsed::NoteOn(60, 90)))
            .expect("note on");
        assert!(off < on, "同一 tick 必须先 off 后 on");
    }

    #[test]
    fn audio_tracks_are_skipped_and_reported() {
        let mut project = project();
        let mut audio = Track::new_audio(TrackId(2), "Vocal");
        let clip = Clip::new_audio(
            ClipId(2),
            "take-1",
            Tick::ZERO,
            Tick(3840),
            crate::project::AudioClip::empty(),
        );
        audio.clips.push(clip);
        project.tracks.push(audio);

        let (bytes, report) = smf(&project);
        assert_eq!(report.tracks, 1, "只有那条 MIDI 轨进文件");
        assert_eq!(report.audio_tracks, 1);
        assert_eq!(report.audio_clips, 1);

        let parsed = parse(&bytes);
        assert_eq!(
            parsed.tracks.len(),
            2,
            "conductor + 1 条 MIDI 轨，没有空音频轨"
        );
        assert!(
            !parsed.tracks[1]
                .iter()
                .any(|(_, event)| matches!(event, Parsed::Name(name) if name == "Vocal")),
            "音频轨的轨名不该出现在 MIDI 里"
        );
        // 空轨会让别的 DAW 以为「导出漏了内容」，所以宁可少一条轨。
        assert!(
            parsed.tracks[1]
                .iter()
                .any(|(_, event)| matches!(event, Parsed::NoteOn(..))),
            "MIDI 轨照常写音符"
        );
    }

    #[test]
    fn ramps_are_discretized_into_tempo_events() {
        let mut project = project();
        assert!(project.tempo.set_points(&[
            (Tick::ZERO, 120.0, Curve::Ramp),
            (Tick(3840), 60.0, Curve::Step),
        ]));
        let smf = parse(&smf_bytes(&project));
        let tempos: Vec<u32> = smf.tracks[0]
            .iter()
            .filter_map(|(_, event)| match event {
                Parsed::Tempo(value) => Some(*value),
                _ => None,
            })
            .collect();
        assert!(tempos.len() > 4, "渐变要拆成多个 tempo 事件：{tempos:?}");
        // 越来越慢 = 每四分音符的微秒数越来越大。
        assert!(tempos.first() < tempos.last());
    }
}
