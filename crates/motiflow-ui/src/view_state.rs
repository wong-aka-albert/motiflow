//! egui 视图与交互状态：`ViewState`。
//!
//! 这里只放**这一帧怎么显示、用户正拖到哪**：坐标与命中矩形、面板显隐/宽高、
//! 滚动与缩放、弹层与内联编辑、拖拽、多选集合、浏览器搜索、电平表弹道、窗口标题缓存。
//! 工程/音频/MIDI/录音/导出这类运行状态见 [`crate::state::AppState`]。
//!
//! 字段一律 `pub(crate)`：`ViewState` 只活在 `motiflow-ui` 内部，字段可见性不构成
//! 对外 API（对外仍然只有 `App` 的构造/打开工程/`eframe::App`）。

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use eframe::egui;
use motiflow_core::performance::AutomationTarget;
use motiflow_core::project::{self as core, TrackId};
use motiflow_core::time::Tick;
use motiflow_workspace::audio_controller::AudioController;

use crate::automation::AutomationDrag;
use crate::lanes::{ExpressionLane, LaneDrag, LaneMarquee, LaneValueEdit};
use crate::widgets;
use crate::{ExportConfirm, ExportDialog, PendingAction};

/// 检查器里显示的插件状态徽标。`short` 只占一行，完整原因/字节数在 tooltip。
///
/// 归视图：它是**显示缓存**（含徽标颜色），真实插件状态在
/// `AppState`（`plugin_state_dirty` / `plugin_state_issues` / VST3 state 目录）。
#[derive(Clone, Debug)]
pub(crate) struct PluginStateBadge {
    pub short: String,
    pub detail: String,
    pub color: egui::Color32,
}

impl Default for PluginStateBadge {
    fn default() -> Self {
        Self {
            short: "未保存".to_owned(),
            detail: "还没有保存或恢复记录；Ctrl+S 后这里会显示结果".to_owned(),
            color: crate::theme::TEXT_FAINT,
        }
    }
}

/// egui 视图与交互状态：坐标/矩形、面板显隐与宽高、滚动缩放、弹层与内联编辑、
/// 拖拽、多选集合、浏览器搜索、电平表弹道、窗口标题缓存。
///
/// 只放**这一帧怎么显示、用户正拖到哪**：这里的每一项都可以在下一帧被清掉而不
/// 影响工程、音频引擎或存盘。反过来，[`crate::state::AppState`] 里也不存屏幕坐标。
pub(crate) struct ViewState {
    // ── 面板显隐与宽高（用户意图，不是派生值） ──
    pub(crate) sidebar_open: bool,
    pub(crate) inspector_open: bool,
    /// 左右面板宽度；拖动中栏两侧的把手调整。
    pub(crate) sidebar_w: f32,
    pub(crate) inspector_w: f32,
    /// 卷帘面板开不开。**这是用户意图**（X 按钮 / 视图 → 钢琴卷帘），不是
    /// 「当前片段能不能编」的派生值：音频片段只让卷帘显示占位，绝不在这里写 false
    /// （写了就再也打不开——实机 bug「卷帘在音频轨自动消失」）。
    pub(crate) editor_open: bool,
    pub(crate) editor_h: f32,
    /// 左下角齿轮打开的设置面板。
    pub(crate) settings_open: bool,
    /// 视图状态：三条固定行（速度 / 段落 / 和弦）是否显示。不进工程、不占撤销。
    pub(crate) show_tempo_lane: bool,
    pub(crate) show_section_lane: bool,
    pub(crate) show_chord_lane: bool,

    // ── 编排区几何与滚动：每帧写入的命中矩形（屏幕坐标）、滚动偏移、只读视觉缩放 ──
    pub(crate) bar_w: f32,
    pub(crate) scroll_x: f32,
    /// 编排区轨道的纵向偏移。标尺/段落/和弦固定，轨道区单独滚动。
    pub(crate) scroll_y: f32,
    /// 编排区里「时间轴那一块」的屏幕矩形（不含左侧轨道表头）。
    /// 内联输入框靠它夹回可视范围，历史版本里输入框跑到窗口外就是这么来的。
    pub(crate) arrange_lane: Option<egui::Rect>,
    /// 编排区每帧写入的轨道头矩形（屏幕坐标），内联改名用。
    pub(crate) track_heads: Vec<egui::Rect>,
    /// 编排区每帧写入的段落块/和弦块矩形（屏幕坐标），就地编辑用。
    pub(crate) section_rects: Vec<egui::Rect>,
    /// 正在拖出的新段落范围；松手才写工程。
    pub(crate) section_draw: Option<SectionDraw>,
    pub(crate) chord_rects: Vec<egui::Rect>,
    /// 检查器「音色」那一行的矩形（拖音源进来的落点之一）。
    pub(crate) instrument_slot: Option<egui::Rect>,
    /// 每轨波形视觉增益（Audacity/Ardour 同类只读显示缩放），不改音频/工程。
    pub(crate) waveform_zooms: HashMap<TrackId, f32>,
    /// 浏览器列表的纵向滚动（音源很多时用）。
    pub(crate) browser_scroll: f32,
    /// 设置面板里设备列表的滚动偏移（设备多到放不下时用滚轮）。
    pub(crate) settings_scroll: f32,
    /// 设置面板里 MIDI 设备列表的滚动偏移（同上，上限 4 行）。
    pub(crate) settings_midi_scroll: f32,

