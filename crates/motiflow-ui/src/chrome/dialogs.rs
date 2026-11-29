//! 弹窗：未保存改动确认、轨道头内联改名、顶栏数值编辑。

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, Vec2,
};

use motiflow_core::project::{KEY_ROOTS, Key};
use motiflow_core::time::{Tick, TimeSignature};

use crate::App;
use crate::menu;
use crate::theme::*;

/// 顶栏数值（BPM / 工程长度）的内联编辑器。
///
/// 外框还是自绘的：egui `TextEdit` 只负责文字、光标、IME 和剪贴板这一层，
/// 叠在原字段上，看着还是原字段。Enter/失焦提交，Esc 取消。
pub fn value_editor(app: &mut App, ctx: &egui::Context) {
    let Some(edit) = app.view.value_edit.clone() else {
        return;
    };
    let kind = edit.kind;
    let id = egui::Id::new("value_edit_text");
    let rect = edit.rect;
    let mut text = edit.text.clone();
    let first_frame = !edit.focused;
    let mut commit = false;
    let mut cancel = false;

    egui::Area::new(egui::Id::new("value_edit_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand(60.0));
            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::same(6), BG0);
            p.rect_stroke(
                rect,
                CornerRadius::same(6),
                Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Inside,
            );
            if first_frame || ui.memory(|m| m.focused()).is_none() {
                ui.memory_mut(|m| m.request_focus(id));
            }
            let inner = rect.shrink2(Vec2::new(6.0, 3.0));
            let out = ui.put(
                inner,
                egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .background_color(BG0)
                    .font(egui::FontId::proportional(11.5))
                    .text_color(TEXT),
            );
            if first_frame {
                // 第一次打开时全选：和轨道改名一致，点一下就能直接打字覆盖。
                let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::select_all_str(&text)));
                state.store(ctx, id);
            }
            if out.lost_focus() {
                commit = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
        });

    if let Some(current) = &mut app.view.value_edit {
        current.text = text;
        current.focused = true;
    }
    if cancel {
        app.view.value_edit = None;
        app.view.status_hint = match kind {
            crate::ValueField::Bpm => "BPM：已取消".to_owned(),
            crate::ValueField::Bars => "工程长度：已取消".to_owned(),
        };
    } else if commit {
        match kind {
            crate::ValueField::Bpm => app.commit_bpm_edit(),
            crate::ValueField::Bars => app.commit_length_edit(),
        }
    }
}

