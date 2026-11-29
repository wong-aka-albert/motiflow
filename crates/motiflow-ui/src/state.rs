//! 应用运行状态：`AppState`。
//!
//! 这里只放**跑了才知道的状态**：工程会话与跨帧引用、音频引擎/后台构建、插件 state、
//! MIDI 与实时演奏、录音、导出、剪贴板与编辑设置。界面该怎么显示不在这里，
//! 见 [`crate::view_state::ViewState`]。
//!
//! 字段一律 `pub(crate)`：整个结构体只活在 `motiflow-ui` 内部，`App` 才是唯一对外的
//! 入口（`App::new` / `App::open_project` / `eframe::App`）。拆出来的是**归属**，
//! 不是新的 API 面。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread::JoinHandle;
use std::time::Instant;

use eframe::egui;
use motiflow_audio::ipc::StateDirs;
use motiflow_audio::{
    Capture, CaptureProgress, EngineOptions, InputDeviceInfo, LiveDropStats, LiveSender,
    OutputDeviceInfo, RecordedEvent,
};
use motiflow_core::project::{self as core, ClipRef, TrackId};
use motiflow_core::time::Tick;
use motiflow_workspace::audio_controller::AudioController;
use motiflow_workspace::audio_loader::AudioLoader;
use motiflow_workspace::export_job::ExportJob;
use motiflow_workspace::midi::MidiState;
use motiflow_workspace::project_bundle;
use motiflow_workspace::refs::EditorRefs;
use motiflow_workspace::session::{Session, Txn};
use motiflow_workspace::settings_controller::SettingsController;
use motiflow_workspace::storage;

/// 应用运行状态：工程会话、音频引擎与插件状态、MIDI/演奏、录音、导出、持久化路径。
///
/// 只放**运行状态**：这里没有 egui 坐标、弹层、拖拽或选择。界面怎么显示属于
/// [`crate::view_state::ViewState`]；两边都改不了对方的存在意义。
pub(crate) struct AppState {
    // ── 工程会话与跨帧引用 ──
    /// 工程、撤销栈、保存点全是它的。UI 只通过 `project()` 读、
    /// 通过 `Session::apply` 写（过渡期还有 `project_mut`，C 阶段收口）。
    pub(crate) session: Session,
    /// 跨帧引用（选中轨 / 编辑片段 / 录音目标 / 音符选择）。**存 ID，不存下标**。
    ///
    /// 录音时先放进工程里的临时预览片段也在这里（`refs.record_clip`）：它不重建引擎、
    /// 不会回放，只用于编排区/钢琴卷帘实时显示，停止录音时原地收尾。
    pub(crate) refs: EditorRefs,
    /// 当前工程文件；`None` 表示还没保存过。
    pub(crate) project_path: Option<PathBuf>,
    /// 最近打开/保存的工程，保存在配置目录里。
    pub(crate) recent: Vec<PathBuf>,
    /// 已导入的音源登记表（配置目录里的 `instruments.json`）。
    pub(crate) instruments: storage::Registry,

    // ── 音频引擎、后台构建与恢复意图（单 worker：在途最多一份，pending 只留最新） ──
    /// `None` 表示音频设备/引擎没起来或正在后台构建；UI 仍然可编辑。
    pub(crate) audio: Option<AudioController>,
    pub(crate) audio_error: Option<String>,
    /// 单 worker：在途最多一份，pending 只保留最新一份，避免连续编辑堆积大 SFZ。
    pub(crate) audio_loader: Option<AudioLoader>,
    pub(crate) audio_next_generation: u64,
    pub(crate) audio_pending_job: Option<AudioJob>,
    pub(crate) audio_in_flight: Option<AudioJob>,
    /// 旧引擎已经交出后，播放/停止/定位继续修改这份意图，完成时一次性应用。
    pub(crate) audio_resume: ResumeIntent,
    pub(crate) audio_closing: bool,
    /// 重建音频引擎需要保留的配置/音色路径。
    pub(crate) audio_options: EngineOptions,
    /// 这个 App 要不要开声卡。测试台是 false：连重建都不该去碰设备。
    pub(crate) audio_enabled: bool,
    /// 录音期间改了工程结构：UI 已经是新样子，音频引擎还停在旧快照上。
    pub(crate) audio_stale: bool,
    /// 本帧有待重建的音频（同一帧多次结构编辑只重建一次，帧末执行）。
    pub(crate) audio_pending_rebuild: bool,
    /// 音频流错误和 MIDI 回调共用的 UI 唤醒器；audio crate 不依赖 egui。
    pub(crate) repaint: Arc<dyn Fn() + Send + Sync>,

