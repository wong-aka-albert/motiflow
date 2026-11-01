//! 菜单栏、工具栏、活动栏、浏览器、检查器、底部键盘、状态栏。

use std::path::PathBuf;

use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, PointerButton, Rect, Sense, Stroke, Ui, Vec2,
};

use super::App;
use super::icons::{self, Icon};
use super::theme::*;
use super::widgets::{self, FieldKind};

fn note_name(midi: u8) -> String {
    const N: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    format!("{}{}", N[(midi % 12) as usize], midi as i32 / 12 - 1)
}

pub fn menubar(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_bottom(&p, rect, BORDER);
    let cy = rect.center().y;
    let mut block: Vec<Rect> = Vec::new();

    // 品牌：8px 圆点 + 光晕 + 分隔线
    let dot_c = pos2(rect.left() + 16.0, cy);
    let dot = Rect::from_center_size(dot_c, Vec2::splat(8.0));
    glow(
        &p,
        dot.expand(3.0),
        CornerRadius::same(4),
        alpha(ACCENT, 0.55),
        6.0,
    );
    p.circle_filled(dot_c, 4.0, ACCENT);
    text(
        &p,
        pos2(rect.left() + 28.0, cy),
        Align2::LEFT_CENTER,
        "arranger",
        fsb(11.5),
        TEXT_DIM,
        0.0,
    );
    let brand_w = text_size(&p, "arranger", fsb(11.5), 0.0).x;
    let div_x = rect.left() + 28.0 + brand_w + 12.0;
    p.line_segment(
        [pos2(div_x, cy - 9.0), pos2(div_x, cy + 9.0)],
        Stroke::new(1.0, BORDER),
    );

    // 菜单
    let mut x = div_x + 4.0;
    let mut menu_rects: [Option<Rect>; 5] = [None; 5];
    for (i, label) in ["文件", "编辑", "视图", "轨道", "播放"].iter().enumerate() {
        let tw = text_size(&p, label, f(12.0), 0.0).x;
        let r = Rect::from_min_size(pos2(x, cy - 11.0), Vec2::new(tw + 18.0, 22.0));
        let resp = ui.interact(r, ui.scope_id().with(("menu", i)), Sense::click());
        let active = app.menu_open == Some(i);
        if active {
            p.rect_filled(r, CornerRadius::same(4), alpha(ACCENT, 0.14));
        } else if resp.hovered() {
            p.rect_filled(r, CornerRadius::same(4), HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        text(
            &p,
            pos2(r.left() + 9.0, cy),
            Align2::LEFT_CENTER,
            *label,
            f(12.0),
            if active {
                ACCENT
            } else if resp.hovered() {
                TEXT
            } else {
                TEXT_DIM
            },
            0.0,
        );
        if resp.clicked() {
            // 再点一次同一个菜单是收起；点别的菜单是换过去（不多画两层）。
            app.menu_open = if app.menu_open == Some(i) {
                None
            } else {
                Some(i)
            };
        }
        menu_rects[i] = Some(r);
        block.push(r);
        x += tw + 18.0;
    }
    match app.menu_open {
        Some(MENU_FILE) => {
            if let Some(anchor) = menu_rects[MENU_FILE] {
                file_menu(app, ui.ctx(), anchor);
            }
        }
        Some(MENU_EDIT) => {
            if let Some(anchor) = menu_rects[MENU_EDIT] {
                edit_menu(app, ui.ctx(), anchor);
            }
        }
        Some(MENU_VIEW) => {
            if let Some(anchor) = menu_rects[MENU_VIEW] {
                view_menu(app, ui.ctx(), anchor);
            }
        }
        Some(MENU_TRACK) => {
            if let Some(anchor) = menu_rects[MENU_TRACK] {
                track_menu(app, ui.ctx(), anchor);
            }
        }
        Some(MENU_PLAY) => {
            if let Some(anchor) = menu_rects[MENU_PLAY] {
                play_menu(app, ui.ctx(), anchor);
            }
        }
        _ => {}
    }

    // 窗口按钮：最小化 / 最大化 / 关闭
    let base = rect.right() - 8.0 - (31.0 * 3.0 + 2.0 * 2.0);
    let icons = [Icon::Min, Icon::Max, Icon::Close];
    for (i, icon) in icons.into_iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(base + i as f32 * 33.0, cy - 11.0),
            Vec2::new(31.0, 22.0),
        );
        let resp = ui.interact(r, ui.scope_id().with(("win", i)), Sense::click());
        if resp.hovered() {
            p.rect_filled(r, CornerRadius::same(4), HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let color = if resp.hovered() { TEXT } else { TEXT_FAINT };
        icons::draw(
            &p,
            icon,
            Rect::from_center_size(r.center(), Vec2::splat(15.0)),
            color,
        );
        if resp.clicked() {
            match i {
                0 => ui
                    .ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                1 => {
                    let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                }
                _ => ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }
        block.push(r);
    }

    // 空白处拖动窗口 / 双击最大化
    let hover = ui.input(|i| i.pointer.hover_pos());
    if let Some(pos) = hover
        && rect.contains(pos)
        && !block.iter().any(|r| r.contains(pos))
    {
        if ui.input(|i| i.pointer.primary_pressed()) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if ui.input(|i| i.pointer.button_double_clicked(PointerButton::Primary)) {
            let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
    }
}

/// 顶栏菜单的下标，顺序和 `menubar` 里的标签一致。
const MENU_FILE: usize = 0;
const MENU_EDIT: usize = 1;
const MENU_VIEW: usize = 2;
const MENU_TRACK: usize = 3;
const MENU_PLAY: usize = 4;

/// 一行菜单项。
struct MenuItem {
    label: &'static str,
    shortcut: &'static str,
    enabled: bool,
    /// `Some(bool)` = 可勾选项，表示当前是否勾上。
    checked: Option<bool>,
    /// 这一行之前画一条分隔线。
    sep: bool,
}

impl MenuItem {
    fn row(label: &'static str, shortcut: &'static str) -> Self {
        Self {
            label,
            shortcut,
            enabled: true,
            checked: None,
            sep: false,
        }
    }

    fn tick(label: &'static str, on: bool) -> Self {
        Self {
            label,
            shortcut: "",
            enabled: true,
            checked: Some(on),
            sep: false,
        }
    }

    /// 条件不满足时画成灰的：菜单项不能用就别假装能点。
    fn enabled_if(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    fn after_sep(mut self) -> Self {
        self.sep = true;
        self
    }
}

/// 自绘菜单弹层：返回被点中的行号。
///
/// 「编辑 / 视图 / 播放」三个菜单共用它，顺便把「点外面或 Esc 收起」这条
/// 只写一遍——之前每个菜单都复制一份，漏一处菜单就会关不掉。
fn menu_popup(
    app: &mut App,
    ctx: &egui::Context,
    anchor: Rect,
    id: &'static str,
    width: f32,
    items: &[MenuItem],
) -> Option<usize> {
    const ROW_H: f32 = 26.0;
    const PAD: f32 = 5.0;
    const SEP_H: f32 = 7.0;

    let height = PAD * 2.0
        + items.len() as f32 * ROW_H
        + items.iter().filter(|item| item.sep).count() as f32 * SEP_H;
    let rect = Rect::from_min_size(
        pos2(anchor.left(), anchor.bottom() + 3.0),
        Vec2::new(width, height),
    );
    let mut clicked = None;
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand(8.0));
            let p = ui.painter();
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
            let mut y = rect.top() + PAD;
            for (i, item) in items.iter().enumerate() {
                if item.sep {
                    let sep_y = y + SEP_H * 0.5;
                    p.line_segment(
                        [
                            pos2(rect.left() + 8.0, sep_y),
                            pos2(rect.right() - 8.0, sep_y),
                        ],
                        Stroke::new(1.0, BORDER),
                    );
                    y += SEP_H;
                }
                let row = Rect::from_min_size(
                    pos2(rect.left() + PAD, y),
                    Vec2::new(rect.width() - PAD * 2.0, ROW_H),
                );
                let resp = ui.interact(row, egui::Id::new((id, "row", i)), Sense::click());
                let hot = item.enabled && resp.hovered();
                if hot {
                    p.rect_filled(row, CornerRadius::same(4), HOVER);
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                let text_x = if item.checked.is_some() {
                    let dot = pos2(row.left() + 10.0, row.center().y);
                    if item.checked == Some(true) {
                        p.circle_filled(dot, 2.5, ACCENT);
                    } else {
                        p.circle_stroke(dot, 2.5, Stroke::new(1.0, BORDER_HI));
                    }
                    row.left() + 20.0
                } else {
                    row.left() + 10.0
                };
                let color = if !item.enabled {
                    TEXT_FAINT
                } else if hot {
                    TEXT
                } else {
                    TEXT_DIM
                };
                text(
                    p,
                    pos2(text_x, row.center().y),
                    Align2::LEFT_CENTER,
                    item.label,
                    f(11.5),
                    color,
                    0.0,
                );
                if !item.shortcut.is_empty() {
                    text(
                        p,
                        pos2(row.right() - 10.0, row.center().y),
                        Align2::RIGHT_CENTER,
                        item.shortcut,
                        f(9.0),
                        TEXT_FAINT,
                        0.0,
                    );
                }
                if hot && resp.clicked() {
                    clicked = Some(i);
                }
                y += ROW_H;
            }
        });

    let clicked_outside = ctx.input(|i| i.pointer.any_click())
        && ctx
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| !rect.contains(pos) && !anchor.contains(pos));
    if clicked_outside || clicked.is_some() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.menu_open = None;
    }
    clicked
}

/// 编辑菜单：撤销/重做 + 片段剪贴板。走的是和快捷键同一套 `App` 方法。
fn edit_menu(app: &mut App, ctx: &egui::Context, anchor: Rect) {
    let items = [
        MenuItem::row("撤销", "Ctrl+Z").enabled_if(!app.undo_stack.is_empty()),
        MenuItem::row("重做", "Ctrl+Y").enabled_if(!app.redo_stack.is_empty()),
        MenuItem::row("复制片段", "Ctrl+C").after_sep(),
        MenuItem::row("粘贴片段", "Ctrl+V").enabled_if(app.clip_clipboard.is_some()),
        MenuItem::row("再制片段", "Ctrl+D"),
        MenuItem::row("删除片段", "Delete"),
    ];
    let Some(index) = menu_popup(app, ctx, anchor, "edit_menu_area", 218.0, &items) else {
        return;
    };
    match index {
        0 => app.undo(),
        1 => app.redo(),
        2 => {
            app.copy_clip();
        }
        3 => {
            app.paste_clip();
        }
        4 => {
            app.duplicate_clip();
        }
        _ => {
            let (track, clip) = app.editor_clip;
            app.delete_clip_at(track, clip);
        }
    }
    ctx.request_repaint();
}

/// 视图菜单：三块面板的显隐 + 吸附档位 + 缩放。
fn view_menu(app: &mut App, ctx: &egui::Context, anchor: Rect) {
    let snap_is = |value: f32| (app.snap_beats - value).abs() < 1e-3;
    let items = [
        MenuItem::tick("浏览器", app.sidebar_open),
        MenuItem::tick("检查器", app.inspector_open),
        MenuItem::tick("钢琴卷帘", app.editor_open),
        MenuItem::tick("吸附 1/16", snap_is(0.25)).after_sep(),
        MenuItem::tick("吸附 1/8", snap_is(0.5)),
        MenuItem::tick("吸附 1/4", snap_is(1.0)),
        MenuItem::row("放大", "").after_sep(),
        MenuItem::row("缩小", ""),
    ];
    let Some(index) = menu_popup(app, ctx, anchor, "view_menu_area", 218.0, &items) else {
        return;
    };
    match index {
        0 => app.sidebar_open = !app.sidebar_open,
        1 => app.inspector_open = !app.inspector_open,
        2 => app.editor_open = !app.editor_open,
        3 => app.snap_beats = 0.25,
        4 => app.snap_beats = 0.5,
        5 => app.snap_beats = 1.0,
        6 => app.bar_w = (app.bar_w * 1.25).clamp(52.0, 200.0),
        _ => app.bar_w = (app.bar_w / 1.25).clamp(52.0, 200.0),
    }
    ctx.request_repaint();
}

/// 播放菜单：走带控制。和工具栏按钮是同一批方法。
fn play_menu(app: &mut App, ctx: &egui::Context, anchor: Rect) {
    let items = [
        MenuItem::row(if app.playing { "暂停" } else { "播放" }, "空格"),
        MenuItem::row("停止", ""),
        MenuItem::row("回到开头", ""),
        MenuItem::row("跳到结尾", ""),
        MenuItem::tick("循环", app.loop_on).after_sep(),
        MenuItem::tick("节拍器", app.metro_on),
        MenuItem::row(
            if app.recording {
                "停止录音"
            } else {
                "录音"
            },
            "R",
        )
        .after_sep(),
    ];
    let Some(index) = menu_popup(app, ctx, anchor, "play_menu_area", 218.0, &items) else {
        return;
    };
    match index {
        0 => app.toggle_play(),
        1 => app.stop(),
        2 => app.seek_bars(0.0),
        3 => app.seek_end(),
        4 => app.toggle_loop(),
        5 => app.toggle_metronome(),
        _ => app.toggle_recording(),
    }
    ctx.request_repaint();
}

/// 文件菜单：新建 / 打开 / 保存 / 另存为 + 最近打开。自绘弹层，跟随「文件」按钮。
fn file_menu(app: &mut App, ctx: &egui::Context, anchor: Rect) {
    #[derive(Clone)]
    enum Action {
        New,
        Open,
        Save,
        SaveAs,
        ImportInstrument,
        ImportInstrumentDir,
        Recent(PathBuf),
    }
    let commands: [(&str, &str, Action); 6] = [
        ("新建工程", "Ctrl+N", Action::New),
        ("打开工程…", "Ctrl+O", Action::Open),
        ("保存", "Ctrl+S", Action::Save),
        ("另存为…", "Ctrl+Shift+S", Action::SaveAs),
        ("导入音源…", "", Action::ImportInstrument),
        ("导入音源目录…", "", Action::ImportInstrumentDir),
    ];
    let recents: Vec<PathBuf> = app.recent.iter().take(5).cloned().collect();

    let row_h = 26.0;
    let recent_h = 24.0;
    let header_h = 20.0;
    let width = 306.0;
    let pad = 5.0;
    let height = pad * 2.0
        + commands.len() as f32 * row_h
        + if recents.is_empty() {
            0.0
        } else {
            10.0 + header_h + recents.len() as f32 * recent_h
        };
    let rect = Rect::from_min_size(
        pos2(anchor.left(), anchor.bottom() + 3.0),
        Vec2::new(width, height),
    );
    let mut action = None;
    egui::Area::new(egui::Id::new("file_menu_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand(8.0));
            let p = ui.painter();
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
            let mut y = rect.top() + pad;
            for (i, (label, shortcut, item)) in commands.iter().enumerate() {
                let row = Rect::from_min_size(
                    pos2(rect.left() + pad, y),
                    Vec2::new(rect.width() - pad * 2.0, row_h),
                );
                let resp = ui.interact(row, egui::Id::new(("file_menu_item", i)), Sense::click());
                if resp.hovered() {
                    p.rect_filled(row, CornerRadius::same(4), HOVER);
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                text(
                    p,
                    pos2(row.left() + 10.0, row.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    f(11.5),
                    if resp.hovered() { TEXT } else { TEXT_DIM },
                    0.0,
                );
                text(
                    p,
                    pos2(row.right() - 10.0, row.center().y),
                    Align2::RIGHT_CENTER,
                    shortcut,
                    f(9.0),
                    TEXT_FAINT,
                    0.0,
                );
                if resp.clicked() {
                    action = Some(item.clone());
                }
                y += row_h;
            }

            if !recents.is_empty() {
                let sep_y = y + 4.0;
                p.line_segment(
                    [
                        pos2(rect.left() + 8.0, sep_y),
                        pos2(rect.right() - 8.0, sep_y),
                    ],
                    Stroke::new(1.0, BORDER),
                );
                y += 10.0;
                text(
                    p,
                    pos2(rect.left() + pad + 10.0, y + header_h / 2.0),
                    Align2::LEFT_CENTER,
                    "最近打开",
                    fbd(8.5),
                    TEXT_FAINT,
                    0.7,
                );
                y += header_h;
                for (i, path) in recents.iter().enumerate() {
                    let row = Rect::from_min_size(
                        pos2(rect.left() + pad, y),
                        Vec2::new(rect.width() - pad * 2.0, recent_h),
                    );
                    let resp =
                        ui.interact(row, egui::Id::new(("file_menu_recent", i)), Sense::click());
                    if resp.hovered() {
                        p.rect_filled(row, CornerRadius::same(4), HOVER);
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let name = path
                        .file_stem()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string());
                    let dir = path
                        .parent()
                        .map(|dir| dir.display().to_string())
                        .unwrap_or_default();
                    let name_color = if resp.hovered() { TEXT } else { TEXT_DIM };
                    let name_w = text_size(p, &name, f(11.0), 0.0).x.min(150.0);
                    text_elided(
                        p,
                        pos2(row.left() + 10.0, row.center().y),
                        Align2::LEFT_CENTER,
                        name,
                        f(11.0),
                        name_color,
                        0.0,
                        150.0,
                    );
                    text_elided(
                        p,
                        pos2(row.left() + 16.0 + name_w, row.center().y),
                        Align2::LEFT_CENTER,
                        dir,
                        f(8.5),
                        TEXT_FAINT,
                        0.0,
                        row.width() - name_w - 26.0,
                    );
                    if resp.clicked() {
                        action = Some(Action::Recent(path.clone()));
                    }
                    y += recent_h;
                }
            }
        });

    let clicked_outside = ctx.input(|i| i.pointer.any_click())
        && ctx
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| !rect.contains(pos) && !anchor.contains(pos));
    if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.menu_open = None;
    }
    if let Some(action) = action {
        app.menu_open = None;
        match action {
            Action::New => app.new_project(),
            Action::Open => app.open_dialog(),
            Action::Save => app.save_project(),
            Action::SaveAs => app.save_as_dialog(),
            Action::ImportInstrument => app.open_import_dialog(),
            Action::ImportInstrumentDir => app.open_import_dir_dialog(),
            // 最近工程同样要过「未保存改动」这一关。
            Action::Recent(path) => app.request_action(super::PendingAction::Open(path)),
        }
    }
}

/// 轨道菜单：添加 / 重命名 / 删除当前选中轨道。
fn track_menu(app: &mut App, ctx: &egui::Context, anchor: Rect) {
    let selected = app
        .selected_track
        .filter(|index| *index < app.project.tracks.len());
    let loaded = selected
        .and_then(|index| app.project.tracks.get(index))
        .is_some_and(|track| track.instrument.is_loaded());
    let items: [(&str, &str, bool); 4] = [
        ("添加轨道", "", true),
        ("重命名轨道", "F2", selected.is_some()),
        ("删除轨道", "", selected.is_some()),
        ("卸载音源", "", loaded),
    ];
    let row_h = 26.0;
    let width = 218.0;
    let pad = 5.0;
    let height = pad * 2.0 + items.len() as f32 * row_h;
    let rect = Rect::from_min_size(
        pos2(anchor.left(), anchor.bottom() + 3.0),
        Vec2::new(width, height),
    );
    let mut action = None;
    egui::Area::new(egui::Id::new("track_menu_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect.expand(8.0));
            let p = ui.painter();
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
            for (i, (label, shortcut, enabled)) in items.iter().enumerate() {
                let row = Rect::from_min_size(
                    pos2(rect.left() + pad, rect.top() + pad + i as f32 * row_h),
                    Vec2::new(rect.width() - pad * 2.0, row_h),
                );
                let resp = ui.interact(row, egui::Id::new(("track_menu_item", i)), Sense::click());
                let hot = *enabled && resp.hovered();
                if hot {
                    p.rect_filled(row, CornerRadius::same(4), HOVER);
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                text(
                    p,
                    pos2(row.left() + 10.0, row.center().y),
                    Align2::LEFT_CENTER,
                    label,
                    f(11.5),
                    if !enabled {
                        TEXT_FAINT
                    } else if hot {
                        TEXT
                    } else {
                        TEXT_DIM
                    },
                    0.0,
                );
                if !shortcut.is_empty() {
                    text(
                        p,
                        pos2(row.right() - 10.0, row.center().y),
                        Align2::RIGHT_CENTER,
                        shortcut,
                        f(9.0),
                        TEXT_FAINT,
                        0.0,
                    );
                }
                if hot && resp.clicked() {
                    action = Some(i);
                }
            }
        });

    let clicked_outside = ctx.input(|i| i.pointer.any_click())
        && ctx
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| !rect.contains(pos) && !anchor.contains(pos));
    if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.menu_open = None;
    }
    if let Some(index) = action {
        app.menu_open = None;
        match index {
            0 => app.add_track(),
            1 => {
                if let Some(track) = selected {
                    app.begin_track_rename(track);
                }
            }
            2 => {
                if let Some(track) = selected {
                    app.delete_track(track);
                }
            }
            _ => app.unload_instrument(),
        }
    }
}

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

