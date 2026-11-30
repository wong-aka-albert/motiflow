//! 编排区（标尺 / 段落 / 和弦 / 轨道 / 片段 / 播放头）和钢琴卷帘。

use std::collections::BTreeSet;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Pos2, Rect, Sense, Stroke, Ui, Vec2,
};
use motiflow_core::performance::AutomationTarget;
use motiflow_core::project as core;
use motiflow_core::time::{BPM_MAX, BPM_MIN, Curve, PPQ, Tick};

use super::App;
use super::GestureKind;
use super::TempoDrag;
use super::automation;
use super::data;
use super::icons;
use super::instrument_kind::InstrumentKind;
use super::menu;
use super::theme::*;
use super::widgets;
use motiflow_workspace::edit;

const LOW_PITCH: i32 = 36;
const HIGH_PITCH: i32 = 84;

/// 标尺下沿留给循环括号的高度（剩下的部分才是定位/平移）。
const LOOP_STRIP_H: f32 = 8.0;

/// 速度（BPM 曲线）一行的高度。
///
/// 标尺下沿那 7px 只够放位置标记，纵向曲线必须有自己的高度：要同时看见
/// 「保持」和「渐变」的区别，至少得给到能画出斜线的 40px 以上。
const TEMPO_H: f32 = 52.0;

/// 速度车道上的一次性动作。
///
/// 绘制中途不能借走 `app`，所以先记下来，画完再改工程。
enum TempoLaneAction {
    Add { tick: Tick, bpm: f64 },
    SetBpm { tick: Tick, bpm: f64 },
    ToggleCurve { tick: Tick },
    Delete { tick: Tick },
}

/// 轨道头里「名称行」的高度：按住这块纵向拖动 = 重排轨道。
/// 下面那半截（音源名 + 推子）留给选中/调音量，两种手势不打架。
const TRACK_NAME_H: f32 = 24.0;

/// 编排区/卷帘的滚动条厚度。
const SCROLLBAR_W: f32 = 9.0;
const SCROLLBAR_H: f32 = 9.0;
const MIN_THUMB: f32 = 24.0;
/// 卷帘顶部的时间轴高度。
pub(super) const EDITOR_TIMELINE_H: f32 = 23.0;
/// 滚轮每一点的缩放指数：`exp(滚轮量 * ZOOM_PER_POINT)`。
///
/// 指数而不是线性：同样的滚轮量在放大和缩小时的**比例**一致，
/// 从最小缩到最大正好是一段固定的滚轮距离。
const ZOOM_PER_POINT: f32 = 0.002;

/// 编排区时间轴的缩放范围（每小节多少 pt）。工具栏那个滑杆也用这两个值。
pub const MIN_BAR_W: f32 = 52.0;
pub const MAX_BAR_W: f32 = 200.0;

/// 卷帘的横向显示单位：每小节固定 4 单位，实际 tick 由 MeterMap 决定。
/// `editor_zoom_x` 仍是每单位多少 pt，因此不用改既有缩放范围/手势。
pub(super) const EDITOR_UNITS_PER_BAR: f32 = 4.0;

/// 钢琴卷帘横向的缩放范围（每显示单位多少 pt）。
const MIN_EDITOR_ZOOM_X: f32 = 18.0;
const MAX_EDITOR_ZOOM_X: f32 = 110.0;

/// 钢琴卷帘纵向的缩放范围（每个半音多少 pt）。卷帘头上的纵向滑杆共用。
const MIN_EDITOR_ZOOM_Y: f32 = 5.0;
const MAX_EDITOR_ZOOM_Y: f32 = 22.0;

fn pitch_y(pitch: i32, inner: Rect) -> f32 {
    let t = ((pitch - LOW_PITCH) as f32 / (HIGH_PITCH - LOW_PITCH) as f32).clamp(0.0, 1.0);
    inner.bottom() - t * inner.height()
}

/// 轨道头推子的那根细条（2.5 px 高）。
fn fader_rect(head: Rect) -> Rect {
    Rect::from_min_max(
        pos2(head.left() + 11.0, head.top() + 38.0),
        pos2(head.right() - 12.0, head.top() + 40.5),
    )
}

/// 推子的命中带：条本身只有 2.5 px，实机上根本点不住，上下各放宽到 12 px。
fn fader_hit(head: Rect) -> Rect {
    let bar = fader_rect(head);
    Rect::from_min_max(
        pos2(bar.left(), bar.center().y - 6.0),
        pos2(bar.right(), bar.center().y + 6.0),
    )
}

/// 轨道头上「双击改名」认的那一块：名字行（含下面那行音色）。
///
/// 推子和右上角五个小按钮（A/P/M/S/R）都在这块之外——它们各有自己的点击含义
/// （推子双击 = 复位 0 dB），不能让一次双击同时触发改名。
fn track_name_band(head: Rect) -> Rect {
    Rect::from_min_max(
        pos2(head.left() + 6.0, head.top() + 2.0),
        pos2(head.right() - 106.0, head.top() + 30.0),
    )
}

/// 轨头 hover 光标：只有推子是左右调值；其余是普通可点击手势。
///
/// 轨道重排虽然靠上下拖，但轨头不是“改高度”的把手——过去在名称行显示
/// 上下箭头，实机上看起来像能拉伸轨道，已改掉。拖动过程中仍可单独提示方向。
fn track_head_cursor(hovering_fader: bool) -> CursorIcon {
    if hovering_fader {
        CursorIcon::ResizeHorizontal
    } else {
        CursorIcon::PointingHand
    }
}