    // ── 卷帘视图：缩放、滚动、音高锚点与表情车道布局 ──
    pub(crate) editor_zoom_x: f32,
    pub(crate) editor_zoom_y: f32,
    /// 钢琴卷帘的水平/垂直视口偏移（水平单位像素，垂直单位半音）。
    pub(crate) editor_scroll_x: f32,
    pub(crate) editor_pitch_offset: f32,
    /// `editor_pitch_offset == 0` 时卷帘视口中心对应的音高。
    ///
    /// **只在换片段时按该片段的音域重算一次**，之后只由用户手势（滚轮 / 中键 /
    /// 拖键列）改。早先每帧按 `(最低音 + 最高音) / 2` 现算，画一个音域外的音符
    /// 就把整片网格推走一段，指针底下的音高跟着跑 —— 输入时视口必须钉死。
    pub(crate) editor_pitch_anchor: i32,
    /// 上面那个基准是按哪个片段算的（`ClipId`）。对不上就说明换片段了。
    pub(crate) editor_pitch_anchor_clip: Option<u64>,
    /// 卷帘下方的表情车道（视图状态，不进工程/不占撤销）。
    ///
    /// 力度默认常开；其余车道按固定顺序 延音 → 调制 → 表情 → 弯音 展开。
    pub(crate) expression_lanes: BTreeSet<ExpressionLane>,
    /// 每条车道的高度（像素）。拖车道头底边改，属于视图状态。
    pub(crate) lane_heights: [f32; ExpressionLane::COUNT],

    // ── 选择与浏览器/创建模式：选区、搜索词、已展开的车道、拖动中的落点标记 ──
    //
    // 选区一律归视图：它不写进工程、不占撤销，换片段/撤销/打开工程后可以整批清掉。
    // 「当前编辑哪一块」「选中哪条轨」这种**跨帧指向工程对象**的引用存 `AppState::refs`
    // （稳定 ID），不是这里——否则删片段/删轨之后就得在两处各修一份。
    /// 卷帘里选中的音符（片段内下标，升序）。多选是常态：画鼓、改和弦力度、
    /// 整段挪动都要一次动一批，所以从一开始就用集合而不是 `Option<usize>`。
    pub(crate) selected_notes: BTreeSet<usize>,
    /// 编排区选中的片段（多选）；空 = 只有 `refs.editor_clip`（当前编辑片段）。
    pub(crate) clip_selection: BTreeSet<core::ClipRef>,
    /// 选区被显式清空（框选没碰到任何片段 / 刚删完）：
    /// 此时 `selected_clip_refs()` **不能**回退成当前编辑片段，否则 Delete 会删框外的主片段。
    pub(crate) clip_selection_cleared: bool,
    /// Shift+拖空白处框选中的屏幕矩形（起点、当前点）。
    pub(crate) clip_marquee: Option<(egui::Pos2, egui::Pos2)>,
    /// 框选手势开始时的基准选区：Ctrl+Shift 是并集，普通框选是空集。
    pub(crate) clip_marquee_base: BTreeSet<core::ClipRef>,
    /// CC / 弯音车道的选中事件（`clip.performance` 全局下标）。
    ///
    /// 与音符选区**互斥**：选中一边会清掉另一边，Delete 的目标永远确定；
    /// 这不会删除另一边的数据，只是不让两个选区同时指着两批东西。
    pub(crate) lane_selection: BTreeSet<usize>,
    pub(crate) lane_selection_lane: Option<ExpressionLane>,
    /// 浏览器光标（组下标, 项下标）。「这一轨现在用哪个音色」不存这里，
    /// 直接从 `project.tracks[..].instrument` 推导，撤销/打开工程后不会错位。
    pub(crate) selected_browser: Option<(usize, usize)>,
    /// 浏览器搜索词。空 = 不过滤。
    pub(crate) browser_query: String,
    /// 浏览器只显示「最近用过」的音源（和搜索叠加）。
    pub(crate) browser_recent_only: bool,
    /// 上一帧搜索框有没有焦点。
    ///
    /// 不能现问：egui 在 `begin_pass` 里就把 Esc 的焦点收走了，等到快捷键层
    /// 再看 `memory().focused()` 已经是 None——所以自己记一帧。
    pub(crate) browser_search_focused: bool,
    /// Ctrl+F：下一帧把焦点给搜索框（按键层拿不到那个 `Id`，只能这样传）。
    pub(crate) focus_browser_search: bool,
    /// 浏览器里正在被拖的音源（拖动中的高亮和落点都用它）。
    pub(crate) browser_drag: Option<PathBuf>,
    /// 音源增益拖动：正在拖哪一条音源。
    ///
    /// 只用来判断“拖动中不落盘”（`set_instrument_gain` 每帧写 3 KB JSON
    /// 会让拖动发抖）；数值本身用 `drag_delta()` 的**帧间位移**累加。
    pub(crate) gain_drag: Option<PathBuf>,
    /// 创建模式：编排区空白单击加片段，卷帘里空白单击/拖动画音符。
    ///
    /// 一个开关管两个编辑区，和指针模式（选择/框选）互斥；创建与定位/选择分流，
    /// 不占双击或右键。视图状态，不进工程、不占撤销。
    pub(crate) clip_insert_mode: bool,
    /// 编排区已展开的轨道自动化车道（视图状态，不进工程/不占撤销）。
    pub(crate) automation_open: BTreeSet<(TrackId, AutomationTarget)>,

