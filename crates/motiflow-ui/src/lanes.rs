//! 钢琴卷帘下方的表情车道：力度、延音、调制、表情、弯音。
//!
//! 布局、绘制和手势都在这里，卷帘只负责把「车道区占多高、时间轴在哪里」算好。
//! 数据仍然只走 `edit/*` + `Session`：
//!
//! - 单击切换/加选、拖动整组、画笔、框选都是一次手势（`begin_gesture` /
//!   `commit_gesture`），松手只留一层撤销；
//! - 双击事件点/力度柱弹出精确数值输入框；
//! - 车道高度、显示哪些车道属于视图状态，不进撤销栈。
//!
//! 音符选区与 CC 选区互斥：`Delete` 的目标永远确定，不会出现「既删音符又删 CC」
//! 这种一次操作动两批数据的解释。

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Pos2, Rect, Sense, Stroke, Ui, Vec2,
};
use motiflow_core::performance::{ExpressionTarget, PerformanceEvent, value_at};
use motiflow_core::project::{ClipRef, Note, Project};
use motiflow_core::time::{PPQ, Tick};

use crate::data;
use crate::theme::*;
use crate::{App, GestureKind};
use motiflow_workspace::edit;

use super::arrange::EDITOR_UNITS_PER_BAR;

/// 车道栏高度（标题 + 开关片）。
pub const LANE_HEADER_H: f32 = 23.0;
/// 单条车道默认高度；可拖到 24～72。
pub const LANE_DEFAULT_H: f32 = 36.0;
pub const LANE_MIN_H: f32 = 24.0;
pub const LANE_MAX_H: f32 = 72.0;
/// 车道头宽度与卷帘琴键列一致。
pub const LANE_HEAD_W: f32 = 42.0;

/// 可显示的表情车道。顺序固定：力度 → 延音 → 调制 → 表情 → 弯音。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExpressionLane {
    Velocity,
    Sustain,
    Modulation,
    Expression,
    PitchBend,
}

impl ExpressionLane {
    pub const COUNT: usize = 5;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Velocity,
        Self::Sustain,
        Self::Modulation,
        Self::Expression,
        Self::PitchBend,
    ];
    pub const DEFAULT_HEIGHT: f32 = LANE_DEFAULT_H;

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|lane| *lane == self).unwrap_or(0)
    }

    /// 力度不是演奏事件；其余四条映射到 core 的表情目标。
    pub fn target(self) -> Option<ExpressionTarget> {
        match self {
            Self::Velocity => None,
            Self::Sustain => Some(ExpressionTarget::Sustain),
            Self::Modulation => Some(ExpressionTarget::Modulation),
            Self::Expression => Some(ExpressionTarget::Expression),
            Self::PitchBend => Some(ExpressionTarget::PitchBend),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Velocity => "力度",
            Self::Sustain => "延音",
            Self::Modulation => "调制",
            Self::Expression => "表情",
            Self::PitchBend => "弯音",
        }
    }

    /// 车道头完整名字；CC 编号写出来，免得和别的控制器混淆。
    pub fn head_label(self) -> &'static str {
        match self {
            Self::Velocity => "力度",
            Self::Sustain => "延音 CC64",
            Self::Modulation => "调制 CC1",
            Self::Expression => "表情 CC11",
            Self::PitchBend => "弯音",
        }
    }

    /// 车道头第二行的小字：控制器编号。力度/弯音没有 CC 号。
    pub fn cc_label(self) -> &'static str {
        match self {
            Self::Velocity => "",
            Self::Sustain => "CC64",
            Self::Modulation => "CC1",
            Self::Expression => "CC11",
            Self::PitchBend => "PB",
        }
    }

    pub fn color(self) -> Color32 {
        match self {
            Self::Velocity => ACCENT,
            Self::Sustain => BLUE,
            Self::Modulation => GREEN,
            Self::Expression => PURPLE,
            Self::PitchBend => PINK,
        }
    }

    pub fn short_value(self, value: i16) -> String {
        match self {
            Self::PitchBend => format!("{value:+}"),
            _ => format!("{value}"),
        }
    }
}

/// 车道区的实际布局（按可用高度收缩后的结果）。
#[derive(Clone, Debug)]
pub struct LaneLayout {
    pub heights: [f32; ExpressionLane::COUNT],
    pub total: f32,
    pub header_h: f32,
    pub open: Vec<ExpressionLane>,
}

/// 算这一帧车道区占多高。没有打开的车道时也保留标题栏，方便随时加回来。
pub fn layout(app: &App, max_total: f32) -> LaneLayout {
    let open: Vec<ExpressionLane> = ExpressionLane::ALL
        .into_iter()
        .filter(|lane| app.view.expression_lanes.contains(lane))
        .collect();
    let mut heights = app.view.lane_heights;
    if open.is_empty() {
        return LaneLayout {
            heights,
            total: LANE_HEADER_H,
            header_h: LANE_HEADER_H,
            open,
        };
    }
    let available = (max_total - LANE_HEADER_H).max(0.0);
    let desired: f32 = open
        .iter()
        .map(|lane| heights[lane.index()].clamp(LANE_MIN_H, LANE_MAX_H))
        .sum();
    if desired > available && available > 0.0 {
        // 高度是视图状态：空间不够时按比例收缩，仍保留可点击的最小高度。
        let scale = available / desired;
        let mut used = 0.0;
        for lane in &open {
            heights[lane.index()] = (heights[lane.index()] * scale).max(16.0);
            used += heights[lane.index()];
        }
        if used > available {
            let each = (available / open.len() as f32).max(12.0);
            for lane in &open {
                heights[lane.index()] = each;
            }
        }
    }
    let total = LANE_HEADER_H + open.iter().map(|lane| heights[lane.index()]).sum::<f32>();
    LaneLayout {
        heights,
        total,
        header_h: LANE_HEADER_H,
        open,
    }
}

/// 时间轴换算需要的只读参数（与卷帘共用同一把尺子）。
#[derive(Clone, Copy, Debug)]
pub struct LaneView {
    pub left: f32,
    pub right: f32,
    pub grid_left: f32,
    pub clip_start: Tick,
    pub clip_length: Tick,
    pub clip_start_units: f32,
    pub phase_units: f32,
    pub scroll_x: f32,
    pub zoom_x: f32,
    pub first_bar: i32,
    pub last_bar: i32,
}

impl LaneView {
    fn tick_x(&self, project: &Project, tick: Tick) -> f32 {
        let units = data::tick_to_bars(project, tick) * EDITOR_UNITS_PER_BAR;
        self.grid_left + (units - self.clip_start_units) * self.zoom_x - self.scroll_x
    }

    fn local_tick_x(&self, project: &Project, tick: Tick) -> f32 {
        self.tick_x(project, self.clip_start + tick)
    }

    /// 屏幕 x → 片段内 tick（夹在 0..片段长度）。
    fn tick_at(&self, project: &Project, x: f32) -> Tick {
        // 先按**片段内**显示单位夹一次：指针拖到视口外时不能让
        // `bars_to_ticks` 走到 i64::MIN/MAX 哨兵，再做减法就会溢出。
        let local_units = (x - self.grid_left + self.scroll_x) / self.zoom_x.max(1e-6);
        if local_units <= 0.0 {
            return Tick::ZERO;
        }
        let clip_units = (data::tick_to_bars(project, self.clip_start + self.clip_length)
            * EDITOR_UNITS_PER_BAR
            - self.clip_start_units)
            .max(0.0);
        if local_units >= clip_units {
            return self.clip_length;
        }
        let bars = (self.clip_start_units + local_units) / EDITOR_UNITS_PER_BAR;
        let absolute = data::bars_to_ticks(project, bars);
        (absolute - self.clip_start).clamp(Tick::ZERO, self.clip_length)
    }
}

/// 正在进行的车道拖动。
#[derive(Clone, Debug)]
pub struct LaneDrag {
    pub at: ClipRef,
    pub lane: ExpressionLane,
    pub row: Rect,
    pub start_pointer: Pos2,
    pub kind: LaneDragKind,
}

#[derive(Clone, Debug)]
pub enum LaneDragKind {
    /// 力度：每个选中的音符各有一条原始值。
    Velocity { snapshot: Vec<(usize, u8)> },
    /// 拖已有的 CC / 弯音点（整组一起动）。`base` 是按下时的整条车道，
    /// `selected` 是其中的下标：拖动期间不依赖 `clip.performance` 的全局下标
    /// （`replace_lane` 会把车道事件重新排到后面，全局下标会漂）。
    MoveEvents {
        base: Vec<PerformanceEvent>,
        selected: Vec<usize>,
    },
    /// 空白处拖画。`base` 是拖画前的整条车道；`last_tick` 用来补齐跳过的网格。
    Brush {
        base: Vec<PerformanceEvent>,
        last_tick: Option<Tick>,
        value: i16,
    },
}

#[derive(Clone, Debug)]
pub struct LaneMarquee {
    pub at: ClipRef,
    pub lane: ExpressionLane,
    pub body: Rect,
    pub start: Pos2,
    pub current: Pos2,
    pub additive: bool,
}

/// 双击弹出的精确数值输入框。
#[derive(Clone, Debug)]
pub struct LaneValueEdit {
    pub at: ClipRef,
    pub lane: ExpressionLane,
    /// `clip.performance` 全局下标（CC / 弯音）。
    pub event: Option<usize>,
    /// 音符下标（力度）。
    pub note: Option<usize>,
    pub rect: Rect,
    pub text: String,
    pub focused: bool,
}

