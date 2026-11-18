//! 把工程片段摊平成有绝对 tick 的事件序列。
//!
//! 这是纯函数，音频线程只消费结果。事件排序规则是硬约束：
//!
//! 1. **同一 tick 上 note-off 在 note-on 之前**，否则同音重复时会把新音关掉；
//! 2. 同一 tick 上 CC / Pitch Bend 排在 note-off 之后、note-on 之前：重复音仍然
//!    先关后开，而踏板/弯音在该音的第一个采样就已生效；
//! 3. 同一 tick 同一类事件保持**插入顺序**（稳定排序），不按数值重排——
//!    两条 CC 的顺序本身就是数据。

use crate::performance::{ExpressionTarget, PerformanceEvent};
use crate::project::{Project, Track, TrackId};
use crate::time::{PPQ, Tick};

/// 事件类型。顺序规则见模块注释。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EventKind {
    NoteOff { key: u8 },
    ControlChange { controller: u8, value: u8 },
    PitchBend { value: i16 },
    NoteOn { key: u8, velocity: u8 },
}

impl EventKind {
    /// 同一 tick 的类别顺序：Note Off → CC → Bend → Note On。
    pub fn rank(self) -> u8 {
        match self {
            Self::NoteOff { .. } => 0,
            Self::ControlChange { .. } => 1,
            Self::PitchBend { .. } => 2,
            Self::NoteOn { .. } => 3,
        }
    }

    pub fn key(self) -> Option<u8> {
        match self {
            Self::NoteOff { key } | Self::NoteOn { key, .. } => Some(key),
            Self::ControlChange { .. } | Self::PitchBend { .. } => None,
        }
    }

    /// 这条事件是不是某个表情车道上的控制事件。
    pub fn target(self) -> Option<ExpressionTarget> {
        match self {
            Self::ControlChange { controller, .. } => ExpressionTarget::ALL
                .into_iter()
                .find(|target| target.controller() == Some(controller)),
            Self::PitchBend { .. } => Some(ExpressionTarget::PitchBend),
            Self::NoteOn { .. } | Self::NoteOff { .. } => None,
        }
    }

    /// 对指定表情车道的数值；不属于该车道返回 `None`。
    pub fn target_value(self, target: ExpressionTarget) -> Option<i16> {
        match (target, self) {
            (ExpressionTarget::PitchBend, Self::PitchBend { value }) => Some(value),
            (_, Self::ControlChange { controller, value })
                if target.controller() == Some(controller) =>
            {
                Some(i16::from(value))
            }
            _ => None,
        }
    }
}

/// 一个带绝对位置的事件。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TimedEvent {
    pub at: Tick,
    pub kind: EventKind,
}

/// 一轨摊平后的事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackEvents {
    pub track_id: TrackId,
    pub events: Vec<TimedEvent>,
}