pub(super) fn dialog_button(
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
/// 「有未保存改动」的确认弹窗：保存并继续 / 放弃修改 / 取消。
pub fn confirm_unsaved(app: &mut App, ctx: &egui::Context) {
    let Some(action) = app.view.pending.clone() else {
        return;
    };
    let screen = ctx.content_rect();
    let rect = Rect::from_center_size(screen.center(), Vec2::new(450.0, 188.0));
    // 0 = 保存并继续，1 = 放弃修改，2 = 取消。
    let mut choice: Option<u8> = None;

    egui::Area::new(egui::Id::new("confirm_unsaved_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(screen);
            // 遮罩吃掉所有点击：这是必须回答的弹窗，点外面不能关掉。
            let _overlay = ui.interact(
                screen,
                egui::Id::new("confirm_unsaved_overlay"),
                Sense::click(),
            );
            let painter = ui.painter().clone();
            let p = &painter;
            p.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(165));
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
                pos2(rect.left() + 18.0, rect.top() + 23.0),
                Align2::LEFT_CENTER,
                "未保存的改动",
                fbd(11.5),
                TEXT,
                0.0,
            );
            let message = format!(
                "「{}」还有未保存的改动。\n要先保存，再{}吗？",
                app.project_name(),
                action.label()
            );
            wrapped(
                p,
                Rect::from_min_max(
                    pos2(rect.left() + 18.0, rect.top() + 42.0),
                    pos2(rect.right() - 18.0, rect.top() + 106.0),
                ),
                &message,
                f(11.0),
                TEXT_DIM,
                18.0,
            );

            // 还没保存过路径时只能走另存为，按钮文字跟着变。
            let save_label = if app.state.project_path.is_some() {
                "保存并继续"
            } else {
                "另存为并继续"
            };
            let save_rect = Rect::from_min_size(
                pos2(rect.right() - 18.0 - 110.0, rect.bottom() - 16.0 - 28.0),
                Vec2::new(110.0, 28.0),
            );
            let discard_rect = Rect::from_min_size(
                pos2(save_rect.left() - 8.0 - 88.0, save_rect.top()),
                Vec2::new(88.0, 28.0),
            );
            let cancel_rect = Rect::from_min_size(
                pos2(discard_rect.left() - 8.0 - 70.0, save_rect.top()),
                Vec2::new(70.0, 28.0),
            );
            if dialog_button(ui, p, cancel_rect, "confirm_cancel", "取消", false) {
                choice = Some(2);
            }
            if dialog_button(ui, p, discard_rect, "confirm_discard", "放弃修改", false) {
                choice = Some(1);
            }
            if dialog_button(ui, p, save_rect, "confirm_save", save_label, true) {
                choice = Some(0);
            }
        });

    match choice {
        Some(0) => app.save_pending_and_continue(),
        Some(1) => app.discard_pending(),
        Some(2) => app.cancel_pending(),
        _ => {}
    }
}

/// 关窗前的插件状态警告：Empty/Error/Quarantine 的轨逐条列出。
pub fn confirm_plugin_state(app: &mut App, ctx: &egui::Context) {
    if !app.view.plugin_state_close_prompt {
        return;
    }
    let screen = ctx.content_rect();
    let rect = Rect::from_center_size(screen.center(), Vec2::new(500.0, 210.0));
    let mut choice: Option<u8> = None;

    egui::Area::new(egui::Id::new("confirm_plugin_state_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(screen);
            let _overlay = ui.interact(
                screen,
                egui::Id::new("confirm_plugin_state_overlay"),
                Sense::click(),
            );
            let painter = ui.painter().clone();
            let p = &painter;
            p.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(165));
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
                pos2(rect.left() + 18.0, rect.top() + 23.0),
                Align2::LEFT_CENTER,
                "有插件轨的状态无法保存或恢复",
                fbd(11.5),
                TEXT,
                0.0,
            );
            let mut message = String::new();
            for issue in app.state.plugin_state_issues.iter().take(6) {
                message.push_str("· ");
                message.push_str(issue);
                message.push('\n');
            }
            if app.state.plugin_state_issues.len() > 6 {
                message.push_str(&format!(
                    "…另有 {} 轨\n",
                    app.state.plugin_state_issues.len() - 6
                ));
            }
            message.push_str("\n重开工程后这些轨可能需要重新选择音色。仍要退出吗？");
            wrapped(
                p,
                Rect::from_min_max(
                    pos2(rect.left() + 18.0, rect.top() + 42.0),
                    pos2(rect.right() - 18.0, rect.bottom() - 48.0),
                ),
                &message,
                f(11.0),
                TEXT_DIM,
                18.0,
            );
            let quit_rect = Rect::from_min_size(
                pos2(rect.right() - 18.0 - 104.0, rect.bottom() - 16.0 - 28.0),
                Vec2::new(104.0, 28.0),
            );
            let cancel_rect = Rect::from_min_size(
                pos2(quit_rect.left() - 8.0 - 70.0, quit_rect.top()),
                Vec2::new(70.0, 28.0),
            );
            if dialog_button(ui, p, cancel_rect, "plugin_state_cancel", "取消", false) {
                choice = Some(1);
            }
            if dialog_button(ui, p, quit_rect, "plugin_state_quit", "仍然退出", true) {
                choice = Some(0);
            }
        });

    match choice {
        Some(0) => app.confirm_plugin_state_close(),
        Some(1) => app.cancel_plugin_state_close(),
        _ => {}
    }
}