/// 绘制并处理车道区。调用方已经把卷帘网格的底边抬到车道区上方。
#[allow(clippy::too_many_arguments)]
pub fn lanes(
    app: &mut App,
    ui: &mut Ui,
    painter: &egui::Painter,
    body: Rect,
    layout: &LaneLayout,
    view: LaneView,
) {
    let Some(at) = app.state.refs.editor_clip else {
        return;
    };
    let Some((clip_notes, clip_performance)) = app
        .project()
        .clip(at)
        .map(|clip| (clip.notes.clone(), clip.performance.clone()))
    else {
        return;
    };
    let top = body.bottom() - layout.total;
    let header = Rect::from_min_max(
        pos2(body.left(), top),
        pos2(body.right(), top + layout.header_h),
    );
    let lanes_p = painter.with_clip_rect(body);
    // 只铺车道区：body 是整块卷帘，铺满会把上一轮画的音符和网格盖掉。
    let lane_area = Rect::from_min_max(pos2(body.left(), top), body.right_bottom());
    lanes_p.rect_filled(lane_area, CornerRadius::ZERO, BG2);
    lanes_p.rect_filled(header, CornerRadius::ZERO, BG1);
    lanes_p.line_segment(
        [header.left_bottom(), header.right_bottom()],
        Stroke::new(1.0, BORDER),
    );
    draw_header(app, ui, &lanes_p, header);

    let mut y = header.bottom();
    let mut actions: Vec<Action> = Vec::new();
    for lane in &layout.open {
        let height = layout.heights[lane.index()];
        let row = Rect::from_min_max(pos2(body.left(), y), pos2(body.right(), y + height));
        y += height;
        if row.height() <= 0.0 {
            continue;
        }
        let head = Rect::from_min_max(row.min, pos2(row.left() + LANE_HEAD_W, row.bottom()));
        let lane_body = Rect::from_min_max(pos2(head.right(), row.top()), row.right_bottom());
        #[cfg(test)]
        crate::probe::record_lane_body(lane.index() as u8, lane_body);
        lanes_p.rect_filled(row, CornerRadius::ZERO, BG2);
        lanes_p.rect_filled(head, CornerRadius::ZERO, BG1);
        lanes_p.line_segment(
            [head.right_top(), head.right_bottom()],
            Stroke::new(1.0, BORDER_HI),
        );
        lanes_p.line_segment(
            [row.left_bottom(), row.right_bottom()],
            Stroke::new(1.0, BORDER),
        );
        draw_grid(app, &lanes_p, lane_body, &view);
        draw_head(app, &lanes_p, head, *lane, &clip_performance);
        draw_resize(app, ui, head, *lane, height);
        match lane {
            ExpressionLane::Velocity => draw_velocity(
                app,
                ui,
                &lanes_p,
                lane_body,
                *lane,
                &clip_notes,
                &view,
                &mut actions,
            ),
            ExpressionLane::Sustain => draw_step_lane(
                app,
                ui,
                &lanes_p,
                lane_body,
                *lane,
                &clip_performance,
                &view,
                &mut actions,
            ),
            ExpressionLane::Modulation | ExpressionLane::Expression | ExpressionLane::PitchBend => {
                draw_line_lane(
                    app,
                    ui,
                    &lanes_p,
                    lane_body,
                    *lane,
                    &clip_performance,
                    &view,
                    &mut actions,
                )
            }
        }
    }

    // 播放头贯穿所有车道。
    {
        let project = app.project();
        let units = data::tick_to_bars(project, view.clip_length) * EDITOR_UNITS_PER_BAR;
        let local =
            (app.state.playhead * EDITOR_UNITS_PER_BAR - view.clip_start_units) * view.zoom_x;
        if local >= 0.0 && local <= units * view.zoom_x {
            let x = view.grid_left + local - view.scroll_x;
            if x >= view.grid_left - 1.0 && x <= view.right {
                lanes_p.line_segment(
                    [pos2(x, header.top()), pos2(x, body.bottom())],
                    Stroke::new(1.5, ACCENT),
                );
            }
        }
    }

    if let Some(marquee) = &mut app.view.lane_marquee
        && let Some(ptr) = ui.input(|i| i.pointer.interact_pos())
    {
        marquee.current = ptr;
    }
    if let Some(marquee) = app.view.lane_marquee.clone() {
        let rect = Rect::from_two_pos(marquee.start, marquee.current);
        lanes_p.rect_filled(rect, CornerRadius::ZERO, alpha(ACCENT, 0.10));
        lanes_p.rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(1.0, ACCENT),
            egui::StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        ui.ctx().request_repaint();
    }

    continue_drag(app, ui, &view);
    finish_marquee(app, ui, &view, &clip_performance);
    for action in actions {
        apply_action(app, ui, &view, action, &clip_notes, &clip_performance);
    }
    // 指针在车道外松开也要收尾。
    if !ui.input(|i| i.pointer.primary_down()) && app.view.lane_drag.take().is_some() {
        app.commit_gesture();
        clear_lane_selection(app);
    }
    draw_value_editor(app, ui.ctx());
}

/// 车道栏：标题 + 五个开关片 + 右侧提示。
fn draw_header(app: &mut App, ui: &mut Ui, p: &egui::Painter, header: Rect) {
    text(
        p,
        pos2(header.left() + 8.0, header.center().y),
        Align2::LEFT_CENTER,
        "表情车道",
        f(9.5),
        TEXT_FAINT,
        0.0,
    );
    let mut x = header.left() + 58.0;
    for lane in ExpressionLane::ALL {
        let active = app.view.expression_lanes.contains(&lane);
        let width = text_size(p, lane.label(), f(9.0), 0.0).x + 14.0;
        let chip = Rect::from_min_size(pos2(x, header.center().y - 8.0), Vec2::new(width, 16.0));
        #[cfg(test)]
        crate::probe::record_lane_chip(lane.index() as u8, chip);
        let resp = ui.interact(
            chip,
            ui.scope_id().with(("lane_chip", lane.index())),
            Sense::click(),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        p.rect_filled(
            chip,
            CornerRadius::same(4),
            if active {
                alpha(lane.color(), 0.20)
            } else if resp.hovered() {
                BG3
            } else {
                BG2
            },
        );
        p.rect_stroke(
            chip,
            CornerRadius::same(4),
            Stroke::new(
                1.0,
                if active {
                    alpha(lane.color(), 0.70)
                } else {
                    BORDER
                },
            ),
            egui::StrokeKind::Inside,
        );
        text(
            p,
            chip.center(),
            Align2::CENTER_CENTER,
            lane.label(),
            f(9.0),
            if active { TEXT } else { TEXT_DIM },
            0.0,
        );
        if resp.clicked() {
            app.toggle_expression_lane(lane);
            ui.ctx().request_repaint();
        }
        x = chip.right() + 5.0;
    }
    let hint = "双击数值 · Shift+拖空白框选 · 拖车道头底边改高度";
    text_elided(
        p,
        pos2(header.right() - 8.0, header.center().y),
        Align2::RIGHT_CENTER,
        hint,
        f(8.5),
        TEXT_FAINT,
        0.0,
        (header.right() - 8.0 - x).max(20.0),
    );
}

fn draw_grid(app: &App, p: &egui::Painter, body: Rect, view: &LaneView) {
    let project = app.project();
    let bar_px = EDITOR_UNITS_PER_BAR * view.zoom_x;
    if bar_px < 2.0 {
        return;
    }
    for local_bar in view.first_bar..=view.last_bar {
        let units = local_bar as f32 * EDITOR_UNITS_PER_BAR - view.phase_units;
        let x = view.grid_left + units * view.zoom_x - view.scroll_x;
        if x < body.left() || x > body.right() {
            continue;
        }
        p.line_segment(
            [pos2(x, body.top()), pos2(x, body.bottom())],
            Stroke::new(1.0, BORDER_HI),
        );
    }
    if view.zoom_x / 2.0 >= 4.0 {
        let minor = Tick(PPQ / 2);
        let start = view.tick_at(project, body.left());
        let end = view.tick_at(project, body.right());
        let mut tick = Tick((start.0 / minor.0) * minor.0);
        while tick <= end {
            let x = view.local_tick_x(project, tick);
            if x >= body.left() && x <= body.right() {
                let color = if tick.0.rem_euclid(PPQ) == 0 {
                    rgba(0xffffff, 0.06)
                } else {
                    rgba(0xffffff, 0.03)
                };
                p.line_segment(
                    [pos2(x, body.top()), pos2(x, body.bottom())],
                    Stroke::new(1.0, color),
                );
            }
            tick += minor;
        }
    }
}

/// 车道头：名字、播放头处的值、选中数量。
fn draw_head(
    app: &App,
    p: &egui::Painter,
    head: Rect,
    lane: ExpressionLane,
    performance: &[PerformanceEvent],
) {
    p.rect_filled(
        Rect::from_min_max(
            pos2(head.left(), head.top()),
            pos2(head.left() + 2.0, head.bottom()),
        ),
        CornerRadius::ZERO,
        alpha(lane.color(), 0.55),
    );
    text(
        p,
        pos2(head.left() + 6.0, head.top() + 8.0),
        Align2::LEFT_CENTER,
        lane.label(),
        fsb(9.0),
        TEXT_DIM,
        0.0,
    );
    if !lane.cc_label().is_empty() {
        text(
            p,
            pos2(head.left() + 6.0, head.top() + 18.0),
            Align2::LEFT_CENTER,
            lane.cc_label(),
            f(7.0),
            TEXT_FAINT,
            0.0,
        );
    }
    let value = lane_value_at_playhead(app, lane, performance);
    text(
        p,
        pos2(head.right() - 5.0, head.bottom() - 8.0),
        Align2::RIGHT_CENTER,
        value,
        f(8.5),
        alpha(lane.color(), 0.95),
        0.0,
    );
    let selected = if lane == ExpressionLane::Velocity {
        app.selected_note_indices().len()
    } else if app.view.lane_selection_lane == Some(lane) {
        app.view.lane_selection.len()
    } else {
        0
    };
    if selected > 0 {
        text(
            p,
            pos2(head.left() + 6.0, head.bottom() - 8.0),
            Align2::LEFT_CENTER,
            format!("选 {selected}"),
            f(8.0),
            TEXT_FAINT,
            0.0,
        );
    }
}

fn lane_value_at_playhead(
    app: &App,
    lane: ExpressionLane,
    performance: &[PerformanceEvent],
) -> String {
    let project = app.project();
    let playhead = data::bars_to_ticks(project, app.state.playhead);
    let Some(at) = app.state.refs.editor_clip else {
        return String::new();
    };
    let Some(clip) = project.clip(at) else {
        return String::new();
    };
    let relative = (playhead - clip.start).clamp(Tick::ZERO, clip.length);
    match lane {
        ExpressionLane::Velocity => {
            let selected = app.selected_note_indices();
            selected
                .first()
                .and_then(|index| clip.notes.get(*index))
                .map(|note| format!("{}", note.velocity))
                .unwrap_or_else(|| "—".to_owned())
        }
        _ => lane
            .target()
            .map(|target| lane.short_value(value_at(performance, target, relative)))
            .unwrap_or_default(),
    }
}

fn draw_resize(app: &mut App, ui: &mut Ui, head: Rect, lane: ExpressionLane, height: f32) {
    let resize = Rect::from_min_max(
        pos2(head.left(), head.bottom() - 4.0),
        pos2(head.right(), head.bottom()),
    );
    #[cfg(test)]
    crate::probe::record_lane_resize(lane.index() as u8, resize);
    let resp = ui.interact(
        resize,
        ui.scope_id().with(("lane_resize", lane.index())),
        Sense::click_and_drag(),
    );
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
    }
    if resp.drag_started_by(egui::PointerButton::Primary)
        && let Some(ptr) = resp.interact_pointer_pos()
    {
        // 用按下点而不是越阈值后的当前位置：差 6px 才开拖，用当前位置会吞掉前 6px。
        let origin_y = ui
            .input(|i| i.pointer.press_origin())
            .map_or(ptr.y, |origin| origin.y);
        app.view.lane_resize = Some((lane, origin_y, height));
    }
    if let Some((resizing, start_y, start_h)) = app.view.lane_resize
        && resizing == lane
    {
        if resp.dragged_by(egui::PointerButton::Primary)
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            app.view.lane_heights[lane.index()] =
                (start_h - (ptr.y - start_y)).clamp(LANE_MIN_H, LANE_MAX_H);
            ui.ctx().request_repaint();
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            app.view.lane_resize = None;
        }
    }
}

