//! 弹层（顶栏菜单、右键菜单、下拉框）的唯一一套画法。
//!
//! 这套设计里弹层只有一种长相：`BG1` 底、1px `BORDER_HI` 边、7px 圆角、
//! 5px 内边距、26px 行高、11.5px 文字、右侧 9px 快捷键、勾选是橙色小圆点。
//!
//! 之前顶栏菜单是手画的，右键菜单和下拉框走 egui 默认皮肤，同一个程序里
//! 长了两种弹层。现在面板（[`frame`] / [`paint_panel`]）、行（[`item`]）、
//! 分隔线（[`separator`]）都从这里取，调用点只负责内容。

use eframe::egui::{
    self, Align2, CornerRadius, CursorIcon, Frame, Margin, Painter, Rect, Response, Sense, Stroke,
    Ui, Vec2,
};

use super::theme::*;

/// 内边距：面板边到第一行。
pub const PAD: f32 = 5.0;
/// 行高：菜单项。
pub const ROW_H: f32 = 26.0;
/// 分隔线占的高度（线在中点）。
pub const SEP_H: f32 = 7.0;
/// 分组小标题的高度。
pub const HEAD_H: f32 = 20.0;
/// 顶栏菜单与右键菜单的默认面板宽。
pub const WIDTH: f32 = 218.0;

const ROW_FONT: f32 = 11.5;
const SHORTCUT_FONT: f32 = 9.0;
/// 行内左右留白。
const INSET: f32 = 10.0;

/// 弹层外框：底板、1px 亮边、7px 圆角、5px 内边距、向下 4px 的软阴影。
///
/// 内容用 [`begin`] 起头（定宽 + 滚动条配色），剩下的交给 [`item`] 系列。
pub fn frame() -> Frame {
    Frame::new()
        .fill(BG1)
        .stroke(Stroke::new(1.0, BORDER_HI))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::same(PAD as i8))
        .shadow(egui::epaint::Shadow {
            offset: [0, 4],
            blur: 12,
            spread: 0,
            color: rgba(0x000000, 0.55),
        })
}

/// 已经知道大小时，直接在一块矩形上画弹层面板（调性、拍号这类自排网格）。
pub fn paint_panel(p: &Painter, rect: Rect) {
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
}

/// 弹层内容的起点：定宽、行距归零、滚动条改成细的暗色条。
///
/// `width` 是面板总宽（含两侧 [`PAD`]）。
pub fn begin(ui: &mut Ui, width: f32) {
    ui.set_width((width - PAD * 2.0).max(1.0));
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    ui.spacing_mut().scroll.bar_width = 4.0;
    ui.spacing_mut().scroll.floating = true;
    ui.spacing_mut().scroll.bar_inner_margin = 4.0;
    ui.spacing_mut().scroll.bar_outer_margin = 0.0;
    // 滚动条只有这两个颜色会漏出来（egui 的滚动条读 widgets.*.bg_fill）。
    let v = ui.visuals_mut();
    v.widgets.inactive.bg_fill = BORDER_HI;
    v.widgets.hovered.bg_fill = TEXT_FAINT;
    v.widgets.active.bg_fill = TEXT_DIM;
}

/// 普通菜单项。
pub fn item(ui: &mut Ui, label: &str, shortcut: &str, enabled: bool) -> Response {
    row(ui, label, shortcut, enabled, None)
}

/// 带勾选圆点的菜单项（开关类）。
pub fn check(ui: &mut Ui, label: &str, checked: bool) -> Response {
    row(ui, label, "", true, Some(checked))
}

/// 带勾选圆点、左侧再挂一个乐器 emoji 的菜单项（检查器的音源列表）。
pub fn check_emoji(ui: &mut Ui, emoji: &str, label: &str, tag: &str, checked: bool) -> Response {
    row_with_emoji(ui, Some(emoji), label, tag, true, Some(checked))
}

/// 两段式行：左边名字、右边灰色补充（最近工程：文件名 + 目录）。
pub fn detail(ui: &mut Ui, name: &str, extra: &str, enabled: bool) -> Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click());
    let p = ui.painter();
    let hot = enabled && resp.hovered();
    if hot {
        p.rect_filled(rect, CornerRadius::same(4), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let name_w = text_size(p, name, f(11.0), 0.0).x.min(150.0);
    text_elided(
        p,
        pos2(rect.left() + INSET, rect.center().y),
        Align2::LEFT_CENTER,
        name,
        f(11.0),
        if !enabled {
            TEXT_FAINT
        } else if hot {
            TEXT
        } else {
            TEXT_DIM
        },
        0.0,
        150.0,
    );
    let extra_x = rect.left() + INSET + 6.0 + name_w;
    text_elided(
        p,
        pos2(extra_x, rect.center().y),
        Align2::LEFT_CENTER,
        extra,
        f(8.5),
        TEXT_FAINT,
        0.0,
        (rect.right() - INSET - extra_x).max(0.0),
    );
    resp
}

/// 分组小标题（灰、加宽字距）。不可点。
pub fn heading(ui: &mut Ui, label: &str) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, HEAD_H), Sense::hover());
    text(
        ui.painter(),
        pos2(rect.left() + INSET, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        fbd(8.5),
        TEXT_FAINT,
        0.7,
    );
}

