//! 「导出音频…」弹窗：范围 / 采样率 / 位深 / 收尾余量。

use eframe::egui::{self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, Vec2};

use crate::ui::chrome::dialogs::dialog_button;
use crate::ui::theme::*;
use crate::ui::{App, ExportDialog};

use motiflow_audio::{ExportOptions, ExportRange, WavEncoding};

/// 导出弹窗。模态：点外面不关闭，Esc 由 `handle_clip_shortcuts` 统一收口。
pub fn export_audio(app: &mut App, ctx: &egui::Context) {
    let Some(dialog) = app.export_dialog else {
        return;
    };
    let project = app.project().clone();
    let loop_available = project.loop_range.is_some_and(|(start, end)| end > start);
    let mut next = dialog;
    // 工程里没有循环区时不能停在「循环区」上（换工程/删循环之后会残留）。
    if !loop_available && next.range == ExportRange::Loop {
        next.range = ExportRange::Project;
    }

    let screen = ctx.content_rect();
    let rect = Rect::from_center_size(screen.center(), Vec2::new(420.0, 306.0));
    let mut close = false;
    let mut confirm = false;

    egui::Area::new(egui::Id::new("export_audio_area"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(screen);
            // 遮罩吃掉所有点击：这是模态弹窗，点外面不能关。
            let _overlay = ui.interact(
                screen,
                egui::Id::new("export_audio_overlay"),
                Sense::click(),
            );
            let painter = ui.painter().clone();
            let p = &painter;
            p.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(160));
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
                "导出音频",
                fbd(11.5),
                TEXT,
                0.0,
            );
            let note = format!(
                "{} · 主输出/限幅沿用播放设置 · 立体声 WAV",
                app.project_name()
            );
            text(
                p,
                pos2(rect.left() + 18.0, rect.top() + 41.0),
                Align2::LEFT_CENTER,
                &note,
                f(9.5),
                TEXT_FAINT,
                0.0,
            );

            let label_x = rect.left() + 18.0;
            let chips_x = rect.left() + 96.0;
            let mut y = rect.top() + 66.0;

            // 范围
            text(
                p,
                pos2(label_x, y + 13.0),
                Align2::LEFT_CENTER,
                "范围",
                f(10.5),
                TEXT_DIM,
                0.0,
            );
            let mut x = chips_x;
            let ranges = [
                (ExportRange::Project, "整首", true, "whole"),
                (ExportRange::Loop, "循环区", loop_available, "loop"),
            ];
            for (value, label, enabled, id) in ranges {
                let chip = Rect::from_min_size(pos2(x, y), Vec2::new(78.0, 26.0));
                if choice_chip(
                    ui,
                    p,
                    chip,
                    &format!("export_range_{id}"),
                    label,
                    next.range == value,
                    enabled,
                ) {
                    next.range = value;
                }
                x += 84.0;
            }
            if !loop_available {
                text(
                    p,
                    pos2(x + 4.0, y + 13.0),
                    Align2::LEFT_CENTER,
                    "工程没有循环区",
                    f(9.0),
                    TEXT_FAINT,
                    0.0,
                );
            }
            y += 38.0;

            // 采样率
            text(
                p,
                pos2(label_x, y + 13.0),
                Align2::LEFT_CENTER,
                "采样率",
                f(10.5),
                TEXT_DIM,
                0.0,
            );
            let mut x = chips_x;
            for rate in ExportDialog::SAMPLE_RATES {
                let chip = Rect::from_min_size(pos2(x, y), Vec2::new(70.0, 26.0));
                let label = if rate % 1000 == 0 {
                    format!("{} kHz", rate / 1000)
                } else {
                    format!("{:.1} kHz", f64::from(rate) / 1000.0)
                };
                if choice_chip(
                    ui,
                    p,
                    chip,
                    &format!("export_rate_{rate}"),
                    &label,
                    next.sample_rate == rate,
                    true,
                ) {
                    next.sample_rate = rate;
                }
                x += 76.0;
            }
            y += 38.0;

            // 位深
            text(
                p,
                pos2(label_x, y + 13.0),
                Align2::LEFT_CENTER,
                "位深",
                f(10.5),
                TEXT_DIM,
                0.0,
            );
            let mut x = chips_x;
            for encoding in WavEncoding::ALL {
                let chip = Rect::from_min_size(pos2(x, y), Vec2::new(70.0, 26.0));
                let label = match encoding {
                    WavEncoding::Pcm16 => "16 bit",
                    WavEncoding::Pcm24 => "24 bit",
                    WavEncoding::Float32 => "32f",
                };
                if choice_chip(
                    ui,
                    p,
                    chip,
                    &format!("export_bits_{}", encoding.bits()),
                    label,
                    next.encoding == encoding,
                    true,
                ) {
                    next.encoding = encoding;
                }
                x += 76.0;
            }
            y += 38.0;

            // 尾音
            text(
                p,
                pos2(label_x, y + 13.0),
                Align2::LEFT_CENTER,
                "收尾余量",
                f(10.5),
                TEXT_DIM,
                0.0,
            );
            let mut x = chips_x;
            for tail in ExportDialog::TAILS {
                let chip = Rect::from_min_size(pos2(x, y), Vec2::new(52.0, 26.0));
                let label = if tail == 0.0 {
                    "0 s".to_owned()
                } else {
                    format!("{tail} s")
                };
                if choice_chip(
                    ui,
                    p,
                    chip,
                    &format!("export_tail_{}", (tail * 10.0) as u32),
                    &label,
                    (next.tail_seconds - tail).abs() < 1e-6,
                    true,
                ) {
                    next.tail_seconds = tail;
                }
                x += 58.0;
            }
            y += 40.0;

            // 摘要：预计长度/大小，或在参数不合法时说清原因。
            let options = export_options(app, &next);
            let summary = motiflow_audio::plan_export(&project, &options);
            let (summary_text, summary_color) = match &summary {
                Ok(plan) => {
                    let bytes = plan.frames * 2 * u64::from(next.encoding.bits() / 8) + 44;
                    (
                        format!(
                            "预计 {:.1} 秒 · {} 帧 · 约 {:.1} MB",
                            plan.duration_sec,
                            plan.frames,
                            bytes as f64 / (1024.0 * 1024.0)
                        ),
                        TEXT_FAINT,
                    )
                }
                Err(err) => (format!("导出不了：{err}"), REC),
            };
            let summary_rect = Rect::from_min_max(
                pos2(rect.left() + 18.0, y),
                pos2(rect.right() - 18.0, y + 34.0),
            );
            p.rect_filled(summary_rect, CornerRadius::same(5), BG0);
            text(
                p,
                pos2(summary_rect.left() + 9.0, summary_rect.center().y),
                Align2::LEFT_CENTER,
                &summary_text,
                f(9.5),
                summary_color,
                0.0,
            );

            // 按钮
            let export_rect = Rect::from_min_size(
                pos2(rect.right() - 18.0 - 170.0, rect.bottom() - 16.0 - 28.0),
                Vec2::new(170.0, 28.0),
            );
            let cancel_rect = Rect::from_min_size(
                pos2(export_rect.left() - 8.0 - 70.0, export_rect.top()),
                Vec2::new(70.0, 28.0),
            );
            if dialog_button(ui, p, cancel_rect, "export_dialog_cancel", "取消", false) {
                close = true;
            }
            if summary.is_ok()
                && dialog_button(
                    ui,
                    p,
                    export_rect,
                    "export_dialog_go",
                    "选择位置并导出…",
                    true,
                )
            {
                confirm = true;
            }
        });

    if close {
        app.export_dialog = None;
        app.status_hint = "已取消导出设置".to_owned();
        return;
    }
    if confirm {
        app.export_dialog = Some(next);
        app.choose_export_path();
    } else if next.range != dialog.range
        || next.sample_rate != dialog.sample_rate
        || next.encoding != dialog.encoding
        || (next.tail_seconds - dialog.tail_seconds).abs() > 1e-6
    {
        app.export_dialog = Some(next);
    }
}