pub fn toolbar(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, BG2);
    border_bottom(&p, rect, BORDER);
    let cy = rect.center().y;
    let btn_y = cy - 14.5;
    let mut x = rect.left() + 11.0;

    let btn =
        |ui: &mut Ui, x: &mut f32, id: &'static str, icon: Icon, active: bool, tint: Color32| {
            let r = Rect::from_min_size(pos2(*x, btn_y), Vec2::splat(29.0));
            let resp = widgets::icon_button(ui, r, id, icon, active, tint);
            *x += 31.0;
            resp
        };

    if btn(ui, &mut x, "rew", Icon::Start, false, TEXT_DIM).clicked() {
        app.seek_bars(0.0);
        ui.ctx().request_repaint();
    }
    let play_icon = if app.playing { Icon::Pause } else { Icon::Play };
    if btn(ui, &mut x, "play", play_icon, app.playing, TEXT_DIM).clicked() {
        app.toggle_play();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "stop", Icon::Stop, false, TEXT_DIM).clicked() {
        app.stop();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "rec", Icon::Record, app.recording, REC).clicked() {
        app.toggle_recording();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "end", Icon::End, false, TEXT_DIM).clicked() {
        app.seek_end();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "loop", Icon::Loop, app.loop_on, TEXT_DIM).clicked() {
        app.toggle_loop();
        ui.ctx().request_repaint();
    }
    if btn(ui, &mut x, "metro", Icon::Metro, app.metro_on, TEXT_DIM).clicked() {
        app.toggle_metronome();
        ui.ctx().request_repaint();
    }

    x += 5.0;
    p.line_segment(
        [pos2(x + 0.5, cy - 10.0), pos2(x + 0.5, cy + 10.0)],
        Stroke::new(1.0, BORDER),
    );
    x += 11.0;

    // 位置
    let fh = 27.0;
    let fy = cy - fh / 2.0;
    let pos_text = app.position_text();
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(125.0, fh));
    widgets::field(ui, r, "pos", "位置", &pos_text, FieldKind::Pos);
    x += 125.0 + 5.0;

    let bpm = format!(
        "{:.0}",
        app.project.tempo.bpm_at(arranger_core::time::Tick::ZERO)
    );
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(70.0, fh));
    widgets::field(ui, r, "bpm", "BPM", &bpm, FieldKind::Filled);
    x += 70.0 + 5.0;

    let ts = app.project.meter.ts_at(arranger_core::time::Tick::ZERO);
    let ts_text = format!("{}/{}", ts.numerator, ts.denominator);
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(76.0, fh));
    widgets::field(ui, r, "ts", "拍号", &ts_text, FieldKind::Filled);
    x += 76.0 + 5.0;

    let key = if app.project.key.is_empty() {
        "—"
    } else {
        app.project.key.as_str()
    };
    let r = Rect::from_min_size(pos2(x, fy), Vec2::new(82.0, fh));
    widgets::field(ui, r, "key", "调性", key, FieldKind::Filled);
    x += 82.0 + 5.0;

    p.line_segment(
        [pos2(x + 0.5, cy - 10.0), pos2(x + 0.5, cy + 10.0)],
        Stroke::new(1.0, BORDER),
    );
    x += 11.0;

    if btn(
        ui,
        &mut x,
        "undo",
        Icon::Undo,
        !app.undo_stack.is_empty(),
        TEXT_DIM,
    )
    .clicked()
    {
        app.undo();
    }
    if btn(
        ui,
        &mut x,
        "redo",
        Icon::Redo,
        !app.redo_stack.is_empty(),
        TEXT_DIM,
    )
    .clicked()
    {
        app.redo();
    }

    x += 5.0;
    p.line_segment(
        [pos2(x + 0.5, cy - 10.0), pos2(x + 0.5, cy + 10.0)],
        Stroke::new(1.0, BORDER),
    );
    x += 11.0;

    if btn(ui, &mut x, "magnet", Icon::Magnet, true, TEXT_DIM).clicked() {
        app.snap_beats = match app.snap_beats {
            value if value <= 0.25 => 0.5,
            value if value <= 0.5 => 1.0,
            _ => 0.25,
        };
        app.status_hint = format!("吸附：{} 拍", app.snap_beats);
    }
    let snap_text = if app.snap_beats <= 0.25 {
        "1/16"
    } else if app.snap_beats <= 0.5 {
        "1/8"
    } else {
        "1/4"
    };
    let r = Rect::from_min_size(pos2(x + 2.0, fy), Vec2::new(52.0, fh));
    if widgets::plain_field(ui, r, "snap", snap_text).clicked() {
        app.snap_beats = match app.snap_beats {
            value if value <= 0.25 => 0.5,
            value if value <= 0.5 => 1.0,
            _ => 0.25,
        };
        app.status_hint = format!("吸附：{} 拍", app.snap_beats);
    }
    x += 54.0;

    // 右侧缩放
    let right = rect.right() - 11.0;
    let value = format!("{:.0}", app.bar_w);
    let label_w = 26.0;
    let label_x = right;
    text(
        &p,
        pos2(label_x, cy),
        Align2::RIGHT_CENTER,
        &value,
        f(10.5),
        TEXT_DIM,
        0.0,
    );
    let slider_w = 68.0;
    let slider_right = label_x - 6.0 - label_w;
    let slider = Rect::from_min_max(
        pos2(slider_right - slider_w, cy - 1.5),
        pos2(slider_right, cy + 1.5),
    );
    widgets::slider(ui, slider, "zoom", &mut app.bar_w, 52.0, 200.0);
    let icon_r = Rect::from_center_size(pos2(slider.left() - 6.0 - 5.5, cy), Vec2::splat(11.0));
    icons::draw(&p, Icon::Grid, icon_r, TEXT_FAINT);

    let _ = x;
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
    if app.sidebar_open {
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
    let color = if app.sidebar_open {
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
        app.sidebar_open = !app.sidebar_open;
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
        app.audio_popup = !app.audio_popup;
    }
    if app.audio_popup {
        audio_popup(app, ui, gear);
    }
}