/// 就地文本编辑：输入框盖在原位置，Enter/点外面提交，Esc 取消。
///
/// 段落名、和弦符号、轨道名共用这一份。焦点要**主动抢**：
///
/// - 打开的第一帧无条件抢一次：只检查「当前没人有焦点」会漏掉「从编排区
///   点过来」的情况——那时焦点还挂在画布控件上，输入会全落到全局快捷键
///   （实测按 Delete 会删片段）。
/// - 之后只要发现没人有焦点就再抢一次。叠层里的控件偶尔会碰上一帧被 egui
///   的焦点清理（帧末发现该 id 没在 used_ids 里就丢掉焦点）扫掉，只抢一次
///   会出现「输入框看得见、打字却没反应」。
///
/// 提交/取消三条路都显式判断（Enter / 点外面 / Esc），不把结果押在失焦回调上。
pub fn inline_editor(app: &mut App, ctx: &egui::Context) {
    let Some(edit) = app.view.inline_edit.clone() else {
        return;
    };
    let id = egui::Id::new("inline_edit_text");
    let rect = edit.rect;
    let mut text = edit.text.clone();
    let first_frame = !edit.focused;
    let mut commit = false;
    let mut cancel = false;
    let focused_before = ctx.memory(|m| m.focused());
    if first_frame {
        crate::trace::trace(format!(
            "inline: open target={:?} rect={rect:?} focused_before={focused_before:?}",
            edit.target
        ));
    }

    egui::Area::new(egui::Id::new("inline_edit_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand(60.0));
            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::same(4), BG0);
            p.rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Inside,
            );
            if first_frame || ui.memory(|m| m.focused()).is_none() {
                ui.memory_mut(|m| m.request_focus(id));
            }
            if first_frame {
                // 打开就把原名字全选：改名几乎总是「整段换掉」，
                // 光标停在末尾、让人再按一次 Ctrl+A 是多余的一步。
                let mut state =
                    egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(text.chars().count()),
                    )));
                state.store(ui.ctx(), id);
            }
            let inner = rect.shrink2(Vec2::new(6.0, 2.0));
            let out = ui.put(
                inner,
                egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .background_color(BG0)
                    .font(egui::FontId::proportional(11.5))
                    .text_color(TEXT)
                    // 块上的名字是居中的，输入时文字也跟着居中，眼睛不用横跳。
                    .horizontal_align(egui::Align::Center),
            );
            // 失焦只在「焦点跑到别的控件上」时才算提交 —— 焦点被清空成 None
            // 不算（那种帧下面会重新抢回来），否则输入框刚出现就被自己关掉。
            let focus_elsewhere = ui.memory(|m| m.focused()).is_some_and(|f| f != id);
            if out.lost_focus() && focus_elsewhere {
                commit = true;
                crate::trace::trace("inline: lost_focus → 提交");
            }
            // 在输入框外面按下 = 提交（点、拖都算）。不依赖 egui 的失焦回调：
            // 焦点在某些帧会被清理掉，靠失焦做提交条件会漏掉点击。
            let pressed_outside = !first_frame
                && ui.input(|i| i.pointer.primary_pressed())
                && ui
                    .input(|i| i.pointer.interact_pos())
                    .is_some_and(|pos| !rect.contains(pos));
            if pressed_outside {
                commit = true;
                crate::trace::trace("inline: 点到外面 → 提交");
            }
            // Enter 显式兜一次：TextEdit 单行框本来就该在回车时失焦，
            // 但失焦路径依赖上游实现，这里直接把回车当提交，行为不随版本漂。
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                commit = true;
                crate::trace::trace("inline: enter → 提交");
            }
            // Esc 也会让 TextEdit 失焦；先记下来，提交/取消二选一时以取消为准。
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
                crate::trace::trace("inline: escape → 取消");
            }
            // 焦点丢了还收到按键/文字 = 输入会漏到全局快捷键（删片段就是这么来的）。
            // 只在真的收到输入时记一行，避免每一帧刷屏。
            if !first_frame
                && !out.has_focus()
                && !commit
                && !cancel
                && ui.input(|i| {
                    i.events
                        .iter()
                        .any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Key { .. }))
                })
            {
                crate::trace::trace(format!(
                    "inline: 收到输入但没有焦点（会漏到快捷键）focused={:?}",
                    ui.memory(|m| m.focused())
                ));
            }
        });

    if let Some(current) = &mut app.view.inline_edit {
        current.text = text;
        current.focused = true;
    }
    if cancel {
        app.cancel_inline_edit();
    } else if commit {
        app.commit_inline_edit();
    }
}

