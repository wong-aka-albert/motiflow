//! 状态栏：就绪 / 录音状态、提示文本、主输出推子 + 电平、设备与播放位置。

use eframe::egui::{self, Align2, CornerRadius, Rect, Sense, Ui, Vec2};

use crate::theme::*;
use crate::widgets;
use crate::{App, data};
use motiflow_workspace::storage;

/// 秒 → `m:ss`（超过一小时才带小时），进度行用。
fn clock_text(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn statusbar(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, BG1);
    border_top(&p, rect, BORDER);
    let cy = rect.center().y;

    let led = pos2(rect.left() + 13.5, cy);
    let status_text = if app.state.recording {
        "录音中"
    } else if app.state.audio.is_none() && app.audio_is_loading() {
        "加载中"
    } else if app.state.playing {
        "播放中"
    } else {
        "就绪"
    };
    let status_color = if app.state.recording {
        REC
    } else if app.state.audio.is_none() && app.audio_is_loading() {
        YELLOW
    } else if app.state.playing {
        ACCENT
    } else {
        TEXT_FAINT
    };
    if app.state.playing || app.state.recording {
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
        if app.state.recording { REC } else { TEXT_DIM },
        0.0,
    );
    let status_w = text_size(&p, status_text, fsb(9.5), 0.0).x;
    let hint_x = rect.left() + 21.0 + status_w + 14.0;
    // 导出中：进度 + 取消按钮顶掉普通提示。后台线程只写原子量，这里只读。
    let export = app.state.export_job.as_ref().map(|job| {
        let progress = job.progress();
        let rate = job.options().sample_rate;
        (
            progress,
            rate,
            job.path().to_path_buf(),
            job.format().label(),
        )
    });
    let mut cancel_export = false;
    if let Some((progress, rate, path, format)) = &export {
        let label = if progress.encoding {
            format!("导出：正在编码 {format}…")
        } else if progress.rendering {
            format!(
                "导出 {:>3.0}% · {} / {} · {} Hz {format}",
                progress.percent() * 100.0,
                clock_text(progress.duration_done_sec(*rate)),
                clock_text(progress.duration_total_sec(*rate)),
                rate,
            )
        } else {
            "导出：正在加载音源…".to_owned()
        };
        text(
            &p,
            pos2(hint_x, cy),
            Align2::LEFT_CENTER,
            &label,
            f(9.5),
            ACCENT,
            0.0,
        );
        let label_w = text_size(&p, &label, f(9.5), 0.0).x;
        let cancel_rect = Rect::from_min_size(
            pos2(hint_x + label_w + 10.0, cy - 8.0),
            Vec2::new(40.0, 16.0),
        );
        let resp = ui.interact(cancel_rect, egui::Id::new("export_cancel"), Sense::click());
        p.rect_filled(
            cancel_rect,
            CornerRadius::same(4),
            if resp.hovered() { HOVER } else { BG3 },
        );
        p.rect_stroke(
            cancel_rect,
            CornerRadius::same(4),
            egui::Stroke::new(1.0, BORDER_HI),
            egui::StrokeKind::Inside,
        );
        text(
            &p,
            cancel_rect.center(),
            Align2::CENTER_CENTER,
            "取消",
            f(9.0),
            TEXT,
            0.0,
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let clicked = resp.clicked();
        let peak = if progress.peak <= 1e-6 {
            "静音".to_owned()
        } else {
            data::db_text(progress.peak)
        };
        resp.on_hover_text(format!(
            "导出到 {}
峰值 {peak}
点这里或按 Esc 取消（不会损坏已有文件）",
            path.display()
        ));
        if clicked {
            cancel_export = true;
        }
    } else {
        text(
            &p,
            pos2(hint_x, cy),
            Align2::LEFT_CENTER,
            &app.view.status_hint,
            f(9.5),
            TEXT_FAINT,
            0.0,
        );
    }
    if cancel_export {
        app.cancel_export();
    }

    let pos_text = app.position_text();
    let audio_text = app.audio_status_text();
    let midi_text = app
        .state
        .midi
        .selected
        .clone()
        .unwrap_or_else(|| "MIDI 未连接".to_owned());
    let voice_text = app
        .state
        .audio
        .as_ref()
        .map(|audio| format!("v={}", audio.engine.active_voices()))
        .unwrap_or_else(|| "v=0".to_owned());
    // 尾部状态：音频没起来 / 录音期间改了工程导致音频落后（真实状态，不写死版本号）。
    // 录音期间有事件没进录音时优先报它：这是真丢数据，不能被「音频待同步」盖掉。
    let loss_text = if app.state.recording {
        app.record_loss_text().unwrap_or_default()
    } else {
        String::new()
    };
    let (tail_text, tail_color) = if !loss_text.is_empty() {
        (loss_text.as_str(), REC)
    } else if app.audio_is_loading() {
        ("音频加载中", YELLOW)
    } else if app.state.audio.is_none() {
        ("NO AUDIO", REC)
    } else if app.state.audio_stale {
        ("音频待同步", YELLOW)
    } else {
        ("", TEXT_FAINT)
    };
    let project_text = format!(
        "{}{}",
        app.project_name(),
        if app.is_dirty() { " *" } else { "" }
    );
    // 主输出：推子 + 电平表，占掉原来 `v=N` 的位置。声部数是诊断信息，挪进 tooltip。
    const FADER_W: f32 = 64.0;
    const METER_W: f32 = 56.0;
    const GAP: f32 = 6.0;
    let master_w = FADER_W + GAP + METER_W;
    let master_at = 3;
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
            if i == master_at {
                master_w
            } else {
                text_size(&p, s, font.clone(), 0.0).x
            }
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 14.0 * (items.len() as f32 - 1.0);
    let mut x = rect.right() - 11.0 - total;
    for (i, (s, font, color)) in items.iter().enumerate() {
        if i == master_at {
            // 推子：拖 = 调总音量，松手落盘；双击回默认。
            let fader =
                Rect::from_center_size(pos2(x + FADER_W * 0.5, cy), Vec2::new(FADER_W, 9.0));
            let resp = widgets::slider(
                ui,
                fader,
                "master_gain",
                app.state.settings.master_gain_mut(),
                storage::MASTER_MIN,
                storage::MASTER_MAX,
            );
            // 同设置面板：只认左键，别的键释放不算拖完。
            // 中键点一下之后主键还按着，`dragging` 仍为真（滑杆自己记的手势）。
            let dragged = resp.dragging;
            let clicked = resp.response.clicked();
            let released = resp.released;
            let reset = resp.response.double_clicked();
            if dragged || clicked {
                let gain = app.state.settings.master_gain();
                app.set_master_gain(gain);
            }
            if reset {
                app.set_master_gain(motiflow_audio::DEFAULT_MASTER_GAIN);
                app.save_settings();
                app.view.status_hint = format!(
                    "主输出：{}（复位）",
                    data::db_text(motiflow_audio::DEFAULT_MASTER_GAIN)
                );
            } else if released || clicked {
                app.save_settings();
                app.view.status_hint = format!(
                    "主输出：{}",
                    data::db_text(app.state.settings.master_gain())
                );
            }
            resp.response.on_hover_text(format!(
                "主输出音量 {}\n拖动调整 · 双击复位",
                data::db_text(app.state.settings.master_gain())
            ));

            let meter = Rect::from_center_size(
                pos2(x + FADER_W + GAP + METER_W * 0.5, cy),
                Vec2::new(METER_W, 9.0),
            );
            widgets::level_meter(
                &p,
                meter,
                app.view.meters.master_l,
                app.view.meters.master_r,
                GREEN,
                app.view.meters.clip,
            );
            let hit = ui.interact(
                meter.expand2(Vec2::new(2.0, 4.0)),
                ui.scope_id().with("master_meter"),
                Sense::hover(),
            );
            let (pl, pr) = (app.view.meters.master_l, app.view.meters.master_r);
            let limiter = app.state.settings.limiter();
            let gr = app
                .state
                .audio
                .as_ref()
                .map(|audio| audio.engine.limiter_gain_reduction_db())
                .unwrap_or(0.0);
            let limiter_text = if limiter {
                if gr < -0.05 {
                    format!("开（压了 {gr:.1} dB）")
                } else {
                    "开（没在压）".to_owned()
                }
            } else {
                "关".to_owned()
            };
            let over = if app.view.meters.clip {
                "\n⚠ 过载：峰值超过 0 dBFS，输出被钳成方波（拉低主输出或开限幅器）"
            } else {
                ""
            };
            hit.on_hover_text(format!(
                "主输出电平\nL {}\nR {}\n限幅器：{limiter_text}\n{}{}",
                data::db_text(pl),
                data::db_text(pr),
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