/// 齿轮弹层：当前音频输出的真实状态 + 重启引擎。
///
/// 输出设备的选择还没做（下一批），但这里至少能看到「现在开的是哪个设备」。
/// 之前的实现只写一句「设置面板：UI 演示暂未实现」，等于一个假按钮。
fn audio_popup(app: &mut App, ui: &mut Ui, anchor: Rect) {
    let device = app
        .audio
        .as_ref()
        .map(|audio| audio.engine.device_name().to_owned())
        .unwrap_or_else(|| "未打开".to_owned());
    let sample_rate = app
        .audio
        .as_ref()
        .map(|audio| format!("{} Hz", audio.engine.sample_rate()))
        .unwrap_or_else(|| "—".to_owned());
    let channels = app
        .audio
        .as_ref()
        .map(|audio| format!("{}", audio.engine.channels()))
        .unwrap_or_else(|| "—".to_owned());
    let buffer = app
        .audio_options
        .buffer_size
        .map(|frames| format!("{frames} 帧"))
        .unwrap_or_else(|| "设备默认".to_owned());
    let voices = app
        .audio
        .as_ref()
        .map(|audio| format!("{}", audio.engine.active_voices()))
        .unwrap_or_else(|| "0".to_owned());
    let mut rows = vec![
        ("设备", device),
        ("采样率", sample_rate),
        ("声道", channels),
        ("缓冲", buffer),
        ("声部", voices),
    ];
    if let Some(error) = &app.audio_error {
        rows.push(("错误", error.clone()));
    }

    const PAD: f32 = 10.0;
    const HEAD_H: f32 = 24.0;
    const ROW_H: f32 = 20.0;
    const BTN_H: f32 = 26.0;
    let width = 316.0;
    let height = PAD * 2.0 + HEAD_H + rows.len() as f32 * ROW_H + BTN_H + 8.0;
    let rect = Rect::from_min_size(
        pos2(anchor.right() + 8.0, (anchor.bottom() - height).max(8.0)),
        Vec2::new(width, height),
    );
    let ctx = ui.ctx().clone();
    let mut restart = false;
    egui::Area::new(egui::Id::new("audio_popup_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(&ctx, |ui| {
            ui.set_clip_rect(rect.expand(12.0));
            let p = ui.painter();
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
            text(
                p,
                pos2(rect.left() + PAD, rect.top() + PAD + 8.0),
                Align2::LEFT_CENTER,
                "音频输出",
                fbd(9.5),
                TEXT_FAINT,
                0.8,
            );
            let mut y = rect.top() + PAD + HEAD_H;
            for (label, value) in &rows {
                text(
                    p,
                    pos2(rect.left() + PAD, y + ROW_H * 0.5),
                    Align2::LEFT_CENTER,
                    label,
                    f(10.0),
                    TEXT_FAINT,
                    0.0,
                );
                text_elided(
                    p,
                    pos2(rect.left() + PAD + 52.0, y + ROW_H * 0.5),
                    Align2::LEFT_CENTER,
                    value,
                    f(10.5),
                    if *label == "错误" { REC } else { TEXT_DIM },
                    0.0,
                    width - PAD * 2.0 - 52.0,
                );
                y += ROW_H;
            }
            let btn = Rect::from_min_size(
                pos2(rect.left() + PAD, y + 4.0),
                Vec2::new(rect.width() - PAD * 2.0, BTN_H),
            );
            let resp = ui.interact(btn, ui.scope_id().with("audio_restart"), Sense::click());
            p.rect_stroke(
                btn,
                CornerRadius::same(5),
                Stroke::new(1.0, BORDER_HI),
                egui::StrokeKind::Inside,
            );
            if resp.hovered() {
                p.rect_filled(btn, CornerRadius::same(5), HOVER);
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            text(
                p,
                btn.center(),
                Align2::CENTER_CENTER,
                "重启音频引擎",
                f(10.5),
                if resp.hovered() { TEXT } else { TEXT_DIM },
                0.0,
            );
            if resp.clicked() {
                restart = true;
            }
        });

    let clicked_inside = ctx
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|pos| rect.contains(pos) || anchor.contains(pos));
    let clicked = ctx.input(|i| i.pointer.any_click());
    if restart {
        app.audio_popup = false;
        app.rebuild_audio();
        app.status_hint = match &app.audio_error {
            Some(err) => format!("音频重启失败：{err}"),
            None => "音频引擎已重启".to_owned(),
        };
        ctx.request_repaint();
    } else if (clicked && !clicked_inside) || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.audio_popup = false;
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

    let current = app
        .selected_track
        .and_then(|index| app.project.tracks.get(index))
        .map(|track| track.instrument.clone());
    let in_use = match &current {
        Some(arranger_core::project::Instrument::Sfizz { sfz_path }) => Some(sfz_path.clone()),
        _ => None,
    };
    // 列表要「画」也要「改 app」，先拷出绘制需要的最小数据。
    let entries: Vec<(String, PathBuf, f32)> = app
        .instruments
        .entries
        .iter()
        .map(|entry| (entry.name.clone(), entry.path.clone(), entry.gain_db))
        .collect();

    text(
        &p,
        pos2(nx + 8.0, y + 11.5),
        Align2::LEFT_CENTER,
        "已导入",
        fsb(11.0),
        TEXT_DIM,
        0.0,
    );
    text(
        &p,
        pos2(nx + nw - 8.0, y + 11.5),
        Align2::RIGHT_CENTER,
        entries.len().to_string(),
        f(9.0),
        TEXT_FAINT,
        0.0,
    );
    y += 23.0;

    if entries.is_empty() {
        let hint = "还没有导入音源。
点右上角「导入」，或 文件 → 导入音源…
填一个 .sfz 文件，或装音色的目录。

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

    let mut load: Option<PathBuf> = None;
    let mut remove: Option<PathBuf> = None;
    let mut regrade: Option<(PathBuf, f32)> = None;
    for (index, (name, path, gain_db)) in entries.iter().enumerate() {
        let r = Rect::from_min_size(pos2(nx, y), Vec2::new(nw, 23.0));
        // 右侧两个热区：增益片（可拖）和最右的 ×（取消登记）。名字区才是点击区。
        let close = Rect::from_center_size(pos2(r.right() - 12.0, r.center().y), Vec2::splat(14.0));
        let chip = Rect::from_min_size(
            pos2(close.left() - 6.0 - 46.0, r.center().y - 9.0),
            Vec2::new(46.0, 18.0),
        );
        let name_rect = Rect::from_min_max(r.min, pos2(chip.left() - 4.0, r.max.y));
        let resp = ui.interact(name_rect, ui.scope_id().with(("bi", index)), Sense::click());
        let chip_resp = ui.interact(
            chip,
            ui.scope_id().with(("bgain", index)),
            Sense::click_and_drag(),
        );
        let close_resp = ui.interact(close, ui.scope_id().with(("birm", index)), Sense::click());
        let used = in_use.as_ref().is_some_and(|in_use| in_use == path);
        let cursor = app.selected_browser == Some((0, index));
        let hot = resp.hovered() || close_resp.hovered() || chip_resp.hovered();
        if used {
            p.rect_filled(r, CornerRadius::same(4), alpha(ACCENT, 0.14));
            p.circle_filled(pos2(r.left() + 9.0, r.center().y), 2.5, ACCENT);
        } else if cursor || hot {
            p.rect_filled(r, CornerRadius::same(4), HOVER);
        }
        // 登记过的路径可能已经不在磁盘上（音色库挪走了）：标红但仍然留在列表里。
        let missing = !path.is_file();
        let color = if missing {
            REC
        } else if used {
            ACCENT
        } else if hot {
            TEXT
        } else {
            TEXT_DIM
        };
        text_elided(
            &p,
            pos2(r.left() + 19.0, r.center().y),
            Align2::LEFT_CENTER,
            name,
            f(11.0),
            color,
            0.0,
            name_rect.width() - 22.0,
        );

        // 音源增益：属于音源本身，所以放在音源列表里，不放进轨道检查器。
        if chip_resp.hovered() || chip_resp.dragged() {
            p.rect_filled(chip, CornerRadius::same(3), BG0);
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        text(
            &p,
            chip.center(),
            Align2::CENTER_CENTER,
            super::data::gain_text(super::data::db_to_gain(*gain_db)),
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
        if chip_resp.double_clicked() {
            regrade = Some((path.clone(), 0.0));
        } else if chip_resp.dragged() {
            let delta = chip_resp.drag_delta().x * 0.25;
            if delta.abs() > 0.0 {
                regrade = Some((path.clone(), gain_db + delta));
            }
        }

        if close_resp.hovered() || resp.hovered() {
            ui.ctx().set_cursor_icon(if close_resp.hovered() {
                CursorIcon::PointingHand
            } else {
                CursorIcon::Default
            });
        }
        if close_resp.hovered() {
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
        if close_resp.clicked() {
            remove = Some(path.clone());
        } else if resp.clicked() {
            app.selected_browser = Some((0, index));
            // 同名音色很多（`X.sfz` / `X (NoFX).sfz`），点一下给出真实路径。
            app.status_hint = if missing {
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
            app.inspector_open = true;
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
        .selected_track
        .and_then(|i| app.project.tracks.get(i))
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
        if app.selected_track.is_some() {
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
        app.inspector_open = false;
    }

    let body = Rect::from_min_max(pos2(rect.left(), rect.top() + head_h), rect.right_bottom());
    border_bottom(&p, body, BORDER);

    let Some(ti) = app.selected_track else {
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
    let Some(track) = app.project.tracks.get(ti) else {
        return;
    };
    let (name, color, instrument, volume, pan, armed, loaded) = (
        track.name.clone(),
        track.color,
        super::data::instrument_label(&track.instrument),
        track.volume,
        track.pan,
        track.armed,
        track.instrument.is_loaded(),
    );

    let title_y = body.top() + 9.0 + 8.0;
    p.rect_filled(
        Rect::from_min_size(pos2(body.left() + 11.0, title_y - 4.0), Vec2::splat(8.0)),
        CornerRadius::same(2),
        super::data::color32(color),
    );
    text(
        &p,
        pos2(body.left() + 26.0, title_y),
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
    // 没挂音源时把「未加载音源」画淡一点，别让人以为这一轨已经能出声了。
    simple_row(
        &p,
        body,
        y,
        "音色",
        &instrument,
        if loaded { TEXT } else { TEXT_FAINT },
    );
    y += 25.0;

    // 音量：整行可点/可拖，双击回到 100%。
    let volume_rect = mix_row_rect(body, y);
    let volume_resp = ui.interact(
        volume_rect,
        ui.scope_id().with("ins_volume"),
        Sense::click_and_drag(),
    );
    mix_row(
        &p,
        volume_rect,
        "音量",
        &format!("{}%", super::data::volume_percent(volume)),
        ACCENT,
        Some((0.0, volume)),
    );
    if volume_resp.hovered() || volume_resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    if volume_resp.double_clicked() {
        app.push_undo();
        app.set_track_volume(ti, 1.0);
    } else if (volume_resp.dragged() || volume_resp.clicked())
        && let Some(ptr) = volume_resp.interact_pointer_pos()
    {
        if volume_resp.drag_started() || volume_resp.clicked() {
            app.push_undo();
        }
        let t = ((ptr.x - volume_rect.left()) / volume_rect.width().max(1.0)).clamp(0.0, 1.0);
        app.set_track_volume(ti, t);
    }
    y += 25.0;

    // 声像：中线为居中，左右各一半。
    let pan_rect = mix_row_rect(body, y);
    let pan_resp = ui.interact(
        pan_rect,
        ui.scope_id().with("ins_pan"),
        Sense::click_and_drag(),
    );
    mix_row(
        &p,
        pan_rect,
        "声像",
        &super::data::pan_text(pan),
        TEXT,
        Some((0.5, (pan + 1.0) * 0.5)),
    );
    if pan_resp.hovered() || pan_resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    if pan_resp.double_clicked() {
        app.push_undo();
        app.set_track_pan(ti, 0.0);
    } else if (pan_resp.dragged() || pan_resp.clicked())
        && let Some(ptr) = pan_resp.interact_pointer_pos()
    {
        if pan_resp.drag_started() || pan_resp.clicked() {
            app.push_undo();
        }
        let t = ((ptr.x - pan_rect.left()) / pan_rect.width().max(1.0)).clamp(0.0, 1.0);
        app.set_track_pan(ti, t * 2.0 - 1.0);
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

fn midi_popup(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.midi_popup = false;
        return;
    }
    let names = app.midi.devices.clone();
    let selected = app.midi.selected.clone();
    let error = app.midi.error.clone();
    let pos = app.midi_popup_pos;
    let width = 268.0;
    let row_h = 24.0;
    let height = 28.0
        + (names.len().max(1) as f32) * row_h
        + 26.0
        + if error.is_some() { 22.0 } else { 0.0 };
    let mut action: Option<Result<String, ()>> = None;

    egui::Area::new(egui::Id::new("midi_popup_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(&ctx, |ui| {
            let rect = Rect::from_min_size(pos, Vec2::new(width, height));
            ui.set_clip_rect(rect.expand(2.0));
            let pp = ui.painter();
            glow(
                pp,
                rect.translate(Vec2::new(0.0, 4.0)),
                CornerRadius::same(8),
                rgba(0x000000, 0.55),
                12.0,
            );
            pp.rect_filled(rect, CornerRadius::same(7), BG1);
            pp.rect_stroke(
                rect,
                CornerRadius::same(7),
                Stroke::new(1.0, BORDER_HI),
                egui::StrokeKind::Inside,
            );
            text(
                pp,
                pos2(rect.left() + 12.0, rect.top() + 14.0),
                Align2::LEFT_CENTER,
                "MIDI 输入设备",
                fbd(9.5),
                TEXT_FAINT,
                0.6,
            );

            let mut y = rect.top() + 28.0;
            if names.is_empty() {
                text(
                    pp,
                    pos2(rect.left() + 12.0, y + 12.0),
                    Align2::LEFT_CENTER,
                    "没有发现 MIDI 输入",
                    f(10.5),
                    TEXT_FAINT,
                    0.0,
                );
                y += row_h;
            }
            for (index, name) in names.iter().enumerate() {
                let row = Rect::from_min_size(
                    pos2(rect.left() + 6.0, y),
                    Vec2::new(rect.width() - 12.0, row_h),
                );
                let resp =
                    ui.interact(row, ui.scope_id().with(("midi_dev", index)), Sense::click());
                let active = selected.as_deref() == Some(name.as_str());
                if active {
                    pp.rect_filled(row, CornerRadius::same(4), alpha(ACCENT, 0.14));
                } else if resp.hovered() {
                    pp.rect_filled(row, CornerRadius::same(4), HOVER);
                }
                pp.circle_filled(
                    pos2(row.left() + 9.0, row.center().y),
                    2.5,
                    if active { GREEN } else { TEXT_FAINT },
                );
                text_elided(
                    pp,
                    pos2(row.left() + 20.0, row.center().y),
                    Align2::LEFT_CENTER,
                    name,
                    f(10.5),
                    if active || resp.hovered() {
                        TEXT
                    } else {
                        TEXT_DIM
                    },
                    0.0,
                    row.width() - 28.0,
                );
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    action = Some(Ok(name.clone()));
                }
                y += row_h;
            }

            let refresh = Rect::from_min_size(
                pos2(rect.left() + 6.0, y + 2.0),
                Vec2::new(rect.width() - 12.0, row_h),
            );
            let resp = ui.interact(refresh, ui.scope_id().with("midi_refresh"), Sense::click());
            if resp.hovered() {
                pp.rect_filled(refresh, CornerRadius::same(4), HOVER);
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            text(
                pp,
                pos2(refresh.left() + 14.0, refresh.center().y),
                Align2::LEFT_CENTER,
                "↻ 重新扫描设备",
                f(10.5),
                if resp.hovered() { TEXT } else { TEXT_DIM },
                0.0,
            );
            if resp.clicked() {
                action = Some(Err(()));
            }

            if let Some(error) = &error {
                text_elided(
                    pp,
                    pos2(rect.left() + 12.0, rect.bottom() - 12.0),
                    Align2::LEFT_CENTER,
                    error,
                    f(9.0),
                    REC,
                    0.0,
                    rect.width() - 24.0,
                );
            }
        });

    match action {
        Some(Ok(name)) => {
            app.midi.select(&name);
            app.midi_popup = false;
            app.status_hint = match &app.midi.error {
                Some(error) => format!("MIDI：{error}"),
                None => format!("MIDI 输入：{name}"),
            };
        }
        Some(Err(())) => {
            app.midi.refresh();
            app.status_hint = if app.midi.devices.is_empty() {
                "没有发现 MIDI 输入设备".to_owned()
            } else {
                format!("发现 {} 个 MIDI 输入设备", app.midi.devices.len())
            };
        }
        None => {}
    }
}

pub fn keyboard(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().with_clip_rect(rect);
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_top(&p, rect, BORDER_HI);

    // 左侧设备区
    let side = Rect::from_min_max(rect.min, pos2(rect.left() + HEADER_W, rect.bottom()));
    border_right(&p, side, BORDER);
    text(
        &p,
        pos2(side.left() + 10.0, rect.top() + 13.0),
        Align2::LEFT_CENTER,
        "MIDI 输入",
        f(9.0),
        TEXT_FAINT,
        0.7,
    );

    // 电脑键盘演奏开关。默认关：编曲时 A–; 只作为快捷键/文字输入。
    let kb_toggle = Rect::from_min_size(
        pos2(side.right() - 10.0 - 66.0, rect.top() + 4.0),
        Vec2::new(66.0, 17.0),
    );
    let kb_resp = ui.interact(
        kb_toggle,
        ui.scope_id().with("pc_kbd_toggle"),
        Sense::click(),
    );
    let pc_on = app.computer_keyboard;
    if kb_resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    p.rect_filled(
        kb_toggle,
        CornerRadius::same(4),
        if pc_on {
            alpha(ACCENT, 0.16)
        } else if kb_resp.hovered() {
            HOVER
        } else {
            BG2
        },
    );
    p.rect_stroke(
        kb_toggle,
        CornerRadius::same(4),
        Stroke::new(1.0, if pc_on { ACCENT } else { BORDER_HI }),
        egui::StrokeKind::Inside,
    );
    p.circle_filled(
        pos2(kb_toggle.left() + 9.0, kb_toggle.center().y),
        2.2,
        if pc_on { GREEN } else { TEXT_FAINT },
    );
    text(
        &p,
        pos2(kb_toggle.left() + 16.0, kb_toggle.center().y),
        Align2::LEFT_CENTER,
        "电脑键盘",
        f(8.5),
        if pc_on { ACCENT } else { TEXT_DIM },
        0.0,
    );
    if kb_resp.clicked() {
        app.set_computer_keyboard(!pc_on);
        ui.ctx().request_repaint();
    }

    let pick = Rect::from_min_size(
        pos2(side.left() + 10.0, rect.top() + 25.0),
        Vec2::new(side.width() - 20.0, 22.0),
    );
    let resp = ui.interact(pick, ui.scope_id().with("midi_pick"), Sense::click());
    let hot = resp.hovered();
    p.rect_filled(
        pick,
        CornerRadius::same(4),
        if hot { alpha(ACCENT, 0.14) } else { BG2 },
    );
    p.rect_stroke(
        pick,
        CornerRadius::same(4),
        Stroke::new(1.0, if hot { ACCENT } else { BORDER_HI }),
        egui::StrokeKind::Inside,
    );
    let dot = pos2(pick.left() + 10.0, pick.center().y);
    let connected = app.midi.is_connected();
    if connected {
        glow(
            &p,
            Rect::from_center_size(dot, Vec2::splat(5.0)).expand(2.0),
            CornerRadius::same(3),
            alpha(GREEN, 0.7),
            5.0,
        );
    }
    p.circle_filled(dot, 2.5, if connected { GREEN } else { TEXT_FAINT });
    let device_text = app
        .midi
        .selected
        .clone()
        .unwrap_or_else(|| "无设备（点此选择）".to_owned());
    text_elided(
        &p,
        pos2(pick.left() + 21.0, pick.center().y),
        Align2::LEFT_CENTER,
        &device_text,
        f(10.5),
        if hot { TEXT } else { TEXT_DIM },
        0.0,
        pick.width() - 40.0,
    );
    icons::draw(
        &p,
        Icon::Caret,
        Rect::from_center_size(pos2(pick.right() - 11.0, pick.center().y), Vec2::splat(8.0)),
        TEXT_FAINT,
    );
    if hot {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if resp.clicked() {
        app.midi_popup = !app.midi_popup;
        app.midi_popup_pos = pos2(
            pick.left(),
            (pick.top() - (app.midi.devices.len().max(1) as f32 * 24.0 + 68.0)).max(8.0),
        );
    }

    // 底部演奏控制条：力度滑杆 + 八度步进。三段固定列宽，不再让文字
    // 和滑杆抢同一条底线。
    let control_y = rect.top() + 51.0;
    let control_cy = control_y + 9.0;
    text(
        &p,
        pos2(side.left() + 10.0, control_cy),
        Align2::LEFT_CENTER,
        "力度",
        f(8.5),
        TEXT_FAINT,
        0.0,
    );
    let mut velocity = app.note_velocity as f32;
    let vel_rect = Rect::from_min_max(
        pos2(side.left() + 31.0, control_cy - 1.5),
        pos2(side.left() + 92.0, control_cy + 1.5),
    );
    widgets::slider(ui, vel_rect, "key_velocity", &mut velocity, 1.0, 127.0);
    app.note_velocity = velocity.round().clamp(1.0, 127.0) as u8;
    text(
        &p,
        pos2(side.left() + 96.0, control_cy),
        Align2::LEFT_CENTER,
        app.note_velocity.to_string(),
        f(8.5),
        TEXT_DIM,
        0.0,
    );

    // 八度：− C4 +，和电脑键盘 Z/X 共用同一个 `shift_octave`。
    let oct = Rect::from_min_size(
        pos2(side.right() - 10.0 - 58.0, control_y),
        Vec2::new(58.0, 18.0),
    );
    p.rect_filled(oct, CornerRadius::same(4), BG2);
    p.rect_stroke(
        oct,
        CornerRadius::same(4),
        Stroke::new(1.0, BORDER_HI),
        egui::StrokeKind::Inside,
    );
    let minus = Rect::from_min_size(oct.min, Vec2::new(18.0, 18.0));
    let plus = Rect::from_min_size(pos2(oct.right() - 18.0, oct.top()), Vec2::new(18.0, 18.0));
    let minus_resp = ui.interact(minus, ui.scope_id().with("oct_down"), Sense::click());
    let plus_resp = ui.interact(plus, ui.scope_id().with("oct_up"), Sense::click());
    for (resp, btn) in [(&minus_resp, minus), (&plus_resp, plus)] {
        if resp.hovered() {
            p.rect_filled(btn, CornerRadius::same(3), HOVER);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
    }
    text(
        &p,
        minus.center(),
        Align2::CENTER_CENTER,
        "−",
        fbd(11.0),
        TEXT_DIM,
        0.0,
    );
    text(
        &p,
        plus.center(),
        Align2::CENTER_CENTER,
        "+",
        fsb(10.5),
        TEXT_DIM,
        0.0,
    );
    text(
        &p,
        oct.center(),
        Align2::CENTER_CENTER,
        format!("C{}", app.octave),
        fsb(8.5),
        TEXT_DIM,
        0.0,
    );
    if minus_resp.clicked() {
        app.shift_octave(-1);
        ui.ctx().request_repaint();
    }
    if plus_resp.clicked() {
        app.shift_octave(1);
        ui.ctx().request_repaint();
    }

    if app.midi_popup {
        midi_popup(app, ui);
    }

    // 88 键
    let area = Rect::from_min_max(
        pos2(side.right() + 6.0, rect.top() + 4.0),
        pos2(rect.right() - 6.0, rect.bottom()),
    );
    if area.width() <= 0.0 {
        return;
    }
    let white_w = area.width() / 52.0;
    let mut whites: Vec<u8> = Vec::new();
    let mut blacks: Vec<(usize, u8)> = Vec::new();
    let mut wi = 0usize;
    for midi in 21..=108u8 {
        if matches!(midi % 12, 1 | 3 | 6 | 8 | 10) {
            blacks.push((wi, midi));
        } else {
            whites.push(midi);
            wi += 1;
        }
    }

    let now = ui.input(|i| i.time);

    for (i, &midi) in whites.iter().enumerate() {
        let r = Rect::from_min_max(
            pos2(area.left() + i as f32 * white_w, area.top()),
            pos2(area.left() + (i + 1) as f32 * white_w, area.bottom()),
        );
        let resp = ui.interact(r, ui.scope_id().with(("wk", midi)), Sense::click());
        let down = app.held_notes.contains(&midi);
        let (top, bottom) = if down {
            (ACCENT, Color32::from_rgb(0xc9, 0x6f, 0x2c))
        } else if resp.hovered() {
            (
                Color32::from_rgb(0xf1, 0xf2, 0xf5),
                Color32::from_rgb(0xc1, 0xc2, 0xc8),
            )
        } else {
            (
                Color32::from_rgb(0xe8, 0xe9, 0xec),
                Color32::from_rgb(0xb6, 0xb7, 0xbd),
            )
        };
        vgrad(&p, r, top, bottom);
        p.rect_stroke(
            r,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 3,
                se: 3,
            },
            Stroke::new(1.0, Color32::from_rgb(0x26, 0x27, 0x2c)),
            egui::StrokeKind::Inside,
        );
        if midi % 12 == 0 || midi == 21 {
            text(
                &p,
                pos2(r.center().x, r.bottom() - 6.0),
                Align2::CENTER_CENTER,
                note_name(midi),
                fsb(7.0),
                Color32::from_rgb(0x6a, 0x6b, 0x74),
                0.0,
            );
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        // 只在这里触发按下；松开统一由 tick 的全局 primary_down 收尾。
        // 不按单个键的 hover 状态收尾，长按时指针轻微漂移也不会提前 Note Off。
        if resp.is_pointer_button_down_on() && app.mouse_notes.insert(midi) {
            app.note_on(midi, app.note_velocity);
            app.pressed_key = Some((midi, now));
        }
    }

    let black_w = white_w * 0.62;
    let black_h = area.height() * 0.58;
    for &(wi, midi) in &blacks {
        let cx = area.left() + wi as f32 * white_w;
        let r = Rect::from_min_max(
            pos2(cx - black_w / 2.0, area.top()),
            pos2(cx + black_w / 2.0, area.top() + black_h),
        );
        let resp = ui.interact(r, ui.scope_id().with(("bk", midi)), Sense::click());
        let down = app.held_notes.contains(&midi);
        let (top, bottom) = if down {
            (
                Color32::from_rgb(0xc9, 0x6f, 0x2c),
                Color32::from_rgb(0x8f, 0x4a, 0x1c),
            )
        } else {
            (
                Color32::from_rgb(0x2a, 0x2b, 0x31),
                Color32::from_rgb(0x0a, 0x0b, 0x0e),
            )
        };
        glow(
            &p,
            r.translate(Vec2::new(0.0, 3.0)),
            CornerRadius::ZERO,
            rgba(0x000000, 0.6),
            6.0,
        );
        vgrad(&p, r, top, bottom);
        p.rect_stroke(
            r,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 3,
                se: 3,
            },
            Stroke::new(1.0, Color32::BLACK),
            egui::StrokeKind::Inside,
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.is_pointer_button_down_on() && app.mouse_notes.insert(midi) {
            app.note_on(midi, app.note_velocity);
            app.pressed_key = Some((midi, now));
        }
    }
}

pub fn statusbar(app: &App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_top(&p, rect, BORDER);
    let cy = rect.center().y;

    let led = pos2(rect.left() + 13.5, cy);
    let status_text = if app.recording {
        "录音中"
    } else if app.playing {
        "播放中"
    } else {
        "就绪"
    };
    let status_color = if app.recording {
        REC
    } else if app.playing {
        ACCENT
    } else {
        TEXT_FAINT
    };
    if app.playing || app.recording {
        glow(
            &p,
            Rect::from_center_size(led, Vec2::splat(5.0)).expand(2.0),
            CornerRadius::same(3),
            alpha(status_color, 0.7),
            5.0,
        );
    }
    p.circle_filled(led, 2.5, status_color);
    text(
        &p,
        pos2(rect.left() + 21.0, cy),
        Align2::LEFT_CENTER,
        status_text,
        fsb(9.5),
        if app.recording { REC } else { TEXT_DIM },
        0.0,
    );
    let status_w = text_size(&p, status_text, fsb(9.5), 0.0).x;
    text(
        &p,
        pos2(rect.left() + 21.0 + status_w + 14.0, cy),
        Align2::LEFT_CENTER,
        &app.status_hint,
        f(9.5),
        TEXT_FAINT,
        0.0,
    );

    let pos_text = app.position_text();
    let audio_text = app.audio_status_text();
    let midi_text = app
        .midi
        .selected
        .clone()
        .unwrap_or_else(|| "MIDI 未连接".to_owned());
    let voice_text = app
        .audio
        .as_ref()
        .map(|audio| format!("v={}", audio.engine.active_voices()))
        .unwrap_or_else(|| "v=0".to_owned());
    // 尾部状态：音频没起来 / 录音期间改了工程导致音频落后（真实状态，不写死版本号）。
    let (tail_text, tail_color) = if app.audio.is_none() {
        ("NO AUDIO", REC)
    } else if app.audio_stale {
        ("音频待同步", YELLOW)
    } else {
        ("", TEXT_FAINT)
    };
    let project_text = format!(
        "{}{}",
        app.project_name(),
        if app.is_dirty() { " *" } else { "" }
    );
    // 主输出电平：占掉原来 `v=N` 的位置。声部数是诊断信息，挪进 tooltip。
    let meter_w = 56.0;
    let meter_at = 3;
    let items = [
        (
            project_text.as_str(),
            f(9.5),
            if app.is_dirty() { ACCENT } else { TEXT_FAINT },
        ),
        (midi_text.as_str(), f(9.5), TEXT_FAINT),
        (audio_text.as_str(), f(9.5), TEXT_FAINT),
        ("", f(9.5), TEXT_FAINT),
        (pos_text.as_str(), f(9.5), TEXT_FAINT),
        (tail_text, fbd(9.5), tail_color),
    ];
    let widths: Vec<f32> = items
        .iter()
        .enumerate()
        .map(|(i, (s, font, _))| {
            if i == meter_at {
                meter_w
            } else {
                text_size(&p, s, font.clone(), 0.0).x
            }
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 14.0 * (items.len() as f32 - 1.0);
    let mut x = rect.right() - 11.0 - total;
    for (i, (s, font, color)) in items.iter().enumerate() {
        if i == meter_at {
            let meter =
                Rect::from_center_size(pos2(x + meter_w * 0.5, cy), Vec2::new(meter_w, 9.0));
            widgets::level_meter(
                &p,
                meter,
                app.meters.master_l,
                app.meters.master_r,
                GREEN,
                app.meters.clip,
            );
            let hit = ui.interact(
                meter.expand2(Vec2::new(2.0, 4.0)),
                ui.scope_id().with("master_meter"),
                Sense::hover(),
            );
            let (pl, pr) = (app.meters.master_l, app.meters.master_r);
            let over = if app.meters.clip {
                "\n⚠ 过载：峰值超过 0 dBFS，输出被钳成方波（没有总音量可拉，先降低轨道音量）"
            } else {
                ""
            };
            hit.on_hover_text(format!(
                "主输出电平\nL {:.1} dB\nR {:.1} dB\n{}{}",
                db_text(pl),
                db_text(pr),
                voice_text,
                over
            ));
        } else {
            text(
                &p,
                pos2(x, cy),
                Align2::LEFT_CENTER,
                *s,
                font.clone(),
                *color,
                0.0,
            );
        }
        x += widths[i] + 14.0;
    }
}

/// 电平 → 带符号的 dB 文本；静音时显示 `-∞`。
fn db_text(peak: f32) -> String {
    if peak <= 0.0 {
        "-∞".to_owned()
    } else {
        format!("{:+.1}", 20.0 * peak.log10())
    }
}