    // ── 设备枚举与应用级设置（设置/登记表是否落盘只有测试台会关） ──
    /// 应用级设置（输出设备 / 缓冲 / 主输出 / 限幅），存在配置目录里。
    pub(crate) settings: SettingsController,
    /// 最近一次枚举到的输出设备，设置面板直接用。
    pub(crate) out_devices: Vec<OutputDeviceInfo>,
    /// 录音输入设备；首次打开设置/开始录音时枚举，避免启动时碰声卡。
    pub(crate) in_devices: Vec<InputDeviceInfo>,
    pub(crate) in_devices_loaded: bool,
    /// 设置要不要落盘。测试台是 false：不去改用户配置目录里的 `settings.json`。
    pub(crate) settings_persist: bool,
    /// 音源登记表要不要落盘。测试台是 false：导入/移除都不写 `instruments.json`。
    pub(crate) registry_persist: bool,

    // ── 插件状态（VST3 state 目录、抓取补做、崩溃熔断） ──
    /// 当前工程的 VST3 状态目录（committed / autosave）。
    pub(crate) audio_state_dirs: StateDirs,
    /// 打开工程时从 bundle 取出的插件 state，等下一次建引擎时交给宿主。
    pub(crate) carried_plugin_states: Vec<project_bundle::StateBlob>,
    /// 未命名工程的状态暂存目录 id。同一个 UI 会话内宿主重启也用它，
    /// 这样崩溃恢复还能找到自动保存的插件状态。
    pub(crate) audio_staging_id: String,
    /// 保存工程时音频引擎正在后台构建：装好之后补一次显式 state 抓取。
    pub(crate) audio_state_save_pending: bool,
    /// 补抓时使用的 txn（和工程 JSON 里的是同一个）。
    pub(crate) audio_state_save_pending_txn: Option<String>,
    /// 补抓写入的目录（首次保存/另存为时和宿主当前目录不同）。
    pub(crate) audio_state_save_pending_dirs: Option<StateDirs>,
    /// 插件 GUI 改过参数/音色：工程需要提示保存。
    pub(crate) plugin_state_dirty: bool,
    /// 当前工程里无法保存/恢复的插件轨，关窗时要再提醒一次。
    pub(crate) plugin_state_issues: Vec<String>,
    /// 用户当前打开着原生编辑器的 VST3 轨。采样率整引擎重建（Kontakt 必须
    /// 重启）后据此把窗口重新打开；手工关窗的窗口不会被感知，重开一次可接受。
    pub(crate) open_vst3_tracks: HashSet<TrackId>,
    /// 连续宿主崩溃计数：避免 Kontakt 每次加载都崩时无限拉起新进程。
    pub(crate) host_crash_streak: u32,
    pub(crate) last_host_crash: Option<Instant>,
    /// 崩溃熔断后下一次重建跳过插件状态，避免坏 state 把宿主反复带崩。
    pub(crate) audio_safe_mode: bool,

