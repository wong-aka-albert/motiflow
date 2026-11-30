//! 工程数据模型。
//!
//! 这里只放「可保存、可测试」的数据：位置一律 [`Tick`]，不出现秒、采样率、
//! 音频设备或线程。音源只保存 SFZ 路径，采样数据永远不进工程文件。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::performance::{
    AutomationState, AutomationTarget, PerformanceEvent, TrackAutomationLane, validate,
    validate_automation,
};
use crate::time::{MeterMap, TempoMap, Tick, TimeSignature};

/// 轨道的稳定 ID。删除/重排轨道后，UI 的选择不能跟着 `Vec` 下标漂移。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TrackId(pub u64);

/// 片段的稳定 ID。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ClipId(pub u64);

/// 指向一个片段：轨 + 片段两个稳定 ID。
///
/// **跨帧状态一律用它**（选中片段、卷帘编辑目标、录音目标）。`Vec` 下标只在
/// 当帧命中测试与绘制里出现——删片段、撤销、排轨道顺序之后，下标会指向别人，
/// 而 `ClipRef` 要么指回同一个片段，要么解析成 `None`。
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ClipRef {
    pub track: TrackId,
    pub clip: ClipId,
}

/// 一轨使用什么音源。
///
/// 轨道默认**没有**音源：新轨道、以及还没导入音色的工程都停在 [`Instrument::Unloaded`]，
/// 剪辑照常可编辑，只是不发声。音源只能通过「导入音源」登记 `.sfz` 后挂上去。
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Instrument {
    /// 还没加载音源。
    Unloaded,
    /// sfizz 采样器。工程只存路径，加载失败时由音频层把轨道标成离线。
    Sfizz { sfz_path: PathBuf },
    /// VST3 乐器（可选 feature）。工程只存模块路径；class ID/state 后续再补。
    Vst3 { plugin_path: PathBuf },
}

impl Instrument {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Unloaded => "None",
            Self::Sfizz { .. } => "SFZ",
            Self::Vst3 { .. } => "VST3",
        }
    }

    /// 有没有挂上音源（离线是引擎侧状态，这里只看工程数据）。
    pub fn is_loaded(&self) -> bool {
        matches!(self, Self::Sfizz { .. } | Self::Vst3 { .. })
    }
}

/// 轨道类型：MIDI（音源 + 音符）或音频（片段 + 采样文件）。
///
/// 类型在**建轨时**决定，不根据片段内容反推：空轨道既可能是 MIDI 也可能是
/// 音频，`kind` 是唯一真相。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum TrackKind {
    #[default]
    Midi,
    Audio,
}

/// 音频轨的输入来源。设备名本身是应用级设置，不进工程。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AudioInputSource {
    #[default]
    Mic,
    /// 系统输出（Windows WASAPI loopback）。
    Loopback,
}

/// 音频片段引用的采样文件。
///
/// `path` 是工程文件相对路径（也允许绝对路径）；`source_frame`/`frames` 是
/// **文件域**的位置，不随 BPM 改变。`Clip.length` 是它换算到 tick 轴的缓存，
/// 由 [`Project::refresh_audio_lengths`] 维护。
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AudioClip {
    pub path: PathBuf,
    /// 从源文件第几帧开始（左裁剪）。
    #[cfg_attr(feature = "serde", serde(default))]
    pub source_frame: u64,
    /// 片段使用多少帧。
    pub frames: u64,
    /// 源文件总帧数（右裁剪的上限）。旧数据没有这个字段时按 `source_frame + frames` 读。
    #[cfg_attr(feature = "serde", serde(default))]
    pub file_frames: u64,
    pub sample_rate: u32,
    pub channels: u16,
    /// 片段增益（dB），-24..=+24。
    #[cfg_attr(feature = "serde", serde(default))]
    pub gain_db: f32,
    /// 时间线长度（tick），由 `frames / sample_rate` 换算。
    #[cfg_attr(feature = "serde", serde(default))]
    pub fade_in: Tick,
    #[cfg_attr(feature = "serde", serde(default))]
    pub fade_out: Tick,
}

impl AudioClip {
    /// 手动在时间线上建立的空白音频区域。它还没有源文件，长度由 `Clip.length` 决定；
    /// 第一次补录后才获得真实采样与采样率。
    pub fn empty() -> Self {
        Self {
            path: PathBuf::new(),
            source_frame: 0,
            frames: 0,
            file_frames: 0,
            sample_rate: 0,
            channels: 1,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.frames == 0 && self.path.as_os_str().is_empty()
    }

    pub fn duration_sec(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames as f64 / f64::from(self.sample_rate)
        }
    }

    pub fn end_frame(&self) -> Option<u64> {
        self.source_frame.checked_add(self.frames)
    }
}

/// 片段内的音符。`at` 与 `length` 都相对片段起点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Note {
    pub at: Tick,
    pub key: u8,
    pub velocity: u8,
    pub length: Tick,
}

impl Note {
    /// 音符结束位置（片段内坐标）。长度至少 1 tick，避免零长度音符。
    pub fn end(&self) -> Tick {
        self.at + Tick(self.length.0.max(1))
    }
}

/// 一个 MIDI/音频片段。
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Clip {
    pub id: ClipId,
    pub name: String,
    pub start: Tick,
    pub length: Tick,
    pub notes: Vec<Note>,
    /// 通道上的演奏事件（CC / Pitch Bend），时间相对片段起点。
    #[cfg_attr(feature = "serde", serde(default))]
    pub performance: Vec<PerformanceEvent>,
    /// 音频片段。`Some` 时 `notes`/`performance` 必须为空。
    #[cfg_attr(feature = "serde", serde(default))]
    pub audio: Option<AudioClip>,
}

impl Clip {
    pub fn new(id: ClipId, name: impl Into<String>, start: Tick, length: Tick) -> Self {
        Self {
            id,
            name: name.into(),
            start,
            length,
            notes: Vec::new(),
            performance: Vec::new(),
            audio: None,
        }
    }

    pub fn new_audio(
        id: ClipId,
        name: impl Into<String>,
        start: Tick,
        length: Tick,
        audio: AudioClip,
    ) -> Self {
        Self {
            id,
            name: name.into(),
            start,
            length,
            notes: Vec::new(),
            performance: Vec::new(),
            audio: Some(audio),
        }
    }

    pub fn is_audio(&self) -> bool {
        self.audio.is_some()
    }

    pub fn end(&self) -> Tick {
        self.start + self.length
    }
}

/// 一条轨道。
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Track {
    pub id: TrackId,
    /// 跨会话稳定的轨道身份。`TrackId` 是运行期引用，删掉最大号轨后
    /// `next_track_id` 会复用同一个值；插件 state、保留池必须用 `uid` 做键。
    /// 旧工程没有这个字段时由 [`Project::ensure_ids`] 补齐。
    #[cfg_attr(feature = "serde", serde(default))]
    pub uid: u64,
    pub name: String,
    /// `0xRRGGBB`，UI 用。
    pub color: u32,
    /// MIDI 或音频。旧工程没有这个字段时默认 MIDI。
    #[cfg_attr(feature = "serde", serde(default))]
    pub kind: TrackKind,
    /// 音频轨的输入来源（MIDI 轨忽略）。
    #[cfg_attr(feature = "serde", serde(default))]
    pub input: AudioInputSource,
    /// 音频轨输入监听（默认关，防啸叫）。
    #[cfg_attr(feature = "serde", serde(default))]
    pub monitor: bool,
    pub instrument: Instrument,
    /// 0.0..=1.0。推子位置。
    pub volume: f32,
    /// -1.0（左）..=1.0（右）。
    pub pan: f32,
    pub muted: bool,
    pub solo: bool,
    pub armed: bool,
    pub clips: Vec<Clip>,
    /// 混音自动化（工程绝对 tick）。时间线在编排区，不随片段移动。
    #[cfg_attr(feature = "serde", serde(default))]
    pub automation: Vec<TrackAutomationLane>,
}

impl Track {
    pub fn new(id: TrackId, name: impl Into<String>, instrument: Instrument) -> Self {
        Self {
            id,
            uid: 0,
            name: name.into(),
            color: 0x7aa2f7,
            kind: TrackKind::Midi,
            input: AudioInputSource::Mic,
            monitor: false,
            instrument,
            volume: 0.8,
            pan: 0.0,
            muted: false,
            solo: false,
            armed: false,
            clips: Vec::new(),
            automation: Vec::new(),
        }
    }

    /// 新建一条音频轨。音频轨不挂音源；输入默认麦克风。
    pub fn new_audio(id: TrackId, name: impl Into<String>) -> Self {
        let mut track = Self::new(id, name, Instrument::Unloaded);
        track.kind = TrackKind::Audio;
        // 录音/导入的默认回放从 0 dB 开始；用户仍可显式拉低推子。
        track.volume = 1.0;
        track
    }

    pub fn is_audio(&self) -> bool {
        self.kind == TrackKind::Audio
    }