pub fn arrangement(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let bars = data::view_bars(app.project());
    let mut delete_clip: Option<(usize, usize)> = None;
    let mut split_clip = false;
    let mut delete_selection = false;
    let mut rename_track: Option<usize> = None;
    let mut delete_track: Option<usize> = None;
    let mut audio_input: Option<(usize, core::AudioInputSource)> = None;
    let mut rename_section: Option<usize> = None;
    let mut delete_section: Option<usize> = None;
    let mut edit_chord: Option<usize> = None;
    let mut delete_chord: Option<usize> = None;
    // 「新建段落/和弦」先记下要插在哪一小节，等这一行画完再改工程数据。
    let mut add_section_range: Option<(i64, i64)> = None;
    let mut add_chord_at: Option<i64> = None;
    // 自动化开关先记下，等轨道都画完再改视图状态：轨道行高依赖它，
    // 中途改会让同一帧的后续轨道用旧行高，画出一帧重叠。
    let mut automation_toggle: Option<(core::TrackId, AutomationTarget)> = None;
    let mut automation_edits: Vec<automation::PendingEdit> = Vec::new();
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG2);

    let lane_left = rect.left() + HEADER_W;
    // 右侧留出纵向滚动条，轨道内容不要画到滚动条下面。
    let lane_right = (rect.right() - SCROLLBAR_W).max(lane_left);
    let lane = Rect::from_min_max(pos2(lane_left, rect.top()), pos2(lane_right, rect.bottom()));
    // 就地输入框靠它夹回可视范围（段落块可能被横向滚动切掉一半）。
    app.view.arrange_lane = Some(lane);
    if let Some(drag) = &app.view.clip_drag
        && !app.project().has_clip(core::ClipRef {
            track: drag.track,
            clip: drag.id,
        })
    {
        app.view.clip_drag = None;
    }
    // 工程末尾留几小节空白，默认 8 小节工程也能拖动时间轴查看。
    // （内容宽度 / 滚动上限放到滚轮处理之后再算：缩放会改 `bar_w`。）

    // 标尺/段落/和弦固定，只有轨道区纵向滚动。
    // 三条固定行的高度按「显示开关」累加：藏掉的行不占高度，轨道区立刻上移。
    let fixed_rows_h = if app.view.show_tempo_lane {
        TEMPO_H
    } else {
        0.0
    } + if app.view.show_section_lane {
        SECTION_H
    } else {
        0.0
    } + if app.view.show_chord_lane {
        CHORD_H
    } else {
        0.0
    };
    let track_top = rect.top() + RULER_H + fixed_rows_h;
    let track_bottom = (rect.bottom() - SCROLLBAR_H).max(track_top);
    let track_area =
        Rect::from_min_max(pos2(rect.left(), track_top), pos2(lane_right, track_bottom));
    let track_content_h = app
        .project()
        .tracks
        .iter()
        .map(|track| TRACK_H + automation::track_extra_h(app, track.id))
        .sum::<f32>()
        + ADD_TRACK_H;
    let max_scroll_y = (track_content_h - track_area.height()).max(0.0);
    app.view.scroll_y = app.view.scroll_y.clamp(0.0, max_scroll_y);

    // 滚轮分两块，缩放一律要按住 Ctrl（或触控板捏合）：
    // - **标尺（时间轴）上**：Ctrl = 横向缩放（锚在指针下）；不按 Ctrl = 横向滚动；
    // - 别的地方：只上下滚轨道（和 Shift+滚轮同一件事），Ctrl 也不缩放。
    //   在轨道池/段落行/和弦行上滚轮就换缩放，是实机反馈里最碍手的一条。
    //
    // 两处都要按 egui 的实际分流来读，否则就是「按了没反应」：
    // - Shift 按下时 egui 把滚轮量从 `.y` 挪到 `.x`（`horizontal_scroll_modifier`），
    //   只读 `.y` 的话 Shift+滚轮永远等于没滚 —— 纵向滚动直接死掉。
    // - Ctrl+滚轮 / 触控板捏合的量不进 `smooth_scroll_delta`，而是 `zoom_delta()`，
    //   不读它 Ctrl+滚轮就是空操作（DAW 里那是最顺手的缩放手势）。
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    if let Some(hover) = hover_pos
        && rect.contains(hover)
    {
        let (wheel, shift, pinch, ctrl) = ui.input(|i| {
            (
                i.smooth_scroll_delta,
                i.modifiers.shift,
                i.zoom_delta(),
                i.modifiers.command,
            )
        });
        let scroll = wheel_scroll(wheel, shift);
        let zooms = ctrl || (pinch - 1.0).abs() > 1e-4;
        // 标尺永远贴在面板顶部（高度 RULER_H），这里直接用几何算，不依赖后面才建的 `ruler`。
        let over_ruler = hover.x >= lane_left
            && hover.x <= lane_right
            && hover.y >= rect.top()
            && hover.y <= rect.top() + RULER_H;
        if over_ruler {
            if zooms {
                let log_zoom = scroll * ZOOM_PER_POINT + pinch.max(0.01).ln();
                if log_zoom.abs() > 1e-4 {
                    zoom_time_axis(app, hover.x, lane_left, log_zoom);
                    ui.ctx().request_repaint();
                }
            } else {
                // 时间轴 = 横轴：普通滚轮横向滚动。竖着转的滚轮也当横向用。
                let delta = wheel.x + wheel.y;
                if delta.abs() > 0.01 {
                    let content_w = (bars as f32 + 4.0) * app.view.bar_w;
                    let max_scroll = (content_w - lane.width()).max(0.0);
                    let next = (app.view.scroll_x - delta).clamp(0.0, max_scroll);
                    if (next - app.view.scroll_x).abs() > 0.01 {
                        app.view.scroll_x = next;
                        ui.ctx().request_repaint();
                    }
                }
            }
        } else {
            let next = (app.view.scroll_y - scroll).clamp(0.0, max_scroll_y);
            if (next - app.view.scroll_y).abs() > 0.01 {
                app.view.scroll_y = next;
                ui.ctx().request_repaint();
            }
        }
    }
    // 缩放改过 `bar_w`：内容宽度和滚动上限重算，后面的平移/滚动条都用这一份。
    let content_w = (bars as f32 + 4.0) * app.view.bar_w;
    let max_scroll = (content_w - lane.width()).max(0.0);
    app.view.scroll_x = app.view.scroll_x.clamp(0.0, max_scroll);
    // 中键拖动 = 平移视口，横竖都拖（相当于同时拽住两条滚动条）。
    // 只在**主工作区**里生效：标尺（时间轴）、左侧轨道表头列、两条滚动条上
    // 不抢手势——那几块各有自己的点击含义。
    // 方向按「抓住画布」算：往右拖看到左边的内容，往下拖看到上边的轨道。
    let main_area = Rect::from_min_max(
        pos2(lane_left, rect.top() + RULER_H),
        pos2(lane_right, rect.bottom() - SCROLLBAR_H),
    );
    let middle_pan = hover_pos.is_some_and(|pos| main_area.contains(pos))
        && ui.input(|i| i.pointer.button_down(egui::PointerButton::Middle));
    if middle_pan {
        let delta = ui.input(|i| i.pointer.delta());
        let next_x = (app.view.scroll_x - delta.x).clamp(0.0, max_scroll);
        if (next_x - app.view.scroll_x).abs() > 0.01 {
            app.view.scroll_x = next_x;
        }
        let next_y = (app.view.scroll_y - delta.y).clamp(0.0, max_scroll_y);
        if (next_y - app.view.scroll_y).abs() > 0.01 {
            app.view.scroll_y = next_y;
        }
        ui.ctx().request_repaint();
    }

    let bar = app.view.bar_w;
    let project_length = app.project().length;
    let project_end_x =
        lane_left + data::tick_to_bars(app.project(), project_length) * bar - app.view.scroll_x;
    // 轨道空白处：单击取消选中；双击加一个空白片段（和「+」同一条路）。
    // **单击不再定位播放头**：定位只归标尺和卷帘时间轴。Shift+拖动 = 框选片段。
    // 平移两个方向都归中键。
    let lane_hit = Rect::from_min_max(pos2(lane_left, track_top), pos2(lane_right, track_bottom));
    // 和 Ardour 的 MouseDraw 一样，把创建放在独立模式里：主键按下就直接创建，
    // 不与框选、双击或右键共享手势。
    if app.view.clip_insert_mode
        && let Some(pos) = hover_pos.filter(|pos| lane_hit.contains(*pos))
    {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        if ui.input(|i| i.pointer.primary_pressed()) && !ui.ctx().any_popup_open() {
            let target = empty_clip_lane_point(
                app,
                pos,
                track_top - app.view.scroll_y,
                lane_left,
                bar,
                bars as f32,
            );
            if let Some((track_id, at)) = target
                && let Some(index) = app.project().track_index(track_id)
            {
                app.add_empty_clip(index, at);
                ui.ctx().request_repaint();
            }
        }
    }
    let lane_resp = ui.interact(
        lane_hit,
        ui.scope_id().with("arrange_lane"),
        Sense::click_and_drag(),
    );
    if !app.view.clip_insert_mode
        && lane_resp.drag_started_by(egui::PointerButton::Primary)
        && ui.input(|i| i.modifiers.shift)
        && let Some(pos) = lane_resp.interact_pointer_pos()
    {
        // Ctrl+Shift = 并到原选区；普通 Shift+拖 = 从空选区重来。
        app.view.clip_marquee_base = if ui.input(|i| i.modifiers.command) {
            app.view.clip_selection.clone()
        } else {
            BTreeSet::new()
        };
        app.view.clip_selection = app.view.clip_marquee_base.clone();
        // 框选是「显式选择」：就算最后一块都没框到，也不能回退成旧的主片段。
        app.view.clip_selection_cleared = true;
        // 起点用按下的位置，不用这一帧的指针位置：跨过拖动阈值才收到 drag_started，
        // 这时指针已经离开起点了。拿当前位置当起点，快速一拖就会得到一个空矩形。
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
        app.view.clip_marquee = Some((origin, pos));
        // 框选片段会换主片段：旧音符下标对新片段没有意义，Delete 也不该再删音符。
        app.clear_note_selection();
        app.view.note_draw = None;
        app.view.note_drag = None;
    }
    let mut finish_marquee = false;
    // 每帧按「基准选区 + 当前矩形命中的片段」重算：缩小矩形后，
    // 之前碰到、现在已经在框外的片段必须取消选中。
    if app.view.clip_marquee.is_some() {
        app.view.clip_selection = app.view.clip_marquee_base.clone();
    }
    if let Some((start, _)) = app.view.clip_marquee
        && lane_resp.dragged_by(egui::PointerButton::Primary)
        && let Some(pos) = lane_resp.interact_pointer_pos()
    {
        app.view.clip_marquee = Some((start, pos));
    }
    if let Some((start, _)) = app.view.clip_marquee
        && lane_resp.drag_stopped_by(egui::PointerButton::Primary)
        && let Some(pos) = lane_resp.interact_pointer_pos()
    {
        // 松手这一帧的矩形也要参与命中：等片段画完再收尾。
        app.view.clip_marquee = Some((start, pos));
        finish_marquee = true;
    }
    if !app.view.clip_insert_mode
        && lane_resp.clicked()
        && let Some(pointer) = lane_resp.interact_pointer_pos()
        && lane_hit.contains(pointer)
    {
        let now = ui.input(|i| i.time);
        let double = app.view.lane_click.is_some_and(|(prev, at)| {
            now - at <= super::MARKER_DOUBLE_CLICK_WINDOW
                && prev.distance(pointer) <= super::NOTE_DOUBLE_CLICK_SLOP
        });
        if double {
            // 双击空白 = 加一个空白片段。落点和「+」模式完全同一条计算：
            // 吸附网格、落在指针所在的轨、压到已有片段就拒绝。
            app.view.lane_click = None;
            let target = empty_clip_lane_point(
                app,
                pointer,
                track_top - app.view.scroll_y,
                lane_left,
                bar,
                bars as f32,
            );
            if let Some((track_id, at)) = target
                && let Some(index) = app.project().track_index(track_id)
                && app.add_empty_clip(index, at)
            {
                // 新片段就是编辑目标：把第一次单击留下的「显式清空」标记撤掉，
                // 让 `selected_clip_refs()` 的回退重新指向它——不然刚建完 Delete 删不动。
                app.view.clip_selection_cleared = false;
                ui.ctx().request_repaint();
            }
        } else {
            // 单击空白 = 取消选中。播放头不在这里动。
            app.view.lane_click = Some((pointer, now));
            let had_selection = !app.view.clip_selection.is_empty()
                || !app.view.selected_notes.is_empty()
                || app.lane_selected_in_editor();
            app.view.clip_selection.clear();
            // 显式清空：别让 `selected_clip_refs()` 回退成「当前编辑片段」。
            app.view.clip_selection_cleared = true;
            app.clear_note_selection();
            app.clear_lane_selection();
            app.view.note_draw = None;
            app.view.note_drag = None;
            if had_selection {
                app.view.status_hint = "已取消选中".to_owned();
            }
            ui.ctx().request_repaint();
        }
    }
    let scroll = app.view.scroll_x;
    let lane_p = p.with_clip_rect(lane);

    let mut y = rect.top();
    let ruler = Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), RULER_H));
    y += RULER_H;

    // ---- 标尺 ----
    p.rect_filled(ruler, CornerRadius::ZERO, BG1);
    border_bottom(&p, ruler, BORDER);
    for i in 0..=bars {
        let x = lane_left + i as f32 * bar - scroll;
        if x < lane_left - 1.0 || x > lane_right {
            continue;
        }
        lane_p.line_segment(
            [pos2(x, ruler.top()), pos2(x, ruler.bottom())],
            Stroke::new(1.0, BORDER),
        );
        if i < bars {
            let major = i % 2 == 0;
            text(
                &lane_p,
                pos2(x + 4.0, ruler.top() + 4.0),
                Align2::LEFT_TOP,
                (i + 1).to_string(),
                if major { fsb(9.0) } else { f(9.0) },
                if major { TEXT_DIM } else { TEXT_FAINT },
                0.0,
            );
        }
    }
    let corner = Rect::from_min_max(ruler.min, pos2(lane_left, ruler.bottom()));
    p.rect_filled(corner, CornerRadius::ZERO, BG1);
    border_right(&p, corner, BORDER);
    text(
        &p,
        pos2(corner.left() + 10.0, corner.center().y),
        Align2::LEFT_CENTER,
        "小节",
        f(9.0),
        TEXT_FAINT,
        0.5,
    );

    // 标尺：上半部单击定位播放头、按住拖动连续移动游标（不平移，
    // 平移归中键）；下沿 `LOOP_STRIP_H` 让给循环括号，避免两个手势抢同一块像素。
    let ruler_hit = Rect::from_min_max(
        pos2(lane_left, ruler.top()),
        pos2(lane_right, ruler.bottom() - LOOP_STRIP_H),
    );
    #[cfg(test)]
    crate::probe::record_ruler(ruler_hit);
    let ruler_resp = ui.interact(
        ruler_hit,
        ui.scope_id().with("arrange_ruler"),
        Sense::click_and_drag(),
    );
    pan_or_seek(app, ui, &ruler_resp, lane_left, bar);

    // ---- 速度点：标尺下沿的小竖线；点一下改、右键菜单在任意小节设/删。
    //      「这一段是渐变还是突跳」由下面那一行 BPM 曲线表达，标尺上只留位置标记。
    let tempo_points: Vec<(Tick, f64, Curve)> = app.project().tempo.points_with_curve().collect();
    for (tick, bpm, curve) in &tempo_points {
        let bar_pos = data::tick_to_bars(app.project(), *tick);
        let x = lane_left + bar_pos * bar - scroll;
        if x < lane_left - 6.0 || x > lane_right + 6.0 {
            continue;
        }
        let bottom = ruler.bottom() - LOOP_STRIP_H;
        let mark = Rect::from_min_max(pos2(x - 1.5, bottom - 7.0), pos2(x + 1.5, bottom - 1.0));
        lane_p.rect_filled(mark, CornerRadius::ZERO, ACCENT);
        let hit = Rect::from_center_size(pos2(x, bottom - 4.0), Vec2::new(11.0, 12.0));
        let resp = ui.interact(
            hit,
            ui.scope_id().with(("tempo_point", tick.0)),
            Sense::click(),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let shape = match curve {
                Curve::Ramp => " · 到下一个点渐变",
                Curve::Step => "",
            };
            resp.clone().on_hover_text(format!(
                "{bpm:.1} BPM{shape} · 第 {} 小节（点击修改）",
                app.project().meter.position(*tick).bar + 1
            ));
        }
        if resp.clicked() {
            let edit_rect =
                Rect::from_min_size(pos2(x - 30.0, bottom - 28.0), Vec2::new(64.0, 22.0));
            app.begin_tempo_edit(*tick, edit_rect);
        }
    }
    // ---- 拍号点：与速度点错开一条纵向命中带，点击修改当前位置的拍号。
    let meter_points: Vec<(Tick, motiflow_core::time::TimeSignature)> =
        app.project().meter.points().collect();
    for (tick, ts) in &meter_points {
        let bar_pos = data::tick_to_bars(app.project(), *tick);
        let x = lane_left + bar_pos * bar - scroll;
        if x < lane_left - 6.0 || x > lane_right + 6.0 {
            continue;
        }
        let bottom = ruler.bottom() - LOOP_STRIP_H;
        let mark = Rect::from_min_max(pos2(x - 1.5, bottom - 17.0), pos2(x + 1.5, bottom - 10.0));
        lane_p.rect_filled(mark, CornerRadius::ZERO, PURPLE);
        let hit = Rect::from_center_size(pos2(x, bottom - 13.5), Vec2::new(11.0, 10.0));
        let resp = ui.interact(
            hit,
            ui.scope_id().with(("meter_point", tick.0)),
            Sense::click(),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            resp.clone().on_hover_text(format!(
                "{ts} · 第 {} 小节（点击修改）",
                app.project().meter.bar_index_at(*tick) + 1
            ));
        }
        if resp.clicked() {
            let edit_rect =
                Rect::from_min_size(pos2(x - 30.0, bottom - 28.0), Vec2::new(64.0, 22.0));
            app.open_time_signature_popup_at(*tick, edit_rect);
        }
    }

    let mut open_tempo: Option<Tick> = None;
    let mut delete_tempo: Option<Tick> = None;
    let mut set_curve: Option<(Tick, Curve)> = None;
    let mut open_meter: Option<Tick> = None;
    let mut delete_meter: Option<Tick> = None;
    if ruler_resp.secondary_clicked()
        && let Some(pos) = ruler_resp.interact_pointer_pos()
    {
        let bar_index = ((pos.x - lane_left + app.view.scroll_x) / bar.max(1.0))
            .max(0.0)
            .floor() as i64;
        app.view.tempo_menu_bar = Some(bar_index);
    }
    menu::context(&ruler_resp, menu::WIDTH, |ui| {
        let Some(bar_index) = app.view.tempo_menu_bar else {
            return;
        };
        if !(0..data::project_bars(app.project()) as i64).contains(&bar_index) {
            return;
        }
        let Some(tick) = app.project().meter.bar_start(bar_index) else {
            return;
        };
        menu::heading(ui, &format!("第 {} 小节", bar_index + 1));
        if menu::item(ui, "在此设置速度…", "", true).clicked() {
            open_tempo = Some(tick);
            ui.close();
        }
        let exists = app.project().tempo.points().any(|(at, _)| at == tick);
        if tick != Tick::ZERO && exists && menu::item(ui, "删除速度点", "", true).clicked() {
            delete_tempo = Some(tick);
            ui.close();
        }
        // 速度形状：只在这个 tick 上有速度点、且后面还有点时才有意义。
        if let Some(curve) = app.project().tempo.curve_at(tick) {
            let (label, next) = match curve {
                Curve::Step => ("从这里渐慢/渐快到下一点", Curve::Ramp),
                Curve::Ramp => ("改回突变（阶梯）", Curve::Step),
            };
            if menu::item(ui, label, "", true).clicked() {
                set_curve = Some((tick, next));
                ui.close();
            }
        }
        menu::separator(ui);
        if menu::item(ui, "在此设置拍号…", "", true).clicked() {
            open_meter = Some(tick);
            ui.close();
        }
        let meter_exists = app.project().meter.points().any(|(at, _)| at == tick);
        if tick != Tick::ZERO && meter_exists && menu::item(ui, "删除拍号点", "", true).clicked()
        {
            delete_meter = Some(tick);
            ui.close();
        }
    });
    if let Some(tick) = open_tempo {
        let bar_pos = data::tick_to_bars(app.project(), tick);
        let x = lane_left + bar_pos * bar - scroll;
        let rect = Rect::from_min_size(pos2(x + 2.0, ruler.top() + 2.0), Vec2::new(64.0, 20.0));
        app.begin_tempo_edit(tick, rect);
    }
    if let Some(tick) = delete_tempo {
        app.remove_tempo_point(tick);
    }
    if let Some((tick, curve)) = set_curve {
        app.set_tempo_curve_at(tick, curve);
    }
    if let Some(tick) = open_meter {
        let bar_pos = data::tick_to_bars(app.project(), tick);
        let x = lane_left + bar_pos * bar - scroll;
        let rect = Rect::from_min_size(pos2(x + 2.0, ruler.top() + 2.0), Vec2::new(64.0, 20.0));
        app.open_time_signature_popup_at(tick, rect);
    }
    if let Some(tick) = delete_meter {
        app.remove_time_signature_point(tick);
    }

    // ---- 循环括号 ----
    loop_brace(
        app,
        ui,
        &RulerView {
            lane_p: &lane_p,
            left: lane_left,
            right: lane_right,
            bar,
            scroll,
            ruler,
        },
    );

    // 藏掉的行用「空矩形」占位：后面测 hover、画段落括号的地方照旧取值，
    // 只是任何点都不会落在里面。
    let mut section_row = Rect::NOTHING;
    let mut chord_row = Rect::NOTHING;
    let tag_w = 27.0;

    if app.view.show_tempo_lane {
        // ---- 速度：单独一行画 BPM 曲线。
        //      标尺下沿那 7px 只够放位置标记，纵向曲线必须有自己的高度。
        //      阶梯段 = 保持一条横线 + 竖向虚线跳变；渐变段 = 两点之间一条斜线。
        let tempo_row = Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), TEMPO_H));
        y += TEMPO_H;
        p.rect_filled(tempo_row, CornerRadius::ZERO, BG1);
        border_bottom(&p, tempo_row, BORDER);
        let tempo_head = Rect::from_min_max(tempo_row.min, pos2(lane_left, tempo_row.bottom()));
        p.rect_filled(tempo_head, CornerRadius::ZERO, BG1);
        border_right(&p, tempo_head, BORDER);
        let tempo_tag_w = 27.0;
        widgets::tag(
            &p,
            Rect::from_min_size(
                pos2(tempo_head.left() + 10.0, tempo_head.center().y - 7.0),
                Vec2::new(tempo_tag_w, 14.0),
            ),
            "速度",
            TEXT_FAINT,
            BG3,
        );
        text(
            &p,
            pos2(
                tempo_head.left() + 10.0 + tempo_tag_w + 6.0,
                tempo_head.center().y,
            ),
            Align2::LEFT_CENTER,
            "BPM",
            fsb(10.5),
            ACCENT,
            0.0,
        );
        let tempo_p = lane_p.with_clip_rect(tempo_row.intersect(lane));
        tempo_p.rect_filled(
            Rect::from_min_max(
                pos2(lane_left, tempo_row.top()),
                pos2(lane_right, tempo_row.bottom()),
            ),
            CornerRadius::ZERO,
            BG1,
        );
        for i in 0..=bars {
            let x = lane_left + i as f32 * bar - scroll;
            if x >= lane_left && x <= lane_right {
                tempo_p.line_segment(
                    [pos2(x, tempo_row.top()), pos2(x, tempo_row.bottom())],
                    Stroke::new(1.0, rgba(0xffffff, 0.035)),
                );
            }
        }

        // 纵向范围按当前速度点自适应；只有一个值时给 ±8 的窗口，别让平线贴边。
        let (mut bpm_lo, mut bpm_hi) = (f64::MAX, f64::MIN);
        for (_, bpm, _) in &tempo_points {
            bpm_lo = bpm_lo.min(*bpm);
            bpm_hi = bpm_hi.max(*bpm);
        }
        if !bpm_lo.is_finite() || !bpm_hi.is_finite() {
            (bpm_lo, bpm_hi) = (60.0, 120.0);
        }
        if bpm_hi - bpm_lo < 16.0 {
            let mid = (bpm_lo + bpm_hi) * 0.5;
            (bpm_lo, bpm_hi) = (mid - 8.0, mid + 8.0);
        }
        // 拖动期间冻结范围：否则值一变范围就重新自适应，点看起来又被吸回边界。
        let (bpm_lo, bpm_hi) = match &app.view.tempo_drag {
            Some(drag) => (drag.band_lo, drag.band_hi),
            None => (bpm_lo, bpm_hi),
        };
        let curve_area = Rect::from_min_max(
            pos2(lane_left, tempo_row.top() + 7.0),
            pos2(lane_right, tempo_row.bottom() - 7.0),
        );
        let y_of_bpm = |bpm: f64| -> f32 {
            let t = ((bpm - bpm_lo) / (bpm_hi - bpm_lo)).clamp(0.0, 1.0) as f32;
            curve_area.bottom() - t * curve_area.height()
        };
        // 先把横坐标算完：后面要改工程，不能留一个借着 `app` 的闭包。
        let tempo_x: Vec<f32> = tempo_points
            .iter()
            .map(|(tick, _, _)| lane_left + data::tick_to_bars(app.project(), *tick) * bar - scroll)
            .collect();

        let lane_rect = Rect::from_min_max(
            pos2(lane_left, tempo_row.top()),
            pos2(lane_right, tempo_row.bottom()),
        );
        let bpm_from_y = |y: f32| -> f64 {
            let t = ((curve_area.bottom() - y) / curve_area.height()).clamp(0.0, 1.0) as f64;
            // 纵向窗口在窄范围时会外扩 ±8，点击边缘可能落到 BPM_MIN..=BPM_MAX
            // 之外；整表写入现在由领域层严格校验，这里和其它手势一样夹取，
            // 免得一次合法点击变成报错。
            (((bpm_lo + t * (bpm_hi - bpm_lo)) * 10.0).round() / 10.0).clamp(BPM_MIN, BPM_MAX)
        };

        let mut lane_action: Option<TempoLaneAction> = None;
        let mut lane_edit: Option<(Tick, Rect)> = None;

        // 背景：左键点空白 = 在这一点加控制点。和自动化车道同一套手势，不搞右键隐藏菜单。
        let lane_bg = ui.interact(lane_rect, ui.scope_id().with("tempo_lane"), Sense::click());
        if lane_bg.clicked()
            && app.view.tempo_drag.is_none()
            && let Some(pos) = lane_bg.interact_pointer_pos()
        {
            lane_action = Some(TempoLaneAction::Add {
                tick: data::bars_to_ticks(
                    app.project(),
                    ((pos.x - lane_left + scroll) / bar).max(0.0),
                ),
                bpm: bpm_from_y(pos.y),
            });
            app.view.tempo_selected = None;
        }

        for (index, (tick, bpm, curve)) in tempo_points.iter().enumerate() {
            let Some((_, next_bpm, _)) = tempo_points.get(index + 1) else {
                continue;
            };
            let (x0, x1) = (tempo_x[index], tempo_x[index + 1]);
            let (y0, y1) = (y_of_bpm(*bpm), y_of_bpm(*next_bpm));
            if x1 < lane_left || x0 > lane_right {
                continue;
            }
            let fill = alpha(ACCENT, 0.10);
            match curve {
                Curve::Ramp => {
                    tempo_p.add(egui::Shape::convex_polygon(
                        vec![
                            pos2(x0, y0),
                            pos2(x1, y1),
                            pos2(x1, tempo_row.bottom()),
                            pos2(x0, tempo_row.bottom()),
                        ],
                        fill,
                        Stroke::NONE,
                    ));
                    tempo_p.line_segment([pos2(x0, y0), pos2(x1, y1)], Stroke::new(1.6, ACCENT));
                }
                Curve::Step => {
                    tempo_p.rect_filled(
                        Rect::from_min_max(pos2(x0, y0), pos2(x1, tempo_row.bottom())),
                        CornerRadius::ZERO,
                        fill,
                    );
                    tempo_p.line_segment([pos2(x0, y0), pos2(x1, y0)], Stroke::new(1.6, ACCENT));
                    tempo_p.extend(egui::Shape::dashed_line(
                        &[pos2(x1, y0), pos2(x1, y1)],
                        Stroke::new(1.2, TEXT_FAINT),
                        3.0,
                        3.0,
                    ));
                }
            }
            if x1 - x0 > 42.0 {
                text(
                    &tempo_p,
                    pos2(
                        (x0.max(lane_left) + x1.min(lane_right)) * 0.5,
                        (y0.max(y1) + 11.0).min(tempo_row.bottom() - 8.0),
                    ),
                    Align2::CENTER_CENTER,
                    match curve {
                        Curve::Ramp => "渐变",
                        Curve::Step => "台阶",
                    },
                    f(8.5),
                    match curve {
                        Curve::Ramp => ACCENT,
                        Curve::Step => TEXT_FAINT,
                    },
                    0.0,
                );
            }

            let seg = Rect::from_min_max(
                pos2(x0.max(lane_left), tempo_row.top()),
                pos2(x1.min(lane_right), tempo_row.bottom()),
            );
            if seg.width() < 3.0 {
                continue;
            }
            let resp = ui.interact(
                seg,
                ui.scope_id().with(("tempo_seg", tick.0)),
                Sense::click(),
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                resp.clone().on_hover_text(match curve {
                    Curve::Ramp => "渐变段 · 点击加点 · 右键改成突变",
                    Curve::Step => "阶梯段 · 点击加点 · 右键改成渐变",
                });
            }
            if resp.clicked()
                && app.view.tempo_drag.is_none()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                lane_action = Some(TempoLaneAction::Add {
                    tick: data::bars_to_ticks(
                        app.project(),
                        ((pos.x - lane_left + scroll) / bar).max(0.0),
                    ),
                    bpm: bpm_from_y(pos.y),
                });
            }
            if resp.secondary_clicked() {
                lane_action = Some(TempoLaneAction::ToggleCurve { tick: *tick });
            }
        }

        // 最后一个点之后速度保持不变，一直画到右边缘。
        if let Some((_, bpm, _)) = tempo_points.last() {
            let (x, y) = (tempo_x[tempo_x.len() - 1], y_of_bpm(*bpm));
            if x < lane_right {
                tempo_p.line_segment([pos2(x, y), pos2(lane_right, y)], Stroke::new(1.6, ACCENT));
            }
        }

        // 控制点：拖 = 改 BPM，双击 = 删。
        for (index, (tick, bpm, _)) in tempo_points.iter().enumerate() {
            let (x, y) = (tempo_x[index], y_of_bpm(*bpm));
            if x < lane_left - 6.0 || x > lane_right + 6.0 {
                continue;
            }
            let hovered = ui
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|p| p.distance(pos2(x, y)) <= 8.0);
            let selected = app.view.tempo_selected == Some(*tick);
            let size = if selected {
                10.0
            } else if hovered {
                9.0
            } else {
                7.0
            };
            tempo_p.rect_filled(
                Rect::from_center_size(pos2(x, y), Vec2::splat(size)),
                CornerRadius::ZERO,
                if selected || hovered {
                    ACCENT_HI
                } else {
                    ACCENT
                },
            );
            let above = y - 6.0 > tempo_row.top() + 6.0;
            text(
                &tempo_p,
                pos2(x + 6.0, if above { y - 4.0 } else { y + 4.0 }),
                if above {
                    Align2::LEFT_BOTTOM
                } else {
                    Align2::LEFT_TOP
                },
                format!("{bpm:.1}"),
                f(9.0),
                ACCENT,
                0.0,
            );
            let resp = ui.interact(
                Rect::from_center_size(pos2(x, y), Vec2::splat(15.0)),
                ui.scope_id().with(("tempo_tempo_point", tick.0)),
                Sense::click_and_drag(),
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
                resp.clone()
                    .on_hover_text("拖动改 BPM（自动取整）· 双击精确输入 · 右键更多");
            }
            if resp.drag_started_by(egui::PointerButton::Primary) && !app.in_gesture() {
                app.begin_gesture(GestureKind::Realtime);
                if let Some(ptr) = resp.interact_pointer_pos() {
                    app.view.tempo_drag = Some(TempoDrag {
                        index,
                        anchor_y: ptr.y,
                        anchor_bpm: *bpm,
                        bpm_per_px: (bpm_hi - bpm_lo) / f64::from(curve_area.height().max(1.0)),
                        band_lo: bpm_lo,
                        band_hi: bpm_hi,
                    });
                }
                app.view.tempo_seg_click = None;
                ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
            }
            if resp.clicked() {
                // 单击 = 选中（选中后才能 ↑/↓ 微调），双击 = 精确输入。
                app.view.tempo_selected = Some(*tick);
                let now = ui.input(|i| i.time);
                let double = matches!(
                    app.view.tempo_seg_click,
                    Some((prev, at))
                        if prev == *tick && now - at <= super::MARKER_DOUBLE_CLICK_WINDOW
                );
                app.view.tempo_seg_click = if double { None } else { Some((*tick, now)) };
                if double {
                    lane_edit = Some((
                        *tick,
                        Rect::from_min_size(pos2(x - 30.0, y - 26.0), Vec2::new(64.0, 22.0)),
                    ));
                }
            }
            menu::context(&resp, menu::WIDTH, |ui| {
                menu::heading(
                    ui,
                    &format!(
                        "第 {} 小节 · {bpm:.1} BPM",
                        app.project().meter.position(*tick).bar + 1
                    ),
                );
                if menu::item(ui, "输入 BPM…", "", true).clicked() {
                    lane_edit = Some((
                        *tick,
                        Rect::from_min_size(pos2(x - 30.0, y - 26.0), Vec2::new(64.0, 22.0)),
                    ));
                    ui.close();
                }
                let curve = app.project().tempo.curve_at(*tick).unwrap_or(Curve::Step);
                menu::separator(ui);
                if menu::item(
                    ui,
                    match curve {
                        Curve::Ramp => "改成阶梯（突跳）",
                        Curve::Step => "改成渐变（rit./accel.）",
                    },
                    "",
                    true,
                )
                .clicked()
                {
                    lane_action = Some(TempoLaneAction::ToggleCurve { tick: *tick });
                    ui.close();
                }
                if *tick != Tick::ZERO && menu::item(ui, "删除这个速度点", "", true).clicked()
                {
                    lane_action = Some(TempoLaneAction::Delete { tick: *tick });
                    ui.close();
                }
            });
        }

        // 选中的点：↑/↓ 微调，Del 删除。输入框开着的时候不抢键。
        if let Some(tick) = app.view.tempo_selected
            && !ui.ctx().egui_wants_keyboard_input()
        {
            if ui.input(|i| i.key_pressed(egui::Key::Delete)) {
                lane_action = Some(TempoLaneAction::Delete { tick });
            } else if let Some((_, bpm, _)) = tempo_points.iter().find(|p| p.0 == tick) {
                let (up, down, step) = ui.input(|i| {
                    (
                        i.key_pressed(egui::Key::ArrowUp),
                        i.key_pressed(egui::Key::ArrowDown),
                        if i.modifiers.shift {
                            0.1
                        } else if i.modifiers.command {
                            10.0
                        } else {
                            1.0
                        },
                    )
                });
                if up || down {
                    let next = if up { *bpm + step } else { *bpm - step };
                    lane_action = Some(TempoLaneAction::SetBpm {
                        tick,
                        bpm: ((next * 10.0).round() / 10.0).clamp(BPM_MIN, BPM_MAX),
                    });
                }
            }
        }

        // 拖动中：每帧按锚点重算，只改被拖的那一个点。
        if let Some(drag) = app.view.tempo_drag.clone() {
            let primary_down = ui.input(|i| i.pointer.primary_down());
            if !primary_down {
                // 句柄还在才收事务：换工程时句柄已经丢了，提交等于空提交。
                if app.in_gesture() {
                    app.commit_gesture();
                }
                app.view.tempo_drag = None;
            } else if !app.in_gesture() {
                // Esc / Ctrl+Z 已经把事务取消掉：别再往工程里写，也别覆盖状态栏。
                app.view.tempo_drag = None;
            } else if let Some(ptr) = ui.input(|i| i.pointer.interact_pos()) {
                // 纵向：BPM。默认取整，按住 Alt 放开到 0.1；要精确值就双击输入。
                let raw = drag.anchor_bpm + f64::from(drag.anchor_y - ptr.y) * drag.bpm_per_px;
                let step = if ui.input(|i| i.modifiers.alt) {
                    0.1
                } else {
                    1.0
                };
                let bpm = ((raw / step).round() * step).clamp(BPM_MIN, BPM_MAX);
                // 横向：拍位置。music-locked —— 挪的是这个点在小节上的位置，
                // 别的点和音符都不动；它落在第几秒是速度曲线算出来的结果。
                let mut tick = tempo_points
                    .get(drag.index)
                    .map(|point| point.0)
                    .unwrap_or(Tick::ZERO);
                if drag.index > 0 {
                    let raw_tick = data::bars_to_ticks(
                        app.project(),
                        ((ptr.x - lane_left + scroll) / bar).max(0.0),
                    );
                    let snapped = data::snap_tick(raw_tick, app.edit_snap_grid());
                    // 夹在左右邻居之间，顺序不能破（第一个点永远钉在 tick 0）。
                    let lo = tempo_points[drag.index - 1].0.0 + 1;
                    let hi = tempo_points
                        .get(drag.index + 1)
                        .map_or(i64::MAX, |next| next.0.0 - 1);
                    tick = Tick(snapped.0.clamp(lo, hi.max(lo)));
                }
                app.write_tempo_point(drag.index, tick, bpm);
                let bar = app.project().meter.position(tick).bar + 1;
                app.view.status_hint = format!("第 {bar} 小节 · {bpm:.1} BPM（松手落地）");
            }
        }

        if let Some((tick, rect)) = lane_edit {
            app.begin_tempo_edit(tick, rect);
        }
        match lane_action {
            Some(TempoLaneAction::Add { tick, bpm }) => {
                let mut points = tempo_points.clone();
                if let Some(existing) = points.iter_mut().find(|p| p.0 == tick) {
                    existing.1 = bpm;
                } else {
                    // 新点默认就是插值：前一个点也改成渐变，否则新段还是「台阶」。
                    if let Some(prev) = points.iter_mut().rev().find(|p| p.0 < tick) {
                        prev.2 = Curve::Ramp;
                    }
                    let at = points.partition_point(|p| p.0 < tick);
                    points.insert(at, (tick, bpm, Curve::Ramp));
                }
                app.apply_tempo_points(&points);
            }
            Some(TempoLaneAction::SetBpm { tick, bpm }) => {
                let mut points = tempo_points.clone();
                if let Some(point) = points.iter_mut().find(|p| p.0 == tick) {
                    point.1 = bpm;
                    app.apply_tempo_points(&points);
                }
            }
            Some(TempoLaneAction::ToggleCurve { tick }) => {
                let mut points = tempo_points.clone();
                if let Some(point) = points.iter_mut().find(|p| p.0 == tick) {
                    point.2 = match point.2 {
                        Curve::Step => Curve::Ramp,
                        Curve::Ramp => Curve::Step,
                    };
                    app.apply_tempo_points(&points);
                }
            }
            Some(TempoLaneAction::Delete { tick }) => {
                if tick == Tick::ZERO {
                    app.view.status_hint = "整首的起始速度删不掉（改值就行）".to_owned();
                } else {
                    let mut points = tempo_points.clone();
                    points.retain(|p| p.0 != tick);
                    app.apply_tempo_points(&points);
                }
            }
            None => {}
        }
    }

    if app.view.show_section_lane {
        // ---- 段落 ----
        section_row = Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), SECTION_H));
        #[cfg(test)]
        crate::probe::record_section_row(section_row);
        y += SECTION_H;
        p.rect_filled(section_row, CornerRadius::ZERO, BG1);
        border_bottom(&p, section_row, BORDER);
        let head = Rect::from_min_max(section_row.min, pos2(lane_left, section_row.bottom()));
        p.rect_filled(head, CornerRadius::ZERO, BG1);
        border_right(&p, head, BORDER);
        widgets::tag(
            &p,
            Rect::from_min_size(
                pos2(head.left() + 10.0, head.center().y - 7.0),
                Vec2::new(tag_w, 14.0),
            ),
            "结构",
            TEXT_FAINT,
            BG3,
        );
        text(
            &p,
            pos2(head.left() + 10.0 + tag_w + 6.0, head.center().y),
            Align2::LEFT_CENTER,
            "段落",
            fsb(10.5),
            TEXT_DIM,
            0.0,
        );
        lane_p.rect_filled(
            Rect::from_min_max(
                pos2(lane_left, section_row.top()),
                pos2(lane_right, section_row.bottom()),
            ),
            CornerRadius::ZERO,
            BG1,
        );
        for i in 0..=bars {
            let x = lane_left + i as f32 * bar - scroll;
            if x >= lane_left && x <= lane_right {
                lane_p.line_segment(
                    [pos2(x, section_row.top()), pos2(x, section_row.bottom())],
                    Stroke::new(1.0, rgba(0xffffff, 0.035)),
                );
            }
        }
        // 段落块的屏幕矩形每帧都算：就地改名要知道输入框盖在哪一段上，
        // 哪怕这一段已经被横向滚出视口（改名时再夹回可见区域）。
        let section_rects: Vec<Rect> = app
            .project()
            .sections
            .iter()
            .map(|sec| {
                let x = lane_left + data::tick_to_bars(app.project(), sec.start) * bar - scroll;
                let w = data::tick_span_to_bars(app.project(), sec.start, sec.length) * bar;
                Rect::from_min_max(
                    pos2(x, section_row.top() + 3.0),
                    pos2(x + w, section_row.bottom() - 3.0),
                )
            })
            .collect();
        let sections: Vec<(String, i64, i64)> = app
            .project()
            .sections
            .iter()
            .map(|sec| {
                (
                    sec.name.clone(),
                    app.project().meter.bar_index_at(sec.start),
                    app.project().meter.bar_index_at(sec.end()),
                )
            })
            .collect();
        app.view.section_rects = section_rects.clone();
        for (i, (name, sec_bar, end_bar)) in sections.iter().enumerate() {
            let block = section_rects[i];
            if block.right() < lane_left || block.left() > lane_right {
                continue;
            }
            // 横向滚动后段落块会有一部分落在表头左侧；必须用 lane painter，
            // 否则填充/描边会盖到固定的轨道表头上。
            let r = block.intersect(lane).intersect(section_row); // 只盖段落行本身
            if r.width() <= 1.0 {
                continue;
            }
            let resp = ui.interact(
                r,
                ui.scope_id().with(("section", i)),
                Sense::click_and_drag(),
            );
            lane_p.rect_filled(r, CornerRadius::same(3), rgba(0xffffff, 0.06));
            let can_drag_edge = r.width() > 16.0;
            let can_left = can_drag_edge && block.left() >= lane_left;
            let can_right = can_drag_edge && block.right() <= lane_right - 2.0;
            let left_grip = Rect::from_min_max(
                pos2(r.left(), r.top() + 2.0),
                pos2(r.left() + 5.0, r.bottom() - 2.0),
            );
            let right_grip = Rect::from_min_max(
                pos2(r.right() - 5.0, r.top() + 2.0),
                pos2(r.right(), r.bottom() - 2.0),
            );
            if resp.hovered() {
                lane_p.rect_filled(r, CornerRadius::same(3), rgba(0xffffff, 0.05));
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            // 不画可见把手：边缘只改鼠标光标，块本身保持干净。
            // 光标已经足够表达“这里能拉”，常驻两条白杠反而像坏掉的分隔线。
            if resp.hover_pos().is_some_and(|pos| {
                (can_left && left_grip.contains(pos)) || (can_right && right_grip.contains(pos))
            }) {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
            resp.clone()
                .on_hover_text("拖动移动；拖左右边缘改长度；Ctrl+拖动覆盖/拆分");
            lane_p.rect_stroke(
                r,
                CornerRadius::same(3),
                Stroke::new(1.0, if resp.hovered() { ACCENT } else { BORDER_HI }),
                egui::StrokeKind::Inside,
            );
            text(
                &lane_p,
                r.center(),
                Align2::CENTER_CENTER,
                name,
                fsb(9.0),
                if resp.hovered() { TEXT } else { TEXT_DIM },
                0.3,
            );

            // 双击就地改名；右键菜单重命名/删除；拖动按小节移动。
            // 真正的点击判定在画完这一行之后统一做（见下面的 pointer 处理），
            // 这里的 `double_clicked()` 只是快路径。
            if resp.double_clicked() {
                super::trace::trace(format!("section[{i}]: double_clicked（egui）"));
                rename_section = Some(i);
            }
            if resp.drag_started_by(egui::PointerButton::Primary) && !ui.input(|i| i.modifiers.ctrl)
            {
                let Some(ptr) = ui
                    .input(|i| i.pointer.press_origin())
                    .or_else(|| resp.interact_pointer_pos())
                else {
                    return;
                };
                let edge = if can_left && ptr.x <= r.left() + 6.0 {
                    super::SectionEdge::Start
                } else if can_right && ptr.x >= r.right() - 6.0 {
                    super::SectionEdge::End
                } else {
                    super::SectionEdge::Move
                };
                super::trace::trace(format!(
                    "section[{i}]: drag_started at x={} edge={edge:?}",
                    ptr.x
                ));
                // 拖过一次就不再算「刚才点过这里」，否则拖完立刻点一下会误判成双击。
                app.view.marker_click = None;
                // 段落/和弦只影响显示和存盘，音频侧完全不用动。
                app.begin_gesture(super::GestureKind::ProjectOnly);
                app.view.marker_drag = Some(super::MarkerDrag {
                    marker: super::Marker::Section(i),
                    start_pointer_x: ptr.x,
                    start_bar: *sec_bar,
                    end_bar: *end_bar,
                    section_edge: edge,
                });
            }
            if resp.dragged_by(egui::PointerButton::Primary)
                && let Some(drag) = app.view.marker_drag.clone()
                && drag.marker == super::Marker::Section(i)
                && let Some(ptr) = resp.interact_pointer_pos()
            {
                drag_marker(app, ui, &drag, ptr.x, bar);
            }
            if resp.drag_stopped_by(egui::PointerButton::Primary)
                && app
                    .view
                    .marker_drag
                    .as_ref()
                    .is_some_and(|d| d.marker == super::Marker::Section(i))
            {
                app.view.marker_drag = None;
                // 松手提交：位置没变就不占历史。
                app.commit_gesture();
                ui.ctx().request_repaint();
            }
            // 段落由 Paint 拖动定义；块上只保留改名/删除。
            menu::context(&resp, menu::WIDTH, |ui| {
                let rename = menu::item(ui, "重命名段落", "", true);
                let delete = menu::item(ui, "删除段落", "", true);
                if rename.clicked() {
                    super::trace::trace(format!("section[{i}]: menu → 重命名"));
                    rename_section = Some(i);
                    ui.close();
                }
                if delete.clicked() {
                    super::trace::trace(format!("section[{i}]: menu → 删除"));
                    delete_section = Some(i);
                    ui.close();
                }
            });
        }
        if let Some(draw) = app.view.section_draw {
            let first = draw.start_bar.min(draw.current_bar);
            let last = draw.start_bar.max(draw.current_bar);
            let left = lane_left + first as f32 * bar - scroll;
            let width = (last - first + 1) as f32 * bar;
            let preview = Rect::from_min_size(
                pos2(left, section_row.top() + 3.0),
                Vec2::new(width.max(2.0), section_row.height() - 6.0),
            )
            .intersect(lane)
            .intersect(section_row);
            lane_p.rect_filled(preview, CornerRadius::same(3), rgba(0x7fd7c4, 0.18));
            lane_p.rect_stroke(
                preview,
                CornerRadius::same(3),
                Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Inside,
            );
            let label = if first == last {
                format!("第 {} 小节", first + 1)
            } else {
                format!("第 {}–{} 小节", first + 1, last + 1)
            };
            text(
                &lane_p,
                preview.center(),
                Align2::CENTER_CENTER,
                &label,
                fsb(9.0),
                TEXT,
                0.0,
            );
        } else if sections.is_empty() {
            // Studio One 的 Arranger Track 用 Paint 工具拖出范围来定义 section；
            // 这里没有单独的“+”按钮，整行就是可拖的创建区域。
            text(
                &lane_p,
                pos2((lane_left + lane_right) * 0.5, section_row.center().y),
                Align2::CENTER_CENTER,
                "在段落行上拖动创建段落；已有段落上按住 Ctrl 拖动",
                fsb(10.0),
                TEXT_FAINT,
                0.0,
            );
        }
    }

    if app.view.show_chord_lane {
        // ---- 和弦 ----
        chord_row = Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), CHORD_H));
        y += CHORD_H;
        p.rect_filled(chord_row, CornerRadius::ZERO, BG1);
        border_bottom(&p, chord_row, BORDER);
        let head = Rect::from_min_max(chord_row.min, pos2(lane_left, chord_row.bottom()));
        p.rect_filled(head, CornerRadius::ZERO, BG1);
        border_right(&p, head, BORDER);
        widgets::tag(
            &p,
            Rect::from_min_size(
                pos2(head.left() + 10.0, head.center().y - 7.0),
                Vec2::new(tag_w, 14.0),
            ),
            "和弦",
            CYAN,
            rgba(0x4fc3d9, 0.12),
        );
        text(
            &p,
            pos2(head.left() + 10.0 + tag_w + 6.0, head.center().y),
            Align2::LEFT_CENTER,
            "和声",
            fsb(10.5),
            CYAN,
            0.0,
        );
        lane_p.rect_filled(
            Rect::from_min_max(
                pos2(lane_left, chord_row.top()),
                pos2(lane_right, chord_row.bottom()),
            ),
            CornerRadius::ZERO,
            rgba(0x4fc3d9, 0.04),
        );
        // 和弦行空白：这一层只负责吃掉空白处的点击（和弦块后注册、在上层）。
        // **不定位播放头**：定位只归标尺和卷帘时间轴。
        let chord_lane = Rect::from_min_max(
            pos2(lane_left, chord_row.top()),
            pos2(lane_right, chord_row.bottom()),
        );
        let _chord_bg = ui.interact(chord_lane, ui.scope_id().with("chord-row"), Sense::click());

        let chord_rects: Vec<Rect> = app
            .project()
            .chords
            .iter()
            .map(|chord| {
                let x = lane_left + data::tick_to_bars(app.project(), chord.at) * bar - scroll;
                let w =
                    (data::tick_span_to_bars(app.project(), chord.at, chord.length) * bar).max(1.0);
                Rect::from_min_max(pos2(x, chord_row.top()), pos2(x + w, chord_row.bottom()))
            })
            .collect();
        let chords: Vec<(String, i64)> = app
            .project()
            .chords
            .iter()
            .map(|chord| {
                (
                    chord.symbol.clone(),
                    app.project().meter.bar_index_at(chord.at),
                )
            })
            .collect();
        app.view.chord_rects = chord_rects.clone();
        for (i, (symbol, chord_bar)) in chords.iter().enumerate() {
            let block = chord_rects[i];
            let x = block.left();
            let w = block.width();
            if block.right() < lane_left || block.left() > lane_right {
                continue;
            }
            let r = block.intersect(lane).intersect(chord_row);
            if r.width() <= 0.0 {
                continue;
            }
            let resp = ui.interact(r, ui.scope_id().with(("chord", i)), Sense::click_and_drag());
            // 和弦块必须有底色：和轨道背景同色的话根本看不出这一小节有没有和弦
            // （实机反馈过「加了和弦但看不出来」）。
            lane_p.rect_filled(
                r,
                CornerRadius::same(3),
                rgba(0x4fc3d9, if resp.hovered() { 0.22 } else { 0.12 }),
            );
            lane_p.rect_stroke(
                r,
                CornerRadius::same(3),
                Stroke::new(1.0, rgba(0x4fc3d9, if resp.hovered() { 0.8 } else { 0.35 })),
                egui::StrokeKind::Inside,
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            if resp.double_clicked() {
                super::trace::trace(format!("chord[{i}]: double_clicked（egui）"));
                edit_chord = Some(i);
            }
            if x >= lane_left && x <= lane_right {
                lane_p.line_segment(
                    [pos2(x, chord_row.top()), pos2(x, chord_row.bottom())],
                    Stroke::new(1.0, rgba(0x4fc3d9, 0.13)),
                );
            }
            text(
                &lane_p,
                pos2(x + w / 2.0, chord_row.center().y),
                Align2::CENTER_CENTER,
                symbol,
                fbd(12.0),
                CYAN,
                0.3,
            );
            if resp.drag_started_by(egui::PointerButton::Primary)
                && let Some(ptr) = ui
                    .input(|i| i.pointer.press_origin())
                    .or_else(|| resp.interact_pointer_pos())
            {
                super::trace::trace(format!("chord[{i}]: drag_started at x={}", ptr.x));
                app.view.marker_click = None;
                // 段落/和弦只影响显示和存盘，音频侧完全不用动。
                app.begin_gesture(super::GestureKind::ProjectOnly);
                app.view.marker_drag = Some(super::MarkerDrag {
                    marker: super::Marker::Chord(i),
                    start_pointer_x: ptr.x,
                    start_bar: *chord_bar,
                    end_bar: *chord_bar,
                    section_edge: super::SectionEdge::Move,
                });
            }
            if resp.dragged_by(egui::PointerButton::Primary)
                && let Some(drag) = app.view.marker_drag.clone()
                && drag.marker == super::Marker::Chord(i)
                && let Some(ptr) = resp.interact_pointer_pos()
            {
                drag_marker(app, ui, &drag, ptr.x, bar);
            }
            if resp.drag_stopped_by(egui::PointerButton::Primary)
                && app
                    .view
                    .marker_drag
                    .as_ref()
                    .is_some_and(|d| d.marker == super::Marker::Chord(i))
            {
                app.view.marker_drag = None;
                app.commit_gesture();
                ui.ctx().request_repaint();
            }
            menu::context(&resp, menu::WIDTH, |ui| {
                let edit = menu::item(ui, "编辑和弦", "", true);
                let delete = menu::item(ui, "删除和弦", "", true);
                if edit.clicked() {
                    edit_chord = Some(i);
                    ui.close();
                }
                if delete.clicked() {
                    delete_chord = Some(i);
                    ui.close();
                }
            });
        }
    }

    // ---- 轨道 ----
    let any_solo = app.project().tracks.iter().any(|track| track.solo);
    let track_origin = y - app.view.scroll_y;
    let add_y = track_origin + track_content_h - ADD_TRACK_H;
    let mut track_tops = Vec::with_capacity(app.project().tracks.len());
    let mut next_top = track_origin;
    for track in &app.project().tracks {
        track_tops.push(next_top);
        next_top += TRACK_H + automation::track_extra_h(app, track.id);
    }
    let full_lane_p = lane_p.clone();
    let full_p = p.clone();
    // 轨道只画在固定表头下方；滚出视口的行不参与命中测试。
    let prev_clip = ui.clip_rect();
    ui.set_clip_rect(prev_clip.intersect(track_area));
    let p = p.with_clip_rect(track_area);
    let lane_p = lane_p.with_clip_rect(track_area);
    // 跨轨拖片段的落点行（只用于绘制高亮）：指针所在行、且不是片段现在待的轨。
    let clip_drop_row = app.view.clip_drag.as_ref().and_then(|drag| {
        let y = ui.input(|i| i.pointer.interact_pos())?.y;
        let row = app
            .project()
            .track_index(drop_track_at(app, y, track_origin)?)?;
        (Some(row) != app.project().track_index(drag.track)).then_some(row)
    });
    // 这一帧要落的拖动结果。**必须等整段轨道都画完再写工程**：跨轨拖动会把片段
    // 从原轨摘走塞进目标轨，而目标轨的片段快照是**之后**才取的，于是同一块在
    // 这一帧被画两次，两次都申请 `("clip", 片段 ID)` 这个交互 ID，egui 判成
    // ID 冲突并画一行白底红字的警告（实机：往下拖到空行时闪一下）。
    let mut pending_clip_drag: Option<(super::ClipDrag, egui::Pos2)> = None;
    // 只铺可视区附近的小节线；长工程 × 多轨道不再重复遍历整份 MeterMap。
    let bar_count = bars as i64;
    let first_visible_bar =
        ((app.view.scroll_x / bar.max(1e-6)).floor() as i64 - 1).clamp(0, bar_count);
    let last_visible_bar =
        (((app.view.scroll_x + lane_right - lane_left) / bar.max(1e-6)).ceil() as i64 + 1)
            .clamp(first_visible_bar, bar_count);
    for (ti, row_top) in track_tops.iter().copied().enumerate() {
        let extra = automation::track_extra_h(app, app.project().tracks[ti].id);
        let row = Rect::from_min_size(pos2(rect.left(), row_top), Vec2::new(rect.width(), TRACK_H));
        let full_row = Rect::from_min_size(
            pos2(rect.left(), row_top),
            Vec2::new(rect.width(), TRACK_H + extra),
        );
        if full_row.bottom() <= track_area.top() || row.top() >= track_area.bottom() {
            continue;
        }
        p.rect_filled(row, CornerRadius::ZERO, BG2);
        border_bottom(&p, row, BORDER);

        // 轨道池背景网格
        lane_p.rect_filled(
            Rect::from_min_max(pos2(lane_left, row.top()), pos2(lane_right, row.bottom())),
            CornerRadius::ZERO,
            BG2,
        );
        // 跨轨拖动的落点行：铺一层淡色，让人看见「松手会落到这条轨」。
        if clip_drop_row == Some(ti) {
            lane_p.rect_filled(
                Rect::from_min_max(pos2(lane_left, row.top()), pos2(lane_right, row.bottom())),
                CornerRadius::ZERO,
                alpha(ACCENT, 0.08),
            );
        }
        for bar_index in first_visible_bar..last_visible_bar {
            let Some(bar_start) = app.project().meter.bar_start(bar_index) else {
                continue;
            };
            let ts = app.project().meter.ts_at(bar_start);
            for beat in 0..ts.numerator {
                let at = bar_start + Tick(i64::from(beat) * ts.ticks_per_beat());
                let x = lane_left + data::tick_to_bars(app.project(), at) * bar - scroll;
                if x < lane_left || x > lane_right {
                    continue;
                }
                let (color, w) = if beat == 0 {
                    (BORDER_HI, 1.0)
                } else {
                    (rgba(0xffffff, 0.05), 1.0)
                };
                lane_p.line_segment(
                    [pos2(x, row.top()), pos2(x, row.bottom())],
                    Stroke::new(w, color),
                );
            }
        }

        // 片段
        let (tid, tname, tinstr, tkind, tcolor, tvol, tclips, tmuted, tsolo, tarmed) = {
            let t = &app.project().tracks[ti];
            (
                t.id,
                t.name.clone(),
                if t.is_audio() {
                    if t.input == core::AudioInputSource::Loopback {
                        "音频 · 系统内录".to_owned()
                    } else {
                        "音频 · 麦克风".to_owned()
                    }
                } else {
                    data::instrument_label(&t.instrument)
                },
                // 音源名前面那个图标：音频轨按输入源区分（麦克风/内录），
                // 其余按音色名猜乐器类别。
                if t.is_audio() {
                    if t.input == core::AudioInputSource::Loopback {
                        InstrumentKind::Audio
                    } else {
                        InstrumentKind::Vocal
                    }
                } else {
                    InstrumentKind::of_instrument(&t.instrument)
                },
                data::color32(t.color),
                data::volume_percent(t.volume),
                t.clips.clone(),
                t.muted,
                t.solo,
                t.armed,
            )
        };
        let audible = !tmuted && (!any_solo || tsolo);
        let tcolor = if audible { tcolor } else { alpha(tcolor, 0.30) };
        for (ci, clip) in tclips.iter().enumerate() {
            let x = lane_left + data::tick_to_bars(app.project(), clip.start) * bar - scroll;
            let w =
                (data::tick_span_to_bars(app.project(), clip.start, clip.length) * bar).max(1.0);
            if x + w < lane_left || x > lane_right {
                continue;
            }
            let r = Rect::from_min_max(
                pos2(x, row.top() + 4.0),
                pos2(x + w, row.top() + 4.0 + (TRACK_H - 9.0)),
            );
            // 片段横向滚出可视区时，交互矩形也要裁到轨道区，
            // 不能让它压到左侧表头或表头右侧的滚动条。
            let r_hit = r.intersect(track_area);
            if r_hit.width() <= 0.0 || r_hit.height() <= 0.0 {
                continue;
            }
            // 测试台要知道片段画在哪：布局公式只有这一份，别在测试里抄第二份。
            #[cfg(test)]
            crate::probe::record_clip(
                motiflow_core::project::ClipRef {
                    track: tid,
                    clip: clip.id,
                },
                r_hit,
            );
            let recording_clip = app.is_recording_clip(ti, ci);
            let clip_ref = motiflow_core::project::ClipRef {
                track: tid,
                clip: clip.id,
            };
            // 框选：矩形和整块片段相交就选中（不要求完全包住，和卷帘一致）。
            if !recording_clip
                && let Some((a, b)) = app.view.clip_marquee
                && Rect::from_two_pos(a, b).intersects(r)
            {
                app.view.clip_selection.insert(clip_ref);
            }
            let clip_color = if recording_clip { REC } else { tcolor };
            // 被挡住：描边变红加粗。片段停在最后合法位置，不画幻影——
            // 幻影会让人以为「松手就能放那儿」。
            let conflict = app
                .view
                .clip_drag
                .as_ref()
                .is_some_and(|drag| drag.id == clip.id && drag.conflict);
            // 交互 ID 用**片段 ID**，不用 `(行, 列)`：跨轨拖动会把片段挪进另一个
            // `Vec`，下标一变，egui 就认不出「这只还是刚才拖的那只手」，拖动当场断掉。
            let resp = ui.interact(
                r_hit,
                ui.scope_id().with(("clip", clip.id.0)),
                Sense::click_and_drag(),
            );
            if resp.hovered() && !recording_clip {
                let near_edge = resp
                    .hover_pos()
                    .is_some_and(|pos| edge_grab(r, pos.x).is_some());
                ui.ctx().set_cursor_icon(if near_edge {
                    CursorIcon::ResizeHorizontal
                } else {
                    CursorIcon::Grab
                });
            }
            if !recording_clip && resp.clicked() {
                // 点中片段就把「空白处上一次单击」作废：不然点片段再点空白会被当成双击。
                app.view.lane_click = None;
                let (command, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
                app.set_selected_track(ti);
                if command {
                    // Ctrl+点击：加/减选。
                    app.toggle_clip_selection(ti, ci);
                } else if shift {
                    app.add_clip_selection(ti, ci);
                } else {
                    if app.editor_index() != (ti, ci) {
                        app.view.editor_scroll_x = 0.0;
                        app.view.editor_pitch_offset = 0.0;
                    }
                    app.set_editor_clip(ti, ci);
                }
                // 音频片段只让卷帘显示占位，**不关卷帘**：`editor_open` 是用户意图，
                // 在这里写 false，选回 MIDI 片段时再也回不来（实机 bug）。
                app.clear_note_selection();
                app.view.note_draw = None;
                let count = app.selected_clip_refs().len();
                app.view.status_hint = if count > 1 {
                    format!("已选中 {count} 个片段 · Delete 删除，Shift+拖空白框选")
                } else if clip.audio.is_some() {
                    format!(
                        "选中音频片段：{} · 播放头置于片段内按 R 补录，拖两端裁剪，Ctrl+E 拆分",
                        clip.name
                    )
                } else {
                    format!(
                        "选中片段：{} · {} · 双击打开，Delete 删除，Ctrl+C/V 复制粘贴",
                        tname, tinstr
                    )
                };
                ui.ctx().request_repaint();
            }
            if !recording_clip && resp.double_clicked() {
                app.view.lane_click = None;
                app.set_selected_track(ti);
                if clip.audio.is_none() {
                    if app.editor_index() != (ti, ci) {
                        app.view.editor_scroll_x = 0.0;
                        app.view.editor_pitch_offset = 0.0;
                    }
                    app.set_editor_clip(ti, ci);
                    app.view.editor_open = true;
                    app.view.note_draw = None;
                    app.view.status_hint = format!("打开片段编辑器：{} · {}", tname, tinstr);
                } else {
                    app.view.status_hint = format!(
                        "音频片段「{}」· 拖两端裁剪，拖中间移动，Ctrl+E 拆分",
                        clip.name
                    );
                }
                ui.ctx().request_repaint();
            }
            // 右键只负责选中并弹出菜单，不直接删除。
            if !recording_clip && resp.secondary_clicked() {
                app.set_selected_track(ti);
                if app.clip_is_selected(clip_ref) {
                    // 点在已选中的一块上：保留整组，菜单里的删除作用于全部选中。
                    app.set_editor_primary(ti, ci);
                } else {
                    if app.editor_index() != (ti, ci) {
                        app.view.editor_scroll_x = 0.0;
                        app.view.editor_pitch_offset = 0.0;
                    }
                    app.set_editor_clip(ti, ci);
                }
                app.clear_note_selection();
                app.view.note_draw = None;
                ui.ctx().request_repaint();
            }
            if !recording_clip {
                let selected_count = app.selected_clip_refs().len();
                menu::context(&resp, menu::WIDTH, |ui| {
                    if menu::item(ui, "拆分片段", "Ctrl+E", true).clicked() {
                        split_clip = true;
                        ui.close();
                    }
                    let delete_label = if selected_count > 1 {
                        format!("删除选中的 {selected_count} 个片段")
                    } else {
                        "删除片段".to_owned()
                    };
                    if menu::item(ui, &delete_label, "Delete", true).clicked() {
                        if selected_count > 1 {
                            delete_selection = true;
                        } else {
                            delete_clip = Some((ti, ci));
                        }
                        ui.close();
                    }
                });
            }
            if !recording_clip
                && resp.drag_started_by(egui::PointerButton::Primary)
                && let Some(ptr) = resp.interact_pointer_pos()
            {
                // 判定抓没抓住边，用**按下的位置**：`interact_pointer_pos()` 是
                // 拖起来那一帧的当前位置，已经跨过拖动阈值了。拿它判边，
                // 从右端往左拉这一下刚好跑出判定带，于是变成整条拖动。
                let press = ui
                    .input(|i| i.pointer.press_origin())
                    .filter(|pos| r.contains(*pos))
                    .unwrap_or(ptr);
                let mode = edge_grab(r, press.x).unwrap_or(super::NoteDragMode::Move);
                super::trace::trace(format!(
                    "clip drag: start 片段 {} 在轨 {}，模式 {mode:?}",
                    clip.id.0, tid.0
                ));
                // 拖动开始：只拍一份快照，松手时才决定要不要记一层。
                app.begin_gesture(super::GestureKind::Structure);
                app.set_editor_clip(ti, ci);
                app.set_selected_track(ti);
                app.view.note_draw = None;
                app.view.clip_drag = Some(super::ClipDrag {
                    id: clip.id,
                    track: tid,
                    origin: tid,
                    mode,
                    start_pointer: ptr,
                    // 精确 tick：拆出来的半小节块拖完还得是半小节。
                    start_tick: clip.start,
                    len_tick: clip.length,
                    changed: false,
                    conflict: false,
                });
            }
            if !recording_clip
                && resp.dragged_by(egui::PointerButton::Primary)
                && pending_clip_drag.is_none()
                && let Some(drag) = app.view.clip_drag.clone()
                && drag.id == clip.id
                && let Some(ptr) = resp.interact_pointer_pos()
            {
                // 只记下来，等所有轨道都画完再落——原因见 `pending_clip_drag`。
                pending_clip_drag = Some((drag, ptr));
            }
            if !recording_clip
                && resp.drag_stopped_by(egui::PointerButton::Primary)
                && let Some(drag) = app.view.clip_drag.take()
            {
                // 松手提交：真挪动了才记一层；原地抖两下不占历史。
                // 结构类手势在 `commit_gesture` 里已经排好帧末重建，这里不用再管音频。
                app.commit_gesture();
                if drag.changed && drag.track != drag.origin {
                    let name = app
                        .project()
                        .track(drag.track)
                        .map(|track| track.name.clone())
                        .unwrap_or_default();
                    super::trace::trace(format!(
                        "clip drag: 片段 {} 从轨 {} 跨到轨 {}（{name}）",
                        drag.id.0, drag.origin.0, drag.track.0
                    ));
                    app.view.status_hint = format!("片段已移到「{name}」（Ctrl+Z 可撤销）");
                }
            }

            vgrad(
                &lane_p,
                r,
                if recording_clip {
                    alpha(REC, 0.16)
                } else {
                    rgba(0xffffff, 0.07)
                },
                rgba(0xffffff, 0.012),
            );
            lane_p.rect_stroke(
                r,
                CornerRadius::same(4),
                Stroke::new(
                    if conflict { 2.0 } else { 1.0 },
                    if conflict { REC } else { clip_color },
                ),
                egui::StrokeKind::Inside,
            );
            // 选中态：白描边。多选时每一块都画，眼睛能数出「Drag 这几块是一组」。
            if !recording_clip && app.clip_is_selected(clip_ref) {
                lane_p.rect_stroke(
                    r.expand(1.0),
                    CornerRadius::same(4),
                    Stroke::new(1.5, Color32::WHITE),
                    egui::StrokeKind::Outside,
                );
            }
            lane_p.rect_filled(
                Rect::from_min_max(pos2(r.left(), r.top()), pos2(r.left() + 3.0, r.bottom())),
                CornerRadius {
                    nw: 2,
                    ne: 0,
                    sw: 2,
                    se: 0,
                },
                clip_color,
            );
            let clip_label = if recording_clip {
                "● REC"
            } else if clip.audio.is_some() {
                clip.name.as_str()
            } else {
                &tname
            };
            text_elided(
                &lane_p,
                pos2(r.left() + 5.0, r.top() + 4.0),
                Align2::LEFT_CENTER,
                clip_label,
                fsb(8.0),
                clip_color,
                0.0,
                r.width() - 10.0,
            );

            let inner = Rect::from_min_max(
                pos2(r.left() + 4.0, r.top() + 10.0),
                pos2(r.right() - 4.0, r.bottom() - 3.0),
            );
            if r.width() > 0.0 && inner.height() > 0.0 {
                if let Some(audio) = &clip.audio {
                    paint_audio_waveform(
                        app,
                        &lane_p,
                        inner,
                        audio,
                        clip_color,
                        app.waveform_zoom(tid),
                    );
                } else {
                    // 音符按**时间轴自己的比例**定位（和片段框同一个 `bar`），
                    // 不按片段长度缩放。按长度缩放时，两侧各 4px 内边距会被摊进比例里，
                    // 片段一改长，音符就跟着轻微伸缩、和网格对不上（实机反馈）。
                    //
                    // 同时只画在片段框里：越出片段末尾的音符不发声（P2 的裁剪），
                    // 也就不该飘到框外面去。完整内容在卷帘里看（越界那批 40% 淡显）。
                    let notes_p = lane_p.with_clip_rect(r.intersect(track_area));
                    for n in &clip.notes {
                        if n.at >= clip.length {
                            continue;
                        }
                        let (note_x, nw) = mini_note_px(app.project(), clip.start, n, bar);
                        let nx = lane_left + note_x - scroll;
                        let ny = pitch_y(n.key as i32, inner);
                        if ny < inner.top() - 2.0 || ny > inner.bottom() + 2.0 {
                            continue;
                        }
                        notes_p.rect_filled(
                            Rect::from_min_size(pos2(nx, ny), Vec2::new(nw, 2.0)),
                            CornerRadius::same(1),
                            alpha(clip_color, 0.78),
                        );
                    }
                }
            }
            // 范围外：虚线边（整块压暗由轨道画完后的全局遮罩负责）。
            if clip.start + clip.length > project_length {
                lane_p.add(egui::Shape::dashed_line(
                    &[
                        r.left_top(),
                        r.right_top(),
                        r.right_bottom(),
                        r.left_bottom(),
                        r.left_top(),
                    ],
                    Stroke::new(1.0, alpha(TEXT_FAINT, 0.9)),
                    4.0,
                    3.0,
                ));
            }
        }

        // 正在录的音频：还没有片段，先用一条红色区域 + 实时峰值历史显示。
        if let Some(rec) = &app.state.audio_recording
            && rec.track == tid
        {
            let now_tick = app
                .state
                .audio
                .as_ref()
                .map(|audio| audio.engine.position())
                .unwrap_or(app.state.record_start);
            let x0 = lane_left + data::tick_to_bars(app.project(), rec.start_tick) * bar - scroll;
            let x1 = lane_left
                + data::tick_to_bars(app.project(), now_tick.max(rec.start_tick)) * bar
                - scroll;
            let r = Rect::from_min_max(
                pos2(x0.max(lane_left), row.top() + 4.0),
                pos2(x1.max(x0 + 1.0).min(lane_right), row.top() + TRACK_H - 5.0),
            );
            if r.width() > 0.0 {
                lane_p.rect_filled(r, CornerRadius::same(4), alpha(REC, 0.16));
                lane_p.rect_stroke(
                    r,
                    CornerRadius::same(4),
                    Stroke::new(1.0, REC),
                    egui::StrokeKind::Inside,
                );
                let center = r.center().y;
                let amp = (r.height() * 0.42).max(1.0);
                let n = rec.peaks.len().max(1);
                let columns = r.width().round().max(1.0) as usize;
                let waveform_zoom = app.waveform_zoom(rec.track);
                for column in 0..columns {
                    let index = (column * n / columns).min(n - 1);
                    let peak = (rec.peaks.get(index).copied().unwrap_or(0.0) * waveform_zoom)
                        .clamp(0.0, 1.0);
                    let x = r.left() + column as f32 + 0.5;
                    lane_p.line_segment(
                        [pos2(x, center - peak * amp), pos2(x, center + peak * amp)],
                        Stroke::new(1.0, alpha(REC, 0.85)),
                    );
                }
                text(
                    &lane_p,
                    pos2(r.left() + 5.0, r.top() + 4.0),
                    Align2::LEFT_CENTER,
                    "● 录音中",
                    fsb(8.0),
                    REC,
                    0.0,
                );
            }
        }

        // 轨道头
        let head = Rect::from_min_max(row.min, pos2(lane_left, row.bottom()));
        if app.view.track_heads.len() <= ti {
            app.view.track_heads.resize(ti + 1, Rect::NOTHING);
        }
        app.view.track_heads[ti] = head;
        let selected = app.is_selected_track(ti);
        // 整行一个控件：按位置分派——落在音量条上就是调音量，别处就是选中。
        // 用两个重叠的 `interact` 会依赖 egui 的命中顺序，不值得赌。
        let resp = ui.interact(
            head,
            ui.scope_id().with(("thead", ti)),
            Sense::click_and_drag(),
        );
        let bg = if selected {
            BG3
        } else if resp.hovered() {
            BG2
        } else {
            BG1
        };
        p.rect_filled(head, CornerRadius::ZERO, bg);
        border_right(&p, head, BORDER);
        p.rect_filled(
            Rect::from_min_max(
                pos2(head.left(), head.top()),
                pos2(head.left() + 3.0, head.bottom()),
            ),
            CornerRadius::ZERO,
            tcolor,
        );
        // 浏览器里拖音源过来：这一行就是落点，高亮它（松手在 tick 里处理）。
        //
        // **必须画在底色之后**：上面这一串 `rect_filled` 会重铺整块轨头，
        // 高亮要是先画就被盖掉了——实机上表现为「拖了没反应」，测试却查不出来。
        if app.view.browser_drag.is_some()
            && ui
                .input(|i| i.pointer.interact_pos())
                .is_some_and(|pos| head.contains(pos))
        {
            // 整块铺底色 + 2px 描边：只描一条 1px 的线，拖动时根本看不见。
            // 不在轨头上写字：那一块已经有轨道名/音色名/三个小按钮/推子/电平表，
            // 再压一行字只会糊成一团——「拖到轨道头松手」写在底部状态栏里。
            p.rect_filled(head, CornerRadius::ZERO, alpha(ACCENT, 0.16));
            p.rect_stroke(
                head,
                CornerRadius::ZERO,
                Stroke::new(2.0, ACCENT),
                egui::StrokeKind::Inside,
            );
        }
        // 右键：选中这条轨道并弹出菜单。重命名/删除都从菜单走，
        // 和片段一样，右键本身不做破坏性操作。
        if resp.secondary_clicked() {
            app.set_selected_track(ti);
            ui.ctx().request_repaint();
        }
        menu::context(&resp, menu::WIDTH, |ui| {
            if menu::item(ui, "重命名轨道", "F2", true).clicked() {
                rename_track = Some(ti);
                ui.close();
            }
            // 音频轨的输入源：两个选项直接平铺成勾选行。
            // 之前这里是 egui 的 ComboBox，在菜单里长出一块表单控件。
            if app.project().tracks[ti].is_audio() {
                let input = app.project().tracks[ti].input;
                menu::separator(ui);
                menu::heading(ui, "录音输入");
                let mut selected = input;
                let mic = menu::check(
                    ui,
                    "麦克风（系统默认输入）",
                    input == core::AudioInputSource::Mic,
                );
                if mic.clicked() {
                    selected = core::AudioInputSource::Mic;
                }
                let loopback = menu::check(
                    ui,
                    "系统内录（WASAPI loopback）",
                    input == core::AudioInputSource::Loopback,
                );
                if loopback.clicked() {
                    selected = core::AudioInputSource::Loopback;
                }
                if selected != input {
                    audio_input = Some((ti, selected));
                    ui.close();
                }
                menu::separator(ui);
            }
            if menu::item(ui, "删除轨道", "", true).clicked() {
                delete_track = Some(ti);
                ui.close();
            }
        });

        // 测试台要知道轨头画在哪（重排 / 推子都在这一块里）。
        #[cfg(test)]
        crate::probe::record_track_header(tid, head);
        // 推子命中与「按下位置」判定挪到这里：重排手势要先知道按在不在推子上
        // （推子上按下是调音量，不是搬轨道）。
        let vol_hit = fader_hit(head);
        // 测试台要按推子：命中带只有 12px 高，别在测试里抄一遍布局。
        #[cfg(test)]
        crate::probe::record_track_fader(tid, vol_hit);
        let pressed_on_fader = ui
            .input(|i| i.pointer.press_origin())
            .or_else(|| resp.interact_pointer_pos())
            .or_else(|| ui.input(|i| i.pointer.interact_pos()))
            .is_some_and(|ptr| vol_hit.contains(ptr))
            // 中键点一下会把 press_origin 一起清掉（egui 只要有任何键松手就清），
            // 这时候按「这个推子是不是当前手势的主人」认。
            || app.owns_gesture(resp.id);
        // 轨道重排：按住**名称行**纵向拖。拖动中只记目标行、画插入线，
        // 工程到松手才改——顺序一次落地，撤销就是一层。
        if resp.drag_started_by(egui::PointerButton::Primary) && !pressed_on_fader {
            let press = ui
                .input(|i| i.pointer.press_origin())
                .filter(|pos| head.contains(*pos))
                .unwrap_or_else(|| head.center());
            if press.y <= head.top() + TRACK_NAME_H {
                super::trace::trace(format!("track drag: start 轨 {} 行 {}", tid.0, ti + 1));
                app.view.track_drag = Some(super::TrackDrag {
                    id: tid,
                    from: ti,
                    target: ti,
                });
            }
        }
        if let Some(drag) = app.view.track_drag
            && resp.dragged_by(egui::PointerButton::Primary)
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            let row = drop_track_at(app, ptr.y, track_origin)
                .and_then(|id| app.project().track_index(id))
                .unwrap_or(drag.target);
            app.view.track_drag = Some(super::TrackDrag {
                target: row,
                ..drag
            });
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        }

        let name_y = head.top() + 14.0;
        text(
            &p,
            pos2(head.left() + 11.0, name_y),
            Align2::LEFT_CENTER,
            (ti + 1).to_string(),
            f(9.0),
            TEXT_FAINT,
            0.0,
        );
        text_elided(
            &p,
            pos2(head.left() + 25.0, name_y),
            Align2::LEFT_CENTER,
            &tname,
            f(11.0),
            TEXT,
            0.0,
            head.width() - 25.0 - 106.0,
        );
        // 音源名前面挂一个乐器 emoji：轨头最窄，图标只占 10px，也不放到
        // 上面那行轨道名里——那儿已经要挤 5 个按钮了。
        emoji_icon(
            &p,
            pos2(head.left() + 10.0, head.top() + 28.0),
            tkind.emoji(),
            9.5,
            alpha(TEXT_FAINT, if audible { 1.0 } else { 0.55 }),
        );
        text_elided(
            &p,
            pos2(head.left() + 17.0, head.top() + 28.0),
            Align2::LEFT_CENTER,
            &tinstr,
            f(8.5),
            TEXT_FAINT,
            0.0,
            head.width() - 27.0,
        );

        let s = Rect::from_min_size(
            pos2(head.right() - 10.0 - 14.0, name_y - 7.0),
            Vec2::splat(14.0),
        );
        let m = Rect::from_min_size(pos2(s.left() - 3.0 - 14.0, name_y - 7.0), Vec2::splat(14.0));
        let r = Rect::from_min_size(pos2(m.left() - 3.0 - 14.0, name_y - 7.0), Vec2::splat(14.0));
        let p_rect =
            Rect::from_min_size(pos2(r.left() - 3.0 - 14.0, name_y - 7.0), Vec2::splat(14.0));
        let a = Rect::from_min_size(
            pos2(p_rect.left() - 3.0 - 14.0, name_y - 7.0),
            Vec2::splat(14.0),
        );
        #[cfg(test)]
        {
            crate::probe::record_automation_button(
                tid.0,
                AutomationTarget::Volume.index() as u8,
                a,
            );
            crate::probe::record_automation_button(
                tid.0,
                AutomationTarget::Pan.index() as u8,
                p_rect,
            );
        }
        let vol_open = app
            .view
            .automation_open
            .contains(&(tid, AutomationTarget::Volume));
        let pan_open = app
            .view
            .automation_open
            .contains(&(tid, AutomationTarget::Pan));
        let vol_btn = widgets::mini(ui, a, ("auto_vol", ti), "A", vol_open, ACCENT)
            .on_hover_text("音量自动化（Read + 手工断点）");
        if vol_btn.clicked() {
            automation_toggle = Some((tid, AutomationTarget::Volume));
            app.set_selected_track(ti);
        }
        let pan_btn = widgets::mini(ui, p_rect, ("auto_pan", ti), "P", pan_open, PURPLE)
            .on_hover_text("声像自动化（Read + 手工断点）");
        if pan_btn.clicked() {
            automation_toggle = Some((tid, AutomationTarget::Pan));
            app.set_selected_track(ti);
        }
        let arm = widgets::mini(ui, r, ("r", ti), "R", tarmed, REC);
        if arm.clicked() {
            app.toggle_track_arm(ti);
            app.set_selected_track(ti);
            ui.ctx().request_repaint();
        }
        let mute = widgets::mini(ui, m, ("m", ti), "M", tmuted, RED);
        if mute.clicked() {
            app.toggle_track_mute(ti);
            ui.ctx().request_repaint();
        }
        let solo = widgets::mini(ui, s, ("s", ti), "S", tsolo, YELLOW);
        if solo.clicked() {
            app.toggle_track_solo(ti);
            ui.ctx().request_repaint();
        }

        let vol_bg = fader_rect(head);
        p.rect_filled(vol_bg, CornerRadius::same(2), BG0);
        let vol = Rect::from_min_max(
            vol_bg.min,
            pos2(
                vol_bg.left() + vol_bg.width() * tvol as f32 / 100.0,
                vol_bg.bottom(),
            ),
        );
        p.rect_filled(vol, CornerRadius::same(2), tcolor);

        // 电平表贴在轨道头最右侧，只读；颜色随峰值从轨道色走到黄/红。
        let meter = Rect::from_min_max(
            pos2(head.right() - 6.0, head.top() + 6.0),
            pos2(head.right() - 3.0, head.bottom() - 6.0),
        );
        widgets::level_meter_vertical(
            &p,
            meter,
            app.view.meters.track_level(ti),
            tcolor,
            app.view.meters.track_clipped(ti),
        );

        // 正在拖的轨道：原头盖一层暗色（「已经被拎起来了」），
        // 目标位置画一条 2px 插入线（往上拖画在头顶，往下拖画在脚底）。
        if let Some(drag) = app.view.track_drag {
            if drag.from == ti {
                p.rect_filled(head, CornerRadius::ZERO, rgba(0x000000, 0.35));
            }
            if drag.target == ti && drag.target != drag.from {
                let line_y = if drag.target > drag.from {
                    full_row.bottom() - 1.0
                } else {
                    row.top() + 1.0
                };
                p.line_segment(
                    [pos2(head.left(), line_y), pos2(lane_right, line_y)],
                    Stroke::new(2.0, ACCENT),
                );
            }
        }

        // 悬停看当前指针、操作看**按下位置**：拖动时指针离开这条 12px 窄带
        // 是常态，拿当前位置判定会让推子在拖动中途「松手」——手一歪就不再跟手，
        // 回到带内又跳一下。
        let hovering_fader = resp.hover_pos().is_some_and(|ptr| vol_hit.contains(ptr));
        if resp.hovered() {
            ui.ctx().set_cursor_icon(track_head_cursor(hovering_fader));
        }
        if pressed_on_fader && resp.double_clicked() {
            // 双击复位也是一次手势：begin+commit 同帧，只占一层。
            app.begin_gesture(super::GestureKind::Realtime);
            app.set_track_volume(ti, 1.0);
            app.commit_gesture();
        } else if pressed_on_fader
            && (super::still_dragging_by_primary(ui, app, &resp) || resp.clicked())
        {
            if resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked() {
                app.begin_gesture(super::GestureKind::Realtime);
                app.claim_gesture(resp.id);
            }
            // Esc 取消之后事务已经关了：指针再动也不许接着写。
            if app.in_gesture() {
                let ptr = resp
                    .interact_pointer_pos()
                    .or_else(|| ui.input(|i| i.pointer.interact_pos()))
                    .unwrap_or(vol_bg.center());
                let t = ((ptr.x - vol_bg.left()) / vol_bg.width().max(1.0)).clamp(0.0, 1.0);
                app.set_track_volume(ti, t);
            }
        } else if resp.clicked() {
            app.set_selected_track(ti);
            app.view.status_hint = format!("选中轨道：{} · {}", tname, tinstr);
            ui.ctx().request_repaint();
        }
        if resp.drag_stopped_by(egui::PointerButton::Primary) {
            // 推子松手提交（没开始过手势时是空操作）。
            app.commit_gesture();
        }
    }

    // 轨道下方的混音自动化车道。单独一轮画：轨道循环本身不写工程，
    // 自动化的一次性编辑先收集，等整块编排区画完再落。
    for (ti, row_top) in track_tops.iter().copied().enumerate() {
        let Some(track) = app.project().tracks.get(ti) else {
            continue;
        };
        let tid = track.id;
        let extra = automation::track_extra_h(app, tid);
        if row_top + TRACK_H + extra <= track_area.top() || row_top >= track_area.bottom() {
            continue;
        }
        let mut auto_top = row_top + TRACK_H;
        for target in AutomationTarget::ALL {
            if !app.view.automation_open.contains(&(tid, target)) {
                continue;
            }
            let auto_row = Rect::from_min_size(
                pos2(rect.left(), auto_top),
                Vec2::new(rect.width(), automation::AUTO_H),
            );
            automation::row(
                app,
                ui,
                &p,
                tid,
                target,
                auto_row,
                lane_left,
                lane_right,
                bar,
                scroll,
                first_visible_bar,
                last_visible_bar,
                &mut automation_edits,
            );
            auto_top += automation::AUTO_H;
        }
    }
    let mut automation_changed = false;
    for edit in automation_edits {
        automation_changed |= automation::apply_pending(app, edit);
    }
    if automation_changed {
        ui.ctx().request_repaint();
    }

    // 拖自动化断点：所有轨道画完后再写，避免轨道顺序/行高在这一帧中途变化。
    automation::continue_drag(app, ui, bar, scroll, lane_left);
    if let Some((track, target)) = automation_toggle {
        app.toggle_track_automation(track, target);
        ui.ctx().request_repaint();
    }

    // 框选矩形：最后画，盖在所有片段上。
    if let Some((a, b)) = app.view.clip_marquee {
        let rect = Rect::from_two_pos(a, b);
        lane_p.rect_filled(rect, CornerRadius::ZERO, alpha(ACCENT, 0.10));
        lane_p.rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(1.0, ACCENT),
            egui::StrokeKind::Inside,
        );
    }
    if finish_marquee {
        app.view.clip_marquee = None;
        app.view.clip_marquee_base.clear();
        // 数**框选真正碰到的**片段；这里不能用 `selected_clip_refs()`：
        // 它会把「一块都没框到」回退成当前编辑片段，报成 1 块。
        let hits: Vec<_> = app
            .view
            .clip_selection
            .iter()
            .copied()
            .filter(|at| app.project().clip(*at).is_some())
            .collect();
        let count = hits.len();
        if let Some(at) = hits.first().copied()
            && let Some((ti, ci)) = app.project().clip_index(at)
        {
            app.set_selected_track(ti);
            app.set_editor_primary(ti, ci);
        }
        app.view.status_hint = if count == 0 {
            "框选：没有碰到片段".to_owned()
        } else {
            format!("框选：{count} 个片段（Ctrl+点击加减选，Delete 删除）")
        };
        ui.ctx().request_repaint();
    }

    // 拖着片段这一帧的落位：整段轨道都画完之后才写工程（原因见 `pending_clip_drag`）。
    if let Some((drag, ptr)) = pending_clip_drag {
        // 位移按 tick 算、吸到吸附网格上：和画音符/拆分用的是同一把尺子。
        // 片段的起点和长度都从手势快照重算，不从当前值累加。
        let grid = app.edit_snap_grid();
        let delta_bars = (ptr.x - drag.start_pointer.x) / bar.max(1e-6);
        // 按被拖物的原位置反解目标，不用指针所在位置的 tick 差：跨变拍点时，
        // 后者会把「移动两小节」错误地变成当前拍号下的两倍 tick。
        let anchor = match drag.mode {
            super::NoteDragMode::Move | super::NoteDragMode::ResizeStart => drag.start_tick,
            super::NoteDragMode::ResizeEnd => drag.start_tick + drag.len_tick,
        };
        let anchor_bars = data::tick_to_bars(app.project(), anchor);
        let desired = data::bars_to_ticks(app.project(), anchor_bars + delta_bars);
        let delta = data::snap_tick(desired, grid) - anchor;
        // 目标轨按**指针所在行**现算，传下去的是 `TrackId`：行号是当帧的，
        // 拖动期间插入/删除轨道会让它指到别人身上。
        let target = drop_track_at(app, ptr.y, track_origin).unwrap_or(drag.track);
        let outcome =
            app.write_project(|project| apply_clip_drag(project, &drag, delta, target, grid));
        let mut moved_to = None;
        if let Some(outcome) = outcome
            && let Some(current) = &mut app.view.clip_drag
        {
            match outcome {
                DragOutcome::Applied {
                    start,
                    len,
                    rebase,
                    track,
                } => {
                    current.conflict = false;
                    if start != drag.start_tick || len != drag.len_tick || track != current.track {
                        current.changed = true;
                    }
                    // 边界反拖立即可动，不积累不可见位移。
                    if rebase {
                        current.start_pointer = ptr;
                        current.start_tick = start;
                        current.len_tick = len;
                    }
                    if track != current.track {
                        current.track = track;
                        moved_to = Some(core::ClipRef {
                            track,
                            clip: drag.id,
                        });
                    }
                }
                // 挡住：不写、不 rebase（否则一点一点挪就穿过去了）。
                DragOutcome::Blocked => current.conflict = true,
            }
            if current.conflict {
                ui.ctx().set_cursor_icon(CursorIcon::NotAllowed);
            }
        }
        if let Some(at) = moved_to {
            // 跨轨落地：编辑目标和选中轨跟着过去。不跟的话下一次
            // `repair_refs` 会判定编辑目标失效，回退成「同轨相邻那块」——
            // 用户刚拖过去，卷帘里却换了片段。
            app.retarget_after_clip_move(at);
        }
    }

    // ---- 添加轨道 ----
    // 轨道重排松手落位：松在哪儿都算（拖出轨道区也一样，此时拖拽状态还在）。
    if let Some(drag) = app.view.track_drag
        && !ui.input(|i| i.pointer.primary_down())
    {
        app.view.track_drag = None;
        if let Some(to) = track_drop_target(app.project(), drag) {
            super::trace::trace(format!(
                "track drag: 「{}」第 {} 行 → 第 {} 行",
                drag.id.0,
                drag.from + 1,
                to + 1
            ));
            app.move_track(drag.from, to);
        }
        ui.ctx().request_repaint();
    }
    let add = Rect::from_min_size(
        pos2(rect.left(), add_y),
        Vec2::new(rect.width(), ADD_TRACK_H),
    );
    border_bottom(&p, add, BORDER);
    let head = Rect::from_min_max(add.min, pos2(lane_left, add.bottom()));
    p.rect_filled(head, CornerRadius::ZERO, BG1);
    border_right(&p, head, BORDER);
    // 一个按钮只能加 MIDI 轨时，音频轨藏在顶栏菜单里，用户根本找不到。
    // 这里拆成两个明确入口；顶栏菜单同步改成「添加 MIDI 轨」。
    let midi_head = Rect::from_min_max(head.min, pos2(head.center().x, head.bottom()));
    let audio_head = Rect::from_min_max(pos2(head.center().x, head.top()), head.max);
    p.line_segment(
        [
            pos2(head.center().x, head.top() + 5.0),
            pos2(head.center().x, head.bottom() - 5.0),
        ],
        Stroke::new(1.0, BORDER),
    );
    let add_midi = add_track_button(ui, &p, midi_head, "add_track", "MIDI 轨");
    let add_audio = add_track_button(ui, &p, audio_head, "add_audio_track", "音频轨");
    if add_midi || add_audio {
        if add_audio {
            app.add_audio_track();
        } else {
            app.add_track();
        }
        // 新轨在列表末尾；如果已经溢出，滚到底让它和添加按钮立即可见。
        app.view.scroll_y = (track_content_h + TRACK_H - track_area.height()).max(0.0);
        // 轨道行是在这行代码之前画的：不主动要一帧，新轨要等到下次鼠标动才出现
        // （实机手感就是「点了没反应」）。
        ui.ctx().request_repaint();
    }
    lane_p.rect_filled(
        Rect::from_min_max(pos2(lane_left, add.top()), pos2(lane_right, add.bottom())),
        CornerRadius::ZERO,
        BG2,
    );

    // ---- 工程结尾之外（P1 非破坏语义）：压暗 + 一条虚线边界
    //
    // 缩小长度不搬数据，所以越界内容仍然画在这里；不压暗的话，P1 会亲手制造
    // 「看得到但不响」，正是 P2 要消灭的那类错觉。
    if project_end_x < lane_right {
        let shade = Rect::from_min_max(
            pos2(project_end_x.max(lane_left), rect.top() + RULER_H),
            pos2(lane_right, track_bottom),
        );
        if shade.width() > 0.0 && shade.height() > 0.0 {
            lane_p.rect_filled(shade, CornerRadius::ZERO, rgba(0x000000, 0.42));
        }
    }
    if project_end_x >= lane_left && project_end_x <= lane_right {
        lane_p.add(egui::Shape::dashed_line(
            &[
                pos2(project_end_x, rect.top() + RULER_H),
                pos2(project_end_x, track_bottom),
            ],
            Stroke::new(1.0, alpha(ACCENT, 0.7)),
            5.0,
            4.0,
        ));
    }

    // ---- 播放头 ----
    let grid_bottom = add.bottom().clamp(track_area.top(), track_area.bottom());
    let px = lane_left + app.state.playhead * bar - scroll;
    if px >= lane_left - 1.0 && px <= lane_right {
        let glow_rect = Rect::from_min_max(pos2(px - 1.5, rect.top()), pos2(px + 1.5, grid_bottom));
        glow(
            &full_lane_p,
            glow_rect,
            CornerRadius::ZERO,
            alpha(ACCENT, 0.45),
            5.0,
        );
        full_lane_p.line_segment(
            [pos2(px, rect.top()), pos2(px, grid_bottom)],
            Stroke::new(1.5, ACCENT),
        );
        full_lane_p.add(eframe::egui::Shape::convex_polygon(
            vec![
                pos2(px - 4.5, rect.top()),
                pos2(px + 4.5, rect.top()),
                pos2(px, rect.top() + 7.0),
            ],
            ACCENT,
            Stroke::NONE,
        ));
    }

    // ---- 纵向滚动条：轨道溢出时出现，拖动它才滚动轨道 ----
    ui.set_clip_rect(prev_clip);
    if max_scroll_y > 0.0 {
        let bar_rect = Rect::from_min_max(
            pos2(rect.right() - SCROLLBAR_W, track_area.top()),
            pos2(rect.right(), track_area.bottom()),
        );
        let resp = ui.interact(
            bar_rect,
            ui.scope_id().with("arrange_vscroll"),
            Sense::click_and_drag(),
        );
        let vh = track_area.height();
        let thumb_h = (vh * (vh / track_content_h).min(1.0))
            .max(MIN_THUMB)
            .min(vh);
        let travel = (vh - thumb_h).max(1.0);
        if resp.dragged_by(egui::PointerButton::Primary) {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let dy = ui.input(|i| i.pointer.delta().y);
            app.view.scroll_y =
                (app.view.scroll_y + dy * max_scroll_y / travel).clamp(0.0, max_scroll_y);
            ui.ctx().request_repaint();
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if resp.clicked()
            && !resp.dragged_by(egui::PointerButton::Primary)
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            let t = ((ptr.y - track_area.top() - thumb_h / 2.0) / travel).clamp(0.0, 1.0);
            app.view.scroll_y = t * max_scroll_y;
            ui.ctx().request_repaint();
        }
        let ty = track_area.top() + (app.view.scroll_y / max_scroll_y) * travel;
        let thumb = Rect::from_min_size(
            pos2(bar_rect.left() + 1.5, ty),
            Vec2::new(bar_rect.width() - 3.0, thumb_h),
        );
        full_p.rect_filled(bar_rect, CornerRadius::ZERO, BG1);
        let hot = resp.hovered() || resp.dragged_by(egui::PointerButton::Primary);
        full_p.rect_filled(
            thumb,
            CornerRadius::same(4),
            if hot { TEXT_DIM } else { BORDER_HI },
        );
    }

    // ---- 横向滚动条：时间轴的可视范围 ----
    if max_scroll > 0.0 {
        let lane_w = lane_right - lane_left;
        let bar_rect = Rect::from_min_max(
            pos2(lane_left, rect.bottom() - SCROLLBAR_H),
            pos2(lane_right, rect.bottom()),
        );
        let resp = ui.interact(
            bar_rect,
            ui.scope_id().with("arrange_hscroll"),
            Sense::click_and_drag(),
        );
        let thumb_w = (lane_w * (lane_w / content_w).min(1.0))
            .max(MIN_THUMB)
            .min(lane_w);
        let travel = (lane_w - thumb_w).max(1.0);
        if resp.dragged_by(egui::PointerButton::Primary) {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let dx = ui.input(|i| i.pointer.delta().x);
            app.view.scroll_x =
                (app.view.scroll_x + dx * max_scroll / travel).clamp(0.0, max_scroll);
            ui.ctx().request_repaint();
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if resp.clicked()
            && !resp.dragged_by(egui::PointerButton::Primary)
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            let t = ((ptr.x - lane_left - thumb_w / 2.0) / travel).clamp(0.0, 1.0);
            app.view.scroll_x = t * max_scroll;
            ui.ctx().request_repaint();
        }
        let tx = lane_left + (app.view.scroll_x / max_scroll) * travel;
        let thumb = Rect::from_min_size(
            pos2(tx, bar_rect.top() + 1.5),
            Vec2::new(thumb_w, bar_rect.height() - 3.0),
        );
        full_p.rect_filled(bar_rect, CornerRadius::ZERO, BG1);
        let hot = resp.hovered() || resp.dragged_by(egui::PointerButton::Primary);
        full_p.rect_filled(
            thumb,
            CornerRadius::same(4),
            if hot { TEXT_DIM } else { BORDER_HI },
        );
    }

    if !ui.input(|i| i.pointer.primary_down()) && app.view.clip_drag.take().is_some() {
        // 控件被拖出视口/删掉，`drag_stopped` 分支不会执行。这里只收拾 UI 状态，
        // 事务由帧末兜底统一提交（`settle_open_transaction`），重建也在那里排队。
        ui.ctx().request_repaint();
    }
    // ---- 段落/和弦的指针交互 ----
    //
    // 这里刻意不用 `Response::clicked()` / `context_menu()`：
    // 段落块和和弦块都是可拖动控件，按下瞬间就进入拖动候选，指针抖一两个
    // 像素 click 就不算数——实机「双击改名没反应」的根子在这里；
    // 右键菜单同理（实机「右键添加和弦无效」）。直接看指针状态最可靠。
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let now = ui.input(|i| i.time);
    let scroll_x = app.view.scroll_x;
    let bar_w = bar.max(1.0);
    let in_lane = |pos: egui::Pos2| pos.x >= lane_left && pos.x <= lane_right;
    let bar_at = |pos: egui::Pos2| ((pos.x - lane_left + scroll_x) / bar_w).floor().max(0.0) as i64;
    // Studio One 的 Arranger Track：在段落行上拖出范围来定义 section。
    // 空白处直接拖；已有 section 上按住 Ctrl 临时切到 Paint，用新范围覆盖/拆分它。
    // 只有按下落在已有块上且没有按 Ctrl 时，才交给块的拖动逻辑。
    let paint = ui.input(|i| i.modifiers.ctrl);
    if ui.input(|i| i.pointer.primary_pressed())
        && let Some(pos) = pointer
        && in_lane(pos)
        && section_row.contains(pos)
    {
        let on_section = app.view.section_rects.iter().any(|rect| rect.contains(pos));
        if !on_section || paint {
            let bar = bar_at(pos);
            app.view.section_draw = Some(super::SectionDraw {
                start_bar: bar,
                current_bar: bar,
            });
            app.view.marker_press = None;
            app.view.marker_drag = None;
            ui.ctx().request_repaint();
        }
    }
    if let Some(draw) = &mut app.view.section_draw {
        if let Some(pos) = pointer
            && in_lane(pos)
        {
            draw.current_bar = bar_at(pos);
        }
        if ui.input(|i| i.pointer.primary_down()) {
            ui.ctx().request_repaint();
        }
        if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary))
            && let Some(draw) = app.view.section_draw.take()
        {
            let (first, last) = if draw.start_bar <= draw.current_bar {
                (draw.start_bar, draw.current_bar)
            } else {
                (draw.current_bar, draw.start_bar)
            };
            add_section_range = Some((first, last - first + 1));
            ui.ctx().request_repaint();
        }
    }
    // 按下：只记录命中了哪一块，**不做任何事**。动作一律等松开——
    // 否则改名的输入框会在「按下」这一帧被造出来，随后同一帧的
    // 「点外面就提交 / 失焦就提交」立刻把它关掉（实机：框闪一下就没了）。
    if app.view.section_draw.is_none()
        && ui.input(|i| i.pointer.primary_pressed())
        && let Some(pos) = pointer
    {
        app.view.marker_press = hit_marker(
            &app.view.section_rects,
            &app.view.chord_rects,
            &app.view.track_heads,
            pos,
        )
        .map(|marker| (marker, pos));
    }
    // 松开：位移够小才算一次点击；两下点击落在同一块上、间隔在窗口内才算双击。
    if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary))
        && let Some((marker, down_at)) = app.view.marker_press.take()
        && let Some(up_at) = pointer
        && (up_at - down_at).length() <= 6.0
        && super::note_marker_click(app, marker, now)
    {
        super::trace::trace(format!("marker: 双击 {marker:?} → 编辑"));
        match marker {
            super::Marker::Section(index) => rename_section = Some(index),
            super::Marker::Chord(index) => edit_chord = Some(index),
            super::Marker::Track(index) => rename_track = Some(index),
        }
    }
    // 右键：和弦行空白处新建和弦；段落由上面的 Paint 拖动创建。
    if ui.input(|i| i.pointer.secondary_clicked())
        && let Some(pos) = pointer
        && in_lane(pos)
    {
        let on_chord = app.view.chord_rects.iter().any(|rect| rect.contains(pos));
        if chord_row.contains(pos) && !on_chord {
            add_chord_at = Some(bar_at(pos));
        }
    }

    // 段落/和弦的编辑动作统一在画完这一行之后执行：循环里还借着工程数据。
    if let Some(index) = rename_section {
        app.begin_section_rename(index);
        ui.ctx().request_repaint();
    }
    if let Some(index) = delete_section
        && app.delete_section_at(index).is_some()
    {
        ui.ctx().request_repaint();
    }
    if let Some(index) = edit_chord {
        app.begin_chord_edit(index);
        ui.ctx().request_repaint();
    }
    if let Some(index) = delete_chord
        && app.delete_chord_at(index).is_some()
    {
        ui.ctx().request_repaint();
    }
    if let Some((start_bar, length_bars)) = add_section_range {
        let max_bar =
            (data::tick_to_bars(app.project(), app.project().length).ceil() as i64 - 1).max(0);
        let start_bar = start_bar.clamp(0, max_bar);
        let end_bar = (start_bar + length_bars.max(1)).clamp(start_bar + 1, max_bar + 1);
        let Some(at) = app.project().meter.bar_start(start_bar) else {
            app.view.status_hint = "新建段落：小节位置无效".to_owned();
            return;
        };
        let end = if end_bar > max_bar {
            app.project().length
        } else {
            app.project()
                .meter
                .bar_start(end_bar)
                .unwrap_or(app.project().length)
        };
        let length = Tick((end.0 - at.0).max(1));
        let name = format!("段落 {}", app.project().sections.len() + 1);
        match app.paint_section_at(at, length, &name) {
            Some(index) => {
                super::trace::trace(format!(
                    "section: 拖动新建于第 {}–{} 小节",
                    start_bar + 1,
                    end_bar
                ));
                let left = lane_left + start_bar as f32 * bar - app.view.scroll_x;
                let right = lane_left + end_bar as f32 * bar - app.view.scroll_x;
                let rect = Rect::from_min_max(
                    pos2(left, section_row.top() + 3.0),
                    pos2(right, section_row.bottom() - 3.0),
                );
                app.begin_section_rename_at(index, Some(rect));
                app.view.status_hint = if start_bar + 1 == end_bar {
                    format!("新建段落 → 第 {} 小节", start_bar + 1)
                } else {
                    format!("新建段落 → 第 {}–{} 小节", start_bar + 1, end_bar)
                };
            }
            None => app.view.status_hint = "新建段落失败：范围不能用".to_owned(),
        }
        ui.ctx().request_repaint();
    }
    if let Some(bar_index) = add_chord_at {
        let Some(at) = app.project().meter.bar_start(bar_index) else {
            app.view.status_hint = "新建和弦：小节位置无效".to_owned();
            return;
        };
        let ticks_per_bar = app.project().meter.ticks_per_bar_at(at);
        let overlaps =
            app.project().chords.iter().any(|chord| {
                at.0 < chord.at.0 + chord.length.0 && chord.at.0 < at.0 + ticks_per_bar
            });
        if at.0 < 0 || at.0 + ticks_per_bar > app.project().length.0 {
            app.view.status_hint = "新建和弦：这一小节放不下（工程末尾）".to_owned();
        } else if overlaps {
            app.view.status_hint = format!("第 {} 小节已经有和弦了", bar_index + 1);
        } else {
            // 先放一个占位符号：空字符串的块在编排区上完全看不见，
            // 用户会以为「点了没反应」。输入框打开时原文是全选的，直接打就替换掉了。
            match app.add_chord_at(at, Tick(ticks_per_bar), "?") {
                Some(index) => {
                    super::trace::trace(format!("chord: 新建于第 {} 小节", bar_index + 1));
                    let left = lane_left + bar_index as f32 * bar - app.view.scroll_x;
                    let rect = Rect::from_min_max(
                        pos2(left, chord_row.top() + 3.0),
                        pos2(left + bar, chord_row.bottom() - 3.0),
                    );
                    app.begin_chord_edit_at(index, Some(rect));
                    app.view.status_hint =
                        format!("新建和弦 → 第 {} 小节（输入符号后 Enter）", bar_index + 1);
                }
                None => app.view.status_hint = "新建和弦失败：位置不能用".to_owned(),
            }
            ui.ctx().request_repaint();
        }
    }

    if let Some((ti, ci)) = delete_clip {
        app.delete_clip_at(ti, ci);
        // 片段已经画过了：删完要一帧才看得出变化。
        ui.ctx().request_repaint();
    }
    if delete_selection {
        app.delete_selected_clips();
        ui.ctx().request_repaint();
    }
    if split_clip {
        // 右键菜单先把这一块选成了编辑目标，所以拆的就是它。
        app.split_editor_clip();
        ui.ctx().request_repaint();
    }
    if let Some(ti) = rename_track {
        app.begin_track_rename(ti);
        ui.ctx().request_repaint();
    }
    if let Some((ti, input)) = audio_input {
        app.set_audio_input(ti, input);
        ui.ctx().request_repaint();
    }
    if let Some(ti) = delete_track {
        app.delete_track(ti);
        ui.ctx().request_repaint();
    }
    // 中键平移时指针常常压在某个控件上，控件自己的 Grab / ResizeHorizontal
    // 会盖掉 Grabbing（egui 里后写的人赢）。收尾再写一次，保证「正在平移」看得见。
    if middle_pan {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
}

