//! 编排区轨道下方的混音自动化车道（X4）：音量 / 声像。
//!
//! 数据属于 `Track`，时间是工程绝对 tick；移动/裁剪/删除片段不会碰这里。
//! 首版只做 Read + 手工断点：点空白加断点、拖点改时间/值、双击删点。
//! 播放求值在音频线程按块内斜坡完成（见 `motiflow-audio::engine`），
//! 推子仍是手动基准值，有断点的参数在播放时由自动化接管。

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Shape, Stroke, Ui, Vec2,
};
use motiflow_core::performance::{
    AutomationPoint, AutomationShape, AutomationTarget, TrackAutomationLane,
};
use motiflow_core::project::{Project, TrackId};
use motiflow_core::time::Tick;

use crate::data;
use crate::theme::*;
use crate::{App, GestureKind};
use motiflow_workspace::edit;

/// 一条自动化车道的高度。
pub const AUTO_H: f32 = 34.0;

/// 自动化手势产生的一次性编辑。轨道循环只收集，等整块编排区画完再写工程，
/// 避免「画轨道的循环里改工程」。
#[derive(Clone, Debug)]
pub struct PendingEdit {
    pub track: TrackId,
    pub target: AutomationTarget,
    pub points: Vec<AutomationPoint>,
    pub action: &'static str,
}

/// 正在拖的自动化断点。`base`/`index` 是按下时的快照：拖动中工程里的点
/// 会随写入重排，不能拿实时下标当身份。
#[derive(Clone, Debug)]
pub struct AutomationDrag {
    pub track: TrackId,
    pub target: AutomationTarget,
    pub index: usize,
    pub base: Vec<AutomationPoint>,
    pub row: Rect,
}

/// 某轨已打开的自动化车道总高度（0 / 34 / 68）。
pub fn track_extra_h(app: &App, track: TrackId) -> f32 {
    app.view
        .automation_open
        .iter()
        .filter(|(id, _)| *id == track)
        .count() as f32
        * AUTO_H
}

