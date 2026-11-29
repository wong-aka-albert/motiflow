//! 纯编辑函数：只改工程，别的事一概不做。
//!
//! 三条硬规矩（`docs/BASELINE_PLAN.md` B.3）：
//!
//! 1. **不压撤销、不改选择、不碰音频、不写状态栏**——那些是调用方的事；
//! 2. 目标不存在 / 越界 / 重叠 → [`EditError`]，不静默返回 `false`；
//!    `EditError` 的 `Display` 就是给用户看的那句话，UI 不再写 match 表；
//! 3. 返回的 [`ChangeSet`] 必须与实际改动一致——它描述**事实**，不描述策略
//!    （没有 `ClearSelection` / `RebuildAudio` 这种指令）。
//!
//! 出错时函数保证不改工程（先校验、后动手），上层再拿工作副本兜一层。

use std::fmt;

use motiflow_core::project::{ClipId, ClipRef, TrackId};

pub mod automation;
pub mod clips;
pub mod markers;
pub mod notes;
pub mod performance;
pub mod project;
pub mod tracks;

/// 一次编辑实际改了哪些东西。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeSet {
    pub notes: Vec<NoteChange>,
    /// 片段内的 CC / Pitch Bend 变了。音频侧要重建调度表。
    pub performance: Vec<PerformanceChange>,
    pub clips: Vec<ClipChange>,
    /// 只改片段名字：不进音频调度，也不推进 content/placement token。
    /// 不新增 `ClipChange::Renamed`，避免把纯元数据误当成时间线变化。
    pub clip_names: Vec<ClipId>,
    pub tracks: Vec<TrackChange>,
    pub project_length: bool,
    pub tempo_map: bool,
    pub meter_map: bool,
    pub loop_range: bool,
    /// 调性文本变了。不进引擎，只影响显示和存盘。
    pub key: bool,
    /// 段落标记变了。音频侧不关心，但占用撤销、要存盘。
    pub sections: bool,
    /// 和弦标记变了。同上。
    pub chords: bool,
    /// 整份工程被换掉了（撤销 / 重做换快照）。增量描述不再成立，
    /// 音频侧只能整份重建。
    pub project_replaced: bool,
}

impl ChangeSet {
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
            && self.performance.is_empty()
            && self.clips.is_empty()
            && self.clip_names.is_empty()
            && self.tracks.is_empty()
            && !self.project_length
            && !self.tempo_map
            && !self.meter_map
            && !self.loop_range
            && !self.key
            && !self.sections
            && !self.chords
            && !self.project_replaced
    }

    /// 合并同一事务里多个领域步骤的事实。是否真的产生提交仍由 Session 比较
    /// 完整工作副本决定；相互抵消的多步操作不会因为这里非空而制造空撤销层。
    pub fn merge(&mut self, mut other: Self) {
        self.notes.append(&mut other.notes);
        self.performance.append(&mut other.performance);
        self.clips.append(&mut other.clips);
        self.clip_names.append(&mut other.clip_names);
        self.tracks.append(&mut other.tracks);
        self.project_length |= other.project_length;
        self.tempo_map |= other.tempo_map;
        self.meter_map |= other.meter_map;
        self.loop_range |= other.loop_range;
        self.key |= other.key;
        self.sections |= other.sections;
        self.chords |= other.chords;
        self.project_replaced |= other.project_replaced;
    }

    /// 只报「哪个片段的音符变了」。下标是否同时失效由调用方按自己的语义决定。
    pub fn notes_changed(clip: ClipId) -> Self {
        Self {
            notes: vec![NoteChange {
                clip,
                selection_invalidated: false,
            }],
            ..Default::default()
        }
    }

    /// 只报「哪个片段的演奏事件变了」。
    pub fn performance_changed(clip: ClipId) -> Self {
        Self {
            performance: vec![PerformanceChange {
                clip,
                selection_invalidated: false,
            }],
            ..Default::default()
        }
    }

    /// 只报「哪条轨的混音自动化变了」。
    pub fn automation_changed(id: TrackId) -> Self {
        Self {
            tracks: vec![TrackChange::AutomationChanged { id }],
            ..Default::default()
        }
    }

    /// 撤销 / 重做：整份快照换入，片段内下标一律不可信。
    pub fn replaced_everything(editor_clip: Option<ClipRef>) -> Self {
        Self {
            project_replaced: true,
            notes: editor_clip
                .map(|at| {
                    vec![NoteChange {
                        clip: at.clip,
                        selection_invalidated: true,
                    }]
                })
                .unwrap_or_default(),
            performance: editor_clip
                .map(|at| {
                    vec![PerformanceChange {
                        clip: at.clip,
                        selection_invalidated: true,
                    }]
                })
                .unwrap_or_default(),
            ..Default::default()
        }
    }
}