// ---------------------------------------------------------------------------
// 钢琴卷帘
// ---------------------------------------------------------------------------

/// 卷帘里的音频片段占位：面板照旧在，只是没有音符可编。
///
/// 卷帘这么一大片地方只放两行字太浪费，所以中间铺一块**大波形**——它回答的正是
/// 「这是哪一段」，和编排区里那小块缩略图是同一份峰值、同一套取列算法
/// （就是下面那个 `paint_audio_waveform`），只是画得高。
///
/// 只画，不接任何交互——这里没有音符、没有车道可点，手势留给编排区的音频片段。
fn audio_placeholder(
    app: &App,
    p: &eframe::egui::Painter,
    body: Rect,
    audio: Option<&core::AudioClip>,
    color: Color32,
) {
    let center_x = body.center().x;
    text(
        p,
        pos2(center_x, body.top() + 16.0),
        Align2::CENTER_CENTER,
        "音频片段 · 卷帘里没有 MIDI 内容",
        f(12.0),
        TEXT_DIM,
        0.0,
    );
    text(
        p,
        pos2(center_x, body.bottom() - 14.0),
        Align2::CENTER_CENTER,
        "在编排区拖两端裁剪 · Ctrl+E 拆分 · 选中 MIDI 片段继续编音符",
        f(10.0),
        TEXT_FAINT,
        0.0,
    );
    // 波形带：左右留边，上下让出标题和提示。太窄太矮就只留字，
    // 不把波形挤成一排毛刺（那比不画更难认）。
    let band = Rect::from_min_max(
        pos2(body.left() + 24.0, body.top() + 34.0),
        pos2(body.right() - 24.0, body.bottom() - 30.0),
    );
    if band.width() < 40.0 || band.height() < 16.0 {
        return;
    }
    p.rect_filled(band, CornerRadius::same(4), BG1);
    p.rect_stroke(
        band,
        CornerRadius::same(4),
        Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let inner = band.shrink2(Vec2::new(8.0, 8.0));
    match audio {
        // 幅度按原始比例（`1.0`）：编排区那条「波形缩放」是给低矮缩略图看的，
        // 这里高度够，再套缩放只会让人以为素材电平和别处不一样。
        Some(audio) if !audio.is_empty() => paint_audio_waveform(app, p, inner, audio, color, 1.0),
        _ => {
            // 空白音频区域还没有素材：一条中线 + 一句说明，**不画假波形**。
            p.line_segment(
                [
                    pos2(inner.left(), inner.center().y),
                    pos2(inner.right(), inner.center().y),
                ],
                Stroke::new(0.5, alpha(color, 0.3)),
            );
            text(
                p,
                inner.center(),
                Align2::CENTER_CENTER,
                "空白音频区域 · 还没有声音",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
        }
    }
}

pub fn piano_roll(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let (editor_ti, editor_ci) = app.editor_index();
    let recording_clip = app.is_recording_clip(editor_ti, editor_ci);
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_top(&p, rect, BORDER_HI);

    // 顶部拖动条
    let grip = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 5.0));
    let resp = ui.interact(grip, ui.scope_id().with("ce_grip"), Sense::drag());
    if resp.hovered() || resp.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
    }
    if resp.dragged_by(egui::PointerButton::Primary) {
        let dy = ui.input(|i| i.pointer.delta().y);
        app.view.editor_h = (app.view.editor_h - dy).clamp(150.0, 620.0);
    }
    let grip_line = Rect::from_center_size(
        pos2(grip.center().x, grip.top() + 2.5),
        Vec2::new(36.0, 2.0),
    );
    p.rect_filled(
        grip_line,
        CornerRadius::same(1),
        if resp.hovered() || resp.dragged_by(egui::PointerButton::Primary) {
            ACCENT
        } else {
            BORDER_HI
        },
    );

    let head = Rect::from_min_size(
        pos2(rect.left(), rect.top() + 5.0),
        Vec2::new(rect.width(), 30.0),
    );
    p.rect_filled(head, CornerRadius::ZERO, BG1);
    border_bottom(&p, head, BORDER);

    let (
        track_name,
        track_color,
        clip_name,
        clip_units,
        clip_start_ticks,
        clip_ticks,
        clip_id,
        notes,
        clip_is_audio,
    ) = {
        let Some(track) = app.editor_track() else {
            return;
        };
        let Some(clip) = track.clips.get(app.editor_index().1) else {
            return;
        };
        (
            track.name.clone(),
            data::color32(track.color),
            clip.name.clone(),
            data::tick_span_to_bars(app.project(), clip.start, clip.length) * EDITOR_UNITS_PER_BAR,
            clip.start,
            clip.length,
            clip.id.0,
            clip.notes.clone(),
            clip.audio.is_some(),
        )
    };
    let note_count = notes.len();
    // 片段起点在**工程小节**里的位置：网格、标号、播放头都按绝对小节算，
    // 不能把片段起点当小节线。显示单位每小节固定 4 份，tick 由完整拍号表解释。
    let clip_start_bar = app.project().meter.bar_index_at(clip_start_ticks);
    let clip_start_units =
        data::tick_to_bars(app.project(), clip_start_ticks) * EDITOR_UNITS_PER_BAR;
    let phase_units = clip_start_units - clip_start_bar as f32 * EDITOR_UNITS_PER_BAR;

    p.rect_filled(
        Rect::from_min_size(
            pos2(head.left() + 10.0, head.center().y - 3.5),
            Vec2::splat(7.0),
        ),
        CornerRadius::same(2),
        track_color,
    );
    let title = if recording_clip {
        "● 录音中"
    } else {
        clip_name.as_str()
    };
    text(
        &p,
        pos2(head.left() + 25.0, head.center().y),
        Align2::LEFT_CENTER,
        title,
        fsb(10.5),
        if recording_clip { REC } else { TEXT },
        0.0,
    );
    let title_w = text_size(&p, title, fsb(10.5), 0.0).x;

    // 右侧：关闭 + 两个缩放
    let close = Rect::from_min_size(
        pos2(head.right() - 8.0 - 20.0, head.center().y - 10.0),
        Vec2::splat(20.0),
    );
    let resp = ui.interact(close, ui.scope_id().with("ce_close"), Sense::click());
    if resp.hovered() {
        p.rect_filled(close, CornerRadius::same(4), BG3);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    icons::draw(
        &p,
        icons::Icon::Close,
        Rect::from_center_size(close.center(), Vec2::splat(14.0)),
        if resp.hovered() { TEXT } else { TEXT_DIM },
    );
    if resp.clicked() {
        app.view.editor_open = false;
    }

    let group_w = 92.0;
    let yz_right = close.left() - 8.0;
    let yz_left = yz_right - group_w;
    let xz_right = yz_left - 8.0;
    let xz_left = xz_right - group_w;

    let meta_x = head.left() + 25.0 + title_w + 8.0;
    let velocity_right = xz_left - 12.0;
    let velocity_left = velocity_right - 116.0;
    // 不发声的音符：起点已经在片段末尾之后，或者在工程长度之外。
    // 数据都还在（拖长片段/工程就回来），但得说出来，不能静悄悄地哑掉。
    let project_length = app.project().length;
    let silent_notes = notes
        .iter()
        .filter(|note| note.at >= clip_ticks || clip_start_ticks + note.at >= project_length)
        .count();
    let silent_hint = if silent_notes > 0 {
        format!("（{silent_notes} 个在片段外，不发声）")
    } else {
        String::new()
    };
    // 小节范围：落在小节线上时显示整数，偏了就显示两位小数——
    // 不然「第 4-9 小节」这种整数会把半个格子的偏移藏起来。
    let start_bars = f64::from(data::tick_to_bars(app.project(), clip_start_ticks)) + 1.0;
    let end_bars = f64::from(data::tick_to_bars(
        app.project(),
        clip_start_ticks + clip_ticks,
    )) + 1.0;
    let bar_span = if phase_units.abs() < 1e-4 {
        format!("{start_bars:.0}-{end_bars:.0}")
    } else {
        format!("{start_bars:.2}-{end_bars:.2}")
    };
    let meta = if clip_is_audio {
        // 音频片段没有音符：报「0 个音符」只会让人以为素材丢了，改报时长。
        let tempo = &app.project().tempo;
        let seconds =
            tempo.tick_to_sec(clip_start_ticks + clip_ticks) - tempo.tick_to_sec(clip_start_ticks);
        format!("{track_name} · 第 {bar_span} 小节 · {seconds:.2} 秒 · 音频")
    } else {
        format!(
            "{} · 第 {bar_span} 小节 · {:.0} 拍 · {} 个音符{silent_hint}",
            track_name,
            data::ticks_to_beats(clip_ticks),
            note_count
        )
    };
    text_elided(
        &p,
        pos2(meta_x, head.center().y),
        Align2::LEFT_CENTER,
        &meta,
        f(9.5),
        TEXT_FAINT,
        0.0,
        (velocity_left - 8.0 - meta_x).max(20.0),
    );

    let selected_notes = app.selected_note_indices();
    if let Some(index) = selected_notes
        .first()
        .copied()
        .filter(|index| *index < notes.len())
    {
        text(
            &p,
            pos2(velocity_left, head.center().y),
            Align2::LEFT_CENTER,
            "力度",
            f(9.0),
            TEXT_FAINT,
            0.0,
        );
        let mut velocity = notes[index].velocity as f32;
        let slider = Rect::from_min_max(
            pos2(velocity_left + 25.0, head.center().y - 1.5),
            pos2(velocity_right - 28.0, head.center().y + 1.5),
        );
        let resp = widgets::slider(ui, slider, "ce_velocity", &mut velocity, 1.0, 127.0);
        let value = velocity.round().clamp(1.0, 127.0) as u8;
        if resp.response.drag_started_by(egui::PointerButton::Primary) || resp.response.clicked() {
            app.begin_gesture(super::GestureKind::Structure);
        }
        if value != notes[index].velocity {
            let _ = app.write_project(|project| {
                let Some(clip) = project
                    .tracks
                    .get_mut(editor_ti)
                    .and_then(|track| track.clips.get_mut(editor_ci))
                else {
                    return;
                };
                // 多选时一起改：选中一批音符调力度，是画鼓和改和弦时最常做的动作。
                for index in &selected_notes {
                    if let Some(note) = clip.notes.get_mut(*index) {
                        note.velocity = value;
                    }
                }
            });
        }
        if resp.released || (resp.response.clicked() && !resp.dragging) {
            // 拖力度也走手势：松手才决定记不记一层。重建由手势收尾统一排队
            // （`sync_after_gesture` → 帧末 flush），这里不再单独重建一次。
            app.commit_gesture();
        }
        text(
            &p,
            pos2(velocity_right, head.center().y),
            Align2::RIGHT_CENTER,
            value.to_string(),
            f(9.5),
            TEXT_DIM,
            0.0,
        );
    }

    let zoom_group = |ui: &mut Ui,
                      p: &eframe::egui::Painter,
                      left: f32,
                      id: &'static str,
                      icon: icons::Icon,
                      value: &mut f32,
                      min: f32,
                      max: f32| {
        let icon_r = Rect::from_center_size(pos2(left + 5.5, head.center().y), Vec2::splat(11.0));
        icons::draw(p, icon, icon_r, TEXT_FAINT);
        let s = Rect::from_min_max(
            pos2(left + 16.0, head.center().y - 1.5),
            pos2(left + 70.0, head.center().y + 1.5),
        );
        widgets::slider(ui, s, id, value, min, max);
        text(
            p,
            pos2(left + group_w, head.center().y),
            Align2::RIGHT_CENTER,
            format!("{:.0}", *value),
            f(9.5),
            TEXT_DIM,
            0.0,
        );
    };
    zoom_group(
        ui,
        &p,
        xz_left,
        "ce_zx",
        icons::Icon::ZoomH,
        &mut app.view.editor_zoom_x,
        MIN_EDITOR_ZOOM_X,
        MAX_EDITOR_ZOOM_X,
    );
    zoom_group(
        ui,
        &p,
        yz_left,
        "ce_zy",
        icons::Icon::ZoomV,
        &mut app.view.editor_zoom_y,
        MIN_EDITOR_ZOOM_Y,
        MAX_EDITOR_ZOOM_Y,
    );

    let body = Rect::from_min_max(pos2(rect.left(), head.bottom()), rect.right_bottom());
    p.rect_filled(body, CornerRadius::ZERO, BG2);
    // 音频片段的编辑目标就是它自己，卷帘里却没有 MIDI 可编。**不能因此把面板收起来**：
    // `editor_open` 是用户意图（X 按钮 / 视图菜单），音频这边把它写成 false，
    // 选回 MIDI 片段时没有人再打开它——卷帘就永久消失了（实机 bug）。
    // 设计稿原本也是这个意思：「卷帘对音频片段只显示占位」。
    if clip_is_audio {
        // 音频数据现取：上面那个元组每帧都要拆，没必要为了占位把 `AudioClip`
        // （带一条 PathBuf）复制一份进去。
        let app = &*app;
        let audio = app.editor_clip().and_then(|clip| clip.audio.as_ref());
        audio_placeholder(app, &p, body, audio, track_color);
        return;
    }
    let keys_w = 42.0;
    // 卷帘自己的时间轴固定在顶部；下面的键列和网格同步横向滚动。
    let timeline = Rect::from_min_max(body.min, pos2(body.right(), body.top() + EDITOR_TIMELINE_H));
    // 表情车道固定在卷帘底部、键盘上方；网格让出它的高度。
    let lane_layout = super::lanes::layout(
        app,
        (body.height() - EDITOR_TIMELINE_H - 60.0).max(super::lanes::LANE_HEADER_H),
    );
    let lane_top = body.bottom() - lane_layout.total;
    let editor_body = Rect::from_min_max(
        pos2(body.left(), timeline.bottom()),
        pos2(body.right(), lane_top.max(timeline.bottom())),
    );
    let keys = Rect::from_min_max(
        editor_body.min,
        pos2(editor_body.left() + keys_w, editor_body.bottom()),
    );
    let grid = Rect::from_min_max(
        pos2(editor_body.left() + keys_w, editor_body.top()),
        editor_body.right_bottom(),
    );
    let timeline_grid =
        Rect::from_min_max(pos2(grid.left(), timeline.top()), timeline.right_bottom());
    if grid.width() <= 0.0 || grid.height() <= 0.0 {
        return;
    }
    // 测试台要「点卷帘空白」：坐标不抄第二份，画网格的这一帧顺手记下来。
    #[cfg(test)]
    crate::probe::record_editor_grid(grid);
    // 滚轮按「时间轴 / 键列 / 网格」三分区：测试也要这两条轴的矩形。
    #[cfg(test)]
    crate::probe::record_editor_axes(timeline, keys);

    let sem_h = app.view.editor_zoom_y;
    let rows = (grid.height() / sem_h).ceil() as i32;
    // 纵向基准跟着片段走：换片段（含刚打开）时按该片段的音域定一次，
    // 之后一直钉着。绝不能每帧按音符音域现算 —— 画/拖一个音符就改了音域，
    // 网格会在按着鼠标的当口自己上下滑，音符从指针底下跑掉。
    if let Some(anchor) = pitch_anchor_for_clip(app.view.editor_pitch_anchor_clip, clip_id, &notes)
    {
        app.view.editor_pitch_anchor = anchor;
        app.view.editor_pitch_anchor_clip = Some(clip_id);
        app.view.editor_pitch_offset = 0.0;
    }
    let auto_center = app.view.editor_pitch_anchor;
    // 可视边界对应的偏移范围；把 offset 本身钳进去，不能只钳 bottom_pitch，
    // 否则到顶后计数继续涨，回拖会先出现一段“看不见的偏移”。
    let (min_offset, max_offset) = pitch_offset_bounds(auto_center, rows);
    app.view.editor_pitch_offset = app.view.editor_pitch_offset.clamp(min_offset, max_offset);
    let center = auto_center + app.view.editor_pitch_offset.round() as i32;
    let bottom_pitch = center - rows / 2;
    let max_scroll_x = (clip_units * app.view.editor_zoom_x - grid.width()).max(0.0);
    app.view.editor_scroll_x = app.view.editor_scroll_x.clamp(0.0, max_scroll_x);
    // 滚轮按位置分三块，缩放一律要按住 Ctrl（或触控板捏合）：
    // - 顶部时间轴上：Ctrl = 横向缩放（锚在指针下）；不按 Ctrl = **横向滚动**；
    // - 左侧键列上：Ctrl = 纵向缩放（锚在指针那一行音高）；不按 Ctrl = 翻音域；
    // - 网格上：不按 Ctrl = 翻音域（同键列），Ctrl 不缩放。
    // Shift+滚轮在哪儿都是翻音域。
    // Ctrl+滚轮 / 捏合的量不进 `smooth_scroll_delta`、而是在 `zoom_delta()` 里
    // —— 见 `arrangement` 里的注释。
    let hover_pos = ui.input(|i| i.pointer.hover_pos());
    let over_editor = hover_pos.is_some_and(|pos| body.contains(pos));
    if over_editor && let Some(hover) = hover_pos {
        let (wheel, shift, pinch, ctrl) = ui.input(|i| {
            (
                i.smooth_scroll_delta,
                i.modifiers.shift,
                i.zoom_delta(),
                i.modifiers.command,
            )
        });
        let scroll = wheel_scroll(wheel, shift);
        let zooms = ctrl || (pinch - 1.0).abs() > 1e-4;
        let log_zoom = scroll * ZOOM_PER_POINT + pinch.max(0.01).ln();
        if timeline_grid.contains(hover) {
            if zooms {
                if log_zoom.abs() > 1e-4 {
                    zoom_editor_x(app, hover.x, grid.left(), log_zoom);
                    ui.ctx().request_repaint();
                }
            } else {
                // 时间轴 = 横轴：普通滚轮横向滚动。竖着转的滚轮也当横向用。
                let delta = wheel.x + wheel.y;
                if delta.abs() > 0.01 {
                    let next = (app.view.editor_scroll_x - delta).clamp(0.0, max_scroll_x);
                    if (next - app.view.editor_scroll_x).abs() > 0.01 {
                        app.view.editor_scroll_x = next;
                        ui.ctx().request_repaint();
                    }
                }
            }
        } else {
            let zoom_vertical = keys.contains(hover) && zooms;
            if zoom_vertical {
                if log_zoom.abs() > 1e-4 {
                    zoom_editor_y(app, hover.y, grid, auto_center, log_zoom);
                    ui.ctx().request_repaint();
                }
            } else {
                // 纵向 = 音域，方向和拖键列一致：滚轮往上 = 看更高的音。
                let next = (app.view.editor_pitch_offset + scroll / sem_h.max(1.0))
                    .clamp(min_offset, max_offset);
                if (next - app.view.editor_pitch_offset).abs() > 0.01 {
                    app.view.editor_pitch_offset = next;
                    ui.ctx().request_repaint();
                }
            }
        }
    }
    // 缩放改过 `editor_zoom_x`：滚动上限重算再夹。
    let max_scroll_x = (clip_units * app.view.editor_zoom_x - grid.width()).max(0.0);
    app.view.editor_scroll_x = app.view.editor_scroll_x.clamp(0.0, max_scroll_x);
    // 中键拖动 = 平移视口，横竖都拖（相当于同时拽住两条滚动条）。
    // 只在主工作区（网格）里生效：顶部时间轴和左侧键盘列上不抢手势。
    let middle_pan = hover_pos.is_some_and(|pos| grid.contains(pos))
        && ui.input(|i| i.pointer.button_down(egui::PointerButton::Middle));
    if middle_pan {
        // 中键拖动：横向平移时间轴、纵向翻音域（劲手同拖两条「滚动条」）。
        // 方向按「抓住画布」算：往右拖看到左边的内容，往下拖看到上边的音。
        let delta = ui.input(|i| i.pointer.delta());
        let next_x = (app.view.editor_scroll_x - delta.x).clamp(0.0, max_scroll_x);
        if (next_x - app.view.editor_scroll_x).abs() > 0.01 {
            app.view.editor_scroll_x = next_x;
        }
        let next_pitch =
            (app.view.editor_pitch_offset + delta.y / sem_h.max(1.0)).clamp(min_offset, max_offset);
        if (next_pitch - app.view.editor_pitch_offset).abs() > 0.01 {
            app.view.editor_pitch_offset = next_pitch;
        }
        ui.ctx().request_repaint();
    }
    let grid_p = p.with_clip_rect(grid);
    let keys_p = p.with_clip_rect(keys);
    let timeline_p = p.with_clip_rect(timeline);
    // 调性音阶：不为空时，键列给音阶内的键标一条 ACCENT，网格把音阶外的行压暗。
    // 调性只是「注释」-> 现在开始参与绘制，但仍然不参与调度/音频。
    let scale_key = core::Key::parse(&app.project().key);

    // 时间轴：小节刻度 + 片段范围。拖动它平移卷帘，单击定位播放头。
    timeline_p.rect_filled(timeline, CornerRadius::ZERO, BG1);
    let tl_corner = Rect::from_min_max(timeline.min, pos2(grid.left(), timeline.bottom()));
    timeline_p.rect_filled(tl_corner, CornerRadius::ZERO, BG1);
    border_right(&timeline_p, tl_corner, BORDER_HI);
    border_bottom(&timeline_p, timeline, BORDER);
    text(
        &timeline_p,
        pos2(tl_corner.left() + 8.0, tl_corner.center().y),
        Align2::LEFT_CENTER,
        "小节",
        f(8.5),
        TEXT_FAINT,
        0.5,
    );
    let timeline_resp = ui.interact(
        timeline_grid,
        ui.scope_id().with("ce_timeline"),
        Sense::click_and_drag(),
    );
    if timeline_resp.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    } else if timeline_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    // 左键按下定位、按住拖动连续移动游标；平移归中键（见下面那段）。
    if (timeline_resp.clicked() || timeline_resp.dragged_by(egui::PointerButton::Primary))
        && let Some(ptr) = timeline_resp.interact_pointer_pos()
    {
        let units = ((ptr.x - grid.left() + app.view.editor_scroll_x)
            / app.view.editor_zoom_x.max(1e-6))
        .clamp(0.0, clip_units);
        let bar = (clip_start_units + units) / EDITOR_UNITS_PER_BAR;
        let bars = bar.clamp(0.0, data::project_bars(app.project()) as f32);
        app.seek_bars(bars);
        ui.ctx().request_repaint();
    }
    let scroll_x = app.view.editor_scroll_x;
    let bar_px = EDITOR_UNITS_PER_BAR * app.view.editor_zoom_x;
    // 片段起点在小节里的相位，换成像素：所有小节线整体右移这么多。
    let phase_px = phase_units * app.view.editor_zoom_x;
    // 缩得很小时线会密到糊成一片：看不清，还白烧 GPU——一帧上万条线段会把
    // egui 的顶点缓冲顶爆（实机里就这么崩过一次：index count 83622）。
    // 两条下限：小节线 2px 以下不画，标签 26px 以上才写字。
    let draw_bars = bar_px >= 2.0;
    let draw_labels = bar_px >= 26.0;
    let draw_beats = app.view.editor_zoom_x >= 4.0;
    let first_bar = if draw_bars {
        ((scroll_x + phase_px) / bar_px).floor() as i32 - 1
    } else {
        0
    };
    let last_bar = if draw_bars {
        first_bar + (grid.width() / bar_px + 2.0).ceil() as i32
    } else {
        -1
    };
    if draw_bars {
        for local_bar in first_bar..=last_bar {
            let local_units = local_bar as f32 * EDITOR_UNITS_PER_BAR - phase_units;
            let x = grid.left() + local_units * app.view.editor_zoom_x - scroll_x;
            if x < grid.left() - 1.0 || x > grid.right() {
                continue;
            }
            timeline_p.line_segment(
                [pos2(x, timeline.top()), pos2(x, timeline.bottom())],
                Stroke::new(1.0, BORDER_HI),
            );
            // 标号是**工程里**的小节号：片段起点不在小节线上时，第一条线可能是上一小节。
            let absolute_bar = clip_start_bar + local_bar as i64;
            let label = absolute_bar + 1;
            if draw_labels && label >= 1 {
                text(
                    &timeline_p,
                    pos2(x + 4.0, timeline.top() + 4.0),
                    Align2::LEFT_TOP,
                    label.to_string(),
                    fsb(8.5),
                    TEXT_DIM,
                    0.0,
                );
            }
            // 拍线使用该小节的实际拍号和拍长，不能固定四等分。
            if draw_beats && let Some(bar_start) = app.project().meter.bar_start(absolute_bar) {
                let ts = app.project().meter.ts_at(bar_start);
                for beat in 1..ts.numerator {
                    let at = bar_start + Tick(i64::from(beat) * ts.ticks_per_beat());
                    let units = data::tick_to_bars(app.project(), at) * EDITOR_UNITS_PER_BAR;
                    let bx = grid.left() + (units - clip_start_units) * app.view.editor_zoom_x
                        - scroll_x;
                    if bx <= grid.left() || bx >= grid.right() {
                        continue;
                    }
                    timeline_p.line_segment(
                        [
                            pos2(bx, timeline.bottom() - 6.0),
                            pos2(bx, timeline.bottom()),
                        ],
                        Stroke::new(1.0, rgba(0xffffff, 0.10)),
                    );
                }
            }
        }
    }
    // 片段内容范围提示。
    let clip_x0 = grid.left() - scroll_x;
    let clip_x1 = clip_x0 + clip_units * app.view.editor_zoom_x;
    let clip_band = Rect::from_min_max(
        pos2(clip_x0.max(grid.left()), timeline.top()),
        pos2(clip_x1.min(grid.right()), timeline.bottom()),
    );
    if clip_band.width() > 0.0 {
        timeline_p.rect_filled(
            clip_band.shrink2(Vec2::new(0.0, 1.0)),
            CornerRadius::ZERO,
            alpha(track_color, 0.08),
        );
    }

    // 键列
    keys_p.rect_filled(keys, CornerRadius::ZERO, BG1);
    border_right(&keys_p, keys, BORDER_HI);
    for r in 0..rows {
        let pitch = bottom_pitch + r;
        let y0 = grid.bottom() - (r + 1) as f32 * sem_h;
        let y1 = y0 + sem_h;
        if y1 < grid.top() {
            break;
        }
        let pc = pitch.rem_euclid(12);
        let black = matches!(pc, 1 | 3 | 6 | 8 | 10);
        let base = if pc == 0 {
            Color32::from_rgb(0xe0, 0xe1, 0xe7)
        } else {
            Color32::from_rgb(0xc6, 0xc7, 0xcf)
        };
        let rk = Rect::from_min_max(pos2(keys.left(), y0), pos2(keys.right(), y1));
        keys_p.rect_filled(rk, CornerRadius::ZERO, base);
        if black {
            let bk = Rect::from_min_max(
                pos2(keys.left(), y0),
                pos2(keys.left() + keys.width() * 0.62, y1),
            );
            keys_p.rect_filled(
                bk,
                CornerRadius {
                    nw: 0,
                    ne: 2,
                    sw: 0,
                    se: 2,
                },
                Color32::from_rgb(0x2b, 0x2c, 0x32),
            );
        }
        keys_p.line_segment(
            [pos2(keys.left(), y1), pos2(keys.right(), y1)],
            Stroke::new(1.0, rgba(0x000000, 0.13)),
        );
        // 音阶内的键：键列最右边一条细 ACCENT。白键/黑键都画在最上层，避免被键块盖住。
        if scale_key.is_some_and(|key| key.in_scale(pc as u8)) {
            keys_p.rect_filled(
                Rect::from_min_max(
                    pos2(keys.right() - 3.0, y0 + 1.0),
                    pos2(keys.right() - 1.0, y1 - 1.0),
                ),
                CornerRadius::ZERO,
                alpha(ACCENT, 0.65),
            );
        }
        if pc == 0 {
            text(
                &keys_p,
                pos2(keys.right() - 3.0, (y0 + y1) / 2.0),
                Align2::RIGHT_CENTER,
                format!("C{}", pitch / 12 - 1),
                fsb(7.0),
                Color32::from_rgb(0x33, 0x34, 0x3b),
                0.0,
            );
        }
    }

    // 网格行
    for r in 0..rows {
        let pitch = bottom_pitch + r;
        let y0 = grid.bottom() - (r + 1) as f32 * sem_h;
        let y1 = y0 + sem_h;
        if y1 < grid.top() {
            break;
        }
        let pc = pitch.rem_euclid(12);
        if matches!(pc, 1 | 3 | 6 | 8 | 10) {
            grid_p.rect_filled(
                Rect::from_min_max(pos2(grid.left(), y0), pos2(grid.right(), y1)),
                CornerRadius::ZERO,
                rgba(0x000000, 0.22),
            );
        }
        // 音阶外的行再压暗一层：白键行也要能一眼看出「这个音不在调里」。
        if scale_dim(scale_key, pc) {
            grid_p.rect_filled(
                Rect::from_min_max(pos2(grid.left(), y0), pos2(grid.right(), y1)),
                CornerRadius::ZERO,
                rgba(0x000000, 0.10),
            );
        }
        grid_p.line_segment(
            [pos2(grid.left(), y1), pos2(grid.right(), y1)],
            Stroke::new(1.0, rgba(0xffffff, 0.03)),
        );
    }

    // 竖线：细分按真实八分音符 tick 网格，小节线按工程绝对小节。
    // 变拍后两者在屏幕上的间距可以不同，不能继续按显示单位机械等分。
    if app.view.editor_zoom_x / 2.0 >= 4.0 {
        let minor_step = Tick(PPQ / 2);
        let view_start = editor_absolute_tick_at(
            app.project(),
            clip_start_ticks,
            grid.left(),
            app.view.editor_zoom_x,
            scroll_x,
            grid.left(),
        );
        let view_end = editor_absolute_tick_at(
            app.project(),
            clip_start_ticks,
            grid.left(),
            app.view.editor_zoom_x,
            scroll_x,
            grid.right(),
        );
        let mut at = Tick(view_start.0.div_euclid(minor_step.0) * minor_step.0) - minor_step;
        let last = view_end + minor_step;
        while at <= last {
            let units = data::tick_to_bars(app.project(), at) * EDITOR_UNITS_PER_BAR;
            let x = grid.left() + (units - clip_start_units) * app.view.editor_zoom_x - scroll_x;
            if x >= grid.left() && x <= grid.right() {
                let color = if at.0.rem_euclid(PPQ) == 0 {
                    rgba(0xffffff, 0.08)
                } else {
                    rgba(0xffffff, 0.04)
                };
                grid_p.line_segment(
                    [pos2(x, grid.top()), pos2(x, grid.bottom())],
                    Stroke::new(1.0, color),
                );
            }
            at += minor_step;
        }
        for local_bar in first_bar..=last_bar {
            let local_units = local_bar as f32 * EDITOR_UNITS_PER_BAR - phase_units;
            let x = grid.left() + local_units * app.view.editor_zoom_x - scroll_x;
            if x < grid.left() || x > grid.right() {
                continue;
            }
            grid_p.line_segment(
                [pos2(x, grid.top()), pos2(x, grid.bottom())],
                Stroke::new(1.0, BORDER_HI),
            );
        }
    }

    // 网格空白处只负责双击建音符；拖动保留给框选/画笔，
    // 卷帘平移只走顶部时间轴和左侧键列。
    let grid_resp = ui.interact(grid, ui.scope_id().with("ce_grid"), Sense::click_and_drag());
    let keys_resp = ui.interact(keys, ui.scope_id().with("ce_keys"), Sense::click_and_drag());
    piano_pan_vertical(app, ui, &keys_resp, (min_offset, max_offset), sem_h);
    // 点键列：按这个音高试听一下（拖动仍然是纵向平移，两者靠 egui 区分）。
    if keys_resp.clicked()
        && let Some(ptr) = keys_resp.interact_pointer_pos()
    {
        let row = ((grid.bottom() - ptr.y) / sem_h).floor() as i32;
        let pitch = (bottom_pitch + row).clamp(0, 127) as u8;
        let track_id = app.editor_track().map(|track| track.id);
        if let Some(track_id) = track_id {
            let length = data::beats_to_ticks(app.state.snap_beats.max(0.25));
            app.audition_note(track_id, pitch, app.state.note_velocity, length);
        }
    }

    if let Some(drag) = &app.view.note_drag
        && (drag.track != editor_ti || drag.clip != editor_ci || drag.note >= notes.len())
    {
        app.view.note_drag = None;
    }
    let draw_invalid = app.view.note_draw.as_ref().is_some_and(|draw| {
        draw.track != editor_ti
            || draw.clip != editor_ci
            || app
                .project()
                .tracks
                .get(draw.track)
                .and_then(|track| track.clips.get(draw.clip))
                .is_none_or(|clip| draw.note >= clip.notes.len())
    });
    if draw_invalid {
        app.view.note_draw = None;
    }
    if app
        .view
        .selected_notes
        .iter()
        .any(|index| *index >= notes.len())
    {
        app.view.selected_notes.retain(|index| *index < notes.len());
    }
    if let Some(marquee) = &app.view.note_marquee
        && (marquee.track != editor_ti || marquee.clip != editor_ci)
    {
        app.view.note_marquee = None;
    }

    // 创建模式（工具栏「+」，和编排区加片段同一个开关）决定空白处的主手势：
    // 指针模式拖空白 = 框选（Shift 加选）、双击建音符；创建模式单击/拖动画音符，
    // 框选退回 Shift+拖（Ctrl+Shift 加选）。两种模式都留着对方的路。
    let (shift_held, cmd_held) = ui.input(|i| (i.modifiers.shift, i.modifiers.command));
    let create_mode = app.view.clip_insert_mode;
    let now = ui.input(|i| i.time);
    // 双击判定自己记：egui 的 0.3 s 比 Windows 默认双击速度还快，慢一点会被
    // 拆成两次单击（段落/和弦改名踩过同样的坑，见 `marker_click`）。
    let is_double_click = |app: &App, pos: egui::Pos2| {
        app.view.note_click.is_some_and(|(prev, at)| {
            now - at <= super::MARKER_DOUBLE_CLICK_WINDOW
                && prev.distance(pos) <= super::NOTE_DOUBLE_CLICK_SLOP
        })
    };
    let press_pos = ui.input(|i| i.pointer.press_origin());
    let press_in_grid = press_pos.filter(|pos| grid.contains(*pos));
    // 第二下按住在空白处拖 = 画长度。它不能被当成框选的起手。
    let double_drag = !create_mode
        && grid_resp.drag_started_by(egui::PointerButton::Primary)
        && press_in_grid.is_some_and(|pos| is_double_click(app, pos));

    let pointer = ui.input(|i| i.pointer.hover_pos());
    let mut delete_selected = false;
    let step = app.state.snap_beats.max(0.0625);
    // 单击新建音符的默认长度仍跟随档位；关闭吸附只放开位置和改长精度，
    // 不能把新音符变成几乎看不见的 1 tick。
    let default_note_length = data::beats_to_ticks(step).max(Tick(1));
    let snap_ticks = app.edit_snap_grid();
    let zoom_x = app.view.editor_zoom_x;
    let zoom_y = sem_h;
    let note_units: Vec<(f32, f32)> = notes
        .iter()
        .map(|note| editor_note_units(app.project(), clip_start_ticks, note))
        .collect();
    let note_rect = |index: usize| {
        let note = &notes[index];
        let (note_x, note_w) = note_units[index];
        let nx = grid.left() + note_x * zoom_x - scroll_x;
        let nw = (note_w * zoom_x).max(2.0);
        let ny = grid.bottom() - ((note.key as i32 - bottom_pitch + 1) as f32 * zoom_y);
        Rect::from_min_max(pos2(nx, ny), pos2(nx + nw, ny + zoom_y))
    };
    let note_hit = |ptr: egui::Pos2| (0..notes.len()).any(|index| note_rect(index).contains(ptr));
    // 拖动开始时记下原值：整组移动是把**同一个** delta 加到各自的快照上，
    // 而不是每帧在当前值上累加（那样会越拖越快）。
    let snapshot = |index: usize| super::NoteSnapshot {
        index,
        at_ticks: notes[index].at.0,
        key: notes[index].key as i32,
        length_ticks: notes[index].length.0,
    };

    // 音符
    for (index, n) in notes.iter().enumerate() {
        let note_beat = data::ticks_to_beats(n.at);
        let (note_x, note_w) = note_units[index];
        let x = grid.left() + note_x * zoom_x - scroll_x;
        let w = (note_w * zoom_x).max(2.0);
        let y0 = grid.bottom() - ((n.key as i32 - bottom_pitch + 1) as f32 * zoom_y);
        let h = (zoom_y - 1.0).max(2.0);
        if y0 + h < grid.top() || y0 > grid.bottom() || x + w < grid.left() {
            continue;
        }
        let r = Rect::from_min_max(pos2(x, y0), pos2(x + w, y0 + h)).intersect(grid);
        if r.width() <= 0.0 || r.height() <= 0.0 {
            continue;
        }
        // 测试台要知道每只音符画在哪（整组拖动靠它找抓手）。
        #[cfg(test)]
        crate::probe::record_note(index, r);
        let resp = ui.interact(
            r,
            ui.scope_id().with(("note", editor_ti, editor_ci, index)),
            Sense::click_and_drag(),
        );
        let selected = app.note_is_selected(index);
        let hot = pointer.is_some_and(|q| r.contains(q));
        let color = if hot {
            track_color.gamma_multiply(1.22)
        } else {
            track_color
        };
        // 不发声的音符压到 40%：越出片段边界（拖长片段就回来）或在工程长度之外。
        let color = if n.at >= clip_ticks || clip_start_ticks + n.at >= project_length {
            alpha(color, 0.40)
        } else {
            color
        };
        grid_p.rect_filled(r, CornerRadius::same(2), color);
        grid_p.line_segment(
            [
                pos2(r.left() + 1.0, r.top() + 1.0),
                pos2(r.right() - 1.0, r.top() + 1.0),
            ],
            Stroke::new(1.0, rgba(0xffffff, 0.22)),
        );
        grid_p.line_segment(
            [
                pos2(r.right() - 3.0, r.top() + 2.0),
                pos2(r.right() - 3.0, r.bottom() - 2.0),
            ],
            Stroke::new(1.0, rgba(0x000000, 0.38)),
        );
        if selected {
            grid_p.rect_stroke(
                r.expand(1.0),
                CornerRadius::same(3),
                Stroke::new(1.5, Color32::WHITE),
                egui::StrokeKind::Outside,
            );
        }

        // 左键/右键都先选中；右键再弹出菜单，删除走菜单或 Delete。
        // Ctrl+左键 = 切换加选；已经选中的音符再点一下**不会**把整组打散，
        // 否则框选完想整体拖动，一按就只剩一只了。
        // 点中音符就把「空白处上一次单击」作废：不然点音符再点空白会被当成双击。
        if resp.secondary_clicked() {
            app.view.note_click = None;
            if !app.note_is_selected(index) {
                app.select_note(index);
            }
        } else if resp.clicked() {
            app.view.note_click = None;
            if ui.input(|i| i.modifiers.command) {
                app.toggle_note_selection(index);
            } else if !app.note_is_selected(index) {
                app.select_note(index);
            }
            // 试听：点了就响一下；长度按音符自己的（0.5 秒上限在 `audition_note` 里夹）。
            let track_id = app.editor_track().map(|track| track.id);
            if let Some(track_id) = track_id {
                app.audition_note(track_id, n.key, n.velocity, n.length);
            }
        }
        if resp.clicked() || resp.secondary_clicked() {
            let count = app.selected_note_indices().len();
            app.view.status_hint = if count > 1 {
                format!("已选中 {count} 个音符 · 拖一只整组一起动")
            } else {
                format!(
                    "音符 {} · 第 {:.2} 拍 · 力度 {}",
                    index + 1,
                    note_beat,
                    n.velocity
                )
            };
        }
        menu::context(&resp, menu::WIDTH, |ui| {
            if menu::item(ui, "删除音符", "Delete", true).clicked() {
                delete_selected = true;
            }
        });
        if resp.drag_started_by(egui::PointerButton::Primary) {
            app.view.note_click = None;
            let Some(ptr) = resp.interact_pointer_pos() else {
                continue;
            };
            // 同片段条：抓没抓住边看**按下位置**，别看拖起来之后的当前位置。
            let press = ui
                .input(|i| i.pointer.press_origin())
                .filter(|pos| r.contains(*pos))
                .unwrap_or(ptr);
            let mode = edge_grab(r, press.x).unwrap_or(super::NoteDragMode::Move);
            let group: Vec<super::NoteSnapshot> = if mode != super::NoteDragMode::Move {
                // 改长只作用于抓住的那一只：一组音符一起改长没有意义。
                app.select_note(index);
                vec![snapshot(index)]
            } else if app.note_is_selected(index) && app.selected_note_indices().len() > 1 {
                // 拖的是已选中的一批 → 整组一起动。
                app.selected_note_indices()
                    .into_iter()
                    .map(snapshot)
                    .collect()
            } else {
                app.select_note(index);
                vec![snapshot(index)]
            };
            app.begin_gesture(super::GestureKind::Structure);
            app.view.note_drag = Some(super::NoteDrag {
                track: editor_ti,
                clip: editor_ci,
                note: index,
                mode,
                start_pointer: ptr,
                group,
                changed: false,
            });
        }
        if resp.dragged_by(egui::PointerButton::Primary)
            && let Some(drag) = app.view.note_drag.clone()
            && drag.note == index
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            let Some(item) = drag.group.iter().find(|item| item.index == drag.note) else {
                continue;
            };
            let relative_anchor = match drag.mode {
                super::NoteDragMode::Move | super::NoteDragMode::ResizeStart => Tick(item.at_ticks),
                super::NoteDragMode::ResizeEnd => Tick(item.at_ticks + item.length_ticks),
            };
            let anchor = clip_start_ticks + relative_anchor;
            let delta_bars =
                (ptr.x - drag.start_pointer.x) / (zoom_x * EDITOR_UNITS_PER_BAR).max(1e-6);
            let anchor_bars = data::tick_to_bars(app.project(), anchor);
            let desired = data::bars_to_ticks(app.project(), anchor_bars + delta_bars);
            let delta_ticks = data::snap_tick(desired, snap_ticks) - anchor;
            let delta_pitch = (-(ptr.y - drag.start_pointer.y) / zoom_y).round() as i32;
            if drag_notes(app, &drag, delta_ticks, delta_pitch, snap_ticks, clip_ticks)
                && let Some(current) = &mut app.view.note_drag
            {
                current.changed = true;
            }
        }
        if resp.drag_stopped_by(egui::PointerButton::Primary) && app.view.note_drag.take().is_some()
        {
            app.commit_gesture();
        }
        if hot {
            // 两端都能改长，所以两端都亮横拉光标；中间是「整条挪」。
            let on_edge = pointer.is_some_and(|q| edge_grab(r, q.x).is_some());
            ui.ctx().set_cursor_icon(if on_edge {
                CursorIcon::ResizeHorizontal
            } else {
                CursorIcon::Grab
            });
        }
    }
    // 指针在音符外松开也要收尾，避免 drag 状态卡住。
    if !ui.input(|i| i.pointer.primary_down()) && app.view.note_drag.take().is_some() {
        app.commit_gesture();
    }

    // ---- 框选：指针模式拖空白；创建模式 Shift+拖空白。松手时按矩形选中音符 ----
    let marquee_gesture = !create_mode || shift_held;
    if grid_resp.drag_started_by(egui::PointerButton::Primary)
        && marquee_gesture
        && !double_drag
        && let Some(ptr) = grid_resp.interact_pointer_pos()
    {
        let anchor = press_in_grid.unwrap_or(ptr);
        if !note_hit(anchor) {
            app.view.note_marquee = Some(super::NoteMarquee {
                track: editor_ti,
                clip: editor_ci,
                start: anchor,
                current: ptr,
                // 指针模式：Shift 加选；创建模式：Ctrl+Shift 加选（Shift 让给框选手势）。
                additive: if create_mode { cmd_held } else { shift_held },
            });
            // 框完马上点一下不算双击：上一次单击的记录必须作废。
            app.view.note_click = None;
        }
    }
    if let Some(marquee) = &mut app.view.note_marquee {
        if let Some(ptr) = ui.input(|i| i.pointer.interact_pos()) {
            marquee.current = ptr;
        }
        let box_rect = Rect::from_two_pos(marquee.start, marquee.current);
        grid_p.rect_filled(box_rect, CornerRadius::same(2), rgba(0x4c9aff, 0.14));
        grid_p.rect_stroke(
            box_rect,
            CornerRadius::same(2),
            Stroke::new(1.0, ACCENT),
            egui::StrokeKind::Inside,
        );
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        ui.ctx().request_repaint();
    }
    if !ui.input(|i| i.pointer.primary_down())
        && let Some(marquee) = app.view.note_marquee.take()
    {
        let box_rect = Rect::from_two_pos(marquee.start, marquee.current);
        let hit: Vec<usize> = notes
            .iter()
            .enumerate()
            .filter(|(index, _)| note_rect(*index).intersects(box_rect))
            .map(|(index, _)| index)
            .collect();
        if marquee.additive {
            for index in hit {
                app.view.selected_notes.insert(index);
            }
        } else {
            app.view.selected_notes = hit.into_iter().collect();
        }
        app.clear_lane_selection();
        app.view.status_hint = format!("框选：{} 个音符", app.selected_note_indices().len());
        ui.ctx().request_repaint();
    }

    // 主网格：创建模式下空白处单击/拖动画音符。平移只在顶部时间轴和左侧键列上。
    if create_mode
        && grid_resp.hovered()
        && let Some(ptr) = pointer
        && grid.contains(ptr)
        && !note_hit(ptr)
    {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }

    // 松开的那一帧收尾画笔；长度已经写进工程，再重建一次音频。
    if !ui.input(|i| i.pointer.primary_down()) && app.view.note_draw.take().is_some() {
        // 画笔也是手势：起笔时拍快照，松笔时提交（真正加了音符才记层）。
        app.commit_gesture();
    }

    // 双击空白落一个档位长度的音符；创建模式单击/拖动画音符。
    let double_click = !create_mode
        && grid_resp.clicked()
        && grid_resp
            .interact_pointer_pos()
            .is_some_and(|pos| is_double_click(app, pos));
    let draw_gesture = if create_mode {
        !shift_held
            && (grid_resp.drag_started_by(egui::PointerButton::Primary) || grid_resp.clicked())
    } else {
        double_click || double_drag
    };
    if draw_gesture
        && let Some(ptr) = grid_resp.interact_pointer_pos()
        && grid.contains(ptr)
    {
        // 拖动超过阈值才触发 drag_started；音符应从真正按下的位置起笔，
        // 而不是从阈值触发时的当前位置起笔。
        let anchor = press_in_grid.unwrap_or(ptr);
        if !note_hit(anchor) {
            // 双击已经兑现：下一次单击重新计时（不然第三下又画一个）。
            app.view.note_click = None;
            // 落点先换算到**工程绝对时间**再吸附：网格线是对着工程小节画的，
            // 片段起点偏了半个格子时，按相对拍吸附会落到线的旁边。
            let raw_abs = editor_absolute_tick_at(
                app.project(),
                clip_start_ticks,
                grid.left(),
                zoom_x,
                scroll_x,
                anchor.x,
            );
            let at = (data::snap_tick(raw_abs, snap_ticks) - clip_start_ticks).clamp(
                Tick::ZERO,
                (clip_ticks - default_note_length).max(Tick::ZERO),
            );
            let beat = data::ticks_to_beats(at);
            let row = ((grid.bottom() - anchor.y) / zoom_y).floor() as i32;
            let pitch = (bottom_pitch + row).clamp(0, 127);
            let velocity = app.state.note_velocity;
            app.begin_gesture(super::GestureKind::Structure);
            let note = core::Note {
                at,
                key: pitch.clamp(0, 127) as u8,
                velocity,
                length: default_note_length,
            };
            let created = app
                .write_project(|project| {
                    let at = project.clip_ref(editor_ti, editor_ci)?;
                    edit::notes::insert_notes(project, at, std::slice::from_ref(&note))
                        .ok()
                        .map(|(range, _)| range.start)
                })
                .flatten();
            if let Some(index) = created {
                app.select_note(index);
                app.view.status_hint = if create_mode {
                    format!("画音符：{} · 第 {beat:.2} 拍", note_name(pitch))
                } else {
                    format!(
                        "新建音符：{} · 第 {beat:.2} 拍 · 拖右边缘改长",
                        note_name(pitch)
                    )
                };
                // 画完一个音也响一下：不然画上去的是不是想要的那个音全靠猜。
                let track_id = app.editor_track().map(|track| track.id);
                if let Some(track_id) = track_id {
                    app.audition_note(track_id, pitch as u8, velocity, data::beats_to_ticks(step));
                }
                if grid_resp.drag_started_by(egui::PointerButton::Primary) {
                    app.view.note_draw = Some(super::NoteDraw {
                        track: editor_ti,
                        clip: editor_ci,
                        note: index,
                        start_tick: at,
                    });
                }
                // 单击（不是拖动）落一个当前档位长度的音符，由帧末兜底提交这次手势；
                // 重建也在收尾时排队，这里只管把音符画出来。
                ui.ctx().request_repaint();
            }
        }
    }

    // 指针模式：点空白 = 取消选中（零代价）。位置和时间记下来，下一次同位置的
    // 单击才算双击建音符；Shift 是「加选」，点空白不该清掉已有选区。
    if !create_mode
        && grid_resp.clicked()
        && let Some(ptr) = grid_resp.interact_pointer_pos()
        && grid.contains(ptr)
        && !note_hit(ptr)
        && !double_click
    {
        if shift_held {
            app.view.note_click = None;
        } else {
            let had_selection =
                !app.view.selected_notes.is_empty() || app.lane_selected_in_editor();
            app.clear_note_selection();
            // 音符和车道选区互斥；点空白是「清空选择」的通用出口，两样一起清。
            app.clear_lane_selection();
            app.view.note_click = Some((ptr, now));
            if had_selection {
                app.view.status_hint = "已取消选中音符".to_owned();
            }
        }
    }

    // 画笔拖动只改长度：音高和起点由落笔位置决定，向右拖到哪就画到哪。
    if ui.input(|i| i.pointer.primary_down())
        && let Some(draw) = app.view.note_draw.clone()
        && let Some(ptr) = ui.input(|i| i.pointer.interact_pos())
    {
        let raw_end = editor_absolute_tick_at(
            app.project(),
            clip_start_ticks,
            grid.left(),
            zoom_x,
            scroll_x,
            ptr.x,
        );
        let min_end = draw.start_tick + snap_ticks;
        let max_end = clip_ticks.max(min_end);
        let end = (data::snap_tick(raw_end, snap_ticks) - clip_start_ticks).clamp(min_end, max_end);
        let _ = app.write_project(|project| {
            if let Some(note) = project
                .tracks
                .get_mut(draw.track)
                .and_then(|track| track.clips.get_mut(draw.clip))
                .and_then(|clip| clip.notes.get_mut(draw.note))
            {
                note.length = (end - draw.start_tick).max(Tick(1));
            }
        });
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        ui.ctx().request_repaint();
    }

    // Delete/Backspace 删除选中音符；正在输入文字时不拦截。
    // 拖动中也不删：那会把一层历史劈成两半（快捷键层同样会拦，这里双保险）。
    if !ui.ctx().text_edit_focused()
        && !app.in_gesture()
        && ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
    {
        delete_selected = true;
    }
    if delete_selected {
        let removed = if app.lane_selected_in_editor() {
            app.delete_selected_lane_events()
        } else {
            app.delete_selected_notes()
        };
        if removed > 0 {
            // 音符/事件已经画过了（前面那一轮循环）：不主动要一帧，删完画面不动。
            ui.ctx().request_repaint();
        }
    }

    // 卷帘内的播放头：相对片段起点的拍数（片段起点可能不在小节线上）。
    let local =
        (app.state.playhead * EDITOR_UNITS_PER_BAR - clip_start_units) * app.view.editor_zoom_x;
    if local >= 0.0 && local <= clip_units * app.view.editor_zoom_x {
        let x = grid.left() + local - scroll_x;
        grid_p.line_segment(
            [pos2(x, grid.top()), pos2(x, grid.bottom())],
            Stroke::new(1.5, ACCENT),
        );
    }

    // 表情车道：固定在卷帘底部，与网格共用时间轴和播放头。
    let lane_view = super::lanes::LaneView {
        left: body.left(),
        right: body.right(),
        grid_left: grid.left(),
        clip_start: clip_start_ticks,
        clip_length: clip_ticks,
        clip_start_units,
        phase_units,
        scroll_x,
        zoom_x: app.view.editor_zoom_x,
        first_bar,
        last_bar,
    };
    super::lanes::lanes(app, ui, &p, body, &lane_layout, lane_view);

    // 同编排区：中键平移期间把游标钉成 Grabbing，别被琴键/音符的 Grab 盖掉。
    if middle_pan {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
}

