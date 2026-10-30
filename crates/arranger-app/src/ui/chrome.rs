//! 菜单栏、工具栏、活动栏、浏览器、检查器、底部键盘、状态栏。

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, PointerButton, Rect, Sense, Stroke, Ui, Vec2,
};

use super::App;
use super::data::BROWSER;
use super::icons::{self, Icon};
use super::theme::*;
use super::widgets::{self, FieldKind};

fn note_name(midi: u8) -> String {
    const N: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", N[(midi % 12) as usize], midi as i32 / 12 - 1)
}

pub fn menubar(_app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_bottom(&p, rect, BORDER);
    let cy = rect.center().y;
    let mut block: Vec<Rect> = Vec::new();

    // 品牌：8px 圆点 + 光晕 + 分隔线
    let dot_c = pos2(rect.left() + 16.0, cy);
    let dot = Rect::from_center_size(dot_c, Vec2::splat(8.0));
    glow(
        &p,
        dot.expand(3.0),
        CornerRadius::same(4),
        alpha(ACCENT, 0.55),
        6.0,
    );
    p.circle_filled(dot_c, 4.0, ACCENT);
    text(
        &p,
        pos2(rect.left() + 28.0, cy),
        Align2::LEFT_CENTER,
        "arranger",
        fsb(11.5),
        TEXT_DIM,
        0.0,
    );
    let brand_w = text_size(&p, "arranger", fsb(11.5), 0.0).x;
    let div_x = rect.left() + 28.0 + brand_w + 12.0;
    p.line_segment(
        [pos2(div_x, cy - 9.0), pos2(div_x, cy + 9.0)],
        Stroke::new(1.0, BORDER),
    );

    // 菜单
    let mut x = div_x + 4.0;
    for (i, label) in ["文件", "编辑", "视图", "轨道", "播放"].iter().enumerate() {
        let tw = text_size(&p, label, f(12.0), 0.0).x;
        let r = Rect::from_min_size(pos2(x, cy - 11.0), Vec2::new(tw + 18.0, 22.0));
        let resp = ui.interact(r, ui.scope_id().with(("menu", i)), Sense::click());
        if resp.hovered() {
            p.rect_filled(r, CornerRadius::same(4), HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        text(
            &p,
            pos2(r.left() + 9.0, cy),
            Align2::LEFT_CENTER,
            *label,
            f(12.0),
            if resp.hovered() { TEXT } else { TEXT_DIM },
            0.0,
        );
        block.push(r);
        x += tw + 18.0;
    }

    // 窗口按钮：最小化 / 最大化 / 关闭
    let base = rect.right() - 8.0 - (31.0 * 3.0 + 2.0 * 2.0);
    let icons = [Icon::Min, Icon::Max, Icon::Close];
    for (i, icon) in icons.into_iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(base + i as f32 * 33.0, cy - 11.0),
            Vec2::new(31.0, 22.0),
        );
        let resp = ui.interact(r, ui.scope_id().with(("win", i)), Sense::click());
        if resp.hovered() {
            p.rect_filled(r, CornerRadius::same(4), HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let color = if resp.hovered() { TEXT } else { TEXT_FAINT };
        icons::draw(
            &p,
            icon,
            Rect::from_center_size(r.center(), Vec2::splat(15.0)),
            color,
        );
        if resp.clicked() {
            match i {
                0 => ui
                    .ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                1 => {
                    let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                }
                _ => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }
        block.push(r);
    }

    // 空白处拖动窗口 / 双击最大化
    let hover = ui.input(|i| i.pointer.hover_pos());
    if let Some(pos) = hover
        && rect.contains(pos)
        && !block.iter().any(|r| r.contains(pos))
    {
        if ui.input(|i| i.pointer.primary_pressed()) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if ui.input(|i| i.pointer.button_double_clicked(PointerButton::Primary)) {
            let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
    }
}

pub fn toolbar(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, BG2);
    border_bottom(&p, rect, BORDER);
    let cy = rect.center().y;
    let btn_y = cy - 14.5;
    let mut x = rect.left() + 11.0;

    let btn =
        |ui: &mut Ui, x: &mut f32, id: &'static str, icon: Icon, active: bool, tint: Color32| {
            let r = Rect::from_min_size(pos2(*x, btn_y), Vec2::splat(29.0));
            let resp = widgets::icon_button(ui, r, id, icon, active, tint);
            *x += 31.0;
            resp
        };

    if btn(ui, &mut x, "rew", Icon::Start, false, TEXT_DIM).clicked() {
        app.playing = false;
        app.playhead = 0.0;
    }
    let play_icon = if app.playing { Icon::Pause } else { Icon::Play };
    if btn(ui, &mut x, "play", play_icon, app.playing, TEXT_DIM).clicked() {
        if !app.playing && app.playhead >= app.project.bars as f32 {
            app.playhead = 0.0;
        }
        app.playing = !app.playing;
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "stop", Icon::Stop, false, TEXT_DIM).clicked() {
        app.playing = false;
        app.playhead = 0.0;
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "rec", Icon::Record, app.recording, REC).clicked() {
        app.recording = !app.recording;
        app.status_hint = if app.recording {
            "录音已就绪（UI 演示，不写盘）".to_owned()
        } else {
            "录音已关闭".to_owned()
        };
    }
    if btn(ui, &mut x, "end", Icon::End, false, TEXT_DIM).clicked() {
        app.playing = false;
        app.playhead = app.project.bars as f32;
    }
    if btn(ui, &mut x, "loop", Icon::Loop, app.loop_on, TEXT_DIM).clicked() {
        app.loop_on = !app.loop_on;
    }
    if btn(ui, &mut x, "metro", Icon::Metro, app.metro_on, TEXT_DIM).clicked() {
        app.metro_on = !app.metro_on;
    }

    x += 5.0;
    p.line_segment(
        [pos2(x + 0.5, cy - 10.0), pos2(x + 0.5, cy + 10.0)],
        Stroke::new(1.0, BORDER),
    );
    x += 11.0;

    // 位置
    let fh = 27.0;
    let fy = cy - fh / 2.0;
    let pos_text = app.position_text();
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(125.0, fh));
    widgets::field(ui, r, "pos", "位置", &pos_text, FieldKind::Pos);
    x += 125.0 + 5.0;

    let bpm = app.project.bpm.to_string();
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(70.0, fh));
    widgets::field(ui, r, "bpm", "BPM", &bpm, FieldKind::Filled);
    x += 70.0 + 5.0;

    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(76.0, fh));
    widgets::field(ui, r, "ts", "拍号", app.project.ts, FieldKind::Filled);
    x += 76.0 + 5.0;

    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(82.0, fh));
    widgets::field(ui, r, "key", "调性", app.project.key, FieldKind::Filled);
    x += 82.0 + 5.0;

    p.line_segment(
        [pos2(x + 0.5, cy - 10.0), pos2(x + 0.5, cy + 10.0)],
        Stroke::new(1.0, BORDER),
    );
    x += 11.0;

    btn(ui, &mut x, "undo", Icon::Undo, false, TEXT_DIM);
    btn(ui, &mut x, "redo", Icon::Redo, false, TEXT_DIM);

    x += 5.0;
    p.line_segment(
        [pos2(x + 0.5, cy - 10.0), pos2(x + 0.5, cy + 10.0)],
        Stroke::new(1.0, BORDER),
    );
    x += 11.0;

    btn(ui, &mut x, "magnet", Icon::Magnet, true, TEXT_DIM);
    let r = Rect::from_min_size(pos2(x + 2.0, fy), Vec2::new(52.0, fh));
    widgets::plain_field(ui, r, "snap", "1/4");
    x += 54.0;

    // 右侧缩放
    let right = rect.right() - 11.0;
    let value = format!("{:.0}", app.bar_w);
    let label_w = 26.0;
    let label_x = right;
    text(
        &p,
        pos2(label_x, cy),
        Align2::RIGHT_CENTER,
        &value,
        f(10.5),
        TEXT_DIM,
        0.0,
    );
    let slider_w = 68.0;
    let slider_right = label_x - 6.0 - label_w;
    let slider = Rect::from_min_max(
        pos2(slider_right - slider_w, cy - 1.5),
        pos2(slider_right, cy + 1.5),
    );
    widgets::slider(ui, slider, "zoom", &mut app.bar_w, 52.0, 200.0);
    let icon_r = Rect::from_center_size(pos2(slider.left() - 6.0 - 5.5, cy), Vec2::splat(11.0));
    icons::draw(&p, Icon::Grid, icon_r, TEXT_FAINT);

    let _ = x;
}

