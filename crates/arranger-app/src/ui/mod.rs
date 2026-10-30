//! egui 版 UI 演示。
//!
//! 目标不是做完整产品，而是拿同一套设计稿（design/autodemo.html）验证：
//! egui 能不能把 DAW 这一类「重自绘」界面做到肉眼接近浏览器渲染。
//! 所以这里几乎不用 egui 的现成控件：布局、文字、按钮、滑杆、滚动区、
//! 钢琴卷帘全部是 `Painter` 自绘，字体直接读 Windows 的 Segoe UI / 微软雅黑。

#![allow(dead_code)] // 演示层保留了一套完整的设计 token / 图标，不完全用到
#![allow(deprecated)] // Id::new 在这里是稳定的动画 ID，不能改成每帧变化的 Id::unique

mod arrange;
mod chrome;
mod data;
mod icons;
mod theme;
mod widgets;

use eframe::egui::{self, Frame, Ui};

pub struct App {
    pub project: data::Project,

    pub bar_w: f32,
    pub scroll_x: f32,

    pub sidebar_open: bool,
    pub inspector_open: bool,

    pub editor_open: bool,
    pub editor_h: f32,
    pub editor_zoom_x: f32,
    pub editor_zoom_y: f32,
    pub editor_clip: (usize, usize),

    pub selected_track: Option<usize>,
    pub selected_browser: Option<(usize, usize)>,

    pub playing: bool,
    pub playhead: f32, // 单位：小节（0..bars）
    pub loop_on: bool,
    pub metro_on: bool,
    pub recording: bool,

    pub status_hint: String,
    pub pressed_key: Option<(u8, f64)>,
    pub midi_device: usize,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        Self {
            project: data::demo_project(),
            bar_w: 88.0,
            scroll_x: 0.0,
            sidebar_open: true,
            inspector_open: true,
            editor_open: true,
            editor_h: theme::EDITOR_H,
            editor_zoom_x: 30.0,
            editor_zoom_y: 10.0,
            editor_clip: (2, 0),
            selected_track: Some(1),
            selected_browser: None,
            playing: false,
            playhead: 0.0,
            loop_on: true,
            metro_on: false,
            recording: false,
            status_hint: "双击片段打开钢琴卷帘 · 点击轨道头查看属性".to_owned(),
            pressed_key: None,
            midi_device: 0,
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let dt = ctx.input(|i| i.stable_dt).clamp(0.0, 0.05);
        if self.playing {
            let bars_per_sec = self.project.bpm as f32 / 60.0 / 4.0;
            self.playhead += dt * bars_per_sec;
            if self.playhead >= self.project.bars as f32 {
                if self.loop_on {
                    self.playhead %= self.project.bars as f32;
                } else {
                    self.playhead = self.project.bars as f32;
                    self.playing = false;
                }
            }
            ctx.request_repaint();
        }

        if let Some((_, t)) = self.pressed_key {
            if ctx.input(|i| i.time) - t > 0.18 {
                self.pressed_key = None;
            } else {
                ctx.request_repaint();
            }
        }
    }

    pub fn position_text(&self) -> String {
        let p = self.playhead.clamp(0.0, self.project.bars as f32);
        let bar = p.floor() as i64 + 1;
        let beat_f = p.fract() * 4.0;
        let beat = beat_f.floor() as i64 + 1;
        let tick = ((beat_f.fract() * 960.0).floor() as i64).min(959);
        format!("{bar}.{beat}.{tick:03}")
    }

    pub fn editor_clip(&self) -> Option<&data::Clip> {
        let (ti, ci) = self.editor_clip;
        self.project.tracks.get(ti)?.clips.get(ci)
    }

    pub fn editor_track(&self) -> Option<&data::Track> {
        self.project.tracks.get(self.editor_clip.0)
    }