/// 换片段了就该重算卷帘的纵向基准，返回新的中心音高；没换片段返回 `None`。
///
/// 空片段落在中央 C（48），否则取音域的中间 —— 打开一个片段时能一眼看到它的音符。
/// 判定用的是 `ClipId` 而不是 `editor_clip` 的下标：删/挪片段会让下标位移，
/// 换成别的片段却还落在同一个下标上，视口就会停在上一段的位置。
fn pitch_anchor_for_clip(
    anchor_clip: Option<u64>,
    clip_id: u64,
    notes: &[core::Note],
) -> Option<i32> {
    if anchor_clip == Some(clip_id) {
        return None;
    }
    if notes.is_empty() {
        return Some(48);
    }
    let (mut lo, mut hi) = (127, 0);
    for note in notes {
        lo = lo.min(note.key as i32);
        hi = hi.max(note.key as i32);
    }
    Some((lo + hi) / 2)
}

/// 音阶外的行要不要再压暗一层。`None`（没设置调性）= 不压。
fn scale_dim(key: Option<core::Key>, pitch_class: i32) -> bool {
    key.is_some_and(|key| !key.in_scale(pitch_class.rem_euclid(12) as u8))
}

/// 视口中心对应的偏移边界。把偏移限制在“可视音域还能动”的范围内，
/// 而不是只限制画出来的 `bottom_pitch`。
fn pitch_offset_bounds(auto_center: i32, rows: i32) -> (f32, f32) {
    let max_bottom = (108 - rows).max(21);
    let min_center = 21 + rows / 2;
    let max_center = max_bottom + rows / 2;
    (
        (min_center - auto_center) as f32,
        (max_center - auto_center) as f32,
    )
}