// ---------------------------------------------------------------- 力度

#[allow(clippy::too_many_arguments)]
fn draw_velocity(
    app: &mut App,
    ui: &mut Ui,
    p: &egui::Painter,
    body: Rect,
    lane: ExpressionLane,
    notes: &[Note],
    view: &LaneView,
    actions: &mut Vec<Action>,
) {
    let project = app.project();
    let color = lane.color();
    let height = (body.height() - 6.0).max(1.0);
    let mut bars = Vec::new();
    for (index, note) in notes.iter().enumerate() {
        let x = view.local_tick_x(project, note.at);
        if x < body.left() - 4.0 || x > body.right() + 4.0 {
            continue;
        }
        let h = (f32::from(note.velocity) / 127.0 * height).max(2.0);
        let bar = Rect::from_min_max(
            pos2(x - 1.5, body.bottom() - 3.0 - h),
            pos2(x + 1.5, body.bottom() - 3.0),
        );
        let selected = app.note_is_selected(index);
        p.rect_filled(
            bar,
            CornerRadius::same(1),
            if selected {
                Color32::WHITE
            } else {
                alpha(color, 0.78)
            },
        );
        bars.push((index, bar));
    }
    let bg = ui.interact(
        body,
        ui.scope_id().with(("lane_velocity", view.clip_start.0)),
        Sense::click_and_drag(),
    );
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let press = press_origin(ui, body);
    let point_at_press = press.is_some_and(|pos| {
        bars.iter().any(|(_, bar)| {
            (bar.left() - 3.0..=bar.right() + 3.0).contains(&pos.x) && body.contains(pos)
        })
    });
    let mut point_hit = false;
    for (index, bar) in bars {
        let hit_rect = Rect::from_min_max(
            pos2(bar.left() - 3.0, body.top()),
            pos2(bar.right() + 3.0, body.bottom()),
        );
        #[cfg(test)]
        crate::probe::record_lane_point(lane.index() as u8, index, hit_rect);
        let resp = ui.interact(
            hit_rect,
            ui.scope_id().with(("lane_vel_note", index)),
            Sense::click_and_drag(),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            point_hit = true;
        }
        // 同一 tick 的和弦在力度车道里叠成一根柱，视觉上分不出来：
        // 点/拖它就应该作用于这一整组，而不是只抓到循环里最后一个。
        let chord: Vec<usize> = notes
            .iter()
            .enumerate()
            .filter(|(_, candidate)| candidate.at == notes[index].at)
            .map(|(chord_index, _)| chord_index)
            .collect();
        if resp.clicked() {
            app.clear_lane_selection();
            if ui.input(|i| i.modifiers.command) {
                for chord_index in &chord {
                    app.toggle_note_selection(*chord_index);
                }
            } else {
                app.view.selected_notes = chord.iter().copied().collect();
            }
        }
        if resp.double_clicked() {
            actions.push(Action::OpenValueEdit {
                lane,
                event: None,
                note: Some(index),
                rect: hit_rect,
            });
        }
        if resp.drag_started_by(egui::PointerButton::Primary)
            && !app.in_gesture()
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            if ui.input(|i| i.modifiers.shift) {
                actions.push(Action::BeginMarquee {
                    lane,
                    body,
                    start: press.filter(|pos| body.contains(*pos)).unwrap_or(ptr),
                    current: ptr,
                });
                continue;
            }
            let group: Vec<usize> =
                if app.note_is_selected(index) && app.selected_note_indices().len() > 1 {
                    app.selected_note_indices()
                } else {
                    app.view.selected_notes = chord.iter().copied().collect();
                    chord.clone()
                };
            clear_lane_selection(app);
            app.begin_gesture(GestureKind::Structure);
            app.view.lane_drag = Some(LaneDrag {
                at: app
                    .state
                    .refs
                    .editor_clip
                    .expect("车道只在有编辑目标时绘制"),
                lane,
                row: body,
                start_pointer: ptr,
                kind: LaneDragKind::Velocity {
                    snapshot: group
                        .into_iter()
                        .filter_map(|index| notes.get(index).map(|note| (index, note.velocity)))
                        .collect(),
                },
            });
        }
    }
    if body.contains(pointer.unwrap_or(Pos2::ZERO)) && bg.clicked() && !point_hit {
        app.clear_note_selection();
        clear_lane_selection(app);
    }
    if bg.drag_started_by(egui::PointerButton::Primary)
        && ui.input(|i| i.modifiers.shift)
        && !point_at_press
        && let Some(ptr) = bg.interact_pointer_pos()
    {
        let anchor = press.filter(|pos| body.contains(*pos)).unwrap_or(ptr);
        actions.push(Action::BeginMarquee {
            lane,
            body,
            start: anchor,
            current: ptr,
        });
    }
}

// ---------------------------------------------------------------- 延音（阶梯）

#[allow(clippy::too_many_arguments)]
fn draw_step_lane(
    app: &mut App,
    ui: &mut Ui,
    p: &egui::Painter,
    body: Rect,
    lane: ExpressionLane,
    performance: &[PerformanceEvent],
    view: &LaneView,
    actions: &mut Vec<Action>,
) {
    let target = lane.target().expect("延音有 CC 目标");
    let project = app.project();
    let color = lane.color();
    let span = (body.height() - 6.0).max(1.0);
    let y_of = |value: i16| body.bottom() - 3.0 - f32::from(value) / 127.0 * span;
    let mut events = Vec::new();
    let mut last_tick = Tick::ZERO;
    let mut last_value = target.default_value();
    let mut segment_start = body.left();
    for (index, event) in performance.iter().enumerate() {
        if !target.matches(&event.kind) || event.at > view.clip_length {
            continue;
        }
        let Some(value) = target.value_of(&event.kind) else {
            continue;
        };
        let x = view
            .local_tick_x(project, event.at)
            .clamp(body.left(), body.right());
        let from_x = view
            .local_tick_x(project, last_tick)
            .clamp(body.left(), body.right());
        if last_value != 0 {
            let y = y_of(last_value);
            p.rect_filled(
                Rect::from_min_max(pos2(segment_start, y), pos2(x, body.bottom())),
                CornerRadius::ZERO,
                alpha(color, 0.14),
            );
        }
        p.line_segment(
            [pos2(from_x, y_of(last_value)), pos2(x, y_of(last_value))],
            Stroke::new(1.5, color),
        );
        p.line_segment(
            [pos2(x, y_of(last_value)), pos2(x, y_of(value))],
            Stroke::new(1.5, color),
        );
        events.push((index, x, y_of(value)));
        segment_start = x;
        last_tick = event.at;
        last_value = value;
    }
    if last_value != 0 {
        let y = y_of(last_value);
        p.rect_filled(
            Rect::from_min_max(pos2(segment_start, y), pos2(body.right(), body.bottom())),
            CornerRadius::ZERO,
            alpha(color, 0.14),
        );
    }
    let tail_x = view
        .local_tick_x(project, last_tick)
        .clamp(body.left(), body.right());
    p.line_segment(
        [
            pos2(tail_x, y_of(last_value)),
            pos2(body.right(), y_of(last_value)),
        ],
        Stroke::new(1.5, color),
    );

    let bg = ui.interact(
        body,
        ui.scope_id().with(("lane_step", view.clip_start.0)),
        Sense::click_and_drag(),
    );
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let press = press_origin(ui, body);
    let point_at_press = press.is_some_and(|pos| {
        events
            .iter()
            .any(|(_, x, y)| Rect::from_center_size(pos2(*x, *y), Vec2::splat(8.0)).contains(pos))
    });
    let mut point_hit = false;
    for (index, x, y) in events {
        let rect = Rect::from_center_size(pos2(x, y), Vec2::splat(8.0));
        #[cfg(test)]
        crate::probe::record_lane_point(lane.index() as u8, index, rect);
        let resp = ui.interact(
            rect,
            ui.scope_id().with(("lane_step_pt", index)),
            Sense::click_and_drag(),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            point_hit = true;
        }
        if resp.double_clicked() {
            actions.push(Action::OpenValueEdit {
                lane,
                event: Some(index),
                note: None,
                rect,
            });
        }
        if resp.clicked() {
            if ui.input(|i| i.modifiers.command) {
                actions.push(Action::SelectEvent {
                    lane,
                    index,
                    additive: true,
                });
            } else {
                actions.push(Action::ToggleSustain { index });
            }
        }
        if resp.drag_started_by(egui::PointerButton::Primary)
            && !app.in_gesture()
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            if ui.input(|i| i.modifiers.shift) {
                actions.push(Action::BeginMarquee {
                    lane,
                    body,
                    start: press.filter(|pos| body.contains(*pos)).unwrap_or(ptr),
                    current: ptr,
                });
            } else {
                actions.push(Action::BeginEventDrag {
                    lane,
                    index,
                    pointer: ptr,
                    row: body,
                });
            }
        }
    }
    if body.contains(pointer.unwrap_or(Pos2::ZERO)) && bg.clicked() && !point_hit {
        clear_lane_selection(app);
    }
    if bg.drag_started_by(egui::PointerButton::Primary)
        && !ui.input(|i| i.modifiers.shift)
        && !point_at_press
        && let Some(ptr) = bg.interact_pointer_pos()
    {
        actions.push(Action::BeginBrush {
            lane,
            pointer: ptr,
            row: body,
        });
    }
    if bg.drag_started_by(egui::PointerButton::Primary)
        && ui.input(|i| i.modifiers.shift)
        && !point_at_press
        && let Some(ptr) = bg.interact_pointer_pos()
    {
        let anchor = press.filter(|pos| body.contains(*pos)).unwrap_or(ptr);
        actions.push(Action::BeginMarquee {
            lane,
            body,
            start: anchor,
            current: ptr,
        });
    }
}

