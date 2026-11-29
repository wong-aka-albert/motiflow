//! 设置面板：输出设备、缓冲、主输出推子、限幅器。
//!
//! 全部是真实控件，没有一个装饰：
//! - 设备行点了就切设备（重建引擎），切失败会自动回退选择；
//! - 缓冲点了就重建引擎；
//! - 推子和开关立刻下发到音频线程，松手时写进 `settings.json`。
//!
//! 设置是**应用级**的，不进工程文件：换工程不会把输出设备换掉。

use eframe::egui::{self, Align2, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, Vec2};
use std::path::Path;

use crate::menu;
use crate::theme::*;
use crate::widgets;
use crate::{App, AudioOperation, data};
use motiflow_workspace::storage;

const WIDTH: f32 = 452.0;
const PAD: f32 = 14.0;
const HEAD_H: f32 = 28.0;
const SECT_H: f32 = 24.0;
const DEV_ROW_H: f32 = 21.0;
const CHIP_H: f32 = 24.0;
const BTN_H: f32 = 26.0;
const ROW_H: f32 = 26.0;
/// 限幅器那一行：开关 16px + 上下各留 4px。
const LIMITER_H: f32 = 24.0;
const SEP: f32 = 8.0;
/// 设备列表最多显示几行，多出来的用滚轮。
const MAX_DEVICE_ROWS: usize = 6;
/// MIDI 设备列表最多显示几行，多出来的用滚轮。
const MAX_MIDI_ROWS: usize = 4;

