//! App 级交互测试台：把 `{按下 → 若干次移动 → 抬起}` 按帧喂进 `App::frame_ui`。
//!
//! 为什么要有它：合成鼠标在真窗口里进不了 egui 的拖动阈值（走不通 winit），
//! 于是「拖片段 / 拖轨道 / 推子 Esc」这些只能手测。这里绕开窗口——
//! 自己造 `egui::Context`、自己拼 `RawInput`，一帧一帧地喂，**同一套 UI 代码**
//! 照样跑。验的是 `App` 的行为，不是 egui 的行为。
//!
//! 三条约定：
//!
//! - 布局坐标不抄第二份：片段画在哪由 `probe` 在画的那一帧记下来；
//! - 不接声卡（`App::for_test`），也不读写配置目录；
//! - 时间是假的：每帧 +1/60 秒，egui 的点击/拖动判定才有确定结果。

#![cfg(test)]

use eframe::egui;

use super::App;
use super::probe;

/// 一次「帧」要喂给 egui 的东西，等价于 winit 那边转出来的 `RawInput`。
pub(crate) struct Bench {
    ctx: egui::Context,
    pub(crate) app: App,
    screen: egui::Rect,
    time: f64,
    /// 光标当前在哪：egui 要每次移动都报坐标，抬起来也一样。
    pointer: egui::Pos2,
    /// 这一帧按着哪些修饰键。egui 的 `InputState::modifiers` 是**跨帧保留**的，
    /// 只能靠 `Event::ModifiersChanged` 改——不报这个事件，`i.modifiers.command`
    /// 永远是 false，Ctrl+A 这类快捷键就测不出来。
    modifiers: egui::Modifiers,
}

