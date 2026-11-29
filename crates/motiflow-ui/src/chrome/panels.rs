//! 左右两栏：活动栏（含齿轮弹层）、浏览器侧栏、检查器。

use std::path::PathBuf;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, Vec2,
};

use motiflow_core::time::Tick;

use crate::App;
use crate::data;
use crate::icons::{self, Icon};
use crate::instrument_kind::InstrumentKind;
use crate::menu;
use crate::theme::*;

/// 浏览器行里「VST3」标签的宽度（px）：名字的可用宽度要让出这一块。
const VST3_BADGE_W: f32 = 26.0;

/// 把一个交互矩形裁到滚动列表的视口里。
///
/// `painter.with_clip_rect` 只裁**绘制**；`ui.interact` 的命中矩形不看裁区。
/// 半可见的那一行留在视口外的那半截照样会截获点击/拖动/删除：用户点的是
/// 搜索框下方的空白，删掉的却是滚出去的那一条音源。
///
/// 完全不可见（视口外、或者被裁成零面积）返回 `None`：这种情况连命中区都
/// 不该注册，否则 egui 会给一个不存在的控件分配交互 ID。
fn clip_hit(rect: Rect, viewport: Rect) -> Option<Rect> {
    let clipped = rect.intersect(viewport);
    (clipped.width() > 0.0 && clipped.height() > 0.0).then_some(clipped)
}