    /// 这条轨只接受哪种片段。
    pub fn accepts_audio(&self) -> bool {
        self.kind == TrackKind::Audio
    }

    /// 有任意轨道 solo 时，只有 solo 轨可听。
    pub fn is_audible(&self, any_solo: bool) -> bool {
        !self.muted && (!any_solo || self.solo)
    }

    /// 按 `ClipId` 找片段下标。只给当帧命中/绘制用，不要存起来。
    pub fn clip_index(&self, id: ClipId) -> Option<usize> {
        self.clips.iter().position(|clip| clip.id == id)
    }

    pub fn clip(&self, id: ClipId) -> Option<&Clip> {
        self.clips.iter().find(|clip| clip.id == id)
    }

    pub fn clip_mut(&mut self, id: ClipId) -> Option<&mut Clip> {
        self.clips.iter_mut().find(|clip| clip.id == id)
    }

    /// 某条自动化车道；没有就是 `None`（推子/声像直接生效）。
    pub fn automation_lane(&self, target: AutomationTarget) -> Option<&TrackAutomationLane> {
        self.automation.iter().find(|lane| lane.target == target)
    }

    pub fn automation_lane_mut(
        &mut self,
        target: AutomationTarget,
    ) -> Option<&mut TrackAutomationLane> {
        self.automation
            .iter_mut()
            .find(|lane| lane.target == target)
    }

    /// 播放到 `at` 时自动化接管的值。没点/没车道返回 `None`，由推子决定。
    ///
    /// **优先级规则（X4）**：车道有点时，Read 模式用自动化值覆盖推子值；
    /// 推子仍保存用户的手工基准值，不会因为播放经过断点而被改写。
    pub fn automation_at(&self, at: Tick) -> AutomationState {
        AutomationState {
            volume: self
                .automation_lane(AutomationTarget::Volume)
                .and_then(|lane| lane.value_at(at)),
            pan: self
                .automation_lane(AutomationTarget::Pan)
                .and_then(|lane| lane.value_at(at)),
        }
    }

    /// 与 `[start, end)` 重叠的片段（返回它的 ID）。`ignore` 排除拖动中的自己。
    ///
    /// **半开区间**：首尾相接不算重叠——两块片段紧挨着是正常排布，不是冲突。
    /// 空区间（`end <= start`）不跟任何东西冲突。
    ///
    /// 这一条是「同一轨上同时只该有一块片段在响」的唯一判定，
    /// 粘贴、拖动、录音都问它，不要各自写一遍。
    pub fn clip_overlapping(
        &self,
        start: Tick,
        end: Tick,
        ignore: Option<ClipId>,
    ) -> Option<ClipId> {
        if end <= start {
            return None;
        }
        self.clips
            .iter()
            .filter(|clip| Some(clip.id) != ignore)
            .find(|clip| clip.start < end && start < clip.end())
            .map(|clip| clip.id)
    }
}

/// 段落标记。只用于编排区，不参与调度。
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Section {
    pub start: Tick,
    pub length: Tick,
    pub name: String,
}

impl Section {
    /// 段落终点（不包含终点 tick）。
    pub fn end(&self) -> Tick {
        Tick(self.start.0.saturating_add(self.length.0.max(1)))
    }
}

/// 和弦标记。只用于编排区，不参与调度。
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Chord {
    pub at: Tick,
    pub length: Tick,
    pub symbol: String,
}

/// 十二个半音的显示名（用升号；工程里不区分等音，`Db` 统一写 `C#`）。
pub const KEY_ROOTS: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// 工程调性：12 个根音 × 大调/小调。
///
/// **不参与调度/音频**：它是编排区的注释，也是以后「卷帘只显示音阶内音符 /
/// 按调推荐和弦」的锚点。工程文件里仍然只存一段显示文本（`Project::key`），
/// 这样旧工程不用迁移；[`Key::parse`] 负责把文本读回结构化值。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// 0 = C, 1 = C#, … 11 = B。
    pub root: u8,
    /// true = 小调，false = 大调。
    pub minor: bool,
}

impl Key {
    /// 根音越界返回 `None`（不做取模，避免手改工程后静默变成另一个调）。
    pub fn new(root: u8, minor: bool) -> Option<Self> {
        (root < 12).then_some(Self { root, minor })
    }

    pub fn label(&self) -> String {
        format!(
            "{} {}",
            KEY_ROOTS[(self.root as usize).min(11)],
            if self.minor { "小调" } else { "大调" }
        )
    }

    /// 这个 MIDI 音高在不在调内音阶里（自然大调 / 自然小调）。
    ///
    /// 卷帘用它给行上色。只认自然小调：和声/旋律小调需要额外状态，MVP 不做。
    pub fn in_scale(&self, pitch: u8) -> bool {
        const MAJOR: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];
        const MINOR: [u8; 7] = [0, 2, 3, 5, 7, 8, 10];
        let steps = if self.minor { &MINOR } else { &MAJOR };
        let pc = i32::from(pitch % 12);
        let root = i32::from(self.root);
        steps
            .iter()
            .any(|step| (root + i32::from(*step)).rem_euclid(12) == pc)
    }

    /// 解析工程里存的显示文本（`"A 小调"`）。空串/未设置/无法识别都返回 `None`。
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let (root, mode) = text.split_once(char::is_whitespace)?;
        let root = KEY_ROOTS
            .iter()
            .position(|candidate| candidate.eq_ignore_ascii_case(root.trim()))?
            as u8;
        let minor = match mode.trim() {
            "小调" => true,
            "大调" => false,
            _ => return None,
        };
        Self::new(root, minor)
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label())
    }
}

/// 一个完整工程。
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Project {
    /// 下一次分配的轨道 uid。旧工程加载时由 [`Project::ensure_ids`] 补齐。
    #[cfg_attr(feature = "serde", serde(default))]
    pub next_track_uid: u64,
    /// 最近一次显式保存时插件状态 manifest 的代号。打开工程时用它判断
    /// state 和工程文件是不是同一次保存；旧工程/没保存过插件状态时为空。
    #[cfg_attr(feature = "serde", serde(default))]
    pub audio_state_txn: Option<String>,
    /// 跨文件名/移动稳定存在的工程身份。插件状态目录按它反查，工程改名
    /// 后仍能找到旧 state；旧工程为空，第一次保存时补。
    #[cfg_attr(feature = "serde", serde(default))]
    pub project_id: String,
    pub tempo: TempoMap,
    pub meter: MeterMap,
    /// 工程总长度。为空工程时可以是 0。
    pub length: Tick,
    /// `None` 表示不循环；`Some((start, end))` 必须满足 `end > start`。
    pub loop_range: Option<(Tick, Tick)>,
    pub tracks: Vec<Track>,
    pub sections: Vec<Section>,
    pub chords: Vec<Chord>,
    /// 调性显示文本（如 `A 小调`）。MVP 只保存/显示，不参与计算。
    #[cfg_attr(feature = "serde", serde(default))]
    pub key: String,
    /// 下一次分配的片段 ID。删除、撤销和重做都不能让游标倒退。
    /// 旧工程没有这个字段时由 [`Project::ensure_ids`] 按现存最大 ID 补齐。
    /// 必须留在 bincode 结构尾部，避免旧 `.mtfl` 的后续字段错位。
    #[cfg_attr(feature = "serde", serde(default))]
    pub next_clip_id: u64,
}

/// 工程长度下限：一小节。
pub const MIN_PROJECT_BARS: i64 = 1;
/// 工程长度上限。再长没有实际意义，也挡住手滑输入。
pub const MAX_PROJECT_BARS: i64 = 2048;

/// 改工程长度之后，有多少内容落在范围外。
///
/// 只统计、不移动——非破坏语义见 `docs/BASELINE_PLAN.md` P1。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LengthReport {
    pub out_of_range_clips: usize,
    pub out_of_range_chords: usize,
}

impl Project {
    pub fn new(bpm: f64, ts: TimeSignature, bars: i64) -> Self {
        let meter = MeterMap::constant(ts);
        let length = Tick(bars.max(0) * ts.ticks_per_bar());
        Self {
            next_track_uid: 1,
            next_clip_id: 1,
            audio_state_txn: None,
            project_id: String::new(),
            tempo: TempoMap::constant(bpm),
            meter,
            length,
            loop_range: Some((Tick::ZERO, length)),
            tracks: Vec::new(),
            sections: Vec::new(),
            chords: Vec::new(),
            key: String::new(),
        }
    }

