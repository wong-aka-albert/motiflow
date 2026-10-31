//! 自绘小控件。egui 原生控件的外观和这套设计差太远，所以按钮、字段、滑杆都自己画。

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, Rect, Response, Sense, Stroke, Ui, Vec2,
};

use super::icons::{self, Icon};
use super::theme::*;

pub fn icon_button(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    icon: Icon,
    active: bool,
    tint: Color32,
) -> Response {
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let hovered = resp.hovered();
    let p = ui.painter();
    if active {
        p.rect_filled(rect, CornerRadius::same(6), alpha(ACCENT, 0.14));
    } else if hovered {
        p.rect_filled(rect, CornerRadius::same(6), HOVER);
    }
    let color = if active {
        ACCENT
    } else if hovered {
        TEXT
    } else {
        tint
    };
    let ir = Rect::from_center_size(rect.center(), Vec2::splat(15.0));
    icons::draw(p, icon, ir, color);
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FieldKind {
    Pos,
    Filled,
    Empty,
}

pub fn field(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    value: &str,
    kind: FieldKind,
) -> Response {
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let p = ui.painter();
    let (border, bg, value_color, value_font) = match kind {
        FieldKind::Pos => (alpha(ACCENT, 0.35), alpha(ACCENT, 0.07), ACCENT, fsb(12.0)),
        FieldKind::Filled => (alpha(GREEN, 0.45), alpha(GREEN, 0.08), GREEN, fsb(12.0)),
        FieldKind::Empty => (BORDER, BG1, TEXT_FAINT, f(12.0)),
    };
    p.rect_filled(rect, CornerRadius::same(6), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );

    let cy = rect.center().y;
    let lw = text_size(p, label, f(9.5), 0.4).x;
    text(
        p,
        pos2(rect.left() + 9.0, cy),
        egui::Align2::LEFT_CENTER,
        label,
        f(9.5),
        TEXT_FAINT,
        0.4,
    );
    let vx = rect.left() + 9.0 + lw + 6.0;
    text(
        p,
        pos2(vx, cy),
        egui::Align2::LEFT_CENTER,
        value,
        value_font,
        value_color,
        0.0,
    );
    resp
}

/// 没有 label、只有数值的小字段（吸附 1/4）。
pub fn plain_field(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    value: &str,
) -> Response {
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(6), BG1);
    p.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    text(
        p,
        rect.center(),
        egui::Align2::CENTER_CENTER,
        value,
        fsb(10.5),
        TEXT,
        0.0,
    );
    resp
}

pub fn slider(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    value: &mut f32,
    min: f32,
    max: f32,
) -> Response {
    let hit = Rect::from_min_max(
        pos2(rect.left() - 4.0, rect.center().y - 8.0),
        pos2(rect.right() + 4.0, rect.center().y + 8.0),
    );
    let resp = ui.interact(hit, ui.scope_id().with(id), Sense::click_and_drag());

    if (resp.dragged() || resp.clicked())
        && let Some(ptr) = resp.interact_pointer_pos()
    {
        let t = ((ptr.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        *value = min + (max - min) * t;
    }

    let p = ui.painter();
    let cy = rect.center().y;
    let track = Rect::from_min_max(pos2(rect.left(), cy - 1.5), pos2(rect.right(), cy + 1.5));
    p.rect_filled(track, CornerRadius::same(2), BORDER_HI);
    let t = ((*value - min) / (max - min).max(1e-6)).clamp(0.0, 1.0);
    let cx = rect.left() + rect.width() * t;
    let hot = resp.hovered() || resp.dragged();
    p.circle_filled(pos2(cx, cy), 5.0, if hot { TEXT } else { TEXT_DIM });
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

pub fn mini(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    active: bool,
    active_color: Color32,
) -> Response {
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    let p = ui.painter();
    let bg = if active {
        alpha(active_color, 0.20)
    } else if resp.hovered() {
        HOVER
    } else {
        BG0
    };
    p.rect_filled(rect, CornerRadius::same(3), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(1.0, if active { active_color } else { BORDER }),
        egui::StrokeKind::Inside,
    );
    let color = if active {
        active_color
    } else if resp.hovered() {
        TEXT
    } else {
        TEXT_FAINT
    };
    text(
        p,
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        fbd(8.0),
        color,
        0.0,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

/// 小圆角标签（结构 / 和弦 / 音色分组）。
pub fn tag(p: &egui::Painter, rect: Rect, text_str: &str, fg: Color32, bg: Color32) {
    p.rect_filled(rect, CornerRadius::same(3), bg);
    text(
        p,
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text_str,
        f(8.5),
        fg,
        0.3,
    );
}

pub fn hover_bg(ui: &Ui, rect: Rect, radius: u8, color: Color32) {
    ui.painter()
        .rect_filled(rect, CornerRadius::same(radius), color);
}
