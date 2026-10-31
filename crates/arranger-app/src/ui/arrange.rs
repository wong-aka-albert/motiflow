//! 编排区（标尺 / 段落 / 和弦 / 轨道 / 片段 / 播放头）和钢琴卷帘。

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, Vec2,
};

use super::App;
use super::icons;
use super::theme::*;
use super::widgets;

const LOW_PITCH: i32 = 36;
const HIGH_PITCH: i32 = 84;

fn pitch_y(pitch: i32, inner: Rect) -> f32 {
    let t = ((pitch - LOW_PITCH) as f32 / (HIGH_PITCH - LOW_PITCH) as f32).clamp(0.0, 1.0);
    inner.bottom() - t * inner.height()
}

pub fn arrangement(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG2);

    let lane_left = rect.left() + HEADER_W;
    let lane_right = rect.right();
    let lane = Rect::from_min_max(pos2(lane_left, rect.top()), rect.right_bottom());
    let content_w = app.project.bars as f32 * app.bar_w;
    let max_scroll = (content_w - lane.width()).max(0.0);
    app.scroll_x = app.scroll_x.clamp(0.0, max_scroll);

    // Shift + 滚轮横向平移
    if ui
        .input(|i| i.pointer.hover_pos())
        .is_some_and(|q| lane.contains(q))
    {
        let (delta, shift) = ui.input(|i| (i.smooth_scroll_delta, i.modifiers.shift));
        if shift && delta.y.abs() > 0.0 {
            let next = (app.scroll_x - delta.y).clamp(0.0, max_scroll);
            if (next - app.scroll_x).abs() > 0.01 {
                app.scroll_x = next;
                ui.ctx().request_repaint();
            }
        }
    }

    let bar = app.bar_w;
    let scroll = app.scroll_x;
    let lane_p = p.with_clip_rect(lane);

    let mut y = rect.top();
    let ruler = Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), RULER_H));
    y += RULER_H;

    // ---- 标尺 ----
    p.rect_filled(ruler, CornerRadius::ZERO, BG1);
    border_bottom(&p, ruler, BORDER);
    for i in 0..=app.project.bars {
        let x = lane_left + i as f32 * bar - scroll;
        if x < lane_left - 1.0 || x > lane_right {
            continue;
        }
        lane_p.line_segment(
            [pos2(x, ruler.top()), pos2(x, ruler.bottom())],
            Stroke::new(1.0, BORDER),
        );
        if i < app.project.bars {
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
    for i in 0..=app.project.bars {
        let x = lane_left + i as f32 * bar - scroll;
        if x >= lane_left && x <= lane_right {
            lane_p.line_segment(
                [pos2(x, section_row.top()), pos2(x, section_row.bottom())],
                Stroke::new(1.0, rgba(0xffffff, 0.035)),
            );
        }
    }
    for sec in &app.project.sections {
        let x = lane_left + sec.start_bar as f32 * bar - scroll;
        let w = sec.len_bars as f32 * bar;
        if x + w < lane_left || x > lane_right {
            continue;
        }
        let r = Rect::from_min_max(
            pos2(x, section_row.top() + 3.0),
            pos2(x + w, section_row.bottom() - 3.0),
        );
        p.rect_filled(r, CornerRadius::same(3), rgba(0xffffff, 0.06));
        p.rect_stroke(
            r,
            CornerRadius::same(3),
            Stroke::new(1.0, BORDER_HI),
            egui::StrokeKind::Inside,
        );
        text(
            &lane_p,
            r.center(),
            Align2::CENTER_CENTER,
            sec.name,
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
    for i in 0..app.project.bars {
        let x = lane_left + i as f32 * bar - scroll;
        let r = Rect::from_min_max(pos2(x, chord_row.top()), pos2(x + bar, chord_row.bottom()));
        let resp = ui.interact(r, ui.scope_id().with(("chord", i)), Sense::click());
        if resp.hovered() {
            lane_p.rect_filled(r, CornerRadius::ZERO, rgba(0x4fc3d9, 0.09));
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }
        if x >= lane_left && x <= lane_right {
            lane_p.line_segment(
                [pos2(x, chord_row.top()), pos2(x, chord_row.bottom())],
                Stroke::new(1.0, rgba(0x4fc3d9, 0.13)),
            );
        }
        if let Some(chord) = app.project.chords.get(i) {
            text(
                &lane_p,
                pos2(x + bar / 2.0, chord_row.center().y),
                Align2::CENTER_CENTER,
                *chord,
                fbd(12.0),
                CYAN,
                0.3,
            );
        }
    }

    // ---- 轨道 ----
    let any_solo = app.project.tracks.iter().any(|track| track.solo);
    for ti in 0..app.project.tracks.len() {
        let row = Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), TRACK_H));
        y += TRACK_H;
        p.rect_filled(row, CornerRadius::ZERO, BG2);
        border_bottom(&p, row, BORDER);

        // 轨道池背景网格
        lane_p.rect_filled(
            Rect::from_min_max(pos2(lane_left, row.top()), pos2(lane_right, row.bottom())),
            CornerRadius::ZERO,
            BG2,
        );
        let beats = app.project.bars * 4;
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
        let (tname, tinstr, tcolor, tvol, tclips, tmuted, tsolo) = {
            let t = &app.project.tracks[ti];
            (
                t.name,
                t.instr,
                t.color,
                t.vol,
                t.clips.clone(),
                t.muted,
                t.solo,
            )
        };
        let audible = !tmuted && (!any_solo || tsolo);
        let tcolor = if audible { tcolor } else { alpha(tcolor, 0.30) };
        for (ci, clip) in tclips.iter().enumerate() {
            let x = lane_left + clip.start_bar as f32 * bar - scroll;
            let w = clip.len_bars as f32 * bar;
            if x + w < lane_left || x > lane_right {
                continue;
            }
            let r = Rect::from_min_max(
                pos2(x, row.top() + 4.0),
                pos2(x + w, row.top() + 4.0 + (TRACK_H - 9.0)),
            );
            let resp = ui.interact(r, ui.scope_id().with(("clip", ti, ci)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            if resp.clicked() {
                app.selected_track = Some(ti);
                app.editor_clip = (ti, ci);
                app.status_hint = format!("选中片段：{} · {}", tname, tinstr);
                ui.ctx().request_repaint();
            }
            if resp.double_clicked() {
                app.selected_track = Some(ti);
                app.editor_clip = (ti, ci);
                app.editor_open = true;
                app.status_hint = format!("打开片段编辑器：{} · {}", tname, tinstr);
                ui.ctx().request_repaint();
            }

            vgrad(&lane_p, r, rgba(0xffffff, 0.07), rgba(0xffffff, 0.012));
            lane_p.rect_stroke(
                r,
                CornerRadius::same(4),
                Stroke::new(1.0, tcolor),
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
                tcolor,
            );
            text_elided(
                &lane_p,
                pos2(r.left() + 5.0, r.top() + 4.0),
                Align2::LEFT_CENTER,
                tname,
                fsb(8.0),
                tcolor,
                0.0,
                r.width() - 10.0,
            );

            let inner = Rect::from_min_max(
                pos2(r.left() + 4.0, r.top() + 10.0),
                pos2(r.right() - 4.0, r.bottom() - 3.0),
            );
            if inner.width() > 0.0 && inner.height() > 0.0 {
                for n in &clip.notes {
                    let nx = inner.left() + (n.beat / clip.beats().max(0.01)) * inner.width();
                    let nw = (n.len / clip.beats().max(0.01) * inner.width()).max(1.0);
                    let ny = pitch_y(n.pitch, inner);
                    if ny < inner.top() - 2.0 || ny > inner.bottom() + 2.0 {
                        continue;
                    }
                    lane_p.rect_filled(
                        Rect::from_min_size(pos2(nx, ny), Vec2::new(nw, 2.0)),
                        CornerRadius::same(1),
                        alpha(tcolor, 0.62),
                    );
                }
            }
        }

        // 轨道头
        let head = Rect::from_min_max(row.min, pos2(lane_left, row.bottom()));
        let selected = app.selected_track == Some(ti);
        let resp = ui.interact(head, ui.scope_id().with(("thead", ti)), Sense::click());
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
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            app.selected_track = Some(ti);
            app.status_hint = format!("选中轨道：{} · {}", tname, tinstr);
            ui.ctx().request_repaint();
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
            tname,
            f(11.0),
            TEXT,
            0.0,
            head.width() - 25.0 - 72.0,
        );
        text_elided(
            &p,
            pos2(head.left() + 11.0, head.top() + 28.0),
            Align2::LEFT_CENTER,
            tinstr,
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
            pos2(head.right() - 10.0, head.top() + 40.5),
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
    }

    // ---- 添加轨道 ----
    let add = Rect::from_min_size(pos2(rect.left(), y), Vec2::new(rect.width(), ADD_TRACK_H));
    y += ADD_TRACK_H;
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
        app.status_hint = "添加轨道：UI 演示暂未实现".to_owned();
    }
    lane_p.rect_filled(
        Rect::from_min_max(pos2(lane_left, add.top()), pos2(lane_right, add.bottom())),
        CornerRadius::ZERO,
        BG2,
    );

    // ---- 播放头 ----
    let grid_bottom = y.min(rect.bottom());
    let px = lane_left + app.playhead * bar - scroll;
    if px >= lane_left - 1.0 && px <= lane_right {
        let glow_rect = Rect::from_min_max(pos2(px - 1.5, rect.top()), pos2(px + 1.5, grid_bottom));
        glow(
            &lane_p,
            glow_rect,
            CornerRadius::ZERO,
            alpha(ACCENT, 0.45),
            5.0,
        );
        lane_p.line_segment(
            [pos2(px, rect.top()), pos2(px, grid_bottom)],
            Stroke::new(1.5, ACCENT),
        );
        lane_p.add(eframe::egui::Shape::convex_polygon(
            vec![
                pos2(px - 4.5, rect.top()),
                pos2(px + 4.5, rect.top()),
                pos2(px, rect.top() + 7.0),
            ],
            ACCENT,
            Stroke::NONE,
        ));
    }

    let _ = y;
}

// ---------------------------------------------------------------------------
// 钢琴卷帘
// ---------------------------------------------------------------------------

pub fn piano_roll(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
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

    let (track_name, track_color, clip_start, clip_len, clip_beats, notes) = {
        let Some(track) = app.editor_track() else {
            return;
        };
        let Some(clip) = track.clips.get(app.editor_clip.1) else {
            return;
        };
        (
            track.name.to_owned(),
            track.color,
            clip.start_bar,
            clip.len_bars,
            clip.beats(),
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
    text(
        &p,
        pos2(head.left() + 25.0, head.center().y),
        Align2::LEFT_CENTER,
        "未命名片段",
        fsb(10.5),
        TEXT,
        0.0,
    );
    let title_w = text_size(&p, "未命名片段", fsb(10.5), 0.0).x;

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
        (xz_left - 8.0 - meta_x).max(40.0),
    );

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
    let keys = Rect::from_min_max(body.min, pos2(body.left() + keys_w, body.bottom()));
    let grid = Rect::from_min_max(pos2(body.left() + keys_w, body.top()), body.right_bottom());
    if grid.width() <= 0.0 || grid.height() <= 0.0 {
        return;
    }

    let sem_h = app.editor_zoom_y;
    let rows = (body.height() / sem_h).ceil() as i32;
    let (mut lo, mut hi) = (127, 0);
    for n in &notes {
        lo = lo.min(n.pitch);
        hi = hi.max(n.pitch);
    }
    let center = if notes.is_empty() { 48 } else { (lo + hi) / 2 };
    let bottom_pitch = (center - rows / 2).clamp(21, (108 - rows).max(21));
    let grid_p = p.with_clip_rect(grid);
    let keys_p = p.with_clip_rect(keys);

    // 键列
    keys_p.rect_filled(keys, CornerRadius::ZERO, BG1);
    border_right(&keys_p, keys, BORDER_HI);
    for r in 0..rows {
        let pitch = bottom_pitch + r;
        let y0 = body.bottom() - (r + 1) as f32 * sem_h;
        let y1 = y0 + sem_h;
        if y1 < body.top() {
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
        let y0 = body.bottom() - (r + 1) as f32 * sem_h;
        let y1 = y0 + sem_h;
        if y1 < body.top() {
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
        let x = grid.left() + e as f32 * (app.editor_zoom_x / 2.0);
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

    // 音符
    let pointer = ui.input(|i| i.pointer.hover_pos());
    for n in &notes {
        let x = grid.left() + n.beat * app.editor_zoom_x;
        let w = (n.len * app.editor_zoom_x).max(2.0);
        let y0 = body.bottom() - ((n.pitch - bottom_pitch + 1) as f32 * sem_h);
        let h = (sem_h - 1.0).max(2.0);
        if y0 + h < body.top() || y0 > body.bottom() || x + w < grid.left() {
            continue;
        }
        let r = Rect::from_min_max(pos2(x, y0), pos2(x + w, y0 + h));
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
        if hot {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
    }

    // 卷帘内的播放头
    let local = (app.playhead - clip_start as f32) * 4.0 * app.editor_zoom_x;
    if local >= 0.0 && local <= clip_beats * app.editor_zoom_x {
        let x = grid.left() + local;
        grid_p.line_segment(
            [pos2(x, grid.top()), pos2(x, grid.bottom())],
            Stroke::new(1.5, ACCENT),
        );
    }
}
