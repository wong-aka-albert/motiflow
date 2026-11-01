//! 编排区（标尺 / 段落 / 和弦 / 轨道 / 片段 / 播放头）和钢琴卷帘。

use arranger_core::project as core;
use arranger_core::time::Tick;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, Vec2,
};

use super::App;
use super::data;
use super::icons;
use super::theme::*;
use super::widgets;

const LOW_PITCH: i32 = 36;
const HIGH_PITCH: i32 = 84;

/// 编排区/卷帘的滚动条厚度。
const SCROLLBAR_W: f32 = 9.0;
const SCROLLBAR_H: f32 = 9.0;
const MIN_THUMB: f32 = 24.0;
/// 钢琴卷帘顶部的时间轴高度。
const EDITOR_TIMELINE_H: f32 = 23.0;

fn pitch_y(pitch: i32, inner: Rect) -> f32 {
    let t = ((pitch - LOW_PITCH) as f32 / (HIGH_PITCH - LOW_PITCH) as f32).clamp(0.0, 1.0);
    inner.bottom() - t * inner.height()
}

pub fn arrangement(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let bars = data::project_bars(&app.project);
    let bar_ticks = data::bar_ticks(&app.project);
    let mut clip_rebuild = false;
    let mut delete_clip: Option<(usize, usize)> = None;
    let mut rename_track: Option<usize> = None;
    let mut delete_track: Option<usize> = None;
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG2);

    let lane_left = rect.left() + HEADER_W;
    // 右侧留出纵向滚动条，轨道内容不要画到滚动条下面。
    let lane_right = (rect.right() - SCROLLBAR_W).max(lane_left);
    let lane = Rect::from_min_max(pos2(lane_left, rect.top()), rect.right_bottom());
    if let Some(drag) = &app.clip_drag
        && app
            .project
            .tracks
            .get(drag.track)
            .and_then(|track| track.clips.get(drag.clip))
            .is_none()
    {
        app.clip_drag = None;
    }
    // 工程末尾留几小节空白，默认 8 小节工程也能拖动时间轴查看。
    let content_w = (bars as f32 + 4.0) * app.bar_w;
    let max_scroll = (content_w - lane.width()).max(0.0);
    app.scroll_x = app.scroll_x.clamp(0.0, max_scroll);

    // 标尺/段落/和弦固定，只有轨道区纵向滚动。
    let track_top = rect.top() + RULER_H + SECTION_H + CHORD_H;
    let track_bottom = (rect.bottom() - SCROLLBAR_H).max(track_top);
    let track_area =
        Rect::from_min_max(pos2(rect.left(), track_top), pos2(lane_right, track_bottom));
    let track_content_h = app.project.tracks.len() as f32 * TRACK_H + ADD_TRACK_H;
    let max_scroll_y = (track_content_h - track_area.height()).max(0.0);
    app.scroll_y = app.scroll_y.clamp(0.0, max_scroll_y);

    // 滚轮：默认纵向滚轨道，Shift / 横向滚动切时间轴。
    if ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|q| rect.contains(q))
    {
        let (delta, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
        let wheel_x = if delta.x.abs() > 0.01 {
            delta.x
        } else if shift {
            delta.y
        } else {
            0.0
        };
        if wheel_x.abs() > 0.01 {
            let next = (app.scroll_x - wheel_x).clamp(0.0, max_scroll);
            if (next - app.scroll_x).abs() > 0.01 {
                app.scroll_x = next;
                ui.ctx().request_repaint();
            }
        } else if delta.y.abs() > 0.01 {
            let next = (app.scroll_y - delta.y).clamp(0.0, max_scroll_y);
            if (next - app.scroll_y).abs() > 0.01 {
                app.scroll_y = next;
                ui.ctx().request_repaint();
            }
        }
    }

    let bar = app.bar_w;
    // 轨道空白处只做「单击定位」。拖动留给后续框选/画音符，
    // 平移只发生在标尺和两条滚动条上。
    let lane_hit = Rect::from_min_max(pos2(lane_left, track_top), pos2(lane_right, track_bottom));
    let lane_resp = ui.interact(lane_hit, ui.scope_id().with("arrange_lane"), Sense::click());
    if lane_resp.clicked()
        && let Some(pointer) = lane_resp.interact_pointer_pos()
    {
        let seek = ((pointer.x - lane_left + app.scroll_x) / bar).clamp(0.0, bars as f32);
        app.seek_bars(seek);
        ui.ctx().request_repaint();
    }
    let scroll = app.scroll_x;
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

    // 标尺：单击定位播放头，水平拖动平移时间轴。
    let ruler_hit = Rect::from_min_max(
        pos2(lane_left, ruler.top()),
        pos2(lane_right, ruler.bottom()),
    );
    let ruler_resp = ui.interact(
        ruler_hit,
        ui.scope_id().with("arrange_ruler"),
        Sense::click_and_drag(),
    );
    pan_or_seek(app, ui, &ruler_resp, lane_left, bar, max_scroll);

    // ---- 段落 ----
    let section_row = Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), SECTION_H));
    y += SECTION_H;
    p.rect_filled(section_row, CornerRadius::ZERO, BG1);
    border_bottom(&p, section_row, BORDER);
    let head = Rect::from_min_max(section_row.min, pos2(lane_left, section_row.bottom()));
    p.rect_filled(head, CornerRadius::ZERO, BG1);
    border_right(&p, head, BORDER);
    let tag_w = 27.0;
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
    for sec in &app.project.sections {
        let x = lane_left + data::tick_to_bars(&app.project, sec.start) * bar - scroll;
        let w = data::tick_to_bars(&app.project, sec.length) * bar;
        if x + w < lane_left || x > lane_right {
            continue;
        }
        let r = Rect::from_min_max(
            pos2(x, section_row.top() + 3.0),
            pos2(x + w, section_row.bottom() - 3.0),
        );
        // 横向滚动后段落块会有一部分落在表头左侧；必须用 lane painter，
        // 否则填充/描边会盖到固定的轨道表头上。
        lane_p.rect_filled(r, CornerRadius::same(3), rgba(0xffffff, 0.06));
        lane_p.rect_stroke(
            r,
            CornerRadius::same(3),
            Stroke::new(1.0, BORDER_HI),
            egui::StrokeKind::Inside,
        );
        text(
            &lane_p,
            r.center(),
            Align2::CENTER_CENTER,
            &sec.name,
            fsb(9.0),
            TEXT_DIM,
            0.3,
        );
    }

    // ---- 和弦 ----
    let chord_row = Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), CHORD_H));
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
    let chords: Vec<(String, f32, f32)> = app
        .project
        .chords
        .iter()
        .map(|chord| {
            (
                chord.symbol.clone(),
                data::tick_to_bars(&app.project, chord.at),
                data::tick_to_bars(&app.project, chord.length),
            )
        })
        .collect();
    for (i, (symbol, chord_bar, chord_len)) in chords.iter().enumerate() {
        let x = lane_left + chord_bar * bar - scroll;
        let w = (*chord_len * bar).max(1.0);
        let r = Rect::from_min_max(
            pos2(x.max(lane_left), chord_row.top()),
            pos2((x + w).min(lane_right), chord_row.bottom()),
        );
        if r.width() <= 0.0 {
            continue;
        }
        let resp = ui.interact(r, ui.scope_id().with(("chord", i)), Sense::click());
        if resp.hovered() {
            lane_p.rect_filled(r, CornerRadius::ZERO, rgba(0x4fc3d9, 0.09));
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
        if resp.clicked() {
            app.seek_bars(*chord_bar);
            ui.ctx().request_repaint();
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
    }

    // ---- 轨道 ----
    let any_solo = app.project.tracks.iter().any(|track| track.solo);
    let track_origin = y - app.scroll_y;
    let full_lane_p = lane_p.clone();
    let full_p = p.clone();
    // 轨道只画在固定表头下方；滚出视口的行不参与命中测试。
    let prev_clip = ui.clip_rect();
    ui.set_clip_rect(prev_clip.intersect(track_area));
    let p = p.with_clip_rect(track_area);
    let lane_p = lane_p.with_clip_rect(track_area);
    for ti in 0..app.project.tracks.len() {
        let row = Rect::from_min_size(
            pos2(rect.left(), track_origin + ti as f32 * TRACK_H),
            Vec2::new(rect.width(), TRACK_H),
        );
        if row.bottom() <= track_area.top() || row.top() >= track_area.bottom() {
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
        let beats = bars * 4;
        for b in 0..=beats {
            let x = lane_left + b as f32 * (bar / 4.0) - scroll;
            if x < lane_left || x > lane_right {
                continue;
            }
            let (color, w) = if b % 4 == 0 {
                (BORDER_HI, 1.0)
            } else {
                (rgba(0xffffff, 0.05), 1.0)
            };
            lane_p.line_segment(
                [pos2(x, row.top()), pos2(x, row.bottom())],
                Stroke::new(w, color),
            );
        }

        // 片段
        let (tname, tinstr, tcolor, tvol, tclips, tmuted, tsolo, tarmed) = {
            let t = &app.project.tracks[ti];
            (
                t.name.clone(),
                data::instrument_label(&t.instrument),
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
            let x = lane_left + data::tick_to_bars(&app.project, clip.start) * bar - scroll;
            let w = (data::tick_to_bars(&app.project, clip.length) * bar).max(1.0);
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
            let recording_clip = app.recording && app.record_clip == Some((ti, ci));
            let clip_color = if recording_clip { REC } else { tcolor };
            let resp = ui.interact(
                r_hit,
                ui.scope_id().with(("clip", ti, ci)),
                Sense::click_and_drag(),
            );
            if resp.hovered() && !recording_clip {
                let near_edge = resp.hover_pos().is_some_and(|pos| pos.x >= r.right() - 7.0);
                ui.ctx().set_cursor_icon(if near_edge {
                    CursorIcon::ResizeHorizontal
                } else {
                    CursorIcon::Grab
                });
            }
            if !recording_clip && resp.clicked() {
                app.selected_track = Some(ti);
                if app.editor_clip != (ti, ci) {
                    app.editor_scroll_x = 0.0;
                    app.editor_pitch_offset = 0.0;
                }
                app.editor_clip = (ti, ci);
                app.selected_note = None;
                app.note_draw = None;
                app.status_hint = format!(
                    "选中片段：{} · {} · 双击打开，Delete 删除，Ctrl+C/V 复制粘贴",
                    tname, tinstr
                );
                ui.ctx().request_repaint();
            }
            if !recording_clip && resp.double_clicked() {
                app.selected_track = Some(ti);
                if app.editor_clip != (ti, ci) {
                    app.editor_scroll_x = 0.0;
                    app.editor_pitch_offset = 0.0;
                }
                app.editor_clip = (ti, ci);
                app.editor_open = true;
                app.note_draw = None;
                app.status_hint = format!("打开片段编辑器：{} · {}", tname, tinstr);
                ui.ctx().request_repaint();
            }
            // 右键只负责选中并弹出菜单，不直接删除。
            if !recording_clip && resp.secondary_clicked() {
                app.selected_track = Some(ti);
                if app.editor_clip != (ti, ci) {
                    app.editor_scroll_x = 0.0;
                    app.editor_pitch_offset = 0.0;
                }
                app.editor_clip = (ti, ci);
                app.selected_note = None;
                app.note_draw = None;
                ui.ctx().request_repaint();
            }
            if !recording_clip {
                resp.context_menu(|ui| {
                    if ui.button("删除片段（Delete）").clicked() {
                        delete_clip = Some((ti, ci));
                    }
                });
            }
            if !recording_clip
                && resp.drag_started()
                && let Some(ptr) = resp.interact_pointer_pos()
            {
                let mode = if ptr.x >= r.right() - 7.0 {
                    super::NoteDragMode::Resize
                } else {
                    super::NoteDragMode::Move
                };
                app.push_undo();
                app.editor_clip = (ti, ci);
                app.selected_track = Some(ti);
                app.note_draw = None;
                app.clip_drag = Some(super::ClipDrag {
                    track: ti,
                    clip: ci,
                    mode,
                    start_pointer: ptr,
                    start_bar: (clip.start.0 / bar_ticks).max(0) as usize,
                    start_len: (clip.length.0 / bar_ticks).max(1) as usize,
                    changed: false,
                });
            }
            if !recording_clip
                && resp.dragged()
                && let Some(drag) = app.clip_drag.clone()
                && drag.track == ti
                && drag.clip == ci
                && let Some(ptr) = resp.interact_pointer_pos()
            {
                let delta = ((ptr.x - drag.start_pointer.x) / bar).round() as i64;
                let total_bars = bars as i64;
                if let Some(clip) = app
                    .project
                    .tracks
                    .get_mut(ti)
                    .and_then(|track| track.clips.get_mut(ci))
                {
                    let current_start_bar = (clip.start.0 / bar_ticks).max(0);
                    let current_len = (clip.length.0 / bar_ticks).max(1);
                    let (new_start_bar, new_len, rebase);
                    match drag.mode {
                        super::NoteDragMode::Move => {
                            let max_bar = (total_bars - current_len).max(0);
                            let desired = drag.start_bar as i64 + delta;
                            new_start_bar = desired.clamp(0, max_bar);
                            new_len = current_len;
                            rebase = new_start_bar != desired;
                        }
                        super::NoteDragMode::Resize => {
                            let max_len = (total_bars - current_start_bar).max(1);
                            let desired = drag.start_len as i64 + delta;
                            new_len = desired.clamp(1, max_len);
                            new_start_bar = current_start_bar;
                            rebase = new_len != desired;
                        }
                    }
                    clip.start = Tick(new_start_bar * bar_ticks);
                    clip.length = Tick(new_len * bar_ticks);
                    if (new_start_bar != drag.start_bar as i64 || new_len != drag.start_len as i64)
                        && let Some(current) = &mut app.clip_drag
                    {
                        current.changed = true;
                    }
                    // 边界反拖立即可动，不积累不可见位移。
                    if rebase && let Some(current) = &mut app.clip_drag {
                        current.start_pointer = ptr;
                        current.start_bar = new_start_bar.max(0) as usize;
                        current.start_len = new_len.max(1) as usize;
                    }
                }
            }
            if !recording_clip
                && resp.drag_stopped()
                && let Some(drag) = app.clip_drag.take()
            {
                clip_rebuild |= drag.changed;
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
                Stroke::new(1.0, clip_color),
                egui::StrokeKind::Inside,
            );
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
            text_elided(
                &lane_p,
                pos2(r.left() + 5.0, r.top() + 4.0),
                Align2::LEFT_CENTER,
                if recording_clip { "● REC" } else { &tname },
                fsb(8.0),
                clip_color,
                0.0,
                r.width() - 10.0,
            );

            let inner = Rect::from_min_max(
                pos2(r.left() + 4.0, r.top() + 10.0),
                pos2(r.right() - 4.0, r.bottom() - 3.0),
            );
            if inner.width() > 0.0 && inner.height() > 0.0 {
                let clip_beats = data::ticks_to_beats(clip.length).max(0.01);
                for n in &clip.notes {
                    let nx =
                        inner.left() + (data::ticks_to_beats(n.at) / clip_beats) * inner.width();
                    let nw = (data::ticks_to_beats(n.length) / clip_beats * inner.width()).max(1.0);
                    let ny = pitch_y(n.key as i32, inner);
                    if ny < inner.top() - 2.0 || ny > inner.bottom() + 2.0 {
                        continue;
                    }
                    lane_p.rect_filled(
                        Rect::from_min_size(pos2(nx, ny), Vec2::new(nw, 2.0)),
                        CornerRadius::same(1),
                        alpha(clip_color, 0.78),
                    );
                }
            }
        }

        // 轨道头
        let head = Rect::from_min_max(row.min, pos2(lane_left, row.bottom()));
        if app.track_heads.len() <= ti {
            app.track_heads.resize(ti + 1, Rect::NOTHING);
        }
        app.track_heads[ti] = head;
        let selected = app.selected_track == Some(ti);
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
        // 右键：选中这条轨道并弹出菜单。重命名/删除都从菜单走，
        // 和片段一样，右键本身不做破坏性操作。
        if resp.secondary_clicked() {
            app.selected_track = Some(ti);
            ui.ctx().request_repaint();
        }
        resp.context_menu(|ui| {
            if ui.button("重命名轨道").clicked() {
                rename_track = Some(ti);
                ui.close();
            }
            if ui.button("删除轨道").clicked() {
                delete_track = Some(ti);
                ui.close();
            }
        });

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
            head.width() - 25.0 - 72.0,
        );
        text_elided(
            &p,
            pos2(head.left() + 11.0, head.top() + 28.0),
            Align2::LEFT_CENTER,
            &tinstr,
            f(8.5),
            TEXT_FAINT,
            0.0,
            head.width() - 22.0,
        );

        let s = Rect::from_min_size(
            pos2(head.right() - 10.0 - 14.0, name_y - 7.0),
            Vec2::splat(14.0),
        );
        let m = Rect::from_min_size(pos2(s.left() - 3.0 - 14.0, name_y - 7.0), Vec2::splat(14.0));
        let r = Rect::from_min_size(pos2(m.left() - 3.0 - 14.0, name_y - 7.0), Vec2::splat(14.0));
        let arm = widgets::mini(ui, r, ("r", ti), "R", tarmed, REC);
        if arm.clicked() {
            app.toggle_track_arm(ti);
            app.selected_track = Some(ti);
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

        let vol_bg = Rect::from_min_max(
            pos2(head.left() + 11.0, head.top() + 38.0),
            pos2(head.right() - 12.0, head.top() + 40.5),
        );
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
            app.meters.track_level(ti),
            tcolor,
            app.meters.track_clipped(ti),
        );

        // 音量条的点击区放大到 12px 高：2.5px 的条实在太细。
        let vol_hit = Rect::from_min_max(
            pos2(vol_bg.left(), vol_bg.center().y - 6.0),
            pos2(vol_bg.right(), vol_bg.center().y + 6.0),
        );
        let on_fader = resp
            .interact_pointer_pos()
            .is_some_and(|ptr| vol_hit.contains(ptr));
        if resp.hovered() {
            ui.ctx().set_cursor_icon(if on_fader {
                CursorIcon::ResizeHorizontal
            } else {
                CursorIcon::PointingHand
            });
        }
        if on_fader && resp.double_clicked() {
            app.push_undo();
            app.set_track_volume(ti, 1.0);
        } else if on_fader && (resp.dragged() || resp.clicked()) {
            if resp.drag_started() || resp.clicked() {
                app.push_undo();
            }
            let ptr = resp.interact_pointer_pos().unwrap_or(vol_bg.center());
            let t = ((ptr.x - vol_bg.left()) / vol_bg.width().max(1.0)).clamp(0.0, 1.0);
            app.set_track_volume(ti, t);
        } else if resp.clicked() {
            app.selected_track = Some(ti);
            app.status_hint = format!("选中轨道：{} · {}", tname, tinstr);
            ui.ctx().request_repaint();
        }
    }

    // ---- 添加轨道 ----
    let add_y = track_origin + app.project.tracks.len() as f32 * TRACK_H;
    let add = Rect::from_min_size(
        pos2(rect.left(), add_y),
        Vec2::new(rect.width(), ADD_TRACK_H),
    );
    border_bottom(&p, add, BORDER);
    let head = Rect::from_min_max(add.min, pos2(lane_left, add.bottom()));
    p.rect_filled(head, CornerRadius::ZERO, BG1);
    border_right(&p, head, BORDER);
    let resp = ui.interact(head, ui.scope_id().with("add_track"), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let plus = Rect::from_min_size(
        pos2(head.left() + 11.0, head.center().y - 7.5),
        Vec2::splat(15.0),
    );
    p.rect_stroke(
        plus,
        CornerRadius::same(4),
        Stroke::new(1.0, BORDER_HI),
        egui::StrokeKind::Inside,
    );
    icons::draw(&p, icons::Icon::Plus, plus.shrink(3.0), TEXT_FAINT);
    text(
        &p,
        pos2(plus.right() + 6.0, head.center().y),
        Align2::LEFT_CENTER,
        "添加轨道",
        f(10.5),
        if resp.hovered() { TEXT_DIM } else { TEXT_FAINT },
        0.0,
    );
    if resp.clicked() {
        app.add_track();
        // 新轨在列表末尾；如果已经溢出，滚到底让它和添加按钮立即可见。
        app.scroll_y = (track_content_h + TRACK_H - track_area.height()).max(0.0);
    }
    lane_p.rect_filled(
        Rect::from_min_max(pos2(lane_left, add.top()), pos2(lane_right, add.bottom())),
        CornerRadius::ZERO,
        BG2,
    );

    // ---- 播放头 ----
    let grid_bottom = add.bottom().clamp(track_area.top(), track_area.bottom());
    let px = lane_left + app.playhead * bar - scroll;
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
        if resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let dy = ui.input(|i| i.pointer.delta().y);
            app.scroll_y = (app.scroll_y + dy * max_scroll_y / travel).clamp(0.0, max_scroll_y);
            ui.ctx().request_repaint();
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if resp.clicked()
            && !resp.dragged()
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            let t = ((ptr.y - track_area.top() - thumb_h / 2.0) / travel).clamp(0.0, 1.0);
            app.scroll_y = t * max_scroll_y;
            ui.ctx().request_repaint();
        }
        let ty = track_area.top() + (app.scroll_y / max_scroll_y) * travel;
        let thumb = Rect::from_min_size(
            pos2(bar_rect.left() + 1.5, ty),
            Vec2::new(bar_rect.width() - 3.0, thumb_h),
        );
        full_p.rect_filled(bar_rect, CornerRadius::ZERO, BG1);
        let hot = resp.hovered() || resp.dragged();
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
        if resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            let dx = ui.input(|i| i.pointer.delta().x);
            app.scroll_x = (app.scroll_x + dx * max_scroll / travel).clamp(0.0, max_scroll);
            ui.ctx().request_repaint();
        } else if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if resp.clicked()
            && !resp.dragged()
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            let t = ((ptr.x - lane_left - thumb_w / 2.0) / travel).clamp(0.0, 1.0);
            app.scroll_x = t * max_scroll;
            ui.ctx().request_repaint();
        }
        let tx = lane_left + (app.scroll_x / max_scroll) * travel;
        let thumb = Rect::from_min_size(
            pos2(tx, bar_rect.top() + 1.5),
            Vec2::new(thumb_w, bar_rect.height() - 3.0),
        );
        full_p.rect_filled(bar_rect, CornerRadius::ZERO, BG1);
        let hot = resp.hovered() || resp.dragged();
        full_p.rect_filled(
            thumb,
            CornerRadius::same(4),
            if hot { TEXT_DIM } else { BORDER_HI },
        );
    }

    if !ui.input(|i| i.pointer.primary_down())
        && let Some(drag) = app.clip_drag.take()
    {
        clip_rebuild |= drag.changed;
    }
    if let Some((ti, ci)) = delete_clip {
        app.delete_clip_at(ti, ci);
    }
    if let Some(ti) = rename_track {
        app.begin_track_rename(ti);
    }
    if let Some(ti) = delete_track {
        app.delete_track(ti);
    }
    if clip_rebuild {
        app.rebuild_audio();
    }
}

