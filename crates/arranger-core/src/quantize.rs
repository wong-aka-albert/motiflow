//! 量化：把音符对到网格上。
//!
//! 纯整数运算。录进来的时间戳是音频线程按 tick 打的，「听起来准不准」全在
//! 这里决定，所以单独成模块并单测——量化错了在音频线程里根本查不出来。

use crate::project::Note;
use crate::time::Tick;

/// 把位置吸附到最近的网格点。
///
/// - 四舍五入（正好一半时向上，和 DAW 的普遍行为一致）；
/// - 负数按同一规则吸附，但结果不会小于 0——工程里没有负位置（录音起点
///   之前的事件理论上不会出现，出现了也不该把音符塞到 clip 左边界外面）；
/// - `grid <= 0` 视为「不量化」，只做非负钳制。
pub fn quantize_tick(tick: Tick, grid: Tick) -> Tick {
    let step = grid.0;
    if step <= 0 {
        return Tick(tick.0.max(0));
    }
    // div_euclid 向下取整，配合 `+ step/2` 正好等于「四舍五入」，
    // 负方向上也不会像 `/` 那样朝零截断。
    let snapped = (tick.0 + step / 2).div_euclid(step) * step;
    Tick(snapped.max(0))
}

/// 量化一个音符：起点和终点分别吸附，长度至少一格。
///
/// 只吸附起点、保留原长度会让「16 分音符在 8 分网格下」变成一串奇零长度；
/// 终点也吸附、再取整到最少一格，量化后的谱面才是干净的网格块。
pub fn quantize_note(note: &mut Note, grid: Tick) {
    if grid.0 <= 0 {
        return;
    }
    let start = quantize_tick(note.at, grid);
    let end = quantize_tick(note.end(), grid);
    let length = (end.0 - start.0).max(grid.0);
    note.at = start;
    note.length = Tick(length);
}

/// 量化一组音符，返回真被改动的个数（用于状态栏提示「量化了 N 个音符」）。
pub fn quantize_notes(notes: &mut [Note], grid: Tick) -> usize {
    if grid.0 <= 0 {
        return 0;
    }
    let mut changed = 0;
    for note in notes.iter_mut() {
        let before = (note.at, note.length);
        quantize_note(note, grid);
        if (note.at, note.length) != before {
            changed += 1;
        }
    }
    changed
}