pub fn activity_bar(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_right(&p, rect, BORDER);

    let bw = 32.0;
    let bx = rect.left() + (rect.width() - bw) / 2.0;
    let browser = Rect::from_min_size(pos2(bx, rect.top() + 8.0), Vec2::splat(bw));
    let resp = ui.interact(browser, ui.scope_id().with("act_browser"), Sense::click());
    if app.sidebar_open {
        p.rect_filled(browser, CornerRadius::same(7), alpha(ACCENT, 0.14));
        p.rect_filled(
            Rect::from_min_size(
                pos2(rect.left(), browser.center().y - 8.5),
                Vec2::new(2.0, 17.0),
            ),
            CornerRadius {
                nw: 0,
                ne: 2,
                sw: 0,
                se: 2,
            },
            ACCENT,
        );
    } else if resp.hovered() {
        p.rect_filled(browser, CornerRadius::same(7), HOVER);
    }
    let color = if app.sidebar_open {
        ACCENT
    } else if resp.hovered() {
        TEXT
    } else {
        TEXT_DIM
    };
    icons::draw(
        &p,
        Icon::Browser,
        Rect::from_center_size(browser.center(), Vec2::splat(15.0)),
        color,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if resp.clicked() {
        app.sidebar_open = !app.sidebar_open;
    }

    let gear = Rect::from_min_size(pos2(bx, rect.bottom() - 8.0 - bw), Vec2::splat(bw));
    let resp = ui.interact(gear, ui.scope_id().with("act_gear"), Sense::click());
    if resp.hovered() {
        p.rect_filled(gear, CornerRadius::same(7), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    icons::draw(
        &p,
        Icon::Gear,
        Rect::from_center_size(gear.center(), Vec2::splat(15.0)),
        if resp.hovered() { TEXT } else { TEXT_DIM },
    );
    if resp.clicked() {
        app.status_hint = "设置面板：UI 演示暂未实现".to_owned();
    }
}

pub fn sidebar(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_right(&p, rect, BORDER);

    let head_h = 27.0;
    text(
        &p,
        pos2(rect.left() + 11.0, rect.top() + 15.0),
        Align2::LEFT_CENTER,
        "浏览器",
        fbd(9.5),
        TEXT_FAINT,
        0.8,
    );
    text(
        &p,
        pos2(rect.right() - 11.0, rect.top() + 15.0),
        Align2::RIGHT_CENTER,
        "资源",
        f(9.5),
        TEXT_FAINT,
        0.0,
    );

    let mut y = rect.top() + head_h;
    let nx = rect.left() + 5.0;
    let nw = rect.width() - 10.0;
    for (gi, group) in BROWSER.iter().enumerate() {
        let gr = Rect::from_min_size(pos2(nx, y), Vec2::new(nw, 23.0));
        let resp = ui.interact(gr, ui.scope_id().with(("bg", gi)), Sense::click());
        if resp.hovered() {
            p.rect_filled(gr, CornerRadius::same(4), HOVER);
        }
        text(
            &p,
            pos2(gr.left() + 8.0, gr.center().y),
            Align2::LEFT_CENTER,
            group.name,
            fsb(11.0),
            if resp.hovered() { TEXT } else { TEXT_DIM },
            0.0,
        );
        text(
            &p,
            pos2(gr.right() - 8.0, gr.center().y),
            Align2::RIGHT_CENTER,
            group.items.len().to_string(),
            f(9.0),
            TEXT_FAINT,
            0.0,
        );
        y += 23.0;

        for (ii, item) in group.items.iter().enumerate() {
            let r = Rect::from_min_size(pos2(nx, y), Vec2::new(nw, 23.0));
            let resp = ui.interact(r, ui.scope_id().with(("bi", gi, ii)), Sense::click());
            let selected = app.selected_browser == Some((gi, ii));
            if selected {
                p.rect_filled(r, CornerRadius::same(4), alpha(ACCENT, 0.14));
            } else if resp.hovered() {
                p.rect_filled(r, CornerRadius::same(4), HOVER);
            }
            let color = if selected {
                ACCENT
            } else if resp.hovered() {
                TEXT
            } else {
                TEXT_DIM
            };
            text(
                &p,
                pos2(r.left() + 19.0, r.center().y),
                Align2::LEFT_CENTER,
                *item,
                f(11.0),
                color,
                0.0,
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() {
                app.selected_browser = Some((gi, ii));
                app.status_hint = format!("浏览器选中：{item}");
            }
            y += 23.0;
        }
        y += 8.0;
    }
}

pub fn inspector(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_left(&p, rect, BORDER);

    if rect.width() < 60.0 {
        let icon =
            Rect::from_center_size(pos2(rect.center().x, rect.top() + 22.0), Vec2::splat(15.0));
        let hit = Rect::from_min_size(
            pos2(rect.left(), rect.top() + 10.0),
            Vec2::new(rect.width(), 34.0),
        );
        let resp = ui.interact(hit, ui.scope_id().with("ins_rail"), Sense::click());
        if resp.hovered() {
            p.rect_filled(hit, CornerRadius::ZERO, alpha(ACCENT, 0.14));
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        icons::draw(
            &p,
            Icon::Sliders,
            icon,
            if resp.hovered() { ACCENT } else { TEXT_FAINT },
        );
        if resp.clicked() {
            app.inspector_open = true;
        }
        return;
    }

    let head_h = 30.0;
    text(
        &p,
        pos2(rect.left() + 11.0, rect.top() + 15.0),
        Align2::LEFT_CENTER,
        "属性",
        fbd(9.5),
        TEXT_FAINT,
        0.8,
    );

    let scope = app
        .selected_track
        .and_then(|i| app.project.tracks.get(i))
        .map(|t| t.name)
        .unwrap_or("未选中");
    let collapse = Rect::from_min_size(
        pos2(rect.right() - 11.0 - 18.0, rect.top() + 6.0),
        Vec2::splat(18.0),
    );
    let scope_right = collapse.left() - 6.0;
    text_elided(
        &p,
        pos2(scope_right, rect.top() + 15.0),
        Align2::RIGHT_CENTER,
        scope,
        fsb(10.0),
        if app.selected_track.is_some() {
            ACCENT
        } else {
            TEXT_FAINT
        },
        0.0,
        100.0,
    );

    let resp = ui.interact(collapse, ui.scope_id().with("ins_collapse"), Sense::click());
    if resp.hovered() {
        p.rect_filled(collapse, CornerRadius::same(4), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    icons::draw(
        &p,
        Icon::ChevronRight,
        Rect::from_center_size(collapse.center(), Vec2::splat(14.0)),
        if resp.hovered() { TEXT } else { TEXT_FAINT },
    );
    if resp.clicked() {
        app.inspector_open = false;
    }

    let body = Rect::from_min_max(pos2(rect.left(), rect.top() + head_h), rect.right_bottom());
    border_bottom(&p, body, BORDER);

    let Some(ti) = app.selected_track else {
        let text_rect = Rect::from_min_max(
            pos2(body.left() + 12.0, body.top() + 11.0),
            pos2(body.right() - 12.0, body.bottom()),
        );
        wrapped(
            &p,
            text_rect,
            "点一条轨道头，这里显示音色、音量、声像。",
            f(10.5),
            TEXT_FAINT,
            18.9,
        );
        return;
    };
    let Some(track) = app.project.tracks.get(ti) else {
        return;
    };

    let title_y = body.top() + 9.0 + 8.0;
    p.rect_filled(
        Rect::from_min_size(pos2(body.left() + 11.0, title_y - 4.0), Vec2::splat(8.0)),
        CornerRadius::same(2),
        track.color,
    );
    text(
        &p,
        pos2(body.left() + 26.0, title_y),
        Align2::LEFT_CENTER,
        track.name,
        fsb(11.5),
        TEXT,
        0.0,
    );

    let sep_y = body.top() + 34.0 + 7.0;
    p.line_segment(
        [
            pos2(body.left() + 11.0, sep_y),
            pos2(body.right() - 11.0, sep_y),
        ],
        Stroke::new(1.0, BORDER),
    );

    let rows = [
        ("音色", track.instr.to_string(), TEXT),
        ("音量", format!("{}%", track.vol), ACCENT),
        ("声像", track.pan.to_string(), TEXT),
    ];
    let mut y = sep_y + 10.0;
    for (label, value, color) in rows {
        text(
            &p,
            pos2(body.left() + 11.0, y + 7.5),
            Align2::LEFT_CENTER,
            label,
            f(11.0),
            TEXT_FAINT,
            0.0,
        );
        text(
            &p,
            pos2(body.right() - 11.0, y + 7.5),
            Align2::RIGHT_CENTER,
            value,
            f(11.0),
            color,
            0.0,
        );
        y += 25.0;
    }
}

pub fn keyboard(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_top(&p, rect, BORDER_HI);

    // 左侧设备区
    let side = Rect::from_min_max(rect.min, pos2(rect.left() + HEADER_W, rect.bottom()));
    border_right(&p, side, BORDER);
    text(
        &p,
        pos2(side.left() + 10.0, rect.top() + 22.0),
        Align2::LEFT_CENTER,
        "MIDI 输入",
        f(9.0),
        TEXT_FAINT,
        0.7,
    );
    let pick = Rect::from_min_size(
        pos2(side.left() + 10.0, rect.top() + 33.0),
        Vec2::new(side.width() - 20.0, 23.0),
    );
    let resp = ui.interact(pick, ui.scope_id().with("midi_pick"), Sense::click());
    let hot = resp.hovered();
    p.rect_filled(
        pick,
        CornerRadius::same(4),
        if hot { alpha(ACCENT, 0.14) } else { BG2 },
    );
    p.rect_stroke(
        pick,
        CornerRadius::same(4),
        Stroke::new(1.0, if hot { ACCENT } else { BORDER_HI }),
        egui::StrokeKind::Inside,
    );
    let dot = pos2(pick.left() + 10.0, pick.center().y);
    glow(
        &p,
        Rect::from_center_size(dot, Vec2::splat(5.0)).expand(2.0),
        CornerRadius::same(3),
        alpha(GREEN, 0.7),
        5.0,
    );
    p.circle_filled(dot, 2.5, GREEN);
    text_elided(
        &p,
        pos2(pick.left() + 21.0, pick.center().y),
        Align2::LEFT_CENTER,
        "Arturia KeyStep 37",
        f(10.5),
        if hot { TEXT } else { TEXT_DIM },
        0.0,
        pick.width() - 40.0,
    );
    icons::draw(
        &p,
        Icon::Caret,
        Rect::from_center_size(pos2(pick.right() - 11.0, pick.center().y), Vec2::splat(8.0)),
        TEXT_FAINT,
    );
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if resp.clicked() {
        app.midi_device = (app.midi_device + 1) % 2;
        app.status_hint = if app.midi_device == 0 {
            "MIDI 输入：Arturia KeyStep 37".to_owned()
        } else {
            "MIDI 输入：无设备（虚拟键盘仍可点）".to_owned()
        };
    }

    // 88 键
    let area = Rect::from_min_max(
        pos2(side.right() + 6.0, rect.top() + 4.0),
        pos2(rect.right() - 6.0, rect.bottom()),
    );
    if area.width() <= 0.0 {
        return;
    }
    let white_w = area.width() / 52.0;
    let mut whites: Vec<u8> = Vec::new();
    let mut blacks: Vec<(usize, u8)> = Vec::new();
    let mut wi = 0usize;
    for midi in 21..=108u8 {
        if matches!(midi % 12, 1 | 3 | 6 | 8 | 10) {
            blacks.push((wi, midi));
        } else {
            whites.push(midi);
            wi += 1;
        }
    }

    let now = ui.input(|i| i.time);
    let pressed = app.pressed_key.map(|(k, _)| k);

    for (i, &midi) in whites.iter().enumerate() {
        let r = Rect::from_min_max(
            pos2(area.left() + i as f32 * white_w, area.top()),
            pos2(area.left() + (i + 1) as f32 * white_w, area.bottom()),
        );
        let resp = ui.interact(r, ui.scope_id().with(("wk", midi)), Sense::click());
        let down = pressed == Some(midi);
        let (top, bottom) = if down {
            (ACCENT, Color32::from_rgb(0xc9, 0x6f, 0x2c))
        } else if resp.hovered() {
            (
                Color32::from_rgb(0xf1, 0xf2, 0xf5),
                Color32::from_rgb(0xc1, 0xc2, 0xc8),
            )
        } else {
            (
                Color32::from_rgb(0xe8, 0xe9, 0xec),
                Color32::from_rgb(0xb6, 0xb7, 0xbd),
            )
        };
        vgrad(&p, r, top, bottom);
        p.rect_stroke(
            r,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 3,
                se: 3,
            },
            Stroke::new(1.0, Color32::from_rgb(0x26, 0x27, 0x2c)),
            egui::StrokeKind::Inside,
        );
        if midi % 12 == 0 || midi == 21 {
            text(
                &p,
                pos2(r.center().x, r.bottom() - 6.0),
                Align2::CENTER_CENTER,
                note_name(midi),
                fsb(7.0),
                Color32::from_rgb(0x6a, 0x6b, 0x74),
                0.0,
            );
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            app.pressed_key = Some((midi, now));
            app.status_hint = format!("按下 {} · MIDI {}", note_name(midi), midi);
        }
    }

    let black_w = white_w * 0.62;
    let black_h = area.height() * 0.58;
    for &(wi, midi) in &blacks {
        let cx = area.left() + wi as f32 * white_w;
        let r = Rect::from_min_max(
            pos2(cx - black_w / 2.0, area.top()),
            pos2(cx + black_w / 2.0, area.top() + black_h),
        );
        let resp = ui.interact(r, ui.scope_id().with(("bk", midi)), Sense::click());
        let down = pressed == Some(midi);
        let (top, bottom) = if down {
            (
                Color32::from_rgb(0xc9, 0x6f, 0x2c),
                Color32::from_rgb(0x8f, 0x4a, 0x1c),
            )
        } else {
            (
                Color32::from_rgb(0x2a, 0x2b, 0x31),
                Color32::from_rgb(0x0a, 0x0b, 0x0e),
            )
        };
        glow(
            &p,
            r.translate(Vec2::new(0.0, 3.0)),
            CornerRadius::ZERO,
            rgba(0x000000, 0.6),
            6.0,
        );
        vgrad(&p, r, top, bottom);
        p.rect_stroke(
            r,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 3,
                se: 3,
            },
            Stroke::new(1.0, Color32::BLACK),
            egui::StrokeKind::Inside,
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            app.pressed_key = Some((midi, now));
            app.status_hint = format!("按下 {} · MIDI {}", note_name(midi), midi);
        }
    }
}

pub fn statusbar(app: &App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_top(&p, rect, BORDER);
    let cy = rect.center().y;

    let led = pos2(rect.left() + 13.5, cy);
    if app.playing {
        glow(
            &p,
            Rect::from_center_size(led, Vec2::splat(5.0)).expand(2.0),
            CornerRadius::same(3),
            alpha(ACCENT, 0.7),
            5.0,
        );
    }
    p.circle_filled(led, 2.5, if app.playing { ACCENT } else { TEXT_FAINT });
    text(
        &p,
        pos2(rect.left() + 21.0, cy),
        Align2::LEFT_CENTER,
        if app.playing { "播放中" } else { "就绪" },
        fsb(9.5),
        TEXT_DIM,
        0.0,
    );
    let status_w = text_size(&p, "播放中", fsb(9.5), 0.0).x;
    text(
        &p,
        pos2(rect.left() + 21.0 + status_w + 14.0, cy),
        Align2::LEFT_CENTER,
        &app.status_hint,
        f(9.5),
        TEXT_FAINT,
        0.0,
    );

    let pos_text = app.position_text();
    let items = [
        ("48 kHz / 24 bit", f(9.5), TEXT_FAINT),
        (pos_text.as_str(), f(9.5), TEXT_FAINT),
        ("BUILD UI-DEMO", fbd(9.5), ACCENT),
    ];
    let widths: Vec<f32> = items
        .iter()
        .map(|(s, font, _)| text_size(&p, s, font.clone(), 0.0).x)
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 14.0 * (items.len() as f32 - 1.0);
    let mut x = rect.right() - 11.0 - total;
    for (i, (s, font, color)) in items.iter().enumerate() {
        text(
            &p,
            pos2(x, cy),
            Align2::LEFT_CENTER,
            *s,
            font.clone(),
            *color,
            0.0,
        );
        x += widths[i] + 14.0;
    }
}