    fn window_resize(&self, ctx: &egui::Context) {
        let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else {
            return;
        };
        let r = ctx.input(|i| i.content_rect());
        let e = 4.0;
        let l = p.x <= r.left() + e;
        let rr = p.x >= r.right() - e;
        let t = p.y <= r.top() + e;
        let b = p.y >= r.bottom() - e;
        let dir = match (l, rr, t, b) {
            (true, _, true, _) => Some(egui::ResizeDirection::NorthWest),
            (_, true, true, _) => Some(egui::ResizeDirection::NorthEast),
            (true, _, _, true) => Some(egui::ResizeDirection::SouthWest),
            (_, true, _, true) => Some(egui::ResizeDirection::SouthEast),
            (true, _, _, _) => Some(egui::ResizeDirection::West),
            (_, true, _, _) => Some(egui::ResizeDirection::East),
            (_, _, true, _) => Some(egui::ResizeDirection::North),
            (_, _, _, true) => Some(egui::ResizeDirection::South),
            _ => None,
        };
        if let Some(dir) = dir {
            ctx.set_cursor_icon(match dir {
                egui::ResizeDirection::NorthWest | egui::ResizeDirection::SouthEast => {
                    egui::CursorIcon::ResizeNwSe
                }
                egui::ResizeDirection::NorthEast | egui::ResizeDirection::SouthWest => {
                    egui::CursorIcon::ResizeNeSw
                }
                egui::ResizeDirection::North | egui::ResizeDirection::South => {
                    egui::CursorIcon::ResizeVertical
                }
                egui::ResizeDirection::East | egui::ResizeDirection::West => {
                    egui::CursorIcon::ResizeHorizontal
                }
            });
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }
}

fn paint_panel(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.set_clip_rect(ui.max_rect());
    add(ui);
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.tick(&ctx);

        // 1. 顶部：菜单栏、工具栏
        egui::Panel::top("menubar")
            .exact_size(theme::MENUBAR_H)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::menubar(self, ui)));
        egui::Panel::top("toolbar")
            .exact_size(theme::TOOLBAR_H)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::toolbar(self, ui)));

        // 2. 底部：状态栏、MIDI 键盘（顺序不能反：先加的在外侧）
        egui::Panel::bottom("statusbar")
            .exact_size(theme::STATUS_H)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::statusbar(self, ui)));
        egui::Panel::bottom("keyboard")
            .exact_size(theme::KEYBOARD_H)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::keyboard(self, ui)));

        // 3. 左侧活动栏 + 浏览器
        egui::Panel::left("activitybar")
            .exact_size(theme::ACTIVITY_W)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| {
                paint_panel(ui, |ui| chrome::activity_bar(self, ui))
            });
        let st = ctx.animate_bool_with_time(egui::Id::new("sidebar_anim"), self.sidebar_open, 0.18);
        let sw = theme::SIDEBAR_W * st;
        if sw > 0.5 {
            egui::Panel::left("sidebar")
                .exact_size(sw)
                .show_separator_line(false)
                .frame(Frame::NONE)
                .show(ui, |ui| paint_panel(ui, |ui| chrome::sidebar(self, ui)));
        }

        // 4. 右侧检查器
        let it =
            ctx.animate_bool_with_time(egui::Id::new("inspector_anim"), self.inspector_open, 0.18);
        let iw = theme::INSPECTOR_RAIL_W + (theme::INSPECTOR_W - theme::INSPECTOR_RAIL_W) * it;
        egui::Panel::right("inspector")
            .exact_size(iw)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| paint_panel(ui, |ui| chrome::inspector(self, ui)));

        // 5. 中间：钢琴卷帘在编排区下方、键盘上方，宽度只覆盖中栏
        if self.editor_open {
            egui::Panel::bottom("clip_editor")
                .exact_size(self.editor_h)
                .show_separator_line(false)
                .frame(Frame::NONE)
                .show(ui, |ui| paint_panel(ui, |ui| arrange::piano_roll(self, ui)));
        }

        egui::CentralPanel::default()
            .frame(Frame::NONE)
            .show(ui, |ui| {
                paint_panel(ui, |ui| arrange::arrangement(self, ui))
            });

        self.window_resize(&ctx);
    }
}