/// 只量化选中的那些音符，并把结果夹在片段里。
///
/// 两道夹取都是为了 P2 之后的规矩「越界即静音」：量化会把音符往两边推，
/// 推到片段尾巴外面的音符听起来就是丢了——所以起点夹进 `[0, len-1]`，
/// 长度再夹到不越过终点。下标越界的 index 直接忽略（宁少改一个，不 panic）。
///
/// 只改内容、不重排：**下标保持有效**，调用方可以继续用原来的选择。
pub fn quantize_selected(
    notes: &mut [Note],
    selected: &std::collections::BTreeSet<usize>,
    grid: Tick,
    clip_length: Tick,
) -> usize {
    if grid.0 <= 0 || notes.is_empty() {
        return 0;
    }
    let limit = clip_length.0.max(1);
    let mut changed = 0;
    for (index, note) in notes.iter_mut().enumerate() {
        if !selected.contains(&index) {
            continue;
        }
        let before = (note.at, note.length);
        quantize_note(note, grid);
        // 吸附可能把音符推到片段末尾甚至外面（P2 之后越界即静音）。往回拉到
        // 片段内**最后一个网格点**，而不是留一条贴着末尾的 1 tick 碎片——
        // 量化出来的东西还得是网格块。长度再夹到不越过片段终点。
        let last_grid = ((limit - 1) / grid.0) * grid.0;
        note.at = Tick(note.at.0.clamp(0, last_grid.max(0)));
        note.length = Tick(note.length.0.max(1).min((limit - note.at.0).max(1)));
        if (note.at, note.length) != before {
            changed += 1;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(step: i64) -> Tick {
        Tick(step)
    }

    fn note(at: i64, key: u8, length: i64) -> Note {
        Note {
            at: Tick(at),
            key,
            velocity: 100,
            length: Tick(length),
        }
    }

    #[test]
    fn rounds_to_nearest() {
        let g = grid(240); // 16 分音符
        assert_eq!(quantize_tick(Tick(10), g), Tick(0));
        assert_eq!(quantize_tick(Tick(119), g), Tick(0));
        assert_eq!(quantize_tick(Tick(120), g), Tick(240), "正好一半向上");
        assert_eq!(quantize_tick(Tick(121), g), Tick(240));
        assert_eq!(quantize_tick(Tick(361), g), Tick(480));
        assert_eq!(quantize_tick(Tick(480), g), Tick(480), "已在网格上不动");
    }

    #[test]
    fn negatives_round_the_same_way_and_never_go_below_zero() {
        let g = grid(240);
        assert_eq!(quantize_tick(Tick(-10), g), Tick(0));
        assert_eq!(quantize_tick(Tick(-130), g), Tick(0));
        assert_eq!(quantize_tick(Tick(-100_000), g), Tick(0));
    }

    #[test]
    fn zero_grid_is_a_no_op() {
        assert_eq!(quantize_tick(Tick(137), Tick(0)), Tick(137));
        let mut n = note(137, 60, 90);
        quantize_note(&mut n, Tick(0));
        assert_eq!((n.at, n.length), (Tick(137), Tick(90)));
    }

    #[test]
    fn snaps_both_ends_so_lengths_land_on_the_grid() {
        let g = grid(240);
        let mut n = note(370, 60, 200);
        quantize_note(&mut n, g);
        assert_eq!(n.at, Tick(480), "起点吸到最近的 480");
        assert_eq!(n.end(), Tick(480 + 240), "终点也吸到网格，长度正好一格");
    }

    #[test]
    fn very_short_notes_grow_to_one_step() {
        let g = grid(240);
        let mut n = note(0, 60, 5);
        quantize_note(&mut n, g);
        assert_eq!((n.at, n.length), (Tick(0), Tick(240)));
    }

    #[test]
    fn counts_only_notes_that_actually_moved() {
        let g = grid(240);
        let mut notes = vec![
            note(0, 60, 240),   // 已对齐
            note(361, 62, 100), // 起点和终点都要动
            note(480, 64, 240), // 已对齐
        ];
        assert_eq!(quantize_notes(&mut notes, g), 1);
        assert_eq!(notes[0].at, Tick(0));
        assert_eq!(notes[1].at, Tick(480));
        assert_eq!(notes[2].at, Tick(480));
    }

    // ---- 只量化选中的那些（P4） ----

    #[test]
    fn quantize_selected_only_touches_selected_indices() {
        let g = grid(240);
        let mut notes = vec![
            note(10, 60, 100),  // 选中：要动
            note(361, 62, 100), // 没选中：一动不动
            note(470, 64, 100), // 选中：要动
        ];
        let selected = std::collections::BTreeSet::from([0, 2]);

        assert_eq!(
            quantize_selected(&mut notes, &selected, g, Tick(3840)),
            2,
            "只动选中的那两个"
        );
        assert_eq!((notes[0].at, notes[0].length), (Tick(0), Tick(240)));
        assert_eq!(
            (notes[1].at, notes[1].length),
            (Tick(361), Tick(100)),
            "没选中的一个 tick 都不许动"
        );
        assert_eq!((notes[2].at, notes[2].length), (Tick(480), Tick(240)));
    }

    #[test]
    fn quantized_notes_stay_inside_the_clip() {
        let g = grid(240);
        let clip = Tick(960); // 片段只有 4 格
        let mut notes = vec![
            note(930, 60, 200),  // 吸到 960（== 片段末尾），必须往回收
            note(0, 62, 5),      // 吸成一格，不越界
            note(950, 64, 2000), // 长音符，长度必须被夹短
        ];
        let selected = std::collections::BTreeSet::from([0, 1, 2]);
        quantize_selected(&mut notes, &selected, g, clip);

        for (index, note) in notes.iter().enumerate() {
            assert!(
                note.at.0 >= 0 && note.end() <= clip,
                "第 {index} 个音符跑出片段了：{:?}..{:?}",
                note.at,
                note.end()
            );
        }
        assert_eq!(notes[0].at, Tick(720), "最后一个能放下的网格点");
        assert_eq!(notes[2].end(), clip, "长音符被夹到片段末尾");
    }

    #[test]
    fn quantize_selected_ignores_unknown_indices() {
        let g = grid(240);
        let mut notes = vec![note(10, 60, 100)];
        let selected = std::collections::BTreeSet::from([0, 9]);
        assert_eq!(quantize_selected(&mut notes, &selected, g, Tick(3840)), 1);
        assert_eq!(notes[0].at, Tick(0));
    }

    #[test]
    fn preserves_pitch_and_velocity() {
        let g = grid(120);
        let mut n = note(61, 72, 100);
        n.velocity = 37;
        quantize_note(&mut n, g);
        assert_eq!((n.key, n.velocity), (72, 37));
    }
}
