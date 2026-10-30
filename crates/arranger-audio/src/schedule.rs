//! 采样内调度器。
//!
//! 从 cpal 里挖出来单独成模块，只为了能被离线测试——循环点的边界 bug
//! 几乎全部出在这里，而它们在实时回调里几乎无法调试（只能靠听）。
//!
//! 推进粒度是**单个采样**：tick 位置逐样本累加，所以循环回绕总是发生在
//! 某个采样上，而不是某个 block 的边界上。这样就不存在「每次循环抖一下」。

use std::sync::Arc;

use arranger_core::time::{PPQ, Tick};

use crate::engine::Note;

pub struct Scheduler {
    notes: Arc<Vec<Note>>,
    /// 当前位置，tick（浮点）。固定速度下逐样本累加不会漂。
    tick_pos: f64,
    /// 下一个待触发音符在 `notes` 里的下标
    next_idx: usize,
    ticks_per_sample: f64,
    loop_start: f64,
    loop_end: f64,
}

impl Scheduler {
    pub fn new(
        notes: Arc<Vec<Note>>,
        bpm: f64,
        sample_rate: u32,
        loop_range: (Tick, Tick),
    ) -> Self {
        let loop_start = loop_range.0.0 as f64;
        let loop_end = loop_range.1.0.max(loop_range.0.0 + 1) as f64;
        // 游标必须落在循环起点上。写死成 0 的话，循环区间之前的音符会被一并触发。
        let next_idx = notes.partition_point(|n| (n.at.0 as f64) < loop_start);
        Self {
            notes,
            tick_pos: loop_start,
            next_idx,
            ticks_per_sample: bpm / 60.0 * PPQ as f64 / sample_rate.max(1) as f64,
            loop_start,
            loop_end,
        }
    }

    /// 回到循环起点。开始播放时调用。
    pub fn rewind(&mut self) {
        self.tick_pos = self.loop_start;
        self.next_idx = self
            .notes
            .partition_point(|n| (n.at.0 as f64) < self.loop_start);
    }

    /// 前进一个采样。把该触发的音符交给 `on_note`（音符, 持续样本数）。
    ///
    /// 用回调而不是返回 `Vec`，是因为这个函数跑在实时线程里，一次分配都不能有。
    #[inline]
    pub fn advance(&mut self, mut on_note: impl FnMut(&Note, u32)) {
        self.tick_pos += self.ticks_per_sample;

        if self.tick_pos >= self.loop_end {
            let loop_len = self.loop_end - self.loop_start;
            let over = self.tick_pos - self.loop_end;
            self.tick_pos = self.loop_start + over % loop_len;
            // 基准必须是 loop_start。用回绕之后的 tick_pos 当基准，会把正好落在
            // 循环起点上的音符判成「已经过去」而整段跳过——表现是每圈开头少一拍。
            self.next_idx = self
                .notes
                .partition_point(|n| (n.at.0 as f64) < self.loop_start);
        }

        while self.next_idx < self.notes.len() {
            let n = &self.notes[self.next_idx];
            if (n.at.0 as f64) > self.tick_pos {
                break;
            }
            let hold = (n.len.0 as f64 / self.ticks_per_sample).clamp(1.0, 4.2e9) as u32;
            on_note(n, hold);
            self.next_idx += 1;
        }
    }

    pub fn tick(&self) -> Tick {
        Tick(self.tick_pos as i64)
    }

    pub fn tick_f64(&self) -> f64 {
        self.tick_pos
    }

    pub fn cursor(&self) -> usize {
        self.next_idx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(at: i64, key: u8) -> Note {
        Note {
            at: Tick(at),
            key,
            velocity: 100,
            len: Tick(960),
        }
    }

    /// 采样率取一个小值只是为了跑得快，比例关系不变。
    fn sched(notes: Vec<Note>, bpm: f64, loop_range: (Tick, Tick)) -> Scheduler {
        Scheduler::new(Arc::new(notes), bpm, 48_000, loop_range)
    }

    /// 一小节（4/4）对应多少个采样。手算太容易错，一律从调度器自己的换算反推。
    fn samples_per_bar(s: &Scheduler) -> u64 {
        (3840.0 / s.ticks_per_sample).round() as u64
    }

    #[test]
    fn triggers_notes_in_order() {
        let mut s = sched(
            vec![note(0, 60), note(960, 64), note(1920, 67)],
            120.0,
            (Tick(0), Tick(3840)),
        );
        // 留在小节线之内：多跑一个采样就会跨过回绕点，触发下一圈
        let total = samples_per_bar(&s) - 1;
        let mut hits = Vec::new();
        for _ in 0..total {
            s.advance(|n, _| hits.push(n.key));
        }
        assert_eq!(hits, vec![60, 64, 67]);
    }

    #[test]
    fn loop_wrap_retriggers_notes_on_the_start_boundary() {
        // 起点 0 上的音必须每圈重新触发
        let mut s = sched(
            vec![note(0, 60), note(1920, 64)],
            120.0,
            (Tick(0), Tick(3840)),
        );
        // 正好三圈，末尾不多跑（多跑会进第四圈）
        let total = samples_per_bar(&s) * 3 - 1;
        let mut hits = Vec::new();
        for _ in 0..total {
            s.advance(|n, _| hits.push(n.key));
        }

        assert_eq!(hits, vec![60, 64, 60, 64, 60, 64], "循环回绕漏掉了起点音符");
    }

    #[test]
    fn loop_with_non_zero_start() {
        // 只循环第 2 小节
        let mut s = sched(
            vec![note(0, 60), note(3840, 72), note(5760, 74)],
            120.0,
            (Tick(3840), Tick(7680)),
        );
        let total = samples_per_bar(&s) * 2 - 1;
        let mut hits = Vec::new();
        for _ in 0..total {
            s.advance(|n, _| hits.push(n.key));
        }
        // 循环区间外的 60 永远不该响；72 每圈都该在起点重新触发
        assert!(!hits.contains(&60), "触发了循环区间之外的音符: {hits:?}");
        assert_eq!(hits, vec![72, 74, 72, 74]);
    }

    #[test]
    fn playhead_does_not_drift_over_many_loops() {
        let mut s = sched(vec![note(0, 60)], 100.0, (Tick(0), Tick(3840)));
        // 跑 100 圈
        let total = samples_per_bar(&s) * 100;
        for _ in 0..total {
            s.advance(|_, _| {});
        }
        // 位置必须仍然落在循环区间内，且不因浮点累积而偏出界
        let t = s.tick_f64();
        assert!(
            (0.0..3840.0).contains(&t),
            "100 圈之后播放头漂到了 {t}，超出小节范围"
        );
    }
}
