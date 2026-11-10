//! 底部 MIDI 键盘：88 键、力度与八度控制、MIDI 输入设备选择。

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, Vec2,
};

use crate::ui::App;
use crate::ui::icons::{self, Icon};
use crate::ui::theme::*;
use crate::ui::widgets;

fn note_name(midi: u8) -> String {
    const N: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", N[(midi % 12) as usize], midi as i32 / 12 - 1)
}

/// 设备列表里点出来的动作。
pub(super) enum MidiPick {
    Device(String),
    Rescan,
}

/// 一条 MIDI 设备行的高度。
///
/// 设置面板按它算面板总高；写死 21/24 两份数字的代价是「限幅器被裁掉」。
pub(super) const MIDI_ROW_H: f32 = 24.0;
/// 设备列表和「重新扫描」之间那 2px 缝。
pub(super) const MIDI_REFRESH_GAP: f32 = 2.0;
/// 「重新扫描」这一行的高度。
pub(super) const MIDI_REFRESH_H: f32 = 24.0;

/// 设备列表（设备行 + 刷新行）总共占多高。
///
/// 没有设备时也画一行「没有发现 MIDI 输入」，所以至少按 1 行算。
pub(super) fn midi_list_height(total: usize, max_rows: usize) -> f32 {
    total.clamp(1, max_rows.max(1)) as f32 * MIDI_ROW_H + MIDI_REFRESH_GAP + MIDI_REFRESH_H
}