/// 演奏事件变化。`selection_invalidated` = 车道里的选中下标已经不能代表原来那批事件。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PerformanceChange {
    pub clip: ClipId,
    pub selection_invalidated: bool,
}

/// 音符变化。**只有下标确实失效时才 push**——没失效就不出现，
/// 免得每个编辑函数都要判一次。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteChange {
    pub clip: ClipId,
    /// 片段内下标已经不能代表原来选中的那批音符（删除 / 撤销换快照）。
    pub selection_invalidated: bool,
}

/// 片段变化。**只列现在真会报的种类**——没实现的动作不在这里占位，
/// 免得读代码的人以为早就有增量同步了。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipChange {
    Added {
        at: ClipRef,
    },
    Removed {
        from: ClipRef,
    },
    /// 同一个 ClipRef 保留，音频源文件、源帧窗口或淡入淡出发生变化。
    AudioChanged {
        at: ClipRef,
    },
    /// 起点或所属轨道改变；`at` 是提交后的引用，跨轨移动也保留同一个 ClipId。
    Moved {
        at: ClipRef,
    },
    /// 片段的时间线长度改变；普通内容替换不会产生这个事实。
    Resized {
        at: ClipRef,
    },
    /// 拆成左右两块。`left` 和 `source` 是同一块（ID 不变），分开列出是为了
    /// 让「谁变成了谁」在报告里读得出来，不用去翻拆分规则。
    Split {
        source: ClipRef,
        left: ClipRef,
        right: ClipRef,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackChange {
    Added {
        id: TrackId,
    },
    Removed {
        id: TrackId,
    },
    Renamed {
        id: TrackId,
    },
    /// 换了音源。引擎必须重载这一轨的采样器，所以算结构变化。
    InstrumentChanged {
        id: TrackId,
    },
    /// 音量/声像/静音/独奏变了：实时下发，不重载采样器。
    MixChanged {
        id: TrackId,
    },
    /// 录音准备变了。只影响监听和存盘。
    ArmedChanged {
        id: TrackId,
    },
    /// 轨道颜色变了。只影响显示和存盘，音频侧不重建。
    ColorChanged {
        id: TrackId,
    },
    /// 混音自动化（音量/声像）变了。走无锁快照实时下发给音频线程，
    /// 不重建引擎；拖动断点时声音可以连续跟着走。
    AutomationChanged {
        id: TrackId,
    },
    /// 音频轨输入来源变了。只影响下一次录音，不碰引擎。
    AudioInputChanged {
        id: TrackId,
    },
    /// 换了 `Vec` 里的位置。ID 不变、内容不变，但混音顺序变了，
    /// 所以音频侧要按新顺序重排调度表。
    Reordered {
        id: TrackId,
    },
}

/// 编辑失败。`Display` 直接是状态栏里那句话。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError {
    /// 片段没了（撤销 / 别的窗口改过 / 调用方算错了下标）。
    ClipMissing(ClipRef),
    TrackMissing(TrackId),
    /// 片段内下标越界，`index` 是第一个越界的那个。
    NoteOutOfRange {
        at: ClipRef,
        index: usize,
    },
    /// 演奏事件下标越界，或指到了别的车道。
    PerformanceOutOfRange {
        at: ClipRef,
        index: usize,
    },
    /// 演奏事件内容不合法（值域/负 tick/车道混用）。`Display` 直接给用户看。
    InvalidPerformance(String),
    /// 轨道自动化内容不合法（负 tick、非有限值、越界、未排序）。
    InvalidAutomation(String),
    /// 音符更新的目标值不合法（长度/力度/音高/位置越界，或多选改位置）。
    /// `Display` 直接给用户看。
    InvalidNoteUpdate(String),
    /// 音量/声像不是有限值或超出合法范围（0..=1 / -1..=1）。携带字段名。
    InvalidMixValue(&'static str),
    /// 想用的 ID 已经被占了：撞了的话音频层按 ID 索引会指向别人。
    DuplicateClipId(ClipId),
    /// 时间线长度必须为正。
    InvalidClipLength(ClipRef),
    /// 新摆放必须完整位于当前工程范围内；Agent 不用隐式延长工程。
    ClipOutsideProject(ClipRef),
    /// 音频改长不能超过源文件剩余帧，不能静默夹到素材末尾。
    AudioSourceOutOfRange(ClipRef),
    /// 非空音频没有合法采样率，不能按 1 Hz 猜测并改写源帧。
    InvalidAudioSampleRate(ClipRef),
    /// 这一小节已经有一块片段了（同一轨同时只该有一块在响）。
    ClipOverlap {
        bar: i64,
        name: String,
        /// 目标轨上真正挡住本次编辑的片段，供外部 API 返回稳定定位。
        blocking: ClipRef,
    },
    /// 音频片段进了 MIDI 轨，或 MIDI 片段进了音频轨。
    ClipKindMismatch {
        track: TrackId,
        audio: bool,
    },
    /// 想给音频轨挂音源。音频轨没有 MIDI 输入，挂了也不会响。
    AudioTrackHasNoInstrument(TrackId),
    /// 拆分点不在片段内部：`start < cut < end` 不成立（切在边上等于没切）。
    SplitOutsideClip {
        at: ClipRef,
        cut: motiflow_core::time::Tick,
    },
    DuplicateTrackId(TrackId),
    /// 轨道 uid 撞了：插件 state / 保留池按 uid 索引，撞了指错人。
    DuplicateTrackUid(u64),
    /// 单调 uid 游标已经耗尽；拒绝回绕，避免新轨道继承历史插件 state。
    TrackUidExhausted,
    /// 速度不是有限数（NaN / inf）。
    InvalidTempo,
    /// 已有工程的速度表结构非法；音频换算前必须拒绝，不能索引空表。
    InvalidTempoMap,
    /// 整表重建速度点失败。规则只在 `edit::project::normalize_tempo_points` 里。
    InvalidTempoPoints(project::TempoPointsError),
    /// 拍号非法（分子 0、分母不是 2 的幂……见 `TimeSignature::is_valid`）。
    InvalidTimeSignature,
    /// 拍号变化点不在工程的小节线上（负数或小节中间）。
    MeterChangeOffBarLine,
    /// 整表重建拍号点失败。规则只在 `edit::project::meter_map_from_points` 里。
    InvalidMeterPoints(project::MeterPointsError),
    /// 设置循环区间被拒（起点为负 / 终点不在起点之后 / 终点越界）。
    InvalidLoopRange(project::LoopRangeIssue),
    /// 工程长度不在 `MIN_PROJECT_BARS..=MAX_PROJECT_BARS` 小节之间。
    InvalidProjectLength(i64),
    /// 这个位置放不下段落标记（越界，或这一小节已经有段落）。
    AddSectionRejected,
    /// 这个位置放不下和弦（越界或和已有和弦叠上了）。
    AddChordRejected,
    SectionMissing(usize),
    ChordMissing(usize),
    /// 拖动 / 录音还没收尾，一次性编辑被拒。
    ///
    /// 这不是「程序写错了」而是「用户现在不能这么做」：发布版也必须有这句话，
    /// 否则拖动中按 Delete 会把手势劈成两段，撤销顺序从此对不上。
    Busy,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClipMissing(at) => write!(f, "片段已不存在（{}:{}）", at.track.0, at.clip.0),
            Self::TrackMissing(id) => write!(f, "轨道已不存在（{}）", id.0),
            Self::NoteOutOfRange { at, index } => write!(
                f,
                "音符下标越界（{}:{} 上第 {index} 个）",
                at.track.0, at.clip.0
            ),
            Self::PerformanceOutOfRange { at, index } => write!(
                f,
                "表情事件下标越界（{}:{} 上第 {index} 个）",
                at.track.0, at.clip.0
            ),
            Self::InvalidPerformance(reason) => write!(f, "表情事件不合法：{reason}"),
            Self::InvalidAutomation(reason) => write!(f, "轨道自动化不合法：{reason}"),
            Self::InvalidNoteUpdate(reason) => write!(f, "音符更新不合法：{reason}"),
            Self::InvalidMixValue(field) => {
                write!(
                    f,
                    "{field} 不是有限值或超出合法范围（volume 0..=1 / pan -1..=1）"
                )
            }
            Self::InvalidClipLength(at) => {
                write!(f, "片段 {} 的长度必须大于 0", at.clip.0)
            }
            Self::ClipOutsideProject(at) => {
                write!(f, "片段 {} 必须完整位于工程范围内", at.clip.0)
            }
            Self::AudioSourceOutOfRange(at) => {
                write!(f, "片段 {} 的改长超出音频素材剩余范围", at.clip.0)
            }
            Self::InvalidAudioSampleRate(at) => {
                write!(f, "音频片段 {} 的采样率为 0，无法安全换算", at.clip.0)
            }
            Self::DuplicateClipId(id) => write!(f, "片段 ID 已被占用（{}）", id.0),
            Self::ClipOverlap { bar, name, .. } => {
                write!(f, "第 {bar} 小节已有「{name}」，先删掉它或换个位置")
            }
            Self::ClipKindMismatch { track, audio } => {
                if *audio {
                    write!(f, "轨道 {} 是 MIDI 轨，不能放音频片段", track.0)
                } else {
                    write!(f, "轨道 {} 是音频轨，只能放音频片段", track.0)
                }
            }
            Self::AudioTrackHasNoInstrument(track) => {
                write!(f, "轨道 {} 是音频轨，不能挂音源", track.0)
            }
            Self::SplitOutsideClip { .. } => {
                write!(f, "拆分点不在片段内部：先把播放头放进片段里")
            }
            Self::DuplicateTrackId(id) => write!(f, "轨道 ID 已被占用（{}）", id.0),
            Self::DuplicateTrackUid(uid) => write!(f, "轨道 uid 已被占用（{uid}）"),
            Self::TrackUidExhausted => write!(f, "轨道 uid 空间已耗尽，不能安全新建轨道"),
            Self::InvalidTempo => write!(f, "速度必须是有限数"),
            Self::InvalidTempoMap => {
                write!(f, "速度表为空、顺序非法或含非正/非有限 BPM")
            }
            Self::InvalidTempoPoints(error) => write!(f, "{error}"),
            Self::InvalidTimeSignature => write!(f, "拍号不合法"),
            Self::MeterChangeOffBarLine => write!(f, "拍号变化点必须放在小节线上"),
            Self::InvalidMeterPoints(error) => write!(f, "{error}"),
            Self::InvalidLoopRange(issue) => write!(f, "{issue}"),
            Self::InvalidProjectLength(bars) => write!(
                f,
                "工程长度要在 {}–{} 小节之间（输入 {bars}）",
                motiflow_core::project::MIN_PROJECT_BARS,
                motiflow_core::project::MAX_PROJECT_BARS
            ),
            Self::AddSectionRejected => write!(f, "这个位置放不下段落标记"),
            Self::AddChordRejected => write!(f, "这个位置放不下和弦（越界或已有一块）"),
            Self::SectionMissing(index) => write!(f, "段落标记已不存在（第 {index} 个）"),
            Self::ChordMissing(index) => write!(f, "和弦标记已不存在（第 {index} 个）"),
            Self::Busy => write!(f, "正在拖动或录音，先收尾再操作"),
        }
    }
}