#[allow(clippy::too_many_arguments)]
pub fn row(
    app: &mut App,
    ui: &mut Ui,
    p: &egui::Painter,
    track: TrackId,
    target: AutomationTarget,
    row: Rect,
    lane_left: f32,
    lane_right: f32,
    bar: f32,
    scroll: f32,
    first_bar: i64,
    last_bar: i64,
    edits: &mut Vec<PendingEdit>,
) {
    let Some(points) = app.project().track(track).map(|track| {
        track
            .automation_lane(target)
            .map_or_else(Vec::new, |lane| lane.points.clone())
    }) else {
        return;
    };
    let head = Rect::from_min_max(row.min, pos2(lane_left, row.bottom()));
    let body = Rect::from_min_max(
        pos2(lane_left, row.top() + 2.0),
        pos2(lane_right, row.bottom() - 2.0),
    );
    #[cfg(test)]
    crate::probe::record_automation_body(track.0, target.index() as u8, body);
    let color = target_color(target);

    p.rect_filled(row, CornerRadius::ZERO, BG0);
    p.rect_filled(head, CornerRadius::ZERO, BG1);
    p.line_segment(
        [pos2(row.left(), row.top()), pos2(row.right(), row.top())],
        Stroke::new(1.0, BORDER),
    );
    p.line_segment(
        [
            pos2(row.left(), row.bottom()),
            pos2(row.right(), row.bottom()),
        ],
        Stroke::new(1.0, BORDER),
    );
    p.line_segment(
        [pos2(lane_left, row.top()), pos2(lane_left, row.bottom())],
        Stroke::new(1.0, BORDER_HI),
    );
    draw_bar_grid(
        app.project(),
        p,
        body,
        lane_left,
        bar,
        scroll,
        first_bar,
        last_bar,
    );
    if matches!(target, AutomationTarget::Pan) {
        // 声像的 0 线：没有它很难看出左右。
        let y = body.center().y;
        p.line_segment(
            [pos2(body.left(), y), pos2(body.right(), y)],
            Stroke::new(1.0, rgba(0xffffff, 0.10)),
        );
    }

    // 车道头：目标名 + 当前读数。默认读播放头；鼠标悬停在断点上时
    // 读那个断点，拖动时直接读指针当前值，避免“怎么只有一个数”。
    let pointer = ui.input(|i| i.pointer.hover_pos());
    let dragging_this = app
        .view
        .automation_drag
        .as_ref()
        .is_some_and(|drag| drag.track == track && drag.target == target);
    let hovered_point = pointer.and_then(|ptr| {
        points.iter().enumerate().find_map(|(index, point)| {
            let x = tick_x(app.project(), point.at, lane_left, bar, scroll)
                .clamp(body.left(), body.right());
            let pos = pos2(x, value_y(target, body, point.value));
            (pos.distance(ptr) <= 8.0).then_some(index)
        })
    });
    let at_playhead = data::bars_to_ticks(app.project(), app.state.playhead);
    let playhead_value = app
        .project()
        .track(track)
        .and_then(|t| t.automation_lane(target))
        .and_then(|lane| lane.value_at(at_playhead));
    let (head_value, head_source) = if dragging_this {
        pointer.map_or((playhead_value, "播放头"), |ptr| {
            (Some(value_at_y(target, body, ptr.y)), "拖动")
        })
    } else if let Some(index) = hovered_point {
        (points.get(index).map(|point| point.value), "断点")
    } else {
        (playhead_value, "播放头")
    };
    text(
        p,
        pos2(head.left() + 10.0, head.top() + 10.0),
        Align2::LEFT_CENTER,
        "自动",
        f(8.0),
        TEXT_FAINT,
        0.0,
    );
    text(
        p,
        pos2(head.left() + 34.0, head.top() + 10.0),
        Align2::LEFT_CENTER,
        target.label(),
        fsb(9.0),
        TEXT_DIM,
        0.0,
    );
    text(
        p,
        pos2(head.right() - 7.0, head.top() + 10.0),
        Align2::RIGHT_CENTER,
        head_value.map_or_else(
            || "手动".to_owned(),
            |value| format!("{head_source} {}", format_value(target, value)),
        ),
        f(8.5),
        color,
        0.0,
    );

    let y_of = |value: f32| value_y(target, body, value);
    if points.is_empty() {
        text(
            p,
            pos2(body.left() + 8.0, body.center().y),
            Align2::LEFT_CENTER,
            "点一下加断点",
            f(8.5),
            TEXT_FAINT,
            0.0,
        );
    } else {
        let mut line = Vec::with_capacity(points.len() + 2);
        line.push(pos2(body.left(), y_of(points[0].value)));
        for point in &points {
            let x = tick_x(app.project(), point.at, lane_left, bar, scroll)
                .clamp(body.left(), body.right());
            line.push(pos2(x, y_of(point.value)));
        }
        line.push(pos2(
            body.right(),
            y_of(points.last().map_or(0.0, |point| point.value)),
        ));
        p.add(Shape::line(line, Stroke::new(1.6, color)));
    }

    // 播放头贯穿自动化行。
    let playhead_x = tick_x(
        app.project(),
        data::bars_to_ticks(app.project(), app.state.playhead),
        lane_left,
        bar,
        scroll,
    );
    if playhead_x >= lane_left && playhead_x <= lane_right {
        p.line_segment(
            [
                pos2(playhead_x, body.top()),
                pos2(playhead_x, body.bottom()),
            ],
            Stroke::new(1.0, alpha(ACCENT, 0.75)),
        );
    }

    let bg = ui.interact(
        body,
        ui.scope_id()
            .with(("automation_bg", track.0, target.index())),
        Sense::click_and_drag(),
    );
    let mut point_hit = false;
    for (index, point) in points.iter().enumerate() {
        let x = tick_x(app.project(), point.at, lane_left, bar, scroll)
            .clamp(body.left(), body.right());
        let pos = pos2(x, y_of(point.value));
        let rect = Rect::from_center_size(pos, Vec2::splat(10.0));
        #[cfg(test)]
        crate::probe::record_automation_point(track.0, target.index() as u8, index, rect);
        let resp = ui
            .interact(
                rect,
                ui.scope_id()
                    .with(("automation_pt", track.0, target.index(), index)),
                Sense::click_and_drag(),
            )
            .on_hover_text(format!(
                "{} · {} · {}",
                target.label(),
                tick_label(app.project(), point.at),
                format_value(target, point.value)
            ));
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            point_hit = true;
        }
        p.circle_filled(
            pos,
            if resp.hovered() || resp.dragged() {
                4.0
            } else {
                3.2
            },
            if resp.hovered() || resp.dragged() {
                Color32::WHITE
            } else {
                color
            },
        );
        p.circle_stroke(pos, 3.6, Stroke::new(1.0, alpha(color, 0.9)));

        if resp.clicked() {
            let now = ui.input(|i| i.time);
            let double = app.view.automation_click.is_some_and(
                |(last_track, last_target, last_index, last_time)| {
                    last_track == track
                        && last_target == target
                        && last_index == index
                        && now - last_time < 0.55
                },
            );
            if double {
                app.view.automation_click = None;
                let mut next = points.clone();
                if index < next.len() {
                    next.remove(index);
                    edits.push(PendingEdit {
                        track,
                        target,
                        points: next,
                        action: "删除自动化点",
                    });
                }
            } else {
                app.view.automation_click = Some((track, target, index, now));
                app.view.status_hint = format!(
                    "{}自动化 · {} · {}（拖点移动，双击删除）",
                    target.label(),
                    tick_label(app.project(), point.at),
                    format_value(target, point.value)
                );
            }
        }
        if resp.drag_started_by(egui::PointerButton::Primary)
            && !app.in_gesture()
            && let Some(_ptr) = resp.interact_pointer_pos()
        {
            // 自动化是实时参数：拖点只推快照，不重建引擎。
            app.begin_gesture(GestureKind::Realtime);
            app.view.automation_click = None;
            app.view.automation_drag = Some(AutomationDrag {
                track,
                target,
                index,
                base: points.clone(),
                row: body,
            });
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
    }

    if bg.clicked() && !point_hit {
        let Some(ptr) = ui.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        let tick = snapped_tick_at(app, ptr.x, bar, scroll, lane_left);
        let value = value_at_y(target, body, ptr.y);
        let mut next = points.clone();
        if let Some(existing) = next.iter_mut().find(|point| point.at == tick) {
            existing.value = value;
        } else {
            next.push(AutomationPoint {
                at: tick,
                value,
                shape: AutomationShape::Linear,
            });
        }
        edits.push(PendingEdit {
            track,
            target,
            points: next,
            action: "添加自动化点",
        });
        app.view.automation_click = None;
        ui.ctx().request_repaint();
    }
}