// ---------------------------------------------------------------------------
// 钢琴卷帘
// ---------------------------------------------------------------------------

pub fn piano_roll(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let (editor_ti, editor_ci) = app.editor_clip;
    let recording_clip = app.recording && app.record_clip == Some((editor_ti, editor_ci));
    let mut header_rebuild = false;
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_top(&p, rect, BORDER_HI);

    // 顶部拖动条
    let grip = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 5.0));
    let resp = ui.interact(grip, ui.scope_id().with("ce_grip"), Sense::drag());
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
    }
    if resp.dragged() {
        let dy = ui.input(|i| i.pointer.delta().y);
        app.editor_h = (app.editor_h - dy).clamp(150.0, 620.0);
    }
    let grip_line = Rect::from_center_size(
        pos2(grip.center().x, grip.top() + 2.5),
        Vec2::new(36.0, 2.0),
    );
    p.rect_filled(
        grip_line,
        CornerRadius::same(1),
        if resp.hovered() || resp.dragged() {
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

    let (track_name, track_color, clip_name, clip_start, clip_len, clip_beats, notes) = {
        let Some(track) = app.editor_track() else {
            return;
        };
        let Some(clip) = track.clips.get(app.editor_clip.1) else {
            return;
        };
        (
            track.name.clone(),
            data::color32(track.color),
            clip.name.clone(),
            data::tick_to_bars(&app.project, clip.start)
                .round()
                .max(0.0) as usize,
            data::tick_to_bars(&app.project, clip.length)
                .round()
                .max(1.0) as usize,
            data::ticks_to_beats(clip.length),
            clip.notes.clone(),
        )
    };
    let note_count = notes.len();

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
        app.editor_open = false;
    }

    let group_w = 92.0;
    let yz_right = close.left() - 8.0;
    let yz_left = yz_right - group_w;
    let xz_right = yz_left - 8.0;
    let xz_left = xz_right - group_w;

    let meta_x = head.left() + 25.0 + title_w + 8.0;
    let velocity_right = xz_left - 12.0;
    let velocity_left = velocity_right - 116.0;
    let meta = format!(
        "{} · 第 {}-{} 小节 · {:.0} 拍 · {} 个音符",
        track_name,
        clip_start + 1,
        clip_start + clip_len,
        clip_beats,
        note_count
    );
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

    if let Some(index) = app.selected_note.filter(|index| *index < notes.len()) {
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
        if resp.drag_started() || resp.clicked() {
            app.push_undo();
        }
        if value != notes[index].velocity
            && let Some(note) = app
                .project
                .tracks
                .get_mut(editor_ti)
                .and_then(|track| track.clips.get_mut(editor_ci))
                .and_then(|clip| clip.notes.get_mut(index))
        {
            note.velocity = value;
        }
        if resp.drag_stopped() || (resp.clicked() && !resp.dragged()) {
            header_rebuild = true;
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
        &mut app.editor_zoom_x,
        18.0,
        110.0,
    );
    zoom_group(
        ui,
        &p,
        yz_left,
        "ce_zy",
        icons::Icon::ZoomV,
        &mut app.editor_zoom_y,
        5.0,
        22.0,
    );

    let body = Rect::from_min_max(pos2(rect.left(), head.bottom()), rect.right_bottom());
    p.rect_filled(body, CornerRadius::ZERO, BG2);
    let keys_w = 42.0;
    // 卷帘自己的时间轴固定在顶部；下面的键列和网格同步横向滚动。
    let timeline = Rect::from_min_max(body.min, pos2(body.right(), body.top() + EDITOR_TIMELINE_H));
    let editor_body = Rect::from_min_max(pos2(body.left(), timeline.bottom()), body.right_bottom());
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

    let sem_h = app.editor_zoom_y;
    let rows = (grid.height() / sem_h).ceil() as i32;
    let (mut lo, mut hi) = (127, 0);
    for n in &notes {
        lo = lo.min(n.key as i32);
        hi = hi.max(n.key as i32);
    }
    let auto_center = if notes.is_empty() { 48 } else { (lo + hi) / 2 };
    // 可视边界对应的偏移范围；把 offset 本身钳进去，不能只钳 bottom_pitch，
    // 否则到顶后计数继续涨，回拖会先出现一段“看不见的偏移”。
    let (min_offset, max_offset) = pitch_offset_bounds(auto_center, rows);
    app.editor_pitch_offset = app.editor_pitch_offset.clamp(min_offset, max_offset);
    let center = auto_center + app.editor_pitch_offset.round() as i32;
    let bottom_pitch = center - rows / 2;
    let max_scroll_x = (clip_beats * app.editor_zoom_x - grid.width()).max(0.0);
    app.editor_scroll_x = app.editor_scroll_x.clamp(0.0, max_scroll_x);
    let grid_p = p.with_clip_rect(grid);
    let keys_p = p.with_clip_rect(keys);
    let timeline_p = p.with_clip_rect(timeline);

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
    if timeline_resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        let dx = ui.input(|i| i.pointer.delta().x);
        app.editor_scroll_x = (app.editor_scroll_x - dx).clamp(0.0, max_scroll_x);
        ui.ctx().request_repaint();
    } else if timeline_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if timeline_resp.clicked()
        && let Some(ptr) = timeline_resp.interact_pointer_pos()
    {
        let beat = ((ptr.x - grid.left() + app.editor_scroll_x) / app.editor_zoom_x.max(1e-6))
            .clamp(0.0, clip_beats);
        let bars =
            (clip_start as f32 + beat / 4.0).clamp(0.0, data::project_bars(&app.project) as f32);
        app.seek_bars(bars);
        ui.ctx().request_repaint();
    }
    let scroll_x = app.editor_scroll_x;
    let bar_px = 4.0 * app.editor_zoom_x;
    if bar_px > 0.5 {
        let first_bar = ((scroll_x / bar_px).floor() as i32 - 1).max(0);
        let last_bar = (first_bar as f32 + grid.width() / bar_px + 2.0).ceil() as i32;
        let total_bars = (clip_beats / 4.0).ceil() as i32;
        for local_bar in first_bar..=last_bar.min(total_bars) {
            let x = grid.left() + local_bar as f32 * bar_px - scroll_x;
            if x < grid.left() - 1.0 || x > grid.right() {
                continue;
            }
            timeline_p.line_segment(
                [pos2(x, timeline.top()), pos2(x, timeline.bottom())],
                Stroke::new(1.0, BORDER_HI),
            );
            text(
                &timeline_p,
                pos2(x + 4.0, timeline.top() + 4.0),
                Align2::LEFT_TOP,
                (clip_start + local_bar as usize + 1).to_string(),
                fsb(8.5),
                TEXT_DIM,
                0.0,
            );
            // 小节内的拍线。
            for beat in 1..4 {
                let bx = x + beat as f32 * app.editor_zoom_x;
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
    // 片段内容范围提示。
    let clip_x0 = grid.left() - scroll_x;
    let clip_x1 = clip_x0 + clip_beats * app.editor_zoom_x;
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
        grid_p.line_segment(
            [pos2(grid.left(), y1), pos2(grid.right(), y1)],
            Stroke::new(1.0, rgba(0xffffff, 0.03)),
        );
    }

    // 竖线
    let total_eighths = (clip_beats * 2.0).round() as i32;
    for e in 0..=total_eighths {
        let x = grid.left() + e as f32 * (app.editor_zoom_x / 2.0) - scroll_x;
        if x > grid.right() {
            break;
        }
        let color = if e % 8 == 0 {
            BORDER_HI
        } else if e % 2 == 0 {
            rgba(0xffffff, 0.08)
        } else {
            rgba(0xffffff, 0.04)
        };
        grid_p.line_segment(
            [pos2(x, grid.top()), pos2(x, grid.bottom())],
            Stroke::new(1.0, color),
        );
    }

    // 网格空白处只负责双击建音符；拖动保留给框选/画笔，
    // 卷帘平移只走顶部时间轴和左侧键列。
    let grid_resp = ui.interact(grid, ui.scope_id().with("ce_grid"), Sense::click_and_drag());
    let keys_resp = ui.interact(keys, ui.scope_id().with("ce_keys"), Sense::drag());
    piano_pan_vertical(app, ui, &keys_resp, (min_offset, max_offset), sem_h);

    if let Some(drag) = &app.note_drag
        && (drag.track != editor_ti || drag.clip != editor_ci || drag.note >= notes.len())
    {
        app.note_drag = None;
    }
    let draw_invalid = app.note_draw.as_ref().is_some_and(|draw| {
        draw.track != editor_ti
            || draw.clip != editor_ci
            || app
                .project
                .tracks
                .get(draw.track)
                .and_then(|track| track.clips.get(draw.clip))
                .is_none_or(|clip| draw.note >= clip.notes.len())
    });
    if draw_invalid {
        app.note_draw = None;
    }
    if app.selected_note.is_some_and(|index| index >= notes.len()) {
        app.selected_note = None;
    }

    let pointer = ui.input(|i| i.pointer.hover_pos());
    let mut rebuild = false;
    let mut delete_selected = false;
    let step = app.snap_beats.max(0.0625);
    let zoom_x = app.editor_zoom_x;
    let zoom_y = sem_h;
    let note_hit = |ptr: egui::Pos2| {
        notes.iter().any(|note| {
            let nx = grid.left() + data::ticks_to_beats(note.at) * zoom_x - scroll_x;
            let nw = (data::ticks_to_beats(note.length) * zoom_x).max(2.0);
            let ny = grid.bottom() - ((note.key as i32 - bottom_pitch + 1) as f32 * zoom_y);
            Rect::from_min_max(pos2(nx, ny), pos2(nx + nw, ny + zoom_y)).contains(ptr)
        })
    };

    // 音符
    for (index, n) in notes.iter().enumerate() {
        let note_beat = data::ticks_to_beats(n.at);
        let note_len = data::ticks_to_beats(n.length);
        let x = grid.left() + note_beat * zoom_x - scroll_x;
        let w = (note_len * zoom_x).max(2.0);
        let y0 = grid.bottom() - ((n.key as i32 - bottom_pitch + 1) as f32 * zoom_y);
        let h = (zoom_y - 1.0).max(2.0);
        if y0 + h < grid.top() || y0 > grid.bottom() || x + w < grid.left() {
            continue;
        }
        let r = Rect::from_min_max(pos2(x, y0), pos2(x + w, y0 + h)).intersect(grid);
        if r.width() <= 0.0 || r.height() <= 0.0 {
            continue;
        }
        let resp = ui.interact(
            r,
            ui.scope_id().with(("note", editor_ti, editor_ci, index)),
            Sense::click_and_drag(),
        );
        let selected = app.selected_note == Some(index);
        let hot = pointer.is_some_and(|q| r.contains(q));
        let color = if hot {
            track_color.gamma_multiply(1.22)
        } else {
            track_color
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
        if resp.clicked() || resp.secondary_clicked() {
            app.selected_note = Some(index);
            app.status_hint = format!(
                "音符 {} · 第 {:.2} 拍 · 力度 {}",
                index + 1,
                note_beat,
                n.velocity
            );
        }
        resp.context_menu(|ui| {
            if ui.button("删除音符（Delete）").clicked() {
                delete_selected = true;
            }
        });
        if resp.drag_started() {
            let Some(ptr) = resp.interact_pointer_pos() else {
                continue;
            };
            let mode = if ptr.x >= r.right() - 6.0 {
                super::NoteDragMode::Resize
            } else {
                super::NoteDragMode::Move
            };
            app.push_undo();
            app.selected_note = Some(index);
            app.note_drag = Some(super::NoteDrag {
                track: editor_ti,
                clip: editor_ci,
                note: index,
                mode,
                start_pointer: ptr,
                start_beat: note_beat,
                start_len: note_len,
                start_pitch: n.key as i32,
                changed: false,
            });
        }
        if resp.dragged()
            && let Some(drag) = app.note_drag.clone()
            && drag.note == index
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            let delta_beats = ((ptr.x - drag.start_pointer.x) / zoom_x / step).round() * step;
            let delta_pitch = (-(ptr.y - drag.start_pointer.y) / zoom_y).round() as i32;
            if let Some(note) = app
                .project
                .tracks
                .get_mut(editor_ti)
                .and_then(|track| track.clips.get_mut(editor_ci))
                .and_then(|clip| clip.notes.get_mut(index))
            {
                let current_beat = data::ticks_to_beats(note.at);
                let current_len = data::ticks_to_beats(note.length);
                let (mut new_beat, mut new_len, mut new_pitch) =
                    (current_beat, current_len, note.key as i32);
                let mut rebase = None;
                match drag.mode {
                    super::NoteDragMode::Move => {
                        let desired_beat = snap(drag.start_beat + delta_beats, step);
                        let desired_pitch = drag.start_pitch + delta_pitch;
                        let max_beat = (clip_beats - current_len).max(0.0);
                        new_beat = desired_beat.clamp(0.0, max_beat);
                        new_pitch = desired_pitch.clamp(0, 127);
                        if (new_beat - desired_beat).abs() > 1e-6 || new_pitch != desired_pitch {
                            rebase = Some((new_beat, new_pitch, new_len));
                        }
                    }
                    super::NoteDragMode::Resize => {
                        let desired_len = snap(drag.start_len + delta_beats, step);
                        let max_len = (clip_beats - current_beat).max(step);
                        new_len = desired_len.clamp(step, max_len);
                        if (new_len - desired_len).abs() > 1e-6 {
                            rebase = Some((new_beat, new_pitch, new_len));
                        }
                    }
                }
                note.at = data::beats_to_ticks(new_beat);
                note.length = data::beats_to_ticks(new_len).max(Tick(1));
                note.key = new_pitch.clamp(0, 127) as u8;
                if ((new_beat - drag.start_beat).abs() > 1e-4
                    || (new_len - drag.start_len).abs() > 1e-4
                    || new_pitch != drag.start_pitch)
                    && let Some(current) = &mut app.note_drag
                {
                    current.changed = true;
                }
                // 到边界后把拖动原点挪到当前值/指针，避免积累不可见位移。
                if let Some((beat, pitch, len)) = rebase
                    && let Some(current) = &mut app.note_drag
                {
                    current.start_pointer = ptr;
                    current.start_beat = beat;
                    current.start_pitch = pitch;
                    current.start_len = len;
                }
            }
        }
        if resp.drag_stopped()
            && let Some(drag) = app.note_drag.take()
        {
            rebuild |= drag.changed;
        }
        if hot {
            ui.ctx().set_cursor_icon(if selected {
                CursorIcon::ResizeHorizontal
            } else {
                CursorIcon::Grab
            });
        }
    }
    // 指针在音符外松开也要收尾，避免 drag 状态卡住。
    if !ui.input(|i| i.pointer.primary_down())
        && let Some(drag) = app.note_drag.take()
    {
        rebuild |= drag.changed;
    }

    // 主网格：空白处单击/拖动画音符。平移只在顶部时间轴和左侧键列上。
    if grid_resp.hovered()
        && let Some(ptr) = pointer
        && grid.contains(ptr)
        && !note_hit(ptr)
    {
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
    }

    // 松开的那一帧收尾画笔；长度已经写进工程，再重建一次音频。
    if !ui.input(|i| i.pointer.primary_down()) && app.note_draw.take().is_some() {
        rebuild = true;
    }

    if (grid_resp.drag_started() || grid_resp.clicked())
        && let Some(ptr) = grid_resp.interact_pointer_pos()
        && grid.contains(ptr)
    {
        // 拖动超过阈值才触发 drag_started；音符应从真正按下的位置起笔，
        // 而不是从阈值触发时的当前位置起笔。
        let anchor = ui
            .input(|i| i.pointer.press_origin())
            .filter(|pos| grid.contains(*pos))
            .unwrap_or(ptr);
        if !note_hit(anchor) {
            let raw_beat = (anchor.x - grid.left() + scroll_x) / zoom_x;
            let beat = snap(raw_beat, step).clamp(0.0, (clip_beats - step).max(0.0));
            let row = ((grid.bottom() - anchor.y) / zoom_y).floor() as i32;
            let pitch = (bottom_pitch + row).clamp(0, 127);
            let velocity = app.note_velocity;
            app.push_undo();
            let mut created = None;
            if let Some(clip) = app
                .project
                .tracks
                .get_mut(editor_ti)
                .and_then(|track| track.clips.get_mut(editor_ci))
            {
                clip.notes.push(core::Note {
                    at: data::beats_to_ticks(beat),
                    key: pitch.clamp(0, 127) as u8,
                    velocity,
                    length: data::beats_to_ticks(step).max(Tick(1)),
                });
                created = Some(clip.notes.len() - 1);
            }
            if let Some(index) = created {
                app.selected_note = Some(index);
                app.status_hint = format!("画音符：{} · 第 {beat:.2} 拍", note_name(pitch));
                if grid_resp.drag_started() {
                    app.note_draw = Some(super::NoteDraw {
                        track: editor_ti,
                        clip: editor_ci,
                        note: index,
                        start_beat: beat,
                    });
                } else {
                    // 单击落一个吸附步长的音符。
                    rebuild = true;
                }
                ui.ctx().request_repaint();
            }
        }
    }

    // 画笔拖动只改长度：音高和起点由落笔位置决定，向右拖到哪就画到哪。
    if ui.input(|i| i.pointer.primary_down())
        && let Some(draw) = app.note_draw.clone()
        && let Some(ptr) = ui.input(|i| i.pointer.interact_pos())
    {
        let raw_end = ((ptr.x - grid.left() + scroll_x) / zoom_x).clamp(0.0, clip_beats);
        let end = snap(raw_end, step);
        if let Some(note) = app
            .project
            .tracks
            .get_mut(draw.track)
            .and_then(|track| track.clips.get_mut(draw.clip))
            .and_then(|clip| clip.notes.get_mut(draw.note))
        {
            let max_len = (clip_beats - draw.start_beat).max(step);
            let len = (end - draw.start_beat).max(step).min(max_len);
            note.length = data::beats_to_ticks(len).max(Tick(1));
        }
        ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        ui.ctx().request_repaint();
    }

    // Delete/Backspace 删除选中音符；正在输入文字时不拦截。
    if !ui.ctx().text_edit_focused()
        && ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
    {
        delete_selected = true;
    }
    if delete_selected && let Some(index) = app.selected_note {
        let exists = app
            .project
            .tracks
            .get(editor_ti)
            .and_then(|track| track.clips.get(editor_ci))
            .is_some_and(|clip| index < clip.notes.len());
        if exists {
            app.push_undo();
            if let Some(clip) = app
                .project
                .tracks
                .get_mut(editor_ti)
                .and_then(|track| track.clips.get_mut(editor_ci))
            {
                clip.notes.remove(index);
            }
            app.selected_note = None;
            app.note_drag = None;
            app.status_hint = "已删除音符".to_owned();
            rebuild = true;
        }
    }

    if rebuild || header_rebuild {
        app.rebuild_audio();
    }

    // 卷帘内的播放头
    let local = (app.playhead - clip_start as f32) * 4.0 * app.editor_zoom_x;
    if local >= 0.0 && local <= clip_beats * app.editor_zoom_x {
        let x = grid.left() + local - scroll_x;
        grid_p.line_segment(
            [pos2(x, grid.top()), pos2(x, grid.bottom())],
            Stroke::new(1.5, ACCENT),
        );
    }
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
    if resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if app.note_drag.is_some() || app.note_draw.is_some() || !resp.dragged() {
        return;
    }

    // 用每帧增量，而不是“起点 + 总位移”。到边界后继续拖只会在边界停住，
    // 反向拖会立刻产生视觉移动，不会积累一段看不见的偏移。
    let delta = ui.input(|i| i.pointer.delta());
    app.editor_pitch_offset =
        (app.editor_pitch_offset + delta.y / sem_h.max(1.0)).clamp(pitch_limits.0, pitch_limits.1);
    ui.ctx().request_repaint();
}

/// 标尺/空白处：单击定位播放头，水平拖动平移时间轴。
fn pan_or_seek(
    app: &mut App,
    ui: &mut Ui,
    resp: &egui::Response,
    lane_left: f32,
    bar: f32,
    max_scroll: f32,
) {
    let bars = data::project_bars(&app.project) as f32;
    if resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        // 同样用增量拖动；滚到边界后反向立刻响应。
        let dx = ui.input(|i| i.pointer.delta().x);
        let next = (app.scroll_x - dx).clamp(0.0, max_scroll);
        if (next - app.scroll_x).abs() > 0.01 {
            app.scroll_x = next;
            ui.ctx().request_repaint();
        }
    } else if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if resp.clicked()
        && let Some(pointer) = resp.interact_pointer_pos()
        && bar > 0.0
    {
        let seek = ((pointer.x - lane_left + app.scroll_x) / bar).clamp(0.0, bars);
        app.seek_bars(seek);
        ui.ctx().request_repaint();
    }
}

fn snap(value: f32, step: f32) -> f32 {
    (value / step.max(1e-6)).round() * step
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
