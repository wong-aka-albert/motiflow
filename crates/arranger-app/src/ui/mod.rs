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

use arranger_audio::{Engine, EngineOptions, SourceStatus};
use arranger_core::time::Tick;
use eframe::egui::{self, Frame, Ui};

/// 已加载的音频会话。工程和引擎一起保存，UI 只通过这里的原子量读播放头。
pub struct AudioState {
    pub engine: Engine,
    pub project: arranger_core::project::Project,
}

pub struct App {
    pub project: data::Project,
    /// `None` 表示音频设备/引擎没起来；UI 仍然可浏览，但播放按钮会提示错误。
    pub audio: Option<AudioState>,
    pub audio_error: Option<String>,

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
        let project = data::demo_project();
        let sfz_path = crate::demo::default_pad_sfz_path();
        let sfz_available = sfz_path.is_file();
        let core_project =
            data::to_core_project(&project, sfz_available.then_some(sfz_path.clone()));
        let loop_on = core_project.is_looping();
        let (audio, audio_error) = match Engine::new(&core_project, EngineOptions::default()) {
            Ok(engine) => (
                Some(AudioState {
                    engine,
                    project: core_project,
                }),
                None,
            ),
            Err(err) => (None, Some(err.to_string())),
        };
        let mut status_hint = match (&audio_error, &audio) {
            (Some(err), _) => format!("音频未启动：{err}"),
            (None, Some(audio)) => {
                let offline: Vec<String> = audio
                    .engine
                    .track_statuses()
                    .iter()
                    .filter_map(|status| match &status.source {
                        SourceStatus::Offline { error } => {
                            Some(format!("{}: {error}", status.name))
                        }
                        _ => None,
                    })
                    .collect();
                if offline.is_empty() {
                    "双击片段打开钢琴卷帘 · 点击轨道头查看属性".to_owned()
                } else {
                    format!("音色离线：{}", offline.join("；"))
                }
            }
            (None, None) => "音频未就绪".to_owned(),
        };
        if !sfz_available {
            status_hint = format!(
                "Warm Pad 音色未找到（{}），Pad 已降级为内置音色",
                sfz_path.display()
            );
        }

        Self {
            project,
            audio,
            audio_error,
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
            loop_on,
            metro_on: false,
            recording: false,
            status_hint,
            pressed_key: None,
            midi_device: 0,
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        // 播放头归音频线程所有；UI 只读原子量，绝不再用 stable_dt 推进。
        if let Some(audio) = &self.audio {
            self.playing = audio.engine.is_playing();
            let tick = audio.engine.position();
            let bar_ticks = audio.project.meter.ts_at(tick).ticks_per_bar().max(1) as f32;
            self.playhead = tick.0 as f32 / bar_ticks;
            if self.playing {
                ctx.request_repaint();
            }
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
        if let Some(audio) = &self.audio {
            return audio
                .project
                .meter
                .position(audio.engine.position())
                .to_string();
        }
        let p = self.playhead.clamp(0.0, self.project.bars as f32);
        let bar = p.floor() as i64 + 1;
        let beat_f = p.fract() * 4.0;
        let beat = beat_f.floor() as i64 + 1;
        let tick = ((beat_f.fract() * 960.0).floor() as i64).min(959);
        format!("{bar}.{beat}.{tick:03}")
    }

    pub fn toggle_play(&mut self) {
        let Some(audio) = &self.audio else {
            if let Some(err) = &self.audio_error {
                self.status_hint = format!("无法播放：{err}");
            }
            return;
        };
        if audio.engine.is_playing() {
            audio.engine.pause();
            self.playing = false;
        } else {
            audio.engine.play();
            self.playing = true;
        }
    }

    pub fn stop(&mut self) {
        if let Some(audio) = &self.audio {
            audio.engine.stop();
        }
        self.playing = false;
        self.playhead = 0.0;
    }

    pub fn seek_bars(&mut self, bars: f32) {
        let Some(audio) = &self.audio else {
            self.playhead = bars.max(0.0);
            return;
        };
        let ticks = (bars.max(0.0) as f64
            * audio.project.meter.ts_at(Tick::ZERO).ticks_per_bar() as f64)
            .round() as i64;
        audio.engine.seek(Tick(ticks));
        self.playhead = bars.max(0.0);
    }

    pub fn seek_end(&mut self) {
        if let Some(audio) = &self.audio {
            audio.engine.pause();
            audio.engine.seek_unwrapped(audio.project.length);
        }
        self.playing = false;
        self.playhead = self.project.bars as f32;
    }

    pub fn toggle_loop(&mut self) {
        self.loop_on = !self.loop_on;
        if let Some(audio) = &self.audio {
            audio.engine.set_loop_enabled(self.loop_on);
        }
    }

    pub fn toggle_metronome(&mut self) {
        self.metro_on = !self.metro_on;
        if let Some(audio) = &self.audio {
            audio.engine.set_metronome(self.metro_on);
        }
    }

    pub fn toggle_track_mute(&mut self, index: usize) {
        let Some(track) = self.project.tracks.get_mut(index) else {
            return;
        };
        track.muted = !track.muted;
        let (name, muted) = (track.name, track.muted);

        if let Some(audio) = &mut self.audio {
            if let Some(core_track) = audio.project.tracks.get_mut(index) {
                core_track.muted = muted;
            }
            if let Some(core_track) = audio.project.tracks.get(index) {
                audio.engine.set_track_muted(core_track.id, muted);
            }
        }
        self.status_hint = if muted {
            format!("已静音：{name}")
        } else {
            format!("取消静音：{name}")
        };
    }

    pub fn toggle_track_solo(&mut self, index: usize) {
        let Some(track) = self.project.tracks.get_mut(index) else {
            return;
        };
        track.solo = !track.solo;
        let (name, solo) = (track.name, track.solo);

        if let Some(audio) = &mut self.audio {
            if let Some(core_track) = audio.project.tracks.get_mut(index) {
                core_track.solo = solo;
            }
            if let Some(core_track) = audio.project.tracks.get(index) {
                audio.engine.set_track_solo(core_track.id, solo);
            }
        }
        self.status_hint = if solo {
            format!("独奏：{name}")
        } else {
            format!("取消独奏：{name}")
        };
    }

    pub fn audio_status_text(&self) -> String {
        match &self.audio {
            Some(audio) => format!(
                "{} kHz / {} ch",
                audio.engine.sample_rate() as f32 / 1000.0,
                audio.engine.channels()
            ),
            None => "音频未就绪".to_owned(),
        }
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