    // ── 传输：播放状态镜像 ──
    //
    // 播放头由音频线程拥有，UI 只能读原子量：`playing` / `playhead` 是**本帧读到的
    // 事实**，不是界面偏好（它们决定状态栏文字和播放头位置，但没人会「拖」它们）。
    // 视图那一半只管把读到的值画出来。
    /// 音频线程现在在不在播（`engine.is_playing()` 的镜像）。
    pub(crate) playing: bool,
    pub(crate) playhead: f32, // 单位：小节（0..bars）
    pub(crate) loop_on: bool,
    pub(crate) metro_on: bool,
    /// 挂音哨兵的计时起点（松手之后还在响的那一刻）。
    pub(crate) stuck_since: Option<f64>,

    // ── MIDI 输入与实时演奏（监听轨、按住的键、电脑键盘八度/力度） ──
    pub(crate) midi: MidiState,
    /// 实时演奏落点与各输入源当前按住的键。
    pub(crate) live: Option<LiveSender>,
    pub(crate) held_notes: HashSet<u8>,
    pub(crate) mouse_notes: HashSet<u8>,
    /// 电脑键盘：物理键 → 正在响的音符。
    ///
    /// **必须按物理键记**，不能按「当前八度算出来的音符」记：按着 A 的时候按 X
    /// 换八度，松键时若用新八度重算就会得到另一个音，从表里移不掉，那个音永远
    /// 收不到 Note Off——「一边弹一边爬八度」最典型的挂音就是这么来的。
    pub(crate) pc_notes: PcKeys,
    pub(crate) midi_notes: HashSet<u8>,
    /// 电脑键盘演奏开关。默认关闭，避免编曲时和快捷键/文字输入抢键。
    pub(crate) computer_keyboard: bool,
    pub(crate) octave: i32,
    pub(crate) note_velocity: u8,
    pub(crate) monitor_track: Option<TrackId>,

    // ── 录音（MIDI 事件配对、音频采集线程与收尾目标） ──
    /// 录音：目标轨由 `Track::armed` 决定（工程数据是唯一事实，见 `armed_track_id`）。
    pub(crate) recording: bool,
    pub(crate) record_start: Tick,
    pub(crate) recorded_events: Vec<RecordedEvent>,
    /// MIDI 补录开始时的原片段。预览和停止都以它为底合并，不能丢旧音符。
    pub(crate) record_base_clip: Option<core::Clip>,
    /// 这一段录音里有多少事件**没进录音**。三类来源集中在这个小结构里，
    /// 不在 App 上摊开四五个计数（见 [`RecordDrops`]）。
    pub(crate) record_drops: RecordDrops,
    /// 录音事务的句柄。录音和手势各自持有自己的句柄，谁也写不进对方那段。
    pub(crate) record_txn: Option<Txn>,
    /// 正在进行的一整段音频录音（MIDI 录音不走这里）。
    pub(crate) audio_recording: Option<AudioRecording>,

    // ── 导出任务与剪贴板/编辑设置 ──
    /// 正在跑的导出任务。同一时间最多一个。
    pub(crate) export_job: Option<ExportJob>,
    /// 最近一次成功导出的文件（文件菜单里「打开导出文件夹」用）。
    pub(crate) last_export_path: Option<PathBuf>,
    pub(crate) clip_clipboard: Option<core::Clip>,
    /// 音符剪贴板。和 `clip_clipboard` 互斥：同一时刻只有一个剪贴板，
    /// 否则 Ctrl+V 该粘谁全靠猜。
    pub(crate) note_clipboard: Vec<core::Note>,
    /// 编辑时是否吸到网格；网格档位独立保存，关闭后再开不会丢。
    pub(crate) snap_enabled: bool,
    pub(crate) snap_beats: f32,
    /// 录音停止/预览时把音符量化到吸附网格。播放菜单里的开关，默认关
    /// （不改动用户实际弹出来的东西，想要对齐才自己打开）。
    pub(crate) record_quantize: bool,