pub fn settings_window(app: &mut App, ui: &mut Ui, anchor: Rect) {
    let device_rows = app.state.out_devices.len().clamp(1, MAX_DEVICE_ROWS);
    let midi_total = app.state.midi.devices.len();
    let midi_list_h = super::keyboard::midi_list_height(midi_total, MAX_MIDI_ROWS);
    let has_error = app.state.audio_error.is_some();
    // 每一项都必须和下面的绘制序列一一对应：漏一项不是「紧一点」，是整行被裁掉。
    // 上一版就是这样丢了采样率那排 chip 和整个限幅器。
    let height = PAD * 2.0
        + HEAD_H
        + SECT_H
        + device_rows as f32 * DEV_ROW_H
        + 4.0
        + CHIP_H
        + 4.0
        + CHIP_H
        + 18.0
        + if has_error { 18.0 } else { 0.0 }
        + 6.0
        + BTN_H
        + SEP
        + 1.0
        + SEP
        + SECT_H
        + ROW_H
        + ROW_H
        + SEP
        + 1.0
        + SEP
        + SECT_H
        + midi_list_h
        + SEP
        + 1.0
        + SEP
        + SECT_H
        + ROW_H
        + ROW_H
        + ROW_H
        + 6.0
        + ROW_H
        + LIMITER_H
        + PAD;
    let rect = Rect::from_min_size(
        pos2(anchor.right() + 8.0, (anchor.bottom() - height).max(8.0)),
        Vec2::new(WIDTH, height),
    );
    record("panel", rect);
    let ctx = ui.ctx().clone();
    let mut close = false;

    egui::Area::new(egui::Id::new("settings_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(&ctx, |ui| {
            ui.set_clip_rect(rect.expand(12.0));
            let p = ui.painter().clone();
            glow(
                &p,
                rect.translate(Vec2::new(0.0, 4.0)),
                CornerRadius::same(9),
                rgba(0x000000, 0.6),
                14.0,
            );
            p.rect_filled(rect, CornerRadius::same(8), BG1);
            p.rect_stroke(
                rect,
                CornerRadius::same(8),
                Stroke::new(1.0, BORDER_HI),
                egui::StrokeKind::Inside,
            );
            let left = rect.left() + PAD;
            let right = rect.right() - PAD;
            let inner_w = (right - left).max(1.0);

            // ---- 标题
            text(
                &p,
                pos2(left, rect.top() + PAD + 9.0),
                Align2::LEFT_CENTER,
                "设置",
                fbd(12.5),
                TEXT,
                0.0,
            );
            let close_rect = Rect::from_center_size(
                pos2(right - 8.0, rect.top() + PAD + 9.0),
                Vec2::splat(20.0),
            );
            let close_resp = ui.interact(
                close_rect,
                ui.scope_id().with("settings_close"),
                Sense::click(),
            );
            if close_resp.hovered() {
                p.rect_filled(close_rect, CornerRadius::same(4), HOVER);
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            let cross = close_rect.center();
            let arm = 4.0;
            let cross_color = if close_resp.hovered() { TEXT } else { TEXT_DIM };
            p.line_segment(
                [
                    pos2(cross.x - arm, cross.y - arm),
                    pos2(cross.x + arm, cross.y + arm),
                ],
                Stroke::new(1.4, cross_color),
            );
            p.line_segment(
                [
                    pos2(cross.x - arm, cross.y + arm),
                    pos2(cross.x + arm, cross.y - arm),
                ],
                Stroke::new(1.4, cross_color),
            );
            if close_resp.clicked() {
                close = true;
            }

            let mut y = rect.top() + PAD + HEAD_H;

            // ---- 音频输出
            section_label(&p, left, y, "音频输出");
            y += SECT_H;

            let current_device = app
                .state
                .audio
                .as_ref()
                .map(|audio| audio.engine.device_name().to_owned())
                .or_else(|| app.state.settings.device().map(str::to_owned));
            if app.state.out_devices.is_empty() {
                record(
                    "device_list",
                    Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, DEV_ROW_H)),
                );
                text_elided(
                    &p,
                    pos2(left, y + DEV_ROW_H * 0.5),
                    Align2::LEFT_CENTER,
                    "没有枚举到输出设备",
                    f(10.5),
                    REC,
                    0.0,
                    inner_w,
                );
                y += DEV_ROW_H;
            } else {
                let visible = app.state.out_devices.len().min(MAX_DEVICE_ROWS);
                let list = Rect::from_min_size(
                    pos2(left, y),
                    Vec2::new(inner_w, visible as f32 * DEV_ROW_H),
                );
                record("device_list", list);
                // 设备多到放不下时滚轮翻列表；列表外面不劫持滚轮。
                if app.state.out_devices.len() > MAX_DEVICE_ROWS
                    && ui
                        .ctx()
                        .pointer_hover_pos()
                        .is_some_and(|pos| list.contains(pos))
                {
                    let delta = ui.input(|i| i.smooth_scroll_delta.y);
                    let max = (app.state.out_devices.len() - MAX_DEVICE_ROWS) as f32 * DEV_ROW_H;
                    app.view.settings_scroll = (app.view.settings_scroll - delta).clamp(0.0, max);
                }
                let p = ui.painter().with_clip_rect(list);
                let first = (app.view.settings_scroll / DEV_ROW_H).floor() as usize;
                let offset = app.view.settings_scroll - first as f32 * DEV_ROW_H;
                for row in 0..=visible {
                    let index = first + row;
                    if index >= app.state.out_devices.len() {
                        break;
                    }
                    let device = app.state.out_devices[index].clone();
                    let row_rect = Rect::from_min_size(
                        pos2(left, y + row as f32 * DEV_ROW_H - offset),
                        Vec2::new(inner_w, DEV_ROW_H),
                    );
                    let resp = ui.interact(
                        row_rect,
                        ui.scope_id().with(("settings_device", index)),
                        Sense::click(),
                    );
                    let active = current_device.as_deref() == Some(device.name.as_str());
                    if resp.hovered() {
                        p.rect_filled(row_rect, CornerRadius::same(4), HOVER);
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let dot = pos2(row_rect.left() + 8.0, row_rect.center().y);
                    if active {
                        p.circle_filled(dot, 3.4, ACCENT);
                        p.circle_stroke(dot, 5.4, Stroke::new(1.0, alpha(ACCENT, 0.45)));
                    } else {
                        p.circle_stroke(dot, 3.4, Stroke::new(1.0, TEXT_FAINT));
                    }
                    let tag_w = if device.is_default { 40.0 } else { 0.0 };
                    text_elided(
                        &p,
                        pos2(row_rect.left() + 22.0, row_rect.center().y),
                        Align2::LEFT_CENTER,
                        &device.name,
                        f(10.5),
                        if active { TEXT } else { TEXT_DIM },
                        0.0,
                        inner_w - 22.0 - tag_w,
                    );
                    if device.is_default {
                        text(
                            &p,
                            pos2(row_rect.right() - 4.0, row_rect.center().y),
                            Align2::RIGHT_CENTER,
                            "系统默认",
                            f(9.0),
                            TEXT_FAINT,
                            0.0,
                        );
                    }
                    if resp.clicked() {
                        app.select_output_device(&device);
                    }
                }
                y += visible as f32 * DEV_ROW_H;
            }

            // ---- 缓冲
            y += 4.0;
            record(
                "buffer",
                Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, CHIP_H)),
            );
            text(
                &p,
                pos2(left, y + CHIP_H * 0.5),
                Align2::LEFT_CENTER,
                "缓冲",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
            let mut cx = left + 42.0;
            let choices = std::iter::once(None).chain(storage::BUFFER_CHOICES.map(Some));
            for choice in choices {
                let label = match choice {
                    None => "默认".to_owned(),
                    Some(frames) => frames.to_string(),
                };
                let w = if choice.is_none() { 44.0 } else { 48.0 };
                let chip = Rect::from_min_size(pos2(cx, y), Vec2::new(w, CHIP_H));
                let active = app.state.settings.buffer_size() == choice;
                if widgets::mini(ui, chip, ("settings_buf", choice), &label, active, ACCENT)
                    .clicked()
                {
                    app.select_buffer_size(choice);
                }
                cx += w + 6.0;
            }
            y += CHIP_H + 4.0;

            // ---- 采样率
            record(
                "rate",
                Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, CHIP_H)),
            );
            text(
                &p,
                pos2(left, y + CHIP_H * 0.5),
                Align2::LEFT_CENTER,
                "采样率",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
            let mut cx = left + 42.0;
            let choices = std::iter::once(None).chain(storage::SAMPLE_RATE_CHOICES.map(Some));
            for choice in choices {
                let label = match choice {
                    None => "默认".to_owned(),
                    Some(rate) => format!("{}k", rate / 1000),
                };
                let w = if choice.is_none() { 44.0 } else { 40.0 };
                let chip = Rect::from_min_size(pos2(cx, y), Vec2::new(w, CHIP_H));
                let active = app.state.settings.sample_rate() == choice;
                if widgets::mini(ui, chip, ("settings_rate", choice), &label, active, ACCENT)
                    .clicked()
                {
                    app.select_sample_rate(choice);
                }
                cx += w + 6.0;
            }
            y += CHIP_H + 4.0;

            // ---- 引擎状态
            let status = match &app.state.audio {
                Some(audio) => format!(
                    "{} kHz · {} 声道 · {} 声部 · 缓冲 {}",
                    audio.engine.sample_rate() as f32 / 1000.0,
                    audio.engine.channels(),
                    audio.engine.active_voices(),
                    match app.state.settings.buffer_size() {
                        Some(frames) => format!("{frames} 帧"),
                        None => "设备默认".to_owned(),
                    }
                ),
                None if app.audio_is_loading() => {
                    "正在后台加载音源并重建引擎；界面可以继续操作".to_owned()
                }
                None => "音频引擎没打开".to_owned(),
            };
            text_elided(
                &p,
                pos2(left, y + 9.0),
                Align2::LEFT_CENTER,
                &status,
                f(9.5),
                TEXT_FAINT,
                0.0,
                inner_w,
            );
            y += 18.0;
            if let Some(error) = &app.state.audio_error {
                text_elided(
                    &p,
                    pos2(left, y + 9.0),
                    Align2::LEFT_CENTER,
                    format!("错误：{error}"),
                    f(9.5),
                    REC,
                    0.0,
                    inner_w,
                );
                y += 18.0;
            }

            // ---- 重启引擎
            y += 6.0;
            let btn = Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, BTN_H));
            record("restart", btn);
            let resp = ui.interact(btn, ui.scope_id().with("settings_restart"), Sense::click());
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
                &p,
                btn.center(),
                Align2::CENTER_CENTER,
                "重启音频引擎",
                f(10.5),
                if resp.hovered() { TEXT } else { TEXT_DIM },
                0.0,
            );
            if resp.clicked() {
                app.restart_audio_with(AudioOperation::ManualRestart);
            }
            y += BTN_H + SEP;

            // ---- 分隔线
            p.line_segment(
                [pos2(left, y + 0.5), pos2(right, y + 0.5)],
                Stroke::new(1.0, BORDER),
            );
            y += 1.0 + SEP;

            // ---- 主输出
            section_label(&p, left, y, "主输出");
            y += SECT_H;

            let fader_w = (inner_w - 70.0 - 62.0).max(40.0);
            let fader = Rect::from_center_size(
                pos2(left + 70.0 + fader_w * 0.5, y + ROW_H * 0.5),
                Vec2::new(fader_w, 9.0),
            );
            record("master", fader);
            text(
                &p,
                pos2(left, y + ROW_H * 0.5),
                Align2::LEFT_CENTER,
                "音量",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
            let resp = widgets::slider(
                ui,
                fader,
                "settings_master",
                app.state.settings.master_gain_mut(),
                storage::MASTER_MIN,
                storage::MASTER_MAX,
            );
            // 只认左键：egui 的 `dragged()`/`drag_stopped()` 不区分按键，
            // 中键在滑杆上按一下就会被当成「拖完了」，把设置提前落盘。
            // 中键点一下之后主键还按着时，`dragging` 由滑杆自己记着，继续跟手。
            if resp.dragging {
                let gain = app.state.settings.master_gain();
                app.set_master_gain(gain);
            }
            if resp.response.double_clicked() {
                app.set_master_gain(motiflow_audio::DEFAULT_MASTER_GAIN);
                app.save_settings();
            } else if resp.released || resp.response.clicked() {
                app.save_settings();
            }
            resp.response.on_hover_text("拖动调整总音量 · 双击复位");
            text(
                &p,
                pos2(right, y + ROW_H * 0.5),
                Align2::RIGHT_CENTER,
                data::db_text(app.state.settings.master_gain()),
                fmono(10.5),
                TEXT,
                0.0,
            );
            y += ROW_H;

            // ---- 节拍器音量（和主输出同款推子，只是不进撤销层）
            let metro_fader = Rect::from_center_size(
                pos2(left + 70.0 + fader_w * 0.5, y + ROW_H * 0.5),
                Vec2::new(fader_w, 9.0),
            );
            record("metro", metro_fader);
            text(
                &p,
                pos2(left, y + ROW_H * 0.5),
                Align2::LEFT_CENTER,
                "节拍器",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
            let metro_before = app.state.settings.metro_gain();
            let resp = widgets::slider(
                ui,
                metro_fader,
                "settings_metro",
                app.state.settings.metro_gain_mut(),
                0.0,
                1.0,
            );
            let dragged = resp.dragging;
            let released = resp.released;
            let clicked = resp.response.clicked();
            if dragged || clicked {
                let gain = app.state.settings.metro_gain();
                app.set_metronome_gain(gain);
            }
            if resp.response.double_clicked() {
                app.set_metronome_gain(storage::DEFAULT_METRO_GAIN);
                app.save_settings();
            } else if (released || clicked)
                && (app.state.settings.metro_gain() - metro_before).abs() > 1e-6
            {
                app.save_settings();
            }
            resp.response.on_hover_text("节拍器音量 · 双击回默认");
            text(
                &p,
                pos2(right, y + ROW_H * 0.5),
                Align2::RIGHT_CENTER,
                format!("{:.0}%", app.state.settings.metro_gain() * 100.0),
                fmono(10.5),
                TEXT,
                0.0,
            );
            y += ROW_H;

            // ---- MIDI 输入（和底部键盘的弹层是同一份列表）
            y += SEP;
            p.line_segment(
                [pos2(left, y + SEP * 0.5), pos2(right, y + SEP * 0.5)],
                Stroke::new(1.0, BORDER),
            );
            y += 1.0 + SEP;
            section_label(&p, left, y, "MIDI 输入");
            y += SECT_H;
            let list = Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, midi_list_h));
            record("midi", list);
            let mut midi_scroll = app.view.settings_midi_scroll;
            if let Some(pick) = super::keyboard::midi_device_rows(
                app,
                ui,
                &ui.painter().clone(),
                list,
                "settings_midi",
                MAX_MIDI_ROWS,
                &mut midi_scroll,
            ) {
                super::keyboard::apply_midi_pick(app, pick);
            }
            app.view.settings_midi_scroll = midi_scroll;
            y += list.height();

            // ---- 录音输入
            y += SEP;
            p.line_segment(
                [pos2(left, y + SEP * 0.5), pos2(right, y + SEP * 0.5)],
                Stroke::new(1.0, BORDER),
            );
            y += 1.0 + SEP;
            section_label(&p, left, y, "录音");
            y += SECT_H;

            app.ensure_input_devices();
            let input_current = app.state.settings.input_device().map(str::to_owned);
            let input_label = input_current.as_deref().unwrap_or("系统默认");
            let input_row = Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, ROW_H));
            record("record_input", input_row);
            text(
                &p,
                pos2(left, y + ROW_H * 0.5),
                Align2::LEFT_CENTER,
                "输入",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
            let combo_rect = Rect::from_min_max(pos2(left + 42.0, input_row.top()), input_row.max);
            // 自绘字段 + 统一弹层：egui 的 ComboBox 会在这里长出一块表单控件，
            // 和面板里其它自绘行不是一个长相。
            let combo_resp = ui.interact(
                combo_rect,
                ui.scope_id().with("settings_record_input"),
                Sense::click(),
            );
            let field_hot = combo_resp.hovered();
            if field_hot {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            p.rect_filled(combo_rect, CornerRadius::same(5), BG2);
            p.rect_stroke(
                combo_rect,
                CornerRadius::same(5),
                Stroke::new(1.0, if field_hot { BORDER_HI } else { BORDER }),
                egui::StrokeKind::Inside,
            );
            let caret = pos2(combo_rect.right() - 11.0, combo_rect.center().y);
            let caret_color = if field_hot { TEXT } else { TEXT_DIM };
            p.line_segment(
                [
                    pos2(caret.x - 3.0, caret.y - 1.5),
                    pos2(caret.x, caret.y + 1.5),
                ],
                Stroke::new(1.2, caret_color),
            );
            p.line_segment(
                [
                    pos2(caret.x, caret.y + 1.5),
                    pos2(caret.x + 3.0, caret.y - 1.5),
                ],
                Stroke::new(1.2, caret_color),
            );
            text_elided(
                &p,
                pos2(combo_rect.left() + 8.0, combo_rect.center().y),
                Align2::LEFT_CENTER,
                if app.state.in_devices.is_empty() {
                    "没有枚举到输入设备"
                } else {
                    input_label
                },
                f(10.5),
                if app.state.in_devices.is_empty() {
                    TEXT_FAINT
                } else {
                    TEXT
                },
                0.0,
                (combo_rect.width() - 26.0).max(0.0),
            );
            let mut selected: Option<Option<String>> = None;
            menu::dropdown(&combo_resp, 268.0, |ui| {
                menu::heading(ui, "录音输入");
                if menu::check(ui, "系统默认", input_current.is_none()).clicked() {
                    selected = Some(None);
                    ui.close();
                }
                for device in &app.state.in_devices {
                    let on = input_current.as_deref() == Some(device.name.as_str());
                    if menu::check(ui, &device.name, on).clicked() {
                        selected = Some(Some(device.name.clone()));
                        ui.close();
                    }
                }
            });
            if let Some(selected) = selected {
                app.state.settings.set_input_device(selected);
                app.save_settings();
            }
            y += ROW_H;

            // ---- 预备拍
            let count_row = Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, ROW_H));
            record("record_count_in", count_row);
            text(
                &p,
                pos2(left, y + ROW_H * 0.5),
                Align2::LEFT_CENTER,
                "预备拍",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
            let mut cx = left + 52.0;
            for bars in storage::COUNT_IN_CHOICES {
                let label = match bars {
                    0 => "关".to_owned(),
                    1 => "1 小节".to_owned(),
                    n => format!("{n} 小节"),
                };
                let w = if bars == 0 { 34.0 } else { 54.0 };
                let chip = Rect::from_min_size(pos2(cx, y + 4.0), Vec2::new(w, 18.0));
                if widgets::mini(
                    ui,
                    chip,
                    ("settings_count_in", bars),
                    &label,
                    app.state.settings.count_in_bars() == bars,
                    ACCENT,
                )
                .clicked()
                {
                    app.state.settings.set_count_in_bars(bars);
                    app.save_settings();
                }
                cx += w + 5.0;
            }
            y += ROW_H;

            // ---- 延迟补偿
            let offset_row = Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, ROW_H));
            record("record_offset", offset_row);
            text(
                &p,
                pos2(left, y + ROW_H * 0.5),
                Align2::LEFT_CENTER,
                "补偿",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
            let mut cx = left + 52.0;
            for ms in [-100, -50, 0, 50, 100] {
                let label = if ms == 0 {
                    "0".to_owned()
                } else {
                    format!("{ms:+}")
                };
                let w = 42.0;
                let chip = Rect::from_min_size(pos2(cx, y + 4.0), Vec2::new(w, 18.0));
                if widgets::mini(
                    ui,
                    chip,
                    ("settings_record_offset", ms),
                    &label,
                    app.state.settings.record_offset_ms() == ms,
                    ACCENT,
                )
                .clicked()
                {
                    app.state.settings.set_record_offset_ms(ms);
                    app.save_settings();
                }
                cx += w + 4.0;
            }
            text(
                &p,
                pos2(right, y + ROW_H * 0.5),
                Align2::RIGHT_CENTER,
                format!("{} ms", app.state.settings.record_offset_ms()),
                fmono(9.0),
                TEXT_DIM,
                0.0,
            );
            y += ROW_H;

            // ---- 音源目录（导入对话框的起始位置；「扫描」把它整个登记一遍）
            y += 6.0;
            let sfz_dir = app.state.settings.instrument_dir().map(Path::to_path_buf);
            record(
                "sfz_dir",
                Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, ROW_H)),
            );
            text(
                &p,
                pos2(left, y + ROW_H * 0.5),
                Align2::LEFT_CENTER,
                "音源目录",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
            let dir_text = sfz_dir
                .as_ref()
                .map(|dir| dir.display().to_string())
                .unwrap_or_else(|| "未设置（导入时用自带音色目录）".to_owned());
            let select = Rect::from_min_size(pos2(right - 42.0, y + 4.0), Vec2::new(42.0, 18.0));
            let text_w =
                (inner_w - 66.0 - 46.0 - if sfz_dir.is_some() { 40.0 } else { 0.0 }).max(40.0);
            text_elided(
                &p,
                pos2(left + 62.0, y + ROW_H * 0.5),
                Align2::LEFT_CENTER,
                &dir_text,
                f(9.0),
                if sfz_dir.is_some() {
                    TEXT_DIM
                } else {
                    TEXT_FAINT
                },
                0.0,
                text_w,
            );
            if widgets::mini(ui, select, "settings_sfz_dir", "选择…", false, ACCENT).clicked()
                && let Some(dir) =
                    crate::dialogs::pick_instrument_dir(app.state.settings.instrument_dir())
            {
                app.state.settings.set_instrument_dir(Some(dir.clone()));
                app.save_settings();
                app.view.status_hint = format!("音源目录：{}", dir.display());
            }
            if let Some(dir) = &sfz_dir {
                let scan = Rect::from_min_size(
                    pos2(right - 42.0 - 4.0 - 34.0, y + 4.0),
                    Vec2::new(34.0, 18.0),
                );
                if widgets::mini(ui, scan, "settings_sfz_scan", "扫描", false, ACCENT).clicked() {
                    // 只建库：设置里的「扫描」不该顺手换掉选中轨的音源。
                    let dir = dir.clone();
                    app.scan_instrument_dir(&dir);
                }
            }
            y += ROW_H;

            // ---- 限幅器
            record(
                "limiter",
                Rect::from_min_size(pos2(left, y), Vec2::new(inner_w, LIMITER_H)),
            );
            let switch = Rect::from_min_size(pos2(left, y + 4.0), Vec2::new(30.0, 16.0));
            let resp = ui.interact(
                switch,
                ui.scope_id().with("settings_limiter"),
                Sense::click(),
            );
            let on = app.state.settings.limiter();
            let fill = if on { alpha(ACCENT, 0.85) } else { BG3 };
            p.rect_filled(switch, CornerRadius::same(8), fill);
            let knob_x = if on {
                switch.right() - 8.0
            } else {
                switch.left() + 8.0
            };
            p.circle_filled(
                pos2(knob_x, switch.center().y),
                6.0,
                if on { BG0 } else { TEXT_DIM },
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if resp.clicked() {
                app.set_limiter(!on);
                app.save_settings();
            }
            text(
                &p,
                pos2(left + 40.0, y + 13.0),
                Align2::LEFT_CENTER,
                "限幅器",
                f(10.5),
                TEXT,
                0.0,
            );
            let gr = app
                .state
                .audio
                .as_ref()
                .map(|audio| audio.engine.limiter_gain_reduction_db())
                .unwrap_or(0.0);
            let gr_text = if !on {
                "关".to_owned()
            } else if gr < -0.05 {
                format!("压了 {gr:.1} dB")
            } else {
                "没在压".to_owned()
            };
            text(
                &p,
                pos2(right, y + 13.0),
                Align2::RIGHT_CENTER,
                gr_text,
                fmono(10.0),
                if on && gr < -0.05 { YELLOW } else { TEXT_FAINT },
                0.0,
            );
        });

    let clicked_inside = ctx
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|pos| rect.contains(pos) || anchor.contains(pos));
    let clicked = ctx.input(|i| i.pointer.any_click());
    if close || (clicked && !clicked_inside) || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.view.settings_open = false;
    }
}

fn section_label(p: &egui::Painter, x: f32, y: f32, label: &str) {
    text(
        p,
        pos2(x, y + 12.0),
        Align2::LEFT_CENTER,
        label,
        fbd(9.5),
        TEXT_FAINT,
        0.8,
    );
}

/// 把控件矩形记给测试台：**画在哪就是哪**，测试不抄一份高度公式。
#[cfg(test)]
fn record(name: &'static str, rect: Rect) {
    crate::probe::record_settings(name, rect);
}

#[cfg(not(test))]
fn record(_name: &'static str, _rect: Rect) {}