/// 每帧车道都画完后调用：把正在拖的断点写到新位置；松手时收事务。
pub fn continue_drag(app: &mut App, ui: &Ui, bar: f32, scroll: f32, lane_left: f32) {
    let Some(drag) = app.view.automation_drag.clone() else {
        return;
    };
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let released = ui.input(|i| i.pointer.any_released());
    if !primary_down && !released {
        app.view.automation_drag = None;
        app.commit_gesture();
        return;
    }
    let Some(ptr) = ui.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    let tick = snapped_tick_at(app, ptr.x, bar, scroll, lane_left);
    let value = value_at_y(drag.target, drag.row, ptr.y);
    let mut points = drag.base.clone();
    if drag.index < points.len() {
        // 拖到另一个点身上时，被拖的点赢；否则 `set_points` 的同 tick 规则
        // 会让原来的点把拖动结果吃掉。
        let mut dragged = points.remove(drag.index);
        dragged.at = tick;
        dragged.value = value;
        points.retain(|point| point.at != tick);
        points.push(dragged);
        let changes = app
            .write_project(|project| {
                edit::automation::set_points(project, drag.track, drag.target, points).ok()
            })
            .flatten();
        if changes.is_some_and(|changes| !changes.is_empty()) {
            // 每个拖动帧都推给音频线程；不需要重建引擎，声音不会停一下。
            app.sync_track_automation(drag.track);
        }
        app.view.status_hint = format!(
            "{}自动化 · {} · {}（松手落地）",
            drag.target.label(),
            tick_label(app.project(), tick),
            format_value(drag.target, value)
        );
    }
    if !primary_down {
        app.commit_gesture();
        app.view.automation_drag = None;
    }
}