/// 把一轨的所有片段摊平成绝对时间事件，**按片段边界和工程长度裁剪**。
///
/// - 音符的键号/力度做 MIDI 范围限制，零长度音符至少保留 1 tick；
/// - 片段边界就是播放边界：起点在片段末尾（或之后）的音符/CC 不发声，
///   音符尾巴越过片段末尾的裁到末尾——数据一个 tick 都不改，片段拖长就恢复；
/// - 再按工程长度裁：起点在长度之外的整只丢掉，跨过结尾的音符在结尾处 note-off；
/// - CC / Pitch Bend 不做“尾部裁剪”：事件是瞬时状态，超过边界就不播；
/// - 每个片段起点都为四条表情车道立**确定初始状态**（起点已有该车道用户事件时
///   不覆盖）：否则后一个片段会继承前一个片段的踏板/调制/表情/弯音，
///   seek 与 loop 也会带着别的片段的状态进来。见 [`emit_clip_expression`]。
pub fn flatten_track(track: &Track, length: Tick) -> Vec<TimedEvent> {
    let mut events = Vec::new();
    if length <= Tick::ZERO {
        return events;
    }
    for clip in &track.clips {
        let clip_end = clip.end();
        if clip.start >= length || clip_end <= clip.start {
            continue;
        }
        for note in &clip.notes {
            // 负的 `at` 按 0 算（手改工程文件才会出现）。
            let at = clip.start + Tick(note.at.0.max(0));
            if at >= clip_end || at >= length {
                continue;
            }
            let end = (at + Tick(note.length.0.max(1))).min(clip_end).min(length);
            if end <= at {
                continue;
            }
            let key = note.key;
            let velocity = note.velocity.clamp(1, 127);
            events.push(TimedEvent {
                at,
                kind: EventKind::NoteOn { key, velocity },
            });
            events.push(TimedEvent {
                at: end,
                kind: EventKind::NoteOff { key },
            });
        }
        for event in &clip.performance {
            if event.at.0 < 0 {
                continue;
            }
            let at = clip.start + event.at;
            if at >= clip_end || at >= length {
                continue;
            }
            events.push(TimedEvent {
                at,
                kind: match event.kind {
                    crate::performance::PerformanceKind::ControlChange { controller, value } => {
                        EventKind::ControlChange { controller, value }
                    }
                    crate::performance::PerformanceKind::PitchBend { value } => {
                        EventKind::PitchBend { value }
                    }
                },
            });
        }
        // 调制/表情/弯音在 UI 上是折线；只发断点会让声音在两点之间“跳”。
        // 按固定 tick 步长补中间值，把折线真正铺成可听的斜坡。延音是开关，不补。
        // 这里同时负责给每条车道立**片段起点的确定状态**（见函数注释）。
        emit_clip_expression(&clip.performance, clip.start, clip_end, length, &mut events);
    }
    sort_events(&mut events);
    events
}

/// 整个工程的事件，顺序与 `project.tracks` 一致。
pub fn flatten_project(project: &Project) -> Vec<TrackEvents> {
    project
        .tracks
        .iter()
        .map(|track| TrackEvents {
            track_id: track.id,
            events: flatten_track(track, project.length),
        })
        .collect()
}

/// 一个片段的表情车道：**先立片段起点的确定状态**，再给连续车道补斜坡。
///
/// 每个片段的四条受支持车道（延音/调制/表情/弯音）都必须在自己的起点上有确定
/// 取值，否则：
///
/// - 同一轨上前一个片段留下的 CC64/CC1/CC11/弯音会被后一个片段继承（两个片段
///   之间没有“回到默认值”的事件）；
/// - seek / loop 从片段中间起播时，chase 找不到片段自己的起始状态。
///
/// 规则：
///
/// - 起点已经有该车道的用户事件 → 不再补默认点（用户数据优先，绝不覆盖）；
/// - 首点较晚或车道为空 → 在片段起点先补一条[默认值](ExpressionTarget::default_value)；
/// - 调制/表情/弯音随后按固定步长补斜坡（默认值 → 第一点、以及相邻断点之间），
///   目标密度每拍 64 个点（120 BPM 约 8 ms 一个）；延音是开关，只立状态、不补斜坡；
/// - `at == clip_end` 上的断点是 `split_at` 写下的切点状态：它当斜坡终点用，
///   但**本身不发声**（用户事件循环已经把它挡在播放边界之外），所以补点也停在
///   `clip_end` 之前。
fn emit_clip_expression(
    performance: &[PerformanceEvent],
    clip_start: Tick,
    clip_end: Tick,
    length: Tick,
    events: &mut Vec<TimedEvent>,
) {
    let step = Tick((PPQ / 64).max(1));
    for target in ExpressionTarget::ALL {
        let mut points: Vec<(Tick, i16)> = performance
            .iter()
            .filter(|event| event.at.0 >= 0 && target.matches(&event.kind))
            .filter_map(|event| {
                let at = clip_start + event.at;
                // 片段边界之外的数据不参与，但边界上（`at == clip_end`）的切点状态
                // 要留着当斜坡终点——`split_at` 把切点值写在那里。补点仍然只补到
                // 可播放的边界之前，边界点本身不发声。
                if at > clip_end {
                    return None;
                }
                target.value_of(&event.kind).map(|value| (at, value))
            })
            .collect();
        points.sort_by_key(|(at, _)| at.0);
        // 同一 tick 上后一条覆盖前一条（与 `value_at` 的 last-wins 一致）：
        // 否则斜坡会从同 tick 的第一条开始画，和实际响的数对不上。
        let mut lane: Vec<(Tick, i16)> = Vec::with_capacity(points.len());
        for point in points {
            match lane.last_mut() {
                Some(last) if last.0 == point.0 => *last = point,
                _ => lane.push(point),
            }
        }
        // 片段起点的确定状态：起点没有这条车道的断点就先立默认值。
        if lane.first().is_none_or(|(at, _)| *at > clip_start) {
            events.push(TimedEvent {
                at: clip_start,
                kind: target_event(target, target.default_value()),
            });
            lane.insert(0, (clip_start, target.default_value()));
        }
        // 延音是开关：立完状态就够，不往中间塞值。
        if target == ExpressionTarget::Sustain {
            continue;
        }
        for pair in lane.windows(2) {
            let ((a_tick, from), (b_tick, to)) = (pair[0], pair[1]);
            if b_tick <= a_tick || from == to {
                continue;
            }
            let end = b_tick.min(clip_end).min(length);
            let span = (b_tick.0 - a_tick.0) as f64;
            let mut tick = a_tick + step;
            let mut last = from;
            while tick < end {
                let fraction = (tick.0 - a_tick.0) as f64 / span;
                let value = (f64::from(from) + f64::from(to - from) * fraction).round() as i64;
                let (min, max) = target_range(target);
                let value = value.clamp(i64::from(min), i64::from(max)) as i16;
                if value != last {
                    events.push(TimedEvent {
                        at: tick,
                        kind: target_event(target, value),
                    });
                    last = value;
                }
                tick += step;
            }
        }
    }
}