    // ── 编辑事务句柄（手势 / 录音各自一份，谁也写不进对方那段） ──
    //
    // 「这次手势是哪个控件开的」（`gesture_owner`）是交互身份，住在 `ViewState`；
    // 这里只留决定**音频该做多大动作**的那部分（`gesture_kind` 的 `GestureKind`）。
    /// 当前用户手势的事务句柄。`None` = 没有手势在跑。
    /// 只有它匹配 Session 里那次事务时，控件的写入才会生效。
    pub(crate) gesture_txn: Option<Txn>,
    /// 当前手势属于哪一类：结构类提交/取消要重建，实时类只把参数推回引擎，
    /// 标记类什么也不用做。`None` = 没有用户手势在跑（录音事务不算手势）。
    pub(crate) gesture_kind: Option<GestureKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OutputRecovery {
    Original,
    Fallback,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ResumeIntent {
    pub(crate) playing: bool,
    pub(crate) position: Tick,
}

/// 手势收尾时音频侧该做多大的动作。
///
/// 这个分类**只对手势**成立：一次性编辑由 `ChangeSet` 决定（见
/// `audio_controller::plan`），拖动没有 `ChangeSet` 可看，只能由发起方声明。
/// 声明错了的代价是「什么都没改也要重装全部采样器」，所以宁可就低不就高。
///
/// 归运行状态：它决定提交/取消之后**要不要重建引擎、推不推实时参数**，
/// 是音频语义，不是界面长什么样（`ViewState` 只管这次拖动画到哪）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GestureKind {
    /// 改了结构（片段/音符位置）：要重建引擎。
    Structure,
    /// 只动实时参数（推子、声像、循环括号）：把参数推回引擎就够，别重载采样器。
    Realtime,
    /// 音频侧完全不用动（段落/和弦标记：只影响显示和存盘）。
    ProjectOnly,
}

/// 一个后台构建完成以后要做什么。设备类操作必须在这里回退/落盘，
/// 不能像同步实现那样在 `restart_audio()` 返回时立刻判断结果。
#[derive(Clone, Debug)]
pub(crate) enum AudioOperation {
    Startup {
        allow_rate_fallback: bool,
        missing_device: Option<String>,
        used_default_rate: bool,
    },
    /// 普通结构编辑的整引擎重建（没有现成引擎时才会走到）。
    Rebuild,
    /// 打开/新建工程：读 committed 的插件状态，而不是当前会话的 autosave。
    OpenProject,
    ManualRestart,
    Instrument {
        name: String,
        track: TrackId,
        track_name: String,
    },
    Output {
        device: OutputDeviceInfo,
        previous_device: Option<String>,
        previous_index: Option<usize>,
    },
    Buffer {
        size: Option<u32>,
        previous: Option<u32>,
    },
    SampleRate {
        rate: Option<u32>,
        previous: Option<u32>,
    },
    Restore {
        failure: String,
        restored: String,
    },
    Recovery {
        failure: String,
        device: OutputDeviceInfo,
        kind: OutputRecovery,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct AudioJob {
    pub(crate) generation: u64,
    pub(crate) operation: AudioOperation,
}

/// 正在录的一段音频。采在后台线程里跑，UI 每帧只读进度峰值。
pub(crate) struct AudioRecording {
    pub track: TrackId,
    pub track_name: String,
    pub start_tick: Tick,
    /// 播放头落在已有片段内时，收尾更新这个 ClipRef；否则新建片段。
    pub target: Option<ClipRef>,
    pub input: core::AudioInputSource,
    pub device: Option<usize>,
    pub offset_ms: i32,
    /// 本次采集最多录多少秒（补录目标右缘或同轨后一块片段之前）。
    pub max_seconds: f32,
    /// 预备拍结束的墙钟时间；`Some` 表示还没开始采集。
    pub count_in_end: Option<Instant>,
    pub count_in_bars: u32,
    pub stop: Arc<AtomicBool>,
    pub progress: Arc<CaptureProgress>,
    /// 后台录音线程；停止时 join，拿回已经写好的 WAV 元数据。
    pub join: Option<JoinHandle<Result<Capture, String>>>,
    /// 收尾时写 WAV 的目标路径。
    pub path: PathBuf,
    /// UI 侧的峰值历史（实时波形）。每帧追加一个块峰值。
    pub peaks: Vec<f32>,
}

/// 一段录音里「事件没进录音」的统计。
///
/// 三个来源**两两互斥**，所以总数就是精确求和：
///
/// - [`Self::fifo`]：引擎实时 FIFO 饱和丢掉的事件（`Engine::take_live_dropped`，
///   **take 语义**，取走即清零）。含 UI 键盘/试听/MIDI 的 CC 与弯音——它们的
///   最终状态走原子量、听感不受影响，但录音只读 FIFO，少了就是少了。
/// - [`Self::midi`]：MIDI 线程**彻底**送不出去的事件（`MidiState::take_send_failures`，
///   同样是 take 语义）：没有 sender（无声卡启动/引擎重建中）、锁中毒。有
///   sender 时 FIFO 入队失败只由引擎计数（`LiveRelay` 不重复计），所以这一项
///   和 `fifo` 一定没交集。
/// - [`Self::queued`]：录音队列（`RecordSender`）的累计丢弃数
///   （`Engine::recorded_dropped`，**累计值**）。累计值只能记基线取差，
///   每帧直接加会把同一批数一遍又一遍。
///
/// 早期版本用 `max(fifo, midi)` 去重，前提是「两边数的是同一批事件」。改成互斥
/// 口径后这个前提不再成立：同一批里既有 3 条 FIFO 丢弃、又有 2 条独立的
/// 「没送出去」时，`max` 只会报 3（少报 2）。现在是 `fifo + midi + queued`，
/// 既不会漏报，也不会把队列满时的同一条 MIDI 音符数两遍。
///
/// 所有计数只在**本段录音**内累加：起录时 [`Self::begin`] 会把上一段和
/// 非录音期间积下的旧溢出清干净，停止后保留数字供最终提示使用。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RecordDrops {
    fifo: u64,
    midi: u64,
    /// 录音队列累计值的基线；`None` = 还没起录（这时来的数一律不算）。
    queue_base: Option<usize>,
    queued: u64,
    /// 本段录音里「没进录音」的 take 语义部分（= `fifo + midi` 的逐批累加）。
    missed: u64,
}

impl RecordDrops {
    /// 起录：清掉上一段的数字，并把录音队列累计值钉在当前值上当基线。
    pub(crate) fn begin(&mut self, queue_now: usize) {
        *self = Self {
            queue_base: Some(queue_now),
            ..Self::default()
        };
    }