/// 编排区画完后统一落一次自动化编辑；返回是否真的改了工程。
pub fn apply_pending(app: &mut App, edit: PendingEdit) -> bool {
    let commit = match app.state.session.apply(&mut app.state.refs, |project| {
        edit::automation::set_points(project, edit.track, edit.target, edit.points)
            .map(|changes| ((), changes))
    }) {
        Ok(commit) => commit,
        Err(err) => {
            app.note_edit_error(&err);
            return false;
        }
    };
    if commit.changed {
        app.after_edit(&commit.changes);
        app.view.status_hint = format!("{}（Ctrl+Z 可撤销）", edit.action);
    }
    commit.changed
}

fn target_color(target: AutomationTarget) -> Color32 {
    match target {
        AutomationTarget::Volume => ACCENT,
        AutomationTarget::Pan => PURPLE,
    }
}

fn format_value(target: AutomationTarget, value: f32) -> String {
    match target {
        AutomationTarget::Volume => format!("{:.0}%", value * 100.0),
        AutomationTarget::Pan => {
            let percent = (value.abs() * 100.0).round();
            if percent < 1.0 {
                "C".to_owned()
            } else if value < 0.0 {
                format!("L{percent:.0}%")
            } else {
                format!("R{percent:.0}%")
            }
        }
    }
}

fn value_y(target: AutomationTarget, body: Rect, value: f32) -> f32 {
    match target {
        AutomationTarget::Volume => {
            body.bottom() - 3.0 - value.clamp(0.0, 1.0) * (body.height() - 6.0)
        }
        AutomationTarget::Pan => {
            body.center().y - value.clamp(-1.0, 1.0) * (body.height() / 2.0 - 3.0)
        }
    }
}

fn value_at_y(target: AutomationTarget, body: Rect, y: f32) -> f32 {
    let span = match target {
        AutomationTarget::Volume => (body.height() - 6.0).max(1.0),
        AutomationTarget::Pan => (body.height() / 2.0 - 3.0).max(1.0),
    };
    let raw = match target {
        AutomationTarget::Volume => (body.bottom() - 3.0 - y) / span,
        AutomationTarget::Pan => (body.center().y - y) / span,
    };
    quantize(target, raw)
}

fn quantize(target: AutomationTarget, value: f32) -> f32 {
    let step = match target {
        AutomationTarget::Volume => 0.1,
        AutomationTarget::Pan => 0.05,
    };
    TrackAutomationLane::clamp_value(target, (value / step).round() * step)
}

fn snapped_tick_at(app: &App, x: f32, bar: f32, scroll: f32, lane_left: f32) -> Tick {
    let project = app.project();
    let bars = (x - lane_left + scroll) / bar.max(1e-6);
    let bars = bars.clamp(0.0, data::tick_to_bars(project, project.length));
    let raw = data::bars_to_ticks(project, bars);
    data::snap_tick(raw, app.edit_snap_grid()).clamp(Tick::ZERO, project.length)
}

fn tick_label(project: &Project, tick: Tick) -> String {
    let bars = data::tick_to_bars(project, tick);
    format!("第 {:.2} 小节", bars + 1.0)
}

fn tick_x(project: &Project, tick: Tick, lane_left: f32, bar: f32, scroll: f32) -> f32 {
    lane_left + data::tick_to_bars(project, tick) * bar - scroll
}