/// 调性下拉：12 个根音 × 大调/小调，外加「清除」。
///
/// 调性不参与音频调度，但它是编排区注释和以后「卷帘只显示音阶内音符」的锚点，
/// 所以选项必须是有限集合：让人手打，「A小调 / a 小调 / Am」会存出三种拼法。
pub fn key_menu(app: &mut App, ctx: &egui::Context) {
    let Some(anchor) = app.view.key_popup else {
        return;
    };
    const PAD: f32 = 10.0;
    const LABEL_W: f32 = 26.0;
    const CELL_W: f32 = 33.0;
    const CELL_H: f32 = 26.0;
    const HEAD_H: f32 = 24.0;
    let width = PAD * 2.0 + LABEL_W + CELL_W * KEY_ROOTS.len() as f32;
    let height = PAD * 2.0 + HEAD_H + CELL_H * 2.0 + 4.0;
    let screen = ctx.content_rect();
    let below = anchor.bottom() + 4.0;
    let top = if below + height > screen.bottom() - 6.0 {
        (anchor.top() - 4.0 - height).max(screen.top() + 6.0)
    } else {
        below
    };
    let rect = Rect::from_min_size(pos2(anchor.left(), top), Vec2::new(width, height));
    let current = Key::parse(&app.project().key);
    let mut picked: Option<Option<Key>> = None;

    egui::Area::new(egui::Id::new("key_menu_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand(10.0));
            let p = ui.painter();
            menu::paint_panel(p, rect);
            text(
                p,
                pos2(rect.left() + PAD, rect.top() + PAD + 8.0),
                Align2::LEFT_CENTER,
                "调性",
                fbd(9.5),
                TEXT_FAINT,
                0.8,
            );
            if current.is_some() {
                let clear = Rect::from_min_size(
                    pos2(rect.right() - PAD - 46.0, rect.top() + PAD + 0.5),
                    Vec2::new(46.0, 17.0),
                );
                let resp = ui.interact(clear, ui.scope_id().with("key_clear"), Sense::click());
                if resp.hovered() {
                    p.rect_filled(clear, CornerRadius::same(4), HOVER);
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                text(
                    p,
                    clear.center(),
                    Align2::CENTER_CENTER,
                    "清除",
                    f(9.5),
                    if resp.hovered() { TEXT } else { TEXT_FAINT },
                    0.0,
                );
                if resp.clicked() {
                    picked = Some(None);
                }
            }
            for (row, minor) in [false, true].into_iter().enumerate() {
                let y = rect.top() + PAD + HEAD_H + row as f32 * CELL_H;
                text(
                    p,
                    pos2(rect.left() + PAD, y + CELL_H * 0.5),
                    Align2::LEFT_CENTER,
                    if minor { "小调" } else { "大调" },
                    f(9.0),
                    TEXT_FAINT,
                    0.0,
                );
                for (root, name) in KEY_ROOTS.iter().enumerate() {
                    let cell = Rect::from_min_size(
                        pos2(rect.left() + PAD + LABEL_W + root as f32 * CELL_W, y + 2.0),
                        Vec2::new(CELL_W, CELL_H - 4.0),
                    );
                    let resp = ui.interact(
                        cell,
                        ui.scope_id().with(("key_cell", root, minor)),
                        Sense::click(),
                    );
                    let active = current == Key::new(root as u8, minor);
                    if active {
                        p.rect_filled(cell, CornerRadius::same(4), alpha(ACCENT, 0.18));
                        p.rect_stroke(
                            cell,
                            CornerRadius::same(4),
                            Stroke::new(1.0, alpha(ACCENT, 0.7)),
                            egui::StrokeKind::Inside,
                        );
                    } else if resp.hovered() {
                        p.rect_filled(cell, CornerRadius::same(4), HOVER);
                    }
                    let color = if active {
                        ACCENT
                    } else if resp.hovered() {
                        TEXT
                    } else {
                        TEXT_DIM
                    };
                    text(
                        p,
                        cell.center(),
                        Align2::CENTER_CENTER,
                        *name,
                        f(10.0),
                        color,
                        0.0,
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        picked = Some(Key::new(root as u8, minor));
                    }
                }
            }
        });

    let clicked_inside = ctx
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|pos| rect.contains(pos) || anchor.contains(pos));
    let clicked = ctx.input(|i| i.pointer.any_click());
    if let Some(choice) = picked {
        app.set_key_value(choice);
        app.view.key_popup = None;
    } else if (clicked && !clicked_inside) || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.view.key_popup = None;
    }
}

