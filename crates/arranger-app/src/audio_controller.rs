//! 音频侧如何理解一次编辑。
//!
//! 编辑函数只报**事实**（`ChangeSet`），「要不要重建引擎」由这里回答——
//! 这个判断不能写在 `edit/*` 里，否则编辑函数就开始描述策略了。
//!
//! 现在的映射（`docs/BASELINE_PLAN.md` B.7）：
//!
//! | 事实 | 动作 |
//! |---|---|
//! | 整份工程换了 / 音符 / 片段 / 轨道增删 / 工程长度 | 重建 |
//! | 速度 / 拍号 / 循环区间 / 轨道改名 | 实时字段，不重建 |
//! | 调性 | 音频侧不关心 |
//!
//! 重建由调用方攒到帧末再执行一次：同一帧里连做几次结构编辑只重建一次。

use crate::edit::{ChangeSet, TrackChange};

/// 音频侧该做多大的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AudioSync {
    /// 音频侧不用动。
    Nothing,
    /// 只更新实时字段（速度/拍号/循环/名字），不重载音源。
    Realtime,
    /// 整份工程重新装进引擎。
    Rebuild,
}

/// 按 `ChangeSet` 判断这次改动该同步到什么程度。
pub fn plan(changes: &ChangeSet) -> AudioSync {
    if changes.is_empty() {
        return AudioSync::Nothing;
    }
    if changes.project_replaced
        || !changes.notes.is_empty()
        || !changes.clips.is_empty()
        || changes.project_length
    {
        return AudioSync::Rebuild;
    }
    // 轨道的增删要重排调度表；改名只影响快照里的字符串。
    if changes.tracks.iter().any(|change| {
        matches!(
            change,
            TrackChange::Added { .. }
                | TrackChange::Removed { .. }
                | TrackChange::InstrumentChanged { .. }
        )
    }) {
        return AudioSync::Rebuild;
    }
    if changes.tempo_map || changes.meter_map || changes.loop_range || !changes.tracks.is_empty() {
        return AudioSync::Realtime;
    }
    // 调性只影响显示和存盘。
    AudioSync::Nothing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{ChangeSet, ClipChange, NoteChange, TrackChange};
    use arranger_core::project::{ClipId, ClipRef, TrackId};

    fn clip() -> ClipRef {
        ClipRef {
            track: TrackId(1),
            clip: ClipId(10),
        }
    }

    #[test]
    fn an_empty_changeset_asks_for_nothing() {
        assert_eq!(plan(&ChangeSet::default()), AudioSync::Nothing);
    }

    #[test]
    fn key_changes_do_not_reach_the_engine() {
        let changes = ChangeSet {
            key: true,
            ..Default::default()
        };
        assert_eq!(plan(&changes), AudioSync::Nothing);
    }

    #[test]
    fn note_edits_rebuild() {
        let changes = ChangeSet {
            notes: vec![NoteChange {
                clip: ClipId(10),
                selection_invalidated: false,
            }],
            ..Default::default()
        };
        assert_eq!(plan(&changes), AudioSync::Rebuild);
    }

    #[test]
    fn clip_add_and_remove_rebuild() {
        for change in [
            ClipChange::Added { at: clip() },
            ClipChange::Removed { from: clip() },
        ] {
            let changes = ChangeSet {
                clips: vec![change],
                ..Default::default()
            };
            assert_eq!(plan(&changes), AudioSync::Rebuild, "{change:?}");
        }
    }

    #[test]
    fn track_add_and_remove_rebuild_but_rename_does_not() {
        let added = ChangeSet {
            tracks: vec![TrackChange::Added { id: TrackId(1) }],
            ..Default::default()
        };
        let removed = ChangeSet {
            tracks: vec![TrackChange::Removed { id: TrackId(1) }],
            ..Default::default()
        };
        let renamed = ChangeSet {
            tracks: vec![TrackChange::Renamed { id: TrackId(1) }],
            ..Default::default()
        };
        assert_eq!(plan(&added), AudioSync::Rebuild);
        assert_eq!(plan(&removed), AudioSync::Rebuild);
        assert_eq!(plan(&renamed), AudioSync::Realtime);
    }

    #[test]
    fn tempo_meter_and_loop_are_realtime() {
        for changes in [
            ChangeSet {
                tempo_map: true,
                ..Default::default()
            },
            ChangeSet {
                meter_map: true,
                ..Default::default()
            },
            ChangeSet {
                loop_range: true,
                ..Default::default()
            },
        ] {
            assert_eq!(plan(&changes), AudioSync::Realtime);
        }
    }

    #[test]
    fn undo_rebuilds_because_the_whole_project_was_swapped() {
        let changes = ChangeSet::replaced_everything(Some(clip()));
        assert_eq!(plan(&changes), AudioSync::Rebuild);
    }
}