#[allow(clippy::too_many_arguments)]
fn draw_bar_grid(
    project: &Project,
    p: &egui::Painter,
    body: Rect,
    lane_left: f32,
    bar: f32,
    scroll: f32,
    first_bar: i64,
    last_bar: i64,
) {
    for bar_index in first_bar..last_bar {
        let Some(bar_start) = project.meter.bar_start(bar_index) else {
            continue;
        };
        let ts = project.meter.ts_at(bar_start);
        for beat in 0..ts.numerator {
            let at = bar_start + Tick(i64::from(beat) * ts.ticks_per_beat());
            let x = lane_left + data::tick_to_bars(project, at) * bar - scroll;
            if x < body.left() || x > body.right() {
                continue;
            }
            p.line_segment(
                [pos2(x, body.top()), pos2(x, body.bottom())],
                Stroke::new(
                    1.0,
                    if beat == 0 {
                        BORDER_HI
                    } else {
                        rgba(0xffffff, 0.04)
                    },
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::Bench;
    use crate::probe;
    use eframe::egui::{Modifiers, pos2};
    use motiflow_core::project::TrackId;

    fn first_track(bench: &Bench) -> TrackId {
        bench.app.project().tracks[0].id
    }

    fn lane_points(
        bench: &Bench,
        track: TrackId,
        target: AutomationTarget,
    ) -> Vec<AutomationPoint> {
        bench
            .app
            .project()
            .track(track)
            .and_then(|track| track.automation_lane(target))
            .map_or_else(Vec::new, |lane| lane.points.clone())
    }

    #[test]
    fn a_button_opens_the_volume_lane_and_clicking_adds_points() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = false;
        bench.frame(Vec::new());
        let track = first_track(&bench);
        let instrument_before = bench.app.project().tracks[0].instrument.clone();
        let undo_before = bench.app.state.session.undo_depth();
        let button = probe::automation_button(track.0, AutomationTarget::Volume.index() as u8)
            .expect("轨头 A 按钮这一帧画出来了");
        bench.click_with(button.center(), Modifiers::default());
        bench.frame(Vec::new());
        assert!(
            bench
                .app
                .view
                .automation_open
                .contains(&(track, AutomationTarget::Volume)),
            "A 按钮应该展开音量自动化"
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_before,
            "展开车道只是视图状态，不该占撤销"
        );
        let body = probe::automation_body(track.0, AutomationTarget::Volume.index() as u8)
            .expect("音量自动化车道这一帧画出来了");
        let add = pos2(body.left() + body.width() * 0.35, body.top() + 4.0);
        bench.click_with(add, Modifiers::default());
        bench.frame(Vec::new());
        let points = lane_points(&bench, track, AutomationTarget::Volume);
        assert_eq!(points.len(), 1, "点空白应该加一个断点");
        assert!(
            (points[0].value - 0.9).abs() < 0.11,
            "靠上点应该得到接近 90% 的值：{}",
            points[0].value
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_before + 1,
            "加一个断点占一层撤销"
        );
        assert_eq!(
            bench.app.project().tracks[0].instrument,
            instrument_before,
            "编辑自动化不能换音源"
        );
    }

    #[test]
    fn dragging_and_double_clicking_an_automation_point_edits_then_deletes_it() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = false;
        let track = first_track(&bench);
        bench
            .app
            .toggle_track_automation(track, AutomationTarget::Volume);
        bench.frame(Vec::new());
        let body = probe::automation_body(track.0, AutomationTarget::Volume.index() as u8)
            .expect("音量自动化车道这一帧画出来了");
        bench.click_with(
            pos2(body.left() + body.width() * 0.25, body.top() + 4.0),
            Modifiers::default(),
        );
        bench.frame(Vec::new());
        let point = probe::automation_point(track.0, AutomationTarget::Volume.index() as u8, 0)
            .expect("自动化断点这一帧画出来了");
        let before = lane_points(&bench, track, AutomationTarget::Volume)[0];
        let undo_before = bench.app.state.session.undo_depth();
        let to = pos2(
            body.left() + body.width() * 0.7,
            body.top() + body.height() - 6.0,
        );
        bench.drag(point.center(), to, 4);
        bench.frame(Vec::new());
        let after = lane_points(&bench, track, AutomationTarget::Volume)[0];
        assert!(
            after.at > before.at,
            "向右拖应该把断点移后：{before:?} → {after:?}"
        );
        assert!(
            after.value < before.value,
            "向下拖应该降音量：{before:?} → {after:?}"
        );
        assert_eq!(
            bench.app.state.session.undo_depth(),
            undo_before + 1,
            "一次拖动只占一层撤销"
        );

        let point = probe::automation_point(track.0, AutomationTarget::Volume.index() as u8, 0)
            .expect("拖动后的断点仍然可见");
        bench.click_with(point.center(), Modifiers::default());
        bench.click_with(point.center(), Modifiers::default());
        bench.frame(Vec::new());
        assert!(
            lane_points(&bench, track, AutomationTarget::Volume).is_empty(),
            "双击断点应该删除它"
        );
        assert!(!bench.app.view.automation_open.is_empty(), "删点不收起车道");

        bench.app.undo();
        bench.frame(Vec::new());
        assert_eq!(
            lane_points(&bench, track, AutomationTarget::Volume).len(),
            1,
            "撤销删除应该把断点恢复回来"
        );
    }

    #[test]
    fn pan_lane_uses_its_own_target_and_negative_values_stay_in_range() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = false;
        let track = first_track(&bench);
        bench
            .app
            .toggle_track_automation(track, AutomationTarget::Pan);
        bench.frame(Vec::new());
        let body = probe::automation_body(track.0, AutomationTarget::Pan.index() as u8)
            .expect("声像自动化车道这一帧画出来了");
        bench.click_with(
            pos2(body.left() + body.width() * 0.5, body.top() + 3.0),
            Modifiers::default(),
        );
        bench.frame(Vec::new());
        let points = lane_points(&bench, track, AutomationTarget::Pan);
        assert_eq!(points.len(), 1);
        assert!(
            (points[0].value - 1.0).abs() < 0.06,
            "声像车道顶部应该是右 100%：{}",
            points[0].value
        );
        assert!(lane_points(&bench, track, AutomationTarget::Volume).is_empty());
    }

    #[test]
    fn volume_and_pan_lanes_stack_without_overlapping_hit_areas() {
        let mut bench = Bench::new();
        bench.app.view.editor_open = false;
        let track = first_track(&bench);
        bench
            .app
            .toggle_track_automation(track, AutomationTarget::Volume);
        bench
            .app
            .toggle_track_automation(track, AutomationTarget::Pan);
        bench.frame(Vec::new());
        let volume = probe::automation_body(track.0, AutomationTarget::Volume.index() as u8)
            .expect("音量车道");
        let pan =
            probe::automation_body(track.0, AutomationTarget::Pan.index() as u8).expect("声像车道");
        assert!(
            !volume.intersects(pan),
            "两条车道的命中区不能重叠：{volume:?} / {pan:?}"
        );
        bench.click_with(
            pos2(volume.left() + volume.width() * 0.25, volume.top() + 4.0),
            Modifiers::default(),
        );
        bench.frame(Vec::new());
        assert_eq!(
            lane_points(&bench, track, AutomationTarget::Volume).len(),
            1,
            "点音量车道只加音量断点"
        );
        assert!(lane_points(&bench, track, AutomationTarget::Pan).is_empty());
        bench.click_with(
            pos2(pan.left() + pan.width() * 0.5, pan.center().y),
            Modifiers::default(),
        );
        bench.frame(Vec::new());
        assert_eq!(
            lane_points(&bench, track, AutomationTarget::Pan).len(),
            1,
            "点声像车道只加声像断点"
        );
        assert_eq!(
            lane_points(&bench, track, AutomationTarget::Volume).len(),
            1,
            "点声像车道不能顺带加音量断点"
        );
    }
}