/// 钢琴卷帘左侧键列拖动：上下翻音域。主网格不参与平移。
fn piano_pan_vertical(
    app: &mut App,
    ui: &mut Ui,
    resp: &egui::Response,
    pitch_limits: (f32, f32),
    sem_h: f32,
) {
    if resp.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if app.view.note_drag.is_some()
        || app.view.note_draw.is_some()
        || !resp.dragged_by(egui::PointerButton::Primary)
    {
        return;
    }

    // 用每帧增量，而不是“起点 + 总位移”。到边界后继续拖只会在边界停住，
    // 反向拖会立刻产生视觉移动，不会积累一段看不见的偏移。
    let delta = ui.input(|i| i.pointer.delta());
    app.view.editor_pitch_offset = (app.view.editor_pitch_offset + delta.y / sem_h.max(1.0))
        .clamp(pitch_limits.0, pitch_limits.1);
    ui.ctx().request_repaint();
}

/// 拖动段落/和弦：按小节吸附，位置夹进合法区间后写回工程。
///
/// 只挑**合法的小节线**：核心层钳的是 tick，落在「前一个段落 + 1 tick」
/// 上数据没越界、音乐上却是坏位置。
fn drag_marker(app: &mut App, ui: &mut Ui, drag: &super::MarkerDrag, pointer_x: f32, bar: f32) {
    let (index, is_section) = match drag.marker {
        super::Marker::Section(index) => (index, true),
        super::Marker::Chord(index) => (index, false),
        // 轨道头不参与横向拖动。
        super::Marker::Track(_) => return,
    };
    let delta_bars = ((pointer_x - drag.start_pointer_x) / bar.max(1.0)).round() as i64;
    if !is_section {
        let want = drag.start_bar + delta_bars;
        let (lower, upper) = app.project().chord_start_bounds(index);
        let first_bar = data::tick_to_bars(app.project(), Tick(lower)).ceil() as i64;
        let last_bar = data::tick_to_bars(app.project(), Tick(upper)).floor() as i64;
        if first_bar > last_bar {
            return;
        }
        let target_bar = want.clamp(first_bar, last_bar);
        let Some(target) = app.project().meter.bar_start(target_bar) else {
            return;
        };
        let moved = app
            .write_project(|project| project.move_chord(index, target))
            .unwrap_or(false);
        if !moved {
            return;
        }
        let label = app
            .project()
            .chords
            .get(index)
            .map(|c| c.symbol.clone())
            .unwrap_or_default();
        app.transient_hint(format!("和弦「{label}」→ 第 {} 小节", target_bar + 1));
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        ui.ctx().request_repaint();
        return;
    }

    let (lower, upper) = match drag.section_edge {
        super::SectionEdge::Move => app.project().section_move_bounds(index),
        super::SectionEdge::Start => app.project().section_start_resize_bounds(index),
        super::SectionEdge::End => app.project().section_end_resize_bounds(index),
    };
    let first_bar = data::tick_to_bars(app.project(), Tick(lower)).ceil() as i64;
    let last_bar = data::tick_to_bars(app.project(), Tick(upper)).floor() as i64;
    if first_bar > last_bar {
        return;
    }
    let want = match drag.section_edge {
        super::SectionEdge::End => drag.end_bar + delta_bars,
        _ => drag.start_bar + delta_bars,
    };
    let target_bar = want.clamp(first_bar, last_bar);
    let max_bar = data::tick_to_bars(app.project(), app.project().length).ceil() as i64;
    let target = if drag.section_edge == super::SectionEdge::End && target_bar >= max_bar {
        app.project().length
    } else {
        let Some(target) = app.project().meter.bar_start(target_bar) else {
            return;
        };
        target
    };
    let moved = app
        .write_project(|project| match drag.section_edge {
            super::SectionEdge::Move => project.move_section(index, target),
            super::SectionEdge::Start => project.resize_section_start(index, target),
            super::SectionEdge::End => project.resize_section_end(index, target),
        })
        .unwrap_or(false);
    if !moved {
        return;
    }
    super::trace::trace(format!(
        "drag: section[{index}] edge={:?} → 第 {} 小节",
        drag.section_edge,
        target_bar + 1
    ));
    let label = app
        .project()
        .sections
        .get(index)
        .map(|section| section.name.clone())
        .unwrap_or_default();
    let kind = match drag.section_edge {
        super::SectionEdge::Move => "段落",
        super::SectionEdge::Start => "段落左边界",
        super::SectionEdge::End => "段落右边界",
    };
    app.transient_hint(format!("{kind}「{label}」→ 第 {} 小节", target_bar + 1));
    ui.ctx()
        .set_cursor_icon(if drag.section_edge == super::SectionEdge::Move {
            CursorIcon::Grabbing
        } else {
            CursorIcon::ResizeHorizontal
        });
    ui.ctx().request_repaint();
}