    /// 给旧工程补一个工程 id。只在保存路径里调用；不在 `Project::new`
    /// 里自动生成，避免测试里两个等价工程因为 id 不同而不相等。
    pub fn ensure_project_id(&mut self) {
        if !self.project_id.is_empty() {
            return;
        }
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        self.project_id = format!(
            "{nanos:x}-{}-{:x}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
    }

    /// 给旧工程和手工构造的工程补齐稳定的轨道 uid。
    ///
    /// `uid == 0` 表示还没分配；重复 uid 也在这里重新分配（旧文件可能被手工
    /// 改坏）。分配是确定性的：按轨道顺序取当前 `next_track_uid` 起的空位，
    /// 所以同一个文件反复加载得到同一组 uid。
    pub fn ensure_ids(&mut self) {
        let mut used = std::collections::HashSet::new();
        let mut next = self.next_track_uid.max(1);
        for track in &mut self.tracks {
            if track.uid != 0 && used.insert(track.uid) {
                next = next.max(track.uid.saturating_add(1));
                continue;
            }
            let cursor = next;
            let mut candidate = cursor;
            while used.contains(&candidate) {
                if let Some(incremented) = candidate.checked_add(1) {
                    candidate = incremented;
                } else {
                    // 只有修复缺失/重复 uid 才找旧空洞；正常新轨道绝不回绕复用。
                    candidate = (1..u64::MAX)
                        .find(|candidate| !used.contains(candidate))
                        .expect("工程中不可能同时占满全部可用 TrackUid");
                    break;
                }
            }
            track.uid = candidate;
            used.insert(candidate);
            next = candidate.saturating_add(1).max(cursor);
        }
        self.next_track_uid = next;

        // ClipId 也是跨撤销边界稳定的身份，不能再由「当前最大 ID + 1」临时猜。
        // 老文件没有游标时只在这里补一次；已有更大的游标必须保留，防止删过最大
        // 片段的文件重新打开后复用旧 ID。
        let max_clip_id = self
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .map(|clip| clip.id.0)
            .max()
            .unwrap_or(0);
        self.next_clip_id = self.next_clip_id.max(max_clip_id.saturating_add(1)).max(1);
    }

    /// 取一个还没用过的轨道 uid，并把游标推进。游标耗尽时返回 `None`，
    /// 不回绕扫描旧空洞，避免把历史身份发给新轨道。
    pub fn take_track_uid(&mut self) -> Option<u64> {
        loop {
            let uid = self.next_track_uid.max(1);
            self.next_track_uid = uid.checked_add(1)?;
            if !self.tracks.iter().any(|track| track.uid == uid) {
                return Some(uid);
            }
        }
    }

    /// 取一个全工程未使用的 ClipId。游标在工程快照里持久化，失败的工作副本
    /// 被丢弃时不会消耗真实文档的 ID；删除和 undo/redo 则由 Session 保持单调。
    /// 游标耗尽时返回 `None`，不会饱和在 `u64::MAX` 后死循环或复用旧 ID。
    pub fn take_clip_id(&mut self) -> Option<ClipId> {
        loop {
            let id = ClipId(self.next_clip_id.max(1));
            self.next_clip_id = id.0.checked_add(1)?;
            if !self
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter())
                .any(|clip| clip.id == id)
            {
                return Some(id);
            }
        }
    }

    /// 登记编辑函数从旧 UI/导入路径带来的显式 ClipId，确保后续分配不会撞上它。
    pub fn reserve_clip_id(&mut self, id: ClipId) {
        self.next_clip_id = self.next_clip_id.max(id.0.saturating_add(1)).max(1);
    }

    /// 加载工程后的完整性检查。非法数据返回可读错误，而不是让 UI/音频线程 panic。
    pub fn validate(&self) -> Result<(), String> {
        if !self.tempo.is_valid() {
            return Err("速度表为空或未从 0 开始".to_owned());
        }
        if !self.meter.is_valid() {
            return Err("拍号表结构、拍号或小节编号不合法".to_owned());
        }
        if self.length < Tick::ZERO {
            return Err("工程长度不能为负".to_owned());
        }
        if let Some((start, end)) = self.loop_range {
            if end <= start {
                return Err("循环区间必须满足 end > start".to_owned());
            }
            if start < Tick::ZERO || end > self.length {
                return Err("循环区间必须位于工程范围内".to_owned());
            }
        }
        let mut track_ids = std::collections::HashSet::new();
        let mut track_uids = std::collections::HashSet::new();
        let mut clip_ids = std::collections::HashSet::new();
        for track in &self.tracks {
            if !track_ids.insert(track.id) {
                return Err(format!("轨道 ID 重复：{}", track.id.0));
            }
            if track.uid != 0 && !track_uids.insert(track.uid) {
                return Err(format!("轨道 uid 重复：{}", track.uid));
            }
            if track.kind == TrackKind::Audio && track.instrument.is_loaded() {
                return Err(format!(
                    "音频轨「{}」不能挂音源（只有 MIDI 轨能加载 SFZ/VST3）",
                    track.name
                ));
            }
            for clip in &track.clips {
                if !clip_ids.insert(clip.id) {
                    return Err(format!(
                        "片段 ID 重复：{}（片段「{}」）",
                        clip.id.0, clip.name
                    ));
                }
                if clip.length <= Tick::ZERO {
                    return Err(format!("片段「{}」长度必须大于 0", clip.name));
                }
                match (&track.kind, &clip.audio) {
                    (TrackKind::Audio, None) => {
                        return Err(format!(
                            "音频轨「{}」只能放音频片段（「{}」没有音频数据）",
                            track.name, clip.name
                        ));
                    }
                    (TrackKind::Midi, Some(_)) => {
                        return Err(format!(
                            "MIDI 轨「{}」不能放音频片段（「{}」）",
                            track.name, clip.name
                        ));
                    }
                    (_, Some(audio)) => {
                        if !clip.notes.is_empty() || !clip.performance.is_empty() {
                            return Err(format!(
                                "音频片段「{}」不能同时带音符或演奏事件",
                                clip.name
                            ));
                        }
                        if audio.is_empty() {
                            // 空白区域没有文件域；只检查它没有被伪装成半个无效文件引用。
                            if audio.source_frame != 0
                                || audio.file_frames != 0
                                || audio.sample_rate != 0
                                || audio.channels != 1
                            {
                                return Err(format!(
                                    "空白音频片段「{}」含有无效的源文件参数",
                                    clip.name
                                ));
                            }
                        } else {
                            if audio.path.as_os_str().is_empty() {
                                return Err(format!("音频片段「{}」的文件路径为空", clip.name));
                            }
                            if audio.frames == 0 {
                                return Err(format!("音频片段「{}」的帧数为 0", clip.name));
                            }
                            let file_frames = if audio.file_frames == 0 {
                                audio.source_frame.saturating_add(audio.frames)
                            } else {
                                audio.file_frames
                            };
                            if audio.end_frame().is_none_or(|end| end > file_frames) {
                                return Err(format!(
                                    "音频片段「{}」的源范围超出文件总帧数（{}）",
                                    clip.name, file_frames
                                ));
                            }
                            if audio.sample_rate == 0 {
                                return Err(format!("音频片段「{}」的采样率为 0", clip.name));
                            }
                            if !(1..=2).contains(&audio.channels) {
                                return Err(format!(
                                    "音频片段「{}」声道数必须是 1 或 2（当前 {}）",
                                    clip.name, audio.channels
                                ));
                            }
                        }
                        if !audio.gain_db.is_finite() {
                            return Err(format!("音频片段「{}」的增益不是有限数", clip.name));
                        }
                        if audio.end_frame().is_none() {
                            return Err(format!("音频片段「{}」的源范围溢出", clip.name));
                        }
                        if audio.fade_in < Tick::ZERO
                            || audio.fade_out < Tick::ZERO
                            || audio.fade_in > Tick(clip.length.0 / 2)
                            || audio.fade_out > Tick(clip.length.0 / 2)
                        {
                            return Err(format!(
                                "音频片段「{}」的淡入淡出必须落在 [0, 长度/2]",
                                clip.name
                            ));
                        }
                    }
                    (TrackKind::Midi, None) => {}
                }
                validate(&clip.performance)
                    .map_err(|err| format!("片段「{}」{}", clip.name, err))?;
            }
            validate_automation(&track.automation)
                .map_err(|err| format!("轨道「{}」{}", track.name, err))?;
        }
        Ok(())
    }

    /// 有效循环区间。没有设置循环时返回整个工程。
    pub fn loop_bounds(&self) -> (Tick, Tick) {
        match self.loop_range {
            Some((start, end)) if start >= Tick::ZERO && end > start && end <= self.length => {
                (start, end)
            }
            _ => (Tick::ZERO, self.length),
        }
    }

    pub fn is_looping(&self) -> bool {
        self.loop_range
            .is_some_and(|(start, end)| start >= Tick::ZERO && end > start && end <= self.length)
    }