impl std::error::Error for EditError {}

/// 测试用的小工具：造一个带轨和片段的工程。
#[cfg(test)]
pub(crate) mod testing {
    use motiflow_core::project::{Clip, ClipId, ClipRef, Instrument, Project, Track, TrackId};
    use motiflow_core::time::{Tick, TimeSignature};

    /// 一条轨，每块片段 1 小节、首尾相接。
    pub fn project_with(track: TrackId, clips: &[ClipId]) -> Project {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut t = Track::new(track, "T", Instrument::Unloaded);
        for (index, id) in clips.iter().enumerate() {
            t.clips
                .push(Clip::new(*id, "c", Tick(index as i64 * 3840), Tick(3840)));
        }
        project.tracks.push(t);
        project
    }

    pub fn at(track: TrackId, clip: ClipId) -> ClipRef {
        ClipRef { track, clip }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_changeset_reports_empty() {
        assert!(ChangeSet::default().is_empty());
    }

    #[test]
    fn notes_changed_is_not_empty_but_keeps_selection_flag_off() {
        let changes = ChangeSet::notes_changed(ClipId(1));
        assert!(!changes.is_empty());
        assert_eq!(
            changes.notes,
            vec![NoteChange {
                clip: ClipId(1),
                selection_invalidated: false
            }]
        );
    }

    #[test]
    fn display_is_a_sentence_for_the_status_bar() {
        let at = ClipRef {
            track: TrackId(2),
            clip: ClipId(7),
        };
        assert_eq!(
            EditError::ClipMissing(at).to_string(),
            "片段已不存在（2:7）"
        );
        assert_eq!(
            EditError::TrackMissing(TrackId(3)).to_string(),
            "轨道已不存在（3）"
        );
        assert_eq!(
            EditError::NoteOutOfRange { at, index: 4 }.to_string(),
            "音符下标越界（2:7 上第 4 个）"
        );
        assert_eq!(
            EditError::InvalidNoteUpdate("力度必须在 1..=127".to_owned()).to_string(),
            "音符更新不合法：力度必须在 1..=127"
        );
    }
}