    // ── 拖拽与双击判定中的临时状态（手势结束即清） ──
    pub(crate) note_drag: Option<NoteDrag>,
    pub(crate) note_draw: Option<NoteDraw>,
    pub(crate) note_marquee: Option<NoteMarquee>,
    pub(crate) clip_drag: Option<ClipDrag>,
    /// 正在拖轨道头重排顺序（拖动中只画插入线，松手才改工程）。
    pub(crate) track_drag: Option<TrackDrag>,
    pub(crate) loop_drag: Option<LoopDrag>,
    /// 段落/和弦的横向拖动。
    pub(crate) marker_drag: Option<MarkerDrag>,
    /// 上一次单击落在哪个段落/和弦上（标记 + 时刻）。
    ///
    /// egui 自己的双击窗口是 0.3 s，比 Windows 默认双击速度还快一截；
    /// 慢一点的双击会被拆成两次单击，表现就是「双击改名没反应」（实机报过）。
    /// 所以自己记一次点击，窗口放宽到 [`crate::MARKER_DOUBLE_CLICK_WINDOW`]。
    pub(crate) marker_click: Option<(Marker, f64)>,
    /// 指针按下时命中的块和位置。
    ///
    /// 段落/和弦/轨道头都是可拖动控件，指针抖一两个像素
    /// `Response::clicked()` 就不触发——实机「双击改名没反应」的根子在这里。
    /// 所以自己看指针：**按下只记录、不做任何事**，松开时位移够小才算一次点击。
    pub(crate) marker_press: Option<(Marker, egui::Pos2)>,
    /// 正在拖的速度点：`base` 是按下那一刻的整张速度表。
    ///
    /// 每帧从 `base` 重算，不从当前工程累加：拖过好几个小节再拖回来，
    /// 累积误差会把点甩到别处。
    pub(crate) tempo_drag: Option<TempoDrag>,
    /// 速度段上的双击（切换阶梯 / 渐变）。
    ///
    /// 和 [`Self::marker_click`] 同样的理由自己记一份：egui 的 0.3 s 窗口比
    /// Windows 默认双击速度还快，慢一点的双击在速度段上就完全没反应。
    pub(crate) tempo_seg_click: Option<(Tick, f64)>,
    /// 选中的速度点（选中后 ↑/↓ 微调、Del 删除）。
    pub(crate) tempo_selected: Option<Tick>,
    /// 车道里正在进行的拖动（画笔 / 拖点 / 力度）。
    pub(crate) lane_drag: Option<LaneDrag>,
    /// Shift+拖空白 = 车道框选。
    pub(crate) lane_marquee: Option<LaneMarquee>,
    /// 正在拖车道头底边：车道 + 起点指针 y + 起始高度。
    pub(crate) lane_resize: Option<(ExpressionLane, f32, f32)>,
    /// 双击事件点/力度柱弹出的精确数值输入框。
    pub(crate) lane_value_edit: Option<LaneValueEdit>,
    /// 正在拖的自动化断点。
    pub(crate) automation_drag: Option<AutomationDrag>,
    /// 上一次单击的自动化断点：双击删除用它做手工判定（和段落/和弦标记一致），
    /// 不依赖 egui 在拖动之后对 click count 的重置。
    pub(crate) automation_click: Option<(TrackId, AutomationTarget, usize, f64)>,
    /// 这次手势是哪个控件开的（egui `Id`）。推子/滑杆用它判断「主键还按着，
    /// 我就还在被拖」——egui 在任何按键松手时都会清 `dragged`，只靠 `Response` 认不出。
    ///
    /// 归视图：它是**控件交互身份**（哪只手在拖），不是音频语义；一次手势该不该
    /// 重建引擎由 `AppState::gesture_kind`（`GestureKind`）回答。
    pub(crate) gesture_owner: Option<egui::Id>,
    /// 上一次在卷帘空白处的单击（屏幕坐标 + 时刻），双击建音符用它。
    ///
    /// egui 自己的双击窗口 0.3 s 比 Windows 默认还快，慢一点的双击会被拆成
    /// 两次单击（段落/和弦改名踩过同样的坑，见 `marker_click`）。所以这里
    /// 自己记一份，窗口用 [`crate::MARKER_DOUBLE_CLICK_WINDOW`]。
    pub(crate) note_click: Option<(egui::Pos2, f64)>,
    /// 上一次在编排区空白轨道上的单击（屏幕坐标 + 时刻）：双击建空白片段。
    /// 和 `note_click` 同一套窗口/容差，理由也一样。
    pub(crate) lane_click: Option<(egui::Pos2, f64)>,
    pub(crate) pressed_key: Option<(u8, f64)>,
    pub(crate) midi_popup: bool,
    pub(crate) midi_popup_pos: egui::Pos2,
    /// 标尺右键菜单打开的那一小节（0 起）。只在菜单打开期间有意义。
    pub(crate) tempo_menu_bar: Option<i64>,

