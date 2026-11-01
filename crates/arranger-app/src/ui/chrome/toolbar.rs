//! 工具栏：走带、位置、BPM / 拍号 / 调性、撤销重做、吸附、缩放。

use eframe::egui::{Align2, Color32, CornerRadius, Rect, Stroke, Ui, Vec2};

use crate::ui::App;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::*;
use crate::ui::widgets::{self, FieldKind};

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