// ---------------------------------------------------------------- CC1 / CC11 / 弯音

#[allow(clippy::too_many_arguments)]
fn draw_line_lane(
    app: &mut App,
    ui: &mut Ui,
    p: &egui::Painter,
    body: Rect,
    lane: ExpressionLane,
    performance: &[PerformanceEvent],
    view: &LaneView,
    actions: &mut Vec<Action>,
) {
    let target = lane.target().expect("连续车道有表情目标");
    let project = app.project();
    let color = lane.color();
    let default = target.default_value();
    if lane == ExpressionLane::PitchBend {
        let zero = value_y(lane, body, 0);
        p.add(egui::Shape::dashed_line(
            &[pos2(body.left(), zero), pos2(body.right(), zero)],
            Stroke::new(1.0, rgba(0xffffff, 0.18)),
            4.0,
            4.0,
        ));
    }
    let mut points = vec![pos2(
        view.local_tick_x(project, Tick::ZERO)
            .clamp(body.left(), body.right()),
        value_y(lane, body, default),
    )];
    let mut events = Vec::new();
    for (index, event) in performance.iter().enumerate() {
        if !target.matches(&event.kind) || event.at > view.clip_length {
            continue;
        }
        let Some(value) = target.value_of(&event.kind) else {
            continue;
        };
        let x = view
            .local_tick_x(project, event.at)
            .clamp(body.left(), body.right());
        let y = value_y(lane, body, value);
        points.push(pos2(x, y));
        events.push((index, x, y));
    }
    points.push(pos2(
        body.right(),
        points
            .last()
            .map_or(value_y(lane, body, default), |point| point.y),
    ));
    p.add(egui::Shape::line(points, Stroke::new(1.5, color)));
    for (index, x, y) in &events {
        let selected =
            app.view.lane_selection_lane == Some(lane) && app.view.lane_selection.contains(index);
        let hovered = ui.input(|i| i.pointer.hover_pos()).is_some_and(|ptr| {
            Rect::from_center_size(pos2(*x, *y), Vec2::splat(8.0)).contains(ptr)
        });
        p.circle_filled(
            pos2(*x, *y),
            if selected || hovered { 3.5 } else { 2.5 },
            if selected { Color32::WHITE } else { color },
        );
    }

    let bg = ui.interact(
        body,
        ui.scope_id()
            .with(("lane_line", lane.index(), view.clip_start.0)),
        Sense::click_and_drag(),
    );
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let press = press_origin(ui, body);
    let point_at_press = press.is_some_and(|pos| {
        events
            .iter()
            .any(|(_, x, y)| Rect::from_center_size(pos2(*x, *y), Vec2::splat(8.0)).contains(pos))
    });
    let mut point_hit = false;
    for (index, x, y) in events {
        let rect = Rect::from_center_size(pos2(x, y), Vec2::splat(8.0));
        #[cfg(test)]
        crate::probe::record_lane_point(lane.index() as u8, index, rect);
        let resp = ui.interact(
            rect,
            ui.scope_id().with(("lane_line_pt", lane.index(), index)),
            Sense::click_and_drag(),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            point_hit = true;
        }
        if resp.double_clicked() {
            actions.push(Action::OpenValueEdit {
                lane,
                event: Some(index),
                note: None,
                rect,
            });
        }
        if resp.clicked() {
            actions.push(Action::SelectEvent {
                lane,
                index,
                additive: ui.input(|i| i.modifiers.command),
            });
        }
        if resp.drag_started_by(egui::PointerButton::Primary)
            && !app.in_gesture()
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            if ui.input(|i| i.modifiers.shift) {
                actions.push(Action::BeginMarquee {
                    lane,
                    body,
                    start: press.filter(|pos| body.contains(*pos)).unwrap_or(ptr),
                    current: ptr,
                });
            } else {
                actions.push(Action::BeginEventDrag {
                    lane,
                    index,
                    pointer: ptr,
                    row: body,
                });
            }
        }
    }
    if body.contains(pointer.unwrap_or(Pos2::ZERO)) && bg.clicked() && !point_hit {
        clear_lane_selection(app);
    }
    if bg.drag_started_by(egui::PointerButton::Primary)
        && !ui.input(|i| i.modifiers.shift)
        && !point_at_press
        && let Some(ptr) = bg.interact_pointer_pos()
    {
        actions.push(Action::BeginBrush {
            lane,
            pointer: ptr,
            row: body,
        });
    }
    if bg.drag_started_by(egui::PointerButton::Primary)
        && ui.input(|i| i.modifiers.shift)
        && !point_at_press
        && let Some(ptr) = bg.interact_pointer_pos()
    {
        let anchor = press.filter(|pos| body.contains(*pos)).unwrap_or(ptr);
        actions.push(Action::BeginMarquee {
            lane,
            body,
            start: anchor,
            current: ptr,
        });
    }
}

fn press_origin(ui: &Ui, body: Rect) -> Option<Pos2> {
    ui.input(|i| i.pointer.press_origin())
        .filter(|pos| body.contains(*pos))
}

fn value_y(lane: ExpressionLane, body: Rect, value: i16) -> f32 {
    if lane == ExpressionLane::PitchBend {
        let half = (body.height() / 2.0 - 4.0).max(1.0);
        body.center().y - f32::from(value) / 8192.0 * half
    } else {
        let span = (body.height() - 6.0).max(1.0);
        body.bottom() - 3.0 - f32::from(value) / 127.0 * span
    }
}

fn value_at_y(lane: ExpressionLane, body: Rect, y: f32) -> i16 {
    if lane == ExpressionLane::PitchBend {
        let half = (body.height() / 2.0 - 4.0).max(1.0);
        let raw = ((body.center().y - y) / half * 8192.0).round() as i32;
        quantize_pitch(raw).clamp(-8192, 8191) as i16
    } else {
        let span = (body.height() - 6.0).max(1.0);
        let raw = ((body.bottom() - 3.0 - y) / span * 127.0).round() as i32;
        let raw = raw.clamp(0, 127);
        if raw == 127 {
            127
        } else {
            (raw / 8 * 8) as i16
        }
    }
}

fn quantize_pitch(raw: i32) -> i32 {
    (raw as f32 / 256.0).round() as i32 * 256
}

fn sustain_value(value: i16) -> i16 {
    if value >= 64 { 127 } else { 0 }
}

/// 屏幕 x → 片段内、贴着当前网格的 tick。画笔落点必须可对齐，否则用户
/// 开着小节网格画出来的 CC 会全在网格之间。
fn snapped_tick_at(app: &App, view: &LaneView, grid: Tick, x: f32) -> Tick {
    let raw = view.tick_at(app.project(), x);
    if grid <= Tick(1) {
        return raw;
    }
    (data::snap_tick(view.clip_start + raw, grid) - view.clip_start)
        .clamp(Tick::ZERO, view.clip_length)
}

// ---------------------------------------------------------------- 动作

enum Action {
    SelectEvent {
        lane: ExpressionLane,
        index: usize,
        additive: bool,
    },
    ToggleSustain {
        index: usize,
    },
    BeginEventDrag {
        lane: ExpressionLane,
        index: usize,
        pointer: Pos2,
        row: Rect,
    },
    BeginBrush {
        lane: ExpressionLane,
        pointer: Pos2,
        row: Rect,
    },
    BeginMarquee {
        lane: ExpressionLane,
        body: Rect,
        start: Pos2,
        current: Pos2,
    },
    OpenValueEdit {
        lane: ExpressionLane,
        event: Option<usize>,
        note: Option<usize>,
        rect: Rect,
    },
}