/// 卷帘滚轮缩放：指针下的那一拍在缩放前后停在原地。
fn zoom_editor_x(app: &mut App, pointer_x: f32, grid_left: f32, log_zoom: f32) {
    let (width, scroll) = zoomed_view(
        app.view.editor_zoom_x,
        app.view.editor_scroll_x,
        pointer_x - grid_left,
        log_zoom,
        MIN_EDITOR_ZOOM_X,
        MAX_EDITOR_ZOOM_X,
    );
    if (width - app.view.editor_zoom_x).abs() < 0.05 {
        return;
    }
    app.view.editor_zoom_x = width;
    app.view.editor_scroll_x = scroll;
}

/// 纵向缩放卷帘（键列上滚轮）：指针压着的那一行音高停在原地。
fn zoom_editor_y(app: &mut App, pointer_y: f32, grid: Rect, auto_center: i32, log_zoom: f32) {
    let old = app.view.editor_zoom_y.max(1.0);
    let new = (old * log_zoom.exp()).clamp(MIN_EDITOR_ZOOM_Y, MAX_EDITOR_ZOOM_Y);
    if (new - old).abs() < 0.05 {
        return;
    }
    app.view.editor_pitch_offset = zoomed_pitch_offset(
        old,
        app.view.editor_pitch_offset,
        auto_center,
        grid,
        pointer_y,
        new,
    );
    app.view.editor_zoom_y = new;
}

/// 纵向缩放后新的 `editor_pitch_offset`：指针下的音高在缩放前后是同一个。
///
/// 卷帘的纵向不是「滚动量」而是「视口中心对应的音高」（`center - rows/2`），
/// 所以只能反解：先算出指针下的音高，缩放后把它放回同一像素，再换算回中心。
/// 行数是整数（`rows / 2` 是整除），所以锚点最多差半个半音。
fn zoomed_pitch_offset(
    sem_h: f32,
    offset: f32,
    auto_center: i32,
    grid: Rect,
    pointer_y: f32,
    new_sem_h: f32,
) -> f32 {
    let old = sem_h.max(1.0);
    let new = new_sem_h.max(1.0);
    let rows = (grid.height() / old).ceil() as i32;
    let center = auto_center + offset.round() as i32;
    let bottom = center - rows / 2;
    // 指针下的音高（可以是小数，从下往上数）。
    let pitch_under = bottom as f32 + (grid.bottom() - pointer_y) / old;
    let rows_new = (grid.height() / new).ceil() as i32;
    let bottom_new = pitch_under - (grid.bottom() - pointer_y) / new;
    let center_new = (bottom_new + (rows_new / 2) as f32).round() as i32;
    let (min, max) = pitch_offset_bounds(auto_center, rows_new);
    ((center_new - auto_center) as f32).clamp(min, max)
}

/// 滚轮量在 egui 里的分流：**Shift 按下时 egui 把滚轮量从 `.y` 挪到 `.x`**
/// （`InputOptions::horizontal_scroll_modifier`）。只读 `.y` 的话
/// Shift+滚轮永远等于没滚——这正是之前「纵向滚轨道」完全没反应的原因。
fn wheel_scroll(wheel: Vec2, shift: bool) -> f32 {
    if shift { wheel.x } else { wheel.y }
}

/// 缩放后的（列宽, 滚动量）：指针下的那个时间点在缩放前后停在同一像素。
///
/// 纯函数：`scroll` 是从可视区左沿算起的滚动量，`pointer_dx` 是指针到左沿的距离，
/// `log_zoom` 是**对数**缩放量（正的放大、负的缩小）。
/// 缩放中心定在指针上，不然滚一次轮内容就整个跑掉、还得再拖回来。
fn zoomed_view(
    width: f32,
    scroll: f32,
    pointer_dx: f32,
    log_zoom: f32,
    min: f32,
    max: f32,
) -> (f32, f32) {
    let old = width.max(1.0);
    let new = (old * log_zoom.exp()).clamp(min, max);
    // 锚点用「指针下的第几个单位」（可以是小数），缩放后把它放回同一像素。
    let anchor = (pointer_dx + scroll) / old;
    (new, (anchor * new - pointer_dx).max(0.0))
}

/// 滚轮缩放编排区时间轴。
fn zoom_time_axis(app: &mut App, pointer_x: f32, lane_left: f32, log_zoom: f32) {
    let (width, scroll) = zoomed_view(
        app.view.bar_w,
        app.view.scroll_x,
        pointer_x - lane_left,
        log_zoom,
        MIN_BAR_W,
        MAX_BAR_W,
    );
    // 已经顶到上下限：什么都不动（别把滚动位置挪走）。
    if (width - app.view.bar_w).abs() < 0.05 {
        return;
    }
    app.view.bar_w = width;
    app.view.scroll_x = scroll;
}

/// 标尺/空白处：按下定位播放头，按住拖动 = **连续移动游标**。
///
/// 平移时间轴归中键（见 `arrange()` 开头）。左键拖动以前是平移，
/// 结果是「想定位却把整条时间轴拖走了」——两个手势不该挤在同一个按键上。
fn pan_or_seek(app: &mut App, ui: &mut Ui, resp: &egui::Response, lane_left: f32, bar: f32) {
    let bars = data::project_bars(app.project()) as f32;
    // 只认左键：`Response::dragged()` 不区分按键，中键平移时间轴时它也是 true，
    // 拿它做定位判定就等于「中键拖时间轴，游标跟着跑」。
    if resp.dragged_by(egui::PointerButton::Primary) {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if (resp.clicked() || resp.dragged_by(egui::PointerButton::Primary))
        && let Some(pointer) = resp.interact_pointer_pos()
        && bar > 0.0
    {
        let seek = ((pointer.x - lane_left + app.view.scroll_x) / bar).clamp(0.0, bars);
        app.seek_bars(seek);
        ui.ctx().request_repaint();
    }
}

/// 指针位置命中了哪个可改名的块：段落、和弦或轨道头。
///
/// 三者的矩形互不重叠（段落行 / 和弦行 / 左侧表头），按顺序查一次即可。
/// 轨道头只认名字那一带（`track_name_band`），推子和 M/S/R 不算。
/// 用矩形自己判定、不用 `Response::clicked()`：这些都是可拖动控件，
/// 指针抖一两个像素 click 就不算数了。
fn hit_marker(
    sections: &[Rect],
    chords: &[Rect],
    tracks: &[Rect],
    pos: Pos2,
) -> Option<super::Marker> {
    if let Some(index) = sections.iter().position(|rect| rect.contains(pos)) {
        return Some(super::Marker::Section(index));
    }
    if let Some(index) = chords.iter().position(|rect| rect.contains(pos)) {
        return Some(super::Marker::Chord(index));
    }
    tracks
        .iter()
        .position(|rect| track_name_band(*rect).contains(pos))
        .map(super::Marker::Track)
}

fn note_name(pitch: i32) -> String {
    const N: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!(
        "{}{}",
        N[pitch.rem_euclid(12) as usize],
        pitch.div_euclid(12) - 1
    )
}

/// 整组左右能走的位移范围：最左那只不能出左边，最右那只的尾巴不能出右边。
///
/// 逐只钳制会把和弦「压扁」——边上一只贴到 0 就停住、里面那几只继续走，
/// 所以必须先算整组能走多远，再把同一个位移夹进去。
fn group_delta_ticks(group: &[super::NoteSnapshot], delta_ticks: i64, clip_ticks: i64) -> i64 {
    let min_at = group.iter().map(|item| item.at_ticks).min().unwrap_or(0);
    let max_end = group
        .iter()
        .map(|item| item.at_ticks + item.length_ticks.max(1))
        .max()
        .unwrap_or(0);
    delta_ticks.clamp(-min_at, (clip_ticks - max_end).max(-min_at))
}

/// 整组的音高位移范围：最高/最低那只都不出 0..=127。
fn group_delta_pitch(group: &[super::NoteSnapshot], delta_pitch: i32) -> i32 {
    let min_key = group.iter().map(|item| item.key).min().unwrap_or(0);
    let max_key = group.iter().map(|item| item.key).max().unwrap_or(127);
    delta_pitch.clamp(-min_key, 127 - max_key)
}

/// 把一次拖动位移应用到整组音符上，返回「这次拖动是否真的改变了什么」。
///
/// - 位移先按整组能走的范围收紧再下发。逐只钳制会把一组音符「压扁」：
///   边上一只贴到 0 就停住、里面那几只继续走，和弦就散了。
/// - 每帧都是「快照 + delta」重算，不在当前值上累加——否则拖动会越拖越快。
fn drag_notes(
    app: &mut App,
    drag: &super::NoteDrag,
    delta: Tick,
    delta_pitch: i32,
    grid: Tick,
    clip_length: Tick,
) -> bool {
    let group = drag.group.as_slice();
    if group.is_empty() {
        return false;
    }
    app.write_project(|project| {
        let Some(clip) = project
            .tracks
            .get_mut(drag.track)
            .and_then(|track| track.clips.get_mut(drag.clip))
        else {
            return false;
        };
        match drag.mode {
            super::NoteDragMode::Move => {
                let delta_ticks = group_delta_ticks(group, delta.0, clip_length.0);
                let pitch = group_delta_pitch(group, delta_pitch);
                for item in group {
                    if let Some(note) = clip.notes.get_mut(item.index) {
                        note.at = Tick(item.at_ticks + delta_ticks);
                        note.key = (item.key + pitch).clamp(0, 127) as u8;
                    }
                }
                delta_ticks != 0 || pitch != 0
            }
            super::NoteDragMode::ResizeStart => {
                // 左端：起点跟指针走，尾巴钉在原处 —— 长度是反着算出来的。
                let Some(item) = group.first() else {
                    return false;
                };
                let (at, length) =
                    resize_start_ticks(item.at_ticks, item.length_ticks, delta, grid);
                if let Some(note) = clip.notes.get_mut(item.index) {
                    note.at = at;
                    note.length = length;
                }
                at.0 != item.at_ticks || length.0 != item.length_ticks
            }
            super::NoteDragMode::ResizeEnd => {
                // 改长只作用于抓住的那一只，其余选中的音符不动。
                let Some(item) = group.first() else {
                    return false;
                };
                let start = Tick(item.at_ticks);
                let original_end = start + Tick(item.length_ticks);
                let min_end = start + grid;
                let max_end = clip_length.max(min_end);
                let end = data::snap_tick(original_end + delta, grid).clamp(min_end, max_end);
                let length = (end - start).max(Tick(1));
                if let Some(note) = clip.notes.get_mut(item.index) {
                    note.length = length;
                }
                length.0 != item.length_ticks
            }
        }
    })
    .unwrap_or(false)
}

/// 左端改长（音符）：尾巴钉在原处，返回新的 `(起点, 长度)`。
///
/// 起点按吸附步长取整、长度反着算，所以「往右拖 = 缩短」「往左拖 = 加长」
/// 都以不动的那一头为准；起点最左到 0，最短留一个吸附步长。
fn resize_start_ticks(at_ticks: i64, length_ticks: i64, delta: Tick, grid: Tick) -> (Tick, Tick) {
    let end = Tick(at_ticks + length_ticks);
    let desired = data::snap_tick(Tick(at_ticks) + delta, grid);
    let at = desired.clamp(Tick::ZERO, (end - grid).max(Tick::ZERO));
    (at, Tick((end.0 - at.0).max(1)))
}

/// 卷帘指针 x → 工程绝对 tick。先走连续小节坐标，再由 MeterMap 反解；
/// 不能用一个固定 px/tick 比例跨过拍号变化点。
fn editor_absolute_tick_at(
    project: &core::Project,
    clip_start: Tick,
    grid_left: f32,
    zoom: f32,
    scroll: f32,
    pointer_x: f32,
) -> Tick {
    let relative_units = (pointer_x - grid_left + scroll) / zoom.max(1e-6);
    let clip_units = data::tick_to_bars(project, clip_start) * EDITOR_UNITS_PER_BAR;
    data::bars_to_ticks(
        project,
        (clip_units + relative_units) / EDITOR_UNITS_PER_BAR,
    )
}

/// 音符相对片段起点的显示位置和宽度（每小节 4 单位）。
fn editor_note_units(project: &core::Project, clip_start: Tick, note: &core::Note) -> (f32, f32) {
    let absolute = clip_start + note.at;
    let clip_bars = data::tick_to_bars(project, clip_start);
    (
        (data::tick_to_bars(project, absolute) - clip_bars) * EDITOR_UNITS_PER_BAR,
        data::tick_span_to_bars(project, absolute, note.length) * EDITOR_UNITS_PER_BAR,
    )
}

/// 片段小视图里音符的横坐标（相对时间轴原点）和宽度。
/// 音符按工程时间轴定位，不跟片段框长度或整首起始拍号缩放。
fn mini_note_px(
    project: &core::Project,
    clip_start: Tick,
    note: &core::Note,
    px_per_bar: f32,
) -> (f32, f32) {
    let absolute = clip_start + note.at;
    (
        data::tick_to_bars(project, absolute) * px_per_bar,
        (data::tick_span_to_bars(project, absolute, note.length) * px_per_bar).max(1.0),
    )
}

/// 拖动一帧的结果。`Blocked` = 候选位置跟**目标轨**上别的片段叠上了，**没写**。
enum DragOutcome {
    Applied {
        /// 这一帧落地后的起点（精确 tick）。
        start: Tick,
        /// 落地后的长度（精确 tick）。
        len: Tick,
        rebase: bool,
        /// 这一帧落在哪条轨（可能已经不是拖动开始时那条了）。
        track: core::TrackId,
    },
    Blocked,
}

/// 指针纵坐标 → 行号。`heights` 是每轨的完整高度（含展开的自动化车道）；
/// 越出上下边界时夹到第一/最后一行（拖出轨道区也能落位，比「松手落空」好用）。
fn row_at(pointer_y: f32, track_origin: f32, heights: &[f32]) -> Option<usize> {
    if heights.is_empty() {
        return None;
    }
    let mut top = track_origin;
    for (index, height) in heights.iter().enumerate() {
        if pointer_y < top + height.max(1.0) {
            return Some(index);
        }
        top += height.max(1.0);
    }
    Some(heights.len() - 1)
}

/// 时间线点击落在哪条实际轨道行；不像拖放那样把界外位置夹到最后一行。
fn lane_track_index(app: &App, pointer_y: f32, track_origin: f32) -> Option<usize> {
    let heights: Vec<f32> = app
        .project()
        .tracks
        .iter()
        .map(|track| TRACK_H + automation::track_extra_h(app, track.id))
        .collect();
    let index = row_at(pointer_y, track_origin, &heights)?;
    let top = track_origin + heights[..index].iter().sum::<f32>();
    (pointer_y >= top && pointer_y < top + heights[index]).then_some(index)
}

/// 任意轨道空白点的稳定轨道 ID 与原始时间位置。已有片段不是创建目标。
fn empty_clip_lane_point(
    app: &App,
    pos: egui::Pos2,
    track_origin: f32,
    lane_left: f32,
    bar: f32,
    bars: f32,
) -> Option<(core::TrackId, Tick)> {
    let track = app
        .project()
        .tracks
        .get(lane_track_index(app, pos.y, track_origin)?)?;
    let at = data::bars_to_ticks(
        app.project(),
        ((pos.x - lane_left + app.view.scroll_x) / bar.max(1.0)).clamp(0.0, bars),
    );
    track
        .clip_overlapping(at, at + Tick(1), None)
        .is_none()
        .then_some((track.id, at))
}

/// 指针纵坐标落在哪条轨上。
///
/// 返回的是 **`TrackId`**：行号只在当帧有效，拖动期间删轨/重排都能让它指错人。
fn drop_track_at(app: &App, pointer_y: f32, track_origin: f32) -> Option<core::TrackId> {
    let tracks = &app.project().tracks;
    let heights: Vec<f32> = tracks
        .iter()
        .map(|track| TRACK_H + automation::track_extra_h(app, track.id))
        .collect();
    let row = row_at(pointer_y, track_origin, &heights)?;
    tracks.get(row).map(|track| track.id)
}

/// 松手时该挪到哪一行：先确认这次拖动的前提还在。
///
/// 认三件事：`from` 这一行还是不是当初那条轨（按 ID）、目标行还在不在范围里、
/// 位置是不是真的变了。拖动期间那条轨被删掉（键盘快捷键）时 `from` 已经换人，
/// 照下标去挪就会搬错轨道。
///
/// 换工程的情况不靠这里兜——新工程通常复用同一批 `TrackId`，ID 检查分不出来；
/// 那一路由 `App::replace_project` 清掉 `track_drag` 保证。
pub(super) fn track_drop_target(project: &core::Project, drag: super::TrackDrag) -> Option<usize> {
    let still_same = project.tracks.get(drag.from).map(|track| track.id) == Some(drag.id);
    (still_same && drag.target != drag.from && drag.target < project.tracks.len())
        .then_some(drag.target)
}

/// 把「手势起点 + 位移 + 指针所在轨」算成候选位置并写进工程；
/// 跟目标轨上别的片段叠上就不写（片段留在最后合法位置）。
///
/// 候选值永远从手势快照重算（不在当前值上累加），所以被挡住之后往回拖能立刻出来，
/// 也不会出现「一点一点挪就穿过去了」那种穿透——挡住的帧**不 rebase**。
///
/// **全程按 tick 算**：位移 `delta` 已经吸到网格上，起止位置都是精确 tick。
/// 早先这里按整数小节重算起点和长度，P3 拆出来的半小节片段一动就会跳回小节线、
/// 长度也被撑回整小节（review 2.1）。
///
/// 跨轨就是在这里做的：从原轨摘下、按起点插进目标轨。同一个事务里的写入，
/// 所以一次拖动（不管跨了几条轨、改了长短）只占一层撤销。
/// 编排区的音频波形。按当前像素列取源文件峰值，不按片段长度拉伸采样。
///
/// 峰值缓存由音频 worker 在解码时算好；没加载完/文件缺失时画占位，
/// 不画假波形——假波形会让人以为「文件其实在响」。
fn paint_audio_waveform(
    app: &App,
    painter: &egui::Painter,
    rect: Rect,
    audio: &core::AudioClip,
    color: Color32,
    waveform_zoom: f32,
) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 || audio.is_empty() {
        return;
    }
    let center = rect.center().y;
    let amp = (rect.height() * 0.46).max(1.0);
    painter.line_segment(
        [pos2(rect.left(), center), pos2(rect.right(), center)],
        Stroke::new(0.5, alpha(color, 0.18)),
    );
    let peaks = app
        .state
        .audio
        .as_ref()
        .and_then(|audio_engine| audio_engine.peaks(&audio.path));
    let Some(peaks) = peaks else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "波形加载中…",
            fsb(8.5),
            alpha(TEXT_FAINT, 0.9),
        );
        return;
    };
    if peaks.is_empty() || audio.frames == 0 {
        return;
    }
    let columns = rect.width().round().max(1.0) as usize;
    let stroke = Stroke::new(1.0, alpha(color, 0.82));
    let frame_at = |column: usize| {
        let offset = (column as u128 * u128::from(audio.frames) / columns as u128) as u64;
        audio.source_frame.saturating_add(offset)
    };
    for column in 0..columns {
        let start = frame_at(column);
        // 每列汇总自己覆盖的整个源帧区间；列宽大于帧数时至少看一帧。
        let end = frame_at(column + 1).max(start.saturating_add(1));
        let Some((min, max)) = peaks.range(start, end) else {
            continue;
        };
        let x = rect.left() + column as f32 + 0.5;
        let top = center - (max * waveform_zoom).clamp(-1.0, 1.0) * amp;
        let bottom = center - (min * waveform_zoom).clamp(-1.0, 1.0) * amp;
        painter.line_segment([pos2(x, top), pos2(x, bottom.max(top + 0.5))], stroke);
    }
    if waveform_zoom != 1.0 {
        painter.text(
            pos2(rect.right() - 1.0, rect.bottom() - 1.0),
            Align2::RIGHT_BOTTOM,
            format!("×{waveform_zoom}"),
            fsb(7.0),
            alpha(TEXT_FAINT, 0.7),
        );
    }
}