/// 画 MIDI 设备行 + 「重新扫描」，返回这一帧被点了什么。
///
/// 底部键盘的弹层和设置面板共用这一份：设备枚举、选中态、错误提示都只有一处，
/// 免得两个地方各写一遍、改一个漏一个。`rect` 的左上角是第一条设备行，
/// 高度必须用 [`midi_list_height`] 算——画多少行和占多高是同一个数。
///
/// `max_rows` 之外的设备用滚轮翻（偏移写回 `scroll`）；弹层传 `usize::MAX`，
/// 它按设备数长高，不需要滚。
pub(super) fn midi_device_rows(
    app: &App,
    ui: &mut Ui,
    p: &egui::Painter,
    rect: Rect,
    salt: &str,
    max_rows: usize,
    scroll: &mut f32,
) -> Option<MidiPick> {
    let names = &app.midi.devices;
    let selected = app.midi.selected.as_deref();
    let max_rows = max_rows.max(1);
    let visible = names.len().clamp(1, max_rows);
    let mut action = None;
    let rows_rect = Rect::from_min_size(
        rect.min,
        Vec2::new(rect.width(), visible as f32 * MIDI_ROW_H),
    );
    // 设备多到放不下时在这一块里滚轮翻页；列表外面不劫持滚轮。
    if names.len() > max_rows
        && ui
            .ctx()
            .pointer_hover_pos()
            .is_some_and(|pos| rows_rect.contains(pos))
    {
        let delta = ui.input(|i| i.smooth_scroll_delta.y);
        let max = (names.len() - max_rows) as f32 * MIDI_ROW_H;
        *scroll = (*scroll - delta).clamp(0.0, max);
    }
    let rows_p = p.with_clip_rect(rows_rect);
    let first = (*scroll / MIDI_ROW_H).floor() as usize;
    let offset = *scroll - first as f32 * MIDI_ROW_H;
    let y = rect.top();
    if names.is_empty() {
        text(
            &rows_p,
            pos2(rect.left() + 12.0, y + 10.0),
            Align2::LEFT_CENTER,
            "没有发现 MIDI 输入",
            f(10.5),
            TEXT_FAINT,
            0.0,
        );
    }
    for (index, name) in names.iter().enumerate().skip(first).take(visible) {
        let row = Rect::from_min_size(
            pos2(
                rect.left(),
                y + (index - first) as f32 * MIDI_ROW_H - offset,
            ),
            Vec2::new(rect.width(), MIDI_ROW_H),
        );
        let resp = ui.interact(
            row,
            ui.scope_id().with((salt, "dev", index)),
            Sense::click(),
        );
        let active = selected == Some(name.as_str());
        if active {
            rows_p.rect_filled(row, CornerRadius::same(4), alpha(ACCENT, 0.14));
        } else if resp.hovered() {
            rows_p.rect_filled(row, CornerRadius::same(4), HOVER);
        }
        rows_p.circle_filled(
            pos2(row.left() + 9.0, row.center().y),
            2.5,
            if active { GREEN } else { TEXT_FAINT },
        );
        text_elided(
            &rows_p,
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
            action = Some(MidiPick::Device(name.clone()));
        }
    }
    // 刷新行钉在设备区下面：滚轮只动设备行，别把「重新扫描」一起滚走。
    //
    // 它在 `rows_rect` **外面**，所以必须用原始 painter `p`。上面设备行用的是
    // 裁到 `rows_rect` 的 `rows_p`，拿它画刷新行会被整块裁掉——文字和悬停底色
    // 都看不见，只剩一个能点的空白热区（review 2.7）。
    let refresh = Rect::from_min_size(
        pos2(rect.left(), rows_rect.bottom() + MIDI_REFRESH_GAP),
        Vec2::new(rect.width(), MIDI_REFRESH_H),
    );
    record_refresh(salt, refresh);
    let resp = ui.interact(
        refresh,
        ui.scope_id().with((salt, "refresh")),
        Sense::click(),
    );
    if resp.hovered() {
        p.rect_filled(refresh, CornerRadius::same(4), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    text(
        p,
        pos2(refresh.left() + 14.0, refresh.center().y),
        Align2::LEFT_CENTER,
        "↻ 重新扫描设备",
        f(10.5),
        if resp.hovered() { TEXT } else { TEXT_DIM },
        0.0,
    );
    if resp.clicked() {
        action = Some(MidiPick::Rescan);
    }
    action
}

/// 处理设备列表点出来的动作（弹层和设置面板共用）。
pub(super) fn apply_midi_pick(app: &mut App, pick: MidiPick) {
    match pick {
        MidiPick::Device(name) => {
            app.midi.select(&name);
            app.midi_popup = false;
            app.status_hint = match &app.midi.error {
                Some(error) => format!("MIDI：{error}"),
                None => format!("MIDI 输入：{name}"),
            };
        }
        MidiPick::Rescan => {
            app.midi.refresh();
            app.status_hint = if app.midi.devices.is_empty() {
                "没有发现 MIDI 输入设备".to_owned()
            } else {
                format!("发现 {} 个 MIDI 输入设备", app.midi.devices.len())
            };
        }
    }
}

fn midi_popup(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.midi_popup = false;
        return;
    }
    let names = app.midi.devices.clone();
    let error = app.midi.error.clone();
    let pos = app.midi_popup_pos;
    let width = 268.0;
    // 弹层的列表按设备数长高，因此不给行数上限（`usize::MAX`），也不需要滚动。
    let list_h = super::keyboard::midi_list_height(names.len(), usize::MAX);
    let height = 28.0 + list_h + if error.is_some() { 22.0 } else { 0.0 };
    let mut action: Option<super::keyboard::MidiPick> = None;

    egui::Area::new(egui::Id::new("midi_popup_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(&ctx, |ui| {
            let rect = Rect::from_min_size(pos, Vec2::new(width, height));
            ui.set_clip_rect(rect.expand(2.0));
            let pp = ui.painter().clone();
            glow(
                &pp,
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
                &pp,
                pos2(rect.left() + 12.0, rect.top() + 14.0),
                Align2::LEFT_CENTER,
                "MIDI 输入设备",
                fbd(9.5),
                TEXT_FAINT,
                0.6,
            );

            let list = Rect::from_min_size(
                pos2(rect.left() + 6.0, rect.top() + 28.0),
                Vec2::new(rect.width() - 12.0, list_h),
            );
            let mut no_scroll = 0.0;
            action = super::keyboard::midi_device_rows(
                app,
                ui,
                &pp,
                list,
                "midi_popup",
                usize::MAX,
                &mut no_scroll,
            );
            if let Some(error) = &error {
                text_elided(
                    &pp,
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

    if let Some(pick) = action {
        super::keyboard::apply_midi_pick(app, pick);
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
        // 只认左键：`is_pointer_button_down_on()` 不区分按键，中键按在琴键上
        // 也会被当成「按住了一个音」。
        if resp.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_down())
            && app.mouse_notes.insert(midi)
        {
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
        // 只认左键：`is_pointer_button_down_on()` 不区分按键，中键按在琴键上
        // 也会被当成「按住了一个音」。
        if resp.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_down())
            && app.mouse_notes.insert(midi)
        {
            app.note_on(midi, app.note_velocity);
            app.pressed_key = Some((midi, now));
        }
    }
}

/// 把「重新扫描设备」这一行记给测试台。
///
/// 两个入口共用 `midi_device_rows`，所以按 `salt` 分开记：设置面板是
/// `midi_refresh`，底部键盘的弹层是 `midi_popup_refresh`。
#[cfg(test)]
fn record_refresh(salt: &str, rect: Rect) {
    let name = if salt == "midi_popup" {
        "midi_popup_refresh"
    } else {
        "midi_refresh"
    };
    crate::ui::probe::record_settings(name, rect);
}

#[cfg(not(test))]
fn record_refresh(_salt: &str, _rect: Rect) {}