    // ── 菜单、弹层、内联编辑与待确认动作 ──
    //
    // `pending` / `save_then` / `allow_close` / `close_now` 是**关窗与未保存确认这条
    // UI 流程**的开关（等用户点哪颗按钮），不是工程状态：真正的保存点、脏标记在
    // `Session` / `App::is_dirty` 那边。
    /// 顶栏正打开着的那个菜单（下标同 `MENU_*`）；`None` = 全部收起。
    pub(crate) menu_open: Option<usize>,
    /// 顶栏 BPM 的内联编辑器。
    pub(crate) value_edit: Option<ValueEdit>,
    /// 盖在原位上的内联输入框（轨道名/段落名/和弦符号）。
    pub(crate) inline_edit: Option<InlineEdit>,
    /// 调性下拉的锚点矩形（`None` = 没打开）。
    pub(crate) key_popup: Option<egui::Rect>,
    /// 拍号弹层的锚点矩形；`time_sig_text` 是分子输入框的草稿。
    pub(crate) time_sig_popup: Option<egui::Rect>,
    /// 弹层编辑的变化点。tick 0 = 顶栏的起始拍号。
    pub(crate) time_sig_tick: Tick,
    pub(crate) time_sig_text: String,
    /// 只在打开弹层的第一帧全选原分子，随后把选区控制权还给用户。
    pub(crate) time_sig_select_all: bool,
    /// 「导出音频…」弹窗里的选项；`None` = 关着。只存 UI，不写工程、不占撤销。
    pub(crate) export_dialog: Option<ExportDialog>,
    /// 点「导出」时目标已存在：先问一次覆盖/另存为。
    pub(crate) export_confirm: Option<ExportConfirm>,
    /// 等待确认「未保存改动」的操作。
    pub(crate) pending: Option<PendingAction>,
    /// 「保存并继续」时暂存的动作，等另存为对话框确认后执行。
    pub(crate) save_then: Option<PendingAction>,
    /// 用户已经确认关窗，不再拦第二次。
    pub(crate) allow_close: bool,
    /// 确认后要主动发 `ViewportCommand::Close`（`perform_action` 里没有 ctx）。
    pub(crate) close_now: bool,
    /// 关窗被插件状态警告拦下：正在等用户确认。
    pub(crate) plugin_state_close_prompt: bool,

