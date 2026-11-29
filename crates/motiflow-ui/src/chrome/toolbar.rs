//! 工具栏：走带、位置、BPM / 拍号 / 调性、撤销重做、吸附、缩放。

use eframe::egui::{Align2, Color32, CornerRadius, Rect, Stroke, Ui, Vec2};

use motiflow_core::project::Key;

use crate::App;
use crate::data;
use crate::icons::{self, Icon};
use crate::theme::*;
use crate::widgets::{self, FieldKind};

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
            #[cfg(test)]
            crate::probe::record_toolbar(id, r);
            let resp = widgets::icon_button(ui, r, id, icon, active, tint);
            *x += 31.0;
            resp
        };

    if btn(ui, &mut x, "rew", Icon::Start, false, TEXT_DIM).clicked() {
        app.seek_bars(0.0);
        ui.ctx().request_repaint();
    }
    let play_icon = if app.state.playing {
        Icon::Pause
    } else {
        Icon::Play
    };
    if btn(ui, &mut x, "play", play_icon, app.state.playing, TEXT_DIM).clicked() {
        app.toggle_play();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "stop", Icon::Stop, false, TEXT_DIM).clicked() {
        app.stop();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "rec", Icon::Record, app.state.recording, REC).clicked() {
        app.toggle_recording();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "end", Icon::End, false, TEXT_DIM).clicked() {
        app.seek_end();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "loop", Icon::Loop, app.state.loop_on, TEXT_DIM).clicked() {
        app.toggle_loop();
        ui.ctx().request_repaint();
    }
    if btn(
        ui,
        &mut x,
        "metro",
        Icon::Metro,
        app.state.metro_on,
        TEXT_DIM,
    )
    .clicked()
    {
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

    // BPM：连续量，点一下就地输入。
    let bpm = format!(
        "{:.1}",
        app.project().tempo.bpm_at(motiflow_core::time::Tick::ZERO)
    )
    .trim_end_matches(".0")
    .to_owned();
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(70.0, fh));
    if widgets::field(ui, r, "bpm", "BPM", &bpm, FieldKind::Filled).clicked() {
        app.view.menu_open = None;
        app.view.key_popup = None;
        app.view.time_sig_popup = None;
        app.view.value_edit = Some(crate::ValueEdit {
            kind: crate::ValueField::Bpm,
            text: bpm.clone(),
            rect: r,
            focused: false,
        });
    }
    x += 70.0 + 5.0;

    // 拍号：分子（1–32）+ 分母（1/2/4/8/16/32）两个有限维度，走弹层。
    let ts_text = app
        .project()
        .meter
        .ts_at(motiflow_core::time::Tick::ZERO)
        .to_string();
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(76.0, fh));
    if widgets::field(ui, r, "ts", "拍号", &ts_text, FieldKind::Filled).clicked() {
        app.open_time_signature_popup(r);
    }
    x += 76.0 + 5.0;

    // 调性是有限选项（12 根音 × 大小调），所以是下拉不是输入框。
    let key = Key::parse(&app.project().key);
    let key_text = key.map(|key| key.label()).unwrap_or_else(|| "—".to_owned());
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(82.0, fh));
    if widgets::field(ui, r, "key", "调性", &key_text, FieldKind::Filled).clicked() {
        app.view.menu_open = None;
        app.view.value_edit = None;
        app.view.time_sig_popup = None;
        app.view.key_popup = if app.view.key_popup.is_some() {
            None
        } else {
            Some(r)
        };
    }
    x += 82.0 + 5.0;

    // 工程长度：自由整数（小节），点一下就地输入。非破坏语义见 BASELINE_PLAN P1。
    let bars_now = data::project_bars(app.project());
    let bars_text = format!("{bars_now} 小节");
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(78.0, fh));
    if widgets::field(ui, r, "bars", "长度", &bars_text, FieldKind::Filled).clicked() {
        app.view.menu_open = None;
        app.view.key_popup = None;
        app.view.time_sig_popup = None;
        app.view.value_edit = Some(crate::ValueEdit {
            kind: crate::ValueField::Bars,
            // 只把数字放进输入框：单位是字段标签的一部分，不该让用户删。
            text: bars_now.to_string(),
            rect: r,
            focused: false,
        });
    }
    x += 78.0 + 5.0;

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
        app.state.session.can_undo(),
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
        app.state.session.can_redo(),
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

    // 创建模式是编辑工具，和吸附/网格同组；不能混进前面的走带控制。
    // 一个开关管两个编辑区：编排区加空白片段、卷帘里画音符，别另设第二套工具。
    if btn(
        ui,
        &mut x,
        "add_clip",
        Icon::Plus,
        app.view.clip_insert_mode,
        TEXT_DIM,
    )
    .on_hover_text(
        "创建模式：编排区空白单击加空白片段，卷帘里空白单击/拖动画音符；Esc 或再点此按钮退出",
    )
    .clicked()
    {
        app.toggle_create_mode();
        ui.ctx().request_repaint();
    }
    let magnet = btn(
        ui,
        &mut x,
        "magnet",
        Icon::Magnet,
        app.state.snap_enabled,
        TEXT_DIM,
    )
    .on_hover_text(if app.state.snap_enabled {
        "吸附已开启：点击关闭（拖动时保留精确位置）"
    } else {
        "吸附已关闭：点击开启"
    });
    if magnet.clicked() {
        app.toggle_snap();
    }
    let snap_text = data::snap_label(app.state.snap_beats);
    let r = Rect::from_min_size(pos2(x + 2.0, fy), Vec2::new(52.0, fh));
    #[cfg(test)]
    crate::probe::record_toolbar("snap", r);
    if widgets::plain_field(ui, r, "snap", snap_text)
        .on_hover_text("切换吸附网格：1/16 → 1/8 → 1/4；已有音符按 Q 量化")
        .clicked()
    {
        app.cycle_snap_grid();
    }
    x += 54.0;

    // 右侧缩放
    let right = rect.right() - 11.0;
    let value = format!("{:.0}", app.view.bar_w);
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
    widgets::slider(
        ui,
        slider,
        "zoom",
        &mut app.view.bar_w,
        crate::arrange::MIN_BAR_W,
        crate::arrange::MAX_BAR_W,
    );
    let icon_r = Rect::from_center_size(pos2(slider.left() - 6.0 - 5.5, cy), Vec2::splat(11.0));
    icons::draw(&p, Icon::Grid, icon_r, TEXT_FAINT);

    let _ = x;
}