fn apply_action(
    app: &mut App,
    ui: &mut Ui,
    view: &LaneView,
    action: Action,
    notes: &[Note],
    performance: &[PerformanceEvent],
) {
    let Some(at) = app.state.refs.editor_clip else {
        return;
    };
    let grid = app.edit_snap_grid();
    match action {
        Action::SelectEvent {
            lane,
            index,
            additive,
        } => {
            app.clear_note_selection();
            app.view.lane_selection_lane = Some(lane);
            if additive {
                if !app.view.lane_selection.remove(&index) {
                    app.view.lane_selection.insert(index);
                }
            } else {
                app.view.lane_selection.clear();
                app.view.lane_selection.insert(index);
            }
            if let Some(value) = performance.get(index).and_then(|event| {
                lane.target()
                    .and_then(|target| target.value_of(&event.kind))
            }) {
                app.view.status_hint = format!(
                    "{}：{}（Ctrl 加减选，Delete 删除）",
                    lane.head_label(),
                    value
                );
            }
        }
        Action::ToggleSustain { index } => {
            let Some(event) = performance.get(index).copied() else {
                return;
            };
            let Some(value) = ExpressionTarget::Sustain.value_of(&event.kind) else {
                return;
            };
            let next = if value == 0 { 127 } else { 0 };
            let mut lane: Vec<PerformanceEvent> = performance
                .iter()
                .copied()
                .filter(|event| ExpressionTarget::Sustain.matches(&event.kind))
                .collect();
            let lane_index = performance[..index]
                .iter()
                .filter(|event| ExpressionTarget::Sustain.matches(&event.kind))
                .count();
            if let Some(slot) = lane.get_mut(lane_index)
                && let Some(replacement) = ExpressionTarget::Sustain.event(slot.at, next)
            {
                *slot = replacement;
            }
            let commit = app.state.session.apply(&mut app.state.refs, |project| {
                edit::performance::set_lane(project, at, ExpressionTarget::Sustain, lane)
                    .map(|changes| ((), changes))
            });
            match commit {
                Ok(commit) => {
                    if commit.changed {
                        app.after_edit(&commit.changes);
                    }
                    clear_lane_selection(app);
                    app.view.lane_selection_lane = Some(ExpressionLane::Sustain);
                    // `set_lane` 会重排整条车道；按 tick 重新找，别沿用旧下标。
                    if let Some(index) = app.project().clip(at).and_then(|clip| {
                        clip.performance.iter().position(|candidate| {
                            ExpressionTarget::Sustain.matches(&candidate.kind)
                                && candidate.at == event.at
                        })
                    }) {
                        app.view.lane_selection.insert(index);
                    }
                    app.view.status_hint =
                        format!("延音：{}", if next == 127 { "踩下" } else { "抬起" });
                }
                Err(err) => app.note_edit_error(&err),
            }
        }
        Action::BeginEventDrag {
            lane,
            index,
            pointer,
            row,
        } => {
            if app.in_gesture() {
                return;
            }
            app.clear_note_selection();
            if app.view.lane_selection_lane != Some(lane)
                || !app.view.lane_selection.contains(&index)
            {
                app.view.lane_selection_lane = Some(lane);
                app.view.lane_selection.clear();
                app.view.lane_selection.insert(index);
            }
            app.begin_gesture(GestureKind::Structure);
            let target = lane.target();
            let base_lane: Vec<PerformanceEvent> = performance
                .iter()
                .copied()
                .filter(|event| target.is_some_and(|target| target.matches(&event.kind)))
                .collect();
            let selected: Vec<usize> = performance
                .iter()
                .enumerate()
                .filter(|(index, event)| {
                    app.view.lane_selection.contains(index)
                        && target.is_some_and(|target| target.matches(&event.kind))
                })
                .filter_map(|(_, event)| base_lane.iter().position(|candidate| candidate == event))
                .collect();
            app.view.lane_drag = Some(LaneDrag {
                at,
                lane,
                row,
                start_pointer: pointer,
                kind: LaneDragKind::MoveEvents {
                    base: base_lane,
                    selected,
                },
            });
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        Action::BeginBrush { lane, pointer, row } => {
            let Some(target) = lane.target() else {
                return;
            };
            if app.in_gesture() {
                return;
            }
            app.clear_note_selection();
            clear_lane_selection(app);
            app.view.lane_selection_lane = Some(lane);
            app.begin_gesture(GestureKind::Structure);
            let base: Vec<PerformanceEvent> = performance
                .iter()
                .copied()
                .filter(|event| target.matches(&event.kind))
                .collect();
            let value = if lane == ExpressionLane::Sustain {
                let tick = snapped_tick_at(app, view, grid, pointer.x);
                if value_at(&base, target, tick) == 0 {
                    127
                } else {
                    0
                }
            } else {
                value_at_y(lane, row, pointer.y)
            };
            app.view.lane_drag = Some(LaneDrag {
                at,
                lane,
                row,
                start_pointer: pointer,
                kind: LaneDragKind::Brush {
                    base,
                    last_tick: None,
                    value,
                },
            });
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        Action::BeginMarquee {
            lane,
            body,
            start,
            current,
        } => {
            app.view.lane_marquee = Some(LaneMarquee {
                at,
                lane,
                body,
                start,
                current,
                additive: ui.input(|i| i.modifiers.command),
            });
        }
        Action::OpenValueEdit {
            lane,
            event,
            note,
            rect,
        } => {
            let value = match (lane, event, note) {
                (ExpressionLane::Velocity, _, Some(index)) => {
                    notes.get(index).map(|note| i16::from(note.velocity))
                }
                (_, Some(index), _) => performance.get(index).and_then(|event| {
                    lane.target()
                        .and_then(|target| target.value_of(&event.kind))
                }),
                _ => None,
            };
            let Some(value) = value else {
                return;
            };
            let panel = ui.max_rect();
            let box_rect = Rect::from_center_size(
                pos2(
                    rect.center()
                        .x
                        .clamp(panel.left() + 40.0, panel.right() - 40.0),
                    rect.center().y,
                ),
                Vec2::new(64.0, 20.0),
            );
            app.view.lane_value_edit = Some(LaneValueEdit {
                at,
                lane,
                event,
                note,
                rect: box_rect,
                text: value.to_string(),
                focused: false,
            });
        }
    }
}

fn continue_drag(app: &mut App, ui: &mut Ui, view: &LaneView) {
    let Some(drag) = app.view.lane_drag.clone() else {
        return;
    };
    let Some(ptr) = ui.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    let (primary_down, released) =
        ui.input(|i| (i.pointer.primary_down(), i.pointer.any_released()));
    if !primary_down && !released {
        return;
    }
    let grid = app.edit_snap_grid();
    match drag.kind {
        LaneDragKind::Velocity { snapshot } => {
            let delta = (-(ptr.y - drag.start_pointer.y) * 2.0).round() as i32;
            let values: Vec<(usize, u8)> = snapshot
                .iter()
                .map(|(index, velocity)| {
                    (*index, (i32::from(*velocity) + delta).clamp(1, 127) as u8)
                })
                .collect();
            let _ = app.write_project(|project| {
                edit::performance::set_velocities(project, drag.at, &values).ok()
            });
        }
        LaneDragKind::MoveEvents { base, selected } => {
            let Some(target) = drag.lane.target() else {
                return;
            };
            let anchor = selected
                .iter()
                .filter_map(|index| base.get(*index).map(|event| event.at.0))
                .min()
                .unwrap_or(0);
            // 先在只读借用里算 tick，再进写入闭包；不要整份克隆工程。
            //
            // 这一段有**两种坐标系**，混起来就是「一按就跳」：
            // - `anchor` 和下面每个事件的 `at` 是片段内相对 tick；
            // - 画谱、吸附都按工程绝对小节走，所以 `anchor_abs` / `desired_abs` 是绝对 tick。
            // 夹取必须和 `desired_abs` 在同一个坐标系里：把绝对 tick 夹进
            // `0..clip_length`（片段相对范围）的话，起点不在工程 0 的片段会算出
            // 一个很大的负 delta，已有的 CC/弯音点在按下的那一帧就跳到片段开头。
            // 片段自己的 `0..clip_length` 换算到绝对坐标就是
            // `clip_start..=clip_start + clip_length`。
            let (anchor_abs, desired_abs) = {
                let project = app.project();
                let anchor_abs = view.clip_start + Tick(anchor);
                let delta_bars =
                    (ptr.x - drag.start_pointer.x) / (view.zoom_x * EDITOR_UNITS_PER_BAR).max(1e-6);
                let anchor_bars = data::tick_to_bars(project, anchor_abs);
                // 吸附网格仍然对齐工程小节线（绝对 tick），和画音符、画笔同一把尺子。
                let desired_abs =
                    data::snap_tick(data::bars_to_ticks(project, anchor_bars + delta_bars), grid)
                        .clamp(view.clip_start, view.clip_start + view.clip_length);
                (anchor_abs, desired_abs)
            };
            let delta = desired_abs - anchor_abs;
            let delta_value = value_at_y(drag.lane, drag.row, ptr.y)
                - value_at_y(drag.lane, drag.row, drag.start_pointer.y);
            let mut replacement = base;
            for index in selected {
                let Some(original) = replacement.get(index).copied() else {
                    continue;
                };
                let at = (original.at + delta).clamp(Tick::ZERO, view.clip_length);
                let original_value = target
                    .value_of(&original.kind)
                    .unwrap_or(target.default_value());
                let value = if target == ExpressionTarget::Sustain {
                    sustain_value(original_value.saturating_add(delta_value))
                } else {
                    original_value.saturating_add(delta_value)
                };
                if let Some(moved) = target.event(at, value)
                    && let Some(slot) = replacement.get_mut(index)
                {
                    *slot = moved;
                }
            }
            motiflow_core::performance::sort_by_at(&mut replacement);
            let replacement = dedupe_lane(replacement);
            let _ = app.write_project(|project| {
                edit::performance::set_lane(project, drag.at, target, replacement).ok()
            });
        }
        LaneDragKind::Brush {
            base,
            last_tick,
            value: start_value,
        } => {
            let Some(target) = drag.lane.target() else {
                return;
            };
            let tick = snapped_tick_at(app, view, grid, ptr.x);
            let value = if drag.lane == ExpressionLane::Sustain {
                start_value
            } else {
                value_at_y(drag.lane, drag.row, ptr.y)
            };
            let mut lane = base;
            let mut cursor = last_tick.map_or(tick, |last| last + grid.max(Tick(1)));
            if cursor > tick {
                cursor = tick;
            }
            // 补上快速拖动跳过的网格；上限防止一次拖过整首时卡住界面。
            let mut steps = 0;
            while cursor <= tick && steps < 512 {
                upsert_event(&mut lane, target, cursor, value);
                cursor += grid.max(Tick(1));
                steps += 1;
            }
            upsert_event(&mut lane, target, tick, value);
            motiflow_core::performance::sort_by_at(&mut lane);
            let lane = dedupe_lane(lane);
            // 下一帧从「已经画过的整条车道」继续，而不是只从按下时的快照重建；
            // 否则画笔走过的地方会在下一帧被抹掉。
            let after = lane.clone();
            let _ = app.write_project(|project| {
                edit::performance::set_lane(project, drag.at, target, lane).ok()
            });
            if let Some(LaneDrag {
                kind:
                    LaneDragKind::Brush {
                        base, last_tick, ..
                    },
                ..
            }) = &mut app.view.lane_drag
            {
                *base = after;
                *last_tick = Some(tick);
            }
        }
    }
}

fn upsert_event(lane: &mut Vec<PerformanceEvent>, target: ExpressionTarget, at: Tick, value: i16) {
    lane.retain(|event| !(target.matches(&event.kind) && event.at == at));
    if let Some(event) = target.event(at, value) {
        lane.push(event);
    }
}

/// 同一 tick 只留最后一条；避免拖动时两条事件叠在一起。
fn dedupe_lane(lane: Vec<PerformanceEvent>) -> Vec<PerformanceEvent> {
    let mut result: Vec<PerformanceEvent> = Vec::with_capacity(lane.len());
    for event in lane {
        if result.last().is_some_and(|last| last.at == event.at) {
            result.pop();
        }
        result.push(event);
    }
    result
}

fn finish_marquee(app: &mut App, ui: &Ui, view: &LaneView, performance: &[PerformanceEvent]) {
    if ui.input(|i| i.pointer.primary_down()) {
        return;
    }
    let Some(marquee) = app.view.lane_marquee.take() else {
        return;
    };
    let rect = Rect::from_two_pos(marquee.start, marquee.current);
    if marquee.lane == ExpressionLane::Velocity {
        let Some(at) = app.state.refs.editor_clip else {
            return;
        };
        let Some(clip) = app.project().clip(at) else {
            return;
        };
        let project = app.project();
        let mut hits = Vec::new();
        for (index, note) in clip.notes.iter().enumerate() {
            let x = view.local_tick_x(project, note.at);
            let bar = Rect::from_min_max(pos2(x - 2.0, rect.top()), pos2(x + 2.0, rect.bottom()));
            if bar.intersects(rect) {
                hits.push(index);
            }
        }
        if marquee.additive {
            for index in hits {
                app.view.selected_notes.insert(index);
            }
        } else {
            app.view.selected_notes = hits.into_iter().collect();
        }
        clear_lane_selection(app);
        app.view.status_hint = format!("框选：{} 个音符", app.selected_note_indices().len());
    } else {
        let Some(target) = marquee.lane.target() else {
            return;
        };
        let project = app.project();
        let mut hits = Vec::new();
        for (index, event) in performance.iter().enumerate() {
            if !target.matches(&event.kind) || event.at > view.clip_length {
                continue;
            }
            let x = view.local_tick_x(project, event.at);
            let y = value_y(
                marquee.lane,
                marquee.body,
                target.value_of(&event.kind).unwrap_or(0),
            );
            if rect.contains(pos2(x, y)) {
                hits.push(index);
            }
        }
        app.clear_note_selection();
        app.view.lane_selection_lane = Some(marquee.lane);
        if !marquee.additive {
            app.view.lane_selection.clear();
        }
        for index in &hits {
            app.view.lane_selection.insert(*index);
        }
        app.view.status_hint = format!(
            "框选：{} 条{}",
            app.view.lane_selection.len(),
            marquee.lane.label()
        );
    }
}

// ---------------------------------------------------------------- 数值输入框

fn draw_value_editor(app: &mut App, ctx: &egui::Context) {
    let Some(edit) = app.view.lane_value_edit.clone() else {
        return;
    };
    let id = egui::Id::new("lane_value_edit_text");
    let rect = edit.rect;
    let mut text = edit.text.clone();
    let first_frame = !edit.focused;
    let mut commit = false;
    let mut cancel = false;
    egui::Area::new(egui::Id::new("lane_value_edit_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand(60.0));
            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::same(5), BG0);
            p.rect_stroke(
                rect,
                CornerRadius::same(5),
                Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Inside,
            );
            if first_frame || ui.memory(|m| m.focused()).is_none() {
                ui.memory_mut(|m| m.request_focus(id));
            }
            let inner = rect.shrink2(Vec2::new(5.0, 2.0));
            let out = ui.put(
                inner,
                egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .background_color(BG0)
                    .font(egui::FontId::proportional(11.0))
                    .text_color(TEXT),
            );
            if first_frame {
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
    if let Some(current) = &mut app.view.lane_value_edit {
        current.text = text;
        current.focused = true;
    }
    if cancel {
        app.view.lane_value_edit = None;
        app.view.status_hint = "表情数值：已取消".to_owned();
    } else if commit {
        commit_lane_value(app);
    }
}

fn commit_lane_value(app: &mut App) {
    let Some(edit) = app.view.lane_value_edit.take() else {
        return;
    };
    let trimmed = edit.text.trim();
    let Ok(value) = trimmed.parse::<i32>() else {
        app.view.status_hint = format!("表情数值无效：{trimmed}");
        return;
    };
    let value = if edit.lane == ExpressionLane::PitchBend {
        value.clamp(
            i32::from(motiflow_core::performance::PITCH_BEND_MIN),
            i32::from(motiflow_core::performance::PITCH_BEND_MAX),
        ) as i16
    } else if edit.lane == ExpressionLane::Sustain {
        sustain_value(value.clamp(0, 127) as i16)
    } else {
        value.clamp(0, 127) as i16
    };
    let commit = match (edit.note, edit.event) {
        (Some(note), _) => app.state.session.apply(&mut app.state.refs, |project| {
            edit::performance::set_velocity(project, edit.at, &[note], value.clamp(1, 127) as u8)
                .map(|(_, changes)| ((), changes))
        }),
        (None, Some(event)) => app.state.session.apply(&mut app.state.refs, |project| {
            edit::performance::set_event_value(project, edit.at, event, value)
                .map(|changes| ((), changes))
        }),
        _ => return,
    };
    match commit {
        Ok(commit) => {
            if commit.changed {
                app.after_edit(&commit.changes);
                app.view.status_hint = format!("{}：{value}", edit.lane.label());
                if edit.note.is_none() {
                    // 改值会重排整条车道；旧下标不能继续当作选中依据。
                    app.clear_lane_selection();
                }
            }
        }
        Err(err) => app.note_edit_error(&err),
    }
}

fn clear_lane_selection(app: &mut App) {
    app.view.lane_selection.clear();
    app.view.lane_selection_lane = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::Bench;
    use crate::probe;
    use eframe::egui::{Modifiers, Shape, pos2};
    use motiflow_core::performance::PerformanceKind;

    fn clip_notes(bench: &Bench) -> Vec<Note> {
        let at = bench.app.state.refs.editor_clip.expect("demo 有编辑目标");
        bench
            .app
            .project()
            .clip(at)
            .expect("编辑片段")
            .notes
            .clone()
    }

    fn lane_events(bench: &Bench, lane: ExpressionLane) -> Vec<(usize, PerformanceEvent)> {
        let at = bench.app.state.refs.editor_clip.expect("demo 有编辑目标");
        let Some(target) = lane.target() else {
            return Vec::new();
        };
        bench
            .app
            .project()
            .clip(at)
            .expect("编辑片段")
            .performance
            .iter()
            .enumerate()
            .filter(|(_, event)| target.matches(&event.kind))
            .map(|(index, event)| (index, *event))
            .collect()
    }

    #[test]
    fn velocity_lane_is_open_by_default_and_dragging_changes_the_note() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = true;
        let shapes = bench.frame_capture();
        assert!(
            bench
                .app
                .view
                .expression_lanes
                .contains(&ExpressionLane::Velocity),
            "力度车道默认展开"
        );
        let body = probe::lane_body(ExpressionLane::Velocity.index() as u8)
            .expect("力度车道这一帧画出来了");
        let notes = clip_notes(&bench);
        let note_index = (0..notes.len())
            .find(|index| probe::note_rect(*index).is_some())
            .expect("至少一只音符在卷帘里可见");
        let note = probe::note_rect(note_index).expect("音符在卷帘里可见");
        // 车道底色只能在车道区里：整块卷帘铺底会把上一轮画的音符盖掉。
        let mut last_bg2 = None;
        let mut note_shape = None;
        for (index, clipped) in shapes.iter().enumerate() {
            let Shape::Rect(rect) = &clipped.shape else {
                continue;
            };
            if rect.fill == BG2 && rect.rect.contains(note.center()) {
                last_bg2 = Some(index);
            }
            if (rect.rect.min - note.min).length() < 0.6
                && (rect.rect.max - note.max).length() < 0.6
            {
                note_shape = Some(index);
            }
        }
        assert!(
            note_shape.is_some_and(|index| last_bg2.is_none_or(|fill| index > fill)),
            "卷帘音符必须画在车道底色之后（否则会被盖掉）"
        );
        let undo_before = bench.app.state.session.undo_depth();

        let x = note.left() + 2.0;
        let y = body.center().y;
        bench.drag(pos2(x, y), pos2(x, y - 40.0), 5);
        bench.frame(Vec::new());

        let selected = bench.app.selected_note_indices();
        assert!(
            !selected.is_empty(),
            "拖力度柱应该选中它代表的音符，实际选区 {:?}",
            selected
        );
        let index = selected[0];
        let before = notes[index].velocity;
        let after = clip_notes(&bench)[index].velocity;
        assert!(
            after > before,
            "向上拖 40px 应该提高力度：{before} → {after}"
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_before + 1,
            "一次拖动只留一层撤销"
        );
    }

    #[test]
    fn sustain_lane_paints_a_step_and_clicking_the_point_toggles_it() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = true;
        bench.frame(Vec::new());
        let chip = probe::lane_chip(ExpressionLane::Sustain.index() as u8)
            .expect("车道开关片这一帧画出来了");
        assert!(
            bench
                .app
                .view
                .expression_lanes
                .contains(&ExpressionLane::Sustain),
            "延音车道默认展开"
        );
        let undo_chip = bench.app.state.session.undo_depth();
        bench.click_with(chip.center(), Modifiers::default());
        bench.frame(Vec::new());
        assert!(
            !bench
                .app
                .view
                .expression_lanes
                .contains(&ExpressionLane::Sustain),
            "点开关片应该收起延音车道"
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_chip,
            "显示/收起车道属于视图状态，不进撤销"
        );
        let chip =
            probe::lane_chip(ExpressionLane::Sustain.index() as u8).expect("收起来后开关片还在");
        bench.click_with(chip.center(), Modifiers::default());
        bench.frame(Vec::new());
        assert!(
            bench
                .app
                .view
                .expression_lanes
                .contains(&ExpressionLane::Sustain),
            "再点一次应该展开延音车道"
        );
        let body = probe::lane_body(ExpressionLane::Sustain.index() as u8)
            .expect("延音车道这一帧画出来了");
        let note = probe::note_rect(0).expect("音符在卷帘里可见");
        let undo_before = bench.app.state.session.undo_depth();

        bench.drag(
            pos2(note.left(), body.center().y),
            pos2(note.left() + 40.0, body.center().y),
            4,
        );
        bench.frame(Vec::new());
        let events = lane_events(&bench, ExpressionLane::Sustain);
        assert!(!events.is_empty(), "拖画后应该有延音事件");
        assert!(
            events.iter().any(|(_, event)| {
                event.kind
                    == PerformanceKind::ControlChange {
                        controller: 64,
                        value: 127,
                    }
            }),
            "第一次拖画应该踩下踏板：{events:?}"
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_before + 1,
            "一次画笔只留一层撤销"
        );

        let (index, _) = events[0];
        let point = probe::lane_point(ExpressionLane::Sustain.index() as u8, index)
            .expect("延音事件点这一帧画出来了");
        bench.click_with(point.center(), Modifiers::default());
        bench.frame(Vec::new());
        let after = lane_events(&bench, ExpressionLane::Sustain);
        assert!(
            after
                .iter()
                .any(|(_, event)| { ExpressionTarget::Sustain.value_of(&event.kind) == Some(0) }),
            "点已有延音点应该切换开/关（实际 {after:?}）"
        );
        assert!(
            bench.app.view.status_hint.contains("延音"),
            "点完应该在状态栏报出延音状态：{}",
            bench.app.view.status_hint
        );
    }

    #[test]
    fn drawing_modulation_creates_events_and_delete_removes_the_selection() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = true;
        bench.app.toggle_expression_lane(ExpressionLane::Modulation);
        bench.frame(Vec::new());
        let body = probe::lane_body(ExpressionLane::Modulation.index() as u8)
            .expect("调制车道这一帧画出来了");
        let note = probe::note_rect(0).expect("音符在卷帘里可见");
        bench.drag(
            pos2(note.left(), body.top() + 4.0),
            pos2(note.left() + 60.0, body.center().y),
            5,
        );
        bench.frame(Vec::new());
        let events = lane_events(&bench, ExpressionLane::Modulation);
        assert!(
            events.len() >= 3,
            "60px 的拖画应该留下连续多个网格点，而不是只剩最后一帧：{events:?}"
        );
        assert!(
            events.last().is_some_and(|(_, last)| {
                events.first().is_some_and(|(_, first)| last.at > first.at)
            }),
            "画笔覆盖的时间范围不能塌成一个点"
        );
        let (index, _) = events[0];
        let point = probe::lane_point(ExpressionLane::Modulation.index() as u8, index)
            .expect("调制事件点这一帧画出来了");
        bench.click_with(point.center(), Modifiers::default());
        bench.frame(Vec::new());
        assert!(
            bench.app.lane_selected_in_editor(),
            "点事件点应该选中它，Delete 才有明确目标"
        );
        let before = events.len();
        bench.key(egui::Key::Delete, Modifiers::default());
        bench.frame(Vec::new());
        let after = lane_events(&bench, ExpressionLane::Modulation).len();
        assert_eq!(after, before - 1, "Delete 应该删掉选中的那一条");
        assert!(bench.app.view.lane_selection_lane.is_none());

        bench.app.undo();
        bench.frame(Vec::new());
        assert_eq!(
            lane_events(&bench, ExpressionLane::Modulation).len(),
            before,
            "撤销删除应该把整条车道恢复回来"
        );
        assert!(
            !bench.app.lane_selected_in_editor(),
            "撤销后旧事件下标必须作废"
        );
    }

    #[test]
    fn dragging_the_lane_head_bottom_resizes_only_the_view() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = true;
        bench.frame(Vec::new());
        let lane = ExpressionLane::Sustain;
        let handle = probe::lane_resize(lane.index() as u8).expect("高度拖手这一帧画出来了");
        let before = bench.app.view.lane_heights[lane.index()];
        let undo_before = bench.app.state.session.undo_depth();
        bench.drag(
            handle.center(),
            pos2(handle.center().x, handle.center().y - 12.0),
            4,
        );
        bench.frame(Vec::new());
        assert!(
            bench.app.view.lane_heights[lane.index()] > before,
            "向上拖车道头底边应该加高：{before} → {}",
            bench.app.view.lane_heights[lane.index()]
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_before,
            "车道高度属于视图状态，不该占撤销"
        );
    }

    #[test]
    fn shift_dragging_the_velocity_lane_marquee_selects_notes_without_an_undo_step() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = true;
        bench.frame(Vec::new());
        let body = probe::lane_body(ExpressionLane::Velocity.index() as u8)
            .expect("力度车道这一帧画出来了");
        let notes = clip_notes(&bench);
        let anchor = (0..notes.len())
            .filter_map(probe::note_rect)
            .find(|rect| rect.left() > 350.0)
            .expect("第二组音符在卷帘里可见");
        let undo_before = bench.app.state.session.undo_depth();
        bench.drag_with(
            pos2(anchor.left() - 20.0, body.top() + 2.0),
            pos2(anchor.left() + 30.0, body.bottom() - 2.0),
            4,
            Modifiers::SHIFT,
        );
        bench.frame(Vec::new());
        assert!(
            !bench.app.selected_note_indices().is_empty(),
            "Shift 框选应该选中框里的音符"
        );
        assert!(
            bench.app.view.status_hint.contains("框选"),
            "状态栏应该报出框选结果：{}",
            bench.app.view.status_hint
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_before,
            "框选只是选择，不该占撤销"
        );
        assert!(
            bench.app.view.lane_selection_lane.is_none(),
            "力度框选之后 CC 选区应该让位"
        );
    }

    #[test]
    fn double_clicking_a_point_opens_the_exact_value_editor() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = true;
        bench.app.toggle_expression_lane(ExpressionLane::PitchBend);
        bench.frame(Vec::new());
        let body = probe::lane_body(ExpressionLane::PitchBend.index() as u8)
            .expect("弯音车道这一帧画出来了");
        let note = probe::note_rect(0).expect("音符在卷帘里可见");
        // 从中心上方拖出正弯音。
        bench.drag(
            pos2(note.left(), body.center().y - 10.0),
            pos2(note.left() + 30.0, body.center().y - 10.0),
            4,
        );
        bench.frame(Vec::new());
        let events = lane_events(&bench, ExpressionLane::PitchBend);
        assert!(!events.is_empty(), "拖画应该产生弯音事件");
        let (index, _) = events[0];
        let point = probe::lane_point(ExpressionLane::PitchBend.index() as u8, index)
            .expect("弯音事件点这一帧画出来了");
        bench.click_with(point.center(), Modifiers::default());
        bench.click_with(point.center(), Modifiers::default());
        bench.frame(Vec::new());
        assert!(
            bench.app.view.lane_value_edit.is_some(),
            "双击事件点应该打开精确数值输入框"
        );
        bench.type_text("2048");
        bench.key(egui::Key::Enter, Modifiers::default());
        bench.frame(Vec::new());
        let values = lane_events(&bench, ExpressionLane::PitchBend);
        assert!(
            values
                .iter()
                .any(|(_, event)| ExpressionTarget::PitchBend.value_of(&event.kind) == Some(2048)),
            "输入 2048 后事件值应该正好是 2048：{values:?}"
        );
    }

    /// 换工程必须清掉表情车道的选区与手势（review #1）。
    ///
    /// 旧工程里选中一条 CC 之后换工程：新工程复用同一批下标是常态（第一轨第一块、
    /// 同一条车道都有事件），`lane_selection` 留着就会让 Delete 删掉新工程的数据；
    /// `lane_marquee` / `lane_value_edit` 留着则会把旧手势提交到新片段上。
    #[test]
    fn replacing_the_project_clears_the_lane_selection_and_gestures() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = true;
        // 演示工程的默认编辑目标是第 3 轨；换工程后编辑目标会回到 (0, 0)，
        // 所以在 (0, 0) 上画事件才能复现「新工程同下标/同车道有事件」。
        bench.app.set_editor_clip(0, 0);
        bench.frame(Vec::new());
        let body = probe::lane_body(ExpressionLane::Sustain.index() as u8)
            .expect("延音车道这一帧画出来了");
        let note = probe::note_rect(0).expect("音符在卷帘里可见");
        bench.drag(
            pos2(note.left(), body.top() + 4.0),
            pos2(note.left() + 60.0, body.top() + 4.0),
            5,
        );
        bench.frame(Vec::new());
        let events = lane_events(&bench, ExpressionLane::Sustain);
        assert!(events.len() >= 2, "拖画应该留下几个延音点：{events:?}");
        let (index, _) = events[0];
        let point = probe::lane_point(ExpressionLane::Sustain.index() as u8, index)
            .expect("延音事件点这一帧画出来了");
        bench.click_with(point.center(), Modifiers::default());
        bench.frame(Vec::new());
        assert!(
            bench.app.lane_selected_in_editor(),
            "点事件点应该选中它，Delete 才有明确目标"
        );
        // 另外两种「旧手势」：框选和精确输入框，都按旧片段的下标记着。
        let at = bench.app.state.refs.editor_clip.expect("有编辑目标");
        bench.app.view.lane_marquee = Some(LaneMarquee {
            at,
            lane: ExpressionLane::Sustain,
            body,
            start: body.min,
            current: body.center(),
            additive: false,
        });
        bench.app.view.lane_value_edit = Some(LaneValueEdit {
            at,
            lane: ExpressionLane::Sustain,
            event: Some(index),
            note: None,
            rect: egui::Rect::from_min_size(body.min, egui::vec2(40.0, 18.0)),
            text: "0".to_owned(),
            focused: false,
        });
        let events_before = events.len();

        // 换工程：新工程和旧工程形状完全一致（同 TrackId/ClipId/同车道都有事件），
        // 复用得最彻底的那种情况。
        let same_shape = bench.project().clone();
        assert!(
            bench.app.state.session.reset(same_shape),
            "没有事务开着的工程可以直接换"
        );
        bench.app.replace_project(None);

        assert!(
            bench.app.view.lane_selection.is_empty(),
            "换工程后旧 CC 选区不该留下"
        );
        assert!(bench.app.view.lane_selection_lane.is_none());
        assert!(bench.app.view.lane_drag.is_none(), "旧画笔不能挂到新工程上");
        assert!(
            bench.app.view.lane_marquee.is_none(),
            "旧框选不能挂到新工程上"
        );
        assert!(bench.app.view.lane_value_edit.is_none(), "旧输入框必须关掉");
        assert!(bench.app.view.lane_resize.is_none());
        assert!(
            !bench.app.lane_selected_in_editor() && bench.app.lane_selected_indices().is_empty(),
            "换工程后不能还有「等着 Delete」的 CC 选区"
        );
        // 真的没有删掉新工程的数据（同时也证明没有把旧工程快照恢复回来）。
        assert_eq!(
            lane_events(&bench, ExpressionLane::Sustain).len(),
            events_before,
            "新工程里同一条车道的事件必须一条不少"
        );
        assert_eq!(
            bench.app.delete_selected_lane_events(),
            0,
            "没有选区时 Delete 不该删任何事件"
        );
        assert_eq!(
            lane_events(&bench, ExpressionLane::Sustain).len(),
            events_before
        );
    }

    // ------------------------------------------------ 拖动已有 CC / 弯音点（晚起点片段）

    /// 回归片段：**第 2 小节开始、2 小节长**，里面铺两个表情事件。
    ///
    /// 起点不为工程 0 是这次 bug 的关键：片段内 tick 与工程绝对 tick 差了一整段，
    /// 夹错坐标系就会在按下那一帧把事件甩到别处。事件放在片段内部（1/8、1/2 小节），
    /// 左右都留出拖动余量。
    const LATE_CLIP_START_BARS: i64 = 2;
    const LATE_CLIP_LEN_BARS: i64 = 2;
    const LATE_CLIP_EVENT_TICKS: [i64; 2] = [480, 1920];
    const LATE_CLIP_EVENT_VALUES: [i16; 2] = [40, 96];

    /// 造一个「晚起点片段 + 两个已有事件」的测试台，并把编辑目标切到它。
    ///
    /// 改的是演示工程里第 1 轨那块唯一的片段（鼓，本来就从第 2 小节开始），
    /// 所以拉长不会和同轨别的块重叠。
    fn bench_on_late_clip(lane: ExpressionLane) -> Bench {
        let mut bench = Bench::new();
        let target = lane.target().expect("表情车道有 CC/弯音目标");
        let mut project = bench.project().clone();
        let bar = project.meter.ts_at(Tick::ZERO).ticks_per_bar();
        {
            let track = &mut project.tracks[0];
            assert_eq!(
                track.clips.len(),
                1,
                "第 1 轨只有一块片段，改长不会撞上别的块"
            );
            let clip = &mut track.clips[0];
            clip.start = Tick(LATE_CLIP_START_BARS * bar);
            clip.length = Tick(LATE_CLIP_LEN_BARS * bar);
            clip.performance = LATE_CLIP_EVENT_TICKS
                .iter()
                .zip(LATE_CLIP_EVENT_VALUES)
                .map(|(at, value)| target.event(Tick(*at), value).expect("合法表情事件"))
                .collect();
        }
        assert!(
            bench.app.state.session.reset(project),
            "没有事务时换工程要成功"
        );
        bench.app.replace_project(None);
        bench.app.view.editor_open = true;
        bench.app.set_editor_clip(0, 0);
        if !bench.app.view.expression_lanes.contains(&lane) {
            bench.app.toggle_expression_lane(lane);
        }
        bench.frame(Vec::new());
        let at = bench.app.state.refs.editor_clip.expect("有编辑目标");
        let clip = bench.app.project().clip(at).expect("编辑片段");
        assert_eq!(clip.start, Tick(LATE_CLIP_START_BARS * bar));
        assert!(clip.start > Tick::ZERO, "这个片段的起点必须不在工程 0");
        assert_eq!(clip.length, Tick(LATE_CLIP_LEN_BARS * bar));
        bench
    }

    /// 这条车道上两个事件点的命中矩形：用画的那一帧记下来的真实坐标，不抄布局公式。
    fn lane_point_rects(lane: ExpressionLane) -> Vec<Rect> {
        (0..LATE_CLIP_EVENT_TICKS.len())
            .map(|index| {
                probe::lane_point(lane.index() as u8, index)
                    .unwrap_or_else(|| panic!("{lane:?} 的第 {index} 个事件点这一帧没画出来"))
            })
            .collect()
    }

    /// 每 tick 多少像素：由两个事件点的真实横坐标反推（布局改了这里自动跟着变）。
    fn px_per_tick(points: &[Rect]) -> f32 {
        let ticks = (LATE_CLIP_EVENT_TICKS[1] - LATE_CLIP_EVENT_TICKS[0]) as f32;
        let px = points[1].center().x - points[0].center().x;
        assert!(px > 1.0 && ticks > 0.0, "两个事件点应该分开画：{points:?}");
        px / ticks
    }

    /// 按数值找事件落在哪个 tick（拖动不改值，值就是身份）。
    fn tick_with_value(
        events: &[(usize, PerformanceEvent)],
        target: ExpressionTarget,
        value: i16,
    ) -> Tick {
        events
            .iter()
            .find_map(|(_, event)| {
                (target.value_of(&event.kind) == Some(value)).then_some(event.at)
            })
            .unwrap_or_else(|| panic!("找不到值为 {value} 的事件：{events:?}"))
    }

    /// 晚起点片段里拖已有的单个 CC/弯音点：必须跟着指针走，绝不能跳到片段起点。
    fn drags_a_single_point_following_the_pointer(lane: ExpressionLane) {
        let target = lane.target().expect("表情车道有 CC/弯音目标");
        let mut bench = bench_on_late_clip(lane);
        let points = lane_point_rects(lane);
        let scale = px_per_tick(&points);
        let grid = bench.app.edit_snap_grid();
        let undo_before = bench.app.state.session.undo_depth();
        let original = Tick(LATE_CLIP_EVENT_TICKS[1]);

        // 往右拖 720 tick（默认网格 240 的三格），走 5 步越过 egui 的拖动阈值。
        let start = points[1].center();
        bench.drag(start, pos2(start.x + 720.0 * scale, start.y), 5);
        bench.frame(Vec::new());

        let after = lane_events(&bench, lane);
        assert_eq!(after.len(), 2, "拖动不该增减事件：{after:?}");
        assert_eq!(
            tick_with_value(&after, target, LATE_CLIP_EVENT_VALUES[0]),
            Tick(LATE_CLIP_EVENT_TICKS[0]),
            "没选中的事件不该被拖走"
        );
        let moved = tick_with_value(&after, target, LATE_CLIP_EVENT_VALUES[1]);
        assert!(
            moved > original,
            "右拖应该把事件往右挪，实际 {original:?} → {moved:?}\
             （落到 0 / 片段开头就是绝对 tick 夹进了片段相对范围）"
        );
        assert!(
            moved <= data::snap_tick(original + Tick(720), grid),
            "事件不能比指针走得更远：{original:?} → {moved:?}"
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_before + 1,
            "一次拖动只留一层撤销"
        );
    }

    #[test]
    fn dragging_an_existing_cc_point_in_a_late_clip_follows_the_pointer() {
        drags_a_single_point_following_the_pointer(ExpressionLane::Modulation);
    }

    #[test]
    fn dragging_an_existing_pitch_bend_point_in_a_late_clip_follows_the_pointer() {
        drags_a_single_point_following_the_pointer(ExpressionLane::PitchBend);
    }

    /// 选区共同位移：两个点必须走同一个位移，不能被逐个夹成一堆。
    #[test]
    fn dragging_a_cc_selection_in_a_late_clip_moves_the_group_together() {
        let lane = ExpressionLane::Modulation;
        let target = ExpressionTarget::Modulation;
        let mut bench = bench_on_late_clip(lane);
        let points = lane_point_rects(lane);
        let scale = px_per_tick(&points);

        // 点第一个，再 Ctrl+点第二个：选区里两个点要一起动。
        // `Modifiers::COMMAND` 就是 App 里判断的 `i.modifiers.command`（Windows 上是 Ctrl）。
        bench.click_with(points[0].center(), Modifiers::default());
        bench.frame(Vec::new());
        bench.click_with(points[1].center(), Modifiers::COMMAND);
        bench.frame(Vec::new());
        assert_eq!(
            bench.app.view.lane_selection.len(),
            2,
            "两个事件点都该在选区里：{:?}",
            bench.app.view.lane_selection
        );
        let undo_before = bench.app.state.session.undo_depth();

        let start = points[1].center();
        bench.drag(start, pos2(start.x + 480.0 * scale, start.y), 5);
        bench.frame(Vec::new());

        let after = lane_events(&bench, lane);
        assert_eq!(after.len(), 2, "整组位移之后仍然是两个点：{after:?}");
        let first = tick_with_value(&after, target, LATE_CLIP_EVENT_VALUES[0]);
        let second = tick_with_value(&after, target, LATE_CLIP_EVENT_VALUES[1]);
        let delta = second - Tick(LATE_CLIP_EVENT_TICKS[1]);
        assert!(
            delta > Tick::ZERO,
            "右拖应该把整组往右挪，实际 delta={delta:?}（第二点落到 {second:?}）"
        );
        assert_eq!(
            first - Tick(LATE_CLIP_EVENT_TICKS[0]),
            delta,
            "整组必须走同一个位移：{first:?} / {second:?}"
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_before + 1,
            "一次拖动只留一层撤销"
        );
    }

    /// 左右边界：拖过片段两端时停在 0 / 片段末尾，不能越界也不能反向跳。
    #[test]
    fn dragging_a_cc_point_past_the_clip_edges_stops_at_the_boundaries() {
        let lane = ExpressionLane::Modulation;
        let target = ExpressionTarget::Modulation;

        // 左边界：从 1920 一路拖到片段外 → 停在 0。
        let mut bench = bench_on_late_clip(lane);
        let points = lane_point_rects(lane);
        let scale = px_per_tick(&points);
        let start = points[1].center();
        bench.drag(start, pos2(start.x - 4000.0 * scale, start.y), 6);
        bench.frame(Vec::new());
        let after = lane_events(&bench, lane);
        assert_eq!(after.len(), 2, "左拖到底不该吃掉别的事件：{after:?}");
        assert_eq!(
            tick_with_value(&after, target, LATE_CLIP_EVENT_VALUES[1]),
            Tick::ZERO,
            "左拖到底应该停在片段起点 0：{after:?}"
        );
        assert_eq!(
            tick_with_value(&after, target, LATE_CLIP_EVENT_VALUES[0]),
            Tick(LATE_CLIP_EVENT_TICKS[0]),
            "没选中的事件不该跟着动"
        );

        // 右边界：从 480 一路拖到片段外 → 停在片段末尾（不能是 0，也不能超出去）。
        let mut bench = bench_on_late_clip(lane);
        let at = bench.app.state.refs.editor_clip.expect("有编辑目标");
        let length = bench.app.project().clip(at).expect("编辑片段").length;
        let bar = bench.app.project().meter.ts_at(Tick::ZERO).ticks_per_bar();
        assert_eq!(length, Tick(LATE_CLIP_LEN_BARS * bar), "2 小节长");
        let points = lane_point_rects(lane);
        let scale = px_per_tick(&points);
        let start = points[0].center();
        bench.drag(start, pos2(start.x + 12_000.0 * scale, start.y), 6);
        bench.frame(Vec::new());
        let after = lane_events(&bench, lane);
        assert_eq!(after.len(), 2, "右拖到底不该吃掉别的事件：{after:?}");
        assert_eq!(
            tick_with_value(&after, target, LATE_CLIP_EVENT_VALUES[0]),
            length,
            "右拖到底应该停在片段末尾，而不是跳回片段开头：{after:?}"
        );
        assert_eq!(
            tick_with_value(&after, target, LATE_CLIP_EVENT_VALUES[1]),
            Tick(LATE_CLIP_EVENT_TICKS[1]),
            "没选中的事件不该跟着动"
        );
    }
}