    // ── 状态栏提示与视觉反馈（提示文本、插件状态徽标、电平表弹道、窗口标题缓存） ──
    /// 状态栏这一帧显示的那句话。
    ///
    /// 归视图：它是**给用户看的反馈**，不是运行事实——真实状态在 `AppState`
    /// （音频错误、加载进度、录音丢失计数）里，这里只是本帧渲染出来的文本。
    pub(crate) status_hint: String,
    /// 本帧的提示是「拒绝/失败」这类话：拖动反馈不许把它盖掉。
    /// 每帧开头清一次（见 `App::tick`），所以它只保护被拒绝的那一帧。
    pub(crate) hint_locked: bool,
    /// 每轨（按稳定 uid）最近一次保存/恢复结果，检查器用。
    ///
    /// 归视图：徽标带颜色、只给检查器看；插件**运行状态**（脏标记、问题清单、
    /// 打开着编辑器的轨、VST3 state 目录）在 `AppState`。
    pub(crate) plugin_state_badges: HashMap<u64, PluginStateBadge>,
    /// 电平表显示值（峰值保持 + 回落都在 UI 侧算）。
    pub(crate) meters: Meters,
    /// 上次发给窗口的标题。`send_viewport_cmd` 本身会请求重绘，
    /// 每帧无条件发就等于让界面永不停帧，所以只在标题真的变了才发。
    pub(crate) window_title_sent: Option<String>,
}

/// 钢琴卷帘里正在拖的音符。拖动开始只压一次 undo，松开时才重建音频。
#[derive(Clone, Debug)]
pub(crate) struct NoteDrag {
    pub track: usize,
    pub clip: usize,
    pub note: usize,
    pub mode: NoteDragMode,
    pub start_pointer: egui::Pos2,
    /// 拖动开始时被拖音符的原值。多选整体拖动时，每只都按自己的原值
    /// 加**同一个**位移；只存主音符的话，重复累积会越拖越快。
    pub group: Vec<NoteSnapshot>,
    pub changed: bool,
}

/// 拖动开始时某只音符的原值（tick 是片段内坐标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NoteSnapshot {
    pub index: usize,
    pub at_ticks: i64,
    pub key: i32,
    pub length_ticks: i64,
}

/// 卷帘里正在拉的框选矩形。选中不是工程状态，所以不压 undo。
#[derive(Clone, Debug)]
pub(crate) struct NoteMarquee {
    pub track: usize,
    pub clip: usize,
    pub start: egui::Pos2,
    pub current: egui::Pos2,
    /// Ctrl 加选：并到原有选中上，而不是替换。
    pub additive: bool,
}

/// 拖横条（音符 / 片段）时抓的是哪儿。
///
/// 两端都是改长：右端拖尾巴，左端拖起点、尾巴钉在原处。
/// 早先只有右端能改长，而且判定用的是「拖起来那一刻的指针位置」——
/// 从右端往左一拉就跨过阈值变成整条拖动，于是「想缩短反而把整条拖走了」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoteDragMode {
    /// 抓的是中间：整条挪位置。
    Move,
    /// 抓的是左端：改起点，有尾的那一头不动。
    ResizeStart,
    /// 抓的是右端：改长度，起点不动。
    ResizeEnd,
}

/// 在卷帘空白处用鼠标画的新音符。拖动只改长度，松开时才重建音频。
#[derive(Clone, Debug)]
pub(crate) struct NoteDraw {
    pub track: usize,
    pub clip: usize,
    pub note: usize,
    /// 新音符在片段内的起点；拖画笔时用它钉住左沿。
    pub start_tick: Tick,
}

/// 正在拖的循环括号：整体平移、改左端、改右端。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LoopDragMode {
    Move,
    Start,
    End,
}

/// 标尺上的循环括号拖动状态。
///
/// 记的是按下时的小节位置而不是每帧增量：按小节吸附的增量拖动会累积漂移，
/// 而「锚点 + 取整位移」每帧都从同一个基准算，松手就是想要的位置。
#[derive(Clone, Copy, Debug)]
pub(crate) struct LoopDrag {
    pub mode: LoopDragMode,
    pub anchor_bar: f32,
    pub start: Tick,
    pub end: Tick,
}

