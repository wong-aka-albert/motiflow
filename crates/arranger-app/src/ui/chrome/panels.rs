//! 左右两栏：活动栏（含齿轮弹层）、浏览器侧栏、检查器。

use std::path::PathBuf;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, Vec2,
};

use crate::ui::App;
use crate::ui::data;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::*;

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
        app.audio_popup = !app.audio_popup;
    }
    if app.audio_popup {
        audio_popup(app, ui, gear);
    }
}

/// 齿轮弹层：当前音频输出的真实状态 + 重启引擎。
///
/// 输出设备的选择还没做（下一批），但这里至少能看到「现在开的是哪个设备」。
/// 之前的实现只写一句「设置面板：UI 演示暂未实现」，等于一个假按钮。
fn audio_popup(app: &mut App, ui: &mut Ui, anchor: Rect) {
    let device = app
        .audio
        .as_ref()
        .map(|audio| audio.engine.device_name().to_owned())
        .unwrap_or_else(|| "未打开".to_owned());
    let sample_rate = app
        .audio
        .as_ref()
        .map(|audio| format!("{} Hz", audio.engine.sample_rate()))
        .unwrap_or_else(|| "—".to_owned());
    let channels = app
        .audio
        .as_ref()
        .map(|audio| format!("{}", audio.engine.channels()))
        .unwrap_or_else(|| "—".to_owned());
    let buffer = app
        .audio_options
        .buffer_size
        .map(|frames| format!("{frames} 帧"))
        .unwrap_or_else(|| "设备默认".to_owned());
    let voices = app
        .audio
        .as_ref()
        .map(|audio| format!("{}", audio.engine.active_voices()))
        .unwrap_or_else(|| "0".to_owned());
    let mut rows = vec![
        ("设备", device),
        ("采样率", sample_rate),
        ("声道", channels),
        ("缓冲", buffer),
        ("声部", voices),
    ];
    if let Some(error) = &app.audio_error {
        rows.push(("错误", error.clone()));
    }

    const PAD: f32 = 10.0;
    const HEAD_H: f32 = 24.0;
    const ROW_H: f32 = 20.0;
    const BTN_H: f32 = 26.0;
    let width = 316.0;
    let height = PAD * 2.0 + HEAD_H + rows.len() as f32 * ROW_H + BTN_H + 8.0;
    let rect = Rect::from_min_size(
        pos2(anchor.right() + 8.0, (anchor.bottom() - height).max(8.0)),
        Vec2::new(width, height),
    );
    let ctx = ui.ctx().clone();
    let mut restart = false;
    egui::Area::new(egui::Id::new("audio_popup_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(&ctx, |ui| {
            ui.set_clip_rect(rect.expand(12.0));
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
            text(
                p,
                pos2(rect.left() + PAD, rect.top() + PAD + 8.0),
                Align2::LEFT_CENTER,
                "音频输出",
                fbd(9.5),
                TEXT_FAINT,
                0.8,
            );
            let mut y = rect.top() + PAD + HEAD_H;
            for (label, value) in &rows {
                text(
                    p,
                    pos2(rect.left() + PAD, y + ROW_H * 0.5),
                    Align2::LEFT_CENTER,
                    label,
                    f(10.0),
                    TEXT_FAINT,
                    0.0,
                );
                text_elided(
                    p,
                    pos2(rect.left() + PAD + 52.0, y + ROW_H * 0.5),
                    Align2::LEFT_CENTER,
                    value,
                    f(10.5),
                    if *label == "错误" { REC } else { TEXT_DIM },
                    0.0,
                    width - PAD * 2.0 - 52.0,
                );
                y += ROW_H;
            }
            let btn = Rect::from_min_size(
                pos2(rect.left() + PAD, y + 4.0),
                Vec2::new(rect.width() - PAD * 2.0, BTN_H),
            );
            let resp = ui.interact(btn, ui.scope_id().with("audio_restart"), Sense::click());
            p.rect_stroke(
                btn,
                CornerRadius::same(5),
                Stroke::new(1.0, BORDER_HI),
                egui::StrokeKind::Inside,
            );
            if resp.hovered() {
                p.rect_filled(btn, CornerRadius::same(5), HOVER);
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            text(
                p,
                btn.center(),
                Align2::CENTER_CENTER,
                "重启音频引擎",
                f(10.5),
                if resp.hovered() { TEXT } else { TEXT_DIM },
                0.0,
            );
            if resp.clicked() {
                restart = true;
            }
        });

    let clicked_inside = ctx
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|pos| rect.contains(pos) || anchor.contains(pos));
    let clicked = ctx.input(|i| i.pointer.any_click());
    if restart {
        app.audio_popup = false;
        app.rebuild_audio();
        app.status_hint = match &app.audio_error {
            Some(err) => format!("音频重启失败：{err}"),
            None => "音频引擎已重启".to_owned(),
        };
        ctx.request_repaint();
    } else if (clicked && !clicked_inside) || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.audio_popup = false;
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
    // 右上角「导入」：音源只有导入之后才进列表（文件菜单里也有同一个入口）。
    let import = Rect::from_min_size(
        pos2(rect.right() - 11.0 - 30.0, rect.top() + 6.0),
        Vec2::new(30.0, 15.0),
    );
    let resp = ui.interact(import, ui.scope_id().with("browser_import"), Sense::click());
    if resp.hovered() {
        p.rect_filled(import, CornerRadius::same(4), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    text(
        &p,
        import.center(),
        Align2::CENTER_CENTER,
        "导入",
        f(9.5),
        if resp.hovered() { TEXT } else { TEXT_FAINT },
        0.0,
    );
    if resp.clicked() {
        app.open_import_dialog();
    }

    let mut y = rect.top() + head_h;
    let nx = rect.left() + 5.0;
    let nw = rect.width() - 10.0;

    let current = app
        .selected_track
        .and_then(|index| app.project.tracks.get(index))
        .map(|track| track.instrument.clone());
    let in_use = match &current {
        Some(arranger_core::project::Instrument::Sfizz { sfz_path }) => Some(sfz_path.clone()),
        _ => None,
    };
    // 列表要「画」也要「改 app」，先拷出绘制需要的最小数据。
    let entries: Vec<(String, PathBuf, f32)> = app
        .instruments
        .entries
        .iter()
        .map(|entry| (entry.name.clone(), entry.path.clone(), entry.gain_db))
        .collect();

    text(
        &p,
        pos2(nx + 8.0, y + 11.5),
        Align2::LEFT_CENTER,
        "已导入",
        fsb(11.0),
        TEXT_DIM,
        0.0,
    );
    text(
        &p,
        pos2(nx + nw - 8.0, y + 11.5),
        Align2::RIGHT_CENTER,
        entries.len().to_string(),
        f(9.0),
        TEXT_FAINT,
        0.0,
    );
    y += 23.0;

    if entries.is_empty() {
        let hint = "还没有导入音源。
点右上角「导入」，或 文件 → 导入音源…
填一个 .sfz 文件，或装音色的目录。

没有音源的轨道照常显示，但不会发声。";
        wrapped(
            &p,
            Rect::from_min_max(pos2(nx + 5.0, y + 3.0), pos2(nx + nw - 5.0, rect.bottom())),
            hint,
            f(10.0),
            TEXT_FAINT,
            16.5,
        );
    }

    let mut load: Option<PathBuf> = None;
    let mut remove: Option<PathBuf> = None;
    let mut regrade: Option<(PathBuf, f32)> = None;
    for (index, (name, path, gain_db)) in entries.iter().enumerate() {
        let r = Rect::from_min_size(pos2(nx, y), Vec2::new(nw, 23.0));
        // 右侧两个热区：增益片（可拖）和最右的 ×（取消登记）。名字区才是点击区。
        let close = Rect::from_center_size(pos2(r.right() - 12.0, r.center().y), Vec2::splat(14.0));
        let chip = Rect::from_min_size(
            pos2(close.left() - 6.0 - 46.0, r.center().y - 9.0),
            Vec2::new(46.0, 18.0),
        );
        let name_rect = Rect::from_min_max(r.min, pos2(chip.left() - 4.0, r.max.y));
        let resp = ui.interact(name_rect, ui.scope_id().with(("bi", index)), Sense::click());
        let chip_resp = ui.interact(
            chip,
            ui.scope_id().with(("bgain", index)),
            Sense::click_and_drag(),
        );
        let close_resp = ui.interact(close, ui.scope_id().with(("birm", index)), Sense::click());
        let used = in_use.as_ref().is_some_and(|in_use| in_use == path);
        let cursor = app.selected_browser == Some((0, index));
        let hot = resp.hovered() || close_resp.hovered() || chip_resp.hovered();
        if used {
            p.rect_filled(r, CornerRadius::same(4), alpha(ACCENT, 0.14));
            p.circle_filled(pos2(r.left() + 9.0, r.center().y), 2.5, ACCENT);
        } else if cursor || hot {
            p.rect_filled(r, CornerRadius::same(4), HOVER);
        }
        // 登记过的路径可能已经不在磁盘上（音色库挪走了）：标红但仍然留在列表里。
        let missing = !path.is_file();
        let color = if missing {
            REC
        } else if used {
            ACCENT
        } else if hot {
            TEXT
        } else {
            TEXT_DIM
        };
        text_elided(
            &p,
            pos2(r.left() + 19.0, r.center().y),
            Align2::LEFT_CENTER,
            name,
            f(11.0),
            color,
            0.0,
            name_rect.width() - 22.0,
        );

        // 音源增益：属于音源本身，所以放在音源列表里，不放进轨道检查器。
        if chip_resp.hovered() || chip_resp.dragged() {
            p.rect_filled(chip, CornerRadius::same(3), BG0);
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        text(
            &p,
            chip.center(),
            Align2::CENTER_CENTER,
            data::gain_text(data::db_to_gain(*gain_db)),
            f(9.5),
            if gain_db.abs() < 0.05 {
                TEXT_FAINT
            } else {
                GREEN
            },
            0.0,
        );
        // 拖动按增量改（0.25 dB/px）：单击不会把值一下甩到 +36，
        // 双击回 0 dB。增益只写登记表一处。
        if chip_resp.double_clicked() {
            regrade = Some((path.clone(), 0.0));
        } else if chip_resp.dragged() {
            let delta = chip_resp.drag_delta().x * 0.25;
            if delta.abs() > 0.0 {
                regrade = Some((path.clone(), gain_db + delta));
            }
        }

        if close_resp.hovered() || resp.hovered() {
            ui.ctx().set_cursor_icon(if close_resp.hovered() {
                CursorIcon::PointingHand
            } else {
                CursorIcon::Default
            });
        }
        if close_resp.hovered() {
            text(
                &p,
                close.center(),
                Align2::CENTER_CENTER,
                "×",
                f(11.0),
                TEXT,
                0.0,
            );
        }
        if close_resp.clicked() {
            remove = Some(path.clone());
        } else if resp.clicked() {
            app.selected_browser = Some((0, index));
            // 同名音色很多（`X.sfz` / `X (NoFX).sfz`），点一下给出真实路径。
            app.status_hint = if missing {
                format!("文件不在了：{}", path.display())
            } else {
                format!("双击加载到轨道：{}", path.display())
            };
            if resp.double_clicked() {
                load = Some(path.clone());
            }
        }
        y += 23.0;
    }

    if let Some((path, db)) = regrade {
        app.set_instrument_gain(&path, db);
    }
    if let Some(path) = remove {
        app.remove_instrument(&path);
    }
    if let Some(path) = load {
        app.load_patch(&path);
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
            "点一条轨道头，这里显示音色、音量、声像。
音源增益在左侧浏览器里调。",
            f(10.5),
            TEXT_FAINT,
            18.9,
        );
        return;
    };
    let Some(track) = app.project.tracks.get(ti) else {
        return;
    };
    let (name, color, instrument, volume, pan, armed, loaded) = (
        track.name.clone(),
        track.color,
        data::instrument_label(&track.instrument),
        track.volume,
        track.pan,
        track.armed,
        track.instrument.is_loaded(),
    );

    let title_y = body.top() + 9.0 + 8.0;
    p.rect_filled(
        Rect::from_min_size(pos2(body.left() + 11.0, title_y - 4.0), Vec2::splat(8.0)),
        CornerRadius::same(2),
        data::color32(color),
    );
    text(
        &p,
        pos2(body.left() + 26.0, title_y),
        Align2::LEFT_CENTER,
        &name,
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

    let mut y = sep_y + 10.0;
    // 没挂音源时把「未加载音源」画淡一点，别让人以为这一轨已经能出声了。
    simple_row(
        &p,
        body,
        y,
        "音色",
        &instrument,
        if loaded { TEXT } else { TEXT_FAINT },
    );
    y += 25.0;

    // 音量：整行可点/可拖，双击回到 100%。
    let volume_rect = mix_row_rect(body, y);
    let volume_resp = ui.interact(
        volume_rect,
        ui.scope_id().with("ins_volume"),
        Sense::click_and_drag(),
    );
    mix_row(
        &p,
        volume_rect,
        "音量",
        &format!("{}%", data::volume_percent(volume)),
        ACCENT,
        Some((0.0, volume)),
    );
    if volume_resp.hovered() || volume_resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    if volume_resp.double_clicked() {
        app.push_undo();
        app.set_track_volume(ti, 1.0);
    } else if (volume_resp.dragged() || volume_resp.clicked())
        && let Some(ptr) = volume_resp.interact_pointer_pos()
    {
        if volume_resp.drag_started() || volume_resp.clicked() {
            app.push_undo();
        }
        let t = ((ptr.x - volume_rect.left()) / volume_rect.width().max(1.0)).clamp(0.0, 1.0);
        app.set_track_volume(ti, t);
    }
    y += 25.0;

    // 声像：中线为居中，左右各一半。
    let pan_rect = mix_row_rect(body, y);
    let pan_resp = ui.interact(
        pan_rect,
        ui.scope_id().with("ins_pan"),
        Sense::click_and_drag(),
    );
    mix_row(
        &p,
        pan_rect,
        "声像",
        &data::pan_text(pan),
        TEXT,
        Some((0.5, (pan + 1.0) * 0.5)),
    );
    if pan_resp.hovered() || pan_resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    if pan_resp.double_clicked() {
        app.push_undo();
        app.set_track_pan(ti, 0.0);
    } else if (pan_resp.dragged() || pan_resp.clicked())
        && let Some(ptr) = pan_resp.interact_pointer_pos()
    {
        if pan_resp.drag_started() || pan_resp.clicked() {
            app.push_undo();
        }
        let t = ((ptr.x - pan_rect.left()) / pan_rect.width().max(1.0)).clamp(0.0, 1.0);
        app.set_track_pan(ti, t * 2.0 - 1.0);
    }
    y += 25.0;

    simple_row(
        &p,
        body,
        y,
        "录音准备",
        if armed { "ON" } else { "OFF" },
        if armed { REC } else { TEXT_FAINT },
    );
}

/// 检查器里一行「标签 + 值」的只读行。
fn simple_row(p: &egui::Painter, body: Rect, y: f32, label: &str, value: &str, color: Color32) {
    text(
        p,
        pos2(body.left() + 11.0, y + 7.5),
        Align2::LEFT_CENTER,
        label,
        f(11.0),
        TEXT_FAINT,
        0.0,
    );
    text(
        p,
        pos2(body.right() - 11.0, y + 7.5),
        Align2::RIGHT_CENTER,
        value,
        f(11.0),
        color,
        0.0,
    );
}

/// 可调参数行的命中/绘制矩形。
fn mix_row_rect(body: Rect, y: f32) -> Rect {
    Rect::from_min_size(
        pos2(body.left() + 6.0, y - 3.0),
        Vec2::new(body.width() - 12.0, 22.0),
    )
}

/// 可调参数行：背景填充条 + 标签 + 值。`fill` 是 (起点, 终点) 的 0..1 比例。
fn mix_row(
    p: &egui::Painter,
    rect: Rect,
    label: &str,
    value: &str,
    color: Color32,
    fill: Option<(f32, f32)>,
) {
    p.rect_filled(rect, CornerRadius::same(4), BG0);
    if let Some((from, to)) = fill {
        let (a, b) = if from <= to { (from, to) } else { (to, from) };
        if b - a > 0.002 {
            p.rect_filled(
                Rect::from_min_max(
                    pos2(rect.left() + rect.width() * a, rect.top() + 1.5),
                    pos2(rect.left() + rect.width() * b, rect.bottom() - 1.5),
                ),
                CornerRadius::same(3),
                alpha(color, 0.24),
            );
        }
    }
    text(
        p,
        pos2(rect.left() + 7.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        f(11.0),
        TEXT_FAINT,
        0.0,
    );
    text(
        p,
        pos2(rect.right() - 7.0, rect.center().y),
        Align2::RIGHT_CENTER,
        value,
        f(11.0),
        color,
        0.0,
    );
}
