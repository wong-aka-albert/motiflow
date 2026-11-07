//! 把工程片段摊平成有绝对 tick 的事件序列。
//!
//! 这是纯函数，音频线程只消费结果。事件排序规则是硬约束：
//! **同一 tick 上 note-off 在 note-on 之前**，否则同音重复时会把新音关掉。

use crate::project::{Project, Track, TrackId};
use crate::time::Tick;

/// 事件类型。`NoteOff` 必须排在 `NoteOn` 前面，见模块注释。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum EventKind {
    NoteOff = 0,
    NoteOn = 1,
}

/// 一个带绝对位置的事件。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TimedEvent {
    pub at: Tick,
    pub kind: EventKind,
    pub key: u8,
    pub velocity: u8,
}

/// 一轨摊平后的事件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackEvents {
    pub track_id: TrackId,
    pub events: Vec<TimedEvent>,
}

/// 把一轨的所有片段摊平成绝对时间事件，**按工程长度裁剪**。
///
/// - 音符号/力度做 MIDI 范围限制；
/// - 零长度音符至少保留 1 tick；
/// - 起点在工程长度之外的音符整只丢掉；跨过结尾的音符在结尾处 note-off；
/// - 片段边界（`clip.length`）不在这里裁——那是 P2 的事。
pub fn flatten_track(track: &Track, length: Tick) -> Vec<TimedEvent> {
    let mut events = Vec::new();
    if length <= Tick::ZERO {
        return events;
    }
    for clip in &track.clips {
        if clip.start >= length {
            continue;
        }
        for note in &clip.notes {
            let at = clip.start + note.at;
            if at >= length {
                continue;
            }
            let end = (at + Tick(note.length.0.max(1))).min(length);
            let key = note.key;
            let velocity = note.velocity.clamp(1, 127);
            events.push(TimedEvent {
                at,
                kind: EventKind::NoteOn,
                key,
                velocity,
            });
            events.push(TimedEvent {
                at: end,
                kind: EventKind::NoteOff,
                key,
                velocity: 0,
            });
        }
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

fn sort_events(events: &mut [TimedEvent]) {
    events.sort_by_key(|event| (event.at.0, event.kind as u8, event.key, event.velocity));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Clip, ClipId, Instrument, Note, Track, TrackId};
    use crate::time::{Tick, TimeSignature};

    fn track_with_notes(notes: Vec<Note>) -> Track {
        let mut track = Track::new(TrackId(1), "Piano", Instrument::Unloaded);
        let mut clip = Clip::new(ClipId(1), "Clip", Tick(3840), Tick(4 * 3840));
        clip.notes = notes;
        track.clips.push(clip);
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
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].at, Tick(4800));
        assert_eq!(events[0].kind, EventKind::NoteOn);
        assert_eq!(events[0].velocity, 127);
        assert_eq!(events[1].at, Tick(5280));
        assert_eq!(events[1].kind, EventKind::NoteOff);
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
        assert_eq!(at_4800[0].kind, EventKind::NoteOff);
        assert_eq!(at_4800[1].kind, EventKind::NoteOn);
    }

    #[test]
    fn zero_length_note_still_gets_off() {
        let track = track_with_notes(vec![Note {
            at: Tick(10),
            key: 64,
            velocity: 0,
            length: Tick(0),
        }]);
        let events = flatten_track(&track, Tick(8 * 3840));
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].velocity, 1);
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

        let events = flatten_track(&track, Tick(2 * 3840));

        assert_eq!(events.len(), 2, "范围外的音符不该出声");
        assert_eq!(events[0].at, Tick(6720));
        assert_eq!(events[0].kind, EventKind::NoteOn);
        assert_eq!(events[1].at, Tick(7680), "跨过结尾的音符在结尾 note-off");
        assert_eq!(events[1].kind, EventKind::NoteOff);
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