/// 选项里和工程无关的部分（主输出/限幅取当前设置，和播放一致）。
fn export_options(app: &App, dialog: &ExportDialog) -> ExportOptions {
    ExportOptions {
        sample_rate: dialog.sample_rate,
        encoding: dialog.encoding,
        range: dialog.range,
        tail_seconds: dialog.tail_seconds,
        master_gain: app.settings.master_gain(),
        limiter: app.settings.limiter(),
    }
}

/// 单选 chip。返回 `true` 表示这次点了它。
fn choice_chip(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    id: &str,
    label: &str,
    selected: bool,
    enabled: bool,
) -> bool {
    let resp = ui.interact(rect, egui::Id::new(id), Sense::click());
    let hovered = enabled && resp.hovered();
    let fill = if selected {
        alpha(ACCENT, 0.20)
    } else if hovered {
        HOVER
    } else {
        BG3
    };
    p.rect_filled(rect, CornerRadius::same(5), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(
            1.0,
            if selected {
                alpha(ACCENT, 0.85)
            } else {
                BORDER_HI
            },
        ),
        egui::StrokeKind::Inside,
    );
    text(
        p,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        f(10.0),
        if !enabled {
            TEXT_FAINT
        } else if selected {
            ACCENT
        } else {
            TEXT
        },
        0.0,
    );
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    enabled && resp.clicked()
}