/// 编排区正在拖的片段。
///
/// 存的是 **`ClipId` + 当前所在轨的 `TrackId`**，不是行/列下标：跨轨拖动会
/// 把片段挪进另一个 `Vec`，存下标的话松手那一帧就找不回自己了。
///
/// 手势起点和长度是**精确 tick**，不是整小节：P3 拆出来的片段可以是半小节甚至
/// 1/16。按整数小节存的话，一次纯垂直的跨轨拖动会把 `[1920, 3840)` 挪成
/// `[0, 3840)`——位置和长度一起变，音符的绝对播放时间也跟着变（review 2.1）。
#[derive(Clone, Debug)]
pub(crate) struct ClipDrag {
    pub id: core::ClipId,
    /// 片段现在在哪条轨。跨轨落地之后跟着更新，下一帧按它解析位置。
    pub track: TrackId,
    /// 拖动开始时它在哪条轨。松手时靠它说「移到了哪」。
    pub origin: TrackId,
    pub mode: NoteDragMode,
    pub start_pointer: egui::Pos2,
    /// 按下时片段的起点（精确 tick）。
    pub start_tick: Tick,
    /// 按下时的长度（精确 tick）。只有两端缩放会改它。
    pub len_tick: Tick,
    pub changed: bool,
    /// 这一帧的候选位置跟目标轨上别的片段叠上了：没写入，片段停在最后合法位置。
    /// 绘制用它把描边画红（P2 的「挡住」反馈）。
    pub conflict: bool,
}

/// 正在拖轨道头重排顺序。
///
/// 拖动中**只画插入线、不动工程**：顺序在松手时一次落地，撤销就是一层，
/// 也不会出现「拖到一半每帧都在重排、`Vec` 顺序抖个不停」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TrackDrag {
    pub id: TrackId,
    /// 按下时它在第几行。
    pub from: usize,
    /// 现在指针在第几行（松手后插到这个位置）。
    pub target: usize,
}

/// 就地文本编辑的目标：段落名、和弦符号、轨道名都走同一套叠层输入框，
/// 以后再加新的重命名时不用再写一遍焦点/提交逻辑。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum InlineTarget {
    Track(usize),
    Section(usize),
    Chord(usize),
    /// 标尺上的速度点：提交时写 `project.tempo`。
    Tempo(Tick),
}

/// 盖在原位上的内联输入框状态。
#[derive(Clone, Debug)]
pub(crate) struct InlineEdit {
    pub target: InlineTarget,
    pub text: String,
    /// 被盖住那块区域在屏幕上的矩形，输入框直接盖在这里。
    pub rect: egui::Rect,
    /// 第一帧无条件抢一次焦点。只检查「当前没人有焦点」是不够的：
    /// 编排区/轨道头本身都是可点击控件，点完焦点可能停在别处，
    /// 输入就全跑到全局快捷键上了（实测按 Delete 会删片段）。
    pub focused: bool,
}

/// 编排区里可横向拖动的标记。段落和和弦共用一套拖动逻辑。
///
/// `Track` 只是复用「双击判定」的那套状态（`marker_click` / `marker_press`），
/// 不参与横向拖动。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Marker {
    Section(usize),
    Chord(usize),
    Track(usize),
}

/// 段落/和弦的横向拖动状态（按小节吸附）。
#[derive(Clone, Debug)]
pub(crate) struct MarkerDrag {
    pub marker: Marker,
    /// 按下时指针的 x（屏幕坐标）。
    pub start_pointer_x: f32,
    /// 按下时标记所在的小节。
    pub start_bar: i64,
    /// 段落右端所在的小节（拖右边缘时用）。
    pub end_bar: i64,
    /// 段落拖动的是整块、左边缘还是右边缘。
    pub section_edge: SectionEdge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SectionEdge {
    Move,
    Start,
    End,
}

/// 在段落行上拖出一段范围（Studio One Paint 工具的做法）。
#[derive(Clone, Copy, Debug)]
pub(crate) struct SectionDraw {
    pub start_bar: i64,
    pub current_bar: i64,
}

/// 顶栏就地输入框现在编辑哪一个值。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ValueField {
    Bpm,
    Bars,
}

/// 顶栏数值的内联编辑器状态（BPM / 工程长度）。
///
/// 只有连续量或自由整数用「就地输入」；拍号是「分子 × 分母」两个有限维度
/// （见 [`crate::chrome::time_signature_menu`]），调性是 12 根音 × 大小调，
/// 两者都做成弹层选择，不让人手打格式。
#[derive(Clone, Debug)]
pub(crate) struct ValueEdit {
    pub kind: ValueField,
    pub text: String,
    /// 字段在屏幕上的矩形：输入框直接盖在原位。
    pub rect: egui::Rect,
    /// 第一帧无条件抢一次焦点。只有「当前没人有焦点」才抢是不够的：
    /// 从编排区/卷帘点过来时，焦点还留在那边，输入就全跑到快捷键上了
    /// （实测按 Delete 会删片段）。
    pub focused: bool,
}

