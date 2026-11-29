//! 工程长度 / 内容末尾折成小节的纯计算。
//!
//! 这一组函数原本长在 UI 的 `data.rs` 里，命令行（`motiflow --offline` 的头部信息、
//! `--render` 的摘要）也要用，于是 crate 根反过来依赖 UI。它们和画面无关：
//! 只读 `Project` 的 `length`/`tracks`/`sections`/`chords` + `MeterMap`，所以搬到这里，
//! UI 和二进制都复用同一份（`crates/motiflow-ui/src/data.rs` 直接 re-export）。
//!
//! 不变量：小节坐标的换算**只有这一份**。拍号变化点之后每小节 tick 长度会变，
//! 「按 tick 长度除一下」的老写法在换拍工程里会算错；要加新的小节换算请加在这里。

use motiflow_core::project as core;
use motiflow_core::time::Tick;

/// 工程长度折成小节（向上取整：留了半小节也要显示成一整格）。
pub fn project_bars(project: &core::Project) -> usize {
    bars_for_ticks(project, project.length).max(1)
}

/// 片段内容最靠右的 tick。**不算段落/和弦**。
fn clip_content_end(project: &core::Project) -> Tick {
    let mut end = 0i64;
    for track in &project.tracks {
        for clip in &track.clips {
            end = end.max(clip.start.0.saturating_add(clip.length.0));
        }
    }
    Tick(end)
}

/// 片段内容最靠右在第几小节结束。
pub fn clip_content_bars(project: &core::Project) -> usize {
    bars_for_ticks(project, clip_content_end(project))
}

/// 工程里最靠右的内容在第几小节结束（片段 / 段落 / 和弦都算）。
///
/// 缩小工程长度之后，越界内容仍然要画出来——编排区的时间轴按
/// `project_bars.max(content_bars)` 铺，才能看见「范围外」那块。
pub fn content_bars(project: &core::Project) -> usize {
    let mut end = clip_content_end(project).0;
    for section in &project.sections {
        end = end.max(section.start.0.saturating_add(section.length.0));
    }
    for chord in &project.chords {
        end = end.max(chord.at.0.saturating_add(chord.length.0));
    }
    bars_for_ticks(project, Tick(end))
}

/// 编排区实际铺开的时间轴宽度：工程长度和内容末尾取大。
pub fn view_bars(project: &core::Project) -> usize {
    project_bars(project).max(content_bars(project))
}

fn bars_for_ticks(project: &core::Project, ticks: Tick) -> usize {
    if ticks <= Tick::ZERO {
        return 0;
    }
    tick_to_bars(project, ticks).ceil().max(0.0) as usize
}

/// tick → 连续小节坐标。每小节在屏幕上等宽，但 tick 长度可以随拍号段改变。
pub fn tick_to_bars(project: &core::Project, tick: Tick) -> f32 {
    let meter = &project.meter;
    let position = meter.position(tick);
    let Some(bar_start) = meter.bar_start(position.bar) else {
        return position.bar as f32;
    };
    let bar_len = meter.ticks_per_bar_at(bar_start).max(1);
    let offset = tick.0.saturating_sub(bar_start.0);
    position.bar as f32 + offset as f32 / bar_len as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::project::{Chord, Instrument, Section, Track, TrackId};
    use motiflow_core::time::{PPQ, TimeSignature};

    fn project(bars: i64) -> core::Project {
        core::Project::new(120.0, TimeSignature::new(4, 4), bars)
    }

    /// 命令行 `/` 渲染摘要读的就是这个数：半小节也要算一整格。
    #[test]
    fn project_bars_rounds_up_and_never_reports_zero() {
        let mut project = project(8);
        assert_eq!(project_bars(&project), 8);
        project.set_length(Tick(2 * 4 * PPQ + 2 * PPQ));
        assert_eq!(project_bars(&project), 3);
        project.set_length(Tick::ZERO);
        assert_eq!(project_bars(&project), 1, "空工程也要显示一格");
    }

    /// 换拍之后每小节 tick 长度不同，`project_bars` 必须按 `MeterMap` 算。
    #[test]
    fn project_bars_follows_meter_changes() {
        let mut project = project(4);
        let change = Tick(4 * 4 * PPQ);
        project.meter.insert(change, TimeSignature::new(6, 8));
        project.set_length(change + Tick(2 * 6 * 480));
        assert_eq!(project_bars(&project), 6);
        assert_eq!(tick_to_bars(&project, change + Tick(3 * 480)), 4.5);
    }

    /// 缩小工程长度后内容仍在：`view_bars` 必须铺到内容末尾，否则越界片段看不见。
    #[test]
    fn view_bars_covers_content_beyond_the_project_length() {
        let mut project = project(8);
        let mut track = Track::new(TrackId(1), "T", Instrument::Unloaded);
        track.clips.push(core::Clip::new(
            core::ClipId(1),
            "c",
            Tick(6 * 4 * PPQ),
            Tick(4 * PPQ),
        ));
        project.tracks.push(track);
        project.set_length(Tick(2 * 4 * PPQ));
        assert_eq!(project_bars(&project), 2);
        assert_eq!(clip_content_bars(&project), 7);
        assert_eq!(content_bars(&project), 7);
        assert_eq!(view_bars(&project), 7);
    }

    /// 段落/和弦也算内容，不能只数片段。
    #[test]
    fn content_bars_counts_sections_and_chords() {
        let mut project = project(2);
        project.sections.push(Section {
            start: Tick::ZERO,
            length: Tick(6 * 4 * PPQ),
            name: "A".to_owned(),
        });
        project.chords.push(Chord {
            at: Tick::ZERO,
            length: Tick(9 * 4 * PPQ),
            symbol: "Am".to_owned(),
        });
        assert_eq!(clip_content_bars(&project), 0);
        assert_eq!(content_bars(&project), 9);
    }
}