pub fn activity_bar(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_right(&p, rect, BORDER);

    let bw = 32.0;
    let bx = rect.left() + (rect.width() - bw) / 2.0;
    let browser = Rect::from_min_size(pos2(bx, rect.top() + 8.0), Vec2::splat(bw));
    let resp = ui.interact(browser, ui.scope_id().with("act_browser"), Sense::click());
    if app.view.sidebar_open {
        p.rect_filled(browser, CornerRadius::same(7), alpha(ACCENT, 0.14));
        p.rect_filled(
            Rect::from_min_size(
                pos2(rect.left(), browser.center().y - 8.5),
                Vec2::new(2.0, 17.0),
            ),
            CornerRadius {
                nw: 0,
                ne: 2,
                sw: 0,
                se: 2,
            },
            ACCENT,
        );
    } else if resp.hovered() {
        p.rect_filled(browser, CornerRadius::same(7), HOVER);
    }
    let color = if app.view.sidebar_open {
        ACCENT
    } else if resp.hovered() {
        TEXT
    } else {
        TEXT_DIM
    };
    icons::draw(
        &p,
        Icon::Browser,
        Rect::from_center_size(browser.center(), Vec2::splat(15.0)),
        color,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if resp.clicked() {
        app.view.sidebar_open = !app.view.sidebar_open;
    }

    let gear = Rect::from_min_size(pos2(bx, rect.bottom() - 8.0 - bw), Vec2::splat(bw));
    let resp = ui.interact(gear, ui.scope_id().with("act_gear"), Sense::click());
    if resp.hovered() {
        p.rect_filled(gear, CornerRadius::same(7), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    icons::draw(
        &p,
        Icon::Gear,
        Rect::from_center_size(gear.center(), Vec2::splat(15.0)),
        if resp.hovered() { TEXT } else { TEXT_DIM },
    );
    if resp.clicked() {
        app.view.settings_open = !app.view.settings_open;
        if app.view.settings_open {
            // 打开面板时重新枚举设备：插拔耳机/显示器后菜单里的列表要跟着变。
            app.refresh_output_devices();
            app.refresh_input_devices();
            app.view.settings_scroll = 0.0;
            app.view.settings_midi_scroll = 0.0;
        }
    }
    if app.view.settings_open {
        super::settings::settings_window(app, ui, gear);
    }
}

pub fn sidebar(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_right(&p, rect, BORDER);

    let head_h = 27.0;
    text(
        &p,
        pos2(rect.left() + 11.0, rect.top() + 15.0),
        Align2::LEFT_CENTER,
        "浏览器",
        fbd(9.5),
        TEXT_FAINT,
        0.8,
    );
    // 右上角「导入」：音源只有导入之后才进列表（文件菜单里也有同一个入口）。
    let import = Rect::from_min_size(
        pos2(rect.right() - 11.0 - 30.0, rect.top() + 6.0),
        Vec2::new(30.0, 15.0),
    );
    let resp = ui.interact(import, ui.scope_id().with("browser_import"), Sense::click());
    if resp.hovered() {
        p.rect_filled(import, CornerRadius::same(4), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    text(
        &p,
        import.center(),
        Align2::CENTER_CENTER,
        "导入",
        f(9.5),
        if resp.hovered() { TEXT } else { TEXT_FAINT },
        0.0,
    );
    if resp.clicked() {
        app.open_import_dialog();
    }

    let mut y = rect.top() + head_h;
    let nx = rect.left() + 5.0;
    let nw = rect.width() - 10.0;

    // ---- 搜索 ----
    // 输入框撑满一行、高 24：和下面的音源行同一套边距，眼睛不用找。
    let search = Rect::from_min_size(pos2(nx, y + 1.0), Vec2::new(nw, 24.0));
    // 全局 Id：快捷键层（Esc 清空）也要认这个框，scope 里生成的就认不到了。
    let search_id = egui::Id::new("browser_search");
    y += 27.0;
    let focus_now = std::mem::take(&mut app.view.focus_browser_search);
    if focus_now {
        ui.memory_mut(|memory| memory.request_focus(search_id));
    }
    p.rect_filled(search, CornerRadius::same(4), BG0);
    p.rect_stroke(
        search,
        CornerRadius::same(4),
        Stroke::new(
            1.0,
            if ui.memory(|m| m.has_focus(search_id)) {
                ACCENT
            } else {
                BORDER
            },
        ),
        egui::StrokeKind::Inside,
    );
    // 先记下焦点：egui 的 TextEdit 自己会消费 Esc 去失焦，等它画完再问就晚了。
    let had_focus = ui.memory(|m| m.has_focus(search_id));
    let out = ui.put(
        search.shrink2(Vec2::new(7.0, 2.0)),
        egui::TextEdit::singleline(&mut app.view.browser_query)
            .id(search_id)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .background_color(BG0)
            .hint_text("搜索音源…")
            .font(egui::FontId::proportional(11.0))
            .text_color(TEXT),
    );
    // Esc 清空搜索并交出焦点：这是「搜索框里的 Esc」，不是「取消手势」。
    if (had_focus || out.has_focus()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.view.browser_query.clear();
        ui.memory_mut(|memory| memory.surrender_focus(search_id));
    }
    app.view.browser_search_focused = out.has_focus();
    if out.changed() {
        app.view.browser_scroll = 0.0;
    }
    if !app.view.browser_query.is_empty() {
        let clear = Rect::from_center_size(
            pos2(search.right() - 10.0, search.center().y),
            Vec2::splat(14.0),
        );
        let resp = ui.interact(clear, search_id.with("clear"), Sense::click());
        text(
            &p,
            clear.center(),
            Align2::CENTER_CENTER,
            "×",
            f(11.0),
            if resp.hovered() { TEXT } else { TEXT_FAINT },
            0.0,
        );
        if resp.clicked() {
            app.view.browser_query.clear();
            ui.memory_mut(|memory| memory.request_focus(search_id));
        }
    }

    let current = app.selected_track().map(|track| track.instrument.clone());
    // 「正在使用」对 SFZ 和 VST3 是同一件事：当前轨的音源路径。
    let in_use = match &current {
        Some(motiflow_core::project::Instrument::Sfizz { sfz_path }) => Some(sfz_path.clone()),
        Some(motiflow_core::project::Instrument::Vst3 { plugin_path }) => Some(plugin_path.clone()),
        _ => None,
    };
    // 列表要「画」也要「改 app」，先拷出绘制需要的最小数据。
    // 列表既要「画」也要「改 app」：按搜索过滤，但**带上原下标**——
    // `selected_browser` / `remove` / `regrade` 都按原表下标干活，过滤不会错位。
    let query = app.view.browser_query.clone();
    let registry_total = app.state.instruments.entries.len();
    let recent: Vec<PathBuf> = if app.view.browser_recent_only {
        app.state.settings.recent_instruments().to_vec()
    } else {
        Vec::new()
    };
    let recent_total = recent.len();
    let entries: Vec<(usize, String, PathBuf, f32)> = if app.view.browser_recent_only {
        // 最近使用：按**使用顺序**排，不是按登记表顺序。
        recent
            .iter()
            .filter_map(|path| {
                app.state
                    .instruments
                    .entries
                    .iter()
                    .enumerate()
                    .find(|(_, entry)| &entry.path == path)
                    .filter(|(_, entry)| entry.matches_query(&query))
                    .map(|(index, entry)| {
                        (index, entry.name.clone(), entry.path.clone(), entry.gain_db)
                    })
            })
            .collect()
    } else {
        app.state
            .instruments
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.matches_query(&query))
            .map(|(index, entry)| (index, entry.name.clone(), entry.path.clone(), entry.gain_db))
            .collect()
    };

    // 已导入 / 最近 这个小筛选片。
    let chip = Rect::from_min_size(pos2(nx + 48.0, y + 3.0), Vec2::new(34.0, 17.0));
    let chip_resp = ui.interact(
        chip,
        ui.scope_id().with("browser_recent_filter"),
        Sense::click(),
    );
    if chip_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let chip_on = app.view.browser_recent_only;
    p.rect_filled(
        chip,
        CornerRadius::same(3),
        if chip_on {
            alpha(ACCENT, 0.18)
        } else if chip_resp.hovered() {
            HOVER
        } else {
            BG2
        },
    );
    p.rect_stroke(
        chip,
        CornerRadius::same(3),
        Stroke::new(1.0, if chip_on { ACCENT } else { BORDER }),
        egui::StrokeKind::Inside,
    );
    text(
        &p,
        chip.center(),
        Align2::CENTER_CENTER,
        "最近",
        fbd(8.5),
        if chip_on { ACCENT } else { TEXT_DIM },
        0.0,
    );
    if chip_resp.clicked() {
        app.view.browser_recent_only = !app.view.browser_recent_only;
        app.view.browser_scroll = 0.0;
        app.view.status_hint = if app.view.browser_recent_only {
            "浏览器：只显示最近用过的音源".to_owned()
        } else {
            "浏览器：显示全部已导入音源".to_owned()
        };
    }

    text(
        &p,
        pos2(nx + 8.0, y + 11.5),
        Align2::LEFT_CENTER,
        "已导入",
        fsb(11.0),
        TEXT_DIM,
        0.0,
    );
    let shown = entries.len();
    let total = if app.view.browser_recent_only {
        recent_total
    } else {
        registry_total
    };
    let count_text = if app.view.browser_query.trim().is_empty() && !app.view.browser_recent_only {
        total.to_string()
    } else {
        format!("{shown}/{total}")
    };
    text(
        &p,
        pos2(nx + nw - 8.0, y + 11.5),
        Align2::RIGHT_CENTER,
        count_text,
        f(9.0),
        TEXT_FAINT,
        0.0,
    );
    y += 23.0;

    if !app.view.browser_query.trim().is_empty() {
        if shown == 0 {
            text(
                &p,
                pos2(nx + 8.0, y + 11.5),
                Align2::LEFT_CENTER,
                "没有匹配的音源",
                f(10.0),
                TEXT_FAINT,
                0.0,
            );
        }
    } else if app.view.browser_recent_only && recent_total == 0 {
        let hint = "还没有用过的音源。
点「最近」切回全部列表，双击一个音源就会记进来。";
        wrapped(
            &p,
            Rect::from_min_max(pos2(nx + 5.0, y + 3.0), pos2(nx + nw - 5.0, rect.bottom())),
            hint,
            f(10.0),
            TEXT_FAINT,
            16.5,
        );
    } else if registry_total == 0 {
        let hint = "还没有导入音源。
点右上角「导入」，或 文件 → 导入音源…
.sfz 音色选文件或目录；插件走 文件 → 导入 VST3 插件…

没有音源的轨道照常显示，但不会发声。";
        wrapped(
            &p,
            Rect::from_min_max(pos2(nx + 5.0, y + 3.0), pos2(nx + nw - 5.0, rect.bottom())),
            hint,
            f(10.0),
            TEXT_FAINT,
            16.5,
        );
    }

    // 列表滚动：音源可能有几百条，必须有滚轮 + 可见滚动条。
    // 面板是自定义 painter，不用 ScrollArea，避免重排已有坐标。
    let list_top = y;
    let list_bottom = rect.bottom() - 4.0;
    let list_rect =
        Rect::from_min_max(pos2(rect.left(), list_top), pos2(rect.right(), list_bottom));
    let viewport_h = (list_bottom - list_top).max(1.0);
    let content_h = entries.len() as f32 * 23.0;
    let max_scroll = (content_h - viewport_h).max(0.0);
    if ui.rect_contains_pointer(list_rect) {
        let delta = ui.input(|input| input.smooth_scroll_delta.y);
        if delta != 0.0 {
            app.view.browser_scroll -= delta;
        }
    }
    app.view.browser_scroll = app.view.browser_scroll.clamp(0.0, max_scroll);
    let scroll = app.view.browser_scroll;

    let mut load: Option<PathBuf> = None;
    let mut remove: Option<PathBuf> = None;
    let mut regrade: Option<(PathBuf, f32)> = None;
    #[cfg(test)]
    crate::probe::record_browser_list(list_rect);
    {
        let p = p.with_clip_rect(list_rect);
        let mut y = list_top - scroll;
        for (index, name, path, gain_db) in entries.iter() {
            let r = Rect::from_min_size(pos2(nx, y), Vec2::new(nw, 23.0));
            if r.bottom() <= list_top || r.top() >= list_bottom {
                y += 23.0;
                continue;
            }
            // 右侧两个热区：增益片（可拖）和最右的 ×（取消登记）。名字区才是点击区。
            let close =
                Rect::from_center_size(pos2(r.right() - 12.0, r.center().y), Vec2::splat(14.0));
            let chip = Rect::from_min_size(
                pos2(close.left() - 6.0 - 46.0, r.center().y - 9.0),
                Vec2::new(46.0, 18.0),
            );
            let name_rect = Rect::from_min_max(r.min, pos2(chip.left() - 4.0, r.max.y));
            #[cfg(test)]
            crate::probe::record_browser_row(*index, name_rect);
            // 半可见行：交互矩形也裁到视口。`painter.with_clip_rect` 只管绘制，
            // `interact` 的命中区不看裁区——视口外那半截照样会截获点击/拖动/删除
            // （点搜索框下方的空白，删掉的却是滚出去的那一行）。
            let name_hit = clip_hit(name_rect, list_rect).map(|hit| {
                #[cfg(test)]
                crate::probe::record_browser_row_hit(*index, hit);
                ui.interact(
                    hit,
                    ui.scope_id().with(("bi", index)),
                    Sense::click_and_drag(),
                )
            });
            // 拖到轨头 / 检查器音色行上松手 = 装到那儿（落点在 App::handle_instrument_drop）。
            if name_hit
                .as_ref()
                .is_some_and(|resp| resp.drag_started_by(egui::PointerButton::Primary))
            {
                app.view.browser_drag = Some(path.clone());
                app.view.status_hint = format!("拖到轨道头松手：{name}");
            }
            let dragging_this = app.view.browser_drag.as_deref() == Some(path.as_path());
            if dragging_this {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
            // 完全滚出视口的热区不给 egui 注册命中区（`clip_hit` 返回 `None`）。
            let chip_hit = clip_hit(chip, list_rect).map(|hit| {
                ui.interact(
                    hit,
                    ui.scope_id().with(("bgain", index)),
                    Sense::click_and_drag(),
                )
            });
            let close_hit = clip_hit(close, list_rect)
                .map(|hit| ui.interact(hit, ui.scope_id().with(("birm", index)), Sense::click()));
            let used = in_use.as_ref().is_some_and(|in_use| in_use == path);
            let cursor = app.view.selected_browser == Some((0, *index));
            // 悬停判定一律走裁过的命中区：视口外的像素不该点亮这一行。
            let name_hover = name_hit.as_ref().is_some_and(|resp| resp.hovered());
            let chip_hover = chip_hit.as_ref().is_some_and(|resp| resp.hovered());
            let chip_dragged = chip_hit.as_ref().is_some_and(|resp| resp.dragged());
            let close_hover = close_hit.as_ref().is_some_and(|resp| resp.hovered());
            let hot = name_hover || close_hover || chip_hover;
            if used {
                p.rect_filled(r, CornerRadius::same(4), alpha(ACCENT, 0.14));
            } else if cursor || hot {
                p.rect_filled(r, CornerRadius::same(4), HOVER);
            }
            // 被拖的那一行：底色 + 描边**画在行底色之后**（上面刚铺过 HOVER），
            // 否则鼠标停在行上时就被盖掉——实机看到的就是「拖了没反应」。
            if dragging_this {
                p.rect_filled(r, CornerRadius::same(4), alpha(ACCENT, 0.18));
                p.rect_stroke(
                    r,
                    CornerRadius::same(4),
                    Stroke::new(2.0, ACCENT),
                    egui::StrokeKind::Inside,
                );
            }
            // 登记过的路径可能已经不在磁盘上（音色库挪走了）：标红但仍然留在列表里。
            // `.vst3` 可能是 bundle **目录**，用 exists() 判断；is_file() 对它会永远为假。
            let vst3 = motiflow_workspace::storage::is_vst3_path(path);
            let missing = if vst3 {
                !path.exists()
            } else {
                !path.is_file()
            };
            let color = if missing {
                REC
            } else if used {
                ACCENT
            } else if hot {
                TEXT
            } else {
                TEXT_DIM
            };
            // 乐器图标：一行里最先看到的东西，类别只看名字（`ui::instrument_kind`）。
            // 这个位置原来是「正在使用」的小圆点：点太小，既看不出是哪一轨在用，
            // 也说不出这一条是什么乐器。现在这里画乐器 emoji——正在使用的那条
            // 图标是 ACCENT，加上整行的淡橙底色，比一个 5px 的点显眼。
            let kind = if vst3 {
                InstrumentKind::Plugin
            } else {
                InstrumentKind::of_path(path)
            };
            #[cfg(test)]
            crate::probe::record_browser_icon(
                *index,
                Rect::from_center_size(pos2(r.left() + 9.0, r.center().y), Vec2::splat(12.0)),
            );
            emoji_icon(
                &p,
                pos2(r.left() + 9.0, r.center().y),
                kind.emoji(),
                12.0,
                if used || missing {
                    color
                } else {
                    alpha(color, 0.78)
                },
            );

            // VST3 条目挂一个「VST3」小标签：名字旁边不标的话，和 SFZ 音色在
            // 列表里长得一模一样，用户根本分不清哪个双击是采样器、哪个是插件。
            let badge = vst3.then(|| {
                Rect::from_min_size(
                    pos2(chip.left() - 6.0 - VST3_BADGE_W, r.center().y - 7.0),
                    Vec2::new(VST3_BADGE_W, 14.0),
                )
            });
            let name_width = match badge {
                Some(badge) => (badge.left() - 4.0 - (r.left() + 19.0)).max(0.0),
                None => name_rect.width() - 22.0,
            };
            text_elided(
                &p,
                pos2(r.left() + 19.0, r.center().y),
                Align2::LEFT_CENTER,
                name,
                f(11.0),
                color,
                0.0,
                name_width,
            );
            if let Some(badge) = badge {
                p.rect_filled(badge, CornerRadius::same(3), alpha(ACCENT, 0.16));
                text(
                    &p,
                    badge.center(),
                    Align2::CENTER_CENTER,
                    "VST3",
                    f(8.0),
                    if missing { REC } else { ACCENT },
                    0.0,
                );
            }

            // 音源增益：属于音源本身，所以放在音源列表里，不放进轨道检查器。
            if chip_hover || chip_dragged {
                p.rect_filled(chip, CornerRadius::same(3), BG0);
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
            text(
                &p,
                chip.center(),
                Align2::CENTER_CENTER,
                data::gain_text(data::db_to_gain(*gain_db)),
                f(9.5),
                if gain_db.abs() < 0.05 {
                    TEXT_FAINT
                } else {
                    GREEN
                },
                0.0,
            );
            // 拖动按增量改（0.25 dB/px）：单击不会把值一下甩到 +36，
            // 双击回 0 dB。增益只写登记表一处。
            if chip_hit.as_ref().is_some_and(|resp| resp.double_clicked()) {
                app.view.gain_drag = None;
                regrade = Some((path.clone(), 0.0));
            } else if let Some(resp) = chip_hit.as_ref().filter(|resp| resp.dragged()) {
                // egui 0.37 的 `drag_delta()` 是**本帧位移**（pointer.delta），
                // 在上一帧的增益上累加；拖动中不落盘，松手统一保存。
                if app.view.gain_drag.as_deref() != Some(path.as_path()) {
                    app.view.gain_drag = Some(path.clone());
                }
                let delta = resp.drag_delta().x * 0.25;
                if delta.abs() > 0.0 {
                    regrade = Some((path.clone(), gain_db + delta));
                }
            }
            if chip_hit.as_ref().is_some_and(|resp| resp.drag_stopped()) {
                let was_dragging = app.view.gain_drag.take().is_some();
                // 拖动中为了不卡，每次改值都没落盘；松手补一次。
                if was_dragging
                    && app.state.registry_persist
                    && let Err(err) = app.state.instruments.save()
                {
                    app.view.status_hint = format!("增益已生效，但写配置失败：{err}");
                }
            }

            if close_hover || name_hover {
                ui.ctx().set_cursor_icon(if close_hover {
                    CursorIcon::PointingHand
                } else {
                    CursorIcon::Default
                });
            }
            if close_hover {
                text(
                    &p,
                    close.center(),
                    Align2::CENTER_CENTER,
                    "×",
                    f(11.0),
                    TEXT,
                    0.0,
                );
            }
            if close_hit.as_ref().is_some_and(|resp| resp.clicked()) {
                remove = Some(path.clone());
            } else if let Some(resp) = name_hit.as_ref().filter(|resp| resp.clicked()) {
                app.view.selected_browser = Some((0, *index));
                // 同名音色很多（`X.sfz` / `X (NoFX).sfz`），点一下给出真实路径。
                app.view.status_hint = if missing {
                    format!("文件不在了：{}", path.display())
                } else {
                    format!("双击加载到轨道：{}", path.display())
                };
                if resp.double_clicked() {
                    load = Some(path.clone());
                }
            }
            y += 23.0;
        }
    }

    if max_scroll > 0.0 {
        let track = Rect::from_min_max(
            pos2(rect.right() - 8.0, list_top),
            pos2(rect.right() - 2.0, list_bottom),
        );
        let thumb_h = (viewport_h * viewport_h / content_h).clamp(20.0, viewport_h);
        let travel = (viewport_h - thumb_h).max(1.0);
        let thumb_y = list_top + (scroll / max_scroll) * travel;
        let thumb = Rect::from_min_size(
            pos2(track.left(), thumb_y),
            Vec2::new(track.width(), thumb_h),
        );
        let hit = Rect::from_min_max(
            pos2(track.left() - 2.0, list_top),
            pos2(track.right() + 2.0, list_bottom),
        );
        let resp = ui.interact(
            hit,
            ui.scope_id().with("browser_scrollbar"),
            Sense::click_and_drag(),
        );
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        p.rect_filled(track, CornerRadius::same(3), BG0);
        p.rect_filled(
            thumb,
            CornerRadius::same(3),
            if resp.hovered() || resp.dragged() {
                ACCENT
            } else {
                BORDER
            },
        );
        if (resp.dragged() || resp.clicked())
            && let Some(ptr) = ui.input(|input| input.pointer.interact_pos())
        {
            let center = (ptr.y - list_top - thumb_h * 0.5).clamp(0.0, travel);
            app.view.browser_scroll = (center / travel * max_scroll).clamp(0.0, max_scroll);
        }
    }

    if let Some((path, db)) = regrade {
        app.set_instrument_gain(&path, db);
    }
    if let Some(path) = remove {
        app.remove_instrument(&path);
    }
    if let Some(path) = load {
        app.load_patch(&path);
    }
}

pub fn inspector(app: &mut App, ui: &mut Ui) {
    // 落点每帧重记：检查器收起/没选中轨/这一帧没画到时，旧的矩形必须失效，
    // 否则拖音源经过「上一帧音色行的位置」会无高亮地装到当前轨。
    app.view.instrument_slot = None;
    let rect = ui.max_rect();
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_left(&p, rect, BORDER);

    if rect.width() < 60.0 {
        let icon =
            Rect::from_center_size(pos2(rect.center().x, rect.top() + 22.0), Vec2::splat(15.0));
        let hit = Rect::from_min_size(
            pos2(rect.left(), rect.top() + 10.0),
            Vec2::new(rect.width(), 34.0),
        );
        let resp = ui.interact(hit, ui.scope_id().with("ins_rail"), Sense::click());
        if resp.hovered() {
            p.rect_filled(hit, CornerRadius::ZERO, alpha(ACCENT, 0.14));
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        icons::draw(
            &p,
            Icon::Sliders,
            icon,
            if resp.hovered() { ACCENT } else { TEXT_FAINT },
        );
        if resp.clicked() {
            app.view.inspector_open = true;
        }
        return;
    }

    let head_h = 30.0;
    text(
        &p,
        pos2(rect.left() + 11.0, rect.top() + 15.0),
        Align2::LEFT_CENTER,
        "属性",
        fbd(9.5),
        TEXT_FAINT,
        0.8,
    );

    let scope = app
        .selected_track()
        .map(|t| t.name.clone())
        .unwrap_or_else(|| "未选中".to_owned());
    let collapse = Rect::from_min_size(
        pos2(rect.right() - 11.0 - 18.0, rect.top() + 6.0),
        Vec2::splat(18.0),
    );
    let scope_right = collapse.left() - 6.0;
    text_elided(
        &p,
        pos2(scope_right, rect.top() + 15.0),
        Align2::RIGHT_CENTER,
        scope,
        fsb(10.0),
        if app.selected_track().is_some() {
            ACCENT
        } else {
            TEXT_FAINT
        },
        0.0,
        100.0,
    );

    let resp = ui.interact(collapse, ui.scope_id().with("ins_collapse"), Sense::click());
    if resp.hovered() {
        p.rect_filled(collapse, CornerRadius::same(4), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    icons::draw(
        &p,
        Icon::ChevronRight,
        Rect::from_center_size(collapse.center(), Vec2::splat(14.0)),
        if resp.hovered() { TEXT } else { TEXT_FAINT },
    );
    if resp.clicked() {
        app.view.inspector_open = false;
    }

    let body = Rect::from_min_max(pos2(rect.left(), rect.top() + head_h), rect.right_bottom());
    border_bottom(&p, body, BORDER);

    let Some(ti) = app.selected_track_index() else {
        let text_rect = Rect::from_min_max(
            pos2(body.left() + 12.0, body.top() + 11.0),
            pos2(body.right() - 12.0, body.bottom()),
        );
        wrapped(
            &p,
            text_rect,
            "点一条轨道头，这里显示音色、音量、声像。
音源增益在左侧浏览器里调。",
            f(10.5),
            TEXT_FAINT,
            18.9,
        );
        return;
    };
    let Some(track) = app.project().tracks.get(ti) else {
        return;
    };
    let (name, color, instrument, volume, pan, armed, loaded, is_audio, track_uid) = (
        track.name.clone(),
        track.color,
        data::instrument_label(&track.instrument),
        track.volume,
        track.pan,
        track.armed,
        track.instrument.is_loaded(),
        track.kind == motiflow_core::project::TrackKind::Audio,
        track.uid,
    );
    // VST3 有插件自己的界面（只有插件能画），SFZ 没有。
    let track_is_vst3 = matches!(
        &track.instrument,
        motiflow_core::project::Instrument::Vst3 { .. }
    );

    let title_y = body.top() + 9.0 + 8.0;
    // 色块 = 轨道颜色入口：点一下弹调色板，换色走一次可撤销编辑。
    // 14px 见方 + 8px 间距，和 11.5px 的标题在同一视觉重量上。
    let swatch = Rect::from_center_size(pos2(body.left() + 18.0, title_y), Vec2::splat(14.0));
    // 画 14px、点 24px：色块小，命中区不能跟着小。
    let swatch_hit = Rect::from_center_size(swatch.center(), Vec2::splat(24.0));
    let swatch_resp = ui
        .interact(
            swatch_hit,
            ui.scope_id().with("ins_track_color"),
            Sense::click(),
        )
        .on_hover_text("轨道颜色");
    if swatch_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        p.rect_stroke(
            swatch.expand(1.5),
            CornerRadius::same(3),
            Stroke::new(1.0, TEXT_DIM),
            egui::StrokeKind::Outside,
        );
    }
    p.rect_filled(swatch, CornerRadius::same(2), data::color32(color));
    #[cfg(test)]
    crate::probe::record_color_swatch(color, swatch);
    let mut pick_color = None;
    // 自己排：色块网格按 4 列铺，标题用弹层统一的分组标题。
    const COLS: usize = 4;
    const CELL: f32 = 20.0;
    const GAP: f32 = 6.0;
    let rows = data::TRACK_COLORS.len().div_ceil(COLS);
    let grid_w = COLS as f32 * CELL + (COLS - 1) as f32 * GAP;
    let grid_h = rows as f32 * CELL + (rows - 1) as f32 * GAP;
    menu::dropdown(&swatch_resp, grid_w + menu::PAD * 2.0, |ui| {
        menu::heading(ui, "轨道颜色");
        let (rect, _) = ui.allocate_exact_size(Vec2::new(grid_w, grid_h), Sense::hover());
        let mp = ui.painter().clone();
        for (index, candidate) in data::TRACK_COLORS.iter().enumerate() {
            let cell = Rect::from_min_size(
                pos2(
                    rect.left() + (index % COLS) as f32 * (CELL + GAP),
                    rect.top() + (index / COLS) as f32 * (CELL + GAP),
                ),
                Vec2::splat(CELL),
            );
            let resp = ui.interact(
                cell,
                ui.scope_id().with(("track_color", index)),
                Sense::click(),
            );
            mp.rect_filled(cell, CornerRadius::same(4), *candidate);
            let value = data::color_u32(*candidate);
            if resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                mp.rect_stroke(
                    cell.expand(1.0),
                    CornerRadius::same(4),
                    Stroke::new(1.5, TEXT),
                    egui::StrokeKind::Outside,
                );
            }
            if value == color {
                mp.rect_stroke(
                    cell.expand(1.0),
                    CornerRadius::same(4),
                    Stroke::new(2.0, Color32::WHITE),
                    egui::StrokeKind::Outside,
                );
            }
            #[cfg(test)]
            crate::probe::record_color_swatch(value, cell);
            if resp.clicked() {
                pick_color = Some(value);
                ui.close();
            }
        }
    });
    if let Some(value) = pick_color
        && let Some(track) = app.project().tracks.get(ti)
    {
        let id = track.id;
        app.set_track_color(id, value);
    }
    text(
        &p,
        pos2(body.left() + 34.0, title_y),
        Align2::LEFT_CENTER,
        &name,
        fsb(11.5),
        TEXT,
        0.0,
    );

    let sep_y = body.top() + 34.0 + 7.0;
    p.line_segment(
        [
            pos2(body.left() + 11.0, sep_y),
            pos2(body.right() - 11.0, sep_y),
        ],
        Stroke::new(1.0, BORDER),
    );

    let mut y = sep_y + 10.0;

    // 音频轨：属性面板换成采样参数，不显示音源/插件那一套。
    if is_audio {
        let track_id = app.project().tracks[ti].id;
        let input = app.project().tracks[ti].input;
        let input_rect = mix_row_rect(body, y);
        #[cfg(test)]
        crate::probe::record_inspector_row("audio_input", input_rect);
        let input_label = if input == motiflow_core::project::AudioInputSource::Mic {
            "麦克风"
        } else {
            "系统内录"
        };
        if let Some(selected) = inspector_combo_row(
            ui,
            &p,
            input_rect,
            "输入",
            input_label,
            input,
            &[
                (
                    motiflow_core::project::AudioInputSource::Mic,
                    "麦克风（系统默认输入）",
                ),
                (
                    motiflow_core::project::AudioInputSource::Loopback,
                    "系统内录（WASAPI loopback）",
                ),
            ],
        ) {
            app.set_audio_input(ti, selected);
        }
        y += 25.0;

        let waveform_zoom = app.waveform_zoom(track_id);
        let zoom_rect = mix_row_rect(body, y);
        #[cfg(test)]
        crate::probe::record_inspector_row("waveform_zoom", zoom_rect);
        let zoom_label = match waveform_zoom {
            1.0 => "×1",
            2.0 => "×2",
            4.0 => "×4",
            8.0 => "×8",
            16.0 => "×16",
            _ => "×32",
        };
        if let Some(selected) = inspector_combo_row(
            ui,
            &p,
            zoom_rect,
            "波形",
            zoom_label,
            waveform_zoom,
            &[
                (1.0, "×1"),
                (2.0, "×2"),
                (4.0, "×4"),
                (8.0, "×8"),
                (16.0, "×16"),
                (32.0, "×32"),
            ],
        ) {
            app.set_waveform_zoom(ti, selected);
        }
        y += 25.0;

        let selected = app
            .state
            .refs
            .editor_clip
            .filter(|at| at.track == track_id)
            .and_then(|at| app.project().clip(at).map(|clip| (at, clip)))
            .or_else(|| {
                app.project().tracks.get(ti).and_then(|track| {
                    track
                        .clips
                        .iter()
                        .find(|clip| clip.audio.is_some())
                        .map(|clip| {
                            (
                                motiflow_core::project::ClipRef {
                                    track: track_id,
                                    clip: clip.id,
                                },
                                clip,
                            )
                        })
                })
            });
        let Some((at, clip)) = selected else {
            text_elided(
                &p,
                pos2(body.left() + 10.0, y + 9.0),
                Align2::LEFT_CENTER,
                "还没有音频片段：拖 WAV 进来，或按 R 录音",
                f(10.0),
                TEXT_FAINT,
                0.0,
                body.width() - 20.0,
            );
            return;
        };
        let Some(audio) = &clip.audio else {
            return;
        };
        let clip_name = clip.name.clone();
        let length = clip.length;
        let gain = audio.gain_db;
        let fade_in = audio.fade_in;
        let fade_out = audio.fade_out;
        let clip_start = clip.start;
        let fade_in_ms = (app.project().tempo.tick_to_sec(clip_start + fade_in)
            - app.project().tempo.tick_to_sec(clip_start))
            * 1000.0;
        let fade_out_ms = (app.project().tempo.tick_to_sec(clip_start + fade_out)
            - app.project().tempo.tick_to_sec(clip_start))
            * 1000.0;

        // 片段名（只显示，不在这里改名）。空白区域没有 0 秒 WAV，
        // 它显示的是用户保留的时间线范围。
        let clip_description = if audio.is_empty() {
            let bars = data::tick_span_to_bars(app.project(), clip.start, clip.length);
            if clip_name.is_empty() {
                format!("音频片段 · {bars:.2} 小节")
            } else {
                format!("片段「{clip_name}」· {bars:.2} 小节")
            }
        } else {
            format!("片段「{clip_name}」· {:.2} 秒", audio.duration_sec())
        };
        text_elided(
            &p,
            pos2(body.left() + 10.0, y + 8.0),
            Align2::LEFT_CENTER,
            clip_description,
            fsb(9.5),
            TEXT_DIM,
            0.0,
            body.width() - 20.0,
        );
        y += 20.0;

        let mut drag_params: Option<(f32, Tick, Tick)> = None;
        for (label, value, fill, kind) in [
            (
                "增益",
                format!("{gain:+.1} dB"),
                ((gain + 24.0) / 48.0).clamp(0.0, 1.0),
                0u8,
            ),
            (
                "淡入",
                format!("{fade_in_ms:.0} ms"),
                if length.0 > 0 {
                    fade_in.0 as f32 / (length.0 as f32 * 0.5)
                } else {
                    0.0
                },
                1,
            ),
            (
                "淡出",
                format!("{fade_out_ms:.0} ms"),
                if length.0 > 0 {
                    fade_out.0 as f32 / (length.0 as f32 * 0.5)
                } else {
                    0.0
                },
                2,
            ),
        ] {
            let row = mix_row_rect(body, y);
            let resp = ui.interact(
                row,
                ui.scope_id().with(("ins_audio_param", kind)),
                Sense::click_and_drag(),
            );
            mix_row(
                &p,
                row,
                label,
                &value,
                TEXT,
                Some((0.0, fill.clamp(0.0, 1.0))),
            );
            let dragging = crate::still_dragging_by_primary(ui, app, &resp);
            if resp.hovered() || dragging {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
            }
            if (dragging || resp.clicked())
                && let Some(ptr) = resp
                    .interact_pointer_pos()
                    .or_else(|| ui.input(|i| i.pointer.interact_pos()))
            {
                if resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked() {
                    app.begin_gesture(crate::GestureKind::Structure);
                    app.claim_gesture(resp.id);
                }
                if app.in_gesture() {
                    let t = ((ptr.x - row.left()) / row.width().max(1.0)).clamp(0.0, 1.0);
                    let (next_gain, next_in, next_out) = match kind {
                        0 => ((t * 48.0 - 24.0).clamp(-24.0, 24.0), fade_in, fade_out),
                        1 => (gain, Tick((t * length.0 as f32 * 0.5) as i64), fade_out),
                        _ => (gain, fade_in, Tick((t * length.0 as f32 * 0.5) as i64)),
                    };
                    drag_params = Some((next_gain, next_in, next_out));
                }
            }
            y += 25.0;
        }
        if let Some((next_gain, next_in, next_out)) = drag_params {
            let half = Tick(length.0 / 2);
            app.begin_gesture(crate::GestureKind::Structure);
            app.write_project(|project| {
                let Some(clip) = project.clip_mut(at) else {
                    return;
                };
                let Some(audio) = &mut clip.audio else {
                    return;
                };
                audio.gain_db = next_gain;
                audio.fade_in = next_in.clamp(Tick::ZERO, half);
                audio.fade_out = next_out.clamp(Tick::ZERO, half);
            });
        }
        return;
    }

    // 没挂音源时把「未加载音源」画淡一点，别让人以为这一轨已经能出声了；
    // 文件不在了标红（和浏览器里同一条判断：VST3 可能是 bundle 目录，用 exists）。
    let missing_file = match &app.selected_track().map(|track| track.instrument.clone()) {
        Some(motiflow_core::project::Instrument::Sfizz { sfz_path }) => !sfz_path.is_file(),
        Some(motiflow_core::project::Instrument::Vst3 { plugin_path }) => !plugin_path.exists(),
        _ => false,
    };
    // 音色这一行有两个身份：拖音源进来的落点、点开换音色的入口。
    let slot = mix_row_rect(body, y);
    app.view.instrument_slot = Some(slot);
    // **只在光标真的停在这一行上时才亮**。原来只要在拖音源就亮，可亮的是
    // 「当前选中轨道」那一行——鼠标压在 Bass 上、选中是 Pad，亮的却是 Pad，
    // 看上去像「要装到 Pad」，其实落点是 Bass（或反过来），纯属误导。
    let hovering_slot = app.view.browser_drag.is_some()
        && ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| slot.contains(pos));
    // 整行一个控件：点它是「换音色」。
    //
    // **不弹系统文件框**：音色都登记在左边浏览器里，换音色是「从我的库里挑
    // 一个」；找 .sfz 文件那一步属于「导入」，留在菜单最后一项。
    let pick = ui.interact(slot, ui.scope_id().with("ins_pick"), Sense::click());
    // 底色先铺（拖动落点优先，其次悬停），字和描边压在上面。
    if hovering_slot {
        p.rect_filled(slot, CornerRadius::same(4), alpha(ACCENT, 0.16));
    } else if pick.hovered() {
        p.rect_filled(slot, CornerRadius::same(4), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    text(
        &p,
        pos2(slot.left() + 11.0, slot.center().y),
        Align2::LEFT_CENTER,
        "音色",
        f(11.0),
        TEXT_FAINT,
        0.0,
    );
    // 值右对齐，**给右边的小三角留出位置**——原来这里直接压了一个「替换」
    // 按钮，正好盖在音色名上（`warm_替换`）。
    let caret = pos2(slot.right() - 10.0, slot.center().y);
    let value_right = caret.x - 10.0;
    let value_max = (value_right - (slot.left() + 41.0)).max(0.0);
    let value_color = if missing_file {
        REC
    } else if loaded {
        TEXT
    } else {
        TEXT_FAINT
    };
    text_elided(
        &p,
        pos2(value_right, slot.center().y),
        Align2::RIGHT_CENTER,
        &instrument,
        f(11.0),
        value_color,
        0.0,
        value_max,
    );
    // 乐器图标贴着**名字**左边，不是贴着「音色」标签：这一行是右对齐的，
    // 固定位置的话，短名字（`Pad`）和长名字的图标会离名字一大截。
    // `value_w` 是被省略号砍过之后的实际宽度——砍过就按 `value_max` 算。
    let value_w = text_size(&p, &instrument, f(11.0), 0.0).x.min(value_max);
    let icon_cx = (value_right - value_w - 9.0).max(slot.left() + 41.0);
    let kind = match app.selected_track().map(|track| track.instrument.clone()) {
        Some(instrument) => InstrumentKind::of_instrument(&instrument),
        None => InstrumentKind::Other,
    };
    emoji_icon(
        &p,
        pos2(icon_cx, slot.center().y),
        kind.emoji(),
        11.0,
        if missing_file {
            REC
        } else {
            alpha(value_color, 0.85)
        },
    );
    // 小三角：这一行能点开。
    let caret_color = if pick.hovered() || hovering_slot {
        TEXT
    } else {
        TEXT_FAINT
    };
    p.line_segment(
        [
            pos2(caret.x - 4.0, caret.y - 2.0),
            pos2(caret.x, caret.y + 2.0),
        ],
        Stroke::new(1.2, caret_color),
    );
    p.line_segment(
        [
            pos2(caret.x, caret.y + 2.0),
            pos2(caret.x + 4.0, caret.y - 2.0),
        ],
        Stroke::new(1.2, caret_color),
    );
    if hovering_slot {
        p.rect_stroke(
            slot,
            CornerRadius::same(4),
            Stroke::new(2.0, ACCENT),
            egui::StrokeKind::Inside,
        );
    }

    // 点开是一份**已导入音源的列表**（当前那个打勾），不是文件浏览器。
    // 不克隆整张表：库上千条时每帧克隆一遍是白花的内存/分配。
    // 当前音源两种都认：SFZ 和 VST3 共用这份列表，勾选靠路径比对。
    let current_path = match app.selected_track().map(|track| track.instrument.clone()) {
        Some(motiflow_core::project::Instrument::Sfizz { sfz_path }) => Some(sfz_path),
        Some(motiflow_core::project::Instrument::Vst3 { plugin_path }) => Some(plugin_path),
        _ => None,
    };
    let mut pick_path: Option<PathBuf> = None;
    let mut unload = false;
    let mut from_file = false;
    let mut from_vst3 = false;
    let mut reveal: Option<PathBuf> = None;
    let mut open_editor = false;
    menu::dropdown(&pick, 232.0, |ui| {
        // 插件轨道把“打开界面”放在音色菜单最上面：用户点音色名本来就想调音色，
        // 却被整张音源列表挡住；下面那行独立的“插件界面”按钮在小屏上还容易被
        // 菜单盖住。这里放一份直接入口，不要求和列表抢位置。
        if track_is_vst3 {
            if menu::item(ui, "打开插件界面", "", true).clicked() {
                open_editor = true;
                ui.close();
            }
            menu::separator(ui);
        }
        if app.state.instruments.entries.is_empty() {
            menu::heading(ui, "还没有导入音源");
        }
        // 长列表给个滚动区：菜单不能长到出屏幕。
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for entry in &app.state.instruments.entries {
                    let is_current = current_path.as_deref() == Some(entry.path.as_path());
                    // 名字前面挂乐器图标：列表里几十条同名/近名的音色时，
                    // 「哪几条是鼓」靠图标扫一眼就有。
                    // VST3 后面挂个小标签：两种音源在列表里同名时，用户得能分清点的是哪个。
                    // 不拼字符串——库上千条时每帧一次 format 是白花的分配。
                    let kind = if entry.is_vst3() {
                        InstrumentKind::Plugin
                    } else {
                        InstrumentKind::of_path(&entry.path)
                    };
                    let picked = if entry.is_vst3() {
                        menu::check_emoji(ui, kind.emoji(), entry.name.as_str(), "VST3", is_current)
                    } else {
                        menu::check_emoji(ui, kind.emoji(), entry.name.as_str(), "", is_current)
                    };
                    if picked.clicked() {
                        pick_path = Some(entry.path.clone());
                        ui.close();
                    }
                }
            });
        menu::separator(ui);
        if menu::item(ui, "从文件导入…", "", true).clicked() {
            from_file = true;
            ui.close();
        }
        if menu::item(ui, "导入 VST3 插件…", "", true).clicked() {
            from_vst3 = true;
            ui.close();
        }
        // 「打开目录」：在资源管理器里选中当前音源。找采样、换音色、
        // 看文件到底在哪，都比在浏览器里自己翻目录快。
        if let Some(path) = &current_path
            && menu::item(ui, "在资源管理器中显示", "", true).clicked()
        {
            reveal = Some(path.clone());
            ui.close();
        }
        if loaded && menu::item(ui, "卸载音源", "", true).clicked() {
            unload = true;
            ui.close();
        }
    });
    if open_editor {
        app.open_selected_vst3_editor();
    } else if let Some(path) = pick_path {
        app.drop_instrument(ti, &path);
    } else if from_file {
        // 取消（对话框返回 None）就什么都不做。
        if let Some(path) = crate::dialogs::pick_instrument(app.state.settings.instrument_dir()) {
            // 「导入」得真的进库：只装到轨道上的话，浏览器里没有、重启就丢。
            app.import_instrument_at(ti, &path);
        }
    } else if from_vst3 {
        if let Some(path) = crate::dialogs::pick_vst3_plugin(app.state.settings.instrument_dir()) {
            app.import_instrument_at(ti, &path);
        }
    } else if let Some(path) = reveal {
        if !crate::dialogs::reveal_in_file_manager(&path) {
            app.view.status_hint = format!("打不开文件管理器：{}", path.display());
        }
    } else if unload {
        app.unload_instrument();
    }
    y += 25.0;

    // VST3 轨：「打开插件界面」。插件界面只有插件自己画得出来，
    // 这里只递一个按钮过去。SFZ 没有编辑器，所以这一行只对 VST3 出现。
    if track_is_vst3 {
        let open_rect = mix_row_rect(body, y);
        #[cfg(test)]
        crate::probe::record_inspector_row("vst3_editor", open_rect);
        let resp = ui.interact(
            open_rect,
            ui.scope_id().with("ins_vst3_editor"),
            Sense::click(),
        );
        mix_row(&p, open_rect, "插件界面", "打开…", ACCENT, None);
        if resp.hovered() {
            p.rect_stroke(
                open_rect,
                CornerRadius::same(4),
                Stroke::new(1.0, ACCENT),
                egui::StrokeKind::Inside,
            );
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            app.open_selected_vst3_editor();
        }
        y += 25.0;
    }

    // 插件状态：保存/恢复后每轨一行，短状态在行内，完整原因在 tooltip。
    if track_is_vst3 {
        let badge = app
            .view
            .plugin_state_badges
            .get(&track_uid)
            .cloned()
            .unwrap_or_default();
        let state_rect = mix_row_rect(body, y);
        #[cfg(test)]
        crate::probe::record_inspector_row("plugin_state", state_rect);
        let resp = ui.interact(
            state_rect,
            ui.scope_id().with("ins_plugin_state"),
            Sense::hover(),
        );
        mix_row(&p, state_rect, "插件状态", &badge.short, badge.color, None);
        let _ = resp.on_hover_text(&badge.detail);
        y += 25.0;
    }

    // 音量：整行可点/可拖，双击回到 100%。
    let volume_rect = mix_row_rect(body, y);
    #[cfg(test)]
    crate::probe::record_inspector_row("volume", volume_rect);
    let volume_resp = ui.interact(
        volume_rect,
        ui.scope_id().with("ins_volume"),
        Sense::click_and_drag(),
    );
    mix_row(
        &p,
        volume_rect,
        "音量",
        &format!("{}%", data::volume_percent(volume)),
        ACCENT,
        Some((0.0, volume)),
    );
    // 中键点一下会把 egui 的 `dragged` 清掉，可主键还按着：继续跟手。
    let dragging_primary = crate::still_dragging_by_primary(ui, app, &volume_resp);
    if volume_resp.hovered() || dragging_primary {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    if volume_resp.double_clicked() {
        app.begin_gesture(crate::GestureKind::Realtime);
        app.set_track_volume(ti, 1.0);
        app.commit_gesture();
    } else if (dragging_primary || volume_resp.clicked())
        && let Some(ptr) = volume_resp
            .interact_pointer_pos()
            .or_else(|| ui.input(|i| i.pointer.interact_pos()))
    {
        if volume_resp.drag_started_by(egui::PointerButton::Primary) || volume_resp.clicked() {
            app.begin_gesture(crate::GestureKind::Realtime);
            app.claim_gesture(volume_resp.id);
        }
        // Esc 取消之后事务已经关了，写工程本来就凭句柄进不去（`write_project`）；
        // 这里再显式挡住一次，别把「写不进去」交给下一层去兜。
        if app.in_gesture() {
            let t = ((ptr.x - volume_rect.left()) / volume_rect.width().max(1.0)).clamp(0.0, 1.0);
            app.set_track_volume(ti, t);
        }
    }
    if volume_resp.drag_stopped_by(egui::PointerButton::Primary) {
        // 松手提交：音量没变就不占历史。
        app.commit_gesture();
    }
    y += 25.0;

    // 声像：中线为居中，左右各一半。
    let pan_rect = mix_row_rect(body, y);
    #[cfg(test)]
    crate::probe::record_inspector_row("pan", pan_rect);
    let pan_resp = ui.interact(
        pan_rect,
        ui.scope_id().with("ins_pan"),
        Sense::click_and_drag(),
    );
    mix_row(
        &p,
        pan_rect,
        "声像",
        &data::pan_text(pan),
        TEXT,
        Some((0.5, (pan + 1.0) * 0.5)),
    );
    let dragging_primary = crate::still_dragging_by_primary(ui, app, &pan_resp);
    if pan_resp.hovered() || dragging_primary {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    if pan_resp.double_clicked() {
        app.begin_gesture(crate::GestureKind::Realtime);
        app.set_track_pan(ti, 0.0);
        app.commit_gesture();
    } else if (dragging_primary || pan_resp.clicked())
        && let Some(ptr) = pan_resp
            .interact_pointer_pos()
            .or_else(|| ui.input(|i| i.pointer.interact_pos()))
    {
        if pan_resp.drag_started_by(egui::PointerButton::Primary) || pan_resp.clicked() {
            app.begin_gesture(crate::GestureKind::Realtime);
            app.claim_gesture(pan_resp.id);
        }
        if app.in_gesture() {
            let t = ((ptr.x - pan_rect.left()) / pan_rect.width().max(1.0)).clamp(0.0, 1.0);
            app.set_track_pan(ti, t * 2.0 - 1.0);
        }
    }
    if pan_resp.drag_stopped_by(egui::PointerButton::Primary) {
        app.commit_gesture();
    }
    y += 25.0;

    simple_row(
        &p,
        body,
        y,
        "录音准备",
        if armed { "ON" } else { "OFF" },
        if armed { REC } else { TEXT_FAINT },
    );
}

/// 检查器的紧凑下拉行：外观与音色行一致，整行可点，菜单只在点击后展开。
///
/// 不在这里塞默认 `ComboBox`：它的按钮 padding、字号和圆角都属于表单控件，
/// 放进这组 22px 自绘属性行会突兀地变成一个大输入框。
fn inspector_combo_row<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &egui::Painter,
    rect: Rect,
    label: &str,
    value: &str,
    selected: T,
    options: &[(T, &str)],
) -> Option<T> {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("inspector_combo", label)),
        Sense::click(),
    );
    mix_row(p, rect, label, "", TEXT, None);
    if response.hovered() {
        p.rect_filled(rect, CornerRadius::same(4), HOVER);
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        // `mix_row` 已经写了标签；悬停底色后补写一次，避免被底色盖住。
        text(
            p,
            pos2(rect.left() + 7.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            f(11.0),
            TEXT_FAINT,
            0.0,
        );
    }

    let caret = pos2(rect.right() - 10.0, rect.center().y);
    let value_right = caret.x - 10.0;
    text_elided(
        p,
        pos2(value_right, rect.center().y),
        Align2::RIGHT_CENTER,
        value,
        f(11.0),
        TEXT,
        0.0,
        (value_right - (rect.left() + 41.0)).max(0.0),
    );
    let caret_color = if response.hovered() { TEXT } else { TEXT_FAINT };
    p.line_segment(
        [
            pos2(caret.x - 3.0, caret.y - 1.5),
            pos2(caret.x, caret.y + 1.5),
        ],
        Stroke::new(1.2, caret_color),
    );
    p.line_segment(
        [
            pos2(caret.x, caret.y + 1.5),
            pos2(caret.x + 3.0, caret.y - 1.5),
        ],
        Stroke::new(1.2, caret_color),
    );

    let mut picked = None;
    menu::dropdown(&response, rect.width().max(menu::WIDTH), |ui| {
        for (candidate, option_label) in options {
            if menu::check(ui, option_label, selected == *candidate).clicked() {
                picked = Some(*candidate);
                ui.close();
            }
        }
    });
    picked
}

/// 检查器里一行「标签 + 值」的只读行。
fn simple_row(p: &egui::Painter, body: Rect, y: f32, label: &str, value: &str, color: Color32) {
    text(
        p,
        pos2(body.left() + 11.0, y + 7.5),
        Align2::LEFT_CENTER,
        label,
        f(11.0),
        TEXT_FAINT,
        0.0,
    );
    text(
        p,
        pos2(body.right() - 11.0, y + 7.5),
        Align2::RIGHT_CENTER,
        value,
        f(11.0),
        color,
        0.0,
    );
}

/// 可调参数行的命中/绘制矩形。
fn mix_row_rect(body: Rect, y: f32) -> Rect {
    Rect::from_min_size(
        pos2(body.left() + 6.0, y - 3.0),
        Vec2::new(body.width() - 12.0, 22.0),
    )
}

/// 可调参数行：背景填充条 + 标签 + 值。`fill` 是 (起点, 终点) 的 0..1 比例。
fn mix_row(
    p: &egui::Painter,
    rect: Rect,
    label: &str,
    value: &str,
    color: Color32,
    fill: Option<(f32, f32)>,
) {
    p.rect_filled(rect, CornerRadius::same(4), BG0);
    if let Some((from, to)) = fill {
        let (a, b) = if from <= to { (from, to) } else { (to, from) };
        if b - a > 0.002 {
            p.rect_filled(
                Rect::from_min_max(
                    pos2(rect.left() + rect.width() * a, rect.top() + 1.5),
                    pos2(rect.left() + rect.width() * b, rect.bottom() - 1.5),
                ),
                CornerRadius::same(3),
                alpha(color, 0.24),
            );
        }
    }
    text(
        p,
        pos2(rect.left() + 7.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        f(11.0),
        TEXT_FAINT,
        0.0,
    );
    text(
        p,
        pos2(rect.right() - 7.0, rect.center().y),
        Align2::RIGHT_CENTER,
        value,
        f(11.0),
        color,
        0.0,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 检查器的拖动收尾必须按 primary 限定（复核 5.1）。
    ///
    /// 这条锁的是 **egui 的约定**，不是我们自己的逻辑：`interaction.rs` 处理
    /// `PointerEvent::Released { button: _ }` 时根本不看键种，任一键松开都会
    /// 结束当前拖动。所以「primary 按着拖音量、中键点一下」会让 `drag_stopped()`
    /// 提前成立：检查器当场提交，之后指针再怎么移都写不进去（拖动已经没了，
    /// `drag_started()` 也不会重新触发），最终值停在提前提交的位置。
    ///
    /// `drag_stopped_by(Primary)` 不会提前成立——检查器现在用的就是它。
    /// 哪天升级 egui 改了这条语义，先炸的是这里；炸了再回来看收尾条件。
    #[test]
    fn a_secondary_release_ends_the_drag_while_primary_is_still_down() {
        let ctx = egui::Context::default();
        let center = pos2(100.0, 100.0);

        probe(&ctx, vec![egui::Event::PointerMoved(center)]);
        probe(
            &ctx,
            vec![button(center, egui::PointerButton::Primary, true)],
        );
        // 移出点击容差（默认 6px）才算真拖起来。
        let dragging = probe(
            &ctx,
            vec![egui::Event::PointerMoved(center + Vec2::new(40.0, 0.0))],
        );
        assert!(dragging.0 && dragging.1, "左键拖动应当开始");
        assert!(!dragging.2, "还没松手，不该有收尾");

        probe(
            &ctx,
            vec![button(center, egui::PointerButton::Secondary, true)],
        );
        // 中键松开，左键还按着。
        let other_released = probe(
            &ctx,
            vec![button(center, egui::PointerButton::Secondary, false)],
        );

        assert!(
            other_released.2,
            "egui 对任一键释放都会报 drag_stopped()，所以检查器不能只看它"
        );
        assert!(
            !other_released.3,
            "按 primary 限定之后，中键松开不算这次拖动收尾"
        );
        assert!(
            !other_released.1,
            "拖动已被 egui 清掉：后续移动不会再有写入，这正是提前提交的后果"
        );
    }

    fn button(pos: egui::Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::default(),
        }
    }

    /// 跑一帧：在固定矩形上做一个可拖控件，返回这一帧的四个判定。
    fn probe(ctx: &egui::Context, events: Vec<egui::Event>) -> (bool, bool, bool, bool) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), Vec2::splat(400.0))),
            events,
            ..Default::default()
        };
        let mut seen = (false, false, false, false);
        let mut out = ctx.run_ui(input, |ui| {
            let rect = Rect::from_min_size(pos2(50.0, 50.0), Vec2::splat(100.0));
            let resp = ui.interact(rect, egui::Id::new("probe"), Sense::click_and_drag());
            seen = (
                resp.dragged(),
                resp.dragged_by(egui::PointerButton::Primary),
                resp.drag_stopped(),
                resp.drag_stopped_by(egui::PointerButton::Primary),
            );
        });
        // 没有渲染器接手纹理，得自己清掉，否则 drop 时 panic。
        out.textures_delta.clear();
        seen
    }
}