    /// 合并**一批**取回来的计数（take 语义的两项 + 累计值的一项）。
    ///
    /// 只在录音期间调用：非录音期间的丢弃不属于任何一段录音，
    /// 混进来只会让「录音丢了几个」变成假数字。
    pub(crate) fn absorb(&mut self, live: LiveDropStats, midi_failures: u64, queue_now: usize) {
        let Some(base) = self.queue_base else {
            return;
        };
        self.fifo += live.total();
        self.midi += midi_failures;
        // 两个 take 语义来源互斥（见类型注释），精确相加，不取 max。
        self.missed += live.total() + midi_failures;
        // 累计值只增不减；引擎在录音中途被换掉会从 0 重新数，那时取差是 0，
        // `max` 保证已经记下的那部分不会缩水。
        self.queued = self.queued.max(queue_now.saturating_sub(base) as u64);
    }

    /// 本段录音「没进录音」的事件总数。
    pub(crate) fn total(&self) -> u64 {
        self.missed + self.queued
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.total() == 0
    }

    /// 实时 FIFO 少掉的事件数（含 MIDI 设备进来、但被引擎队列丢掉的那些）。
    pub(crate) fn fifo(&self) -> u64 {
        self.fifo
    }

    /// MIDI 线程彻底没送出去的事件数（引擎队列看不见的那部分）。
    pub(crate) fn midi(&self) -> u64 {
        self.midi
    }