/// 行分隔线：左右各缩进 3px（面板内边距之外），和顶栏菜单一致。
pub fn separator(ui: &mut Ui) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, SEP_H), Sense::hover());
    let y = rect.center().y;
    ui.painter().line_segment(
        [pos2(rect.left() + 3.0, y), pos2(rect.right() - 3.0, y)],
        Stroke::new(1.0, BORDER),
    );
}

/// 面板总高：给需要预先定位的调用点用。
pub fn list_height(rows: usize, seps: usize) -> f32 {
    PAD * 2.0 + rows as f32 * ROW_H + seps as f32 * SEP_H
}

fn row(ui: &mut Ui, label: &str, shortcut: &str, enabled: bool, checked: Option<bool>) -> Response {
    row_with_emoji(ui, None, label, shortcut, enabled, checked)
}

/// 行内带一个 emoji 图标（音源列表里的乐器类别）。
fn row_with_emoji(
    ui: &mut Ui,
    emoji: Option<&str>,
    label: &str,
    shortcut: &str,
    enabled: bool,
    checked: Option<bool>,
) -> Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click());
    let p = ui.painter();
    let hot = enabled && resp.hovered();
    if hot {
        p.rect_filled(rect, CornerRadius::same(4), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let color = if !enabled {
        TEXT_FAINT
    } else if hot {
        TEXT
    } else {
        TEXT_DIM
    };
    let mut text_x = rect.left() + INSET;
    // 图标占的是原来「勾选圆点」的位置：图标 + 圆点 + 名字，一行里只多 14px。
    if let Some(emoji) = emoji {
        emoji_icon(
            p,
            pos2(text_x + 6.0, rect.center().y),
            emoji,
            12.0,
            alpha(color, 0.85),
        );
        text_x += 16.0;
    }
    if let Some(on) = checked {
        let dot = pos2(text_x, rect.center().y);
        // 带图标的列表不画「空心圆」：图标 + 空心圆并排看着像两个项目符号。
        // 位置照留，选中时点一个橙点，整列还是对齐的。
        if on {
            p.circle_filled(dot, 2.5, ACCENT);
        } else if emoji.is_none() {
            p.circle_stroke(dot, 2.5, Stroke::new(1.0, BORDER_HI));
        }
        text_x += 10.0;
    }
    let shortcut_w = if shortcut.is_empty() {
        0.0
    } else {
        text_size(p, shortcut, f(SHORTCUT_FONT), 0.0).x + 12.0
    };
    text_elided(
        p,
        pos2(text_x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        f(ROW_FONT),
        color,
        0.0,
        (rect.right() - INSET - shortcut_w - text_x).max(0.0),
    );
    if !shortcut.is_empty() {
        text(
            p,
            pos2(rect.right() - INSET, rect.center().y),
            Align2::RIGHT_CENTER,
            shortcut,
            f(SHORTCUT_FONT),
            TEXT_FAINT,
            0.0,
        );
    }
    resp
}

/// 点控件后展开的菜单（下拉框、音色列表）。返回 `None` 表示没展开。
pub fn dropdown(
    response: &Response,
    width: f32,
    add: impl FnOnce(&mut Ui),
) -> Option<egui::InnerResponse<()>> {
    egui::Popup::menu(response).frame(frame()).show(|ui| {
        begin(ui, width);
        add(ui);
    })
}

/// 右键菜单。`width` 用 [`WIDTH`]，除非内容更长。
pub fn context(
    response: &Response,
    width: f32,
    add: impl FnOnce(&mut Ui),
) -> Option<egui::InnerResponse<()>> {
    egui::Popup::context_menu(response)
        .frame(frame())
        .show(|ui| {
            begin(ui, width);
            add(ui);
        })
}

/// 点面板外面（或按 Esc）了没有。
///
/// 顶栏菜单是自绘 `Area`，egui 不管收起，这条规则就只有这一份。
pub fn clicked_outside(ctx: &egui::Context, rect: Rect, anchor: Rect) -> bool {
    let (any_click, pos, esc) = ctx.input(|i| {
        (
            i.pointer.any_click(),
            i.pointer.interact_pos(),
            i.key_pressed(egui::Key::Escape),
        )
    });
    esc || (any_click && pos.is_some_and(|pos| !rect.contains(pos) && !anchor.contains(pos)))
}