fn target_event(target: ExpressionTarget, value: i16) -> EventKind {
    match target {
        ExpressionTarget::PitchBend => EventKind::PitchBend { value },
        _ => EventKind::ControlChange {
            controller: target.controller().unwrap_or(0),
            value: value as u8,
        },
    }
}

fn target_range(target: ExpressionTarget) -> (i16, i16) {
    match target {
        ExpressionTarget::PitchBend => (-8192, 8191),
        _ => (0, 127),
    }
}

fn sort_events(events: &mut [TimedEvent]) {
    // `sort_by_key` 是稳定排序：同一 tick / 同一 rank 的事件保持片段与 Vec 顺序。
    events.sort_by_key(|event| (event.at.0, event.kind.rank()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::performance::{ExpressionTarget, PerformanceEvent, PerformanceKind};
    use crate::project::{Clip, ClipId, Instrument, Note, Track, TrackId};
    use crate::time::{Tick, TimeSignature};

    fn track_with_notes(notes: Vec<Note>) -> Track {
        let mut track = Track::new(TrackId(1), "Piano", Instrument::Unloaded);
        let mut clip = Clip::new(ClipId(1), "Clip", Tick(3840), Tick(4 * 3840));
        clip.notes = notes;
        track.clips.push(clip);
        track
    }

    fn cc(at: i64, controller: u8, value: u8) -> PerformanceEvent {
        PerformanceEvent::new(
            Tick(at),
            PerformanceKind::control_change(controller, value).unwrap(),
        )
        .unwrap()
    }

    fn bend(at: i64, value: i16) -> PerformanceEvent {
        PerformanceEvent::new(Tick(at), PerformanceKind::pitch_bend(value).unwrap()).unwrap()
    }

    /// 只看音符事件。每个片段起点都会有四条表情车道的默认状态点，
    /// 音符边界断言不该被它们干扰。
    fn note_events(events: &[TimedEvent]) -> Vec<TimedEvent> {
        events
            .iter()
            .filter(|event| event.kind.key().is_some())
            .copied()
            .collect()
    }

    /// 某条表情车道的 (tick, 值)。
    fn lane_events(events: &[TimedEvent], target: ExpressionTarget) -> Vec<(Tick, i16)> {
        events
            .iter()
            .filter_map(|event| {
                event
                    .kind
                    .target_value(target)
                    .map(|value| (event.at, value))
            })
            .collect()
    }

    /// 两段片段拼回一轨时使用：同一轨上按起点排序（`flatten_track` 依赖它）。
    fn track_with(clips: Vec<Clip>) -> Track {
        let mut track = Track::new(TrackId(1), "Piano", Instrument::Unloaded);
        track.clips = clips;
        track.clips.sort_by_key(|clip| clip.start.0);
        track
    }

    #[test]
    fn flattens_clip_offset_and_length() {
        let track = track_with_notes(vec![Note {
            at: Tick(960),
            key: 60,
            velocity: 200,
            length: Tick(480),
        }]);
        let events = flatten_track(&track, Tick(8 * 3840));
        let notes = note_events(&events);
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].at, Tick(4800));
        assert_eq!(
            notes[0].kind,
            EventKind::NoteOn {
                key: 60,
                velocity: 127
            }
        );
        assert_eq!(notes[1].at, Tick(5280));
        assert_eq!(notes[1].kind, EventKind::NoteOff { key: 60 });
    }

    #[test]
    fn note_off_comes_before_note_on_at_same_tick() {
        let track = track_with_notes(vec![
            Note {
                at: Tick::ZERO,
                key: 60,
                velocity: 100,
                length: Tick(960),
            },
            Note {
                at: Tick(960),
                key: 60,
                velocity: 110,
                length: Tick(960),
            },
        ]);
        let events = flatten_track(&track, Tick(8 * 3840));
        let at_4800: Vec<_> = events.iter().filter(|e| e.at == Tick(4800)).collect();
        assert_eq!(at_4800.len(), 2);
        assert!(matches!(at_4800[0].kind, EventKind::NoteOff { .. }));
        assert!(matches!(at_4800[1].kind, EventKind::NoteOn { .. }));
    }

    #[test]
    fn cc_and_bend_apply_before_note_on_at_the_same_tick() {
        let mut track = track_with_notes(vec![Note {
            at: Tick(960),
            key: 60,
            velocity: 100,
            length: Tick(480),
        }]);
        track.clips[0].performance = vec![cc(960, 64, 127), bend(960, 2048)];
        let events = flatten_track(&track, Tick(8 * 3840));
        let at: Vec<EventKind> = events
            .iter()
            .filter(|event| event.at == Tick(4800))
            .map(|event| event.kind)
            .collect();
        assert_eq!(
            at,
            vec![
                EventKind::ControlChange {
                    controller: 64,
                    value: 127
                },
                EventKind::PitchBend { value: 2048 },
                EventKind::NoteOn {
                    key: 60,
                    velocity: 100
                },
            ]
        );
    }

    #[test]
    fn same_tick_cc_keeps_insertion_order() {
        let mut track = track_with_notes(vec![]);
        track.clips[0].performance = vec![cc(120, 1, 10), cc(120, 1, 80)];
        let events = flatten_track(&track, Tick(8 * 3840));
        let same_tick: Vec<_> = events
            .iter()
            .filter(|event| event.at == Tick(3840 + 120))
            .map(|event| match event.kind {
                EventKind::ControlChange { value, .. } => value,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            same_tick,
            vec![10, 80],
            "同一 tick 的 CC 顺序就是数据，不能被排序改掉"
        );
        assert!(
            events
                .iter()
                .any(|event| event.at > Tick(3840) && event.at < Tick(3840 + 120)),
            "第一个断点之前应该从默认值补出斜坡"
        );
    }

    #[test]
    fn modulation_ramp_is_densified_between_points() {
        let mut track = track_with_notes(vec![]);
        track.clips[0].performance = vec![cc(0, 1, 0), cc(960, 1, 127)];
        let events = flatten_track(&track, Tick(8 * 3840));
        let values: Vec<_> = events
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::ControlChange {
                    controller: 1,
                    value,
                } => Some((event.at, value)),
                _ => None,
            })
            .collect();
        assert_eq!(values.first().map(|(at, _)| *at), Some(Tick(3840)));
        assert_eq!(values.last().map(|(at, _)| *at), Some(Tick(4800)));
        assert!(
            values.len() > 20,
            "两个断点之间必须补出斜坡，不能只有起点和终点：{values:?}"
        );
        assert!(
            values.windows(2).all(|pair| pair[0].1 <= pair[1].1),
            "补点后的调制值必须单调上升：{values:?}"
        );
        assert!(
            values.iter().any(|(at, value)| *at > Tick(3840)
                && *at < Tick(4800)
                && *value > 0
                && *value < 127)
        );
    }

    #[test]
    fn first_point_ramps_from_the_lane_default_at_clip_start() {
        let mut track = track_with_notes(vec![]);
        // 表情默认 127；片段内第一点在第 1 拍才到 0，UI 会从片段左边界
        // 的 127 斜着画到它，播放也必须从 127 开始渐弱。
        track.clips[0].performance = vec![cc(960, 11, 0)];
        let events = flatten_track(&track, Tick(8 * 3840));
        let values: Vec<_> = events
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::ControlChange {
                    controller: 11,
                    value,
                } => Some((event.at, value)),
                _ => None,
            })
            .collect();
        assert_eq!(
            values.first().map(|(at, value)| (*at, *value)),
            Some((Tick(3840), 127))
        );
        assert_eq!(
            values.last().map(|(at, value)| (*at, *value)),
            Some((Tick(4800), 0))
        );
        assert!(
            values.len() > 20,
            "默认值到第一个断点之间也要补点：{values:?}"
        );
        assert!(values.windows(2).all(|pair| pair[0].1 >= pair[1].1));
    }

    #[test]
    fn sustain_switch_is_not_turned_into_a_ramp() {
        let mut track = track_with_notes(vec![]);
        track.clips[0].performance = vec![cc(0, 64, 0), cc(960, 64, 127)];
        let events = flatten_track(&track, Tick(8 * 3840));
        let cc64: Vec<_> = events
            .iter()
            .filter(|event| matches!(event.kind, EventKind::ControlChange { controller: 64, .. }))
            .collect();
        assert_eq!(cc64.len(), 2, "延音是开关，不能补成连续斜坡");
    }

    #[test]
    fn pitch_bend_ramp_is_densified_too() {
        let mut track = track_with_notes(vec![]);
        track.clips[0].performance = vec![bend(0, 0), bend(960, 4096)];
        let events = flatten_track(&track, Tick(8 * 3840));
        let bends: Vec<_> = events
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::PitchBend { value } => Some((event.at, value)),
                _ => None,
            })
            .collect();
        assert!(bends.len() > 20, "弯音也要补成斜坡：{bends:?}");
        assert_eq!(bends.first().map(|(_, value)| *value), Some(0));
        assert_eq!(bends.last().map(|(_, value)| *value), Some(4096));
        assert!(bends.windows(2).all(|pair| pair[0].1 <= pair[1].1));
    }

    #[test]
    fn zero_length_note_still_gets_off() {
        let track = track_with_notes(vec![Note {
            at: Tick(10),
            key: 64,
            velocity: 0,
            length: Tick(0),
        }]);
        let events = note_events(&flatten_track(&track, Tick(8 * 3840)));
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0].kind,
            EventKind::NoteOn {
                key: 64,
                velocity: 1
            }
        );
        assert_eq!(events[1].at, Tick(3851));
    }

    #[test]
    fn out_of_range_notes_are_not_scheduled() {
        let track = track_with_notes(vec![
            // 绝对位置 3840 + 7680 = 11520：整只在 2 小节之外。
            Note {
                at: Tick(2 * 3840),
                key: 60,
                velocity: 100,
                length: Tick(960),
            },
            // 绝对位置 3840 + 2880 = 6720，结尾 8640：跨过 2 小节线，要在 7680 收尾。
            Note {
                at: Tick(2880),
                key: 64,
                velocity: 100,
                length: Tick(1920),
            },
        ]);

        let events = note_events(&flatten_track(&track, Tick(2 * 3840)));

        assert_eq!(events.len(), 2, "范围外的音符不该出声");
        assert_eq!(events[0].at, Tick(6720));
        assert!(matches!(events[0].kind, EventKind::NoteOn { .. }));
        assert_eq!(events[1].at, Tick(7680), "跨过结尾的音符在结尾 note-off");
        assert!(matches!(events[1].kind, EventKind::NoteOff { .. }));
    }

    #[test]
    fn notes_outside_the_clip_are_silent() {
        // 片段从 3840 起、长 4 小节：片段内坐标 4 小节处正好是片段末尾。
        let track = track_with_notes(vec![Note {
            at: Tick(4 * 3840),
            key: 60,
            velocity: 100,
            length: Tick(960),
        }]);
        assert!(
            note_events(&flatten_track(&track, Tick(8 * 3840))).is_empty(),
            "片段末尾及其之后的音符不发声（数据保留，拖长片段就回来）"
        );
    }

    #[test]
    fn note_tail_is_cut_at_the_clip_end() {
        // 片段内坐标 3 小节起、长 2 小节：尾巴越过片段末尾，只能响到末尾。
        let track = track_with_notes(vec![Note {
            at: Tick(3 * 3840),
            key: 60,
            velocity: 100,
            length: Tick(2 * 3840),
        }]);
        let events = note_events(&flatten_track(&track, Tick(8 * 3840)));
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].at, Tick(3840 + 3 * 3840));
        assert!(matches!(events[0].kind, EventKind::NoteOn { .. }));
        assert_eq!(events[1].at, Tick(3840 + 4 * 3840), "在片段末尾收尾");
        assert!(matches!(events[1].kind, EventKind::NoteOff { .. }));
    }

    #[test]
    fn note_at_exact_clip_end_is_silent() {
        // 片段内坐标就是 4 小节的那只：起点等于片段末尾 → 不发声。
        let track = track_with_notes(vec![Note {
            at: Tick(4 * 3840),
            key: 64,
            velocity: 100,
            length: Tick(1),
        }]);
        assert!(note_events(&flatten_track(&track, Tick(8 * 3840))).is_empty());
        // 往后挪一个 tick 仍然在片段外，往前一个 tick 就出声。
        let mut inside = track.clone();
        inside.clips[0].notes[0].at = Tick(4 * 3840 - 1);
        assert_eq!(
            note_events(&flatten_track(&inside, Tick(8 * 3840))).len(),
            2
        );
    }

    #[test]
    fn performance_events_are_clipped_to_clip_and_project_bounds() {
        let mut track = track_with_notes(vec![]);
        track.clips[0].performance = vec![
            cc(0, 64, 127),
            cc(4 * 3840, 64, 0), // 片段末尾：不播
            cc(3840, 1, 80),     // 绝对 7680，在 2 小节工程外：不播
        ];
        let events = flatten_track(&track, Tick(2 * 3840));
        assert!(
            events.iter().all(|event| event.at < Tick(2 * 3840)),
            "工程长度是播放边界：{events:?}"
        );
        assert!(
            events.iter().all(|event| event.at < Tick(3840 + 4 * 3840)),
            "片段末尾是播放边界：{events:?}"
        );
        assert_eq!(
            lane_events(&events, ExpressionTarget::Sustain),
            vec![(Tick(3840), 127)],
            "片段末尾那记踏板抬起不发声"
        );
        // 调制的断点在工程之外：它自己不出声，但补出来的斜坡仍然停不到长度之后。
        let modulation = lane_events(&events, ExpressionTarget::Modulation);
        assert!(
            modulation.len() > 1,
            "默认值到边界点之间要补点：{modulation:?}"
        );
        assert!(
            modulation.iter().all(|(at, _)| *at < Tick(2 * 3840)),
            "{modulation:?}"
        );
    }

    #[test]
    fn out_of_range_clip_is_not_scheduled() {
        // 工程长度 2 小节，片段整块在 4 小节之后。
        let mut track = Track::new(TrackId(1), "Piano", Instrument::Unloaded);
        let mut clip = Clip::new(ClipId(1), "later", Tick(4 * 3840), Tick(4 * 3840));
        clip.notes.push(Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 100,
            length: Tick(960),
        });
        clip.performance.push(cc(0, 64, 127));
        track.clips.push(clip);
        assert!(
            flatten_track(&track, Tick(2 * 3840)).is_empty(),
            "整块在长度之外的片段连默认状态点都不该有"
        );
        // 长度改回 8 小节，它自然恢复：音符 + 起点状态（延音是用户事件，其余三条是默认值）。
        let events = flatten_track(&track, Tick(8 * 3840));
        assert_eq!(note_events(&events).len(), 2);
        let start = Tick(4 * 3840);
        assert_eq!(
            lane_events(&events, ExpressionTarget::Sustain),
            vec![(start, 127)]
        );
        assert_eq!(
            lane_events(&events, ExpressionTarget::Modulation),
            vec![(start, 0)]
        );
        assert_eq!(
            lane_events(&events, ExpressionTarget::Expression),
            vec![(start, 127)]
        );
        assert_eq!(
            lane_events(&events, ExpressionTarget::PitchBend),
            vec![(start, 0)]
        );
    }

    #[test]
    fn every_clip_starts_with_a_deterministic_state_for_all_four_lanes() {
        let track = track_with_notes(vec![Note {
            at: Tick::ZERO,
            key: 60,
            velocity: 100,
            length: Tick(480),
        }]);
        let events = flatten_track(&track, Tick(8 * 3840));
        let at_clip_start: Vec<EventKind> = events
            .iter()
            .filter(|event| event.at == Tick(3840))
            .map(|event| event.kind)
            .collect();
        assert_eq!(
            at_clip_start,
            vec![
                EventKind::ControlChange {
                    controller: 64,
                    value: 0
                },
                EventKind::ControlChange {
                    controller: 1,
                    value: 0
                },
                EventKind::ControlChange {
                    controller: 11,
                    value: 127
                },
                EventKind::PitchBend { value: 0 },
                EventKind::NoteOn {
                    key: 60,
                    velocity: 100
                },
            ],
            "四条车道都要在片段起点有确定状态，且顺序仍是 CC → 弯音 → NoteOn"
        );
    }

    #[test]
    fn a_later_clip_does_not_inherit_the_previous_clip_state() {
        let mut first = Clip::new(ClipId(1), "a", Tick(0), Tick(3840));
        first.performance = vec![cc(0, 64, 127), cc(0, 1, 100), cc(0, 11, 40), bend(0, 4096)];
        // 第二个片段自己没有任何表情事件：它必须回到四条车道的默认值，
        // 不能继承前一个片段留下的踏板/调制/表情/弯音。
        let second = Clip::new(ClipId(2), "b", Tick(3840), Tick(3840));
        let track = track_with(vec![first, second]);
        let events = flatten_track(&track, Tick(8 * 3840));
        let next = Tick(3840);
        assert_eq!(
            lane_events(&events, ExpressionTarget::Sustain),
            vec![(Tick(0), 127), (next, 0)]
        );
        assert_eq!(
            lane_events(&events, ExpressionTarget::Modulation),
            vec![(Tick(0), 100), (next, 0)]
        );
        assert_eq!(
            lane_events(&events, ExpressionTarget::Expression),
            vec![(Tick(0), 40), (next, 127)]
        );
        assert_eq!(
            lane_events(&events, ExpressionTarget::PitchBend),
            vec![(Tick(0), 4096), (next, 0)]
        );
    }

    #[test]
    fn a_late_first_point_still_gets_the_lane_default_at_the_clip_start() {
        // 踏板第一次踩下在第 1 拍：片段起点必须是“没踩”的确定状态。
        let mut track = track_with_notes(vec![]);
        track.clips[0].performance = vec![cc(960, 64, 127)];
        let events = flatten_track(&track, Tick(8 * 3840));
        assert_eq!(
            lane_events(&events, ExpressionTarget::Sustain),
            vec![(Tick(3840), 0), (Tick(4800), 127)],
            "延音是开关：只补一个起点状态，不补中间值"
        );
    }

    #[test]
    fn a_user_event_at_the_clip_start_is_not_overwritten_by_a_default() {
        let mut track = track_with_notes(vec![]);
        track.clips[0].performance = vec![cc(0, 64, 127), cc(0, 11, 30), bend(0, -2048)];
        let events = flatten_track(&track, Tick(8 * 3840));
        let at_clip_start: Vec<EventKind> = events
            .iter()
            .filter(|event| event.at == Tick(3840))
            .map(|event| event.kind)
            .collect();
        assert_eq!(
            at_clip_start,
            vec![
                EventKind::ControlChange {
                    controller: 64,
                    value: 127
                },
                EventKind::ControlChange {
                    controller: 11,
                    value: 30
                },
                // 只有没有用户事件的调制车道补了默认值，且保持插入顺序。
                EventKind::ControlChange {
                    controller: 1,
                    value: 0
                },
                EventKind::PitchBend { value: -2048 },
            ]
        );
    }

    #[test]
    fn split_halves_play_the_same_continuous_ramp_across_the_cut() {
        // 三条连续车道的斜坡都跨在 480 上：拆开后两段各自播放必须是同一条斜坡。
        let performance = vec![
            cc(0, 1, 0),
            cc(960, 1, 127),
            cc(0, 11, 127),
            cc(960, 11, 0),
            bend(0, 0),
            bend(960, 4096),
        ];
        let (left, right) = crate::performance::split_at(&performance, Tick(480));
        let mut left_clip = Clip::new(ClipId(1), "left", Tick(0), Tick(480));
        left_clip.performance = left;
        // 右段长到 1920（原片段总长），最后一个断点在它内部，不贴边。
        let mut right_clip = Clip::new(ClipId(2), "right", Tick(480), Tick(1440));
        right_clip.performance = right;
        let track = track_with(vec![left_clip, right_clip]);
        let events = flatten_track(&track, Tick(8 * 3840));

        let cut = Tick(480);
        for (target, cut_value, start_value, end_value, rising) in [
            (ExpressionTarget::Modulation, 64, 0, 127, true),
            (ExpressionTarget::Expression, 64, 127, 0, false),
            (ExpressionTarget::PitchBend, 2048, 0, 4096, true),
        ] {
            let values = lane_events(&events, target);
            let at_cut: Vec<(Tick, i16)> = values
                .iter()
                .filter(|(at, _)| *at == cut)
                .copied()
                .collect();
            assert_eq!(
                at_cut,
                vec![(cut, cut_value)],
                "{target:?}: 切点值必须只出现一次（左段末尾的斜坡终点不发声）：{values:?}"
            );
            assert_eq!(values.first(), Some(&(Tick(0), start_value)), "{target:?}");
            assert_eq!(values.last(), Some(&(Tick(960), end_value)), "{target:?}");
            assert!(
                values.windows(2).all(|pair| if rising {
                    pair[0].1 <= pair[1].1
                } else {
                    pair[0].1 >= pair[1].1
                }),
                "{target:?}: 拆开后整条斜坡必须单调：{values:?}"
            );
            assert!(
                values.iter().any(|(at, _)| *at > Tick(420) && *at < cut),
                "{target:?}: 左段要一路补到切点，不能停在起点值上等跳：{values:?}"
            );
        }
    }

    #[test]
    fn project_flatten_keeps_track_order() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 2);
        project.tracks.push(track_with_notes(vec![]));
        project
            .tracks
            .push(Track::new(TrackId(2), "Bass", Instrument::Unloaded));
        let flat = flatten_project(&project);
        assert_eq!(flat.len(), 2);
        assert_eq!(flat[0].track_id, TrackId(1));
        assert_eq!(flat[1].track_id, TrackId(2));
    }
}
