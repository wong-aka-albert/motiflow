//! 弹窗：未保存改动确认、轨道头内联改名。

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, Vec2,
};

use crate::ui::App;
use crate::ui::theme::*;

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
/// 「有未保存改动」的确认弹窗：保存并继续 / 放弃修改 / 取消。
pub fn confirm_unsaved(app: &mut App, ctx: &egui::Context) {
    let Some(action) = app.pending.clone() else {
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
            let save_label = if app.project_path.is_some() {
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

/// 轨道头内联改名：输入框直接盖在轨道头上，Enter/失焦提交，Esc 取消。
pub fn track_rename_editor(app: &mut App, ctx: &egui::Context) {
    let Some(rename) = app.track_rename.clone() else {
        return;
    };
    let id = egui::Id::new("track_rename_edit");
    let rect = rename.rect;
    let mut text = rename.text.clone();
    let mut commit = false;

    egui::Area::new(egui::Id::new("track_rename_area"))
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
            if ui.memory(|m| m.focused()).is_none() {
                ui.memory_mut(|m| m.request_focus(id));
            }
            let inner = rect.shrink2(Vec2::new(6.0, 4.0));
            let edit = ui.put(
                inner,
                egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .background_color(BG0)
                    .font(egui::FontId::proportional(11.5))
                    .text_color(TEXT),
            );
            if edit.lost_focus() {
                commit = true;
            }
        });

    if let Some(current) = &mut app.track_rename {
        current.text = text;
    }
    if commit {
        app.commit_track_rename();
    }
}
