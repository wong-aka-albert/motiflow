//! 顶栏菜单：品牌区、「文件 / 编辑 / 视图 / 轨道 / 播放」五个自绘弹层、窗口按钮。

use std::path::PathBuf;

use eframe::egui::{
    self, Align2, CornerRadius, CursorIcon, PointerButton, Rect, Sense, Stroke, Ui, Vec2,
};

use crate::ui::icons::{self, Icon};
use crate::ui::theme::*;
use crate::ui::{App, PendingAction};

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
        "Motiflow",
        fsb(11.5),
        TEXT_DIM,
        0.0,
    );
    let brand_w = text_size(&p, "Motiflow", fsb(11.5), 0.0).x;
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
    // 多选时菜单文案跟着变：删除入口和 Delete 键走同一个 App 方法。
    let selected_clips = app.selected_clip_refs().len();
    let delete_label = if selected_clips > 1 {
        "删除选中的片段"
    } else {
        "删除片段"
    };
    let items = [
        MenuItem::row("撤销", "Ctrl+Z").enabled_if(app.session.can_undo()),
        MenuItem::row("重做", "Ctrl+Y").enabled_if(app.session.can_redo()),
        MenuItem::row("复制片段", "Ctrl+C").after_sep(),
        MenuItem::row("粘贴片段", "Ctrl+V").enabled_if(app.clip_clipboard.is_some()),
        MenuItem::row("再制片段", "Ctrl+D"),
        MenuItem::row(delete_label, "Delete"),
        MenuItem::row("拆分片段", "Ctrl+E").enabled_if(app.editor_clip().is_some()),
        // 音符剪贴板和片段剪贴板是两回事：卷帘里有选中音符时 Ctrl+C/V 走这两个。
        MenuItem::row("复制音符", "Ctrl+C")
            .after_sep()
            .enabled_if(!app.selected_note_indices().is_empty()),
        MenuItem::row("粘贴音符", "Ctrl+V").enabled_if(!app.note_clipboard.is_empty()),
        MenuItem::row("全选音符", "Ctrl+A")
            .after_sep()
            .enabled_if(app.editor_clip().is_some()),
        MenuItem::row("量化选中音符", "Q").enabled_if(app.editor_clip().is_some()),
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
        5 => {
            app.delete_selected_clips();
        }
        6 => {
            app.split_editor_clip();
        }
        7 => {
            app.copy_notes();
        }
        8 => {
            app.paste_notes();
        }
        9 => {
            app.select_all_notes();
        }
        _ => {
            app.quantize_selected_notes();
        }
    }
    ctx.request_repaint();
}

/// 视图菜单：三块面板的显隐 + 吸附开关/网格档位 + 缩放。
fn view_menu(app: &mut App, ctx: &egui::Context, anchor: Rect) {
    let snap_is = |value: f32| (app.snap_beats - value).abs() < 1e-3;
    let items = [
        MenuItem::tick("浏览器", app.sidebar_open),
        MenuItem::tick("检查器", app.inspector_open),
        MenuItem::tick("钢琴卷帘", app.editor_open),
        MenuItem::tick("速度轨", app.show_tempo_lane).after_sep(),
        MenuItem::tick("段落轨", app.show_section_lane),
        MenuItem::tick("和弦轨", app.show_chord_lane),
        MenuItem::tick("吸附", app.snap_enabled).after_sep(),
        MenuItem::tick("网格 1/16", snap_is(0.25)),
        MenuItem::tick("网格 1/8", snap_is(0.5)),
        MenuItem::tick("网格 1/4", snap_is(1.0)),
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
        3 => app.show_tempo_lane = !app.show_tempo_lane,
        4 => app.show_section_lane = !app.show_section_lane,
        5 => app.show_chord_lane = !app.show_chord_lane,
        6 => app.toggle_snap(),
        7 => app.snap_beats = 0.25,
        8 => app.snap_beats = 0.5,
        9 => app.snap_beats = 1.0,
        10 => app.bar_w = (app.bar_w * 1.25).clamp(52.0, 200.0),
        _ => app.bar_w = (app.bar_w / 1.25).clamp(52.0, 200.0),
    }
    // 行被藏起来时，拖着/选着的速度点就看不见了：一起收掉，
    // 免得方向键和 Del 还在对着一个不存在的行生效。
    if !app.show_tempo_lane {
        app.tempo_drag = None;
        app.tempo_selected = None;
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
        MenuItem::tick("录音后量化（吸附网格）", app.record_quantize),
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
        6 => {
            app.record_quantize = !app.record_quantize;
            app.status_hint = if app.record_quantize {
                format!("录音后量化：开（{} 拍网格）", app.snap_beats)
            } else {
                "录音后量化：关".to_owned()
            };
        }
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
        ExportAudio,
        ExportMidi,
        RevealExport,
        ImportInstrument,
        ImportInstrumentDir,
        ImportVst3,
        ImportVst3Bundle,
        Recent(PathBuf),
    }
    let commands: [(&str, &str, Action); 11] = [
        ("新建工程", "Ctrl+N", Action::New),
        ("打开工程…", "Ctrl+O", Action::Open),
        ("保存", "Ctrl+S", Action::Save),
        ("另存为…", "Ctrl+Shift+S", Action::SaveAs),
        ("导出音频…", "", Action::ExportAudio),
        ("导出 MIDI…", "", Action::ExportMidi),
        ("打开导出文件夹", "", Action::RevealExport),
        ("导入音源…", "", Action::ImportInstrument),
        ("导入音源目录…", "", Action::ImportInstrumentDir),
        ("导入 VST3 插件…", "", Action::ImportVst3),
        ("导入 VST3 插件目录…", "", Action::ImportVst3Bundle),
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
            Action::ExportAudio => app.open_export_dialog(),
            Action::ExportMidi => app.export_midi(),
            Action::RevealExport => app.reveal_last_export(),
            Action::ImportInstrument => app.open_import_dialog(),
            Action::ImportInstrumentDir => app.open_import_dir_dialog(),
            Action::ImportVst3 => app.open_import_vst3_dialog(),
            Action::ImportVst3Bundle => app.open_import_vst3_bundle_dialog(),
            // 最近工程同样要过「未保存改动」这一关。
            Action::Recent(path) => app.request_action(PendingAction::Open(path)),
        }
    }
}

/// 轨道菜单：添加 / 重命名 / 删除当前选中轨道。
fn track_menu(app: &mut App, ctx: &egui::Context, anchor: Rect) {
    let selected = app.selected_track_index();
    let loaded = selected
        .and_then(|index| app.project().tracks.get(index))
        .is_some_and(|track| track.instrument.is_loaded());
    let items: [(&str, &str, bool); 6] = [
        ("添加 MIDI 轨", "", true),
        ("添加音频轨", "", true),
        ("导入音频…", "", true),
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
            1 => app.add_audio_track(),
            2 => app.import_audio_dialog(),
            3 => {
                if let Some(track) = selected {
                    app.begin_track_rename(track);
                }
            }
            4 => {
                if let Some(track) = selected {
                    app.delete_track(track);
                }
            }
            _ => app.unload_instrument(),
        }
    }
}