fn apply_clip_drag(
    project: &mut core::Project,
    drag: &super::ClipDrag,
    delta: Tick,
    target_track: core::TrackId,
    grid: Tick,
) -> DragOutcome {
    let Some((ti, ci)) = project.clip_index(core::ClipRef {
        track: drag.track,
        clip: drag.id,
    }) else {
        return DragOutcome::Blocked;
    };
    let audio = project.tracks[ti].clips[ci].audio.clone();
    // 两端的缩放下限：吸附开启时是一格，关闭时保留 1 tick 的自由精度；
    // 同时不超过现在的长度——本来就更短的块不该被「缩放」反过来撑大。
    let min_len = grid.0.max(1).min(drag.len_tick.0.max(1));
    // 工程上限（`MAX_PROJECT_BARS`）按完整拍号表换算。
    let max_tick = project
        .meter
        .bar_start(core::MAX_PROJECT_BARS)
        .map(|tick| tick.0)
        .unwrap_or(i64::MAX);
    let (start, mut length, mut rebase) = match drag.mode {
        super::NoteDragMode::Move => {
            // 长度原样保留，只有起点动；不夹在工程长度里（拖出末尾就自动延长工程）。
            let desired = drag.start_tick + delta;
            let start = Tick(desired.0.clamp(0, (max_tick - drag.len_tick.0).max(0)));
            (start, drag.len_tick, start != desired)
        }
        super::NoteDragMode::ResizeStart => {
            // 左端：右沿钉在**精确位置**上，长度反着算。
            let end = drag.start_tick + drag.len_tick;
            let desired = drag.start_tick + delta;
            let start = Tick(desired.0.clamp(0, (end.0 - min_len).max(0)));
            (start, end - start, start != desired)
        }
        super::NoteDragMode::ResizeEnd => {
            // 右端：左沿钉住，右沿跟着走。
            let desired = drag.start_tick + drag.len_tick + delta;
            let end = Tick(desired.0.clamp(drag.start_tick.0 + min_len, max_tick));
            (drag.start_tick, end - drag.start_tick, end != desired)
        }
    };
    // 音频片段进了 MIDI 轨：不允许。轨道类型不会因为拖一下就变。
    let Some(dest_index) = project.track_index(target_track) else {
        return DragOutcome::Blocked;
    };
    if project.tracks[dest_index].is_audio() != audio.is_some() {
        return DragOutcome::Blocked;
    }
    // 音频的左右裁剪改的是源文件帧，不是 tick 长度；长度只是帧数在时间轴上的投影。
    let mut audio = audio;
    if let Some(patch) = &mut audio {
        if patch.is_empty() {
            // 空白区域没有源帧，左右把手直接改时间线长度。
            let half = Tick(length.0 / 2);
            patch.fade_in = patch.fade_in.clamp(Tick::ZERO, half);
            patch.fade_out = patch.fade_out.clamp(Tick::ZERO, half);
        } else {
            let rate = f64::from(patch.sample_rate.max(1));
            let file_frames = if patch.file_frames == 0 {
                patch.source_frame.saturating_add(patch.frames)
            } else {
                patch.file_frames
            };
            match drag.mode {
                super::NoteDragMode::Move => {}
                super::NoteDragMode::ResizeStart => {
                    // 右沿钉住，左沿往左拉 = 从源文件更早的位置开始。
                    let delta_sec = project.tempo.tick_to_sec(start)
                        - project.tempo.tick_to_sec(drag.start_tick);
                    let delta_frames = (delta_sec * rate).round() as i64;
                    let source = patch.source_frame as i64 + delta_frames;
                    let frames = patch.frames as i64 - delta_frames;
                    if source < 0 || frames < 1 || frames > file_frames as i64 {
                        return DragOutcome::Blocked;
                    }
                    patch.source_frame = source as u64;
                    patch.frames = frames as u64;
                }
                super::NoteDragMode::ResizeEnd => {
                    let end = start + length;
                    let wanted = ((project.tempo.tick_to_sec(end)
                        - project.tempo.tick_to_sec(start))
                        * rate)
                        .round() as i64;
                    let max_frames = (file_frames.saturating_sub(patch.source_frame)) as i64;
                    if wanted < 1 || max_frames < 1 {
                        return DragOutcome::Blocked;
                    }
                    let frames = wanted.min(max_frames);
                    if frames != wanted {
                        // 源文件到头了：右沿停在源文件末尾，长度按实际帧数回算。
                        let end_tick = project
                            .tempo
                            .sec_to_tick_f(project.tempo.tick_to_sec(start) + frames as f64 / rate);
                        let end_tick = Tick(end_tick.round() as i64);
                        length = (end_tick - start).max(Tick(1));
                        rebase = true;
                    }
                    patch.frames = frames as u64;
                }
            }
            if patch.source_frame.saturating_add(patch.frames) > file_frames {
                return DragOutcome::Blocked;
            }
            // 片段在时间轴上占的长度永远由「帧数 ÷ 采样率」换算回来：
            // 跨到另一个速度段后，同样一段采样占的 tick 会变，视觉长度必须跟着变。
            let end_tick = project
                .tempo
                .sec_to_tick_f(project.tempo.tick_to_sec(start) + patch.frames as f64 / rate);
            let actual = (Tick(end_tick.round() as i64) - start).max(Tick(1));
            if actual != length {
                length = actual;
                rebase = true;
            }
            // 缩短片段后，原淡入淡出不能超过新长度的一半，否则存盘再读会被校验拒绝。
            let half = Tick(length.0 / 2);
            patch.fade_in = patch.fade_in.clamp(Tick::ZERO, half);
            patch.fade_out = patch.fade_out.clamp(Tick::ZERO, half);
        }
    }
    let end = start + length;
    // 同轨禁止重叠：**挡住**而不是挤开邻居（P2 的出口方案 A）。
    // 查的是**目标轨**：跨轨拖动时挡住它的是新轨上的邻居，不是原来那条轨的。
    if project.tracks[dest_index]
        .clip_overlapping(start, end, Some(drag.id))
        .is_some()
    {
        return DragOutcome::Blocked;
    }

    if dest_index != ti {
        // 跨轨：先摘下来、改好起点，再按起点插进目标轨。
        // 每轨按 `start` 有序是好几处的隐含前提（`duplicate_clip` 找下一块、
        // refs 回退找相邻块），所以插进去要挑位置，不能一律 push。
        let mut clip = project.tracks[ti].clips.remove(ci);
        clip.start = start;
        clip.length = length;
        clip.audio = audio;
        // 摘下之后目标轨的下标可能变了（目标在原轨后面时前移一格），重新查。
        let Some(dest_index) = project.track_index(target_track) else {
            return DragOutcome::Blocked;
        };
        let dest = &mut project.tracks[dest_index];
        let insert_at = dest
            .clips
            .iter()
            .position(|other| other.start > start)
            .unwrap_or(dest.clips.len());
        dest.clips.insert(insert_at, clip);
    } else if let Some(clip) = project.tracks[ti].clips.get_mut(ci) {
        clip.start = start;
        clip.length = length;
        clip.audio = audio;
    }
    // 工程长度只由**正在拖的这一块**决定，而且**只增不减**：
    // - 拖回来的内容不往回缩（要缩短改长度字段）——缩回去等于替用户改一个
    //   他已经看见变过的数字；
    // - 别的片段落在范围外是用户手动缩短的结果，不该被一次无关的拖动撑回来。
    //
    // 自动延长只在**真的越界**时发生，判断看片段实际终点 tick：拿
    // `project_bars`（向上取整的显示值）无条件回写，等于「拍号改成 6/8、
    // 长度 10.67 小节」之后，一次没越界的拖动就把工程偷偷撑到 11 小节。
    if end > project.length {
        // 工程长度字段本身是整小节，按连续小节坐标向上取整；只增不减。
        let end_bars = data::tick_to_bars(project, end).ceil().max(1.0) as usize;
        let length_bars = data::drag_length_bars(data::project_bars(project), end_bars) as i64;
        // 必须走 `set_length`：循环区间要跟着新长度走，否则声音会停在旧循环上
        // （实机：延长到 12 小节，播放还在 10 小节回绕）。
        if let Some(length) = project.meter.bar_start(length_bars) {
            project.set_length(length);
        }
    }
    DragOutcome::Applied {
        start,
        len: length,
        rebase,
        track: target_track,
    }
}

/// 横条（音符 / 片段）两端的抓边判定：`Some` 表示抓在端上要改长，
/// `None` 表示抓在中间、整条挪。
///
/// 判定带按条宽收缩：默认缩放下一个 1/16 音符只有七八个点宽，
/// 固定 7 点会把整条吃掉 —— 那样又变成「怎么抓都在改长」。
fn edge_grab(rect: Rect, x: f32) -> Option<super::NoteDragMode> {
    let edge = (rect.width() / 3.0).clamp(2.0, 6.0);
    if x <= rect.left() + edge {
        Some(super::NoteDragMode::ResizeStart)
    } else if x >= rect.right() - edge {
        Some(super::NoteDragMode::ResizeEnd)
    } else {
        None
    }
}

/// 标尺下沿的循环括号：两端把手改区间，中间拖动整体平移。
///
/// 括号只在工程有 `loop_range` 时出现。拖动不重建引擎
/// （`App::set_loop_range` 只写原子量），所以每帧都能更新，手感和推子一样跟手。
/// 标尺的几何与画笔。参数一多就没人记得住顺序，打包成一个只读结构。
struct RulerView<'a> {
    lane_p: &'a egui::Painter,
    left: f32,
    right: f32,
    bar: f32,
    scroll: f32,
    ruler: Rect,
}

fn loop_brace(app: &mut App, ui: &mut Ui, view: &RulerView) {
    let RulerView {
        lane_p,
        left: lane_left,
        right: lane_right,
        bar,
        scroll,
        ruler,
    } = *view;
    let Some((start, end)) = app.project().loop_range else {
        app.view.loop_drag = None;
        return;
    };
    let strip = Rect::from_min_max(
        pos2(lane_left, ruler.bottom() - LOOP_STRIP_H),
        pos2(lane_right, ruler.bottom()),
    );
    let x0 = lane_left + data::tick_to_bars(app.project(), start) * bar - scroll;
    let x1 = lane_left + data::tick_to_bars(app.project(), end) * bar - scroll;
    let brace = Rect::from_min_max(
        pos2(x0.max(lane_left), strip.top()),
        pos2(x1.min(lane_right), strip.bottom()),
    );

    // 底条常驻，区间块跟着循环开关亮/暗：关掉循环时位置仍然看得见。
    lane_p.rect_filled(strip, CornerRadius::ZERO, rgba(0x000000, 0.25));
    let alpha = if app.state.loop_on { 0.55 } else { 0.22 };
    lane_p.rect_filled(brace, CornerRadius::same(2), rgba(0xf08a3e, alpha));

    // 命中区：先注册整块，再注册两端把手 —— 后注册的在上层，
    // 否则把手永远被整块的拖动吃掉。
    let handle_w = (brace.width() / 3.0).clamp(3.0, 7.0);
    let body_resp = ui.interact(brace, ui.scope_id().with("loop_body"), Sense::drag());
    let start_handle = Rect::from_min_max(brace.min, pos2(brace.left() + handle_w, brace.bottom()));
    let end_handle = Rect::from_min_max(pos2(brace.right() - handle_w, brace.top()), brace.max);
    #[cfg(test)]
    crate::probe::record_loop_brace(brace, start_handle, end_handle);
    let left_resp = ui.interact(
        start_handle,
        ui.scope_id().with("loop_start"),
        Sense::drag(),
    );
    let right_resp = ui.interact(end_handle, ui.scope_id().with("loop_end"), Sense::drag());

    let bars_total = data::project_bars(app.project()) as i64;
    for (resp, mode) in [
        (&left_resp, super::LoopDragMode::Start),
        (&right_resp, super::LoopDragMode::End),
        (&body_resp, super::LoopDragMode::Move),
    ] {
        let Some(ptr) = resp.interact_pointer_pos() else {
            if resp.dragged_by(egui::PointerButton::Primary) {
                ui.ctx().request_repaint();
            }
            continue;
        };
        let bar_at = |x: f32| (x - lane_left + scroll) / bar.max(1e-6);
        if resp.hovered() || resp.dragged_by(egui::PointerButton::Primary) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if resp.drag_started_by(egui::PointerButton::Primary) {
            // 循环区间每帧已经通过 `set_loop_range` 实时下发，收尾只推参数，不重建。
            app.begin_gesture(super::GestureKind::Realtime);
            app.view.loop_drag = Some(super::LoopDrag {
                mode,
                anchor_bar: bar_at(ptr.x),
                start,
                end,
            });
        }
        if resp.dragged_by(egui::PointerButton::Primary)
            && let Some(drag) = app.view.loop_drag
            && drag.mode == mode
        {
            // 位移永远相对「按下时的小节位置」取整，不在每帧结果上累加。
            let delta_bars = (bar_at(ptr.x) - drag.anchor_bar).round() as i64;
            let shifted = |tick: Tick| {
                let bar = app.project().meter.bar_index_at(tick) + delta_bars;
                app.project().meter.bar_start(bar.max(0)).unwrap_or(tick)
            };
            match mode {
                super::LoopDragMode::Start => {
                    let max_start = app
                        .project()
                        .meter
                        .bar_start((bars_total - 1).max(0))
                        .unwrap_or(drag.start);
                    app.set_loop_range(shifted(drag.start).min(max_start), drag.end);
                }
                super::LoopDragMode::End => {
                    let max_end = app
                        .project()
                        .meter
                        .bar_start(bars_total)
                        .unwrap_or(drag.end);
                    app.set_loop_range(drag.start, shifted(drag.end).min(max_end));
                }
                super::LoopDragMode::Move => {
                    let start_bar = app.project().meter.bar_index_at(drag.start);
                    let end_bar = app.project().meter.bar_index_at(drag.end);
                    let len_bars = (end_bar - start_bar).max(1);
                    let target_bar =
                        (start_bar + delta_bars).clamp(0, (bars_total - len_bars).max(0));
                    if let (Some(new_start), Some(new_end)) = (
                        app.project().meter.bar_start(target_bar),
                        app.project().meter.bar_start(target_bar + len_bars),
                    ) {
                        app.set_loop_range(new_start, new_end);
                    }
                }
            }
            ui.ctx().request_repaint();
        }
    }
    if !ui.input(|i| i.pointer.primary_down()) && app.view.loop_drag.take().is_some() {
        // 循环括号松手：区间真变了才记一层。
        app.commit_gesture();
    }
}

