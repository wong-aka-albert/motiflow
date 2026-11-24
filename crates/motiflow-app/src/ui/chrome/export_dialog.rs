//! 「导出音频…」弹窗：范围 / 采样率 / 位深 / 收尾余量。

use eframe::egui::{self, Align2, Color32, CornerRadius, CursorIcon, Rect, Sense, Stroke, Vec2};

use crate::ui::chrome::dialogs::dialog_button;
use crate::ui::theme::*;
use crate::ui::{App, ExportDialog};

use motiflow_audio::{ExportOptions, ExportRange, WavEncoding};
use motiflow_core::time::Tick;

/// 导出弹窗。模态：点外面不关闭，Esc 由 `handle_clip_shortcuts` 统一收口。
pub fn export_audio(app: &mut App, ctx: &egui::Context) {
    let Some(dialog) = app.export_dialog.clone() else {
        return;
    };
    let project = app.project().clone();
    let loop_available = project.loop_range.is_some_and(|(start, end)| end > start);
    // 「选中片段」导出：取所有选中片段的首尾，没选就是 None。
    let selection_range = app.selected_clip_refs().into_iter().fold(
        None::<(Tick, Tick)>,
        |range: Option<(Tick, Tick)>, at| {
            let Some(clip) = project.clip(at) else {
                return range;
            };
            let end = clip.end();
            Some(match range {
                None => (clip.start, end),
                Some((start0, end0)) => (start0.min(clip.start), end0.max(end)),
            })
        },
    );
    let mut next = dialog.clone();
    // 工程里没有循环区时不能停在「循环区」上（换工程/删循环之后会残留）。
    if !loop_available && next.range == ExportRange::Loop {
        next.range = ExportRange::Project;
    }

    let screen = ctx.content_rect();
    let rect = Rect::from_center_size(screen.center(), Vec2::new(440.0, 460.0));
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
                "{} · 主输出/限幅沿用播放设置 · {}{}",
                app.project_name(),
                if next.stems {
                    "分轨 WAV".to_owned()
                } else if next.format.needs_ffmpeg() {
                    format!("{}（ffmpeg 编码）", next.format.label())
                } else {
                    "立体声 WAV".to_owned()
                },
                if next.stems {
                    " · 每轨一个文件"
                } else {
                    ""
                }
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

            // ① 导出什么：主输出，或每轨一个文件。
            text(
                p,
                pos2(label_x, y + 13.0),
                Align2::LEFT_CENTER,
                "源",
                f(10.5),
                TEXT_DIM,
                0.0,
            );
            if choice_chip(
                ui,
                p,
                Rect::from_min_size(pos2(chips_x, y), Vec2::new(86.0, 26.0)),
                "export_master",
                "主输出",
                !next.stems,
                true,
            ) {
                next.stems = false;
            }
            if choice_chip(
                ui,
                p,
                Rect::from_min_size(pos2(chips_x + 92.0, y), Vec2::new(136.0, 26.0)),
                "export_stems",
                "分轨（每轨一个）",
                next.stems,
                true,
            ) {
                next.stems = true;
                next.format = crate::export_job::AudioFormat::Wav;
            }
            y += 38.0;

            // ② 导多大一段。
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
            if choice_chip(
                ui,
                p,
                Rect::from_min_size(pos2(x, y), Vec2::new(84.0, 26.0)),
                "export_range_selection",
                "选中片段",
                matches!(next.range, ExportRange::Ticks { .. }),
                selection_range.is_some(),
            ) && let Some((start, end)) = selection_range
            {
                next.range = ExportRange::Ticks { start, end };
            }
            // 没有循环区时「循环区」chip 自己就是禁用态，不再补一行小字。
            y += 38.0;

            // 尾音：跟着范围走，不塞到格式里。
            text(
                p,
                pos2(label_x, y + 13.0),
                Align2::LEFT_CENTER,
                "尾音",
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
            y += 38.0;

            // ③ 什么格式。分轨固定 WAV，不把「分轨 + MP3」这种歧义摆出来。
            text(
                p,
                pos2(label_x, y + 13.0),
                Align2::LEFT_CENTER,
                "格式",
                f(10.5),
                TEXT_DIM,
                0.0,
            );
            if next.stems {
                text(
                    p,
                    pos2(chips_x, y + 13.0),
                    Align2::LEFT_CENTER,
                    "分轨固定 WAV · 24 bit（每轨一个文件）",
                    f(9.5),
                    TEXT_FAINT,
                    0.0,
                );
            } else {
                let mut x = chips_x;
                for format in crate::export_job::AudioFormat::ALL {
                    let chip = Rect::from_min_size(pos2(x, y), Vec2::new(66.0, 26.0));
                    if choice_chip(
                        ui,
                        p,
                        chip,
                        &format!("export_format_{}", format.extension()),
                        format.label(),
                        next.format == format,
                        true,
                    ) {
                        next.format = format;
                    }
                    x += 72.0;
                }
            }
            y += 38.0;

            // 位深只在 WAV 下有意义：别的格式直接不画这一行，不给「灰着的选项」。
            if !next.stems && next.format == crate::export_job::AudioFormat::Wav {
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
            }

            // ④ 采样率。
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

            // ④ 输出到哪：文件名和目录都写在面板里，按钮就是「导出」，不再弹另存为。
            let ext = if next.stems {
                ""
            } else {
                next.format.extension()
            };
            if !next.stems {
                text(
                    p,
                    pos2(label_x, y + 13.0),
                    Align2::LEFT_CENTER,
                    "文件名",
                    f(10.5),
                    TEXT_DIM,
                    0.0,
                );
                let name_rect = Rect::from_min_size(
                    pos2(chips_x, y + 1.0),
                    Vec2::new(rect.right() - 18.0 - chips_x - 46.0, 24.0),
                );
                ui.put(
                    name_rect,
                    egui::TextEdit::singleline(&mut next.file_name)
                        .font(egui::TextStyle::Monospace)
                        .margin(Vec2::new(6.0, 3.0)),
                );
                text(
                    p,
                    pos2(name_rect.right() + 6.0, y + 13.0),
                    Align2::LEFT_CENTER,
                    format!(".{ext}"),
                    f(10.0),
                    TEXT_FAINT,
                    0.0,
                );
                y += 34.0;
            }
            text(
                p,
                pos2(label_x, y + 13.0),
                Align2::LEFT_CENTER,
                "位置",
                f(10.5),
                TEXT_DIM,
                0.0,
            );
            let folder = app.export_folder(&next);
            let folder_text = folder.display().to_string();
            let folder_short = if folder_text.chars().count() > 44 {
                format!(
                    "…{}",
                    folder_text
                        .chars()
                        .skip(folder_text.chars().count() - 43)
                        .collect::<String>()
                )
            } else {
                folder_text
            };
            text(
                p,
                pos2(chips_x, y + 13.0),
                Align2::LEFT_CENTER,
                &folder_short,
                f(9.5),
                TEXT_FAINT,
                0.0,
            );
            let change_rect = Rect::from_min_size(
                pos2(rect.right() - 18.0 - 64.0, y + 1.0),
                Vec2::new(64.0, 24.0),
            );
            if dialog_button(ui, p, change_rect, "export_change_folder", "更改…", false) {
                app.choose_export_folder();
            }
            y += 34.0;

            // 摘要：预计长度/大小，或在参数不合法时说清原因。
            let options = export_options(app, &next);
            let summary = motiflow_audio::plan_export(&project, &options);
            let (summary_text, summary_color) = match &summary {
                Ok(plan) => {
                    let bits = if next.stems { 24 } else { next.encoding.bits() };
                    let mut bytes = plan.frames * 2 * u64::from(bits / 8) + 44;
                    let mut extra = String::new();
                    match next.format {
                        crate::export_job::AudioFormat::Mp3 => {
                            // 320 kbps 定码率
                            bytes = plan.frames * 2 * 40_000 / 480;
                            extra = " · MP3 320k".to_owned();
                        }
                        crate::export_job::AudioFormat::Flac => {
                            // 无损大概估：24 位的 55%
                            bytes = bytes * 55 / 100;
                            extra = " · FLAC 无损".to_owned();
                        }
                        crate::export_job::AudioFormat::Wav => {}
                    }
                    if next.stems {
                        bytes *= project.tracks.len() as u64 + 1;
                        extra = format!(" · 共 {} 个文件", project.tracks.len() + 1);
                    }
                    let target = app.export_target(&next);
                    let target_name = target
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let exists = if next.stems {
                        target.join("00_Mix.wav").exists()
                    } else {
                        target.exists()
                    };
                    (
                        format!(
                            "→ {target_name}{} · {:.1} 秒 · 约 {:.1} MB{extra}",
                            if exists { "（已存在）" } else { "" },
                            plan.duration_sec,
                            bytes as f64 / (1024.0 * 1024.0)
                        ),
                        if exists { REC } else { TEXT_FAINT },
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
                && dialog_button(ui, p, export_rect, "export_dialog_go", "导出", true)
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
        app.start_export_now();
    } else if next.range != dialog.range
        || next.sample_rate != dialog.sample_rate
        || next.encoding != dialog.encoding
        || next.format != dialog.format
        || next.stems != dialog.stems
        || (next.tail_seconds - dialog.tail_seconds).abs() > 1e-6
    {
        app.export_dialog = Some(next);
    }
}

/// 点「导出」时目标已存在：一次性的覆盖确认（不是常驻选项）。
pub fn export_overwrite_confirm(app: &mut App, ctx: &egui::Context) {
    let Some(confirm) = app.export_confirm.clone() else {
        return;
    };
    let screen = ctx.content_rect();
    let rect = Rect::from_center_size(screen.center(), Vec2::new(420.0, 178.0));
    let mut action = None;

    egui::Area::new(egui::Id::new("export_confirm_area"))
        .order(egui::Order::Tooltip)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(screen);
            let _overlay = ui.interact(
                screen,
                egui::Id::new("export_confirm_overlay"),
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
                pos2(rect.left() + 18.0, rect.top() + 26.0),
                Align2::LEFT_CENTER,
                "文件已存在",
                fbd(11.5),
                TEXT,
                0.0,
            );
            let target = if confirm.dialog.stems {
                confirm.target.join("00_Mix.wav 等分轨文件")
            } else {
                confirm
                    .target
                    .file_name()
                    .map(|name| confirm.target.with_file_name(name))
                    .unwrap_or_else(|| confirm.target.clone())
            };
            text(
                p,
                pos2(rect.left() + 18.0, rect.top() + 52.0),
                Align2::LEFT_CENTER,
                format!("{} 已经存在，要替换它吗？", target.display()),
                f(9.5),
                TEXT_DIM,
                0.0,
            );
            text(
                p,
                pos2(rect.left() + 18.0, rect.top() + 72.0),
                Align2::LEFT_CENTER,
                if confirm.dialog.stems {
                    "覆盖会替换目录里的 00_Mix.wav 和同名分轨文件。"
                } else {
                    "覆盖会替换原文件；另存为会在名字后面加 -001。"
                },
                f(9.0),
                TEXT_FAINT,
                0.0,
            );

            let cancel_rect = Rect::from_min_size(
                pos2(rect.right() - 18.0 - 70.0, rect.bottom() - 16.0 - 28.0),
                Vec2::new(70.0, 28.0),
            );
            let overwrite_rect = Rect::from_min_size(
                pos2(cancel_rect.left() - 8.0 - 92.0, cancel_rect.top()),
                Vec2::new(92.0, 28.0),
            );
            let rename_rect = Rect::from_min_size(
                pos2(overwrite_rect.left() - 8.0 - 92.0, cancel_rect.top()),
                Vec2::new(92.0, 28.0),
            );
            if dialog_button(ui, p, cancel_rect, "export_confirm_cancel", "取消", false) {
                action = Some(0);
            }
            if !confirm.dialog.stems
                && dialog_button(
                    ui,
                    p,
                    rename_rect,
                    "export_confirm_rename",
                    "另存为 -001",
                    false,
                )
            {
                action = Some(1);
            }
            if dialog_button(ui, p, overwrite_rect, "export_confirm_over", "覆盖", true) {
                action = Some(2);
            }
        });

    match action {
        Some(0) => app.cancel_export_confirm(),
        Some(1) => app.confirm_export_rename(),
        Some(2) => app.confirm_export_overwrite(),
        _ => {}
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