/// 正在拖的速度点。
///
/// 和 [`crate::automation::AutomationDrag`] 一个路子：按下时拍一张整表快照，
/// 每帧从快照 + 指针重算，而不是在当前工程上累加。
#[derive(Clone, Debug)]
pub(crate) struct TempoDrag {
    /// 被拖的点在下标（拖动期间只有它在变，表结构不动）。
    pub index: usize,
    /// 按下那一刻指针的 y。
    pub anchor_y: f32,
    /// 按下那一刻这个点的 BPM。
    pub anchor_bpm: f64,
    /// 每像素多少 BPM。
    ///
    /// 拖动按这个固定比例算，**不**按车道当前高度夹取：夹在可视高度里的话，
    /// 指针拖到车道底边就「拖不动了」——那是值撞到映射下限，不是没收到事件。
    pub bpm_per_px: f64,
    /// 拖动期间冻结的纵向绘制范围。
    ///
    /// 不冻结的话，值一变范围就跟着重新自适应，点看起来又被「吸」回边界。
    pub band_lo: f64,
    pub band_hi: f64,
}

/// 电平表的显示状态。音频线程只发布峰值，时间常数全在这里。
#[derive(Default)]
pub(crate) struct Meters {
    pub master_l: f32,
    pub master_r: f32,
    pub tracks: Vec<TrackMeter>,
    /// 主输出过载（峰值 > 0 dBFS，设备端会被钳成方波）。
    pub clip: bool,
    clip_until: f64,
    last: f64,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct TrackMeter {
    pub level: f32,
    pub clip: bool,
    clip_until: f64,
}

/// 回落的指数时间常数（秒）：约 120ms 掉到 37%，看着是"跟手地掉下去"。
///
/// 之前用的是"峰值保持 0.9s + 匀速回落"，结果峰值一旦单调下降，
/// 条子先僵一秒再掉一格——看着像一秒才刷新一次，其实是弹道太钝。
const METER_RELEASE: f32 = 0.12;

/// 过载灯锁存的时长（秒）。瞬态削顶只有一帧，不锁存根本看不见。
const CLIP_HOLD: f64 = 1.2;

impl Meters {
    /// 读一次音频线程的峰值并推进显示值。返回 true = 还在动，需要继续排帧。
    pub(crate) fn update(&mut self, audio: Option<&AudioController>, now: f64) -> bool {
        let dt = if self.last > 0.0 {
            ((now - self.last) as f32).clamp(0.0, 0.1)
        } else {
            0.0
        };
        self.last = now;
        let (pl, pr) = audio
            .map(|audio| audio.engine.master_peaks())
            .unwrap_or((0.0, 0.0));
        let mut busy = false;
        self.clip = step_clip(&mut self.clip_until, now, pl.max(pr));
        busy |= self.clip;
        busy |= step_meter(&mut self.master_l, pl, dt);
        busy |= step_meter(&mut self.master_r, pr, dt);
        let count = audio
            .map(|audio| audio.snapshot().tracks.len())
            .unwrap_or(0);
        self.tracks.resize(count, TrackMeter::default());
        self.tracks.truncate(count);
        for (index, meter) in self.tracks.iter_mut().enumerate() {
            let peak = audio
                .map(|audio| audio.engine.track_peak(index))
                .unwrap_or(0.0);
            meter.clip = step_clip(&mut meter.clip_until, now, peak);
            busy |= meter.clip;
            busy |= step_meter(&mut meter.level, peak, dt);
        }
        busy
    }

    /// 轨道头的显示值。
    pub(crate) fn track_level(&self, index: usize) -> f32 {
        self.tracks
            .get(index)
            .map(|meter| meter.level)
            .unwrap_or(0.0)
    }

    /// 这条轨刚才有没有削顶。
    pub(crate) fn track_clipped(&self, index: usize) -> bool {
        self.tracks.get(index).is_some_and(|meter| meter.clip)
    }

