//! 自绘小控件。egui 原生控件的外观和这套设计差太远，所以按钮、字段、滑杆都自己画。

use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, PointerButton, Rect, Response, Sense, Stroke, Ui, Vec2,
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

/// 面板之间的拖动分隔条（侧栏 / 检查器）。
///
/// 命中区就是整条矩形，返回这一帧指针的**水平位移**（没在拖就是 `None`）。
/// 用相对位移而不是「指针 x − 面板左边界」：分隔条自己会被拖动改变位置，
/// 绝对值写法在抓住的一瞬间会跳一下（分隔条中心与边界差半个条宽）。
///
/// `line_x` 是那条 1px 边框画在哪儿：侧栏在左、检查器在右，两边各有一条
/// 面板自绘的边框。不悬停时**不画线**——边框已经在那儿，再画一条就成了双线。
pub fn divider(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    line_x: f32,
) -> Option<f32> {
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click_and_drag());
    let p = ui.painter();
    let hot = resp.hovered() || resp.dragged();
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        p.line_segment(
            [pos2(line_x, rect.top()), pos2(line_x, rect.bottom())],
            Stroke::new(2.0, ACCENT),
        );
    }
    resp.dragged().then(|| {
        // 拖动刚成立那一帧要把「按下 → 越过阈值」这段位移补上，
        // 否则分隔条会落后指针 6px 左右（egui 的拖动阈值）。
        ui.input(|i| {
            if resp.drag_started() {
                match (i.pointer.interact_pos(), i.pointer.press_origin()) {
                    (Some(now), Some(press)) => now.x - press.x,
                    _ => 0.0,
                }
            } else {
                i.pointer.delta().x
            }
        })
    })
}

/// 滑杆这一帧的手势状态。
///
/// 不能只看 `Response`：egui 在**任何**按键的 `Released` 上都会清掉 `dragged`、
/// `is_pointer_button_down_on`，连 `press_origin` 也一起清。主键按着推子时点一下
/// 中键，`dragged_by(Primary)` 立刻变 false——推子停在那一刻、松手还不落盘。
/// 所以「这次手势是谁开的」由滑杆自己记，跨帧存在 `ctx.data` 里。
pub struct SliderResponse {
    pub response: Response,
    /// 主键这一次按下是从这个滑杆开始的，而且现在还按着。
    pub dragging: bool,
    /// 主键刚在这个滑杆上松开：值定下来了，该落盘/下发/提交事务。
    pub released: bool,
}

pub fn slider(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    value: &mut f32,
    min: f32,
    max: f32,
) -> SliderResponse {
    let hit = Rect::from_min_max(
        pos2(rect.left() - 4.0, rect.center().y - 8.0),
        pos2(rect.right() + 4.0, rect.center().y + 8.0),
    );
    let resp = ui.interact(hit, ui.scope_id().with(id), Sense::click_and_drag());

    // 自己记「主键这次是按在谁身上」：中键松手只清 egui 的 `dragged`，清不掉这条。
    let hold_id = resp.id.with("slider_primary_hold");
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let mut holding = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(hold_id))
        .unwrap_or(false);
    if resp.drag_started_by(PointerButton::Primary)
        || (primary_down && resp.is_pointer_button_down_on())
    {
        holding = true;
    }
    let dragging = holding && primary_down;
    let released = holding && !primary_down;
    let holding = if primary_down { holding } else { false };
    ui.ctx().data_mut(|d| d.insert_temp(hold_id, holding));

    // 只认左键：`dragged()` 不区分按键，两个主面板里中键拖动是平移手势，
    // 用它判定会让「中键划过滑杆」顺手把值改掉。
    //
    // 指针位置优先用 `interact_pointer_pos`；中键松手那一帧 egui 已经把交互
    // 状态清干净，那个会变 None，退回全局指针位置（主键还按着，位置就在滑杆上）。
    if (dragging || resp.clicked())
        && let Some(ptr) = resp
            .interact_pointer_pos()
            .or_else(|| ui.input(|i| i.pointer.interact_pos()))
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
    let hot = resp.hovered() || dragging;
    p.circle_filled(pos2(cx, cy), 5.0, if hot { TEXT } else { TEXT_DIM });
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    SliderResponse {
        response: resp,
        dragging,
        released,
    }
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

/// 峰值 → 0..1 的显示位置。用 dB 刻度：-48 dB 在底、0 dB 在顶，
/// 线性映射会让安静的东西全挤在底部看不出来。
///
/// [`METER_FLOOR`] 就是这条标尺的底：低于它等于看不见，UI 侧可以放心归零，
/// 电平表才有机会彻底停下来、不再请求重绘。
pub const METER_FLOOR: f32 = 0.004;

pub fn meter_fraction(peak: f32) -> f32 {
    if !peak.is_finite() || peak <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * peak.log10();
    ((db + 48.0) / 48.0).clamp(0.0, 1.0)
}

/// 电平条颜色：正常用轨道色/绿，-9 dB 起变黄，-3 dB 起变红。
pub fn meter_color(peak: f32, base: Color32) -> Color32 {
    if !peak.is_finite() || peak <= 0.0 {
        return base;
    }
    let db = 20.0 * peak.log10();
    if db >= -3.0 {
        REC
    } else if db >= -9.0 {
        YELLOW
    } else {
        base
    }
}

/// 横向电平条（主输出用）：一条底槽里画 L/R 两条，右端一格是过载灯。
///
/// `clip` 为 true 时右端整条变红：峰值已经超过 0 dBFS，设备端会把它钳成方波，
/// 这个红灯是唯一能看见的提示（电平条本身在 0 dBFS 就到顶了，再高也画不出区别）。
pub fn level_meter(
    p: &egui::Painter,
    rect: Rect,
    peak_l: f32,
    peak_r: f32,
    base: Color32,
    clip: bool,
) {
    let h = ((rect.height() - 1.0) * 0.5).max(2.0);
    for (i, peak) in [peak_l, peak_r].into_iter().enumerate() {
        let row = Rect::from_min_size(
            pos2(rect.left(), rect.top() + i as f32 * (h + 1.0)),
            Vec2::new(rect.width(), h),
        );
        p.rect_filled(row, CornerRadius::same(1), BG0);
        let f = meter_fraction(peak);
        if f > 0.0 {
            let filled = Rect::from_min_size(row.min, Vec2::new(row.width() * f, row.height()));
            p.rect_filled(filled, CornerRadius::same(1), meter_color(peak, base));
        }
        if clip {
            let light = Rect::from_min_max(
                pos2(row.right() - 3.0, row.top()),
                pos2(row.right(), row.bottom()),
            );
            p.rect_filled(light, CornerRadius::same(1), REC);
        }
    }
}

/// 竖向电平条（轨道头用）：从底往上长，刻度和颜色同横条；削顶时顶端亮一格红。
pub fn level_meter_vertical(p: &egui::Painter, rect: Rect, peak: f32, base: Color32, clip: bool) {
    p.rect_filled(rect, CornerRadius::same(1), BG0);
    let f = meter_fraction(peak);
    if f > 0.0 {
        let h = (rect.height() * f).max(1.0);
        let filled = Rect::from_min_max(pos2(rect.left(), rect.bottom() - h), rect.right_bottom());
        p.rect_filled(filled, CornerRadius::same(1), meter_color(peak, base));
    }
    if clip {
        let light = Rect::from_min_max(rect.left_top(), pos2(rect.right(), rect.top() + 2.0));
        p.rect_filled(light, CornerRadius::same(1), REC);
    }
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