    /// 录音队列这一段里新增的丢弃数。
    pub(crate) fn queued(&self) -> u64 {
        self.queued
    }
}

/// 电脑键盘按住的音，按**物理键**索引。
///
/// 理由见 `AppState::pc_notes` 的注释：八度一变，同一个物理键对应的音符就换了，
/// 收尾必须回到「按下时那个音」，否则就是挂音。
#[derive(Default, Debug)]
pub(crate) struct PcKeys {
    notes: HashMap<egui::Key, u8>,
}

impl PcKeys {
    /// 记下这个物理键正在响的音；已经按着（键重复）时返回 `false`。
    #[must_use]
    pub(crate) fn press(&mut self, key: egui::Key, note: u8) -> bool {
        self.notes.insert(key, note).is_none()
    }

    /// 松开这个物理键，返回**它当时按响的那个音**。
    pub(crate) fn release(&mut self, key: egui::Key) -> Option<u8> {
        self.notes.remove(&key)
    }

    /// 取走全部正在响的音（关键盘/清音时逐个收尾）。
    pub(crate) fn drain(&mut self) -> Vec<u8> {
        self.notes.drain().map(|(_, note)| note).collect()
    }

    pub(crate) fn clear(&mut self) {
        self.notes.clear();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }
}

/// 电脑键盘 → 相对 C 的半音偏移。A/W/S/E/D/F/T/G/Y/H/U/J/K/O/L/P/;。
pub(crate) fn computer_key_offset(key: egui::Key) -> Option<i32> {
    Some(match key {
        egui::Key::A => 0,
        egui::Key::W => 1,
        egui::Key::S => 2,
        egui::Key::E => 3,
        egui::Key::D => 4,
        egui::Key::F => 5,
        egui::Key::T => 6,
        egui::Key::G => 7,
        egui::Key::Y => 8,
        egui::Key::H => 9,
        egui::Key::U => 10,
        egui::Key::J => 11,
        egui::Key::K => 12,
        egui::Key::O => 13,
        egui::Key::L => 14,
        egui::Key::P => 15,
        egui::Key::Semicolon => 16,
        _ => return None,
    })
}

#[cfg(test)]
mod pc_keys_tests {
    use super::{PcKeys, computer_key_offset};
    use eframe::egui;

    /// 按着键换八度再松手，收尾必须回到**按下时那个音**。
    ///
    /// 老实现按「当前八度算出来的音符」记，换八度后松键算出来是另一个音，
    /// 表里移不掉 → 那个音永远收不到 Note Off（实机：一边弹一边按 Z/X 爬八度，
    /// 最后总有个音挂着）。
    #[test]
    fn octave_shift_still_releases_the_note_that_was_pressed() {
        let octave = 3;
        let pressed = (octave + 1) * 12 + computer_key_offset(egui::Key::A).unwrap();
        let mut keys = PcKeys::default();
        assert!(keys.press(egui::Key::A, pressed as u8));

        // 八度往上爬两格：同一个物理键现在会算出另一个音。
        let shifted = (octave + 2) * 12 + computer_key_offset(egui::Key::A).unwrap();
        assert_ne!(shifted, pressed, "夹具必须让新旧八度算出不同的音");

        assert_eq!(keys.release(egui::Key::A), Some(pressed as u8));
        assert!(keys.is_empty());
    }

    /// 同一个物理键重复按下（键盘自重复）只算一次。
    #[test]
    fn repeated_press_is_ignored() {
        let mut keys = PcKeys::default();
        assert!(keys.press(egui::Key::A, 60));
        assert!(!keys.press(egui::Key::A, 60));
        assert_eq!(keys.release(egui::Key::A), Some(60));
        assert_eq!(keys.release(egui::Key::A), None);
    }
}