/// 拍号弹层：分子输入（1–32）+ 分母六选一。
///
/// 为什么不给整份下拉：合法拍号有 32 × 6 = 192 种，全列出来没法用。
/// 为什么不给一整行自由文本：分母只有 1/2/4/8/16/32 六种，让人手打
/// `6/3` 这种再报错，不如直接把分母做成六个按钮。
pub fn time_signature_menu(app: &mut App, ctx: &egui::Context) {
    let Some(anchor) = app.view.time_sig_popup else {
        return;
    };
    const PAD: f32 = 12.0;
    const HEAD_H: f32 = 24.0;
    const BOX_H: f32 = 26.0;
    const CHIP_W: f32 = 32.0;
    const GAP: f32 = 4.0;
    const WIDTH: f32 = 300.0;
    let height = PAD * 2.0 + HEAD_H + BOX_H;
    let screen = ctx.content_rect();
    let below = anchor.bottom() + 4.0;
    let top = if below + height > screen.bottom() - 6.0 {
        (anchor.top() - 4.0 - height).max(screen.top() + 6.0)
    } else {
        below
    };
    let rect = Rect::from_min_size(pos2(anchor.left(), top), Vec2::new(WIDTH, height));

    let target = app.view.time_sig_tick;
    let ts = app.project().meter.ts_at(target);
    let title = if target == Tick::ZERO {
        "起始拍号".to_owned()
    } else {
        format!(
            "第 {} 小节拍号",
            app.project().meter.bar_index_at(target) + 1
        )
    };
    let id = egui::Id::new("time_sig_num");
    let mut draft = app.view.time_sig_text.clone();
    let mut num_commit = false;
    let mut chip: Option<u8> = None;

    egui::Area::new(egui::Id::new("time_sig_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand(10.0));
            let p = ui.painter().clone();
            menu::paint_panel(&p, rect);
            text(
                &p,
                pos2(rect.left() + PAD, rect.top() + PAD + 8.0),
                Align2::LEFT_CENTER,
                &title,
                fbd(9.5),
                TEXT_FAINT,
                0.8,
            );

            let y = rect.top() + PAD + HEAD_H;
            let mut x = rect.left() + PAD;
            let box_rect = Rect::from_min_size(pos2(x, y), Vec2::new(44.0, BOX_H));
            p.rect_filled(box_rect, CornerRadius::same(4), BG0);
            p.rect_stroke(
                box_rect,
                CornerRadius::same(4),
                Stroke::new(1.0, alpha(ACCENT, 0.6)),
                egui::StrokeKind::Inside,
            );
            // 弹层一打开就把键盘焦点抓到分子上：从编排区点过来时焦点还在别处，
            // 不抢的话输入会跑到快捷键上（Delete 会删片段）。
            ui.memory_mut(|m| m.request_focus(id));
            let out = ui.put(
                box_rect.shrink2(Vec2::new(8.0, 3.0)),
                egui::TextEdit::singleline(&mut draft)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .background_color(BG0)
                    .char_limit(2)
                    .font(egui::FontId::proportional(11.5))
                    .text_color(TEXT),
            );
            // 只吃数字：粘贴进来 "6/8" 会被过滤成 "68"，这里再截到两位。
            draft.retain(|c| c.is_ascii_digit());
            if draft.len() > 2 {
                draft.truncate(2);
            }
            if out.lost_focus() {
                num_commit = true;
            }
            if app.view.time_sig_select_all {
                app.view.time_sig_select_all = false;
                let mut state =
                    egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::select_all_str(&draft)));
                state.store(ui.ctx(), id);
            }
            x = box_rect.right() + 8.0;
            text(
                &p,
                pos2(x, y + BOX_H * 0.5),
                Align2::LEFT_CENTER,
                "/",
                f(12.0),
                TEXT_DIM,
                0.0,
            );
            x += 12.0;
            for choice in [1u8, 2, 4, 8, 16, 32] {
                let chip_rect = Rect::from_min_size(pos2(x, y), Vec2::new(CHIP_W, BOX_H));
                let resp = ui.interact(
                    chip_rect,
                    ui.scope_id().with(("ts_den", choice)),
                    Sense::click(),
                );
                let active = ts.denominator == choice;
                if active {
                    p.rect_filled(chip_rect, CornerRadius::same(4), alpha(ACCENT, 0.18));
                    p.rect_stroke(
                        chip_rect,
                        CornerRadius::same(4),
                        Stroke::new(1.0, alpha(ACCENT, 0.7)),
                        egui::StrokeKind::Inside,
                    );
                } else if resp.hovered() {
                    p.rect_filled(chip_rect, CornerRadius::same(4), HOVER);
                }
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                text(
                    &p,
                    chip_rect.center(),
                    Align2::CENTER_CENTER,
                    choice.to_string(),
                    f(10.0),
                    if active { ACCENT } else { TEXT_DIM },
                    0.0,
                );
                if resp.clicked() {
                    chip = Some(choice);
                }
                x += CHIP_W + GAP;
            }
        });

    app.view.time_sig_text = draft;

    // 分母点了就立刻生效；只改分子则等 Enter/失焦。
    let numerator = app
        .view
        .time_sig_text
        .trim()
        .parse::<u8>()
        .unwrap_or(ts.numerator)
        .clamp(1, 32);
    if let Some(denominator) = chip {
        let next = TimeSignature::new(numerator, denominator);
        if target == Tick::ZERO {
            app.set_time_signature(next);
        } else {
            app.set_time_signature_at_tick(target, next);
        }
        app.view.time_sig_text = next.numerator.to_string();
    } else if num_commit {
        let next = TimeSignature::new(numerator, ts.denominator);
        if target == Tick::ZERO {
            app.set_time_signature(next);
        } else {
            app.set_time_signature_at_tick(target, next);
        }
        app.view.time_sig_text = next.numerator.to_string();
    }

    let clicked_inside = ctx
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|pos| rect.contains(pos) || anchor.contains(pos));
    let clicked = ctx.input(|i| i.pointer.any_click());
    if (clicked && !clicked_inside) || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.view.time_sig_popup = None;
    }
}