    /// 改工程长度：**只改边界，不搬数据**（`docs/BASELINE_PLAN.md` P1）。
    ///
    /// - 长度夹在 `[MIN_PROJECT_BARS, MAX_PROJECT_BARS]` 小节；
    /// - 片段 / 段落 / 和弦一律不动，越界的只计数（UI 画成「范围外」）；
    /// - 整首循环 `(0, old)` 跟着新长度走；自定义循环夹进新长度，
    ///   夹成空档（区间整个落在新长度之外）就退回整首循环——**循环区间不会
    ///   因为改长度消失**：区间丢了 `loop_range` 就是 `None`，循环括号不再绘制、
    ///   UI 也没有重建区间的入口，而工具栏的循环开关是独立偏好、照样亮着；
    /// - **不调用段落规范化来搬数据**：段落/和弦的 start/length 保持原样。
    pub fn set_length(&mut self, length: Tick) -> LengthReport {
        let min = self.meter.bar_start(MIN_PROJECT_BARS).unwrap_or(Tick::ZERO);
        let max = self
            .meter
            .bar_start(MAX_PROJECT_BARS)
            .unwrap_or(Tick(i64::MAX));
        let length = length.clamp(min, max);
        let old = self.length;
        if let Some((start, end)) = self.loop_range {
            if start == Tick::ZERO && end == old {
                // 整首循环：跟着新长度。
                self.loop_range = Some((Tick::ZERO, length));
            } else {
                let start = start.clamp(Tick::ZERO, length);
                let end = end.clamp(Tick::ZERO, length);
                // 夹成空档（区间整个落在新长度之外）：退回整首循环。
                // 宁可换一个区间，也不留 `None` —— 循环区间是用户建出来的东西，
                // 改长度不该把它永久抹掉，而且 `None` 在 UI 上等于没有入口。
                self.loop_range = Some(if end > start {
                    (start, end)
                } else {
                    (Tick::ZERO, length)
                });
            }
        }
        self.length = length;

        let out_of_range_clips = self
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|clip| clip.start + clip.length > length)
            .count();
        let out_of_range_chords = self
            .chords
            .iter()
            .filter(|chord| chord.at + chord.length > length)
            .count();
        LengthReport {
            out_of_range_clips,
            out_of_range_chords,
        }
    }

    /// 音频片段换算到 tick 轴的长度。`Clip.length` 的缓存值由此而来。
    pub fn audio_length_ticks(&self, start: Tick, audio: &AudioClip) -> Tick {
        let start_sec = self.tempo.tick_to_sec(start);
        let end_sec = start_sec + audio.duration_sec();
        (self.tempo.sec_to_tick(end_sec) - start).max(Tick(1))
    }

    /// 按当前速度表重算所有音频片段的 `Clip.length`。
    ///
    /// 音频钉在秒上：改 BPM 不会拉伸采样，只会改变它在 tick 轴上占的长度。
    /// 不搬动片段、不裁剪，重叠由 UI 提示；新编辑仍禁止制造重叠。
    pub fn refresh_audio_lengths(&mut self) {
        let tempo = self.tempo.clone();
        for track in &mut self.tracks {
            for clip in &mut track.clips {
                let Some(audio) = &mut clip.audio else {
                    continue;
                };
                if audio.is_empty() {
                    // 空白区域的长度是用户画的时间线范围，不是 0 秒采样。
                    let half = Tick(clip.length.0 / 2);
                    audio.fade_in = audio.fade_in.clamp(Tick::ZERO, half);
                    audio.fade_out = audio.fade_out.clamp(Tick::ZERO, half);
                    continue;
                }
                let start_sec = tempo.tick_to_sec(clip.start);
                let end_sec = start_sec + audio.duration_sec();
                let length = (tempo.sec_to_tick(end_sec) - clip.start).max(Tick(1));
                clip.length = length;
                let half = Tick(length.0 / 2);
                audio.fade_in = audio.fade_in.clamp(Tick::ZERO, half);
                audio.fade_out = audio.fade_out.clamp(Tick::ZERO, half);
            }
        }
    }

    /// 估算一份快照占的堆内存，给撤销栈做预算用。
    ///
    /// 按嵌套容器的 `capacity()` + 字符串容量算，**不假装精确**：误差主要来自
    /// 分配器取整，不影响「256 MB 够不够」这种量级的判断。只用于提交时算一次，
    /// 不进每帧路径。
    pub fn undo_weight(&self) -> usize {
        let mut bytes =
            std::mem::size_of::<Self>() + self.tempo.heap_weight() + self.meter.heap_weight();
        bytes += self.key.capacity();
        bytes += self.tracks.capacity() * std::mem::size_of::<Track>();
        for track in &self.tracks {
            bytes += track.name.capacity();
            match &track.instrument {
                Instrument::Sfizz { sfz_path }
                | Instrument::Vst3 {
                    plugin_path: sfz_path,
                } => {
                    bytes += sfz_path.capacity();
                }
                Instrument::Unloaded => {}
            }
            bytes += track.clips.capacity() * std::mem::size_of::<Clip>();
            for clip in &track.clips {
                bytes += clip.name.capacity();
                bytes += clip.notes.capacity() * std::mem::size_of::<Note>();
                bytes += clip.performance.capacity() * std::mem::size_of::<PerformanceEvent>();
                if let Some(audio) = &clip.audio {
                    bytes += std::mem::size_of::<AudioClip>();
                    bytes += audio.path.capacity();
                }
            }
            bytes += track.automation.capacity() * std::mem::size_of::<TrackAutomationLane>();
            for lane in &track.automation {
                bytes += lane.points.capacity()
                    * std::mem::size_of::<crate::performance::AutomationPoint>();
            }
        }
        bytes += self.sections.capacity() * std::mem::size_of::<Section>();
        for section in &self.sections {
            bytes += section.name.capacity();
        }
        bytes += self.chords.capacity() * std::mem::size_of::<Chord>();
        for chord in &self.chords {
            bytes += chord.symbol.capacity();
        }
        bytes
    }

    /// 段落是**独立区间**：`start` 和 `length` 都保留，不按邻居推导。
    ///
    /// 这是 Studio One Arranger Track 的语义：section 由用户拖出的范围定义，
    /// 相邻 section 可以紧贴，也可以留空；移动/删除一个 section 不搬动其他
    /// section 的长度。`normalize_sections` 只清理坏数据（排序、去重、重叠）。
    pub fn normalize_sections(&mut self) {
        for section in &mut self.sections {
            if section.start < Tick::ZERO {
                section.start = Tick::ZERO;
            }
            if section.length <= Tick::ZERO {
                section.length = Tick(1);
            }
        }
        self.sections.sort_by_key(|section| section.start.0);
        self.sections.dedup_by_key(|section| section.start.0);
        // 不搬起点、不把长度延伸到工程末尾；只把重叠的前一段截短。
        for index in 0..self.sections.len().saturating_sub(1) {
            let max_len = self.sections[index + 1].start.0 - self.sections[index].start.0;
            if self.sections[index].length.0 > max_len {
                self.sections[index].length = Tick(max_len.max(1));
            }
        }
    }

    /// 段落整体移动时可以落到的 tick 区间（含两端）：长度不变，不压到邻居。
    pub fn section_move_bounds(&self, index: usize) -> (i64, i64) {
        let Some(section) = self.sections.get(index) else {
            return (0, 0);
        };
        let total = self.length.0.max(1);
        let lower = index
            .checked_sub(1)
            .and_then(|prev| self.sections.get(prev))
            .map_or(0, |prev| prev.end().0);
        let upper = self
            .sections
            .get(index + 1)
            .map_or(total, |next| next.start.0)
            .saturating_sub(section.length.0)
            .max(lower);
        (lower.max(0), upper)
    }

    /// 兼容旧调用：返回整体移动的区间。
    pub fn section_start_bounds(&self, index: usize) -> (i64, i64) {
        self.section_move_bounds(index)
    }

    /// 拖左边缘改起点：右端固定，长度随起点变化。
    pub fn section_start_resize_bounds(&self, index: usize) -> (i64, i64) {
        let Some(section) = self.sections.get(index) else {
            return (0, 0);
        };
        let lower = index
            .checked_sub(1)
            .and_then(|prev| self.sections.get(prev))
            .map_or(0, |prev| prev.end().0);
        (lower.max(0), section.end().0.saturating_sub(1).max(lower))
    }

    /// 拖右边缘改终点：起点固定，长度随终点变化。
    pub fn section_end_resize_bounds(&self, index: usize) -> (i64, i64) {
        let Some(section) = self.sections.get(index) else {
            return (0, 0);
        };
        let total = self.length.0.max(1);
        let lower = section.start.0.saturating_add(1);
        let upper = self
            .sections
            .get(index + 1)
            .map_or(total, |next| next.start.0)
            .max(lower);
        (lower, upper)
    }

    /// 移动一个段落。长度保持不变，不重排邻居。
    pub fn move_section(&mut self, index: usize, start: Tick) -> bool {
        if index >= self.sections.len() {
            return false;
        }
        let (lower, upper) = self.section_move_bounds(index);
        let target = start.0.clamp(lower, upper);
        if target == self.sections[index].start.0 {
            return false;
        }
        self.sections[index].start = Tick(target);
        true
    }

    /// 拖左边缘：右端固定，长度随起点变化。
    pub fn resize_section_start(&mut self, index: usize, start: Tick) -> bool {
        if index >= self.sections.len() {
            return false;
        }
        let (lower, upper) = self.section_start_resize_bounds(index);
        let target = start.0.clamp(lower, upper);
        if target == self.sections[index].start.0 {
            return false;
        }
        let end = self.sections[index].end().0;
        self.sections[index].start = Tick(target);
        self.sections[index].length = Tick(end - target);
        true
    }

    /// 拖右边缘：起点固定，长度随终点变化。
    pub fn resize_section_end(&mut self, index: usize, end: Tick) -> bool {
        if index >= self.sections.len() {
            return false;
        }
        let (lower, upper) = self.section_end_resize_bounds(index);
        let target = end.0.clamp(lower, upper);
        let start = self.sections[index].start.0;
        let new_length = target - start;
        if new_length == self.sections[index].length.0 {
            return false;
        }
        self.sections[index].length = Tick(new_length.max(1));
        true
    }

    /// 删除一个段落。只删除这个区间，不把长度推给邻居。
    pub fn remove_section(&mut self, index: usize) -> bool {
        if index >= self.sections.len() {
            return false;
        }
        self.sections.remove(index);
        true
    }

    /// 和弦起点可以落到的区间：整段和弦留在工程内，且不压到前后和弦。
    ///
    /// 和弦是「这一小节是什么和弦」的注释，两块叠在一起只会画出
    /// 「FmGj7」这种谁都读不出来的字。所以移动时的规矩和段落一样：
    /// 夹在邻居之间。
    pub fn chord_start_bounds(&self, index: usize) -> (i64, i64) {
        let total = self.length.0.max(1);
        let length = self
            .chords
            .get(index)
            .map_or(1, |chord| chord.length.0.max(1));
        let lower = index
            .checked_sub(1)
            .and_then(|prev| self.chords.get(prev))
            .map_or(0, |prev| prev.at.0 + prev.length.0);
        let upper = self
            .chords
            .get(index + 1)
            .map_or(total - length, |next| next.at.0 - length)
            .min(total - length)
            .max(lower);
        (lower.max(0), upper)
    }

    /// 移动一个和弦标记，长度不变。返回是否真的移动了。
    pub fn move_chord(&mut self, index: usize, at: Tick) -> bool {
        if index >= self.chords.len() {
            return false;
        }
        let (lower, upper) = self.chord_start_bounds(index);
        let target = at.0.clamp(lower, upper);
        if target == self.chords[index].at.0 {
            return false;
        }
        self.chords[index].at = Tick(target);
        true
    }

    /// 删除一个和弦标记。
    pub fn remove_chord(&mut self, index: usize) -> bool {
        if index >= self.chords.len() {
            return false;
        }
        self.chords.remove(index);
        true
    }

    /// 在 `at` 处新建一个段落，默认延伸到下一个段落起点或工程末尾。
    ///
    /// UI 的 Paint 拖动应调用 [`Self::add_section_span`]，显式传入拖出的长度；
    /// 这个便捷入口保留给“在光标处插入”一类命令。
    pub fn add_section(&mut self, at: Tick, name: impl Into<String>) -> Option<usize> {
        let total = self.length.0.max(1);
        if at.0 < 0 || at.0 >= total {
            return None;
        }
        let end = self
            .sections
            .iter()
            .filter(|section| section.start > at)
            .map(|section| section.start.0)
            .min()
            .unwrap_or(total);
        self.add_section_span(at, Tick((end - at.0).max(1)), name)
    }

    /// 在 `[at, at + length)` 定义一个段落，像 Studio One 的 Paint 工具一样
    /// **按拖出的范围**创建。范围覆盖到的旧段落会被截断；完全落在范围外的旧段
    /// 保持不变。返回新段落在 `sections` 里的下标。
    pub fn add_section_span(
        &mut self,
        at: Tick,
        length: Tick,
        name: impl Into<String>,
    ) -> Option<usize> {
        let total = self.length.0.max(1);
        if at.0 < 0 || at.0 >= total {
            return None;
        }
        let length = Tick(length.0.max(1).min(total - at.0));
        let end = at.0 + length.0;
        let mut kept = Vec::with_capacity(self.sections.len() + 1);
        for section in self.sections.drain(..) {
            let section_end = section.end().0;
            if section_end <= at.0 || section.start.0 >= end {
                kept.push(section);
                continue;
            }
            if section.start.0 < at.0 {
                kept.push(Section {
                    start: section.start,
                    length: Tick(at.0 - section.start.0),
                    name: section.name.clone(),
                });
            }
            if section_end > end {
                kept.push(Section {
                    start: Tick(end),
                    length: Tick(section_end - end),
                    name: section.name,
                });
            }
        }
        let name = name.into();
        kept.push(Section {
            start: at,
            length,
            name: name.clone(),
        });
        self.sections = kept;
        self.normalize_sections();
        self.sections
            .iter()
            .position(|section| section.start == at && section.name == name)
    }

    /// 在 `at` 处新建一个和弦标记（长度 `length`），返回它在 `chords` 里的下标。
    ///
    /// 和弦是「这一小节是什么和弦」的注释，叠在一起会画成谁都读不出来的字，
    /// 所以超出工程范围、或与已有和弦重叠时返回 `None`，由调用方给提示。
    pub fn add_chord(
        &mut self,
        at: Tick,
        length: Tick,
        symbol: impl Into<String>,
    ) -> Option<usize> {
        let total = self.length.0.max(1);
        let length = Tick(length.0.max(1));
        if at.0 < 0 || at.0 + length.0 > total {
            return None;
        }
        let overlaps = self
            .chords
            .iter()
            .any(|chord| at.0 < chord.at.0 + chord.length.0 && chord.at.0 < at.0 + length.0);
        if overlaps {
            return None;
        }
        self.chords.push(Chord {
            at,
            length,
            symbol: symbol.into(),
        });
        self.chords.sort_by_key(|chord| chord.at.0);
        self.chords.iter().position(|chord| chord.at == at)
    }

    pub fn any_solo(&self) -> bool {
        self.tracks.iter().any(|track| track.solo)
    }

    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|track| track.id == id)
    }

    pub fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|track| track.id == id)
    }

    /// 轨道 ID → 下标。只有当帧命中/绘制/音频需要下标时才用，别存起来。
    pub fn track_index(&self, id: TrackId) -> Option<usize> {
        self.tracks.iter().position(|track| track.id == id)
    }

    pub fn clip(&self, at: ClipRef) -> Option<&Clip> {
        self.track(at.track)?.clip(at.clip)
    }

    pub fn clip_mut(&mut self, at: ClipRef) -> Option<&mut Clip> {
        self.track_mut(at.track)?.clip_mut(at.clip)
    }

    /// 片段引用 → `(轨道下标, 片段下标)`。
    pub fn clip_index(&self, at: ClipRef) -> Option<(usize, usize)> {
        let track_index = self.track_index(at.track)?;
        let clip_index = self.tracks[track_index].clip_index(at.clip)?;
        Some((track_index, clip_index))
    }

    /// 引用是否还指向存在的片段（不解下标，用于状态修正）。
    pub fn has_clip(&self, at: ClipRef) -> bool {
        self.clip(at).is_some()
    }

    /// 下标 → 片段引用：命中测试拿到下标之后，转成可跨帧保存的引用。
    pub fn clip_ref(&self, track: usize, clip: usize) -> Option<ClipRef> {
        let track = self.tracks.get(track)?;
        let clip = track.clips.get(clip)?;
        Some(ClipRef {
            track: track.id,
            clip: clip.id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_project_id_is_stable_once_assigned() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        assert!(project.project_id.is_empty());
        project.ensure_project_id();
        let id = project.project_id.clone();
        assert!(!id.is_empty());
        project.ensure_project_id();
        assert_eq!(project.project_id, id, "已经有 id 时不能再生成");
    }

    #[test]
    fn ensure_ids_backfills_and_never_reuses_a_uid() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        project
            .tracks
            .push(Track::new(TrackId(1), "A", Instrument::Unloaded));
        project
            .tracks
            .push(Track::new(TrackId(2), "B", Instrument::Unloaded));
        project.ensure_ids();
        assert_eq!(project.tracks[0].uid, 1);
        assert_eq!(project.tracks[1].uid, 2);
        assert_eq!(project.next_track_uid, 3);

        // 删掉最大号轨再新建 TrackId 会复用，但 uid 必须继续往后走。
        project.tracks.pop();
        let uid = project.take_track_uid();
        assert_eq!(uid, Some(3));
        assert_ne!(uid, Some(project.tracks[0].uid));
    }

    #[test]
    fn clip_id_cursor_survives_loading_and_deleting_the_largest_clip() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut track = Track::new(TrackId(1), "A", Instrument::Unloaded);
        track
            .clips
            .push(Clip::new(ClipId(7), "old", Tick::ZERO, Tick(3840)));
        project.tracks.push(track);

        // 模拟旧文件：没有 next_clip_id 字段，反序列化默认是 0。
        project.next_clip_id = 0;
        project.ensure_ids();
        assert_eq!(project.next_clip_id, 8);
        assert_eq!(project.take_clip_id(), Some(ClipId(8)));

        project.tracks[0].clips.clear();
        project.ensure_ids();
        assert_eq!(
            project.take_clip_id(),
            Some(ClipId(9)),
            "删除最大片段也不能回退"
        );

        // 文件里已经记录了更大的游标时，现存小 ID 不能把它拉低。
        project.next_clip_id = 40;
        project.ensure_ids();
        assert_eq!(project.take_clip_id(), Some(ClipId(40)));
    }

    #[test]
    fn exhausted_id_cursors_fail_instead_of_wrapping_or_looping() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut track = Track::new(TrackId(1), "A", Instrument::Unloaded);
        track.uid = u64::MAX;
        track
            .clips
            .push(Clip::new(ClipId(u64::MAX), "max", Tick::ZERO, Tick(3840)));
        project.tracks.push(track);
        project.next_track_uid = 1;
        project.next_clip_id = 1;

        project.ensure_ids();
        assert_eq!(project.next_track_uid, u64::MAX);
        assert_eq!(project.next_clip_id, u64::MAX);
        assert_eq!(project.take_track_uid(), None);
        assert_eq!(project.take_clip_id(), None);
    }

    #[test]
    fn sections_keep_their_own_length_and_sort() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let bar = 4 * crate::time::PPQ;
        project.sections = vec![
            Section {
                start: Tick(3 * bar),
                length: Tick(bar),
                name: "副歌".to_owned(),
            },
            Section {
                start: Tick(bar),
                length: Tick(2 * bar),
                name: "主歌".to_owned(),
            },
            Section {
                start: Tick(bar),
                length: Tick(99),
                name: "重复".to_owned(),
            },
        ];
        project.normalize_sections();
        let names: Vec<&str> = project.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["主歌", "副歌"]);
        assert_eq!(project.sections[0].length, Tick(2 * bar));
        assert_eq!(project.sections[1].length, Tick(bar));
    }

    #[test]
    fn normalize_truncates_overlap_but_keeps_gaps() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let bar = 4 * crate::time::PPQ;
        project.sections = vec![
            Section {
                start: Tick::ZERO,
                length: Tick(3 * bar),
                name: "A".to_owned(),
            },
            Section {
                start: Tick(2 * bar),
                length: Tick(bar),
                name: "B".to_owned(),
            },
        ];
        project.normalize_sections();
        assert_eq!(
            project.sections[0].length,
            Tick(2 * bar),
            "重叠部分截给后一段"
        );
        assert_eq!(project.sections[1].start, Tick(2 * bar));
        assert_eq!(project.sections[1].length, Tick(bar));

        project.sections[1].start = Tick(5 * bar);
        project.normalize_sections();
        assert_eq!(project.sections[0].length, Tick(2 * bar), "空隙不被补满");
    }

    #[test]
    fn moving_a_section_preserves_length_and_allows_gaps() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let bar = 4 * crate::time::PPQ;
        let section = |n: i64, length: i64, name: &str| Section {
            start: Tick(n * bar),
            length: Tick(length * bar),
            name: name.to_owned(),
        };
        project.sections = vec![
            section(0, 1, "前奏"),
            section(2, 1, "主歌"),
            section(4, 1, "副歌"),
        ];
        project.normalize_sections();

        assert!(project.move_section(1, Tick(3 * bar)));
        assert_eq!(project.sections[1].start, Tick(3 * bar));
        assert_eq!(project.sections[0].length, Tick(bar), "移动不改前一段长度");
        assert_eq!(project.sections[1].length, Tick(bar), "移动不改本段长度");

        assert!(project.move_section(1, Tick::ZERO));
        assert_eq!(project.sections[1].start, Tick(bar), "不能压到前一段");
        assert!(project.move_section(1, Tick(99 * bar)));
        assert_eq!(project.sections[1].start, Tick(3 * bar), "不能压到后一段");
        assert!(!project.move_section(1, project.sections[1].start));
        assert!(!project.move_section(9, Tick(bar)));
    }

    #[test]
    fn resizing_section_edges_changes_only_that_section() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let bar = 4 * crate::time::PPQ;
        project.sections = vec![
            Section {
                start: Tick::ZERO,
                length: Tick(2 * bar),
                name: "A".to_owned(),
            },
            Section {
                start: Tick(4 * bar),
                length: Tick(2 * bar),
                name: "B".to_owned(),
            },
        ];
        project.normalize_sections();

        assert!(project.resize_section_end(0, Tick(3 * bar)));
        assert_eq!(project.sections[0].length, Tick(3 * bar));
        assert_eq!(project.sections[1].start, Tick(4 * bar), "不改后一段起点");
        assert!(project.resize_section_start(1, Tick(5 * bar)));
        assert_eq!(project.sections[1].start, Tick(5 * bar));
        assert_eq!(project.sections[1].length, Tick(bar));
        assert!(project.resize_section_end(0, Tick::ZERO));
        assert_eq!(project.sections[0].length, Tick(1), "至少保留 1 tick");
    }

    #[test]
    fn moving_a_chord_keeps_the_whole_chord_inside_the_project() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
        let bar = 4 * crate::time::PPQ;
        project.chords = vec![Chord {
            at: Tick::ZERO,
            length: Tick(bar),
            symbol: "Am7".to_owned(),
        }];

        assert!(project.move_chord(0, Tick(99 * bar)));
        assert_eq!(
            project.chords[0].at,
            Tick(project.length.0 - bar),
            "整段和弦必须还在工程内"
        );
        assert_eq!(project.chords[0].length, Tick(bar), "移动不改长度");
        assert!(project.move_chord(0, Tick(-5)), "负位置钳回 0");
        assert_eq!(project.chords[0].at, Tick::ZERO);
        assert!(!project.move_chord(0, Tick(0)), "没变化不产生撤销步");
        assert!(!project.move_chord(3, Tick(bar)), "下标越界什么都不做");
    }

    #[test]
    fn removing_a_section_leaves_the_other_lengths_alone() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let bar = 4 * crate::time::PPQ;
        project.sections = vec![
            Section {
                start: Tick::ZERO,
                length: Tick(2 * bar),
                name: "前奏".to_owned(),
            },
            Section {
                start: Tick(2 * bar),
                length: Tick(2 * bar),
                name: "主歌".to_owned(),
            },
        ];
        project.normalize_sections();
        assert!(project.remove_section(1));
        assert_eq!(project.sections.len(), 1);
        assert_eq!(
            project.sections[0].length,
            Tick(2 * bar),
            "删除不把长度推给前一段"
        );

        project.chords = vec![
            Chord {
                at: Tick::ZERO,
                length: Tick(bar),
                symbol: "Am7".to_owned(),
            },
            Chord {
                at: Tick(bar),
                length: Tick(bar),
                symbol: "Fmaj7".to_owned(),
            },
        ];
        assert!(project.remove_chord(0));
        assert_eq!(project.chords.len(), 1);
        assert_eq!(project.chords[0].symbol, "Fmaj7");
        assert!(project.remove_chord(0));
        assert!(project.chords.is_empty());
        assert!(!project.remove_chord(0), "空列表里删不出东西");
    }

    #[test]
    fn moving_a_chord_does_not_overlap_its_neighbours() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
        let bar = 4 * crate::time::PPQ;
        let chord = |at: i64, symbol: &str| Chord {
            at: Tick(at),
            length: Tick(bar),
            symbol: symbol.to_owned(),
        };
        project.chords = vec![
            chord(0, "Am7"),
            chord(3 * bar, "Fmaj7"),
            chord(5 * bar, "Cmaj7"),
        ];

        // 往前拖：停在前一个和弦结束处，不能压上去。
        assert!(project.move_chord(1, Tick::ZERO));
        assert_eq!(project.chords[1].at, Tick(bar));
        // 往后拖：停在「后一个和弦开始 - 自己的长度」或工程结尾，取更近的那个。
        assert!(project.move_chord(1, Tick(99 * bar)));
        assert_eq!(
            project.chords[1].at,
            Tick(3 * bar),
            "工程只有 4 小节，和弦必须整个留在里面"
        );
        assert_eq!(project.chords[1].length, Tick(bar), "移动不改长度");
    }

    #[test]
    fn painting_a_section_over_a_longer_one_splits_it() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let bar = 4 * crate::time::PPQ;
        project.sections = vec![Section {
            start: Tick::ZERO,
            length: Tick(8 * bar),
            name: "整首".to_owned(),
        }];
        project.normalize_sections();
        assert_eq!(project.sections[0].length, Tick(8 * bar));

        let index = project
            .add_section_span(Tick(2 * bar), Tick(2 * bar), "主歌")
            .expect("应插入");
        assert_eq!(project.sections[index].start, Tick(2 * bar));
        assert_eq!(project.sections[index].length, Tick(2 * bar));
        assert_eq!(
            project
                .sections
                .iter()
                .find(|s| s.name == "整首" && s.start == Tick::ZERO)
                .map(|s| s.length),
            Some(Tick(2 * bar)),
            "左半边保留原名"
        );
        assert_eq!(
            project
                .sections
                .iter()
                .find(|s| s.name == "整首" && s.start == Tick(4 * bar))
                .map(|s| s.length),
            Some(Tick(4 * bar)),
            "右半边保留原名"
        );

        assert!(
            project
                .add_section_span(Tick(2 * bar), Tick(bar), "重叠")
                .is_some()
        );
        assert!(
            project
                .add_section_span(project.length, Tick(bar), "结尾外")
                .is_none()
        );
        assert!(
            project
                .add_section_span(Tick(-1), Tick(bar), "负数")
                .is_none()
        );
    }

    #[test]
    fn adding_a_chord_refuses_to_overlap() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 4);
        let bar = 4 * crate::time::PPQ;
        assert_eq!(project.add_chord(Tick::ZERO, Tick(bar), "Am7"), Some(0));
        assert_eq!(
            project.add_chord(Tick(2 * bar), Tick(bar), "Fmaj7"),
            Some(1)
        );

        // 压在前一个和弦上：拒绝（两块叠着只会画出读不出来的字）。
        assert!(
            project
                .add_chord(Tick(bar / 2), Tick(bar), "重叠")
                .is_none()
        );
        // 超出工程结尾：拒绝。
        assert!(
            project
                .add_chord(Tick(3 * bar), Tick(2 * bar), "越界")
                .is_none()
        );
        // 补进空档：允许，而且列表按起点重新排好。
        assert_eq!(project.add_chord(Tick(bar), Tick(bar), "Cmaj7"), Some(1));
        let symbols: Vec<&str> = project.chords.iter().map(|c| c.symbol.as_str()).collect();
        assert_eq!(symbols, ["Am7", "Cmaj7", "Fmaj7"]);
    }

    #[test]
    fn empty_project_has_valid_loop() {
        let project = Project::new(120.0, TimeSignature::new(4, 4), 4);
        assert_eq!(project.length, Tick(4 * 3840));
        assert_eq!(project.loop_bounds(), (Tick::ZERO, project.length));
        assert!(project.is_looping());
    }

    #[test]
    fn key_roundtrips_and_rejects_junk() {
        for root in 0..12u8 {
            for minor in [false, true] {
                let key = Key::new(root, minor).expect("合法根音");
                assert_eq!(
                    Key::parse(&key.label()),
                    Some(key),
                    "{} 往返丢了",
                    key.label()
                );
            }
        }
        assert_eq!(Key::parse("A 小调"), Key::new(9, true));
        assert_eq!(
            Key::parse("  a 大调 "),
            Key::new(9, false),
            "根音大小写不敏感"
        );
        assert_eq!(Key::parse("C# 小调"), Key::new(1, true));

        // 未设置、乱写、越界都当「没有调性」，不猜、不默认成 C。
        for text in ["", "  ", "A", "H 小调", "A 中调", "13", "小调"] {
            assert_eq!(Key::parse(text), None, "{text:?} 不该被解析成调性");
        }
        assert_eq!(Key::new(12, false), None);
    }

    /// 音阶：C 大调 / A 小调各钉一遍，跨八度同一个音级。
    #[test]
    fn key_knows_which_pitches_are_in_scale() {
        let c_major = Key::new(0, false).unwrap();
        for pitch in [0u8, 2, 4, 5, 7, 9, 11, 12, 14, 60, 64, 71, 120] {
            assert!(c_major.in_scale(pitch), "C 大调里 {pitch} 该在音阶内");
        }
        for pitch in [1u8, 3, 6, 8, 10, 13, 61, 66, 70, 121] {
            assert!(!c_major.in_scale(pitch), "C 大调里 {pitch} 不该在音阶内");
        }

        // A 小调（自然小调）：A B C D E F G。
        let a_minor = Key::new(9, true).unwrap();
        for pitch in [9u8, 11, 0, 2, 4, 5, 7, 57, 60, 64, 67, 71] {
            assert!(a_minor.in_scale(pitch), "A 小调里 {pitch} 该在音阶内");
        }
        for pitch in [8u8, 10, 1, 3, 6, 58, 61, 63] {
            assert!(!a_minor.in_scale(pitch), "A 小调里 {pitch} 不该在音阶内");
        }
    }

    fn project_with_clip(start_bars: i64, len_bars: i64) -> Project {
        let bar = 4 * crate::time::PPQ;
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut track = Track::new(TrackId(1), "Piano", Instrument::Unloaded);
        track.clips.push(Clip::new(
            ClipId(1),
            "clip",
            Tick(start_bars * bar),
            Tick(len_bars * bar),
        ));
        project.tracks.push(track);
        project
    }

    #[test]
    fn overlap_detection_ignores_touching_edges() {
        let bar = 4 * crate::time::PPQ;
        let mut project = project_with_clip(0, 2); // [0, 2)
        project.tracks[0]
            .clips
            .push(Clip::new(ClipId(2), "next", Tick(2 * bar), Tick(2 * bar))); // [2, 4)
        let track = &project.tracks[0];

        assert_eq!(
            track.clip_overlapping(Tick(2 * bar), Tick(3 * bar), None),
            Some(ClipId(2)),
            "首尾相接不算重叠，但确实压到了后面那块"
        );
        assert_eq!(
            track.clip_overlapping(Tick(4 * bar), Tick(5 * bar), None),
            None,
            "两块后面 [4, 5) 谁也不碰"
        );
        assert_eq!(
            track.clip_overlapping(Tick(3 * bar), Tick(3 * bar), None),
            None,
            "空区间不跟任何东西冲突"
        );
        assert_eq!(
            track.clip_overlapping(Tick::ZERO, Tick(bar / 2), None),
            Some(ClipId(1))
        );
    }

    #[test]
    fn overlap_detection_skips_the_ignored_clip() {
        let bar = 4 * crate::time::PPQ;
        let project = project_with_clip(0, 2);
        let track = &project.tracks[0];

        // 只在原地改长：忽略自己就谁都不碰。
        assert_eq!(
            track.clip_overlapping(Tick::ZERO, Tick(2 * bar), Some(ClipId(1))),
            None
        );
        // 不忽略就是自己。
        assert_eq!(
            track.clip_overlapping(Tick::ZERO, Tick(2 * bar), None),
            Some(ClipId(1))
        );
    }

    #[test]
    fn shrinking_length_does_not_relocate_clips() {
        let bar = 4 * crate::time::PPQ;
        let mut project = project_with_clip(4, 2);
        let before = project.tracks[0].clips[0].clone();

        let report = project.set_length(Tick(2 * bar));

        assert_eq!(project.length, Tick(2 * bar));
        assert_eq!(
            project.tracks[0].clips[0], before,
            "缩短长度不许动片段一个 tick"
        );
        assert_eq!(report.out_of_range_clips, 1);
    }

    #[test]
    fn extending_restores_out_of_range_clips() {
        let bar = 4 * crate::time::PPQ;
        let mut project = project_with_clip(4, 2);
        project.set_length(Tick(2 * bar));

        let report = project.set_length(Tick(8 * bar));

        assert_eq!(report.out_of_range_clips, 0);
        assert_eq!(project.tracks[0].clips[0].start, Tick(4 * bar));
        assert_eq!(project.tracks[0].clips[0].length, Tick(2 * bar));
    }

    #[test]
    fn chords_and_sections_never_move_on_shrink() {
        let bar = 4 * crate::time::PPQ;
        let mut project = project_with_clip(0, 1);
        project.chords.push(Chord {
            at: Tick(6 * bar),
            length: Tick(bar),
            symbol: "C".to_owned(),
        });
        project.sections.push(Section {
            start: Tick(6 * bar),
            length: Tick(2 * bar),
            name: "尾奏".to_owned(),
        });

        let report = project.set_length(Tick(2 * bar));

        assert_eq!(project.chords[0].at, Tick(6 * bar));
        assert_eq!(project.sections[0].start, Tick(6 * bar));
        assert_eq!(
            project.sections[0].length,
            Tick(2 * bar),
            "改长度不许 retime 段落"
        );
        assert_eq!(report.out_of_range_chords, 1);
    }

    #[test]
    fn whole_song_loop_follows_the_new_length() {
        let bar = 4 * crate::time::PPQ;
        let mut project = project_with_clip(0, 1);
        assert_eq!(project.loop_range, Some((Tick::ZERO, Tick(8 * bar))));

        project.set_length(Tick(16 * bar));

        assert_eq!(project.loop_range, Some((Tick::ZERO, Tick(16 * bar))));
    }

    #[test]
    fn custom_loop_intersects_the_new_length() {
        let bar = 4 * crate::time::PPQ;
        let mut project = project_with_clip(0, 1);
        project.loop_range = Some((Tick(2 * bar), Tick(6 * bar)));

        project.set_length(Tick(4 * bar));

        assert_eq!(project.loop_range, Some((Tick(2 * bar), Tick(4 * bar))));
    }

    #[test]
    fn disjoint_loop_falls_back_to_the_whole_project() {
        let bar = 4 * crate::time::PPQ;
        let mut project = project_with_clip(0, 1);
        project.loop_range = Some((Tick(6 * bar), Tick(8 * bar)));

        project.set_length(Tick(4 * bar));

        // 循环不能因为改长度消失：`None` 之后括号不画、宫格也没有重建入口。
        assert_eq!(project.loop_range, Some((Tick::ZERO, Tick(4 * bar))));
        assert!(project.is_looping());
    }

    #[test]
    fn loop_clipped_to_the_new_length_keeps_its_remainder() {
        let bar = 4 * crate::time::PPQ;
        let mut project = project_with_clip(0, 1);
        // 区间跨过新末尾：只把终点夹回来，剩下的那截照样能循环。
        project.loop_range = Some((Tick(3 * bar), Tick(6 * bar)));

        project.set_length(Tick(4 * bar));

        assert_eq!(project.loop_range, Some((Tick(3 * bar), Tick(4 * bar))));
    }

    #[test]
    fn set_length_clamps_to_the_supported_range() {
        let bar = 4 * crate::time::PPQ;
        let mut project = project_with_clip(0, 1);

        project.set_length(Tick::ZERO);
        assert_eq!(project.length, Tick(bar));

        project.set_length(Tick(9999 * bar));
        assert_eq!(project.length, Tick(MAX_PROJECT_BARS * bar));
    }

    #[test]
    fn out_of_project_loop_is_rejected_and_never_used() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let outside = Tick(30 * 3840);
        project.loop_range = Some((outside, outside + Tick(3840)));

        assert!(project.validate().is_err());
        assert_eq!(project.loop_bounds(), (Tick::ZERO, project.length));
        assert!(!project.is_looping());
    }

    #[test]
    fn invalid_loop_falls_back_to_project_length() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 2);
        project.loop_range = Some((Tick(100), Tick(100)));
        assert_eq!(project.loop_bounds(), (Tick::ZERO, project.length));
        project.loop_range = None;
        assert!(!project.is_looping());
    }

    #[test]
    fn solo_and_mute_decide_audibility() {
        let mut track = Track::new(TrackId(1), "Piano", Instrument::Unloaded);
        assert!(track.is_audible(false));
        track.muted = true;
        assert!(!track.is_audible(false));
        track.muted = false;
        track.solo = true;
        assert!(track.is_audible(true));

        let mut other = Track::new(TrackId(2), "Bass", Instrument::Unloaded);
        assert!(!other.is_audible(true));
        other.solo = true;
        assert!(other.is_audible(true));
    }

    #[test]
    fn note_length_is_at_least_one_tick() {
        let note = Note {
            at: Tick(10),
            key: 60,
            velocity: 100,
            length: Tick(0),
        };
        assert_eq!(note.end(), Tick(11));
    }

    #[test]
    fn clip_ref_roundtrips_through_indices() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut track = Track::new(TrackId(7), "Piano", Instrument::Unloaded);
        track
            .clips
            .push(Clip::new(ClipId(11), "A", Tick::ZERO, Tick(3840)));
        track
            .clips
            .push(Clip::new(ClipId(12), "B", Tick(3840), Tick(3840)));
        project.tracks.push(track);

        let r = ClipRef {
            track: TrackId(7),
            clip: ClipId(12),
        };
        assert_eq!(project.clip_index(r), Some((0, 1)));
        assert_eq!(project.clip_ref(0, 1), Some(r));
        assert!(project.has_clip(r));
    }

    #[test]
    fn clip_index_is_none_after_clip_removed() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        let mut track = Track::new(TrackId(1), "Piano", Instrument::Unloaded);
        track
            .clips
            .push(Clip::new(ClipId(5), "A", Tick::ZERO, Tick(3840)));
        project.tracks.push(track);
        let r = ClipRef {
            track: TrackId(1),
            clip: ClipId(5),
        };

        project.tracks[0].clips.clear();
        assert_eq!(project.clip_index(r), None, "删掉之后必须解析不出来");
        assert!(project.clip(r).is_none());
    }

    #[test]
    fn duplicate_track_and_clip_ids_are_rejected() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        project
            .tracks
            .push(Track::new(TrackId(1), "A", Instrument::Unloaded));
        project
            .tracks
            .push(Track::new(TrackId(1), "B", Instrument::Unloaded));
        assert!(
            project.validate().unwrap_err().contains("轨道 ID 重复"),
            "同一轨 ID 出现两次必须拒绝"
        );

        project.tracks[1].id = TrackId(2);
        project.tracks[0]
            .clips
            .push(Clip::new(ClipId(5), "A", Tick::ZERO, Tick(3840)));
        project.tracks[1]
            .clips
            .push(Clip::new(ClipId(5), "B", Tick::ZERO, Tick(3840)));
        assert!(
            project.validate().unwrap_err().contains("片段 ID 重复"),
            "UI 的片段控件按 ClipId 建 ID，全工程必须唯一"
        );
    }

    #[test]
    fn track_index_follows_reorder_instead_of_position() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 8);
        project
            .tracks
            .push(Track::new(TrackId(1), "A", Instrument::Unloaded));
        project
            .tracks
            .push(Track::new(TrackId(2), "B", Instrument::Unloaded));
        assert_eq!(project.track_index(TrackId(2)), Some(1));

        project.tracks.swap(0, 1);
        assert_eq!(
            project.track_index(TrackId(2)),
            Some(0),
            "重排之后按 ID 找，下标自己跟着变"
        );
    }
    #[test]
    fn audio_clip_length_follows_tempo_and_validates_its_source_range() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 2);
        let mut track = Track::new_audio(TrackId(1), "Audio");
        let audio = AudioClip {
            path: PathBuf::from("audio/take.wav"),
            source_frame: 0,
            frames: 48_000,
            file_frames: 48_000,
            sample_rate: 48_000,
            channels: 1,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        };
        let length = project.audio_length_ticks(Tick::ZERO, &audio);
        assert_eq!(length, Tick(1920), "120 BPM、PPQ 960 下 1 秒 = 1920 tick");
        track.clips.push(Clip::new_audio(
            ClipId(1),
            "take",
            Tick::ZERO,
            length,
            audio,
        ));
        project.tracks.push(track);
        project.validate().unwrap();

        // 60 BPM：同样 1 秒变成整小节，缓存长度必须跟着速度表走。
        project.tempo.insert(Tick::ZERO, 60.0);
        project.refresh_audio_lengths();
        assert_eq!(project.tracks[0].clips[0].length, Tick(960));
        assert_eq!(
            project.tracks[0].clips[0].audio.as_ref().unwrap().frames,
            48_000
        );
    }

    #[test]
    fn empty_audio_region_keeps_its_timeline_length() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 2);
        let mut track = Track::new_audio(TrackId(1), "Audio");
        track.clips.push(Clip::new_audio(
            ClipId(1),
            "空白",
            Tick(3840),
            Tick(3840),
            AudioClip::empty(),
        ));
        project.tracks.push(track);
        project.validate().unwrap();

        project.tempo.insert(Tick::ZERO, 60.0);
        project.refresh_audio_lengths();

        let clip = &project.tracks[0].clips[0];
        assert_eq!(clip.length, Tick(3840), "没有采样也不能缩成 1 tick");
        assert!(clip.audio.as_ref().unwrap().is_empty());
    }

    #[test]
    fn audio_clips_are_rejected_on_the_wrong_track_kind() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 2);
        let audio = AudioClip {
            path: PathBuf::from("take.wav"),
            source_frame: 0,
            frames: 100,
            file_frames: 100,
            sample_rate: 48_000,
            channels: 1,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        };
        let mut midi = Track::new(TrackId(1), "MIDI", Instrument::Unloaded);
        midi.clips.push(Clip::new_audio(
            ClipId(1),
            "take",
            Tick::ZERO,
            Tick(10),
            audio,
        ));
        project.tracks.push(midi);
        assert!(project.validate().unwrap_err().contains("MIDI 轨"));

        let mut audio_track = Track::new_audio(TrackId(2), "Audio");
        audio_track
            .clips
            .push(Clip::new(ClipId(2), "notes", Tick::ZERO, Tick(10)));
        project.tracks.clear();
        project.tracks.push(audio_track);
        assert!(project.validate().unwrap_err().contains("音频轨"));
    }

    #[test]
    fn audio_clip_source_range_cannot_exceed_the_file() {
        let mut project = Project::new(120.0, TimeSignature::new(4, 4), 1);
        let mut track = Track::new_audio(TrackId(1), "Audio");
        let audio = AudioClip {
            path: PathBuf::from("take.wav"),
            source_frame: 90,
            frames: 20,
            file_frames: 100,
            sample_rate: 48_000,
            channels: 1,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        };
        track.clips.push(Clip::new_audio(
            ClipId(1),
            "take",
            Tick::ZERO,
            Tick(10),
            audio,
        ));
        project.tracks.push(track);
        assert!(project.validate().unwrap_err().contains("源范围"));
    }
}
