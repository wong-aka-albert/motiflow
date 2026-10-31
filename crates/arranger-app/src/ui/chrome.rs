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

pub fn menubar(app: &mut App, ui: &mut Ui) {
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
    let mut file_rect = None;
    for (i, label) in ["文件", "编辑", "视图", "轨道", "播放"].iter().enumerate() {
        let tw = text_size(&p, label, f(12.0), 0.0).x;
        let r = Rect::from_min_size(pos2(x, cy - 11.0), Vec2::new(tw + 18.0, 22.0));
        let resp = ui.interact(r, ui.scope_id().with(("menu", i)), Sense::click());
        let active = i == 0 && app.file_menu_open;
        if active {
            p.rect_filled(r, CornerRadius::same(4), alpha(ACCENT, 0.14));
        } else if resp.hovered() {
            p.rect_filled(r, CornerRadius::same(4), HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        text(
            &p,
            pos2(r.left() + 9.0, cy),
            Align2::LEFT_CENTER,
            *label,
            f(12.0),
            if active {
                ACCENT
            } else if resp.hovered() {
                TEXT
            } else {
                TEXT_DIM
            },
            0.0,
        );
        if i == 0 {
            file_rect = Some(r);
            if resp.clicked() {
                app.file_menu_open = !app.file_menu_open;
            }
        }
        block.push(r);
        x += tw + 18.0;
    }
    if let Some(anchor) = file_rect
        && app.file_menu_open
    {
        file_menu(app, ui.ctx(), anchor);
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

/// 文件菜单：新建 / 打开 / 保存 / 另存为。自绘弹层，跟随「文件」按钮。
fn file_menu(app: &mut App, ctx: &egui::Context, anchor: Rect) {
    const ITEMS: [(&str, &str); 4] = [
        ("新建工程", "Ctrl+N"),
        ("打开工程…", "Ctrl+O"),
        ("保存", "Ctrl+S"),
        ("另存为…", "Ctrl+Shift+S"),
    ];
    let row_h = 26.0;
    let width = 218.0;
    let pad = 5.0;
    let height = pad * 2.0 + ITEMS.len() as f32 * row_h;
    let rect = Rect::from_min_size(
        pos2(anchor.left(), anchor.bottom() + 3.0),
        Vec2::new(width, height),
    );
    let mut action = None;
    egui::Area::new(egui::Id::new("file_menu_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand(8.0));
            let p = ui.painter();
            glow(
                p,
                rect.translate(Vec2::new(0.0, 4.0)),
                CornerRadius::same(8),
                rgba(0x000000, 0.55),
                12.0,
            );
            p.rect_filled(rect, CornerRadius::same(7), BG1);
            p.rect_stroke(
                rect,
                CornerRadius::same(7),
                Stroke::new(1.0, BORDER_HI),
                egui::StrokeKind::Inside,
            );
            for (i, (label, shortcut)) in ITEMS.iter().enumerate() {
                let row = Rect::from_min_size(
                    pos2(rect.left() + pad, rect.top() + pad + i as f32 * row_h),
                    Vec2::new(rect.width() - pad * 2.0, row_h),
                );
                let resp = ui.interact(row, egui::Id::new(("file_menu_item", i)), Sense::click());
                if resp.hovered() {
                    p.rect_filled(row, CornerRadius::same(4), HOVER);
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                text(
                    p,
                    pos2(row.left() + 10.0, row.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    f(11.5),
                    if resp.hovered() { TEXT } else { TEXT_DIM },
                    0.0,
                );
                text(
                    p,
                    pos2(row.right() - 10.0, row.center().y),
                    Align2::RIGHT_CENTER,
                    shortcut,
                    f(9.0),
                    TEXT_FAINT,
                    0.0,
                );
                if resp.clicked() {
                    action = Some(i);
                }
            }
        });

    let clicked_outside = ctx.input(|i| i.pointer.any_click())
        && ctx
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| !rect.contains(pos) && !anchor.contains(pos));
    if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.file_menu_open = false;
    }
    if let Some(index) = action {
        app.file_menu_open = false;
        match index {
            0 => app.new_project(),
            1 => app.open_dialog(),
            2 => app.save_project(),
            _ => app.save_as_dialog(),
        }
    }
}

fn dialog_button(
    ui: &Ui,
    p: &egui::Painter,
    rect: Rect,
    id: &str,
    label: &str,
    primary: bool,
) -> bool {
    let resp = ui.interact(rect, egui::Id::new(id), Sense::click());
    let fill = if primary {
        if resp.hovered() {
            ACCENT
        } else {
            alpha(ACCENT, 0.82)
        }
    } else if resp.hovered() {
        HOVER
    } else {
        BG3
    };
    p.rect_filled(rect, CornerRadius::same(5), fill);
    if !primary {
        p.rect_stroke(
            rect,
            CornerRadius::same(5),
            Stroke::new(1.0, BORDER_HI),
            egui::StrokeKind::Inside,
        );
    }
    text(
        p,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        fsb(10.5),
        if primary { BG0 } else { TEXT },
        0.0,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp.clicked()
}

/// 工程打开/另存为对话框。路径用 egui TextEdit 叠层，其余自绘。
pub fn file_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(mut dialog) = app.file_dialog.clone() else {
        return;
    };
    let open = dialog.mode == super::FileDialogMode::Open;
    let screen = ctx.content_rect();
    let height = if open { 310.0 } else { 170.0 };
    let rect = Rect::from_center_size(screen.center(), Vec2::new(470.0, height));
    let input_rect = Rect::from_min_size(
        pos2(rect.left() + 16.0, rect.top() + 56.0),
        Vec2::new(rect.width() - 32.0, 26.0),
    );
    let input_id = egui::Id::new("file_dialog_path");
    let files = if open {
        super::storage::list(&super::storage::default_dir())
    } else {
        Vec::new()
    };
    let mut confirm = false;
    let mut cancel = false;

    egui::Area::new(egui::Id::new("file_dialog_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(screen);
            // 全屏遮罩：挡住下面所有面板的点击。
            let _overlay =
                ui.interact(screen, egui::Id::new("file_dialog_overlay"), Sense::click());
            let painter = ui.painter().clone();
            let p = &painter;
            p.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(150));
            glow(
                p,
                rect.translate(Vec2::new(0.0, 6.0)),
                CornerRadius::same(9),
                rgba(0x000000, 0.65),
                16.0,
            );
            p.rect_filled(rect, CornerRadius::same(9), BG1);
            p.rect_stroke(
                rect,
                CornerRadius::same(9),
                Stroke::new(1.0, BORDER_HI),
                egui::StrokeKind::Inside,
            );
            text(
                p,
                pos2(rect.left() + 16.0, rect.top() + 21.0),
                Align2::LEFT_CENTER,
                if open { "打开工程" } else { "另存为" },
                fbd(11.0),
                TEXT,
                0.0,
            );
            text(
                p,
                pos2(rect.left() + 16.0, rect.top() + 43.0),
                Align2::LEFT_CENTER,
                "路径",
                f(9.0),
                TEXT_FAINT,
                0.0,
            );

            if ui.memory(|m| m.focused()).is_none() {
                ui.memory_mut(|m| m.request_focus(input_id));
            }
            let edit = ui.put(
                input_rect,
                egui::TextEdit::singleline(&mut dialog.path)
                    .id(input_id)
                    .font(egui::FontId::proportional(12.0)),
            );
            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                confirm = true;
            }

            if open {
                let dir = super::storage::default_dir();
                let mut y = rect.top() + 96.0;
                text(
                    p,
                    pos2(rect.left() + 16.0, y),
                    Align2::LEFT_CENTER,
                    format!("{}（点击文件填入路径）", dir.display()),
                    f(9.0),
                    TEXT_FAINT,
                    0.0,
                );
                y += 17.0;
                if files.is_empty() {
                    text(
                        p,
                        pos2(rect.left() + 16.0, y + 9.0),
                        Align2::LEFT_CENTER,
                        "目录里还没有 .arranger 工程",
                        f(10.0),
                        TEXT_FAINT,
                        0.0,
                    );
                }
                for (index, file) in files.iter().take(5).enumerate() {
                    let row = Rect::from_min_size(
                        pos2(rect.left() + 12.0, y + index as f32 * 24.0),
                        Vec2::new(rect.width() - 24.0, 24.0),
                    );
                    let resp = ui.interact(row, egui::Id::new(("file_row", index)), Sense::click());
                    let selected = dialog.path == file.display().to_string();
                    if selected {
                        p.rect_filled(row, CornerRadius::same(4), alpha(ACCENT, 0.16));
                    } else if resp.hovered() {
                        p.rect_filled(row, CornerRadius::same(4), HOVER);
                    }
                    text_elided(
                        p,
                        pos2(row.left() + 8.0, row.center().y),
                        Align2::LEFT_CENTER,
                        file.display().to_string(),
                        f(10.5),
                        if selected { ACCENT } else { TEXT_DIM },
                        0.0,
                        row.width() - 16.0,
                    );
                    if resp.clicked() {
                        dialog.path = file.display().to_string();
                    }
                }
            }

            if let Some(error) = &dialog.error {
                text_elided(
                    p,
                    pos2(rect.left() + 16.0, rect.bottom() - 45.0),
                    Align2::LEFT_CENTER,
                    error,
                    f(9.5),
                    REC,
                    0.0,
                    rect.width() - 32.0,
                );
            }

            let confirm_rect = Rect::from_min_size(
                pos2(rect.right() - 16.0 - 92.0, rect.bottom() - 16.0 - 26.0),
                Vec2::new(92.0, 26.0),
            );
            let cancel_rect = Rect::from_min_size(
                pos2(confirm_rect.left() - 8.0 - 80.0, confirm_rect.top()),
                Vec2::new(80.0, 26.0),
            );
            if dialog_button(ui, p, cancel_rect, "file_cancel", "取消", false) {
                cancel = true;
            }
            if dialog_button(
                ui,
                p,
                confirm_rect,
                "file_confirm",
                if open { "打开" } else { "保存" },
                true,
            ) {
                confirm = true;
            }
        });

    if cancel {
        app.file_dialog = None;
        app.status_hint = "已取消".to_owned();
        return;
    }
    app.file_dialog = Some(dialog);
    if confirm {
        app.confirm_file_dialog();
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
        app.seek_bars(0.0);
        ui.ctx().request_repaint();
    }
    let play_icon = if app.playing { Icon::Pause } else { Icon::Play };
    if btn(ui, &mut x, "play", play_icon, app.playing, TEXT_DIM).clicked() {
        app.toggle_play();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "stop", Icon::Stop, false, TEXT_DIM).clicked() {
        app.stop();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "rec", Icon::Record, app.recording, REC).clicked() {
        app.toggle_recording();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "end", Icon::End, false, TEXT_DIM).clicked() {
        app.seek_end();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "loop", Icon::Loop, app.loop_on, TEXT_DIM).clicked() {
        app.toggle_loop();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "metro", Icon::Metro, app.metro_on, TEXT_DIM).clicked() {
        app.toggle_metronome();
        ui.ctx().request_repaint();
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

    let bpm = format!(
        "{:.0}",
        app.project.tempo.bpm_at(arranger_core::time::Tick::ZERO)
    );
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(70.0, fh));
    widgets::field(ui, r, "bpm", "BPM", &bpm, FieldKind::Filled);
    x += 70.0 + 5.0;

    let ts = app.project.meter.ts_at(arranger_core::time::Tick::ZERO);
    let ts_text = format!("{}/{}", ts.numerator, ts.denominator);
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(76.0, fh));
    widgets::field(ui, r, "ts", "拍号", &ts_text, FieldKind::Filled);
    x += 76.0 + 5.0;

    let key = if app.project.key.is_empty() {
        "—"
    } else {
        app.project.key.as_str()
    };
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(82.0, fh));
    widgets::field(ui, r, "key", "调性", key, FieldKind::Filled);
    x += 82.0 + 5.0;

    p.line_segment(
        [pos2(x + 0.5, cy - 10.0), pos2(x + 0.5, cy + 10.0)],
        Stroke::new(1.0, BORDER),
    );
    x += 11.0;

    if btn(
        ui,
        &mut x,
        "undo",
        Icon::Undo,
        !app.undo_stack.is_empty(),
        TEXT_DIM,
    )
    .clicked()
    {
        app.undo();
    }
    if btn(
        ui,
        &mut x,
        "redo",
        Icon::Redo,
        !app.redo_stack.is_empty(),
        TEXT_DIM,
    )
    .clicked()
    {
        app.redo();
    }

    x += 5.0;
    p.line_segment(
        [pos2(x + 0.5, cy - 10.0), pos2(x + 0.5, cy + 10.0)],
        Stroke::new(1.0, BORDER),
    );
    x += 11.0;

    if btn(ui, &mut x, "magnet", Icon::Magnet, true, TEXT_DIM).clicked() {
        app.snap_beats = match app.snap_beats {
            value if value <= 0.25 => 0.5,
            value if value <= 0.5 => 1.0,
            _ => 0.25,
        };
        app.status_hint = format!("吸附：{} 拍", app.snap_beats);
    }
    let snap_text = if app.snap_beats <= 0.25 {
        "1/16"
    } else if app.snap_beats <= 0.5 {
        "1/8"
    } else {
        "1/4"
    };
    let r = Rect::from_min_size(pos2(x + 2.0, fy), Vec2::new(52.0, fh));
    if widgets::plain_field(ui, r, "snap", snap_text).clicked() {
        app.snap_beats = match app.snap_beats {
            value if value <= 0.25 => 0.5,
            value if value <= 0.5 => 1.0,
            _ => 0.25,
        };
        app.status_hint = format!("吸附：{} 拍", app.snap_beats);
    }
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
        .map(|t| t.name.clone())
        .unwrap_or_else(|| "未选中".to_owned());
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
        super::data::color32(track.color),
    );
    text(
        &p,
        pos2(body.left() + 26.0, title_y),
        Align2::LEFT_CENTER,
        &track.name,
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
        (
            "音色",
            super::data::instrument_label(&track.instrument),
            TEXT,
        ),
        (
            "音量",
            format!("{}%", super::data::volume_percent(track.volume)),
            ACCENT,
        ),
        ("声像", super::data::pan_text(track.pan), TEXT),
        (
            "录音准备",
            if track.armed { "ON" } else { "OFF" }.to_owned(),
            if track.armed { REC } else { TEXT_FAINT },
        ),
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

fn midi_popup(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.midi_popup = false;
        return;
    }
    let names = app.midi.devices.clone();
    let selected = app.midi.selected.clone();
    let error = app.midi.error.clone();
    let pos = app.midi_popup_pos;
    let width = 268.0;
    let row_h = 24.0;
    let height = 28.0
        + (names.len().max(1) as f32) * row_h
        + 26.0
        + if error.is_some() { 22.0 } else { 0.0 };
    let mut action: Option<Result<String, ()>> = None;

    egui::Area::new(egui::Id::new("midi_popup_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(&ctx, |ui| {
            let rect = Rect::from_min_size(pos, Vec2::new(width, height));
            ui.set_clip_rect(rect.expand(2.0));
            let pp = ui.painter();
            glow(
                pp,
                rect.translate(Vec2::new(0.0, 4.0)),
                CornerRadius::same(8),
                rgba(0x000000, 0.55),
                12.0,
            );
            pp.rect_filled(rect, CornerRadius::same(7), BG1);
            pp.rect_stroke(
                rect,
                CornerRadius::same(7),
                Stroke::new(1.0, BORDER_HI),
                egui::StrokeKind::Inside,
            );
            text(
                pp,
                pos2(rect.left() + 12.0, rect.top() + 14.0),
                Align2::LEFT_CENTER,
                "MIDI 输入设备",
                fbd(9.5),
                TEXT_FAINT,
                0.6,
            );

            let mut y = rect.top() + 28.0;
            if names.is_empty() {
                text(
                    pp,
                    pos2(rect.left() + 12.0, y + 12.0),
                    Align2::LEFT_CENTER,
                    "没有发现 MIDI 输入",
                    f(10.5),
                    TEXT_FAINT,
                    0.0,
                );
                y += row_h;
            }
            for (index, name) in names.iter().enumerate() {
                let row = Rect::from_min_size(
                    pos2(rect.left() + 6.0, y),
                    Vec2::new(rect.width() - 12.0, row_h),
                );
                let resp =
                    ui.interact(row, ui.scope_id().with(("midi_dev", index)), Sense::click());
                let active = selected.as_deref() == Some(name.as_str());
                if active {
                    pp.rect_filled(row, CornerRadius::same(4), alpha(ACCENT, 0.14));
                } else if resp.hovered() {
                    pp.rect_filled(row, CornerRadius::same(4), HOVER);
                }
                pp.circle_filled(
                    pos2(row.left() + 9.0, row.center().y),
                    2.5,
                    if active { GREEN } else { TEXT_FAINT },
                );
                text_elided(
                    pp,
                    pos2(row.left() + 20.0, row.center().y),
                    Align2::LEFT_CENTER,
                    name,
                    f(10.5),
                    if active || resp.hovered() {
                        TEXT
                    } else {
                        TEXT_DIM
                    },
                    0.0,
                    row.width() - 28.0,
                );
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    action = Some(Ok(name.clone()));
                }
                y += row_h;
            }

            let refresh = Rect::from_min_size(
                pos2(rect.left() + 6.0, y + 2.0),
                Vec2::new(rect.width() - 12.0, row_h),
            );
            let resp = ui.interact(refresh, ui.scope_id().with("midi_refresh"), Sense::click());
            if resp.hovered() {
                pp.rect_filled(refresh, CornerRadius::same(4), HOVER);
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            text(
                pp,
                pos2(refresh.left() + 14.0, refresh.center().y),
                Align2::LEFT_CENTER,
                "↻ 重新扫描设备",
                f(10.5),
                if resp.hovered() { TEXT } else { TEXT_DIM },
                0.0,
            );
            if resp.clicked() {
                action = Some(Err(()));
            }

            if let Some(error) = &error {
                text_elided(
                    pp,
                    pos2(rect.left() + 12.0, rect.bottom() - 12.0),
                    Align2::LEFT_CENTER,
                    error,
                    f(9.0),
                    REC,
                    0.0,
                    rect.width() - 24.0,
                );
            }
        });

    match action {
        Some(Ok(name)) => {
            app.midi.select(&name);
            app.midi_popup = false;
            app.status_hint = match &app.midi.error {
                Some(error) => format!("MIDI：{error}"),
                None => format!("MIDI 输入：{name}"),
            };
        }
        Some(Err(())) => {
            app.midi.refresh();
            app.status_hint = if app.midi.devices.is_empty() {
                "没有发现 MIDI 输入设备".to_owned()
            } else {
                format!("发现 {} 个 MIDI 输入设备", app.midi.devices.len())
            };
        }
        None => {}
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
        pos2(side.left() + 10.0, rect.top() + 13.0),
        Align2::LEFT_CENTER,
        "MIDI 输入",
        f(9.0),
        TEXT_FAINT,
        0.7,
    );

    // 电脑键盘演奏开关。默认关：编曲时 A–; 只作为快捷键/文字输入。
    let kb_toggle = Rect::from_min_size(
        pos2(side.right() - 10.0 - 66.0, rect.top() + 4.0),
        Vec2::new(66.0, 17.0),
    );
    let kb_resp = ui.interact(
        kb_toggle,
        ui.scope_id().with("pc_kbd_toggle"),
        Sense::click(),
    );
    let pc_on = app.computer_keyboard;
    if kb_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    p.rect_filled(
        kb_toggle,
        CornerRadius::same(4),
        if pc_on {
            alpha(ACCENT, 0.16)
        } else if kb_resp.hovered() {
            HOVER
        } else {
            BG2
        },
    );
    p.rect_stroke(
        kb_toggle,
        CornerRadius::same(4),
        Stroke::new(1.0, if pc_on { ACCENT } else { BORDER_HI }),
        egui::StrokeKind::Inside,
    );
    p.circle_filled(
        pos2(kb_toggle.left() + 9.0, kb_toggle.center().y),
        2.2,
        if pc_on { GREEN } else { TEXT_FAINT },
    );
    text(
        &p,
        pos2(kb_toggle.left() + 16.0, kb_toggle.center().y),
        Align2::LEFT_CENTER,
        "电脑键盘",
        f(8.5),
        if pc_on { ACCENT } else { TEXT_DIM },
        0.0,
    );
    if kb_resp.clicked() {
        app.set_computer_keyboard(!pc_on);
        ui.ctx().request_repaint();
    }

    let pick = Rect::from_min_size(
        pos2(side.left() + 10.0, rect.top() + 25.0),
        Vec2::new(side.width() - 20.0, 22.0),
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
    let connected = app.midi.is_connected();
    if connected {
        glow(
            &p,
            Rect::from_center_size(dot, Vec2::splat(5.0)).expand(2.0),
            CornerRadius::same(3),
            alpha(GREEN, 0.7),
            5.0,
        );
    }
    p.circle_filled(dot, 2.5, if connected { GREEN } else { TEXT_FAINT });
    let device_text = app
        .midi
        .selected
        .clone()
        .unwrap_or_else(|| "无设备（点此选择）".to_owned());
    text_elided(
        &p,
        pos2(pick.left() + 21.0, pick.center().y),
        Align2::LEFT_CENTER,
        &device_text,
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
        app.midi_popup = !app.midi_popup;
        app.midi_popup_pos = pos2(
            pick.left(),
            (pick.top() - (app.midi.devices.len().max(1) as f32 * 24.0 + 68.0)).max(8.0),
        );
    }

    // 底部演奏控制条：力度滑杆 + 八度步进。三段固定列宽，不再让文字
    // 和滑杆抢同一条底线。
    let control_y = rect.top() + 51.0;
    let control_cy = control_y + 9.0;
    text(
        &p,
        pos2(side.left() + 10.0, control_cy),
        Align2::LEFT_CENTER,
        "力度",
        f(8.5),
        TEXT_FAINT,
        0.0,
    );
    let mut velocity = app.note_velocity as f32;
    let vel_rect = Rect::from_min_max(
        pos2(side.left() + 31.0, control_cy - 1.5),
        pos2(side.left() + 92.0, control_cy + 1.5),
    );
    widgets::slider(ui, vel_rect, "key_velocity", &mut velocity, 1.0, 127.0);
    app.note_velocity = velocity.round().clamp(1.0, 127.0) as u8;
    text(
        &p,
        pos2(side.left() + 96.0, control_cy),
        Align2::LEFT_CENTER,
        app.note_velocity.to_string(),
        f(8.5),
        TEXT_DIM,
        0.0,
    );

    // 八度：− C4 +，和电脑键盘 Z/X 共用同一个 `shift_octave`。
    let oct = Rect::from_min_size(
        pos2(side.right() - 10.0 - 58.0, control_y),
        Vec2::new(58.0, 18.0),
    );
    p.rect_filled(oct, CornerRadius::same(4), BG2);
    p.rect_stroke(
        oct,
        CornerRadius::same(4),
        Stroke::new(1.0, BORDER_HI),
        egui::StrokeKind::Inside,
    );
    let minus = Rect::from_min_size(oct.min, Vec2::new(18.0, 18.0));
    let plus = Rect::from_min_size(pos2(oct.right() - 18.0, oct.top()), Vec2::new(18.0, 18.0));
    let minus_resp = ui.interact(minus, ui.scope_id().with("oct_down"), Sense::click());
    let plus_resp = ui.interact(plus, ui.scope_id().with("oct_up"), Sense::click());
    for (resp, btn) in [(&minus_resp, minus), (&plus_resp, plus)] {
        if resp.hovered() {
            p.rect_filled(btn, CornerRadius::same(3), HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }
    text(
        &p,
        minus.center(),
        Align2::CENTER_CENTER,
        "−",
        fbd(11.0),
        TEXT_DIM,
        0.0,
    );
    text(
        &p,
        plus.center(),
        Align2::CENTER_CENTER,
        "+",
        fsb(10.5),
        TEXT_DIM,
        0.0,
    );
    text(
        &p,
        oct.center(),
        Align2::CENTER_CENTER,
        format!("C{}", app.octave),
        fsb(8.5),
        TEXT_DIM,
        0.0,
    );
    if minus_resp.clicked() {
        app.shift_octave(-1);
        ui.ctx().request_repaint();
    }
    if plus_resp.clicked() {
        app.shift_octave(1);
        ui.ctx().request_repaint();
    }

    if app.midi_popup {
        midi_popup(app, ui);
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

    for (i, &midi) in whites.iter().enumerate() {
        let r = Rect::from_min_max(
            pos2(area.left() + i as f32 * white_w, area.top()),
            pos2(area.left() + (i + 1) as f32 * white_w, area.bottom()),
        );
        let resp = ui.interact(r, ui.scope_id().with(("wk", midi)), Sense::click());
        let down = app.held_notes.contains(&midi);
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
        // 只在这里触发按下；松开统一由 tick 的全局 primary_down 收尾。
        // 不按单个键的 hover 状态收尾，长按时指针轻微漂移也不会提前 Note Off。
        if resp.is_pointer_button_down_on() && app.mouse_notes.insert(midi) {
            app.note_on(midi, app.note_velocity);
            app.pressed_key = Some((midi, now));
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
        let down = app.held_notes.contains(&midi);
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
        if resp.is_pointer_button_down_on() && app.mouse_notes.insert(midi) {
            app.note_on(midi, app.note_velocity);
            app.pressed_key = Some((midi, now));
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
    let status_text = if app.recording {
        "录音中"
    } else if app.playing {
        "播放中"
    } else {
        "就绪"
    };
    let status_color = if app.recording {
        REC
    } else if app.playing {
        ACCENT
    } else {
        TEXT_FAINT
    };
    if app.playing || app.recording {
        glow(
            &p,
            Rect::from_center_size(led, Vec2::splat(5.0)).expand(2.0),
            CornerRadius::same(3),
            alpha(status_color, 0.7),
            5.0,
        );
    }
    p.circle_filled(led, 2.5, status_color);
    text(
        &p,
        pos2(rect.left() + 21.0, cy),
        Align2::LEFT_CENTER,
        status_text,
        fsb(9.5),
        if app.recording { REC } else { TEXT_DIM },
        0.0,
    );
    let status_w = text_size(&p, status_text, fsb(9.5), 0.0).x;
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
    let audio_text = app.audio_status_text();
    let midi_text = app
        .midi
        .selected
        .clone()
        .unwrap_or_else(|| "MIDI 未连接".to_owned());
    let voice_text = app
        .audio
        .as_ref()
        .map(|audio| format!("v={}", audio.engine.active_voices()))
        .unwrap_or_else(|| "v=0".to_owned());
    let build = if app.audio.is_some() {
        "M2 MIDI"
    } else {
        "NO AUDIO"
    };
    let project_text = format!(
        "{}{}",
        app.project_name(),
        if app.is_dirty() { " *" } else { "" }
    );
    let items = [
        (
            project_text.as_str(),
            f(9.5),
            if app.is_dirty() { ACCENT } else { TEXT_FAINT },
        ),
        (midi_text.as_str(), f(9.5), TEXT_FAINT),
        (audio_text.as_str(), f(9.5), TEXT_FAINT),
        (voice_text.as_str(), f(9.5), TEXT_FAINT),
        (pos_text.as_str(), f(9.5), TEXT_FAINT),
        (build, fbd(9.5), ACCENT),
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