impl Bench {
    pub(crate) fn new() -> Self {
        let ctx = egui::Context::default();
        let app = App::for_test(ctx.clone());
        let mut bench = Self {
            ctx,
            app,
            screen: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0)),
            time: 0.0,
            pointer: egui::Pos2::new(10.0, 10.0),
            modifiers: egui::Modifiers::default(),
        };
        // 前两帧只是把布局和字体建起来：第一帧很多矩形还没见过光标。
        bench.frame(Vec::new());
        bench.frame(Vec::new());
        bench
    }

    /// 跑一帧并把这一帧画出来的图元留下来（断言「有没有画那圈高亮」用）。
    pub(crate) fn frame_capture(&mut self) -> Vec<egui::epaint::ClippedShape> {
        let mut output = self.frame_output(Vec::new());
        // 抓图元的地方没有渲染器，纹理上传（新字形等）没人接；
        // 不主动丢掉，epaint 在 Drop 时会 panic：「Deltas need to be handled」。
        output.textures_delta.clear();
        std::mem::take(&mut output.shapes)
    }

    /// 跑一帧。`events` 是这一帧收到的事件（顺序就是先后顺序）。
    pub(crate) fn frame(&mut self, events: Vec<egui::Event>) {
        self.frame_with(events, egui::Modifiers::default());
    }

    /// 跑一帧，并声明这一帧按着哪些修饰键。
    ///
    /// `InputState::modifiers` 来自 `RawInput::modifiers`，不是从 Key 事件里推的——
    /// 只把修饰键塞进事件、不设这里，App 里的 `i.modifiers.command` 永远是 false。
    pub(crate) fn frame_with(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers) {
        let mut output = self.frame_output_with(events, modifiers);
        output.textures_delta.clear();
    }

    /// 真正跑一帧并返回 `FullOutput`。所有 `frame*` 都从这里过。
    pub(crate) fn frame_output_with(
        &mut self,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        probe::clear();
        self.time += 1.0 / 60.0;
        let mut events = events;
        if modifiers != self.modifiers {
            events.insert(0, egui::Event::ModifiersChanged(modifiers));
            self.modifiers = modifiers;
        }
        let raw = egui::RawInput {
            screen_rect: Some(self.screen),
            time: Some(self.time),
            events,
            focused: true,
            ..Default::default()
        };
        let app = &mut self.app;
        // `run_ui` 就是 eframe 每帧做的事：给一块 root Ui，App 在上面摆面板。
        self.ctx.run_ui(raw, |ui| app.frame_ui(ui))
    }

    fn frame_output(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.frame_output_with(events, egui::Modifiers::default())
    }

    /// 光标移动一帧（不按键）。
    pub(crate) fn move_to(&mut self, pos: egui::Pos2) {
        self.pointer = pos;
        self.frame(vec![egui::Event::PointerMoved(pos)]);
    }

    /// 发一次滚轮事件；`modifiers` 同时进事件和本帧输入状态
    /// （egui 的 `zoom_delta` 只认事件里带的 Ctrl/Command）。
    pub(crate) fn wheel(&mut self, delta: egui::Vec2, modifiers: egui::Modifiers) {
        self.frame_with(
            vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers,
            }],
            modifiers,
        );
    }

    /// 在某处按下：先把光标挪过去（真鼠标就是这样），下一帧再按下。
    pub(crate) fn press(&mut self, pos: egui::Pos2) {
        self.move_to(pos);
        self.frame(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        }]);
    }

    /// 按住拖到某处（只报移动，按住状态由 egui 自己记）。
    pub(crate) fn drag_to(&mut self, pos: egui::Pos2) {
        self.pointer = pos;
        self.frame(vec![egui::Event::PointerMoved(pos)]);
    }

    pub(crate) fn release(&mut self, pos: egui::Pos2) {
        self.pointer = pos;
        self.frame(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]);
    }

    /// 按下 / 松开**其它**键（中键、右键）。
    ///
    /// 用得上它的地方只有一处：egui 在**任何**按键的 `Released` 上都会清掉 `dragged`，
    /// 中键点一下就会把主键的拖动掐断——这条路只有合成中键才测得到。
    pub(crate) fn press_button(&mut self, pos: egui::Pos2, button: egui::PointerButton) {
        if self.pointer != pos {
            self.move_to(pos);
        }
        self.frame(vec![egui::Event::PointerButton {
            pos,
            button,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        }]);
    }

    pub(crate) fn release_button(&mut self, pos: egui::Pos2, button: egui::PointerButton) {
        if self.pointer != pos {
            self.move_to(pos);
        }
        self.frame(vec![egui::Event::PointerButton {
            pos,
            button,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]);
    }

    /// 带修饰键的点击（Ctrl+点击 / Shift+点击）。
    pub(crate) fn click_with(&mut self, pos: egui::Pos2, modifiers: egui::Modifiers) {
        self.move_to(pos);
        self.pointer = pos;
        self.frame_with(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            }],
            modifiers,
        );
        self.frame_with(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
            modifiers,
        );
    }

    /// 带修饰键的拖动（Shift+拖空白 = 框选）。
    pub(crate) fn drag_with(
        &mut self,
        from: egui::Pos2,
        to: egui::Pos2,
        steps: usize,
        modifiers: egui::Modifiers,
    ) {
        self.move_to(from);
        self.pointer = from;
        self.frame_with(
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            }],
            modifiers,
        );
        let steps = steps.max(1);
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            let pos = from + (to - from) * t;
            self.pointer = pos;
            self.frame_with(vec![egui::Event::PointerMoved(pos)], modifiers);
        }
        self.pointer = to;
        self.frame_with(
            vec![egui::Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
            modifiers,
        );
    }

    /// 完整的一手拖动：按下 → 分几步挪过去 → 抬起。
    ///
    /// 分步是为了越过 egui 的点击/拖动阈值（6 px）：一步跨过去会被当成
    /// 「点击了别处」，而不是拖动。
    pub(crate) fn drag(&mut self, from: egui::Pos2, to: egui::Pos2, steps: usize) {
        self.press(from);
        let steps = steps.max(2);
        for step in 1..=steps {
            let t = step as f32 / steps as f32;
            self.drag_to(from + (to - from) * t);
        }
        self.release(to);
    }

    /// 当前焦点落在哪个 Id 上（调试用）。
    pub(crate) fn focused_id(&self) -> Option<egui::Id> {
        self.ctx.memory(|memory| memory.focused())
    }

    /// 焦点是不是在浏览器搜索框上。
    pub(crate) fn focus_is_search(&self) -> bool {
        self.ctx.memory(|memory| memory.focused()) == Some(egui::Id::new("browser_search"))
    }

    /// 往当前有焦点的输入框里打字。
    pub(crate) fn type_text(&mut self, text: &str) {
        self.frame(vec![egui::Event::Text(text.to_owned())]);
    }

    /// 按一个键（带修饰键），按一帧、松一帧。
    pub(crate) fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        let event = |pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        self.frame_with(vec![event(true)], modifiers);
        self.frame_with(vec![event(false)], modifiers);
        // 松掉修饰键：不让 Ctrl 漏到下一帧的快捷键判断里。
        self.frame_with(Vec::new(), egui::Modifiers::default());
    }

    /// 这一帧里第 `at` 个片段画在哪（交互矩形，已裁到轨道区）。
    pub(crate) fn clip_rect(&self, at: motiflow_core::project::ClipRef) -> egui::Rect {
        probe::clip_rect(at).unwrap_or_else(|| panic!("片段 {at:?} 这一帧没画出来"))
    }

    /// 检查器里某一行（"volume" / "pan"）这一帧画在哪。
    pub(crate) fn inspector_row(&self, name: &str) -> egui::Rect {
        probe::inspector_row(name).unwrap_or_else(|| panic!("检查器的 {name} 行这一帧没画出来"))
    }

    /// 某个颜色值的色块（属性面板当前色 / 调色板候选）这一帧画在哪。
    pub(crate) fn color_swatch(&self, color: u32) -> egui::Rect {
        probe::color_swatch(color).unwrap_or_else(|| panic!("颜色 {color:#x} 的色块这一帧没画出来"))
    }

    /// 顶栏控件这一帧的真实交互矩形。
    pub(crate) fn toolbar_rect(&self, name: &str) -> egui::Rect {
        probe::toolbar_rect(name).unwrap_or_else(|| panic!("顶栏的 {name} 这一帧没画出来"))
    }

    /// 编排区标尺（不含循环括号）这一帧的矩形。
    pub(crate) fn ruler_rect(&self) -> egui::Rect {
        probe::ruler().expect("标尺这一帧没画出来")
    }

    /// 段落行这一帧的矩形（拖出范围创建段落用）。
    pub(crate) fn section_row(&self) -> egui::Rect {
        probe::section_row().expect("段落行这一帧没画出来")
    }

    /// 循环括号的整体、左把手、右把手。
    pub(crate) fn loop_rects(&self) -> (egui::Rect, egui::Rect, egui::Rect) {
        probe::loop_brace().expect("循环括号这一帧没画出来")
    }

    /// 浏览器里第 `index` 条音源的名字区这一帧画在哪。
    pub(crate) fn browser_row(&self, index: usize) -> egui::Rect {
        probe::browser_row(index).unwrap_or_else(|| panic!("第 {index} 条音源这一帧没画出来"))
    }

    /// 浏览器列表的视口矩形（滚动裁区）。半可见行的交互只在这个范围里生效。
    pub(crate) fn browser_list(&self) -> egui::Rect {
        probe::browser_list().expect("浏览器列表这一帧没画出来")
    }

    /// 第 `index` 条音源的命中矩形（已裁到列表视口）。
    pub(crate) fn browser_row_hit(&self, index: usize) -> egui::Rect {
        probe::browser_row_hit(index)
            .unwrap_or_else(|| panic!("第 {index} 条音源的命中区这一帧没登记"))
    }

    /// 卷帘里第 `index` 只音符这一帧画在哪。
    pub(crate) fn note_rect(&self, index: usize) -> egui::Rect {
        probe::note_rect(index).unwrap_or_else(|| panic!("第 {index} 只音符这一帧没画出来"))
    }

    /// 卷帘主网格这一帧画在哪（点空白 / 起框都用它，别再抄一遍布局）。
    pub(crate) fn editor_grid(&self) -> egui::Rect {
        probe::editor_grid().expect("卷帘网格这一帧没画出来")
    }

    /// 卷帘的两条轴：顶部时间轴、左侧键列。
    pub(crate) fn editor_axes(&self) -> (egui::Rect, egui::Rect) {
        probe::editor_axes().expect("卷帘的两条轴这一帧没画出来")
    }

    /// 当前编辑片段里所有音符的起点（tick）。
    pub(crate) fn note_starts(&self) -> Vec<i64> {
        let (track, clip) = self.app.editor_index();
        self.project().tracks[track].clips[clip]
            .notes
            .iter()
            .map(|note| note.at.0)
            .collect()
    }

    /// 轨头画在哪（名称行在它上面 `TRACK_NAME_H` 之内）。
    pub(crate) fn track_header(&self, id: motiflow_core::project::TrackId) -> egui::Rect {
        probe::track_header(id).unwrap_or_else(|| panic!("轨道 {id:?} 这一帧没画出来"))
    }

    /// 轨头推子的命中带画在哪（比 2.5px 的条宽，±6px）。
    pub(crate) fn track_fader(&self, id: motiflow_core::project::TrackId) -> egui::Rect {
        probe::track_fader(id).unwrap_or_else(|| panic!("轨道 {id:?} 的推子这一帧没画出来"))
    }

    pub(crate) fn project(&self) -> &motiflow_core::project::Project {
        self.app.project()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, vec2};
    use motiflow_audio::LiveDropStats;
    use motiflow_core::project::{ClipId, ClipRef, Project, TrackId};
    use motiflow_core::time::Tick;
    use std::time::{Duration, Instant};

    /// 造一批实时 FIFO 丢弃计数（参数顺序：音符 / CC 与弯音 / 其它）。
    fn live(note: u64, control: u64, other: u64) -> LiveDropStats {
        LiveDropStats {
            note_events: note,
            control_events: control,
            other_events: other,
        }
    }

    /// demo 里 Pad 轨的第一块（`App::for_test` 用的就是 demo 工程）。
    fn pad_clip(bench: &Bench) -> ClipRef {
        let track = &bench.project().tracks[2];
        ClipRef {
            track: track.id,
            clip: track.clips[0].id,
        }
    }

    fn start_of(bench: &Bench, at: ClipRef) -> i64 {
        bench.project().clip(at).expect("片段应该还在").start.0
    }

    fn scheduled_note_ticks(project: &Project) -> Vec<(TrackId, ClipId, Tick, u8)> {
        project
            .tracks
            .iter()
            .flat_map(|track| {
                track.clips.iter().flat_map(move |clip| {
                    clip.notes
                        .iter()
                        .map(move |note| (track.id, clip.id, clip.start + note.at, note.key))
                })
            })
            .collect()
    }

    /// 冒烟：两帧之后布局就位，片段被画出来了，测试才拿得到坐标。
    #[test]
    fn the_bench_draws_the_demo_project() {
        let bench = Bench::new();
        assert_eq!(bench.project().tracks.len(), 4, "demo 是 4 条轨");
        let rect = bench.clip_rect(pad_clip(&bench));
        assert!(
            rect.width() > 1.0 && rect.height() > 1.0,
            "片段的交互矩形应该是实的：{rect:?}"
        );
    }

    /// 实机 bug：点中音频片段会把卷帘整个关掉（`editor_open = false`），
    /// 之后再点 MIDI 片段没有人把它打开，卷帘就永久消失了。
    /// 卷帘开不开是**用户意图**；音频片段只让卷帘显示占位。
    #[test]
    fn audio_clip_does_not_close_the_piano_roll() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        assert!(bench.app.view.editor_open, "默认开着卷帘");

        // 造一条音频轨 + 一小节空白音频片段，再把它挪到最上面保证在可视区里。
        bench.app.add_audio_track();
        let audio_track = bench.app.project().tracks.len() - 1;
        assert!(bench.app.add_empty_clip(audio_track, Tick(3840)));
        assert!(bench.app.move_track(audio_track, 0), "音频轨挪到第一行");
        bench.frame(Vec::new());
        assert!(
            bench.app.view.editor_open,
            "新建空白音频片段也不该关卷帘（它只是占位）"
        );

        let audio = {
            let track = &bench.project().tracks[0];
            assert!(track.is_audio());
            ClipRef {
                track: track.id,
                clip: track.clips[0].id,
            }
        };
        let rect = bench.clip_rect(audio);
        bench.click_with(rect.center(), Modifiers::default());
        // 卷帘在编排区之前画：点完这一帧再抓一帧，占位那条路径才算真的走过。
        let shapes = bench.frame_capture();

        assert!(bench.app.view.editor_open, "点音频片段之后卷帘还得开着");
        assert!(
            bench
                .app
                .editor_clip()
                .is_some_and(|clip| clip.audio.is_some()),
            "编辑目标应该是那块音频片段"
        );
        // 面板开着还不够：得看见占位那行字，不能是一块空白。
        let texts = visible_texts(&shapes);
        assert!(
            texts
                .iter()
                .any(|(text, _)| text.contains("卷帘里没有 MIDI 内容")),
            "音频片段该在卷帘里显示占位说明"
        );
        assert!(
            texts.iter().any(|(text, _)| text.contains("空白音频区域")),
            "还没补录的空白音频区域，波形带上该有一句说明，而不是一块空面板"
        );
        assert!(
            !texts.iter().any(|(text, _)| text.contains("波形加载中")),
            "空白音频区域没有源文件，不能去等一个永远不来的波形"
        );

        // 切回 MIDI 片段：卷帘还开着，卷帘内容也回来了。
        let midi = bench
            .project()
            .tracks
            .iter()
            .find(|track| !track.is_audio() && !track.clips.is_empty())
            .map(|track| ClipRef {
                track: track.id,
                clip: track.clips[0].id,
            })
            .expect("demo 里有 MIDI 片段");
        let rect = bench.clip_rect(midi);
        bench.click_with(rect.center(), Modifiers::default());
        bench.frame(Vec::new());

        assert!(bench.app.view.editor_open, "切回 MIDI 片段时卷帘不能是关的");
        assert_eq!(
            bench.app.editor_index(),
            bench.project().clip_index(midi).expect("片段还在"),
            "编辑目标要回到 MIDI 片段"
        );
        assert!(
            bench
                .app
                .editor_clip()
                .is_some_and(|clip| clip.audio.is_none()),
            "卷帘里又是 MIDI 内容了"
        );
    }

    /// 卷帘网格里一个没有音符的点：点空白、起框都用它。
    fn empty_grid_point(bench: &Bench) -> egui::Pos2 {
        let grid = bench.editor_grid().shrink(8.0);
        let count = bench.app.editor_clip().map_or(0, |clip| clip.notes.len());
        let notes: Vec<egui::Rect> = (0..count).filter_map(super::probe::note_rect).collect();
        for yi in 0..24 {
            let y = grid.top() + grid.height() * (yi as f32 + 0.5) / 24.0;
            for xi in 0..60 {
                let x = grid.left() + grid.width() * (xi as f32 + 0.5) / 60.0;
                let pos = egui::pos2(x, y);
                if !notes.iter().any(|rect| rect.contains(pos)) {
                    return pos;
                }
            }
        }
        panic!("卷帘网格里找不到空白点");
    }

    /// 默认是「指针」：点空白只取消选中，不改工程。这是这次改动的核心——
    /// 单击是最高频的手势，不能带着「画一个音符」的副作用。
    #[test]
    fn pointer_click_on_empty_grid_cancels_selection_without_drawing() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let note = bench.note_rect(0);
        bench.click_with(note.center(), Modifiers::default());
        assert_eq!(bench.app.view.selected_notes.len(), 1, "先选中一只音符");

        let before = bench.app.editor_clip().unwrap().notes.len();
        let empty = empty_grid_point(&bench);
        bench.click_with(empty, Modifiers::default());

        assert_eq!(
            bench.app.editor_clip().unwrap().notes.len(),
            before,
            "指针模式下单击空白不能加音符"
        );
        assert!(
            bench.app.view.selected_notes.is_empty(),
            "单击空白应该取消选中"
        );
    }

    /// 双击空白：建一个当前吸附档长度的音符，自动选中，而且只占一层撤销。
    #[test]
    fn double_click_on_empty_grid_adds_one_note() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let empty = empty_grid_point(&bench);
        let before = bench.app.editor_clip().unwrap().notes.len();

        bench.click_with(empty, Modifiers::default());
        bench.click_with(empty, Modifiers::default());

        assert_eq!(
            bench.app.editor_clip().unwrap().notes.len(),
            before + 1,
            "双击空白建一个音符"
        );
        assert_eq!(bench.app.view.selected_notes.len(), 1, "新建的音符自动选中");

        bench.app.undo();
        assert_eq!(
            bench.app.editor_clip().unwrap().notes.len(),
            before,
            "一次双击只占一层撤销"
        );
    }

    /// 创建模式是**和编排区加片段同一个开关**（工具栏「+」）：打开后空白单击落音符。
    #[test]
    fn create_mode_click_draws_a_note() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let add = bench.toolbar_rect("add_clip").center();
        bench.click_with(add, Modifiers::default());
        assert!(bench.app.view.clip_insert_mode, "「+」打开创建模式");
        assert!(
            bench.app.view.status_hint.contains("创建模式"),
            "开关要说清楚两个编辑区都在创建模式里：{}",
            bench.app.view.status_hint
        );

        let empty = empty_grid_point(&bench);
        let before = bench.app.editor_clip().unwrap().notes.len();
        bench.click_with(empty, Modifiers::default());
        assert_eq!(
            bench.app.editor_clip().unwrap().notes.len(),
            before + 1,
            "创建模式下单击空白落一个音符"
        );

        // Esc 退出创建模式，和编排区加片段同一套语法。
        bench.key(egui::Key::Escape, Modifiers::default());
        assert!(!bench.app.view.clip_insert_mode);
    }

    /// 创建模式按住拖：音符从按下位置起笔，长度跟着指针走（FL 那套手感保留）。
    #[test]
    fn create_mode_drag_sets_the_new_note_length() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let add = bench.toolbar_rect("add_clip").center();
        bench.click_with(add, Modifiers::default());
        assert!(bench.app.view.clip_insert_mode);
        let empty = empty_grid_point(&bench);
        let before = bench.app.editor_clip().unwrap().notes.len();
        let far = empty + vec2(bench.app.view.editor_zoom_x * 2.0, 0.0);

        bench.press(empty);
        bench.drag_to(empty + vec2(10.0, 0.0));
        bench.drag_to(far);
        bench.release(far);

        let clip = bench.app.editor_clip().unwrap();
        assert_eq!(clip.notes.len(), before + 1, "拖动画出一个音符");
        let index = *bench
            .app
            .view
            .selected_notes
            .iter()
            .next()
            .expect("新音符选中");
        assert!(
            clip.notes[index].length >= Tick(480),
            "拖过两拍，长度应该跟着指针：{:?}",
            clip.notes[index].length
        );
    }

    /// 指针模式拖空白 = 框选：选出音符，但不改工程。
    #[test]
    fn plain_drag_on_empty_grid_marquees_without_drawing() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let empty = empty_grid_point(&bench);
        let target = bench.note_rect(0).center();
        let before = bench.app.editor_clip().unwrap().notes.len();

        bench.press(empty);
        bench.drag_to(empty + vec2(12.0, 0.0));
        bench.drag_to(target);
        bench.release(target);

        assert_eq!(
            bench.app.editor_clip().unwrap().notes.len(),
            before,
            "框选不能顺带画一个音符"
        );
        assert!(
            !bench.app.view.selected_notes.is_empty(),
            "拖过音符应该把它框进来"
        );
    }

    /// 卷帘占位里那块**大波形**：卷帘一大片地方，只放两行字太浪费，而「这是哪一段」
    /// 正是波形最擅长的。测试里没有声卡（`App::for_test`），峰值缓存不存在，
    /// 所以走的是「波形加载中…」那条分支——它同样能证明：占位确实拿着这块片段的
    /// `AudioClip`（源文件 + 裁剪区间）去取波形了，不是空着一块面板。
    #[test]
    fn audio_placeholder_draws_the_waveform_of_the_clip() {
        let dir = std::env::temp_dir().join(format!("motiflow-roll-wave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("take.wav");
        let mut writer = motiflow_audio::Pcm24Writer::create(&wav, 1, 48_000).unwrap();
        let sine: Vec<f32> = (0..9_600)
            .map(|i| (i as f32 / 48_000.0 * 220.0 * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        writer.write(&sine).unwrap();
        writer.finish().unwrap();

        let mut bench = Bench::new();
        assert!(bench.app.import_audio_file(&wav), "导入一段真的 WAV");
        let shapes = bench.frame_capture();
        let texts = visible_texts(&shapes);

        assert!(
            bench
                .app
                .editor_clip()
                .is_some_and(|clip| clip.audio.is_some()),
            "导入之后编辑目标就是这块音频片段"
        );
        assert!(
            texts.iter().any(|(text, _)| text.contains("波形加载中")),
            "占位该拿着这块片段的 AudioClip 去取波形（这一帧没有峰值缓存）"
        );
        assert!(
            !texts.iter().any(|(text, _)| text.contains("空白音频区域")),
            "有素材的片段不能按空白区域画"
        );
    }

    /// 删掉选中轨的最后一块片段：卷帘会自动退到别的轨，编排区的选中高亮必须
    /// 跟过去——不然「卷帘在编 B、高亮还在 A」两个当前互相打架。
    #[test]
    fn deleting_the_last_clip_moves_the_selection_with_the_roll() {
        let mut bench = Bench::new();
        let pad = pad_clip(&bench);
        let rect = bench.clip_rect(pad);
        bench.click_with(rect.center(), Modifiers::default());
        assert_eq!(
            bench.app.selected_track_index(),
            Some(2),
            "先选中 Pad 的那一块"
        );

        bench.key(egui::Key::Delete, Modifiers::default());
        assert!(bench.project().clip(pad).is_none(), "片段该删掉");

        let (track, _) = bench.app.editor_index();
        assert_eq!(track, 0, "Pad 没片了，卷帘退到工程第一块（Drums）");
        assert_eq!(
            bench.app.selected_track_index(),
            Some(track),
            "选中轨跟着卷帘的落点走"
        );
        assert!(bench.app.view.editor_open, "卷帘不该因为删片段被关掉");

        // 光有状态不够：编排区得真的给这块片段画白色选中圈——用户看的是这个，
        // 灰掉/空着的片段 + 只有轨头亮着，看起来就是「什么都没选中」。
        let shapes = bench.frame_capture();
        let fallback = bench
            .app
            .state
            .refs
            .editor_clip
            .expect("卷帘退到了一块片段上");
        assert!(
            bench.app.clip_is_selected(fallback),
            "卷帘退到的那块就是当前的选中片段"
        );
        let ring_around = bench.clip_rect(fallback);
        assert!(
            selection_rings(&shapes)
                .iter()
                .any(|ring| ring.contains(ring_around.center())),
            "编排区该给这块片段画白色选中圈"
        );

        // 撤销：片段回来了，卷帘也回到它身上——白描边必须跟着回来。留「退过去那块」
        // 亮着的话，正在编的这块又是暗的，等于把同类问题换个方向再引入一次。
        bench.key(egui::Key::Z, Modifiers::COMMAND);
        assert!(bench.project().clip(pad).is_some(), "撤销把片段拿回来");
        assert_eq!(
            bench.app.state.refs.editor_clip,
            Some(pad),
            "卷帘回到被删的那块"
        );
        assert!(
            bench.app.clip_is_selected(pad),
            "撤销之后白描边要回到正在编的这块"
        );
        let shapes = bench.frame_capture();
        let back = bench.clip_rect(pad);
        assert!(
            selection_rings(&shapes)
                .iter()
                .any(|ring| ring.contains(back.center())),
            "撤销之后编排区该给这块重新画上白色选中圈"
        );
    }

    /// 删掉**整条轨**：卷帘退到别的轨，白描边得跟到新的编辑目标上。
    /// 选中集合还指着一条已经不存在的轨里的片段时，整片编排区一块高亮都没有。
    #[test]
    fn deleting_the_edited_track_moves_the_selection_ring() {
        let mut bench = Bench::new();
        let pad = pad_clip(&bench);
        let rect = bench.clip_rect(pad);
        bench.click_with(rect.center(), Modifiers::default());
        let track = bench.app.selected_track_index().expect("选中了 Pad 的轨");

        assert!(bench.app.delete_track(track));
        let fallback = bench
            .app
            .state
            .refs
            .editor_clip
            .expect("工程里还有别的片段");

        assert!(bench.project().clip(fallback).is_some());
        assert!(
            bench.app.clip_is_selected(fallback),
            "卷帘退到的那块就是当前的选中片段"
        );
        let shapes = bench.frame_capture();
        let ring_around = bench.clip_rect(fallback);
        assert!(
            selection_rings(&shapes)
                .iter()
                .any(|ring| ring.contains(ring_around.center())),
            "编排区该给这块片段画白色选中圈"
        );
    }

    #[test]
    fn magnet_button_does_not_masquerade_as_the_grid_selector() {
        let mut bench = Bench::new();
        let grid = bench.app.state.snap_beats;
        let magnet = bench.toolbar_rect("magnet").center();
        assert!(bench.app.state.snap_enabled, "默认沿用此前的吸附开启行为");

        bench.click_with(magnet, Modifiers::default());

        assert!(!bench.app.state.snap_enabled, "点磁铁应该关闭吸附");
        assert_eq!(
            bench.app.state.snap_beats, grid,
            "点磁铁不能偷偷把网格从 1/16 改成 1/8"
        );

        let selector = bench.toolbar_rect("snap").center();
        bench.click_with(selector, Modifiers::default());
        assert_eq!(bench.app.state.snap_beats, 0.5, "档位按钮才负责 1/16 → 1/8");
        assert!(!bench.app.state.snap_enabled, "改档位不能顺手重新打开吸附");

        bench.click_with(magnet, Modifiers::default());
        assert!(bench.app.state.snap_enabled, "再点磁铁重新打开吸附");
        assert_eq!(bench.app.state.snap_beats, 0.5, "开关要保留用户选好的档位");
    }

    #[test]
    fn disabling_snap_allows_an_off_grid_clip_drag() {
        let mut bench = Bench::new();
        let magnet = bench.toolbar_rect("magnet").center();
        bench.click_with(magnet, Modifiers::default());
        assert!(!bench.app.state.snap_enabled);

        let at = pad_clip(&bench);
        let rect = bench.clip_rect(at);
        let from = rect.center();
        let drag_from = from + vec2(8.0, 0.0);
        let to = drag_from + vec2(13.0, 0.0);
        bench.press(from);
        bench.drag_to(drag_from);
        for step in 1..=6 {
            bench.drag_to(drag_from + (to - drag_from) * (step as f32 / 6.0));
        }
        bench.release(to);

        let after = start_of(&bench, at);
        let expected = super::super::data::bars_to_ticks(
            bench.project(),
            13.0 / bench.app.view.bar_w.max(1e-6),
        )
        .0;
        assert_eq!(after, expected, "关闭吸附后应保留指针的精确落点");
        assert_ne!(after % 240, 0, "这个落点必须确实不在 1/16 网格上");
    }

    #[test]
    fn dragging_a_clip_across_a_meter_change_uses_the_real_bar_ticks() {
        let mut bench = Bench::new();
        let change = bench.project().meter.bar_start(4).unwrap();
        bench
            .app
            .set_time_signature_at_tick(change, motiflow_core::time::TimeSignature::new(6, 8));
        let at = pad_clip(&bench);
        let rect = bench.clip_rect(at);
        let from = rect.center();
        // 先越过 egui 的拖动阈值；ClipDrag 的起点是这一帧，不是按下那一帧。
        let drag_from = from + vec2(8.0, 0.0);
        let to = drag_from + vec2(2.0 * bench.app.view.bar_w, 0.0);
        bench.press(from);
        bench.drag_to(drag_from);
        for step in 1..=8 {
            bench.drag_to(drag_from + (to - drag_from) * (step as f32 / 8.0));
        }
        bench.release(to);

        let clip = bench.project().clip(at).expect("片段还在");
        assert_eq!(clip.start, bench.project().meter.bar_start(2).unwrap());
        assert_eq!(clip.end(), Tick(38400));
        assert_eq!(bench.project().length, Tick(38400));
        assert_eq!(
            bench.project().length,
            bench.project().meter.bar_start(12).unwrap()
        );

        bench.app.undo();
        assert_eq!(start_of(&bench, at), 0);
        assert_eq!(bench.project().length, Tick(8 * 3840));
    }

    /// 拖片段：起点跟着走，一整手拖动只占**一层**撤销。
    #[test]
    fn dragging_a_clip_moves_it_and_makes_one_undo_step() {
        let mut bench = Bench::new();
        let at = pad_clip(&bench);
        let before = start_of(&bench, at);
        let rect = bench.clip_rect(at);
        let grab = rect.center();

        bench.drag(grab, grab + vec2(60.0, 0.0), 6);

        let after = start_of(&bench, at);
        assert!(
            after > before,
            "往右拖 60px，起点该变大（{before} → {after}）"
        );
        assert_eq!(after % 240, 0, "落点要吸附到 1/16（240 tick）上：{after}");
        assert!(bench.app.state.session.can_undo(), "拖动要占一层撤销");
        assert!(bench.app.view.clip_drag.is_none(), "松手后拖动状态要清掉");
    }

    /// 只挪 2 像素：不到吸附步长，工程一个 tick 都不动，也不许占撤销层。
    #[test]
    fn a_two_pixel_nudge_changes_nothing() {
        let mut bench = Bench::new();
        let at = pad_clip(&bench);
        let before = start_of(&bench, at);
        let rect = bench.clip_rect(at);
        let grab = rect.center();

        bench.drag(grab, grab + vec2(2.0, 0.0), 2);

        assert_eq!(start_of(&bench, at), before, "没动就是没动");
        assert!(
            !bench.app.state.session.can_undo(),
            "不动的东西不该占撤销层"
        );
    }

    /// 某一帧里片段属于哪条轨（跨轨拖动之后下标会变，按 ID 找）。
    fn track_of(
        bench: &Bench,
        id: motiflow_core::project::ClipId,
    ) -> motiflow_core::project::TrackId {
        bench
            .project()
            .tracks
            .iter()
            .find(|track| track.clips.iter().any(|clip| clip.id == id))
            .map(|track| track.id)
            .expect("片段应该还在某条轨上")
    }

    /// Ctrl+A 全选音符，`Q` 量化——**键盘这一路**（菜单那路之前手测过）。
    #[test]
    fn ctrl_a_selects_all_notes_and_q_quantizes() {
        let mut bench = Bench::new();
        let notes = bench.app.editor_note_count_for_test();
        assert!(notes > 0, "demo 的 Pad 块里应该有音符");

        bench.key(
            egui::Key::A,
            Modifiers {
                command: true,
                ctrl: true,
                ..Default::default()
            },
        );
        assert_eq!(
            bench.app.selected_note_indices().len(),
            notes,
            "Ctrl+A 应该把整块都选上"
        );

        // 磁铁只控制拖动/绘制时的自动吸附；Q 是显式命令，关闭吸附仍必须可用。
        bench.app.state.snap_enabled = false;
        bench.key(egui::Key::Q, Modifiers::default());
        assert!(
            bench.app.view.status_hint.contains("量化"),
            "按 Q 之后状态栏该说量化了：{:?}",
            bench.app.view.status_hint
        );
        assert_eq!(
            bench.app.selected_note_indices().len(),
            notes,
            "量化不改下标，选择要留着"
        );
    }

    /// 跨轨拖动：Bass 那块（第 5–7 小节）挪到 Lead 轨的同一时间位置——
    /// 那边是空的，不撞。长度和 ID 都不变。
    #[test]
    fn dragging_a_clip_onto_another_lane_moves_the_clip() {
        let mut bench = Bench::new();
        let bass_track = bench.project().tracks[1].id;
        let lead_track = bench.project().tracks[3].id;
        let at = motiflow_core::project::ClipRef {
            track: bass_track,
            clip: bench.project().tracks[1].clips[0].id,
        };
        let grab = bench.clip_rect(at).center();
        // Lead 轨在 x 方向随便挑个点都行：只要 y 落在 Lead 那一行里。
        let lead = motiflow_core::project::ClipRef {
            track: lead_track,
            clip: bench.project().tracks[3].clips[0].id,
        };
        let target_y = bench.clip_rect(lead).center().y;

        bench.drag(grab, egui::pos2(grab.x, target_y), 8);

        assert_eq!(
            track_of(&bench, at.clip),
            lead_track,
            "片段应该落到 Lead 轨上（状态栏：{}）",
            bench.app.view.status_hint
        );
        let clip = bench
            .project()
            .clip(motiflow_core::project::ClipRef {
                track: lead_track,
                clip: at.clip,
            })
            .expect("挪过去之后按新轨也该找得到");
        assert_eq!(clip.length.0, 7680, "跨轨不改长度");
        assert_eq!(clip.start.0, 3840, "只换行，不动时间");
    }

    /// 拖片段右边缘出末尾：工程自动变长；再拖回来，工程长度**不变**。
    #[test]
    fn dragging_the_tail_past_the_end_grows_the_project_once() {
        let mut bench = Bench::new();
        let at = pad_clip(&bench);
        let project_len = bench.project().length;
        let clip_len = bench.project().clip(at).expect("片段在").length;
        assert_eq!(project_len, clip_len, "demo 里 Pad 块正好铺满工程");

        let rect = bench.clip_rect(at);
        let edge = egui::pos2(rect.right() - 2.0, rect.center().y);
        bench.drag(edge, edge + vec2(140.0, 0.0), 6);

        let grown = bench.project().length;
        assert!(
            grown > project_len,
            "拖出末尾：工程应该跟着变长（{project_len:?} → {grown:?}）"
        );
        let stretched = bench.project().clip(at).expect("片段还在").length;
        assert!(stretched > clip_len, "片段本身也变长了");

        let rect = bench.clip_rect(at);
        let edge = egui::pos2(rect.right() - 2.0, rect.center().y);
        bench.drag(edge, edge - vec2(260.0, 0.0), 6);

        assert_eq!(bench.project().length, grown, "拖回来不会再缩工程长度");
        assert!(
            bench.project().clip(at).expect("片段还在").length < stretched,
            "片段自己当然可以变短"
        );
    }

    /// 拆一刀之后拖右半块：它本来就不在整小节上，拖完不能跳回小节线。
    #[test]
    fn dragging_a_split_half_keeps_its_off_grid_offset() {
        let mut bench = Bench::new();
        // 播放头放在「第 3 小节 + 一格 1/16」，切点也就落在那里。
        bench.app.seek_bars(2.0625);
        bench.app.split_editor_clip();
        // 探针记的是「上一帧画了什么」：拆完得让它在下一帧画出来。
        bench.frame(Vec::new());

        let track = bench.project().tracks[2].id;
        let clips = bench.project().tracks[2].clips.clone();
        assert_eq!(clips.len(), 2, "应该拆成两块");
        let right = motiflow_core::project::ClipRef {
            track,
            clip: clips[1].id,
        };
        let before = bench.project().clip(right).expect("右半块在").start.0;
        assert_eq!(
            before % 3840,
            240,
            "右半块的起点本来就不在整小节上：{before}"
        );

        let rect = bench.clip_rect(right);
        let grab = rect.center();
        bench.drag(grab, grab + vec2(120.0, 0.0), 6);

        let after = bench.project().clip(right).expect("右半块在").start.0;
        assert!(after > before, "往右拖就该往右走（{before} → {after}）");
        assert_eq!(after % 240, 0, "落点吸附到 1/16 上：{after}");
        assert_ne!(after % 3840, 0, "不能跳回整小节（这是 review 2.1 的那条）");
    }

    /// 连拖 100 次：18 号验收单里的「100 次撤销」。
    #[test]
    fn a_hundred_drags_cost_exactly_one_undo_step_each() {
        let mut bench = Bench::new();
        let at = pad_clip(&bench);
        let original = start_of(&bench, at);

        for step in 0..100 {
            let rect = bench.clip_rect(at);
            let grab = rect.center();
            // 左右交替：位置回到原处不重要，重要的是每一次都真的动了一步。
            let delta = if step % 2 == 0 { 60.0 } else { -60.0 };
            bench.drag(grab, grab + vec2(delta, 0.0), 4);
            assert_eq!(
                start_of(&bench, at) % 240,
                0,
                "第 {step} 次拖动之后还该在 1/16 网格上"
            );
        }

        for step in 0..100 {
            assert!(
                bench.app.state.session.can_undo(),
                "第 {step} 次撤销时历史就空了"
            );
            bench.app.undo();
        }
        assert_eq!(start_of(&bench, at), original, "100 次撤销正好回到原处");
        assert!(!bench.app.state.session.can_undo(), "一步不多、一步不少");
    }

    /// 拖到同轨的另一块身上：一点一点挪过去会在边界停住（不会穿过去），
    /// 拖动过程中报冲突，松手也不会压上。
    ///
    /// 注意手感：挡住的那一帧**不写工程**（不是「夹到边界」），所以必须用
    /// 平滑的小步长来测——大跳跃会整帧被拒，看起来像「原地没动」。
    #[test]
    fn dropping_a_clip_onto_a_neighbour_stops_at_the_last_legal_spot() {
        let mut bench = Bench::new();
        bench.app.seek_bars(2.0);
        bench.app.split_editor_clip();
        bench.frame(Vec::new());

        let track = bench.project().tracks[2].id;
        let clips = bench.project().tracks[2].clips.clone();
        assert_eq!(clips.len(), 2, "应该拆成两块");
        let left = motiflow_core::project::ClipRef {
            track,
            clip: clips[0].id,
        };
        let right = motiflow_core::project::ClipRef {
            track,
            clip: clips[1].id,
        };
        let left_len = clips[0].length.0;

        // 先把右半块往右挪，腾出一段空地（往后拖是合法的，后面没邻居）。
        let grab = bench.clip_rect(right).center();
        bench.drag(grab, grab + vec2(70.0, 0.0), 6);
        let right_start = bench.project().clip(right).expect("右半块在").start.0;
        assert!(right_start > clips[1].start.0, "右半块应该挪开了");

        // 再把左半块往右挪：一格一格挪到贴着右半块，再挪就穿过去了。
        let grab = bench.clip_rect(left).center();
        bench.press(grab);
        for step in 1..=40 {
            bench.drag_to(grab + vec2(step as f32 * 9.0, 0.0));
        }
        assert!(
            bench
                .app
                .view
                .clip_drag
                .as_ref()
                .is_some_and(|drag| drag.conflict),
            "挪到右边那块身上应该报冲突"
        );
        bench.release(grab + vec2(360.0, 0.0));

        let left_start = bench.project().clip(left).expect("左半块还在").start.0;
        let left_end = left_start + left_len;
        assert!(
            left_end <= right_start,
            "松手不能压上去：{left_end} 应该 ≤ {right_start}"
        );
        assert!(
            right_start - left_end < 240,
            "应该正好停在边界（差不到一格）：{left_end} vs {right_start}"
        );
        assert!(left_start > 0, "它确实一路挪过去了，不是原地不动");
    }

    /// 轨道重排：按住 Bass 的名称行拖到 Drums 上面 → 顺序变了，
    /// 引用层（选中轨 / 编辑目标）还指着**同一个 ID**。
    #[test]
    fn dragging_a_track_header_reorders_but_keeps_the_references() {
        let mut bench = Bench::new();
        let drums = bench.project().tracks[0].id;
        let bass = bench.project().tracks[1].id;
        let editor_clip = bench
            .app
            .state
            .refs
            .editor_clip
            .expect("demo 一进来就有编辑目标");
        // 无头 demo 没有加载音源，选中轨落在第一条（Drums）——这里只要求
        // **重排前后不变**，不假设它一定是 Pad。
        let selected_before = bench.app.state.refs.selected_track;

        let head = bench.track_header(bass);
        let grab = egui::pos2(head.center().x, head.top() + 6.0);
        // 往上拖到 Drums 那一行的顶部：在那里松手就是「插到最前面」。
        let drop = egui::pos2(grab.x, bench.track_header(drums).top() + 6.0);
        bench.drag(grab, drop, 8);

        assert_eq!(bench.project().tracks[0].id, bass, "Bass 应该被搬到第一行");
        assert!(
            bench.app.view.track_drag.is_none(),
            "松手后轨道拖动状态要清掉"
        );
        assert_eq!(
            bench.app.state.refs.editor_clip,
            Some(editor_clip),
            "编辑目标还是同一块（按 ID 认，不按行号）"
        );
        assert_eq!(
            bench.app.state.refs.selected_track, selected_before,
            "选中轨不该被重排改掉"
        );
    }

    /// 轨头拖动中按 Delete：命令被拒，轨道一个都不少。
    #[test]
    fn delete_is_refused_while_a_track_header_is_being_dragged() {
        let mut bench = Bench::new();
        let before = bench.project().tracks.len();
        let bass = bench.project().tracks[1].id;
        let head = bench.track_header(bass);
        let grab = egui::pos2(head.center().x, head.top() + 6.0);

        bench.press(grab);
        bench.drag_to(grab + vec2(0.0, 30.0));
        assert!(bench.app.view.track_drag.is_some(), "这时候应该正在搬轨道");

        bench.key(egui::Key::Delete, Modifiers::default());
        assert_eq!(bench.project().tracks.len(), before, "拖动中不许删轨");
        assert!(
            bench.app.view.status_hint.contains("拖动"),
            "该说明为什么没删：{:?}",
            bench.app.view.status_hint
        );
        bench.release(grab + vec2(0.0, 30.0));
    }

    /// 量化之后整组拖：抓**任意一只**，整组一起动，而且动的量一样。
    ///
    /// 这条盖住两件事：量化不打断选择（`quantize_keeps_note_selection`），
    /// 以及「选中的那一批一起走」的手感。
    #[test]
    fn after_quantize_dragging_one_note_moves_the_whole_selection() {
        let mut bench = Bench::new();
        bench.key(
            egui::Key::A,
            Modifiers {
                command: true,
                ctrl: true,
                ..Default::default()
            },
        );
        bench.key(egui::Key::Q, Modifiers::default());
        let count = bench.app.selected_note_indices().len();
        assert!(count > 1, "量化的前提是有多只音符被选中，实际 {count}");

        let before = bench.note_starts();
        let rect = bench.note_rect(0);
        let grab = rect.center();
        bench.drag(grab, grab + vec2(80.0, 0.0), 6);

        let after = bench.note_starts();
        assert_eq!(after.len(), before.len(), "音符一只都不许少");
        let deltas: Vec<i64> = before
            .iter()
            .zip(after.iter())
            .map(|(before, after)| after - before)
            .collect();
        assert!(
            deltas.iter().all(|delta| *delta == deltas[0]),
            "整组要动同样多：{deltas:?}"
        );
        assert!(deltas[0] > 0, "往右拖，每只都该变大：{deltas:?}");
        assert_eq!(
            bench.app.selected_note_indices().len(),
            count,
            "拖动不改选择"
        );
    }

    #[test]
    fn dragging_a_note_across_a_meter_change_targets_the_next_real_bar() {
        let mut bench = Bench::new();
        let change = bench.project().meter.bar_start(4).unwrap();
        bench
            .app
            .set_time_signature_at_tick(change, motiflow_core::time::TimeSignature::new(6, 8));
        bench.frame(Vec::new());
        let clip = bench.app.editor_clip().expect("演示片段").clone();
        let index = clip
            .notes
            .iter()
            .position(|note| clip.start + note.at >= change)
            .expect("找一只变化点后的音符");
        let before = clip.notes[index];
        let rect = bench.note_rect(index);
        let drag_from = rect.center() + vec2(8.0, 0.0);
        let to = drag_from + vec2(bench.app.view.editor_zoom_x * 4.0, 0.0);

        bench.press(rect.center());
        bench.drag_to(drag_from);
        for step in 1..=8 {
            bench.drag_to(drag_from + (to - drag_from) * (step as f32 / 8.0));
        }
        bench.release(to);

        let expected = bench.project().meter.bar_start(5).unwrap() - clip.start;
        let after = bench.app.editor_clip().unwrap().notes[index];
        assert_eq!(after.at, expected);
        assert_eq!(after.at, before.at + Tick(6 * 480));
        bench.app.undo();
        assert_eq!(bench.app.editor_clip().unwrap().notes[index].at, before.at);
    }

    /// 浏览器搜索：Ctrl+F 拿焦点 → 打字 → 按名字/路径过滤 → Esc 清空。
    #[test]
    fn browser_search_filters_by_name_and_path_and_esc_clears() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![
            motiflow_workspace::storage::Entry {
                name: "warm_pad".to_owned(),
                path: "C:/sfz/warm_pad.sfz".into(),
                gain_db: 0.0,
            },
            motiflow_workspace::storage::Entry {
                name: "Headroom Piano".to_owned(),
                path: "C:/pianos/headroom/Headroom Piano.sfz".into(),
                gain_db: 0.0,
            },
        ];
        bench.frame(Vec::new());

        // Ctrl+F 之后输入框才有焦点，`Text` 事件才会进搜索框。
        bench.key(
            egui::Key::F,
            Modifiers {
                command: true,
                ctrl: true,
                ..Default::default()
            },
        );
        bench.type_text("piano");
        assert_eq!(bench.app.view.browser_query, "piano", "打字应该进搜索框");
        assert!(bench.focus_is_search(), "打完字焦点该还在搜索框里");
        assert_eq!(
            bench.app.browser_match_count(),
            1,
            "只有 Headroom Piano 命中"
        );

        // 搜路径也要能命中（同名音色靠路径区分）。
        bench.app.view.browser_query = "sfz/warm".to_owned();
        assert_eq!(bench.app.browser_match_count(), 1);

        bench.app.view.browser_query = "zzz".to_owned();
        assert_eq!(bench.app.browser_match_count(), 0, "搜不到就是 0");

        // Esc 清空（这是「搜索框里的 Esc」，焦点在框里时按键层不管）。
        bench.app.view.browser_query = "piano".to_owned();
        bench.frame(Vec::new());
        assert!(
            bench.focus_is_search(),
            "Esc 之前焦点该还在搜索框，实际 {:?}",
            bench.focused_id()
        );
        bench.key(egui::Key::Escape, Modifiers::default());
        assert!(bench.app.view.browser_query.is_empty(), "Esc 清空搜索词");
    }

    /// 把浏览器里的音源拖到轨头上松手：装到**那条轨**，不是「选中轨」。
    #[test]
    fn dragging_an_instrument_onto_a_track_head_assigns_it() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "warm_pad".to_owned(),
            path: "C:/sfz/warm_pad.sfz".into(),
            gain_db: 0.0,
        }];
        bench.frame(Vec::new());

        let drums = bench.project().tracks[0].id;
        let row = bench.browser_row(0);
        let head = bench.track_header(drums);
        bench.drag(row.center(), head.center(), 8);

        let track = bench.project().track(drums).expect("轨还在");
        match &track.instrument {
            motiflow_core::project::Instrument::Sfizz { sfz_path } => {
                assert_eq!(
                    sfz_path.as_path(),
                    std::path::Path::new("C:/sfz/warm_pad.sfz"),
                    "音源应该装到 Drums 上"
                );
            }
            other => panic!("音源没装上去：{other:?}"),
        }
        assert!(
            bench.app.view.browser_drag.is_none(),
            "松手之后拖动状态要清掉"
        );
    }

    /// 半可见行留在视口外的那半截不许截获交互（review #2）。
    ///
    /// `painter.with_clip_rect` 只裁绘制；命中矩形不裁的话，滚出去的那半截照样
    /// 会截获点击（选中/双击加载）、拖动（开始一次音源拖动）和删除（×）。
    #[test]
    fn a_partially_visible_browser_row_only_answers_inside_the_viewport() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = (0..40)
            .map(|index| motiflow_workspace::storage::Entry {
                name: format!("patch_{index:02}"),
                path: format!("C:/sfz/patch_{index:02}.sfz").into(),
                gain_db: 0.0,
            })
            .collect();
        bench.frame(Vec::new());
        let list = bench.browser_list();
        let content_h = 40.0 * 23.0;
        let max_scroll = content_h - list.height();
        assert!(max_scroll > 20.0, "40 条音源应该撑出滚动条");

        // ---- 上半边界：第一行的下半截在视口里，上半截滚出去了 ----
        bench.app.view.browser_scroll = 20.0;
        bench.app.view.selected_browser = None;
        bench.frame(Vec::new());
        let list = bench.browser_list();
        let row = bench.browser_row(0);
        let hit = bench.browser_row_hit(0);
        assert!(
            row.top() < list.top() && row.bottom() > list.top(),
            "第一行应该只露出一截：行 {row:?} · 视口 {list:?}"
        );
        assert!(
            hit.top() >= list.top() - 0.01 && hit.bottom() <= list.bottom() + 0.01,
            "命中矩形必须裁到视口里：命中 {hit:?} · 视口 {list:?}"
        );

        // 视口外（行内、但在视口之上）不选中、不开始拖动、不删除。
        let outside = egui::pos2(row.left() + 5.0, row.top() + 3.0);
        assert!(
            row.contains(outside) && outside.y < list.top() - 5.0,
            "取样点要在行内、视口外（超出 egui 的 5px 就近命中半径）：{outside:?}"
        );
        bench.click_with(outside, Modifiers::default());
        assert!(
            bench.app.view.selected_browser.is_none(),
            "点到滚出去的那半截不能选中这一行：{:?}",
            bench.app.view.selected_browser
        );

        // 从视口外按下再拖到轨头：不能开始一次音源拖动，也不能装上音色。
        let drums = bench.project().tracks[0].id;
        let head = bench.track_header(drums);
        let before = bench.project().tracks[0].instrument.clone();
        bench.drag(outside, head.center(), 8);
        assert!(
            bench.app.view.browser_drag.is_none(),
            "视口外按下不该开始拖音源"
        );
        assert_eq!(
            bench.project().track(drums).unwrap().instrument,
            before,
            "视口外的拖动不该把音源装到轨上"
        );

        // × 也在这半截里（整块都在视口外）：点它不能取消登记。
        let close = egui::pos2(row.right() - 12.0, row.center().y);
        assert!(
            close.y < list.top(),
            "这一行的 × 应该整块在视口外：{close:?} · 视口 {list:?}"
        );
        let entries_before = bench.app.state.instruments.entries.len();
        bench.click_with(close, Modifiers::default());
        assert_eq!(
            bench.app.state.instruments.entries.len(),
            entries_before,
            "视口外的 × 不该取消登记"
        );

        // 视口内的那一小截照常响应：这一行还是能点中。
        let inside = egui::pos2(row.left() + 5.0, list.top() + 1.5);
        assert!(hit.contains(inside), "取样点要在裁过的命中区里：{hit:?}");
        bench.click_with(inside, Modifiers::default());
        assert_eq!(
            bench.app.view.selected_browser,
            Some((0, 0)),
            "视口内的点击必须照常选中"
        );

        // ---- 下半边界：最后一行只有上沿在视口里 ----
        bench.app.view.browser_scroll = max_scroll - 12.0;
        bench.app.view.selected_browser = None;
        bench.frame(Vec::new());
        let list = bench.browser_list();
        let last = bench.browser_row(39);
        let hit = bench.browser_row_hit(39);
        assert!(
            last.bottom() > list.bottom() && last.top() < list.bottom(),
            "最后一行应该只露出上沿：行 {last:?} · 视口 {list:?}"
        );
        assert!(
            hit.bottom() <= list.bottom() + 0.01,
            "命中矩形必须裁到视口下沿：命中 {hit:?} · 视口 {list:?}"
        );
        let below = egui::pos2(last.left() + 5.0, last.bottom() - 2.0);
        assert!(
            last.contains(below) && below.y > list.bottom() + 5.0,
            "取样点要在行内、视口下沿之外：{below:?}"
        );
        bench.click_with(below, Modifiers::default());
        assert!(
            bench.app.view.selected_browser.is_none(),
            "点到视口下沿之外不能选中最后一行：{:?}",
            bench.app.view.selected_browser
        );

        // 同一条行在视口里的那部分照常可点。
        let visible = egui::pos2(last.left() + 5.0, list.bottom() - 3.0);
        assert!(hit.contains(visible), "取样点要在裁过的命中区里：{hit:?}");
        bench.click_with(visible, Modifiers::default());
        assert_eq!(
            bench.app.view.selected_browser,
            Some((0, 39)),
            "视口内的那一小截必须照常选中"
        );
    }

    /// 拖音源到一半按 Esc：这次拖动作废，松手也不许装上去。
    #[test]
    fn escape_cancels_a_browser_drag() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "warm_pad".to_owned(),
            path: "C:/sfz/warm_pad.sfz".into(),
            gain_db: 0.0,
        }];
        bench.frame(Vec::new());

        let drums = bench.project().tracks[0].id;
        let row = bench.browser_row(0);
        let head = bench.track_header(drums);
        bench.press(row.center());
        bench.drag_to(row.center() + vec2(0.0, -12.0));
        assert!(bench.app.view.browser_drag.is_some(), "这时候应该在拖音源");

        bench.key(egui::Key::Escape, Modifiers::default());
        assert!(
            bench.app.view.browser_drag.is_none(),
            "Esc 之后拖动状态要清掉（不清的话松手照样会装）"
        );

        bench.drag_to(head.center());
        bench.release(head.center());
        assert!(
            matches!(
                bench.project().tracks[0].instrument,
                motiflow_core::project::Instrument::Unloaded
            ),
            "Esc 取消之后松手不许再往轨上装音源"
        );
    }

    /// 拖音源到一半换工程（Ctrl+N）：旧拖动作废，松手不许装到新工程上。
    #[test]
    fn switching_projects_cancels_a_browser_drag() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "warm_pad".to_owned(),
            path: "C:/sfz/warm_pad.sfz".into(),
            gain_db: 0.0,
        }];
        bench.frame(Vec::new());

        let row = bench.browser_row(0);
        bench.press(row.center());
        bench.drag_to(row.center() + vec2(0.0, -12.0));
        assert!(bench.app.view.browser_drag.is_some(), "这时候应该在拖音源");

        bench.key(
            egui::Key::N,
            Modifiers {
                command: true,
                ctrl: true,
                ..Default::default()
            },
        );
        assert!(
            bench.app.view.browser_drag.is_none(),
            "换工程之后旧拖动要作废（否则松手会装到新工程上）"
        );
        assert_eq!(bench.project().tracks.len(), 1, "Ctrl+N 该开的是新工程");

        // 在新工程的轨头上松手：不许把旧工程里拖的那只音源装上去。
        let head = bench.track_header(bench.project().tracks[0].id);
        bench.drag_to(head.center());
        bench.release(head.center());
        assert!(
            matches!(
                bench.project().tracks[0].instrument,
                motiflow_core::project::Instrument::Unloaded
            ),
            "取消掉的拖动不该落到新工程上"
        );
    }

    /// 中键松手不算拖放结束：主键还按着，音源不能就这么装上去。
    #[test]
    fn a_middle_click_does_not_drop_a_browser_instrument() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "warm_pad".to_owned(),
            path: "C:/sfz/warm_pad.sfz".into(),
            gain_db: 0.0,
        }];
        bench.frame(Vec::new());

        let drums = bench.project().tracks[0].id;
        let row = bench.browser_row(0);
        let head = bench.track_header(drums);
        bench.press(row.center());
        bench.drag_to(row.center() + vec2(0.0, -12.0));
        bench.drag_to(head.center());
        assert!(bench.app.view.browser_drag.is_some(), "这时候应该在拖音源");

        bench.press_button(head.center(), egui::PointerButton::Middle);
        bench.release_button(head.center(), egui::PointerButton::Middle);
        assert!(
            matches!(
                bench.project().tracks[0].instrument,
                motiflow_core::project::Instrument::Unloaded
            ),
            "中键松开不算拖放结束"
        );
        assert!(
            bench.app.view.browser_drag.is_some(),
            "主键还按着，拖动状态该留着"
        );

        bench.release(head.center());
    }

    /// 检查器收起后，旧的「音色行」位置不再是落点。
    ///
    /// `instrument_slot` 原来只在画音色行时赋值、之后从不清空：收起面板后
    /// 拖音源经过那块空白，会无高亮地装到当前选中轨。
    #[test]
    fn a_collapsed_inspector_is_not_a_drop_target() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "warm_pad".to_owned(),
            path: "C:/sfz/warm_pad.sfz".into(),
            gain_db: 0.0,
        }];
        bench.app.set_selected_track(2);
        bench.frame(Vec::new());
        let slot = bench
            .app
            .view
            .instrument_slot
            .expect("检查器打开时该有音色行");

        bench.app.view.inspector_open = false;
        // 检查器是动画收起的（0.18s）：等它真的收完再断言。
        for _ in 0..20 {
            bench.frame(Vec::new());
        }
        assert!(
            bench.app.view.instrument_slot.is_none(),
            "检查器收起后旧落点必须失效"
        );

        let before = bench.project().tracks[2].instrument.clone();
        let row = bench.browser_row(0);
        bench.press(row.center());
        bench.drag_to(row.center() + vec2(0.0, -12.0));
        bench.drag_to(slot.center());
        bench.release(slot.center());
        assert_eq!(
            bench.project().tracks[2].instrument,
            before,
            "收起检查器后，拖过旧音色行的位置不该把音源装到选中轨"
        );
    }

    /// 应用级设置（采样率、节拍器音量）**不进撤销层**：工程没变，Ctrl+Z 不该动它们。
    #[test]
    fn audio_settings_do_not_enter_the_undo_stack() {
        let mut bench = Bench::new();
        assert!(!bench.app.state.session.can_undo(), "一开始就没有历史");

        bench.app.select_sample_rate(Some(96_000));
        bench.app.set_metronome_gain(0.8);

        assert_eq!(
            bench.app.state.settings.sample_rate(),
            Some(96_000),
            "采样率该写进设置"
        );
        assert_eq!(
            bench.app.state.audio_options.sample_rate,
            Some(96_000),
            "下次重建引擎要用新采样率"
        );
        assert!(
            (bench.app.state.settings.metro_gain() - 0.8).abs() < 1e-6,
            "节拍器音量该写进设置"
        );
        assert!(
            !bench.app.state.session.can_undo(),
            "改设置不碰工程，不该占撤销层"
        );
    }

    /// 真机异步用例的显式泵：测试台没有 eframe 自动重绘，必须主动接收 worker 结果。
    fn wait_for_audio(app: &mut App) {
        let started = std::time::Instant::now();
        while app.audio_is_loading() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(60),
                "等待后台音频构建超时：{}",
                app.view.status_hint
            );
            app.poll_audio_loader();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// E5 真机项：切到不存在的设备后，不只是还原设置字段，还要重新打开原输出。
    #[test]
    #[ignore = "会打开真实声卡；E5 设备回退手动验收"]
    fn failed_device_switch_reopens_the_previous_output() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut app = App::create(
            ctx,
            crate::Boot {
                disk: false,
                audio: true,
                demo: true,
            },
        );
        wait_for_audio(&mut app);
        let Some(previous) = app
            .state
            .audio
            .as_ref()
            .map(|audio| audio.engine.device_name().to_owned())
        else {
            eprintln!("跳过：本机没有可用输出设备");
            return;
        };

        app.select_output_device(&motiflow_audio::OutputDeviceInfo {
            index: usize::MAX,
            name: "E5 不存在的输出设备".to_owned(),
            is_default: false,
        });
        wait_for_audio(&mut app);

        assert_eq!(
            app.state
                .audio
                .as_ref()
                .map(|audio| audio.engine.device_name()),
            Some(previous),
            "切设备失败后原输出必须恢复"
        );
        assert!(
            app.state.audio_error.is_none(),
            "恢复成功后不能留着错误状态"
        );
        assert!(app.view.status_hint.contains("已恢复原设备"));
    }

    /// E5 真机项：注入应用层流错误，验证真实输出能重新打开，而且不会自动续播。
    #[test]
    #[ignore = "会重开真实声卡；E5 流错误恢复手动验收"]
    fn stream_error_reopens_the_same_output_without_auto_resuming() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut app = App::create(
            ctx,
            crate::Boot {
                disk: false,
                audio: true,
                demo: true,
            },
        );
        wait_for_audio(&mut app);
        let Some(previous) = app
            .state
            .audio
            .as_ref()
            .map(|audio| audio.engine.device_name().to_owned())
        else {
            eprintln!("跳过：本机没有可用输出设备");
            return;
        };

        app.state.audio.as_ref().expect("原输出").engine.play();
        app.state.playing = true;
        app.state.held_notes.insert(60);
        app.handle_stream_error(&previous, "E5 注入：输出流中断");
        wait_for_audio(&mut app);

        let audio = app.state.audio.as_ref().expect("原输出应重新打开");
        assert_eq!(audio.engine.device_name(), previous);
        assert!(!audio.engine.is_playing(), "恢复后不能突然续播");
        assert!(!app.state.playing);
        assert!(app.state.held_notes.is_empty());
        assert!(
            app.state.audio_error.is_none(),
            "恢复成功后不能留着错误状态"
        );
        assert!(app.view.status_hint.contains("已恢复原输出"));
    }

    /// 大 SFZ 的控制权必须在加载完成前返回；安装后再从原位置恢复播放。
    #[test]
    #[ignore = "会打开真实声卡并加载 Headroom 大采样库"]
    fn large_sfz_build_is_async_and_resumes_after_install() {
        let sfz = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../vendor/pianos/headroom/Headroom Piano (NoFX).sfz");
        if !sfz.is_file() {
            eprintln!("跳过：找不到 {}", sfz.display());
            return;
        }
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut app = App::create(
            ctx,
            crate::Boot {
                disk: false,
                audio: true,
                demo: true,
            },
        );
        wait_for_audio(&mut app);
        if app.state.audio.is_none() {
            eprintln!("跳过：本机没有可用输出设备");
            return;
        }
        app.toggle_play();

        app.load_patch(&sfz);

        assert!(app.state.audio.is_none(), "旧引擎应已停止并交给 worker");
        assert!(
            app.state.audio_in_flight.is_some(),
            "load_patch 返回时大 SFZ 必须仍在后台构建，而不是同步完成"
        );
        assert!(app.state.audio_resume.playing, "完成后应恢复之前的播放意图");
        assert!(app.view.status_hint.contains("后台加载"));
        wait_for_audio(&mut app);
        assert!(app.state.audio.is_some(), "大 SFZ 构建完成后必须安装新引擎");
        assert!(app.state.playing, "安装后应恢复播放");
        assert!(app.state.audio_error.is_none(), "加载成功后不能留下错误");
        app.stop();
    }

    /// 设置面板整个画得出来（采样率 chip / 节拍器推子 / MIDI 设备行都在里面）。
    ///
    /// 这条不验像素，只保证：打开设置不会 panic、也不会顺手改掉任何设置。
    #[test]
    fn the_settings_window_draws_without_touching_anything() {
        let mut bench = Bench::new();
        bench.app.state.midi.devices = vec!["Keystation 88".to_owned(), "MPK mini".to_owned()];
        let rate_before = bench.app.state.settings.sample_rate();
        let metro_before = bench.app.state.settings.metro_gain();

        bench.app.view.settings_open = true;
        bench.frame(Vec::new());
        bench.frame(Vec::new());

        assert_eq!(
            bench.app.state.settings.sample_rate(),
            rate_before,
            "只画不许改"
        );
        assert_eq!(
            bench.app.state.settings.metro_gain(),
            metro_before,
            "只画不许改"
        );
        assert!(!bench.app.state.session.can_undo(), "开设置不碰工程");
    }

    /// 面板高度必须真的装得下所有控件：上一版漏算了采样率那排 chip 和整个限幅器，
    /// 面板到「↻ 重新扫描设备」就结束，「限幅器」整行被 `set_clip_rect` 裁没了。
    ///
    /// 这条不抄高度公式：控件矩形由画的那一帧记下来（`probe::record_settings`），
    /// 断言的是「它落在面板里」。
    #[test]
    fn every_settings_control_is_inside_the_panel() {
        let mut bench = Bench::new();
        bench.app.view.settings_open = true;
        bench.frame(Vec::new());
        bench.frame(Vec::new());

        // 0 个设备（「没有发现 MIDI 输入」+ 刷新行）和 6 个设备（滚轮翻到 4 行）都要试：
        // 2.7 的实机复现就是 0 个设备时刷新行整行消失。
        for (count, rows) in [(0usize, 1usize), (6, 4)] {
            bench.app.state.midi.devices = (0..count).map(|i| format!("MIDI 设备 {i}")).collect();
            for error in [None, Some("测试用：设备打不开".to_owned())] {
                bench.app.state.audio_error = error.clone();
                let shapes = bench.frame_capture();
                let panel = probe::settings_rect("panel").expect("设置面板这一帧没画出来");
                for name in [
                    "device_list",
                    "buffer",
                    "rate",
                    "restart",
                    "master",
                    "metro",
                    "midi",
                    "midi_refresh",
                    "limiter",
                ] {
                    let rect = probe::settings_rect(name)
                        .unwrap_or_else(|| panic!("设置面板的 {name} 这一帧没画出来"));
                    assert!(
                        panel.contains_rect(rect),
                        "设置面板的 {name} 被裁掉了：{rect:?} 不在面板 {panel:?} 里"
                    );
                }
                // MIDI 列表按 `rows` 行设备 + 刷新行算高。
                let midi = probe::settings_rect("midi").expect("MIDI 列表");
                assert!(
                    (midi.height() - (rows as f32 * 24.0 + 2.0 + 24.0)).abs() < 0.01,
                    "{count} 个 MIDI 设备时列表该是 {rows} 行：{midi:?}"
                );
                // 「限幅器」这行字真的画出来、且没被裁掉。
                let texts = texts_in_frame(&shapes);
                let (_, text_rect) = texts
                    .iter()
                    .find(|(text, _)| text == "限幅器")
                    .unwrap_or_else(|| panic!("「限幅器」这行字没画出来：{texts:?}"));
                assert!(
                    panel.contains_rect(*text_rect),
                    "「限幅器」这行字在面板外：{text_rect:?} / {panel:?}"
                );
                // 2.7：刷新行在设备区的裁剪框**外面**，用错 painter 就只剩一个看不见的热区。
                // 只查图元有没有画不够，得查它是否真的在裁剪框里（`visible_texts`）。
                let visible = visible_texts(&shapes);
                let (_, refresh_text) = visible
                    .iter()
                    .find(|(text, _)| text == "↻ 重新扫描设备")
                    .unwrap_or_else(|| {
                        panic!("「↻ 重新扫描设备」没画出来（或被裁剪掉了）：{visible:?}")
                    });
                assert!(
                    panel.contains_rect(*refresh_text),
                    "「↻ 重新扫描设备」在面板外：{refresh_text:?} / {panel:?}"
                );
            }
        }
    }

    /// 底部键盘的 MIDI 弹层：没有设备时「↻ 重新扫描设备」也得看得见。
    ///
    /// 2.7 的另一个入口——设备行和刷新行共用 `midi_device_rows`，
    /// 设备行裁到自己的区域时把刷新行一起裁掉了，弹层里同样只剩热区。
    #[test]
    fn the_midi_popup_shows_the_rescan_row() {
        let mut bench = Bench::new();
        bench.app.state.midi.devices.clear();
        bench.app.view.midi_popup = true;
        bench.app.view.midi_popup_pos = egui::pos2(20.0, 700.0);
        bench.frame(Vec::new());
        let shapes = bench.frame_capture();

        let visible = visible_texts(&shapes);
        let (_, text_rect) = visible
            .iter()
            .find(|(text, _)| text == "↻ 重新扫描设备")
            .unwrap_or_else(|| panic!("弹层里没有可见的「重新扫描设备」：{visible:?}"));
        let refresh = probe::settings_rect("midi_popup_refresh").expect("弹层这一帧没记下刷新行");
        assert!(
            refresh.contains_rect(*text_rect),
            "刷新行的热区装不下这行字：{text_rect:?} / {refresh:?}"
        );
    }

    /// 拖音源的过程中要一直“记得自己在拖什么”（轨头亮圈靠它）。
    #[test]
    fn the_dragged_instrument_is_remembered_while_dragging() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "warm_pad".to_owned(),
            path: "C:/sfz/warm_pad.sfz".into(),
            gain_db: 0.0,
        }];
        bench.frame(Vec::new());

        let row = bench.browser_row(0);
        let grab = row.center();
        bench.press(grab);
        assert!(
            bench.app.view.browser_drag.is_none(),
            "刚按下还不算拖（可能是点击）"
        );
        bench.drag_to(grab + vec2(0.0, -8.0));
        bench.drag_to(grab + vec2(0.0, -20.0));
        assert!(
            bench.app.view.browser_drag.is_some(),
            "拖起来之后要记住在拖哪个音源（否则轨头不亮圈、松手也不知道装什么）"
        );
        bench.release(grab + vec2(0.0, -20.0));
    }

    /// 拖音源的时候，落点必须**画出来**（ACCENT 的描边）：
    /// 只把状态记对不算数，用户要看得见。
    #[test]
    fn the_drop_target_is_actually_painted_while_dragging() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "warm_pad".to_owned(),
            path: "C:/sfz/warm_pad.sfz".into(),
            gain_db: 0.0,
        }];
        bench.frame(Vec::new());

        let row = bench.browser_row(0);
        let grab = row.center();
        let drums = bench.project().tracks[0].id;
        let head = bench.track_header(drums);

        bench.press(grab);
        bench.drag_to(row.left_top() + vec2(20.0, -10.0));
        // 挪到轨头上（按住不放），这一帧应当画出高亮。
        bench.drag_to(head.center());
        assert!(bench.app.view.browser_drag.is_some(), "这时候应该在拖音源");
        let shapes = bench.frame_capture();

        // 找一圈 ACCENT 描边，且位置落在轨头上。
        let accent = crate::theme::ACCENT;
        let painted = shapes.iter().any(|clipped| {
            let in_head = clipped.clip_rect.intersects(head);
            in_head && match &clipped.shape {
                egui::Shape::Rect(rect) => rect.stroke.color == accent,
                egui::Shape::Vec(shapes) => shapes.iter().any(
                    |shape| matches!(shape, egui::Shape::Rect(rect) if rect.stroke.color == accent),
                ),
                _ => false,
            }
        });
        assert!(
            painted,
            "轨头上应该有一圈 ACCENT 描边（拖放落点高亮），这一帧没画出来"
        );
        // 描边之外还要**铺底色**：1px 的线在深色轨头上根本看不见。
        let tinted = shapes.iter().any(|clipped| {
            clipped.clip_rect.intersects(head)
                && match &clipped.shape {
                    egui::Shape::Rect(rect) => rect.fill.a() > 0 && rect.fill.r() > rect.fill.b(),
                    egui::Shape::Vec(inner) => inner.iter().any(|shape| {
                        matches!(shape, egui::Shape::Rect(rect)
                            if rect.fill.a() > 0 && rect.fill.r() > rect.fill.b())
                    }),
                    _ => false,
                }
        });
        assert!(tinted, "落点高亮要铺一层暖色底，不然看不出来");
        // 更不能「画了又被盖掉」：轨头底色是后面才铺的。
        assert_highlight_on_top(&shapes, head, "轨头");

        bench.release(head.center());
    }

    /// 浏览器里被拖的那一行：光标就停在它上面，`hot` 分支随后会铺 HOVER 底色。
    /// 高亮要是先画，正好被这一层盖死——这就是实机「拖了没反应」的原因。
    #[test]
    fn the_browser_row_highlight_is_not_painted_over() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "warm_pad".to_owned(),
            path: "C:/sfz/warm_pad.sfz".into(),
            gain_db: 0.0,
        }];
        bench.frame(Vec::new());

        let row = bench.browser_row(0);
        // 压在行内横着拖：拖动要起来，但光标一直留在这行上（hot = 真）。
        bench.press(row.center());
        bench.drag_to(row.center() + vec2(9.0, 0.0));
        bench.drag_to(row.center() + vec2(12.0, 0.0));
        assert!(bench.app.view.browser_drag.is_some(), "这时候应该在拖音源");

        let shapes = bench.frame_capture();
        assert_highlight_on_top(&shapes, row, "浏览器音源行");

        bench.release(row.center());
    }

    /// 属性面板里那行「音色」只在**光标压上去**时才亮。
    ///
    /// 原有缺陷：只要在拖音源就亮，而亮的是「当前选中轨道」那一行——
    /// 鼠标压在 Bass 上、选中是 Pad，亮的却是 Pad，看上去像要装到 Pad。
    #[test]
    fn the_inspector_slot_only_lights_up_under_the_pointer() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "warm_pad".to_owned(),
            path: "C:/sfz/warm_pad.sfz".into(),
            gain_db: 0.0,
        }];
        assert!(bench.project().tracks.len() > 2, "演示工程得有几条轨");
        bench.app.set_selected_track(2);
        bench.frame(Vec::new());
        let slot = bench
            .app
            .view
            .instrument_slot
            .expect("属性面板的音色行要记下来");

        // 在浏览器里拖起来：光标离属性面板很远，那一行不该亮。
        let row = bench.browser_row(0);
        bench.press(row.center());
        bench.drag_to(row.center() + vec2(12.0, 0.0));
        let shapes = bench.frame_capture();
        assert!(bench.app.view.browser_drag.is_some(), "这时候应该在拖音源");
        assert!(
            accent_strokes_over(&shapes, slot).is_empty(),
            "光标还在浏览器上，属性面板的音色行不该亮（亮的是选中轨道，不是落点）"
        );

        // 光标压到音色行上：这时候它才是落点，该亮。
        bench.drag_to(slot.center());
        let shapes = bench.frame_capture();
        assert_highlight_on_top(&shapes, slot, "属性面板音色行");

        bench.release(slot.center());
    }

    /// 这一帧画出来的文本：内容 + 所在矩形（找菜单项、查「有没有那行字」用）。
    fn texts_in_frame(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
        fn visit(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text) => out.push((
                    text.galley.text().to_owned(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                )),
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        visit(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            visit(&clipped.shape, &mut out);
        }
        out
    }

    /// 这一帧画出来的白色选中圈：编排区给选中片段描的就是 `1.5px` 白边
    /// （`arrange.rs`「选中态：白描边」那一段）。
    ///
    /// 只看状态不够——「选中态跟着卷帘走」这个 bug 的状态是对的，屏幕上却没有圈。
    fn selection_rings(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
        fn visit(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect)
                    if rect.stroke.color == egui::Color32::WHITE && rect.stroke.width >= 1.4 =>
                {
                    out.push(rect.rect);
                }
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        visit(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            visit(&clipped.shape, &mut out);
        }
        out
    }

    /// 这一帧**真能看见**的文本：图元存在还不够，`clip_rect` 必须装得下它。
    ///
    /// painter 的裁剪框不包含文字时，图元照样在图元表里，屏幕上什么都没有——
    /// 「重新扫描设备」整行消失（review 2.7）就是这么漏过 `texts_in_frame` 的。
    fn visible_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
        fn visit(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text) => {
                    let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                    if clip.contains_rect(rect) {
                        out.push((text.galley.text().to_owned(), rect));
                    }
                }
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        visit(shape, clip, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            visit(&clipped.shape, clipped.clip_rect, &mut out);
        }
        out
    }

    /// 属性面板的「音色」行：点开的是**已导入音源的列表**，不是系统文件框。
    ///
    /// 原来是压在音色名上的一个「替换」按钮（`warm_替换`），点了直接弹文件框。
    #[test]
    fn the_instrument_row_opens_the_imported_list() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![motiflow_workspace::storage::Entry {
            name: "Headroom Piano".to_owned(),
            path: "C:/sfz/headroom.sfz".into(),
            gain_db: 0.0,
        }];
        bench.app.set_selected_track(2);
        bench.frame(Vec::new());
        let slot = bench
            .app
            .view
            .instrument_slot
            .expect("属性面板的音色行要记下来");

        // 行上不该再有「替换」字样：它原来正好盖在音色名上。
        let texts = texts_in_frame(&bench.frame_capture());
        assert!(
            !texts.iter().any(|(text, _)| text == "替换"),
            "音色行上不该再压一个「替换」按钮"
        );

        // 点一下这一行。
        bench.press(slot.center());
        bench.release(slot.center());
        let shapes = bench.frame_capture();
        let texts = texts_in_frame(&shapes);

        // 菜单里该有库里的音源、有「从文件导入…」兜底。
        assert!(
            texts.iter().any(|(text, _)| text == "从文件导入…"),
            "点开音色行该弹出列表（带「从文件导入…」兜底）：{texts:?}"
        );

        // 从列表里挑一个：装到这条轨上（说明「从库里选」这条路是通的）。
        let (item, item_rect) = texts
            .iter()
            .find(|(text, rect)| {
                text == "Headroom Piano"
                    && rect.center().x > slot.left()
                    && rect.center().y > slot.bottom()
            })
            .expect("菜单里应该列出 Headroom Piano")
            .clone();
        assert_eq!(item, "Headroom Piano");
        bench.press(item_rect.center());
        bench.release(item_rect.center());
        let installed = match &bench.project().tracks[2].instrument {
            motiflow_core::project::Instrument::Sfizz { sfz_path } => sfz_path.clone(),
            other => panic!("音源没装上去：{other:?}"),
        };
        assert_eq!(
            installed.as_path(),
            std::path::Path::new("C:/sfz/headroom.sfz"),
            "从菜单里挑的音源要装到这条轨上"
        );
    }

    /// 属性面板的「从文件导入…」：装到**这条轨**，并且登记进音源库。
    ///
    /// 原来走的是 `drop_instrument`，只做 `assign_instrument`：轨道确实能响，
    /// 但浏览器里没有它、`instruments.json` 里也没有，重启就找不回来——
    /// 菜单文案写的是「导入」。
    #[test]
    fn importing_from_file_registers_the_instrument_and_assigns_it() {
        let mut bench = Bench::new();
        // 故意选中 Pad，导入到 Drums：菜单管的是「这条轨」，不是选中轨。
        bench.app.set_selected_track(2);
        let drums = bench.project().tracks[0].id;
        let path = std::path::PathBuf::from("C:/sfz/from_file.sfz");

        bench.app.import_instrument_at(0, &path);

        match &bench.project().track(drums).expect("轨还在").instrument {
            motiflow_core::project::Instrument::Sfizz { sfz_path } => {
                assert_eq!(sfz_path, &path, "导入的音源要装到调用方指定的轨上");
            }
            other => panic!("音源没装上去：{other:?}"),
        }
        assert!(
            bench
                .app
                .state
                .instruments
                .entries
                .iter()
                .any(|entry| entry.path == path),
            "「从文件导入…」还得把它登记进音源库，否则浏览器里看不到、重启就丢"
        );
    }

    /// 双击浏览器里的 `.vst3`：挂成 VST3 乐器，不是 Sfizz。
    #[test]
    fn loading_a_vst3_path_assigns_a_vst3_instrument() {
        let mut bench = Bench::new();
        bench.app.set_selected_track(1);
        let path = std::path::PathBuf::from("C:/Plugins/Kontakt 8.vst3");

        bench.app.load_patch(&path);

        match &bench.project().tracks[1].instrument {
            motiflow_core::project::Instrument::Vst3 { plugin_path } => {
                assert_eq!(plugin_path, &path, "VST3 路径要原样进工程")
            }
            other => panic!("VST3 被当成了别的音源：{other:?}"),
        }
        // VST3 不进「最近使用」：那份列表是 SFZ 的。
        assert!(
            bench.app.state.settings.recent_instruments().is_empty(),
            "VST3 不该写进最近使用"
        );
    }

    /// 拖到轨头上松手同样按路径判断：VST3 落到哪条轨就挂到哪条轨。
    #[test]
    fn dropping_a_vst3_entry_assigns_a_vst3_instrument() {
        let mut bench = Bench::new();
        let bass = bench.project().tracks[1].id;
        let path = std::path::PathBuf::from("C:/Plugins/Kontakt 8.vst3");

        bench.app.drop_instrument(1, &path);

        match &bench.project().track(bass).expect("轨还在").instrument {
            motiflow_core::project::Instrument::Vst3 { plugin_path } => {
                assert_eq!(plugin_path, &path)
            }
            other => panic!("VST3 被当成了别的音源：{other:?}"),
        }
    }

    /// 「导入 VST3 插件…」：登记进库，并且挂到调用方指定的轨。
    #[test]
    fn importing_a_vst3_file_registers_and_assigns_it() {
        let mut bench = Bench::new();
        bench.app.set_selected_track(2);
        let drums = bench.project().tracks[0].id;
        let path = std::path::PathBuf::from("C:/Plugins/Kontakt 8.vst3");

        bench.app.import_instrument_at(0, &path);

        match &bench.project().track(drums).expect("轨还在").instrument {
            motiflow_core::project::Instrument::Vst3 { plugin_path } => {
                assert_eq!(plugin_path, &path, "插件要装到指定的轨上")
            }
            other => panic!("插件没装上去：{other:?}"),
        }
        assert!(
            bench
                .app
                .state
                .instruments
                .entries
                .iter()
                .any(|entry| entry.path == path && entry.is_vst3()),
            "导入的插件要进音源库，否则浏览器里看不到、重启就丢"
        );
    }

    /// `.vst3` bundle 目录整体登记成一条，**不往里面扫 `.sfz`**。
    ///
    /// 插件的 bundle 里偶尔带着 `.sfz`（厂家的采样描述），那是插件自己的东西：
    /// 当成音色扫出来会凭空多出一堆点了就「加载失败」的条目。
    #[test]
    fn importing_a_vst3_bundle_registers_one_plugin_and_skips_its_sfz() {
        let root = std::env::temp_dir().join(format!(
            "motiflow-vst3-bundle-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let bundle = root.join("Kontakt 8.vst3");
        let inner = bundle.join("Contents/x86_64-win");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(inner.join("Kontakt 8.vst3"), b"stub").unwrap();
        std::fs::write(inner.join("Kontakt 8.sfz"), b"// not a patch").unwrap();

        let mut bench = Bench::new();
        let added = bench.app.scan_instrument_dir(&bundle);

        assert_eq!(added, 1, "整个 bundle 只算一条");
        let entries = &bench.app.state.instruments.entries;
        assert!(
            entries.iter().any(|entry| entry.path
                == motiflow_workspace::storage::absolute(&bundle)
                && entry.is_vst3()),
            "登记的应该是 bundle 目录本身：{entries:?}"
        );
        assert!(
            !entries
                .iter()
                .any(|entry| entry.path.extension().is_some_and(|ext| ext == "sfz")),
            "bundle 里的 .sfz 不能当音色扫出来：{entries:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 浏览器里 VST3 条目要有标：和 SFZ 同名同形时用户分不出来。
    #[test]
    fn the_browser_marks_vst3_entries() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![
            motiflow_workspace::storage::Entry {
                name: "Kontakt 8".to_owned(),
                path: "C:/Plugins/Kontakt 8.vst3".into(),
                gain_db: 0.0,
            },
            motiflow_workspace::storage::Entry {
                name: "warm_pad".to_owned(),
                path: "C:/sfz/warm_pad.sfz".into(),
                gain_db: 0.0,
            },
        ];
        bench.frame(Vec::new());

        let texts = visible_texts(&bench.frame_capture());
        assert!(
            texts.iter().any(|(text, _)| text == "VST3"),
            "VST3 条目要挂标：{texts:?}"
        );
        assert!(
            texts.iter().any(|(text, _)| text == "Kontakt 8"),
            "插件名照常显示：{texts:?}"
        );
    }

    /// 检查器里的「打开插件界面」：只在 VST3 轨出现，点了就走 App 的那个入口。
    ///
    /// 测试台没有声卡，所以这里验的是**接线**：按钮存在、能点、点完状态栏
    /// 给出的是「没有引擎 / 没启用 VST3」这类明确原因，而不是静默无反应。
    #[test]
    fn the_inspector_opens_the_vst3_editor() {
        let mut bench = Bench::new();
        bench.app.set_selected_track(1);
        bench
            .app
            .load_patch(std::path::Path::new("C:/Plugins/Kontakt 8.vst3"));
        bench.frame(Vec::new());

        let row = bench.inspector_row("vst3_editor");
        bench.press(row.center());
        bench.release(row.center());

        let hint = bench.app.view.status_hint.clone();
        if cfg!(feature = "vst3") {
            assert!(hint.contains("音频引擎"), "没有引擎要说清楚：{hint}");
        } else {
            assert!(hint.contains("没有启用 VST3"), "没编 VST3 要说清楚：{hint}");
        }
    }

    /// VST3 轨的检查器要有「插件状态」一行；SFZ 轨不需要。
    #[test]
    fn vst3_inspector_shows_the_plugin_state_row() {
        let mut bench = Bench::new();
        bench.app.set_selected_track(1);
        bench
            .app
            .load_patch(std::path::Path::new("C:/Plugins/Kontakt 8.vst3"));
        bench.frame(Vec::new());
        let row = bench.inspector_row("plugin_state");
        assert!(row.width() > 0.0);

        bench
            .app
            .load_patch(std::path::Path::new("C:/sfz/warm_pad.sfz"));
        bench.frame(Vec::new());
        assert!(
            crate::probe::inspector_row("plugin_state").is_none(),
            "SFZ 轨不应出现插件状态行"
        );
    }

    /// SFZ 轨没有插件界面：同样点一下，状态栏得说明「这不是 VST3」。
    #[test]
    fn the_plugin_editor_says_sfz_tracks_have_no_editor() {
        let mut bench = Bench::new();
        bench.app.set_selected_track(1);
        bench
            .app
            .load_patch(std::path::Path::new("C:/sfz/warm_pad.sfz"));

        bench.app.open_selected_vst3_editor();

        assert!(
            bench.app.view.status_hint.contains("不是 VST3"),
            "SFZ 轨要说清楚没有插件界面：{}",
            bench.app.view.status_hint
        );
    }

    /// 没选中轨时打开插件界面：提示先选轨，而不是什么都不做。
    #[test]
    fn the_plugin_editor_asks_for_a_track_first() {
        let mut bench = Bench::new();
        bench.app.state.refs.selected_track = None;

        bench.app.open_selected_vst3_editor();

        assert!(
            bench.app.view.status_hint.contains("先选一条轨道"),
            "没选中轨要有提示：{}",
            bench.app.view.status_hint
        );
    }

    /// 「最近」筛选片：只列用过的音源，按使用顺序。
    #[test]
    fn the_recent_filter_lists_only_used_instruments() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![
            motiflow_workspace::storage::Entry {
                name: "Old Two".to_owned(),
                path: "C:/sfz/old_two.sfz".into(),
                gain_db: 0.0,
            },
            motiflow_workspace::storage::Entry {
                name: "Recent One".to_owned(),
                path: "C:/sfz/recent.sfz".into(),
                gain_db: 0.0,
            },
            motiflow_workspace::storage::Entry {
                name: "Old Three".to_owned(),
                path: "C:/sfz/old_three.sfz".into(),
                gain_db: 0.0,
            },
        ];
        bench
            .app
            .state
            .settings
            .remember_instrument(std::path::Path::new("C:/sfz/recent.sfz"));
        bench.app.view.browser_recent_only = true;
        bench.frame(Vec::new());
        let texts = visible_texts(&bench.frame_capture());
        assert!(
            texts.iter().any(|(text, _)| text == "Recent One"),
            "最近用过的那条要出现：{texts:?}"
        );
        for hidden in ["Old Two", "Old Three"] {
            assert!(
                !texts.iter().any(|(text, _)| text == hidden),
                "「最近」筛选下不该出现 {hidden}：{texts:?}"
            );
        }
    }

    /// 标尺右键：菜单里给出「在此设置速度…」，提交后工程里多一个速度点。
    #[test]
    fn the_ruler_menu_sets_a_tempo_point() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let ruler = bench.ruler_rect();
        let at = egui::pos2(ruler.left() + ruler.width() * 0.35, ruler.center().y);
        bench.press_button(at, egui::PointerButton::Secondary);
        bench.release_button(at, egui::PointerButton::Secondary);

        let texts = texts_in_frame(&bench.frame_capture());
        let bar_text = texts
            .iter()
            .find(|(text, _)| text.starts_with("第 ") && text.ends_with(" 小节"))
            .map(|(text, _)| text.clone())
            .expect("标尺右键菜单里该有「第 N 小节」");
        let bar: i64 = bar_text
            .trim_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .expect("小节号");
        let item = texts
            .iter()
            .find(|(text, _)| text == "在此设置速度…")
            .map(|(_, rect)| *rect)
            .expect("菜单里该有「在此设置速度…」");
        bench.press(item.center());
        bench.release(item.center());
        // 内联输入框第一帧会全选原值，直接打新值再回车。
        bench.type_text("90");
        bench.key(egui::Key::Enter, egui::Modifiers::default());

        let tick = bench.project().meter.bar_start(bar - 1).expect("小节起点");
        assert_eq!(
            bench.project().tempo.bpm_at(tick),
            90.0,
            "第 {bar} 小节该有 90 BPM 的速度点"
        );
        assert_eq!(bench.project().tempo.points().count(), 2);
    }

    /// 速度点可以再从右键菜单里删掉；tick 0 没有「删除」项。
    #[test]
    fn the_ruler_menu_can_delete_a_tempo_point() {
        let mut bench = Bench::new();
        let bar = 2i64;
        let tick = bench.project().meter.bar_start(bar).unwrap();
        bench.app.set_tempo_at_tick(tick, 80.0);
        bench.frame(Vec::new());
        assert_eq!(bench.project().tempo.points().count(), 2);

        let ruler = bench.ruler_rect();
        // 3/4 之外默认 4/4：bar 2 的 x = 标尺左端 + 2 小节宽。
        let bar_w = ruler.width() / crate::data::view_bars(bench.project()) as f32;
        let at = egui::pos2(ruler.left() + bar_w * bar as f32 + 1.0, ruler.center().y);
        bench.press_button(at, egui::PointerButton::Secondary);
        bench.release_button(at, egui::PointerButton::Secondary);
        let texts = texts_in_frame(&bench.frame_capture());
        let delete = texts
            .iter()
            .find(|(text, _)| text == "删除速度点")
            .map(|(_, rect)| *rect)
            .expect("已存在的速度点该能删");
        bench.press(delete.center());
        bench.release(delete.center());
        assert_eq!(
            bench.project().tempo.points().count(),
            1,
            "删掉后只剩起始速度"
        );
    }

    /// 拍号点从右键菜单建立，经弹层提交；可撤销，也能从同一菜单删除。
    #[test]
    fn the_ruler_menu_sets_undoes_and_deletes_a_meter_point() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let ruler = bench.ruler_rect();
        let at = egui::pos2(ruler.left() + ruler.width() * 0.35, ruler.center().y);
        bench.press_button(at, egui::PointerButton::Secondary);
        bench.release_button(at, egui::PointerButton::Secondary);

        let texts = texts_in_frame(&bench.frame_capture());
        let bar_text = texts
            .iter()
            .find(|(text, _)| text.starts_with("第 ") && text.ends_with(" 小节"))
            .map(|(text, _)| text.clone())
            .expect("标尺右键菜单里该有「第 N 小节」");
        let bar: i64 = bar_text
            .trim_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .expect("小节号");
        let item = texts
            .iter()
            .find(|(text, _)| text == "在此设置拍号…")
            .map(|(_, rect)| *rect)
            .expect("菜单里该有「在此设置拍号…」");
        bench.press(item.center());
        bench.release(item.center());
        // 弹层打开时已全选原分子，直接输入就是替换，而不是把 4 加成 46。
        bench.type_text("6");
        bench.key(egui::Key::Enter, egui::Modifiers::default());

        let tick = bench.project().meter.bar_start(bar - 1).expect("小节起点");
        assert_eq!(
            bench.project().meter.ts_at(tick),
            motiflow_core::time::TimeSignature::new(6, 4)
        );
        assert_eq!(bench.project().meter.points().count(), 2);
        assert!(bench.app.state.session.can_undo());

        bench.key(egui::Key::Z, egui::Modifiers::COMMAND);
        assert_eq!(bench.project().meter.points().count(), 1);
        bench.key(egui::Key::Y, egui::Modifiers::COMMAND);
        assert_eq!(bench.project().meter.points().count(), 2);

        bench.press_button(at, egui::PointerButton::Secondary);
        bench.release_button(at, egui::PointerButton::Secondary);
        let texts = texts_in_frame(&bench.frame_capture());
        let delete = texts
            .iter()
            .find(|(text, _)| text == "删除拍号点")
            .map(|(_, rect)| *rect)
            .expect("已存在的拍号点该能删");
        bench.press(delete.center());
        bench.release(delete.center());
        assert_eq!(bench.project().meter.points().count(), 1);
    }

    #[test]
    fn clicking_a_meter_marker_opens_its_own_popup() {
        let mut bench = Bench::new();
        let tick = bench.project().meter.bar_start(2).unwrap();
        bench
            .app
            .set_time_signature_at_tick(tick, motiflow_core::time::TimeSignature::new(6, 8));
        bench.frame(Vec::new());
        let ruler = bench.ruler_rect();
        let marker = egui::pos2(
            ruler.left() + 2.0 * bench.app.view.bar_w,
            ruler.bottom() - 13.5,
        );

        bench.press(marker);
        bench.release(marker);

        assert!(bench.app.view.time_sig_popup.is_some());
        assert_eq!(bench.app.view.time_sig_tick, tick);
        let texts = texts_in_frame(&bench.frame_capture());
        assert!(
            texts.iter().any(|(text, _)| text == "第 3 小节拍号"),
            "弹层标题该指向被点击的小节：{texts:?}"
        );
    }

    #[test]
    fn seeking_and_position_text_follow_the_meter_map() {
        let mut bench = Bench::new();
        let change = bench.project().meter.bar_start(4).unwrap();
        bench
            .app
            .set_time_signature_at_tick(change, motiflow_core::time::TimeSignature::new(6, 8));

        bench.app.seek_bars(4.5);
        assert_eq!(bench.app.position_text(), "5.4.000");

        bench.app.seek_end();
        let actual = crate::data::tick_to_bars(bench.project(), bench.project().length);
        assert!((bench.app.state.playhead - actual).abs() < 1e-5);
        assert_eq!(crate::data::project_bars(bench.project()), 10);
        assert!(
            bench.app.state.playhead < 10.0,
            "不能 seek 到工程 tick 末尾之外"
        );
    }

    #[test]
    fn p6_project_survives_reopen_meter_deletion_and_undo_redo() {
        let mut bench = Bench::new();
        let original_notes = scheduled_note_ticks(bench.project());
        let fifth = bench.project().meter.bar_start(4).unwrap();
        let third = bench.project().meter.bar_start(2).unwrap();

        bench
            .app
            .set_time_signature_at_tick(fifth, motiflow_core::time::TimeSignature::new(6, 8));
        // 后续点必须按新表取小节线，不能复用旧 4/4 的 tick。
        let seventh = bench.project().meter.bar_start(6).unwrap();
        bench
            .app
            .set_time_signature_at_tick(seventh, motiflow_core::time::TimeSignature::new(3, 4));
        bench.app.set_tempo_at_tick(fifth, 90.0);
        bench.app.begin_gesture(crate::GestureKind::Realtime);
        bench.app.set_loop_range(third, seventh);
        assert!(bench.app.commit_gesture(), "循环区间应产生一层事务");
        // 顶栏只改 tick 0，不能清掉后面两个拍号点，也不能移动音符。
        bench
            .app
            .set_time_signature(motiflow_core::time::TimeSignature::new(3, 4));
        assert_eq!(bench.project().meter.points().count(), 3);
        assert_eq!(scheduled_note_ticks(bench.project()), original_notes);
        assert_eq!(bench.project().loop_range, Some((third, seventh)));
        // 首段改短不会重吸后续点或循环：6/8 点移到第 7 小节（0-based 6），
        // 前一个屏幕小节只剩 2 拍；两个循环端点也都保持自己的绝对 tick。
        assert_eq!(bench.project().meter.position(fifth).bar, 6);
        assert_eq!(
            fifth - bench.project().meter.bar_start(5).unwrap(),
            Tick(2 * (motiflow_core::time::PPQ / 2))
        );
        let loop_start = bench.project().meter.position(third);
        assert!(
            loop_start.beat != 0 || loop_start.tick != 0,
            "循环起点不重吸到新小节线：{loop_start:?}"
        );
        // 循环终点恰好也是显式 3/4 点；变化点按契约始终独占自己的新小节线。
        let loop_end = bench.project().meter.position(seventh);
        assert_eq!((loop_end.bar, loop_end.beat, loop_end.tick), (8, 0, 0));
        bench.project().validate().expect("集成工程必须合法");

        // 走 App 的真实保存/打开实现，只把 recent 列表指到临时文件。
        let path = std::env::temp_dir().join(format!(
            "motiflow-p6-integration-{}.mtfl",
            std::process::id()
        ));
        let recent = std::env::temp_dir().join(format!(
            "motiflow-p6-integration-recent-{}.json",
            std::process::id()
        ));
        assert!(bench.app.save_project_to_with_recent(&path, &recent));
        assert!(bench.app.open_project_with_recent(&path, &recent));
        assert_eq!(
            bench.app.state.project_path.as_deref(),
            Some(path.as_path()),
            "重开后当前路径必须指向这份工程"
        );
        assert_eq!(
            motiflow_workspace::storage::load_recent_from(&recent),
            vec![path.clone()]
        );
        bench.frame(Vec::new());
        assert_eq!(bench.project().meter.points().count(), 3);
        assert_eq!(bench.project().tempo.bpm_at(fifth), 90.0);
        assert_eq!(bench.project().loop_range, Some((third, seventh)));
        assert_eq!(scheduled_note_ticks(bench.project()), original_notes);

        // 删除中间的 6/8：后续 3/4 点和所有事件 tick 保留，只重排小节。
        bench.app.remove_time_signature_point(fifth);
        assert_eq!(bench.project().meter.points().count(), 2);
        assert_eq!(
            bench.project().meter.ts_at(seventh),
            motiflow_core::time::TimeSignature::new(3, 4)
        );
        assert_eq!(scheduled_note_ticks(bench.project()), original_notes);
        bench.app.undo();
        assert_eq!(bench.project().meter.points().count(), 3);
        assert_eq!(
            bench.project().meter.ts_at(fifth),
            motiflow_core::time::TimeSignature::new(6, 8)
        );
        bench.app.redo();
        assert_eq!(bench.project().meter.points().count(), 2);
        assert_eq!(scheduled_note_ticks(bench.project()), original_notes);

        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(recent);
    }

    #[test]
    fn saving_an_opened_project_roundtrips_through_bundle() {
        let dir = std::env::temp_dir().join(format!("motiflow-open-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.mtfl");
        let recent = dir.join("recent.json");
        let mut bench = Bench::new();
        motiflow_workspace::project_bundle::save(&path, bench.project(), &[]).unwrap();

        assert!(bench.app.open_project_with_recent(&path, &recent));
        assert_eq!(
            bench.app.state.project_path,
            Some(motiflow_workspace::storage::absolute(&path))
        );
        bench.app.set_tempo(123.0);
        assert!(bench.app.is_dirty());
        assert!(bench.app.save_project_to_with_recent(&path, &recent));
        assert!(!bench.app.is_dirty());
        assert_eq!(
            motiflow_workspace::project_bundle::load(&path)
                .unwrap()
                .project
                .tempo
                .bpm_at(Tick::ZERO),
            123.0
        );
        let recent_list = motiflow_workspace::storage::load_recent_from(&recent);
        assert_eq!(
            recent_list.first(),
            Some(&motiflow_workspace::storage::absolute(&path)),
            "保存后的工程应排在最近列表最前"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn open_project_finishes_transactions_and_preserves_state_on_failure() {
        let dir =
            std::env::temp_dir().join(format!("motiflow-open-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("valid.mtfl");
        let recent = dir.join("recent.json");
        let mut bench = Bench::new();
        motiflow_workspace::project_bundle::save(&path, bench.project(), &[]).unwrap();

        // 直接开着手势调用真实入口：先取消旧手势，再允许 Session reset。
        bench.app.begin_gesture(crate::GestureKind::Realtime);
        let first_bar = bench.project().meter.bar_start(1).unwrap();
        bench.app.set_loop_range(Tick::ZERO, first_bar);
        assert!(bench.app.state.session.is_open());
        assert!(bench.app.open_project_with_recent(&path, &recent));
        assert!(!bench.app.in_gesture());
        assert!(!bench.app.state.session.is_open());

        // 无设备测试台不能真的 start_recording；搭出它的事务状态，验证打开会先收尾录音。
        let txn = bench
            .app
            .state
            .session
            .begin(&bench.app.state.refs)
            .expect("录音事务");
        bench.app.state.record_txn = Some(txn);
        bench.app.state.recording = true;
        bench.app.state.record_start = Tick::ZERO;
        assert!(bench.app.open_project_with_recent(&path, &recent));
        assert!(!bench.app.state.recording);
        assert!(bench.app.state.record_txn.is_none());
        assert!(!bench.app.state.session.is_open());

        let broken = dir.join("broken.mtfl");
        std::fs::write(&broken, r#"{"format":"other","version":1}"#).unwrap();
        let before = bench.project().clone();
        let before_path = bench.app.state.project_path.clone();
        assert!(!bench.app.open_project_with_recent(&broken, &recent));
        assert_eq!(bench.project(), &before, "载入失败不能替换当前工程");
        assert_eq!(bench.app.state.project_path, before_path);
        assert!(bench.app.view.status_hint.contains("打开失败"));

        // 旧工程允许带着同轨重叠打开，但必须把数量告诉用户。
        let mut overlapping = before;
        let mut clip = overlapping.tracks[0].clips[0].clone();
        clip.id = crate::data::next_clip_id(&overlapping);
        overlapping.tracks[0].clips.push(clip);
        let overlap_path = dir.join("overlap.mtfl");
        motiflow_workspace::project_bundle::save(&overlap_path, &overlapping, &[]).unwrap();
        assert!(bench.app.open_project_with_recent(&overlap_path, &recent));
        assert!(
            bench.app.view.status_hint.contains("有 1 处片段重叠"),
            "状态栏该报告真实重叠数：{}",
            bench.app.view.status_hint
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 录音丢失统计：三个**互斥**来源精确相加、同一条事件不重复计数、旧账不污染下一段。
    ///
    /// 测试台开不了声卡，所以引擎侧的两个 take 计数由 `absorb_record_drops`
    /// 的入参模拟——`drain_recorded_events` 每帧就是拿这三个数喂它的。
    ///
    /// 口径是互斥的：实时 FIFO 饱和由引擎的队列计数负责（`LiveRelay` 不再重复
    /// 计），MIDI 侧只数「引擎队列看不见的彻底失败」（没有 sender / 锁中毒）。
    /// 所以同一批里 fifo=3 加上独立的 midi=2 就是 5——旧实现取 `max` 只报 3。
    #[test]
    fn record_drops_merge_three_sources_without_double_counting() {
        let mut bench = Bench::new();
        bench.app.state.recording = true;
        // 起录：录音队列的累计值当前是 7，之前的丢弃不算这一段。
        bench.app.state.record_drops.begin(7);
        assert!(
            bench.app.state.record_drops.is_empty(),
            "刚起录时应该是干净的"
        );

        // 同一批里两笔不同的账：FIFO 丢了 3 条，另有 2 条 MIDI 彻底没送出去。
        bench.app.absorb_record_drops(live(3, 0, 0), 2, 7);
        assert_eq!(
            bench.app.state.record_drops.total(),
            5,
            "两个互斥来源必须精确相加（取 max 会少报那 2 条）"
        );
        assert_eq!(bench.app.state.record_drops.fifo(), 3);
        assert_eq!(bench.app.state.record_drops.midi(), 2);

        // UI 键盘/试听也丢了两条，MIDI 侧没有：每条事件只算一次，合计 +2。
        bench.app.absorb_record_drops(live(2, 0, 0), 0, 7);
        assert_eq!(bench.app.state.record_drops.total(), 7);
        // CC 只丢了 FIFO（状态送达、录音里缺这一条）：照样算进录音丢失。
        bench.app.absorb_record_drops(live(0, 1, 0), 0, 7);
        assert_eq!(bench.app.state.record_drops.total(), 8);

        // 录音队列累计值从 7 涨到 10：新增 3 条。
        bench
            .app
            .absorb_record_drops(LiveDropStats::default(), 0, 10);
        assert_eq!(bench.app.state.record_drops.total(), 11);
        assert_eq!(bench.app.state.record_drops.queued(), 3, "累计值只能取增量");
        // 累计值「回退」（录音中途换了引擎，从 0 重数）：不能把记下的抹掉。
        bench
            .app
            .absorb_record_drops(LiveDropStats::default(), 0, 2);
        assert_eq!(
            bench.app.state.record_drops.total(),
            11,
            "累计值回退不能让已经报出去的数缩水"
        );

        // 引擎缺席时 MIDI 线程的丢弃（FIFO 根本没收到）：单独也要算。
        bench
            .app
            .absorb_record_drops(LiveDropStats::default(), 4, 10);
        assert_eq!(bench.app.state.record_drops.total(), 15);
        assert_eq!(bench.app.state.record_drops.midi(), 6);

        // 每帧取回来的都是取走即清零的值：再喂一批空数不会让总数继续涨。
        let before = bench.app.state.record_drops.total();
        bench
            .app
            .absorb_record_drops(LiveDropStats::default(), 0, 10);
        assert_eq!(bench.app.state.record_drops.total(), before);

        // 非录音期间的丢弃不属于任何一段录音（take 只把它们清掉了）。
        bench.app.state.recording = false;
        bench.app.absorb_record_drops(live(9, 9, 9), 9, 40);
        assert_eq!(
            bench.app.state.record_drops.total(),
            before,
            "非录音期间的旧溢出不能算进这一段"
        );

        // 下一段录音重新起算：上一次的数字不能漏进来。
        bench.app.state.recording = true;
        bench.app.state.record_drops.begin(40);
        assert!(
            bench.app.state.record_drops.is_empty(),
            "新的一段录音必须从 0 开始：{:?}",
            bench.app.state.record_drops
        );
    }

    /// 录音停止时必须让用户看见「有事件丢掉」，不能被「录音完成」的提示盖掉（review #3）。
    #[test]
    fn stopping_a_recording_reports_dropped_events_instead_of_a_clean_finish() {
        let mut bench = Bench::new();
        assert!(
            bench.app.record_loss_text().is_none(),
            "一条没丢时状态栏不该有丢失提示"
        );
        bench.app.state.recording = true;
        bench.app.state.record_start = Tick::ZERO;
        bench.app.state.record_drops.begin(0);
        // 4 条 FIFO + 2 条 MIDI 彻底没送出去（引擎看不见的那部分）+ 录音队列新增 2 条 = 8。
        bench.app.absorb_record_drops(live(4, 0, 0), 2, 2);
        let text = bench.app.record_loss_text().expect("丢了事件就必须显示");
        assert!(text.contains('8'), "状态栏要说清总数：{text}");

        bench.app.stop_recording();
        assert!(!bench.app.state.recording);
        let hint = bench.app.view.status_hint.clone();
        assert!(
            hint.contains('8') && hint.contains("没进录音"),
            "停止后的提示必须带丢失总数，不能只说「录音完成」：{hint}"
        );

        // 换工程项目：上一段的数字不能跟着进新工程。
        bench.app.replace_project(None);
        assert!(
            bench.app.state.record_drops.is_empty(),
            "换工程后旧录音的丢弃统计必须清掉：{:?}",
            bench.app.state.record_drops
        );
    }

    #[test]
    fn opening_missing_sfz_keeps_the_error_visible_and_the_project_editable() {
        let dir = std::env::temp_dir().join(format!("motiflow-missing-sfz-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("missing.mtfl");
        let recent = dir.join("recent.json");
        let missing = dir.join("not-there.sfz");
        let mut bench = Bench::new();
        let mut project = bench.project().clone();
        project.tracks[0].instrument = motiflow_core::project::Instrument::Sfizz {
            sfz_path: missing.clone(),
        };
        motiflow_workspace::project_bundle::save(&path, &project, &[]).unwrap();

        assert!(bench.app.open_project_with_recent(&path, &recent));
        assert!(
            bench.app.view.status_hint.contains("音色离线")
                && bench.app.view.status_hint.contains("文件缺失"),
            "打开成功不能覆盖音源故障：{}",
            bench.app.view.status_hint
        );
        bench.app.set_tempo(117.0);
        assert!(bench.app.save_project_to_with_recent(&path, &recent));
        let reopened = motiflow_workspace::project_bundle::load(&path)
            .unwrap()
            .project;
        assert_eq!(reopened.tempo.bpm_at(Tick::ZERO), 117.0);
        assert_eq!(
            reopened.tracks[0].instrument,
            bench.project().tracks[0].instrument
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancelling_save_as_clears_the_deferred_action() {
        let mut bench = Bench::new();
        bench.app.view.save_then = Some(crate::PendingAction::Quit);
        bench.app.save_as_with_picker(|| None);
        assert!(
            bench.app.view.save_then.is_none(),
            "取消后不能还留着退出动作"
        );
        assert!(!bench.app.view.close_now && !bench.app.view.allow_close);

        // 随后做一次不相干的普通保存，也不能把之前取消的退出补执行。
        let path = std::env::temp_dir().join(format!(
            "motiflow-cancelled-save-{}.mtfl",
            std::process::id()
        ));
        let recent = path.with_extension("recent.json");
        assert!(bench.app.save_project_to_with_recent(&path, &recent));
        assert!(!bench.app.view.close_now && !bench.app.view.allow_close);
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(recent);
    }

    #[test]
    fn replacing_the_project_clears_the_meter_popup() {
        let mut bench = Bench::new();
        let tick = bench.project().meter.bar_start(2).unwrap();
        bench.app.open_time_signature_popup_at(
            tick,
            egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(64.0, 20.0)),
        );
        assert_eq!(bench.app.view.time_sig_tick, tick);
        assert!(bench.app.view.time_sig_popup.is_some());

        bench.app.replace_project(None);

        assert!(bench.app.view.time_sig_popup.is_none());
        assert_eq!(
            bench.app.view.time_sig_tick,
            motiflow_core::time::Tick::ZERO
        );
        assert!(bench.app.view.time_sig_text.is_empty());
        assert!(bench.app.view.tempo_menu_bar.is_none());
    }

    #[test]
    fn dragging_the_loop_start_past_the_project_end_stays_in_bounds() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let ruler = bench.ruler_rect();
        let (_, start_handle, _) = bench.loop_rects();
        let playhead = bench.app.state.playhead;
        let target_x = ruler.left()
            + (crate::data::project_bars(bench.project()) as f32 + 2.0) * bench.app.view.bar_w;
        let from = start_handle.center();

        bench.drag(from, egui::pos2(target_x, from.y), 16);

        let (start, end) = bench.project().loop_range.expect("循环还在");
        assert!(start < end, "循环不能为空：{start:?}..{end:?}");
        assert!(start >= Tick::ZERO && end <= bench.project().length);
        assert_eq!(bench.app.state.playhead, playhead, "越界拖拽不能搬播放头");
        assert!(bench.app.view.loop_drag.is_none());
    }

    /// 滚轮：不加 Ctrl 只沿所在轴滚动，Ctrl+滚轮才缩放。
    #[test]
    fn wheel_scrolls_the_axis_and_ctrl_wheel_zooms() {
        let mut bench = Bench::new();
        let ruler = bench.ruler_rect();
        let pointer = egui::pos2(ruler.left() + ruler.width() * 0.6, ruler.center().y);
        bench.move_to(pointer);

        // 先给横向滚动留出空间。
        bench.app.view.scroll_x = 120.0;
        bench.frame(Vec::new());
        let old_width = bench.app.view.bar_w;
        let old_scroll = bench.app.view.scroll_x;
        assert!(old_scroll > 0.0);

        bench.wheel(vec2(0.0, 160.0), Modifiers::default());
        assert_eq!(bench.app.view.bar_w, old_width, "普通滚轮不再缩放时间轴");
        assert!(
            bench.app.view.scroll_x < old_scroll,
            "标尺上往上滚 = 往时间轴开头滚：{old_scroll} → {}",
            bench.app.view.scroll_x
        );

        let before_zoom = bench.app.view.bar_w;
        bench.wheel(
            vec2(0.0, 160.0),
            Modifiers {
                command: true,
                ctrl: true,
                ..Default::default()
            },
        );
        assert!(
            bench.app.view.bar_w > before_zoom,
            "Ctrl+滚轮才放大时间轴：{before_zoom} → {}",
            bench.app.view.bar_w
        );

        // 中键拖动仍然平移。
        let from = egui::pos2(ruler.left() + 500.0, ruler.bottom() + 20.0);
        let before = bench.app.view.scroll_x;
        bench.press_button(from, egui::PointerButton::Middle);
        bench.drag_to(from - vec2(160.0, 0.0));
        bench.release_button(from - vec2(160.0, 0.0), egui::PointerButton::Middle);
        assert!(bench.app.view.scroll_x > before, "中键左拖应该向右滚动内容");
    }

    /// 卷帘的两条轴：时间轴上普通滚轮横向滚动、Ctrl 横向缩放；
    /// 键列上普通滚轮翻音域、Ctrl 纵向缩放。
    #[test]
    fn editor_wheel_scrolls_the_axis_and_ctrl_wheel_zooms() {
        let mut bench = Bench::new();
        // 放大到内容比视口宽，横向滚动才有意义。
        bench.app.view.editor_zoom_x = 100.0;
        bench.app.view.editor_scroll_x = 120.0;
        bench.frame(Vec::new());
        let (timeline, keys) = bench.editor_axes();
        let on_timeline = egui::pos2(timeline.center().x, timeline.center().y);
        let on_keys = egui::pos2(keys.center().x, keys.center().y);

        bench.move_to(on_timeline);
        let old_zoom = bench.app.view.editor_zoom_x;
        let old_scroll = bench.app.view.editor_scroll_x;
        assert!(old_scroll > 0.0);
        bench.wheel(vec2(0.0, 160.0), Modifiers::default());
        assert_eq!(
            bench.app.view.editor_zoom_x, old_zoom,
            "普通滚轮不缩放时间轴"
        );
        assert!(
            bench.app.view.editor_scroll_x < old_scroll,
            "时间轴上往上滚 = 往片段开头滚：{old_scroll} → {}",
            bench.app.view.editor_scroll_x
        );

        let before_zoom = bench.app.view.editor_zoom_x;
        // 让上一把普通滚轮的平滑量走完，再测 Ctrl+滚轮，别把两笔混在一起。
        for _ in 0..8 {
            bench.frame(Vec::new());
        }
        bench.wheel(
            vec2(0.0, 160.0),
            Modifiers {
                command: true,
                ctrl: true,
                ..Default::default()
            },
        );
        assert!(
            bench.app.view.editor_zoom_x > before_zoom,
            "Ctrl+滚轮放大时间轴：{before_zoom} → {}",
            bench.app.view.editor_zoom_x
        );

        bench.move_to(on_keys);
        let old_pitch = bench.app.view.editor_pitch_offset;
        let old_zoom_y = bench.app.view.editor_zoom_y;
        bench.wheel(vec2(0.0, -120.0), Modifiers::default());
        assert_ne!(
            bench.app.view.editor_pitch_offset, old_pitch,
            "键列上普通滚轮应该翻音域"
        );
        assert_eq!(
            bench.app.view.editor_zoom_y, old_zoom_y,
            "普通滚轮不缩放音高轴"
        );

        let before_zoom_y = bench.app.view.editor_zoom_y;
        bench.wheel(
            vec2(0.0, 160.0),
            Modifiers {
                command: true,
                ctrl: true,
                ..Default::default()
            },
        );
        assert!(
            (bench.app.view.editor_zoom_y - before_zoom_y).abs() > 0.01,
            "Ctrl+滚轮缩放音高轴：{before_zoom_y} → {}",
            bench.app.view.editor_zoom_y
        );
    }

    /// 演示工程里所有片段引用。
    fn all_clip_refs(bench: &Bench) -> Vec<motiflow_core::project::ClipRef> {
        bench
            .project()
            .tracks
            .iter()
            .flat_map(|track| {
                track
                    .clips
                    .iter()
                    .map(|clip| motiflow_core::project::ClipRef {
                        track: track.id,
                        clip: clip.id,
                    })
            })
            .collect()
    }

    /// Shift+拖轨道空白，把矩形从 `from` 拉到 `to` 再松手。
    fn shift_drag_lane(bench: &mut Bench, from: egui::Pos2, to: egui::Pos2) {
        let shift = egui::Modifiers::SHIFT;
        bench.move_to(from);
        bench.pointer = from;
        bench.frame_with(
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: shift,
            }],
            shift,
        );
        for step in 1..=8 {
            let t = step as f32 / 8.0;
            let pos = from + (to - from) * t;
            bench.pointer = pos;
            bench.frame_with(vec![egui::Event::PointerMoved(pos)], shift);
        }
        bench.pointer = to;
        bench.frame_with(
            vec![egui::Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: shift,
            }],
            shift,
        );
    }

    /// 框选整片轨道区（覆盖所有可见片段）。
    fn marquee_all_clips(bench: &mut Bench) -> Vec<motiflow_core::project::ClipRef> {
        let refs = all_clip_refs(bench);
        let rects: Vec<egui::Rect> = refs.iter().map(|at| bench.clip_rect(*at)).collect();
        let top = rects.iter().map(|r| r.top()).fold(f32::INFINITY, f32::min);
        let bottom = rects
            .iter()
            .map(|r| r.bottom())
            .fold(f32::NEG_INFINITY, f32::max);
        let ruler = bench.ruler_rect();
        shift_drag_lane(
            bench,
            egui::pos2(ruler.right() - 4.0, top - 2.0),
            egui::pos2(ruler.left() + 4.0, bottom + 2.0),
        );
        refs
    }

    /// 框选换主片段时必须清掉音符选择：否则 Delete 会被卷帘截走，
    /// 删的是旧片段里的音符（review #3）。
    #[test]
    fn marquee_clears_note_selection_so_delete_removes_clips() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        bench.app.view.editor_open = true;
        bench.app.select_note(0);
        assert!(
            bench.app.note_selected_in_editor(),
            "先造出「卷帘里有选中音符」的状态"
        );

        marquee_all_clips(&mut bench);
        assert!(
            bench.app.selected_note_indices().is_empty(),
            "框选片段之后音符选择该清空"
        );

        let selected = bench.app.selected_clip_refs();
        assert!(selected.len() >= 2, "框选该选中片段");
        bench.key(egui::Key::Delete, egui::Modifiers::default());
        for at in selected {
            assert!(
                bench.project().clip(at).is_none(),
                "Delete 该删片段，不是音符"
            );
        }
    }

    /// 框选缩小后，之前碰到、现在在框外的片段必须取消选中（review #7）。
    #[test]
    fn shrinking_the_marquee_drops_clips_outside_it() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let refs = all_clip_refs(&bench);
        let rects: Vec<egui::Rect> = refs.iter().map(|at| bench.clip_rect(*at)).collect();
        let top = rects.iter().map(|r| r.top()).fold(f32::INFINITY, f32::min);
        let bottom = rects
            .iter()
            .map(|r| r.bottom())
            .fold(f32::NEG_INFINITY, f32::max);
        let ruler = bench.ruler_rect();
        let shift = egui::Modifiers::SHIFT;
        let from = egui::pos2(ruler.right() - 4.0, top - 2.0);
        bench.move_to(from);
        bench.pointer = from;
        bench.frame_with(
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: shift,
            }],
            shift,
        );
        // 先扩到最左：全部选中。
        let wide = egui::pos2(ruler.left() + 4.0, bottom + 2.0);
        bench.pointer = wide;
        bench.frame_with(vec![egui::Event::PointerMoved(wide)], shift);
        assert!(
            !bench.app.selected_clip_refs().is_empty(),
            "扩到最左应先选中片段"
        );
        // 起点固定在右边，缩小 = 把左边缘往右收：
        // 收到「右沿最靠左」那块片段的右边，它必须从选区里掉出去
        // （长片段可能一直顶到可视区右沿，不能拿它当缩小目标）。
        let shortest = refs
            .iter()
            .zip(&rects)
            .min_by(|a, b| a.1.right().total_cmp(&b.1.right()))
            .expect("至少一块片段");
        let narrow = egui::pos2(shortest.1.right() + 2.0, bottom + 2.0);
        bench.pointer = narrow;
        bench.frame_with(vec![egui::Event::PointerMoved(narrow)], shift);
        bench.frame_with(
            vec![egui::Event::PointerButton {
                pos: narrow,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: shift,
            }],
            shift,
        );
        let selected = bench.app.selected_clip_refs();
        assert!(
            !selected.contains(shortest.0),
            "缩框之后这块已经在框外，不该还选中：{selected:?}"
        );
        assert!(
            selected.len() < refs.len(),
            "缩框应该真的少选几块（原来 {} 块）",
            refs.len()
        );
    }

    /// 换工程必须清掉旧的片段多选：新工程可能复用同一批 TrackId/ClipId（review #4）。
    #[test]
    fn replacing_the_project_clears_the_clip_selection() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let a = bench.project().clip_ref(0, 0).expect("Drums 有片段");
        let b = bench.project().clip_ref(1, 0).expect("Bass 有片段");
        bench.press(bench.clip_rect(a).center());
        bench.release(bench.clip_rect(a).center());
        bench.click_with(bench.clip_rect(b).center(), egui::Modifiers::COMMAND);
        assert_eq!(bench.app.selected_clip_refs().len(), 2);

        bench.app.replace_project(None);

        assert!(
            bench.app.view.clip_selection.is_empty(),
            "换工程后旧选区不该留下"
        );
        assert!(bench.app.view.clip_marquee.is_none());
        assert!(bench.app.view.clip_marquee_base.is_empty());
    }

    /// 新轨自动配色：前几条不重复；属性面板色块能改色且可撤销。
    #[test]
    fn new_tracks_get_distinct_colors_and_can_be_recolored() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let existing: Vec<u32> = bench.project().tracks.iter().map(|t| t.color).collect();

        bench.app.add_track();
        bench.app.add_track();
        bench.frame(Vec::new());
        let added: Vec<u32> = bench.project().tracks[existing.len()..]
            .iter()
            .map(|t| t.color)
            .collect();
        assert_eq!(added.len(), 2);
        assert_ne!(added[0], added[1], "两条新轨不该同色");
        for color in &added {
            assert!(
                !existing.contains(color),
                "新轨颜色 {color:#x} 和已有轨道撞了：{existing:?}"
            );
        }

        // add_track 选中最后一条；点属性面板的色块改色。
        let track_id = bench.project().tracks.last().unwrap().id;
        let current = bench.project().tracks.last().unwrap().color;
        let target = crate::data::color_u32(crate::theme::PINK);
        assert_ne!(current, target);
        let swatch = bench.color_swatch(current);
        bench.press(swatch.center());
        bench.release(swatch.center());
        bench.frame(Vec::new());
        let candidate = bench.color_swatch(target);
        bench.press(candidate.center());
        bench.release(candidate.center());
        assert_eq!(
            bench.project().track(track_id).unwrap().color,
            target,
            "点调色板该改轨道颜色"
        );

        bench.key(egui::Key::Z, egui::Modifiers::COMMAND);
        assert_eq!(
            bench.project().track(track_id).unwrap().color,
            current,
            "改色要能撤销"
        );
    }

    /// 调色板是 4×4、20px 方块、6px 间距；标题和格子之间留 7px。
    #[test]
    fn the_color_popup_is_a_tidy_4x4_grid() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let current = bench.project().tracks[0].color;
        let swatch = bench.color_swatch(current);
        bench.press(swatch.center());
        bench.release(swatch.center());
        bench.frame(Vec::new());

        // 属性面板自己的色块也记了一条；调色板是另外 16 条。
        let all = probe::color_swatches();
        let mut palette: Vec<egui::Rect> = all
            .iter()
            .filter(|(_, rect)| {
                (rect.width() - 20.0).abs() < 0.1 && (rect.height() - 20.0).abs() < 0.1
            })
            .map(|(_, rect)| *rect)
            .collect();
        palette.sort_by(|a, b| {
            a.top()
                .total_cmp(&b.top())
                .then_with(|| a.left().total_cmp(&b.left()))
        });
        assert_eq!(palette.len(), 16, "调色板该有 16 个候选色");
        for cell in &palette {
            assert!((cell.width() - 20.0).abs() < 0.1, "色块该是 20×20");
            assert!((cell.height() - 20.0).abs() < 0.1);
        }
        let first_left = palette[0].left();
        let first_top = palette[0].top();
        for (index, cell) in palette.iter().enumerate() {
            let col = index % 4;
            let row = index / 4;
            let expect_x = first_left + col as f32 * 26.0;
            let expect_y = first_top + row as f32 * 26.0;
            assert!(
                (cell.left() - expect_x).abs() < 0.1 && (cell.top() - expect_y).abs() < 0.1,
                "第 {index} 个色块位置不对：{cell:?}，期望 ({expect_x}, {expect_y})"
            );
        }
        let texts = texts_in_frame(&bench.frame_capture());
        let title = texts
            .iter()
            .find(|(text, _)| text == "轨道颜色")
            .map(|(_, rect)| *rect)
            .expect("调色板该有「轨道颜色」标题");
        assert!(
            title.bottom() <= first_top - 3.0,
            "标题和色块之间该留出空隙：title={title:?} grid_top={first_top}"
        );
    }

    /// 编辑菜单的「删除选中的片段」和 Delete 键走同一条批量删除（review #8）。
    #[test]
    fn the_edit_menu_deletes_all_selected_clips() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let a = bench.project().clip_ref(0, 0).expect("Drums 有片段");
        let b = bench.project().clip_ref(1, 0).expect("Bass 有片段");
        bench.press(bench.clip_rect(a).center());
        bench.release(bench.clip_rect(a).center());
        bench.click_with(bench.clip_rect(b).center(), egui::Modifiers::COMMAND);
        assert_eq!(bench.app.selected_clip_refs().len(), 2);

        let texts = visible_texts(&bench.frame_capture());
        let edit = texts
            .iter()
            .find(|(text, _)| text == "编辑")
            .map(|(_, rect)| *rect)
            .expect("菜单栏该有「编辑」");
        bench.press(edit.center());
        bench.release(edit.center());
        bench.frame(Vec::new());

        let texts = texts_in_frame(&bench.frame_capture());
        let delete = texts
            .iter()
            .find(|(text, _)| text == "删除选中的片段")
            .map(|(_, rect)| *rect)
            .expect("多选时编辑菜单该显示「删除选中的片段」");
        bench.press(delete.center());
        bench.release(delete.center());

        assert!(bench.project().clip(a).is_none(), "Drums 片段该被删掉");
        assert!(bench.project().clip(b).is_none(), "Bass 片段该被删掉");
    }

    /// 框选最后落在空白处（一个片段都没碰到）：选区必须是空的，
    /// 不能回退成旧的主片段，Delete 也不该删框外的片段（review #7 补充）。
    #[test]
    fn an_empty_marquee_selects_nothing_and_delete_keeps_clips() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let before = all_clip_refs(&bench);
        let rects: Vec<egui::Rect> = before.iter().map(|at| bench.clip_rect(*at)).collect();
        let top = rects.iter().map(|r| r.top()).fold(f32::INFINITY, f32::min);
        let bottom = rects
            .iter()
            .map(|r| r.bottom())
            .fold(f32::NEG_INFINITY, f32::max);
        let ruler = bench.ruler_rect();
        let shift = egui::Modifiers::SHIFT;
        let start = egui::pos2(ruler.right() - 4.0, top - 2.0);
        bench.move_to(start);
        bench.pointer = start;
        bench.frame_with(
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: shift,
            }],
            shift,
        );
        // 先扩到覆盖全部片段。
        let wide = egui::pos2(ruler.left() + 4.0, bottom + 2.0);
        bench.pointer = wide;
        bench.frame_with(vec![egui::Event::PointerMoved(wide)], shift);
        assert!(!bench.app.selected_clip_refs().is_empty());
        // 再缩回起点：最终矩形为空。
        bench.pointer = start;
        bench.frame_with(vec![egui::Event::PointerMoved(start)], shift);
        bench.frame_with(
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: shift,
            }],
            shift,
        );

        assert!(
            bench.app.selected_clip_refs().is_empty(),
            "空框选之后选区必须为空，不能回退到主片段"
        );
        assert!(
            bench.app.view.status_hint.contains("没有碰到"),
            "状态栏该说没框到：{}",
            bench.app.view.status_hint
        );
        bench.key(egui::Key::Delete, egui::Modifiers::default());
        assert_eq!(
            all_clip_refs(&bench).len(),
            before.len(),
            "空框选之后按 Delete 不该删任何片段"
        );
    }

    /// 设置里的「扫描」只登记，不换选中轨的音源（review #5）。
    #[test]
    fn scanning_the_sfz_dir_does_not_replace_the_track_instrument() {
        let dir = std::env::temp_dir().join(format!(
            "motiflow-scan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("scan_test.sfz"),
            "<region>sample=*silence</region>",
        )
        .unwrap();

        let mut bench = Bench::new();
        let before = bench.project().tracks[0].instrument.clone();
        let added = bench.app.scan_instrument_dir(&dir);
        assert_eq!(added, 1, "目录里有一个新 .sfz");
        assert_eq!(
            bench.project().tracks[0].instrument,
            before,
            "扫描不能换掉选中轨的音源"
        );
        assert!(
            bench
                .app
                .state
                .instruments
                .entries
                .iter()
                .any(|entry| entry.path.ends_with("scan_test.sfz")),
            "扫描要把它登记进库"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Ctrl+点击加选片段，Delete 一次删掉整组（一层撤销）。
    #[test]
    fn ctrl_click_selects_several_clips_and_delete_removes_them() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let a = bench.project().clip_ref(0, 0).expect("Drums 有片段");
        let b = bench.project().clip_ref(1, 0).expect("Bass 有片段");
        let ra = bench.clip_rect(a);
        let rb = bench.clip_rect(b);

        bench.press(ra.center());
        bench.release(ra.center());
        bench.click_with(rb.center(), egui::Modifiers::COMMAND);
        assert_eq!(
            bench.app.selected_clip_refs().len(),
            2,
            "Ctrl+点击之后两块都该选中"
        );

        bench.key(egui::Key::Delete, egui::Modifiers::default());
        assert!(bench.project().clip(a).is_none(), "Drums 片段该被删掉");
        assert!(bench.project().clip(b).is_none(), "Bass 片段该被删掉");
    }

    /// Shift+拖轨道空白 = 框选：矩形碰到的片段全选中，Delete 删整组。
    #[test]
    fn shift_dragging_the_lane_marquee_selects_clips() {
        let mut bench = Bench::new();
        bench.frame(Vec::new());
        let refs: Vec<motiflow_core::project::ClipRef> = bench
            .project()
            .tracks
            .iter()
            .flat_map(|track| {
                track
                    .clips
                    .iter()
                    .map(|clip| motiflow_core::project::ClipRef {
                        track: track.id,
                        clip: clip.id,
                    })
            })
            .collect();
        assert!(refs.len() >= 2, "演示工程该有多块片段");
        let rects: Vec<egui::Rect> = refs.iter().map(|at| bench.clip_rect(*at)).collect();
        let top = rects.iter().map(|r| r.top()).fold(f32::INFINITY, f32::min);
        let bottom = rects
            .iter()
            .map(|r| r.bottom())
            .fold(f32::NEG_INFINITY, f32::max);
        let ruler = bench.ruler_rect();
        // 从工程右侧空白往左上拖，整条覆盖所有轨道。
        let from = egui::pos2(ruler.right() - 4.0, top - 2.0);
        let to = egui::pos2(ruler.left() + 4.0, bottom + 2.0);
        bench.drag_with(from, to, 10, egui::Modifiers::SHIFT);

        let selected = bench.app.selected_clip_refs();
        assert!(
            selected.len() >= 2,
            "框选该选中多块片段，实际 {}",
            selected.len()
        );
        assert!(
            bench.app.view.status_hint.contains("框选"),
            "状态栏该报告框选结果：{}",
            bench.app.view.status_hint
        );

        let selected_count = selected.len();
        bench.key(egui::Key::Delete, egui::Modifiers::default());
        for at in selected {
            assert!(bench.project().clip(at).is_none(), "框选中的片段都该被删掉");
        }
        assert_eq!(
            bench
                .project()
                .tracks
                .iter()
                .map(|t| t.clips.len())
                .sum::<usize>(),
            refs.len() - selected_count
        );
    }

    /// 属性面板音色行的菜单里要有「在资源管理器中显示」（打开目录）。
    #[test]
    fn the_instrument_menu_can_reveal_the_file() {
        let mut bench = Bench::new();
        bench.app.set_selected_track(2);
        bench.app.assign_instrument(
            2,
            motiflow_core::project::Instrument::Sfizz {
                sfz_path: "C:/sfz/warm_pad.sfz".into(),
            },
        );
        bench.frame(Vec::new());
        let slot = bench.app.view.instrument_slot.expect("属性面板的音色行");
        bench.press(slot.center());
        bench.release(slot.center());
        let texts = texts_in_frame(&bench.frame_capture());
        assert!(
            texts.iter().any(|(text, _)| text == "在资源管理器中显示"),
            "音色菜单里该有「在资源管理器中显示」：{texts:?}"
        );
    }

    /// 中键点一下不该把主键的拖动掐断。
    ///
    /// 历史复核 复核留下的最后一条低优先项：egui 的 `interaction.rs` 在**任何**
    /// 按键的 `Released` 上都会清掉 `dragged`，中键点一下之后 `dragged_by(Primary)`
    /// 变 false，可人手还按着主键——推子会停在那一刻，不再跟手。
    #[test]
    fn a_middle_click_does_not_stop_a_primary_drag() {
        let mut bench = Bench::new();
        bench.app.set_selected_track(2);
        bench.frame(Vec::new());
        let row = bench.inspector_row("volume");
        let at = |t: f32| egui::pos2(row.left() + row.width() * t, row.center().y);

        bench.press(at(0.2));
        bench.drag_to(at(0.5));
        let after_drag = bench.project().tracks[2].volume;
        assert!(
            (after_drag - 0.5).abs() < 0.1,
            "主键拖动时推子要跟手：{after_drag}"
        );

        // 中键按一下再松：egui 会在这里把 `dragged` 清掉。
        bench.press_button(at(0.5), egui::PointerButton::Middle);
        bench.release_button(at(0.5), egui::PointerButton::Middle);

        bench.drag_to(at(0.9));
        let after_middle = bench.project().tracks[2].volume;
        assert!(
            after_middle > after_drag + 0.2,
            "中键点一下之后主键还按着，推子得继续跟手：{after_drag} → {after_middle}"
        );
        bench.release(at(0.9));
        assert_eq!(
            bench.app.state.session.undo_depth(),
            1,
            "整段拖动只占一层撤销"
        );
    }

    /// 设置面板的主输出推子：中键点一下之后主键还按着，音量得继续跟手。
    ///
    /// 这是 历史复核 第二轮的 2.5：上一轮只修了检查器音量和轨头推子，
    /// 走 `widgets::slider` 的那几个（设置面板、状态栏、卷帘力度/缩放）仍存在同类问题。
    /// 现在手势归属记在滑杆自己身上，所有调用点共用。
    #[test]
    fn a_middle_click_does_not_stop_the_settings_fader() {
        let mut bench = Bench::new();
        bench.app.view.settings_open = true;
        bench.frame(Vec::new());
        bench.frame(Vec::new());
        let fader = probe::settings_rect("master").expect("设置面板这一帧没画出来");
        let at = |t: f32| egui::pos2(fader.left() + fader.width() * t, fader.center().y);

        bench.press(at(0.2));
        bench.drag_to(at(0.5));
        let after_drag = bench.app.state.settings.master_gain();
        assert!(
            (after_drag - 1.0).abs() < 0.2,
            "主输出推子要跟手（0..2 的中点该是 1.0）：{after_drag}"
        );

        bench.press_button(at(0.5), egui::PointerButton::Middle);
        bench.release_button(at(0.5), egui::PointerButton::Middle);

        bench.drag_to(at(0.9));
        let after_middle = bench.app.state.settings.master_gain();
        assert!(
            after_middle > after_drag + 0.3,
            "中键点一下之后设置面板的推子也得继续跟手：{after_drag} → {after_middle}"
        );
        bench.release(at(0.9));
    }

    /// 轨头推子存在同类问题：中键点一下之后主键还按着，音量要继续跟手。
    ///
    /// 轨头这边还多一道坎——`press_origin` 会被 egui 一起清掉，
    /// 「按在推子上还是名称行上」的判断也得跟着有兜底。
    #[test]
    fn a_middle_click_does_not_stop_the_track_fader() {
        let mut bench = Bench::new();
        let drums = bench.project().tracks[0].id;
        let bar = bench.track_fader(drums);
        let at = |t: f32| egui::pos2(bar.left() + bar.width() * t, bar.center().y);

        bench.press(at(0.2));
        bench.drag_to(at(0.5));
        let after_drag = bench.project().tracks[0].volume;
        assert!(
            (after_drag - 0.5).abs() < 0.1,
            "轨头推子要跟手：{after_drag}"
        );

        bench.press_button(at(0.5), egui::PointerButton::Middle);
        bench.release_button(at(0.5), egui::PointerButton::Middle);

        bench.drag_to(at(0.9));
        let after_middle = bench.project().tracks[0].volume;
        assert!(
            after_middle > after_drag + 0.2,
            "中键点一下之后轨头推子也得继续跟手：{after_drag} → {after_middle}"
        );
        bench.release(at(0.9));
    }

    /// Esc 取消推子拖动：回到按下之前，不留撤销层；指针再动也不该把值改回去。
    /// 后半句靠的是「写工程必须凭手势事务句柄」（`write_project`），Esc 已经把事务
    /// 关掉了——这条测试把它钉住：以后谁把这层门拆了，这里会红。
    #[test]
    fn escape_stops_a_slider_from_writing_again() {
        let mut bench = Bench::new();
        bench.app.set_selected_track(2);
        bench.frame(Vec::new());
        let before = bench.project().tracks[2].volume;
        let row = bench.inspector_row("volume");
        let at = |t: f32| egui::pos2(row.left() + row.width() * t, row.center().y);

        bench.press(at(0.2));
        bench.drag_to(at(0.6));
        assert!(
            (bench.project().tracks[2].volume - before).abs() > 0.01,
            "先得真的拖动了"
        );

        bench.key(egui::Key::Escape, Modifiers::default());
        assert!(
            (bench.project().tracks[2].volume - before).abs() < 1e-6,
            "Esc 要退回按下之前"
        );

        bench.drag_to(at(0.9));
        assert!(
            (bench.project().tracks[2].volume - before).abs() < 1e-6,
            "Esc 之后指针再动也不该接着写"
        );
        bench.release(at(0.9));
        assert_eq!(
            bench.app.state.session.undo_depth(),
            0,
            "取消不该留下撤销层"
        );
    }

    /// 高亮必须**最后**画：被后铺的底色盖住，实机就是「拖了没反应」。
    ///
    /// 这条是补上一个真 bug 的：轨头和音源行的拖动高亮原来都画在底色**之前**，
    /// 图元里确实有那圈 ACCENT，于是「查有没有画」的测试全绿，人眼却什么都看不到。
    fn assert_highlight_on_top(
        shapes: &[egui::epaint::ClippedShape],
        area: egui::Rect,
        what: &str,
    ) {
        let strokes = accent_strokes_over(shapes, area);
        assert!(!strokes.is_empty(), "{what}上根本没有 ACCENT 描边");
        let rects = rects_in_paint_order(shapes);
        let stroke_at = strokes[0];
        let buried = rects[stroke_at + 1..]
            .iter()
            .filter(|r| r.fill.a() > 128 && r.rect.contains_rect(area))
            .count();
        assert_eq!(
            buried, 0,
            "{what}的高亮画完又被 {buried} 层不透明底色盖住了（实机上就是「拖了没反应」）"
        );
    }

    /// 浏览器每行左侧的乐器图标：Pad 挂 🎛，钢琴挂 🎹。
    ///
    /// 只验「画了字」不够：类别认错（把 pad 画成钢琴）对用户是误导。
    #[test]
    fn browser_rows_show_the_matching_instrument_icon() {
        let mut bench = Bench::new();
        bench.app.state.instruments.entries = vec![
            motiflow_workspace::storage::Entry {
                name: "warm_pad".to_owned(),
                path: "C:/sfz/warm_pad.sfz".into(),
                gain_db: 0.0,
            },
            motiflow_workspace::storage::Entry {
                name: "Headroom Piano".to_owned(),
                path: "C:/pianos/headroom/Headroom Piano.sfz".into(),
                gain_db: 0.0,
            },
        ];
        let shapes = bench.frame_capture();
        for (row, expected) in [(0usize, "🎛"), (1, "🎹")] {
            let icon = probe::browser_icon(row).expect("浏览器每一行都该画出图标区");
            let texts: Vec<String> = texts_in_frame(&shapes)
                .into_iter()
                .filter(|(_, rect)| icon.intersects(*rect))
                .map(|(text, _)| text)
                .collect();
            assert!(
                texts.iter().any(|text| text == expected),
                "第 {row} 行的图标该是 {expected}，实际画出来的是 {texts:?}"
            );
        }
    }

    /// 这一帧里压在 `area` 上的 ACCENT 描边，按绘制顺序给下标。
    fn accent_strokes_over(shapes: &[egui::epaint::ClippedShape], area: egui::Rect) -> Vec<usize> {
        rects_in_paint_order(shapes)
            .iter()
            .enumerate()
            .filter(|(_, r)| r.rect.contains_rect(area) && r.stroke.color == crate::theme::ACCENT)
            .map(|(index, _)| index)
            .collect()
    }

    /// 把一帧的图元按**绘制顺序**摊平成一串矩形（后画的后出现）。
    fn rects_in_paint_order(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::epaint::RectShape> {
        fn visit(shape: &egui::Shape, out: &mut Vec<egui::epaint::RectShape>) {
            match shape {
                egui::Shape::Rect(rect) => out.push(rect.clone()),
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        visit(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            visit(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn audio_insert_mode_adds_on_the_first_primary_press() {
        let mut bench = Bench::new();
        bench.app.add_audio_track();
        bench.frame(Vec::new());
        let index = bench.app.project().tracks.len() - 1;
        let head = bench.app.view.track_heads[index];
        let point = egui::pos2(head.right() + 180.0, head.center().y);
        let desired = crate::data::bars_to_ticks(
            bench.project(),
            (point.x - head.right() + bench.app.view.scroll_x) / bench.app.view.bar_w,
        );
        let expected = crate::data::snap_tick(desired, bench.app.edit_snap_grid());

        let add_rect = bench.toolbar_rect("add_clip");
        assert!(add_rect.left() >= bench.toolbar_rect("redo").right());
        assert!(add_rect.right() <= bench.toolbar_rect("magnet").left());
        bench.click_with(add_rect.center(), Modifiers::default());
        assert!(bench.app.view.clip_insert_mode);
        bench.press(point);

        let track = &bench.app.project().tracks[index];
        assert_eq!(
            track.clips.len(),
            1,
            "添加模式下第一次主键按下就必须建立片段"
        );
        assert!(track.clips[0].audio.as_ref().unwrap().is_empty());
        assert!(track.clips[0].name.is_empty(), "空白区域不该挂名称");
        assert_eq!(track.clips[0].start, expected, "必须落在鼠标位置");
        assert!(track.clips[0].length > Tick::ZERO);
        assert!(bench.app.view.status_hint.contains("已添加空白音频片段"));
        bench.release(point);
        assert_eq!(bench.app.project().tracks[index].clips.len(), 1);

        bench.key(egui::Key::Escape, Modifiers::default());
        assert!(!bench.app.view.clip_insert_mode, "Esc 必须退出添加模式");
    }

    #[test]
    fn clip_insert_mode_adds_an_empty_midi_clip_on_a_midi_track() {
        let mut bench = Bench::new();
        bench.app.add_track();
        bench.frame(Vec::new());
        let index = bench.app.project().tracks.len() - 1;
        assert!(!bench.app.project().tracks[index].is_audio());
        let head = bench.app.view.track_heads[index];
        let point = egui::pos2(head.right() + 220.0, head.center().y);
        let desired = crate::data::bars_to_ticks(
            bench.project(),
            (point.x - head.right() + bench.app.view.scroll_x) / bench.app.view.bar_w,
        );
        let expected = crate::data::snap_tick(desired, bench.app.edit_snap_grid());

        let add = bench.toolbar_rect("add_clip").center();
        bench.click_with(add, Modifiers::default());
        bench.click_with(point, Modifiers::default());

        let track = &bench.app.project().tracks[index];
        assert_eq!(track.clips.len(), 1, "MIDI 轨必须也能单击添加片段");
        let clip = &track.clips[0];
        assert!(!clip.is_audio());
        assert!(clip.notes.is_empty());
        assert!(clip.performance.is_empty());
        assert!(clip.name.is_empty());
        assert_eq!(clip.start, expected);
        assert!(clip.length > Tick::ZERO);
        assert!(bench.app.view.status_hint.contains("已添加空白 MIDI 片段"));
    }

    /// 双击空白轨道 = 加一个空白片段（音频轨也一样，和「+」同一个落点规则）。
    /// 单击只取消选中；右键什么都不建；两者都不动播放头。
    #[test]
    fn double_click_on_an_empty_lane_adds_a_clip() {
        let mut bench = Bench::new();
        bench.app.add_audio_track();
        bench.frame(Vec::new());
        let index = bench.app.project().tracks.len() - 1;
        let head = bench.app.view.track_heads[index];
        let point = egui::pos2(head.right() + 260.0, head.center().y);

        // 定位放一处：双击建片段不能把播放头拉走。
        bench.app.seek_bars(2.0);
        bench.frame(Vec::new());

        bench.click_with(point, Modifiers::default());
        assert!(
            bench.app.project().tracks[index].clips.is_empty(),
            "单击空白只取消选中，不建片段"
        );

        bench.click_with(point, Modifiers::default());
        let track = &bench.app.project().tracks[index];
        assert_eq!(track.clips.len(), 1, "双击空白音频轨加一个空白音频片段");
        assert!(track.clips[0].is_audio());
        assert!(track.clips[0].notes.is_empty());
        assert_eq!(
            bench.app.selected_clip_refs().len(),
            1,
            "新建的片段就是选中项（Delete 要能直接删它）"
        );
        assert!(
            (bench.app.state.playhead - 2.0).abs() < 1e-4,
            "建片段不能动播放头：{}",
            bench.app.state.playhead
        );

        // 右键空白不建片段：创建只有双击和「+」两个入口。
        let before = bench.app.project().tracks[index].clips.len();
        bench.press_button(point, egui::PointerButton::Secondary);
        bench.release_button(point, egui::PointerButton::Secondary);
        assert_eq!(bench.app.project().tracks[index].clips.len(), before);
    }

    /// 双击空白 MIDI 轨：按吸附网格落一个空白 MIDI 片段。
    #[test]
    fn double_click_on_an_empty_midi_lane_adds_a_clip_at_the_grid() {
        let mut bench = Bench::new();
        bench.app.add_track();
        bench.frame(Vec::new());
        let index = bench.app.project().tracks.len() - 1;
        let head = bench.app.view.track_heads[index];
        let point = egui::pos2(head.right() + 220.0, head.center().y);
        let desired = crate::data::bars_to_ticks(
            bench.project(),
            (point.x - head.right() + bench.app.view.scroll_x) / bench.app.view.bar_w,
        );
        let expected = crate::data::snap_tick(desired, bench.app.edit_snap_grid());

        bench.click_with(point, Modifiers::default());
        assert!(bench.app.project().tracks[index].clips.is_empty());
        bench.click_with(point, Modifiers::default());

        let track = &bench.app.project().tracks[index];
        assert_eq!(track.clips.len(), 1, "双击空白 MIDI 轨加一个空白片段");
        assert!(!track.clips[0].is_audio());
        assert!(track.clips[0].notes.is_empty());
        assert_eq!(track.clips[0].start, expected, "落点按吸附网格");
    }

    /// 双击片段 = 打开卷帘，**不能**顺带在空白处加片段。
    #[test]
    fn double_clicking_a_clip_opens_the_editor_without_adding_a_clip() {
        let mut bench = Bench::new();
        bench.app.seek_bars(2.0);
        bench.frame(Vec::new());
        let at = pad_clip(&bench);
        let rect = bench.clip_rect(at);
        let clips_before: usize = bench
            .app
            .project()
            .tracks
            .iter()
            .map(|track| track.clips.len())
            .sum();

        bench.click_with(rect.center(), Modifiers::default());
        bench.click_with(rect.center(), Modifiers::default());

        let clips_after: usize = bench
            .app
            .project()
            .tracks
            .iter()
            .map(|track| track.clips.len())
            .sum();
        assert_eq!(clips_after, clips_before, "双击片段不能顺带加片段");
        assert_eq!(
            bench.app.editor_index(),
            bench.project().clip_index(at).expect("片段还在"),
            "双击应该把卷帘切到这块片段"
        );
        assert!(
            (bench.app.state.playhead - 2.0).abs() < 1e-4,
            "双击片段也不能动播放头"
        );
    }

    /// 点片段只选中，不定位播放头（定位只归标尺和卷帘时间轴）。
    #[test]
    fn clicking_a_clip_does_not_move_the_playhead() {
        let mut bench = Bench::new();
        bench.app.seek_bars(2.0);
        bench.frame(Vec::new());
        let rect = bench.clip_rect(pad_clip(&bench));
        bench.click_with(rect.center(), Modifiers::default());
        assert!(
            (bench.app.state.playhead - 2.0).abs() < 1e-4,
            "点片段不能拉播放头：{}",
            bench.app.state.playhead
        );
    }

    /// 拖动中按 Esc：回到按下之前，拖动状态清空。
    #[test]
    fn escape_cancels_a_clip_drag() {
        let mut bench = Bench::new();
        let at = pad_clip(&bench);
        let before = start_of(&bench, at);
        let rect = bench.clip_rect(at);
        let grab = rect.center();

        bench.press(grab);
        bench.drag_to(grab + vec2(30.0, 0.0));
        bench.drag_to(grab + vec2(70.0, 0.0));
        assert!(bench.app.view.clip_drag.is_some(), "这时候应该正在拖");

        bench.key(egui::Key::Escape, Modifiers::default());
        assert!(bench.app.view.clip_drag.is_none(), "Esc 之后拖动状态要清掉");
        bench.release(grab + vec2(70.0, 0.0));

        assert_eq!(start_of(&bench, at), before, "取消 = 回到按下之前");
        assert!(!bench.app.state.session.can_undo(), "取消不该留下撤销层");
    }

    /// 导出弹窗是模态的：选项不写工程、空格不穿透、Esc 关弹窗。
    #[test]
    fn export_dialog_is_modal_and_does_not_touch_the_project() {
        use motiflow_audio::WavEncoding;

        let mut bench = Bench::new();
        let tracks_before = bench.app.project().tracks.len();
        let notes_before: usize = bench
            .app
            .project()
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .map(|clip| clip.notes.len())
            .sum();

        bench.app.open_export_dialog();
        assert!(
            bench.app.view.export_dialog.is_some(),
            "文件菜单应能打开导出弹窗"
        );
        bench.app.view.export_dialog.as_mut().unwrap().encoding = WavEncoding::Float32;
        bench.app.view.export_dialog.as_mut().unwrap().tail_seconds = 0.0;
        // 新建的 Area 第一帧还没尺寸，egui 下一帧才真正画出来。
        bench.frame(Vec::new());
        let texts: Vec<String> = texts_in_frame(&bench.frame_capture())
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        // 结构抄 DAW 的单页顺序：源 → 范围（含尾音）→ 格式（含位深/采样率）。
        for expected in ["导出音频", "源", "范围", "尾音", "格式", "位深", "采样率"]
        {
            assert!(
                texts.iter().any(|text| text == expected),
                "导出弹窗应画出「{expected}」，实际：{texts:?}"
            );
        }
        assert!(
            texts.iter().any(|text| text == "导出"),
            "导出弹窗的按钮就该是「导出」，不该再弹另存为：{texts:?}"
        );
        // 文件名和目录都在面板里，和 Reaper/Cubase 一样。
        assert!(
            texts.iter().any(|text| text == "文件名" || text == "位置"),
            "导出弹窗要有文件名/位置行：{texts:?}"
        );

        assert_eq!(bench.app.project().tracks.len(), tracks_before);
        let notes: usize = bench
            .app
            .project()
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .map(|clip| clip.notes.len())
            .sum();
        assert_eq!(notes, notes_before, "改导出选项不能碰音符");
        assert!(!bench.app.is_dirty(), "导出选项不进工程，也不应弄脏工程");
        assert!(!bench.app.state.session.can_undo(), "导出选项不占撤销层");

        let playing = bench.app.state.playing;
        bench.key(egui::Key::Space, Modifiers::default());
        assert_eq!(
            bench.app.state.playing, playing,
            "弹窗打开时空格不能穿透到播放"
        );

        bench.key(egui::Key::Escape, Modifiers::default());
        assert!(bench.app.view.export_dialog.is_none(), "Esc 应关掉导出弹窗");
        assert!(bench.app.view.status_hint.contains("已取消导出设置"));
    }

    /// 导出真的在后台跑：结束后写文件、状态栏给出结果。
    #[test]
    fn export_runs_in_the_background_and_writes_a_wav() {
        let mut bench = Bench::new();
        let dir = std::env::temp_dir();
        let name = format!(
            "motiflow-ui-export-{}-{}",
            std::process::id(),
            bench.app.project().length.0
        );
        let path = dir.join(format!("{name}.wav"));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(dir.join(format!("{name}-001.wav")));

        bench.app.open_export_dialog();
        let mut dialog = bench
            .app
            .view
            .export_dialog
            .clone()
            .expect("导出弹窗应打开");
        // 收尾余量留给音频 crate 的测试；这里要精确的 19.2 秒。
        dialog.tail_seconds = 0.0;
        dialog.folder = Some(dir);
        dialog.file_name = name;
        bench.app.view.export_dialog = Some(dialog);
        bench.app.start_export_now();
        assert!(bench.app.state.export_job.is_some(), "应该起了后台导出任务");
        assert!(bench.app.view.status_hint.contains("正在导出"));
        // 状态栏要画出进度行和取消按钮，不能只写进状态字符串。
        let texts: Vec<String> = texts_in_frame(&bench.frame_capture())
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        assert!(
            texts.iter().any(|text| text.starts_with("导出")),
            "状态栏应显示导出进度：{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "取消"),
            "状态栏应有取消按钮：{texts:?}"
        );

        let deadline = Instant::now() + Duration::from_secs(60);
        while bench.app.state.export_job.is_some() && Instant::now() < deadline {
            bench.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(bench.app.state.export_job.is_none(), "导出应在超时前结束");
        assert!(
            bench.app.view.status_hint.contains("导出完成"),
            "状态栏应报告完成：{}",
            bench.app.view.status_hint
        );

        let info = motiflow_audio::wav::probe(&path).expect("导出的 WAV 应能读");
        assert_eq!(info.channels, 2);
        assert_eq!(info.sample_rate, 48_000);
        // demo 是 8 小节 100 BPM = 19.2 秒，收尾余量设成 0 后应精确等于 921600 帧。
        assert_eq!(info.frames, 921_600, "导出长度应是 19.2 秒");
        let _ = std::fs::remove_file(&path);
    }

    /// 从导出面板走完整流程导 MP3：不需要任何外部编码器。
    #[test]
    fn export_panel_writes_an_mp3_without_external_tools() {
        let mut bench = Bench::new();
        let dir = std::env::temp_dir().join(format!("motiflow-ui-mp3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        bench.app.open_export_dialog();
        let mut dialog = bench
            .app
            .view
            .export_dialog
            .clone()
            .expect("导出弹窗应打开");
        dialog.tail_seconds = 0.0;
        dialog.format = motiflow_workspace::export_job::AudioFormat::Mp3;
        dialog.folder = Some(dir.clone());
        dialog.file_name = "mix".to_owned();
        bench.app.view.export_dialog = Some(dialog);

        bench.app.start_export_now();
        assert!(bench.app.state.export_job.is_some(), "应该起了后台导出");
        let deadline = Instant::now() + Duration::from_secs(60);
        while bench.app.state.export_job.is_some() && Instant::now() < deadline {
            bench.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(bench.app.state.export_job.is_none(), "导出应在超时前结束");
        assert!(
            bench.app.view.status_hint.contains("导出完成")
                && bench.app.view.status_hint.contains("MP3"),
            "状态栏应报告 MP3 导出：{}",
            bench.app.view.status_hint
        );
        let path = dir.join("mix.mp3");
        let bytes = std::fs::read(&path).expect("MP3 应该存在");
        assert!(bytes.len() > 10_000, "MP3 太小：{}", bytes.len());
        // 320 kbps × 19.2 秒 ≈ 768 KB；给编码器留点余量。
        let expected = 19.2 * 320_000.0 / 8.0;
        let diff = (bytes.len() as f64 - expected).abs();
        assert!(
            diff < expected * 0.1,
            "MP3 大小偏离 320k CBR：{} vs {expected:.0}",
            bytes.len()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 面板里的「更改…」只换目录；取消选择不丢已有选项、不启动任务。
    #[test]
    fn changing_the_folder_keeps_the_options_and_never_starts_a_job() {
        let mut bench = Bench::new();
        bench.app.open_export_dialog();
        let before = bench
            .app
            .view
            .export_dialog
            .clone()
            .expect("导出弹窗应打开");

        bench.app.choose_export_folder_with(|| None);
        assert_eq!(
            bench.app.view.export_dialog.as_ref(),
            Some(&before),
            "取消选目录不该改选项"
        );

        let dir = std::env::temp_dir().join(format!("motiflow-folder-{}", std::process::id()));
        bench.app.choose_export_folder_with(|| Some(dir.clone()));
        assert_eq!(
            bench
                .app
                .view
                .export_dialog
                .as_ref()
                .and_then(|d| d.folder.as_ref()),
            Some(&dir),
            "选完目录要写回弹窗"
        );
        assert!(bench.app.state.export_job.is_none(), "换目录不能起导出");
    }

    /// 目标已存在：先弹覆盖确认，不直接开跑；取消回到面板。
    #[test]
    fn export_target_asks_before_overwriting() {
        let mut bench = Bench::new();
        let dir = std::env::temp_dir().join(format!("motiflow-overwrite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mix.wav");
        std::fs::write(&path, b"old").unwrap();

        bench.app.open_export_dialog();
        let mut dialog = bench
            .app
            .view
            .export_dialog
            .clone()
            .expect("导出弹窗应打开");
        dialog.tail_seconds = 0.0;
        dialog.folder = Some(dir.clone());
        dialog.file_name = "mix".to_owned();
        bench.app.view.export_dialog = Some(dialog);

        // 目标存在：先问，不启动任务。
        bench.app.start_export_now();
        assert!(
            bench.app.state.export_job.is_none(),
            "存在同名文件时不能直接开跑"
        );
        assert_eq!(
            bench
                .app
                .view
                .export_confirm
                .as_ref()
                .map(|c| c.target.clone()),
            Some(path.clone())
        );

        // Esc 先关覆盖确认，回到面板；选项还在。
        bench.key(egui::Key::Escape, Modifiers::default());
        assert!(
            bench.app.view.export_confirm.is_none(),
            "Esc 应关掉覆盖确认"
        );

        // 取消按钮同样回到面板，选项还在。
        bench.app.start_export_now();
        bench.app.cancel_export_confirm();
        assert!(bench.app.view.export_confirm.is_none());
        assert_eq!(
            bench
                .app
                .view
                .export_dialog
                .as_ref()
                .map(|dialog| dialog.file_name.as_str()),
            Some("mix"),
            "取消后文件名应保留"
        );

        // 覆盖：按原路径开跑，旧文件被原子替换。
        bench.app.start_export_now();
        bench.app.confirm_export_overwrite();
        assert_eq!(
            bench
                .app
                .state
                .export_job
                .as_ref()
                .map(|job| job.path().to_path_buf()),
            Some(path.clone())
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        while bench.app.state.export_job.is_some() && Instant::now() < deadline {
            bench.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(bench.app.view.status_hint.contains("导出完成"));
        assert!(std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0) > 44);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 分轨：目录里已有 `00_Mix.wav` 也要先问，且没有「另存为」这条路。
    #[test]
    fn stems_export_asks_before_overwriting_the_folder() {
        let mut bench = Bench::new();
        let dir = std::env::temp_dir().join(format!("motiflow-stems-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("00_Mix.wav"), b"old").unwrap();

        bench.app.open_export_dialog();
        let mut dialog = bench
            .app
            .view
            .export_dialog
            .clone()
            .expect("导出弹窗应打开");
        dialog.stems = true;
        dialog.folder = Some(dir.clone());
        bench.app.view.export_dialog = Some(dialog);
        bench.app.start_export_now();
        assert!(bench.app.state.export_job.is_none());
        assert_eq!(
            bench
                .app
                .view
                .export_confirm
                .as_ref()
                .map(|c| c.target.clone()),
            Some(dir.clone())
        );

        // 分轨没有「另存为」：rename 等于按原目录开跑。
        bench.app.confirm_export_rename();
        assert_eq!(
            bench
                .app
                .state
                .export_job
                .as_ref()
                .map(|job| job.path().to_path_buf()),
            Some(dir.clone())
        );
        bench.app.cancel_export();
        // 等 worker 收尾，删掉临时目录。
        let deadline = Instant::now() + Duration::from_secs(30);
        while bench.app.state.export_job.is_some() && Instant::now() < deadline {
            bench.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 覆盖确认里选「另存为」：加 -001，原文件一个字节都不动。
    #[test]
    fn export_confirm_rename_writes_a_new_file() {
        let mut bench = Bench::new();
        let dir = std::env::temp_dir().join(format!("motiflow-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mix.wav");
        std::fs::write(&path, b"old").unwrap();

        bench.app.open_export_dialog();
        let mut dialog = bench
            .app
            .view
            .export_dialog
            .clone()
            .expect("导出弹窗应打开");
        dialog.tail_seconds = 0.0;
        dialog.folder = Some(dir.clone());
        dialog.file_name = "mix".to_owned();
        bench.app.view.export_dialog = Some(dialog);
        bench.app.start_export_now();
        bench.app.confirm_export_rename();
        assert_eq!(
            bench
                .app
                .state
                .export_job
                .as_ref()
                .map(|job| job.path().to_path_buf()),
            Some(dir.join("mix-001.wav"))
        );
        let deadline = Instant::now() + Duration::from_secs(60);
        while bench.app.state.export_job.is_some() && Instant::now() < deadline {
            bench.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"old", "原文件不能被动");
        assert!(dir.join("mix-001.wav").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 侧栏宽度拖得动：抓住分隔条往右 40px，宽度就该 +40。
    #[test]
    fn dragging_the_sidebar_divider_resizes_the_sidebar() {
        let mut bench = Bench::new();
        // 展开动画 0.18s 走完才有分隔条。
        for _ in 0..20 {
            bench.frame(Vec::new());
        }
        let divider = probe::sidebar_divider().expect("侧栏分隔条这一帧没画出来");
        assert!(
            (divider.width() - 8.0).abs() < 0.01,
            "分隔条的命中区是边界左右各 4px：{divider:?}"
        );
        let before = bench.app.view.sidebar_w;
        let grab = divider.center();
        bench.drag(grab, grab + vec2(40.0, 0.0), 8);
        let after = bench.app.view.sidebar_w;
        assert!(
            (after - (before + 40.0)).abs() < 2.0,
            "往右拖 40px，宽度该从 {before} 变成 {}，实际 {after}",
            before + 40.0
        );
    }

    /// 分隔条的命中区跨在边界上：瞄准那条 1px 边框也能抓到，
    /// 拖到底要停在 140 / 380，不能越界。
    #[test]
    fn the_sidebar_divider_grabs_on_the_border_and_clamps() {
        let mut bench = Bench::new();
        for _ in 0..20 {
            bench.frame(Vec::new());
        }
        let divider = probe::sidebar_divider().expect("侧栏分隔条这一帧没画出来");
        // 侧栏右边界那条 1px 边框就在命中区中间偏左一点。
        let border = egui::pos2(divider.left() + 3.5, divider.center().y);
        bench.drag(border, egui::pos2(border.x - 260.0, border.y), 10);
        assert!(
            (bench.app.view.sidebar_w - 140.0).abs() < 0.01,
            "往左拖到底该停在 140，实际 {}",
            bench.app.view.sidebar_w
        );

        let divider = probe::sidebar_divider().expect("侧栏分隔条这一帧没画出来");
        let grab = divider.center();
        bench.drag(grab, egui::pos2(grab.x + 600.0, grab.y), 10);
        assert!(
            (bench.app.view.sidebar_w - 380.0).abs() < 0.01,
            "往右拖到底该停在 380，实际 {}",
            bench.app.view.sidebar_w
        );
    }

    /// 右侧检查器的分隔条同理，只是方向相反（往右拖是变窄）。
    #[test]
    fn dragging_the_inspector_divider_resizes_the_inspector() {
        let mut bench = Bench::new();
        for _ in 0..20 {
            bench.frame(Vec::new());
        }
        let divider = probe::inspector_divider().expect("检查器分隔条这一帧没画出来");
        let before = bench.app.view.inspector_w;
        let grab = divider.center();
        bench.drag(grab, grab - vec2(30.0, 0.0), 8);
        assert!(
            (bench.app.view.inspector_w - (before + 30.0)).abs() < 2.0,
            "往左拖 30px，检查器该从 {before} 变成 {}，实际 {}",
            before + 30.0,
            bench.app.view.inspector_w
        );
    }

    /// 文件名里的非法字符要替换掉，不能把导出写到一个打不开的路径。
    #[test]
    fn file_names_are_sanitized() {
        assert_eq!(crate::sanitize_file_name("a/b:c*?"), "a_b_c__");
        assert_eq!(crate::sanitize_file_name("  ..  "), "未命名工程");
    }
    /// Studio One 的 Paint 创建：拖多远，新段落就多长；不会铺满工程。
    #[test]
    fn painting_sections_uses_the_dragged_length() {
        let mut bench = Bench::new();
        for _ in 0..4 {
            bench.frame(Vec::new());
        }
        while !bench.project().sections.is_empty() {
            bench.app.delete_section_at(0).expect("demo 段落应能删");
        }
        bench.frame(Vec::new());

        let row = bench.section_row();
        let lane = bench.app.view.arrange_lane.expect("编排区应有 lane");
        let bar = bench.app.view.bar_w.max(1.0);
        let y = row.center().y;
        let first = egui::pos2(lane.left() + bar * 0.5, y);
        let first_end = egui::pos2(lane.left() + bar * 1.5, y);
        bench.drag(first, first_end, 6);

        let sections = &bench.project().sections;
        assert_eq!(sections.len(), 1, "第一次拖动只创建一个段落");
        assert_eq!(sections[0].start, Tick::ZERO);
        assert_eq!(
            sections[0].length,
            Tick(2 * 4 * 960),
            "拖 2 小节就是 2 小节"
        );

        let second = egui::pos2(lane.left() + bar * 2.5, y);
        let second_end = egui::pos2(lane.left() + bar * 3.5, y);
        bench.drag(second, second_end, 6);

        let sections = &bench.project().sections;
        assert_eq!(sections.len(), 2, "空白处继续拖出第二段");
        assert_eq!(sections[0].length, Tick(2 * 4 * 960), "第一段长度不被改");
        assert_eq!(sections[1].start, Tick(2 * 4 * 960));
        assert_eq!(sections[1].length, Tick(2 * 4 * 960));
    }

    /// 段落创建后还能拖左右边缘改长度；不是只有落笔那一下能定长。
    #[test]
    fn section_edges_can_be_resized_after_creation() {
        let mut bench = Bench::new();
        for _ in 0..4 {
            bench.frame(Vec::new());
        }
        while !bench.project().sections.is_empty() {
            bench.app.delete_section_at(0).expect("demo 段落应能删");
        }
        bench.frame(Vec::new());

        let row = bench.section_row();
        let lane = bench.app.view.arrange_lane.expect("编排区应有 lane");
        let bar = bench.app.view.bar_w.max(1.0);
        let y = row.center().y;
        bench.drag(
            egui::pos2(lane.left() + bar * 0.5, y),
            egui::pos2(lane.left() + bar * 1.5, y),
            6,
        );
        bench.frame(Vec::new());
        assert_eq!(bench.project().sections[0].length, Tick(2 * 4 * 960));

        // 右边缘向外拖一小节。
        let right = bench.app.view.section_rects[0].right() - 2.0;
        bench.drag(egui::pos2(right, y), egui::pos2(right + bar, y), 6);
        assert_eq!(
            bench.project().sections[0].length,
            Tick(3 * 4 * 960),
            "右边缘拖动改本段长度"
        );

        // 左边缘向右拖一小节，右端固定，长度缩短。
        bench.frame(Vec::new());
        let left = bench.app.view.section_rects[0].left() + 2.0;
        bench.drag(egui::pos2(left, y), egui::pos2(left + bar, y), 6);
        assert_eq!(bench.project().sections[0].start, Tick(4 * 960));
        assert_eq!(
            bench.project().sections[0].length,
            Tick(2 * 4 * 960),
            "左边缘拖动时右端固定"
        );
    }

    /// 第一段已经铺满时，Ctrl 拖动覆盖其中一段：左右剩余 + 新段，仍然可用。
    #[test]
    fn ctrl_painting_over_a_full_section_splits_it() {
        let mut bench = Bench::new();
        for _ in 0..4 {
            bench.frame(Vec::new());
        }
        while !bench.project().sections.is_empty() {
            bench.app.delete_section_at(0).expect("demo 段落应能删");
        }
        bench.frame(Vec::new());

        let row = bench.section_row();
        let lane = bench.app.view.arrange_lane.expect("编排区应有 lane");
        let bar = bench.app.view.bar_w.max(1.0);
        let y = row.center().y;
        bench.drag(
            egui::pos2(lane.left() + bar * 0.5, y),
            egui::pos2(lane.left() + bar * 7.5, y),
            10,
        );
        assert_eq!(bench.project().sections.len(), 1);
        assert_eq!(bench.project().sections[0].length, Tick(8 * 4 * 960));

        bench.drag_with(
            egui::pos2(lane.left() + bar * 1.5, y),
            egui::pos2(lane.left() + bar * 3.5, y),
            8,
            egui::Modifiers::CTRL,
        );

        let sections = &bench.project().sections;
        assert_eq!(sections.len(), 3, "覆盖范围把满轨段拆成左/新/右");
        assert_eq!(sections[0].start, Tick::ZERO);
        assert_eq!(sections[0].length, Tick(4 * 960), "左段保留 1 小节");
        assert_eq!(sections[1].start, Tick(4 * 960));
        assert_eq!(sections[1].length, Tick(3 * 4 * 960), "新段 3 小节");
        assert_eq!(sections[2].start, Tick(4 * 4 * 960));
        assert_eq!(sections[2].length, Tick(4 * 4 * 960), "右段保留剩余 4 小节");
    }
}