/// 「添加 MIDI 轨 / 添加音频轨」共用的小按钮。
fn add_track_button(ui: &mut Ui, p: &egui::Painter, rect: Rect, id: &str, label: &str) -> bool {
    let resp = ui.interact(rect, ui.scope_id().with(id), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let plus = Rect::from_min_size(
        pos2(rect.left() + 9.0, rect.center().y - 6.5),
        Vec2::splat(13.0),
    );
    p.rect_stroke(
        plus,
        CornerRadius::same(3),
        Stroke::new(1.0, BORDER_HI),
        egui::StrokeKind::Inside,
    );
    icons::draw(p, icons::Icon::Plus, plus.shrink(2.5), TEXT_FAINT);
    text(
        p,
        pos2(plus.right() + 5.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        f(10.0),
        if resp.hovered() { TEXT } else { TEXT_FAINT },
        0.0,
    );
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一条轨，片段按 `(片段 id, 起始小节, 长度小节)` 摆好；工程长度 8 小节。
    fn project_with_clips(spec: &[(u64, i64, i64)]) -> core::Project {
        let mut project =
            core::Project::new(120.0, motiflow_core::time::TimeSignature::new(4, 4), 8);
        project.tracks.push(core::Track::new(
            core::TrackId(1),
            "T",
            core::Instrument::Unloaded,
        ));
        for (id, start_bar, len_bars) in spec {
            // 片段走真正的入口，不自己 push（架构测试也盯着这一条）。
            edit::clips::add_clip(
                &mut project,
                core::TrackId(1),
                core::Clip::new(
                    core::ClipId(*id),
                    "c",
                    Tick(start_bar * 4 * PPQ),
                    Tick(len_bars * 4 * PPQ),
                ),
            )
            .expect("测试用的片段互不重叠");
        }
        project
    }

    fn clip_drag(
        clip: core::ClipId,
        mode: super::super::NoteDragMode,
        start_tick: i64,
        len_tick: i64,
    ) -> super::super::ClipDrag {
        super::super::ClipDrag {
            id: clip,
            track: core::TrackId(1),
            origin: core::TrackId(1),
            mode,
            start_pointer: pos2(0.0, 0.0),
            start_tick: Tick(start_tick),
            len_tick: Tick(len_tick),
            changed: false,
            conflict: false,
        }
    }

    /// 吸附网格：1/16 = 240 tick。
    const GRID: i64 = PPQ / 4;

    /// 4/4 工程的常规调用：位移按小节给，网格 1/16。
    fn drag_by(
        project: &mut core::Project,
        drag: &super::super::ClipDrag,
        delta_bars: i64,
        target: core::TrackId,
    ) -> DragOutcome {
        let bar = 4 * PPQ;
        apply_clip_drag(project, drag, Tick(delta_bars * bar), target, Tick(GRID))
    }

    /// 两条轨、各自一块 1 小节片段（`[(轨 id, 片段 id, 起始小节)]`）。
    fn project_with_two_tracks(spec: &[(u64, u64, i64)]) -> core::Project {
        let mut project =
            core::Project::new(120.0, motiflow_core::time::TimeSignature::new(4, 4), 8);
        for (track_id, clip_id, start_bar) in spec {
            let track_id = core::TrackId(*track_id);
            if project.track(track_id).is_none() {
                project
                    .tracks
                    .push(core::Track::new(track_id, "T", core::Instrument::Unloaded));
            }
            edit::clips::add_clip(
                &mut project,
                track_id,
                core::Clip::new(
                    core::ClipId(*clip_id),
                    "c",
                    Tick(start_bar * 4 * PPQ),
                    Tick(4 * PPQ),
                ),
            )
            .expect("测试用的片段互不重叠");
        }
        project
    }

    #[test]
    fn dragging_onto_a_neighbour_is_blocked_and_writes_nothing() {
        let mut project = project_with_clips(&[(1, 0, 1), (2, 1, 1)]);
        let before = project.tracks[0].clips[0].clone();
        let drag = clip_drag(
            core::ClipId(1),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );

        // 往右挪一小节：[0,1) → [1,2)，正好压在第二块身上。
        let outcome = drag_by(&mut project, &drag, 1, core::TrackId(1));

        assert!(matches!(outcome, DragOutcome::Blocked));
        assert_eq!(project.tracks[0].clips[0], before, "挡住时一个 tick 都不写");
        assert_eq!(data::project_bars(&project), 8, "挡住也不该顺手撑长工程");
    }

    #[test]
    fn dragging_back_out_of_the_conflict_applies_again() {
        let mut project = project_with_clips(&[(1, 0, 1), (2, 1, 1)]);
        let drag = clip_drag(
            core::ClipId(1),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );

        assert!(matches!(
            drag_by(&mut project, &drag, 1, core::TrackId(1)),
            DragOutcome::Blocked
        ));
        // 候选值永远从手势起点重算：往回拖一帧就出来，不会卡死。
        assert!(matches!(
            drag_by(&mut project, &drag, 0, core::TrackId(1)),
            DragOutcome::Applied { .. }
        ));
    }

    #[test]
    fn touching_edges_are_not_a_conflict() {
        let bar = 4 * PPQ;
        let mut project = project_with_clips(&[(1, 0, 1), (2, 3, 1)]);
        let drag = clip_drag(
            core::ClipId(1),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );

        // [0,1) → [2,3)：右沿正好贴住第二块 [3,4) 的左沿，不算重叠。
        assert!(matches!(
            drag_by(&mut project, &drag, 2, core::TrackId(1)),
            DragOutcome::Applied { .. }
        ));
        assert_eq!(project.tracks[0].clips[0].start, Tick(2 * bar));
    }

    /// 拍号不是 4/4 时，工程长度往往不是整数小节：显示用的整格数（向上取整）
    #[test]
    fn dragging_past_the_end_uses_the_meter_map_for_the_new_length() {
        let mut project = project_with_clips(&[(1, 0, 1)]);
        let change = Tick(4 * 3840);
        project
            .meter
            .insert(change, motiflow_core::time::TimeSignature::new(6, 8));
        project.set_length(project.meter.bar_start(6).unwrap());
        let drag = clip_drag(
            core::ClipId(1),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );
        let target = project.meter.bar_start(5).unwrap();

        let outcome = apply_clip_drag(&mut project, &drag, target, core::TrackId(1), Tick(GRID));

        assert!(matches!(outcome, DragOutcome::Applied { .. }));
        assert_eq!(project.tracks[0].clips[0].start, target);
        assert_eq!(project.tracks[0].clips[0].end(), Tick(22080));
        assert_eq!(project.length, project.meter.bar_start(7).unwrap());
        assert_eq!(project.length, Tick(24000));
    }

    /// 不能当成真实长度写回去，否则一次**没越界**的拖动会把工程悄悄撑大半格。
    #[test]
    fn a_drag_that_stays_inside_does_not_normalize_a_non_integer_bar_length() {
        let mut project = project_with_clips(&[(1, 0, 1)]);
        project.meter =
            motiflow_core::time::MeterMap::constant(motiflow_core::time::TimeSignature::new(6, 8));
        // 8 小节 4/4 = 30720 tick，在 6/8 里是 10.67 小节。
        let before = project.length;
        assert_eq!(before, Tick(30720));
        assert_eq!(data::project_bars(&project), 11, "显示上是 11 个整格");

        let bar = project.meter.ts_at(Tick::ZERO).ticks_per_bar();
        let drag = clip_drag(
            core::ClipId(1),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );
        // 往右挪一小节（6/8 的 2880 tick）：终点 3840 + 2880 还在工程里。
        assert!(matches!(
            apply_clip_drag(&mut project, &drag, Tick(bar), core::TrackId(1), Tick(GRID)),
            DragOutcome::Applied { .. }
        ));

        assert_eq!(project.length, before, "没拖出末尾，长度一个 tick 都不许动");

        // 真的拖出末尾才延长：终点 30720 + 3840 = 34560 = 12 个 6/8 小节。
        assert!(matches!(
            apply_clip_drag(
                &mut project,
                &drag,
                Tick(before.0),
                core::TrackId(1),
                Tick(GRID)
            ),
            DragOutcome::Applied { .. }
        ));
        assert_eq!(project.length, Tick(12 * bar));
    }

    // ------------------------------------------------- 卷帘的时间轴（小节相位）

    /// 片段不在小节线上时，卷帘的网格必须跟着**工程小节**走，而不是把片段起点
    /// 当小节线。实机：片段拖到 1/16 的偏移后，卷帘的小节线和音轨对不上。
    #[test]
    fn the_roll_grid_stays_on_project_bars_when_a_clip_is_off_grid() {
        let project = project_with_clips(&[]);
        let bar = 4 * PPQ;
        // 片段起点 = 第 4 小节（下标 3）再往右一格 1/16（240 tick）。
        let start = Tick(3 * bar + PPQ / 4);
        let start_units = data::tick_to_bars(&project, start) * EDITOR_UNITS_PER_BAR;
        let phase = start_units - 3.0 * EDITOR_UNITS_PER_BAR;
        assert!((phase - 0.25).abs() < 1e-6);

        // 每小节 4 个显示单位；下一条线 3.75，上一条 -0.25。
        let line = |local_bar: i32| local_bar as f32 * EDITOR_UNITS_PER_BAR - phase;
        assert!((line(1) - 3.75).abs() < 1e-4);
        assert!((line(0) + 0.25).abs() < 1e-4);
        assert!((line(2) - 7.75).abs() < 1e-4);

        // 起点正好在小节上时相位为 0，第一条线就在片段起点。
        let aligned = Tick(2 * bar);
        let aligned_units = data::tick_to_bars(&project, aligned) * EDITOR_UNITS_PER_BAR;
        assert_eq!(aligned_units, 8.0);
    }

    /// 小视图里音符按时间轴比例摆：片段长短变了，音符位置和宽度一个像素都不动。
    #[test]
    fn mini_view_notes_do_not_scale_with_the_clip_length() {
        let bar_ticks = 4 * PPQ;
        let px_per_bar = 120.0;
        let note = core::Note {
            at: Tick(2 * bar_ticks),
            key: 60,
            velocity: 100,
            length: Tick(960),
        };

        let (x, w) = mini_note_px(&project_with_clips(&[]), Tick::ZERO, &note, px_per_bar);
        assert!((x - 240.0).abs() < 1e-3, "第 2 小节处的音符在 240px");
        assert!((w - 30.0).abs() < 1e-3, "1/4 小节长的音符就是 30px");

        // 片段整体右移一小节：音符跟着右移一小节，宽度不变（不随片段长度伸缩）。
        let (x2, w2) = mini_note_px(&project_with_clips(&[]), Tick(bar_ticks), &note, px_per_bar);
        assert!((x2 - 360.0).abs() < 1e-3);
        assert_eq!(w, w2);
    }

    #[test]
    fn mini_notes_and_editor_pointer_follow_meter_changes() {
        let mut project = project_with_clips(&[]);
        let change = Tick(4 * 4 * PPQ);
        project
            .meter
            .insert(change, motiflow_core::time::TimeSignature::new(6, 8));
        let clip_start = change - Tick(2 * PPQ);
        let note = core::Note {
            at: Tick(2 * PPQ),
            key: 60,
            velocity: 100,
            length: Tick(6 * 480),
        };

        let (x, width) = mini_note_px(&project, clip_start, &note, 120.0);
        assert!((x - 480.0).abs() < 1e-3, "变化点在工程第 4 小节线上");
        assert!((width - 120.0).abs() < 1e-3, "音符横跨一个完整 6/8 小节");

        let at_change = editor_absolute_tick_at(&project, clip_start, 40.0, 100.0, 0.0, 240.0);
        assert_eq!(at_change, change, "片段后 2 个显示单位 = 半个小节");
        let half_six_eight = editor_absolute_tick_at(&project, clip_start, 40.0, 100.0, 0.0, 440.0);
        assert_eq!(half_six_eight, change + Tick(3 * 480));
    }

    /// 缩短片段只改 `clip.length`：音符一个 tick 都不许动。
    /// 越界音符变静音是调度层的事，数据必须原样留着（拖长片段就回来）。
    #[test]
    fn resizing_a_clip_keeps_every_note_untouched() {
        let bar = 4 * PPQ;
        let mut project = project_with_clips(&[(1, 0, 2)]);
        let at = core::ClipRef {
            track: core::TrackId(1),
            clip: core::ClipId(1),
        };
        let notes = vec![
            core::Note {
                at: Tick::ZERO,
                key: 60,
                velocity: 100,
                length: Tick(3 * bar),
            },
            core::Note {
                at: Tick(6 * bar),
                key: 62,
                velocity: 100,
                length: Tick(bar),
            },
        ];
        edit::clips::replace_notes(&mut project, at, notes.clone()).unwrap();

        // 右端往回缩一小节。
        let drag = clip_drag(
            core::ClipId(1),
            super::super::NoteDragMode::ResizeEnd,
            0,
            8 * PPQ,
        );
        assert!(matches!(
            drag_by(&mut project, &drag, -1, core::TrackId(1)),
            DragOutcome::Applied { .. }
        ));

        let clip = project.clip(at).unwrap();
        assert_eq!(clip.length, Tick(bar));
        assert_eq!(clip.notes, notes, "缩短片段不许动音符");
    }

    #[test]
    fn resize_that_grows_into_the_neighbour_is_blocked() {
        let bar = 4 * PPQ;
        let mut project = project_with_clips(&[(1, 0, 1), (2, 2, 1)]);
        let drag = clip_drag(
            core::ClipId(1),
            super::super::NoteDragMode::ResizeEnd,
            0,
            4 * PPQ,
        );

        // 右端从 1 小节拉到 3 小节：会吃掉第二块。
        assert!(matches!(
            drag_by(&mut project, &drag, 2, core::TrackId(1)),
            DragOutcome::Blocked
        ));
        assert_eq!(project.tracks[0].clips[0].length, Tick(bar));
        // 拉到 2 小节（正好贴住）可以。
        assert!(matches!(
            drag_by(&mut project, &drag, 1, core::TrackId(1)),
            DragOutcome::Applied { .. }
        ));
        assert_eq!(project.tracks[0].clips[0].length, Tick(2 * bar));
    }

    // ------------------------------------------------- 非整小节（review 2.1）

    /// 第 1 轨一块 1 小节片段，在 1/2 小节处拆开；返回工程和右半块的引用。
    /// 第 2 轨上另有一块（第 5 小节起），用来测跨轨。
    fn project_with_a_split_bar() -> (core::Project, core::ClipRef) {
        let bar = 4 * PPQ;
        let mut project = project_with_two_tracks(&[(1, 10, 0), (2, 20, 4)]);
        let left = core::ClipRef {
            track: core::TrackId(1),
            clip: core::ClipId(10),
        };
        edit::clips::split_clip(&mut project, left, Tick(bar / 2), core::ClipId(11))
            .expect("切成两块");
        (
            project,
            core::ClipRef {
                track: core::TrackId(1),
                clip: core::ClipId(11),
            },
        )
    }

    /// 拆分出来的半小节块，只做垂直跨轨（水平位移 0）：起点和长度一个 tick 都不许动。
    /// 早先这里按整数小节重算，`[1920, 3840)` 会被挪成 `[0, 3840)`（review 2.1 的复现）。
    #[test]
    fn a_half_bar_clip_keeps_its_position_on_a_vertical_drag() {
        let bar = 4 * PPQ;
        let (mut project, right) = project_with_a_split_bar();
        let drag = clip_drag(
            core::ClipId(11),
            super::super::NoteDragMode::Move,
            bar / 2,
            bar / 2,
        );

        let outcome = apply_clip_drag(
            &mut project,
            &drag,
            Tick::ZERO,
            core::TrackId(2),
            Tick(GRID),
        );

        assert!(matches!(outcome, DragOutcome::Applied { .. }));
        let moved = project
            .track(core::TrackId(2))
            .and_then(|track| track.clip(right.clip))
            .expect("换了条轨，ID 不变");
        assert_eq!(moved.start, Tick(bar / 2), "纯垂直跨轨不能移动起点");
        assert_eq!(moved.length, Tick(bar / 2), "长度也不能被撑成整小节");
    }

    /// 半小节块按网格步长挪：位移 = 1/16，起点跟着走一格，长度不变。
    #[test]
    fn a_half_bar_clip_moves_by_grid_steps() {
        let bar = 4 * PPQ;
        let (mut project, right) = project_with_a_split_bar();
        let drag = clip_drag(
            core::ClipId(11),
            super::super::NoteDragMode::Move,
            bar / 2,
            bar / 2,
        );

        assert!(matches!(
            apply_clip_drag(
                &mut project,
                &drag,
                Tick(GRID),
                core::TrackId(1),
                Tick(GRID)
            ),
            DragOutcome::Applied { .. }
        ));

        let clip = project.clip(right).unwrap();
        assert_eq!(clip.start, Tick(bar / 2 + GRID));
        assert_eq!(clip.length, Tick(bar / 2));
    }

    /// 左右两半原本首尾相接：右半原地不动不该被自己另一半挡住。
    /// 早先把右半撑成整小节之后，这一步会误判成重叠。
    #[test]
    fn a_split_half_does_not_conflict_with_its_sibling() {
        let bar = 4 * PPQ;
        let (mut project, _) = project_with_a_split_bar();
        let drag = clip_drag(
            core::ClipId(11),
            super::super::NoteDragMode::Move,
            bar / 2,
            bar / 2,
        );

        assert!(
            matches!(
                apply_clip_drag(
                    &mut project,
                    &drag,
                    Tick::ZERO,
                    core::TrackId(1),
                    Tick(GRID)
                ),
                DragOutcome::Applied { .. }
            ),
            "原地不动不该被判成和左半重叠"
        );
    }

    /// 两端缩放钉住的那一头是精确 tick，不会被切回小节线。
    #[test]
    fn resize_keeps_the_fixed_edge_exact_on_a_split_clip() {
        let bar = 4 * PPQ;
        let (mut project, right) = project_with_a_split_bar();

        // 右端往左拖一格：左沿仍在 1920。
        let drag = clip_drag(
            core::ClipId(11),
            super::super::NoteDragMode::ResizeEnd,
            bar / 2,
            bar / 2,
        );
        assert!(matches!(
            apply_clip_drag(
                &mut project,
                &drag,
                Tick(-GRID),
                core::TrackId(1),
                Tick(GRID)
            ),
            DragOutcome::Applied { .. }
        ));
        let clip = project.clip(right).unwrap();
        assert_eq!(clip.start, Tick(bar / 2), "左沿钉住");
        assert_eq!(clip.length, Tick(bar / 2 - GRID));

        // 左端往右拖一格：右沿仍在 3840。
        let drag = clip_drag(
            core::ClipId(11),
            super::super::NoteDragMode::ResizeStart,
            bar / 2,
            bar / 2,
        );
        assert!(matches!(
            apply_clip_drag(
                &mut project,
                &drag,
                Tick(GRID),
                core::TrackId(1),
                Tick(GRID)
            ),
            DragOutcome::Applied { .. }
        ));
        let clip = project.clip(right).unwrap();
        assert_eq!(clip.start, Tick(bar / 2 + GRID));
        assert_eq!(clip.start.0 + clip.length.0, bar, "右沿钉在精确位置");
    }

    // ---------------------------------------------------------------- 跨轨拖动

    /// 指针行号是跨轨拖动和轨道重排共用的落点判定：夹边界的行为写死在这里。
    #[test]
    fn row_at_clamps_to_the_nearest_row() {
        let origin = 100.0;
        let heights = [TRACK_H; 3];
        // 第一行正中、第二行正中。
        assert_eq!(row_at(origin + TRACK_H * 0.5, origin, &heights), Some(0));
        assert_eq!(row_at(origin + TRACK_H * 1.5, origin, &heights), Some(1));
        // 行边界上算下面那一行。
        assert_eq!(row_at(origin + TRACK_H, origin, &heights), Some(1));
        // 拖到第一行上面 / 最后一行下面：夹到两头，不落空。
        assert_eq!(row_at(origin - 500.0, origin, &heights), Some(0));
        assert_eq!(row_at(origin + TRACK_H * 9.0, origin, &heights), Some(2));
        // 一条轨都没有时没有行可落。
        assert_eq!(row_at(origin, origin, &[]), None);
        // 展开自动化车道的行更高：指针落在车道里仍算这条轨。
        let tall = [TRACK_H + automation::AUTO_H, TRACK_H];
        assert_eq!(row_at(origin + TRACK_H + 10.0, origin, &tall), Some(0));
        assert_eq!(row_at(origin + tall[0] + 10.0, origin, &tall), Some(1));
    }

    #[test]
    fn moving_a_clip_to_another_track_keeps_its_notes_and_id() {
        let mut project = project_with_two_tracks(&[(1, 10, 0), (2, 20, 4)]);
        let at = core::ClipRef {
            track: core::TrackId(1),
            clip: core::ClipId(10),
        };
        let notes = vec![core::Note {
            at: Tick(0),
            key: 60,
            velocity: 100,
            length: Tick(480),
        }];
        project.clip_mut(at).unwrap().notes = notes.clone();
        let drag = clip_drag(
            core::ClipId(10),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );

        let outcome = apply_clip_drag(
            &mut project,
            &drag,
            Tick::ZERO,
            core::TrackId(2),
            Tick(GRID),
        );

        assert!(matches!(outcome, DragOutcome::Applied { .. }));
        assert_eq!(
            project.track(core::TrackId(1)).unwrap().clips.len(),
            0,
            "原轨上已经不剩这块"
        );
        let moved = project
            .track(core::TrackId(2))
            .unwrap()
            .clip(core::ClipId(10))
            .expect("ID 不变，换了条轨");
        assert_eq!(moved.notes, notes, "跨轨只是搬家，内容一个 tick 都不动");
        assert_eq!(moved.start, Tick::ZERO);
    }

    #[test]
    fn cross_track_move_reports_source_and_target() {
        let mut project = project_with_two_tracks(&[(1, 10, 0), (2, 20, 4)]);
        let drag = clip_drag(
            core::ClipId(10),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );

        let outcome = apply_clip_drag(
            &mut project,
            &drag,
            Tick::ZERO,
            core::TrackId(2),
            Tick(GRID),
        );

        // 调用方靠这个字段把 `ClipDrag::track` 和编辑目标一起挪过去；
        // 报错了它们就还指着原轨，下一帧解析不到自己、拖动当场断掉。
        assert!(matches!(
            outcome,
            DragOutcome::Applied {
                track: core::TrackId(2),
                ..
            }
        ));
    }

    #[test]
    fn cross_track_drop_rejects_overlap() {
        let bar = 4 * PPQ;
        let mut project = project_with_two_tracks(&[(1, 10, 0), (2, 20, 1)]);
        let before = project.clone();
        let drag = clip_drag(
            core::ClipId(10),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );

        // 目标轨第 1 小节上已经有一块：挡住，两条轨都不许动。
        let outcome = apply_clip_drag(&mut project, &drag, Tick(bar), core::TrackId(2), Tick(GRID));

        assert!(matches!(outcome, DragOutcome::Blocked));
        assert_eq!(project, before, "挡住时一个 tick 都不写，也不换轨");
    }

    #[test]
    fn cross_track_move_keeps_the_track_sorted_by_start() {
        let bar = 4 * PPQ;
        let mut project = project_with_two_tracks(&[(1, 10, 0), (2, 20, 0), (2, 21, 4)]);
        let drag = clip_drag(
            core::ClipId(10),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );

        // 拖到第 2 小节：目标轨上 [0,1) 和 [4,5) 都在，插进中间。
        assert!(matches!(
            apply_clip_drag(
                &mut project,
                &drag,
                Tick(2 * bar),
                core::TrackId(2),
                Tick(GRID)
            ),
            DragOutcome::Applied { .. }
        ));

        let starts: Vec<i64> = project
            .track(core::TrackId(2))
            .unwrap()
            .clips
            .iter()
            .map(|clip| clip.start.0)
            .collect();
        assert_eq!(
            starts,
            vec![0, 2 * bar, 4 * bar],
            "每轨按起点有序：`duplicate_clip` 和 refs 的回退都靠这个顺序找邻居"
        );
    }

    /// 跨轨拖动走**事务**：中间每帧都在写工程，松手只记一层撤销；
    /// 撤一次，片段回到原轨。这条把「手势事务 + 跨轨 + 撤销」串起来验一遍。
    #[test]
    fn cross_track_drag_is_one_undo_layer() {
        let mut session = motiflow_workspace::session::Session::new(project_with_two_tracks(&[
            (1, 10, 0),
            (2, 20, 4),
        ]));
        let mut refs = motiflow_workspace::refs::EditorRefs::default();
        let drag = clip_drag(
            core::ClipId(10),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );

        let txn = session.begin(&refs).expect("没有别的事务开着");
        // 拖动的每一帧都从手势快照重算，这里写两帧（模拟指针先停一下再松手）。
        for _ in 0..2 {
            session
                .write(txn, |project| {
                    apply_clip_drag(project, &drag, Tick::ZERO, core::TrackId(2), Tick(GRID))
                })
                .expect("句柄对得上");
        }
        assert!(session.commit(txn), "真挪了才占历史");
        assert!(
            session
                .project()
                .track(core::TrackId(2))
                .unwrap()
                .clip(core::ClipId(10))
                .is_some(),
            "片段已经在目标轨上"
        );

        session.undo(&mut refs).expect("有一层可撤销");
        assert!(
            session
                .project()
                .track(core::TrackId(1))
                .unwrap()
                .clip(core::ClipId(10))
                .is_some(),
            "撤销一次就回到原轨"
        );
        assert!(session.undo(&mut refs).is_none(), "整次拖动只占一层");
    }

    /// 被挡住的跨轨拖动：一帧都不许写，松手也不许占历史。
    #[test]
    fn a_blocked_cross_track_drag_leaves_no_history() {
        let bar = 4 * PPQ;
        let mut session = motiflow_workspace::session::Session::new(project_with_two_tracks(&[
            (1, 10, 0),
            (2, 20, 1),
        ]));
        let refs = motiflow_workspace::refs::EditorRefs::default();
        let drag = clip_drag(
            core::ClipId(10),
            super::super::NoteDragMode::Move,
            0,
            4 * PPQ,
        );

        let txn = session.begin(&refs).expect("没有别的事务开着");
        session
            .write(txn, |project| {
                apply_clip_drag(project, &drag, Tick(bar), core::TrackId(2), Tick(GRID))
            })
            .expect("句柄对得上");
        assert!(!session.commit(txn), "挡住时工程没变，不该占一层撤销");
        assert!(
            session
                .project()
                .track(core::TrackId(1))
                .unwrap()
                .clip(core::ClipId(10))
                .is_some(),
            "挡住就留在原轨"
        );
    }

    fn item(
        index: usize,
        at_ticks: i64,
        key: i32,
        length_ticks: i64,
    ) -> super::super::NoteSnapshot {
        super::super::NoteSnapshot {
            index,
            at_ticks,
            key,
            length_ticks,
        }
    }

    /// 整组位移要在「最左不出头、最右不越尾」处一起停住——
    /// 这正是逐只钳制会把和弦压扁的地方。
    #[test]
    fn group_delta_keeps_the_whole_chord_inside_the_clip() {
        let group = [item(0, 0, 60, 240), item(1, 480, 64, 240)];
        // 片段 960 tick：最右那只尾巴在 720，往右最多还能走 240。
        assert_eq!(group_delta_ticks(&group, 5_000, 960), 240);
        // 最左那只已经在 0，往左一步都不能走。
        assert_eq!(group_delta_ticks(&group, -300, 960), 0);
        // 区间内的位移原样通行。
        assert_eq!(group_delta_ticks(&group, 120, 960), 120);
    }

    #[test]
    fn group_delta_pitch_stops_at_midi_range_as_a_whole() {
        let group = [item(0, 0, 60, 240), item(1, 480, 72, 240)];
        assert_eq!(group_delta_pitch(&group, 7), 7);
        // 上面那只到 127 为止：72 + 55 = 127。
        assert_eq!(group_delta_pitch(&group, 200), 55);
        // 下面那只到 0 为止：60 - 60 = 0。
        assert_eq!(group_delta_pitch(&group, -200), -60);
    }

    /// 轨道头是"一个控件 + 按位置分派"：推子上的点击要能被认成推子操作，
    /// 名称行的点击不能。这里用无头 egui 真正跑一遍点击，验证这个前提。
    #[test]
    fn header_click_reports_press_position_inside_fader() {
        let head = Rect::from_min_max(pos2(0.0, 0.0), pos2(184.0, 46.0));
        let vol_hit = Rect::from_min_max(pos2(11.0, 33.2), pos2(172.0, 45.2));

        let click_at = |pos: egui::Pos2| -> Option<egui::Pos2> {
            let ctx = egui::Context::default();
            let mut got = None;
            for frame in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(400.0, 300.0),
                    )),
                    time: Some(frame as f64 * 0.1),
                    events: match frame {
                        0 => vec![egui::Event::PointerMoved(pos)],
                        1 => vec![egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: Default::default(),
                        }],
                        _ => vec![egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: Default::default(),
                        }],
                    },
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    let resp = ui.interact(head, ui.id().with("head"), Sense::click_and_drag());
                    if resp.clicked() {
                        got = resp.interact_pointer_pos();
                    }
                });
                // 无头跑测试没有真正的渲染器，纹理由我们自己"消费"掉。
                out.textures_delta.clear();
            }
            got
        };

        let on_fader = click_at(pos2(90.0, 39.0)).expect("推子上的点击应当被识别");
        assert!(vol_hit.contains(on_fader));
        let on_name = click_at(pos2(90.0, 14.0)).expect("名称行的点击应当被识别");
        assert!(!vol_hit.contains(on_name));
    }

    #[test]
    fn pitch_offset_stops_at_boundary_and_reverses_immediately() {
        let (min, max) = pitch_offset_bounds(48, 30);
        assert!(min < 0.0 && max > 0.0);
        let mut offset = 0.0f32;
        // 一直往上拖：计数应停在边界，不能继续累积。
        for _ in 0..100 {
            offset = (offset + 10.0).clamp(min, max);
        }
        assert!((offset - max).abs() < 1e-6);
        // 反向一帧就应该低于边界，而不是先补偿看不见的偏移。
        offset = (offset - 1.0).clamp(min, max);
        assert!(offset < max);
    }

    #[test]
    fn pitch_offset_bounds_keep_the_view_inside_midi_range() {
        for rows in [8, 30, 60, 90] {
            let (min, max) = pitch_offset_bounds(48, rows);
            for offset in [min, max] {
                let center = 48 + offset.round() as i32;
                let bottom = center - rows / 2;
                assert!(bottom >= 21);
                assert!(bottom <= (108 - rows).max(21));
            }
        }
    }

    /// 轨头不是改高度的把手：hover 只该给普通可点击手势，不能在名称行冒出上下箭头。
    #[test]
    fn track_head_hover_does_not_suggest_vertical_resize() {
        assert!(matches!(track_head_cursor(false), CursorIcon::PointingHand));
        assert!(matches!(
            track_head_cursor(true),
            CursorIcon::ResizeHorizontal
        ));
    }

    /// 轨道头既是「选中/调音量」又是「双击改名」的入口，双击判定只认名字那一带：
    /// 推子上双击 = 复位 0 dB，绝不能顺带弹出改名框；A/P/M/S/R 五个按钮更不行。
    #[test]
    fn track_rename_double_click_skips_fader_and_toggles() {
        use super::super::Marker;
        let head = Rect::from_min_max(pos2(0.0, 0.0), pos2(184.0, 46.0));
        let heads = [head];
        assert_eq!(
            hit_marker(&[], &[], &heads, pos2(50.0, 14.0)),
            Some(Marker::Track(0))
        );
        // 推子（含放大到 12 px 的命中带）：不算改名目标。
        assert!(fader_hit(head).contains(pos2(90.0, 39.0)));
        assert_eq!(hit_marker(&[], &[], &heads, pos2(90.0, 39.0)), None);
        // 右上角的 S 按钮：也不算。
        assert_eq!(hit_marker(&[], &[], &heads, pos2(167.0, 14.0)), None);
        // 表头外面（轨道池）什么都不是。
        assert_eq!(hit_marker(&[], &[], &heads, pos2(300.0, 14.0)), None);
    }

    /// 滚轮量的轴是 egui 按修饰键分流的：Shift 按下时它在 `.x` 里。
    /// 只读 `.y` 就是「Shift+滚轮什么都不发生」——之前纵向滚动就是这么死的。
    #[test]
    fn shift_wheel_reads_the_horizontal_axis() {
        // Shift+滚轮：egui 把 Y 挪进了 X。
        assert_eq!(wheel_scroll(egui::vec2(40.0, 0.0), true), 40.0);
        // 普通滚轮：Y 里。
        assert_eq!(wheel_scroll(egui::vec2(0.0, -40.0), false), -40.0);
    }

    /// 滚轮缩放的锚点：指针下的那一小节缩放前后必须停在同一像素。
    /// 顶到上下限时列宽不再长、滚动位置也不能被顺手挪走。
    #[test]
    fn wheel_zoom_keeps_the_time_under_the_pointer() {
        for log_zoom in [0.08f32, -0.08, 0.5, -0.5] {
            for scroll in [0.0f32, 120.0, 640.0, 2000.0] {
                let (w0, pointer_dx) = (88.0f32, 300.0f32);
                let (w1, s1) = zoomed_view(w0, scroll, pointer_dx, log_zoom, MIN_BAR_W, MAX_BAR_W);
                let before = (pointer_dx + scroll) / w0;
                let after = (pointer_dx + s1) / w1;
                let clamped = w1 >= MAX_BAR_W - 1e-3 || w1 <= MIN_BAR_W + 1e-3;
                if !clamped && s1 > 0.0 {
                    assert!(
                        (before - after).abs() < 1e-3,
                        "log={log_zoom} scroll={scroll}: 锚点从第 {before} 小节滑到第 {after} 小节"
                    );
                }
            }
        }
        // 已经顶到上限：列宽和滚动都原地不动。
        assert_eq!(
            zoomed_view(MAX_BAR_W, 500.0, 300.0, 0.5, MIN_BAR_W, MAX_BAR_W),
            (MAX_BAR_W, 500.0)
        );
    }

    /// 卷帘的纵向基准必须「粘」在片段上。画音符会不断改片段的音域，
    /// 基准要是跟着音域每帧重算，网格就在按着鼠标的当口自己滑走，
    /// 音符从指针底下跑掉 —— 输入时视口一格都不能动。
    #[test]
    fn pitch_anchor_only_moves_when_the_clip_changes() {
        let note = |key: u8| core::Note {
            at: Tick(0),
            key,
            velocity: 100,
            length: Tick(120),
        };
        // 第一次打开空片段：落在中央 C。
        assert_eq!(pitch_anchor_for_clip(None, 7, &[]), Some(48));
        // 还是同一个片段：音符增删、音域变了都不重算。
        let notes = [note(60), note(72)];
        assert_eq!(pitch_anchor_for_clip(Some(7), 7, &notes), None);
        assert_eq!(pitch_anchor_for_clip(Some(7), 7, &[]), None);
        assert_eq!(pitch_anchor_for_clip(Some(7), 7, &[note(21)]), None);
        // 换片段才按它的音域定一次基准。
        assert_eq!(pitch_anchor_for_clip(Some(7), 8, &notes), Some(66));
        assert_eq!(pitch_anchor_for_clip(Some(7), 9, &[]), Some(48));
    }

    /// 两端都得能改长：左边抓在端上、右边抓在端上，中间才是整条拖动。
    /// 判定带随条宽收缩 —— 1/16 音符在默认缩放下只有七八个点宽，
    /// 固定 7 点会把整条吃掉，那样「怎么抓都在改长」，又没法挪了。
    #[test]
    fn both_ends_of_a_bar_resize_and_the_middle_moves() {
        use super::super::NoteDragMode;
        let wide = Rect::from_min_max(pos2(100.0, 0.0), pos2(200.0, 10.0));
        assert_eq!(edge_grab(wide, 101.0), Some(NoteDragMode::ResizeStart));
        assert_eq!(edge_grab(wide, 150.0), None);
        assert_eq!(edge_grab(wide, 199.0), Some(NoteDragMode::ResizeEnd));

        let thin = Rect::from_min_max(pos2(100.0, 0.0), pos2(107.5, 10.0));
        assert_eq!(edge_grab(thin, 100.5), Some(NoteDragMode::ResizeStart));
        assert_eq!(edge_grab(thin, 103.75), None, "再窄也得留出中间");
        assert_eq!(edge_grab(thin, 107.0), Some(NoteDragMode::ResizeEnd));
    }

    /// 从左边改长，有尾的那一头必须钉死：往右拖 = 缩短、往左拖 = 加长。
    /// 旧行为是往左一拉就整条平移 —— 想缩短反而把音符拖走了。
    #[test]
    fn left_edge_resize_keeps_the_note_tail_in_place() {
        let step = Tick(PPQ / 4);
        let (at, len) = resize_start_ticks(PPQ, PPQ, Tick(PPQ / 4), step);
        assert_eq!(at.0, PPQ + PPQ / 4);
        assert_eq!(at.0 + len.0, 2 * PPQ);
        let (at, len) = resize_start_ticks(PPQ, PPQ, Tick(-PPQ / 2), step);
        assert_eq!(at.0, PPQ / 2);
        assert_eq!(at.0 + len.0, 2 * PPQ);
        // 往左拖过头：夹在 0，尾巴仍然不动。
        let (at, len) = resize_start_ticks(PPQ, PPQ, Tick(-8 * PPQ), step);
        assert_eq!(at.0, 0);
        assert_eq!(at.0 + len.0, 2 * PPQ);
        // 往右拖到底：最短留一个吸附步长。
        let (at, len) = resize_start_ticks(PPQ, PPQ, Tick(8 * PPQ), step);
        assert_eq!(at.0, 2 * PPQ - PPQ / 4);
        assert_eq!(len.0, PPQ / 4);
    }

    /// 片段按整小节改长：左端拖动同样钉住右沿，最短一小节、最左到 0。
    #[test]
    fn left_edge_resize_keeps_the_clip_right_edge_in_place() {
        let bar = 4 * PPQ;
        let grid = Tick(PPQ / 4);
        let drag = clip_drag(
            core::ClipId(1),
            super::super::NoteDragMode::ResizeStart,
            2 * bar,
            4 * bar,
        );
        let mut project = project_with_clips(&[(1, 2, 4)]);

        // 往左一小节：起点跟着走，右沿仍在第 6 小节。
        let end = 6 * bar;
        let outcome = apply_clip_drag(&mut project, &drag, Tick(-bar), core::TrackId(1), grid);
        assert!(matches!(outcome, DragOutcome::Applied { .. }));
        let clip = project.track(core::TrackId(1)).unwrap().clips[0].clone();
        assert_eq!(clip.start, Tick(bar));
        assert_eq!(clip.start.0 + clip.length.0, end, "右沿一个 tick 都不许动");

        // 往右拖到过头：最窄留一格吸附步长，右沿还是不动。
        let mut project = project_with_clips(&[(1, 2, 4)]);
        let outcome = apply_clip_drag(&mut project, &drag, Tick(99 * bar), core::TrackId(1), grid);
        assert!(matches!(outcome, DragOutcome::Applied { .. }));
        let clip = project.track(core::TrackId(1)).unwrap().clips[0].clone();
        assert_eq!(clip.length, grid, "最短缩到一格");
        assert_eq!(clip.start.0 + clip.length.0, end, "右沿仍然不动");
    }

    /// 键列上滚轮 = 纵向缩放：指针压着的那一行音高必须留在原地。
    /// 行数是整数（`rows / 2` 整除），所以允许半个半音的取整误差。
    #[test]
    fn wheel_zoom_y_keeps_the_row_under_the_pointer() {
        let grid = Rect::from_min_max(pos2(0.0, 100.0), pos2(400.0, 500.0));
        let auto_center = 60;
        let old = 12.0;
        for (offset, pointer_y, new_sem_h) in [
            (0.0f32, 300.0f32, 8.0f32),
            (2.0, 150.0, 20.0),
            (-5.0, 480.0, 6.0),
            (0.0, 500.0, 22.0),
        ] {
            let new_offset =
                zoomed_pitch_offset(old, offset, auto_center, grid, pointer_y, new_sem_h);
            let pitch_at = |sem_h: f32, offset: f32| {
                let rows = (grid.height() / sem_h).ceil() as i32;
                let center = auto_center + offset.round() as i32;
                (center - rows / 2) as f32 + (grid.bottom() - pointer_y) / sem_h
            };
            let before = pitch_at(old, offset);
            let after = pitch_at(new_sem_h, new_offset);
            assert!(
                (before - after).abs() <= 0.5 + 1e-3,
                "sem_h {old}→{new_sem_h}: 指针下的音高从 {before} 滑到 {after}"
            );
        }
    }

    /// 中键在两个主面板里是平移手势：划过滑杆（卷帘头的力度/缩放）不能改值。
    #[test]
    fn slider_ignores_middle_button_drag() {
        let rect = Rect::from_min_max(pos2(100.0, 100.0), pos2(200.0, 104.0));
        let drag_with = |button: egui::PointerButton| -> f32 {
            let ctx = egui::Context::default();
            let mut value = 10.0f32;
            let (p0, p1) = (pos2(110.0, 102.0), pos2(180.0, 102.0));
            for frame in 0..4 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(400.0, 300.0),
                    )),
                    time: Some(frame as f64 * 0.1),
                    events: match frame {
                        0 => vec![egui::Event::PointerMoved(p0)],
                        1 => vec![egui::Event::PointerButton {
                            pos: p0,
                            button,
                            pressed: true,
                            modifiers: Default::default(),
                        }],
                        2 => vec![egui::Event::PointerMoved(p1)],
                        _ => vec![egui::Event::PointerButton {
                            pos: p1,
                            button,
                            pressed: false,
                            modifiers: Default::default(),
                        }],
                    },
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    widgets::slider(ui, rect, "test_slider", &mut value, 0.0, 100.0);
                });
                out.textures_delta.clear();
            }
            value
        };

        // 左键拖到 80% 处：值跟着走到 80。
        let primary = drag_with(egui::PointerButton::Primary);
        assert!(
            (primary - 80.0).abs() < 0.5,
            "左键拖动应当改值，实得 {primary}"
        );
        // 中键同样划一遍：一个像素都不该动。
        let middle = drag_with(egui::PointerButton::Middle);
        assert!(
            (middle - 10.0).abs() < 1e-3,
            "中键拖动不该改值，实得 {middle}"
        );
    }

    /// 主键按着滑杆时中键点一下：值必须**继续跟手**。
    ///
    /// egui 的 `interaction.rs` 在任何按键的 `Released` 上清掉 `dragged`，
    /// 连 `press_origin` 一起清。滑杆自己记「这次手势是谁开的」，才认得出
    /// 「主键还按着」——设置面板、状态栏、卷帘头的推子共用这一份。
    #[test]
    fn a_middle_click_does_not_stop_a_slider_drag() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_max(pos2(100.0, 100.0), pos2(200.0, 104.0));
        let at = |t: f32| pos2(100.0 + 100.0 * t, 102.0);
        let button = |pos, button, pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Default::default(),
        };
        let mut value = 10.0f32;
        let step = |time: f64, events: Vec<egui::Event>, value: &mut f32| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(400.0, 300.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                widgets::slider(ui, rect, "hold_test", value, 0.0, 100.0);
            });
            out.textures_delta.clear();
        };

        step(0.0, vec![egui::Event::PointerMoved(at(0.2))], &mut value);
        step(
            0.1,
            vec![button(at(0.2), egui::PointerButton::Primary, true)],
            &mut value,
        );
        step(0.2, vec![egui::Event::PointerMoved(at(0.6))], &mut value);
        assert!(
            (value - 60.0).abs() < 1.0,
            "主键拖动要跟手：{value}（60 才对）"
        );

        // 中键按一下再松：egui 会在这里把 `dragged` 清掉。
        step(
            0.3,
            vec![button(at(0.6), egui::PointerButton::Middle, true)],
            &mut value,
        );
        step(
            0.4,
            vec![button(at(0.6), egui::PointerButton::Middle, false)],
            &mut value,
        );

        step(0.5, vec![egui::Event::PointerMoved(at(0.9))], &mut value);
        assert!(
            (value - 90.0).abs() < 1.0,
            "中键点一下之后主键还按着，滑杆得继续跟手：{value}（90 才对）"
        );
        step(
            0.6,
            vec![button(at(0.9), egui::PointerButton::Primary, false)],
            &mut value,
        );
        assert!((value - 90.0).abs() < 1.0, "松手不该把值弹回去：{value}");
    }

    /// 音阶外的行要压暗；没设置调性时一行都不压。
    #[test]
    fn scale_dim_only_touches_rows_outside_the_key() {
        let c_major = motiflow_core::project::Key::new(0, false);
        assert!(!scale_dim(c_major, 0), "C 在 C 大调里");
        assert!(!scale_dim(c_major, 4), "E 在 C 大调里");
        assert!(scale_dim(c_major, 1), "C# 不在 C 大调里");
        assert!(scale_dim(c_major, 6), "F# 不在 C 大调里");
        // 跨八度同一个音级。
        assert!(scale_dim(c_major, 13), "C#5 同样不在");

        let a_minor = motiflow_core::project::Key::new(9, true);
        assert!(!scale_dim(a_minor, 9), "A 在 A 小调里");
        assert!(!scale_dim(a_minor, 0), "C 在 A 小调里");
        assert!(scale_dim(a_minor, 8), "G# 不在 A 小调里");
        assert!(!scale_dim(None, 1), "没设置调性就什么都不压");
    }
    #[test]
    fn empty_audio_region_resizes_on_the_timeline_without_a_source_file() {
        let mut project =
            core::Project::new(120.0, motiflow_core::time::TimeSignature::new(4, 4), 4);
        project
            .tracks
            .push(core::Track::new_audio(core::TrackId(1), "Audio"));
        edit::clips::add_clip(
            &mut project,
            core::TrackId(1),
            core::Clip::new_audio(
                core::ClipId(10),
                "empty",
                Tick::ZERO,
                Tick(3840),
                core::AudioClip::empty(),
            ),
        )
        .unwrap();

        let outcome = apply_clip_drag(
            &mut project,
            &clip_drag(
                core::ClipId(10),
                super::super::NoteDragMode::ResizeEnd,
                0,
                3840,
            ),
            Tick(1920),
            core::TrackId(1),
            Tick(GRID),
        );

        assert!(matches!(outcome, DragOutcome::Applied { .. }));
        let clip = project.tracks[0].clips.first().unwrap();
        assert_eq!(clip.length, Tick(5760));
        assert!(clip.audio.as_ref().unwrap().is_empty());
    }

    #[test]
    fn audio_trim_clamps_to_file_and_moves_the_source_window() {
        let mut project =
            core::Project::new(120.0, motiflow_core::time::TimeSignature::new(4, 4), 4);
        let track = core::Track::new_audio(core::TrackId(1), "Audio");
        project.tracks.push(track);
        let audio = core::AudioClip {
            path: "take.wav".into(),
            source_frame: 0,
            frames: 48_000,
            file_frames: 48_000,
            sample_rate: 48_000,
            channels: 1,
            gain_db: 0.0,
            fade_in: Tick::ZERO,
            fade_out: Tick::ZERO,
        };
        let length = project.audio_length_ticks(Tick::ZERO, &audio);
        edit::clips::add_clip(
            &mut project,
            core::TrackId(1),
            core::Clip::new_audio(core::ClipId(10), "take", Tick::ZERO, length, audio),
        )
        .unwrap();

        // 右端拖长：源文件只有 1 秒，长度必须停在源文件末尾，不能凭空延长。
        let outcome = apply_clip_drag(
            &mut project,
            &clip_drag(
                core::ClipId(10),
                super::super::NoteDragMode::ResizeEnd,
                0,
                length.0,
            ),
            Tick(length.0 / 2),
            core::TrackId(1),
            Tick(GRID),
        );
        assert!(matches!(outcome, DragOutcome::Applied { .. }));
        let clip = project
            .track(core::TrackId(1))
            .unwrap()
            .clip(core::ClipId(10))
            .unwrap();
        assert_eq!(clip.length, length, "不能超过源文件长度");
        assert_eq!(clip.audio.as_ref().unwrap().frames, 48_000);

        // 左端拖后 0.5 秒：源起点前移、使用帧数变少，右沿保持不动。
        let outcome = apply_clip_drag(
            &mut project,
            &clip_drag(
                core::ClipId(10),
                super::super::NoteDragMode::ResizeStart,
                0,
                length.0,
            ),
            Tick(length.0 / 2),
            core::TrackId(1),
            Tick(GRID),
        );
        assert!(matches!(outcome, DragOutcome::Applied { .. }));
        let clip = project
            .track(core::TrackId(1))
            .unwrap()
            .clip(core::ClipId(10))
            .unwrap();
        let audio = clip.audio.as_ref().unwrap();
        assert_eq!(clip.start, Tick(length.0 / 2));
        assert_eq!(audio.source_frame, 24_000);
        assert_eq!(audio.frames, 24_000);
    }
}