    /// 轨道重排：电平表跟着换位置。
    ///
    /// `tracks` 和工程里的轨道按同一个下标对齐（`update` 每帧按快照长度对齐），
    /// 所以重排必须用同一个置换，否则重排后的那一两帧里电平条会挂到邻居身上。
    pub(crate) fn reorder(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tracks.len() {
            return;
        }
        let meter = self.tracks.remove(from);
        let to = to.min(self.tracks.len());
        self.tracks.insert(to, meter);
    }
}

/// 过载锁存：峰值超过 0 dBFS 就点亮，并保持 [`CLIP_HOLD`] 秒。
///
/// 削顶经常只有一两个样本，不锁存的话灯根本来不及看见。
/// 返回灯现在是不是亮的。
pub(crate) fn step_clip(until: &mut f64, now: f64, peak: f32) -> bool {
    if peak.is_finite() && peak > 1.0 {
        *until = now + CLIP_HOLD;
    }
    now < *until
}

/// 单条电平的弹道：起音立刻跟满（不漏瞬态），回落用指数。
pub(crate) fn step_meter(level: &mut f32, peak: f32, dt: f32) -> bool {
    let peak = if peak.is_finite() { peak } else { 0.0 };
    if peak >= *level {
        *level = peak;
    } else if dt > 0.0 {
        *level += (peak - *level) * (1.0 - (-dt / METER_RELEASE).exp());
    }
    // 低于显示下限（-48 dB ≈ 0.004）直接归零：条子已经看不见了，
    // 再挂着一个正数只会让 request_repaint_after 无限排下去。
    if *level < widgets::METER_FLOOR {
        *level = 0.0;
    }
    *level > 0.0
}

/// 电平表弹道（起音/回落/过载锁存）与重排对齐的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 过载灯必须锁存：削顶常常只有一两个样本，不锁存根本看不见。
    /// 反过来，峰值回到正常后要自己灭掉，不能一直亮着吓人。
    #[test]
    fn clip_light_latches_then_clears() {
        let mut until = 0.0;
        assert!(!step_clip(&mut until, 1.0, 0.9), "没超过 0 dBFS 不该亮");
        assert!(step_clip(&mut until, 1.0, 1.02), "超过 0 dBFS 必须亮");
        // 峰值早就掉回 0.2 了，灯还得亮着——这就是锁存的意义。
        assert!(step_clip(&mut until, 1.5, 0.2));
        assert!(step_clip(&mut until, 2.1, 0.0));
        assert!(!step_clip(&mut until, 2.3, 0.0), "1.2 秒后必须灭");
    }

    /// 电平表按行号和工程里的轨道对齐：重排必须用同一个置换，
    /// 否则重排后的那一两帧里条子会挂到邻居身上。
    #[test]
    fn meters_follow_a_track_reorder() {
        let mut meters = Meters::default();
        for level in [0.1, 0.2, 0.3] {
            meters.tracks.push(TrackMeter {
                level,
                ..Default::default()
            });
        }

        meters.reorder(0, 2);
        assert_eq!(
            meters.tracks.iter().map(|m| m.level).collect::<Vec<_>>(),
            vec![0.2, 0.3, 0.1]
        );

        meters.reorder(2, 0);
        assert_eq!(
            meters.tracks.iter().map(|m| m.level).collect::<Vec<_>>(),
            vec![0.1, 0.2, 0.3]
        );

        // 位置没变 / 越界都不该 panic，也不该动顺序。
        meters.reorder(1, 1);
        meters.reorder(9, 0);
        assert_eq!(
            meters.tracks.iter().map(|m| m.level).collect::<Vec<_>>(),
            vec![0.1, 0.2, 0.3]
        );
    }

    /// 电平表必须**彻底**归零：只要残留一个 1e-5 级的正数，
    /// tick 里就会一直 request_repaint_after，空闲 CPU 又烧回去了。
    #[test]
    fn meter_decays_to_exact_zero() {
        let mut level = 0.5;
        let mut busy = true;
        for _ in 0..80 {
            busy = step_meter(&mut level, 0.0, 0.05);
        }
        assert!(!busy, "静音 4 秒后还要求继续重绘");
        assert_eq!(level, 0.0);
    }

    /// 起音立刻跟满（不许漏瞬态）；回落要**每帧都在动**，
    /// 不能像之前的"峰值保持 0.9s"那样先僵住再掉一格。
    #[test]
    fn meter_rises_instantly_and_falls_every_frame() {
        let mut level = 0.0;
        assert!(step_meter(&mut level, 0.4, 0.016));
        assert_eq!(level, 0.4);

        let mut prev = level;
        let mut steps = 0;
        while level > 0.0 && steps < 100 {
            step_meter(&mut level, 0.0, 0.016);
            assert!(level < prev, "回落时每一帧都必须有变化");
            prev = level;
            steps += 1;
        }
        // 120ms 时间常数 + -48dB 的显示下限，大约 35 帧（≈0.55s）掉干净。
        assert!(steps < 45, "回落太慢：{steps} 帧");
        assert_eq!(level, 0.0);
    }
}
