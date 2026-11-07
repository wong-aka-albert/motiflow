//! 试听（audition）：让音符响一下，由**音频线程按帧数收尾**。
//!
//! 卷帘里点一下音符、点一下键列、画完一个音，都该听见声音。收尾不能交给 UI：
//! UI 一卡（调试、重建、拖动掉帧）声音就挂着不放。所以这里只登记「还剩多少帧」，
//! 音频线程每个块扣一次，到点自己发 Note Off。
//!
//! 两条规矩：
//!
//! - **容量固定**：表满时先结束最老的一条，规则是确定的（先来先被踢），不是随机；
//! - **来源计数**：真实按住的键和试听是两回事。试听到点时如果这个键还被真实
//!   按住（或者正在录音里踩着），就不许发 Note Off——否则试听会掐掉用户的手。
//!   反方向不做：真实松开仍然直接发 Note Off（那一下是用户自己松的）。

use arranger_core::project::TrackId;

/// 同时最多几条试听。点音符不会连点到几十个，16 条够用。
pub const SLOTS: usize = 16;
/// 同时最多几个「真实按住」的键（同轨同键算一个）。
pub const HELD_SLOTS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
    seq: u64,
    track: TrackId,
    key: u8,
    /// 还剩多少帧（音频线程按块扣）。
    frames: u64,
}

/// 正在响的试听。
#[derive(Debug, Default)]
pub struct Auditions {
    slots: [Option<Slot>; SLOTS],
    next_seq: u64,
}

impl Auditions {
    /// 登记一条试听。表满时**先结束最老的一条**并把它返回给调用方收尾。
    pub fn start(&mut self, track: TrackId, key: u8, frames: u64) -> Option<(TrackId, u8)> {
        // 只有真的没空位了才踢人：空着槽位也踢的话，连点两下就只剩一条在响。
        let evicted = if self.slots.iter().all(Option::is_some) {
            self.take_oldest()
        } else {
            None
        };
        let seq = self.next_seq;
        self.next_seq += 1;
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(Slot {
                seq,
                track,
                key,
                frames: frames.max(1),
            });
        }
        evicted
    }

    fn take_oldest(&mut self) -> Option<(TrackId, u8)> {
        let oldest = self
            .slots
            .iter()
            .flatten()
            .min_by_key(|slot| slot.seq)
            .map(|slot| slot.seq)?;
        let index = self
            .slots
            .iter()
            .position(|slot| slot.is_some_and(|slot| slot.seq == oldest))?;
        let slot = self.slots[index].take()?;
        Some((slot.track, slot.key))
    }

    /// 推进 `frames` 帧，把到点的试听写进 `out`，返回条数。
    ///
    /// 写进调用方给的缓冲而不是回调：音频线程里不该有闭包借着一堆字段。
    pub fn advance(&mut self, frames: u32, out: &mut [(TrackId, u8); SLOTS]) -> usize {
        let mut count = 0;
        for slot in self.slots.iter_mut() {
            let Some(audition) = slot else {
                continue;
            };
            audition.frames = audition.frames.saturating_sub(frames as u64);
            if audition.frames == 0 {
                out[count] = (audition.track, audition.key);
                count += 1;
                *slot = None;
            }
        }
        count
    }

    /// 全部作废（停止 / 换引擎 / all-sound-off）：不发 Note Off，调用方统一静音。
    pub fn clear(&mut self) {
        self.slots = [None; SLOTS];
    }

    pub fn len(&self) -> usize {
        self.slots.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }
}

/// 真实按住（和试听同轨同键时，保证试听的收尾不掐掉它）。
#[derive(Debug)]
pub struct HeldKeys {
    slots: [(TrackId, u8); HELD_SLOTS],
    len: usize,
}

impl Default for HeldKeys {
    fn default() -> Self {
        Self {
            slots: [(TrackId(0), 0); HELD_SLOTS],
            len: 0,
        }
    }
}

impl HeldKeys {
    pub fn press(&mut self, track: TrackId, key: u8) {
        if self.contains(track, key) {
            return;
        }
        if self.len < HELD_SLOTS {
            self.slots[self.len] = (track, key);
            self.len += 1;
        }
        // 表满就记不住：宁可少挡一次 Note Off，也不能在音频线程里分配。
    }

    pub fn release(&mut self, track: TrackId, key: u8) {
        if let Some(index) = self.slots[..self.len]
            .iter()
            .position(|slot| *slot == (track, key))
        {
            self.slots[index] = self.slots[self.len - 1];
            self.len -= 1;
        }
    }

    pub fn contains(&self, track: TrackId, key: u8) -> bool {
        self.slots[..self.len].contains(&(track, key))
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: u64) -> TrackId {
        TrackId(id)
    }

    fn drain(auditions: &mut Auditions, frames: u32) -> Vec<(TrackId, u8)> {
        let mut out = [(TrackId(0), 0); SLOTS];
        let count = auditions.advance(frames, &mut out);
        out[..count].to_vec()
    }

    /// 到点由**帧数**决定：不是「下个块」也不是「UI 来收」。
    #[test]
    fn note_off_is_driven_by_frames() {
        let mut auditions = Auditions::default();
        auditions.start(track(1), 60, 1000);

        assert!(drain(&mut auditions, 400).is_empty(), "还没到点");
        assert!(drain(&mut auditions, 400).is_empty(), "800 < 1000");
        assert_eq!(drain(&mut auditions, 400), vec![(track(1), 60)], "过点了");
        assert!(auditions.is_empty(), "到点之后槽位要腾出来");
        assert!(drain(&mut auditions, 400).is_empty(), "只响一次");
    }

    /// 一次推进跨过好几条：按它们各自的倒计时一次收干净。
    #[test]
    fn one_advance_can_finish_several() {
        let mut auditions = Auditions::default();
        auditions.start(track(1), 60, 100);
        auditions.start(track(2), 64, 200);
        auditions.start(track(3), 67, 5000);

        let mut done = drain(&mut auditions, 300);
        done.sort();
        assert_eq!(done, vec![(track(1), 60), (track(2), 64)]);
        assert_eq!(auditions.len(), 1, "长的那条还在响");
    }

    /// 表满时踢最老的，顺序是确定的（先来先被踢）。
    #[test]
    fn a_full_table_evicts_the_oldest() {
        let mut auditions = Auditions::default();
        for index in 0..SLOTS {
            let evicted = auditions.start(track(index as u64), 60 + index as u8, 10_000);
            assert!(evicted.is_none(), "第 {index} 条不该挤掉谁");
        }
        assert_eq!(auditions.len(), SLOTS);

        let evicted = auditions.start(track(99), 24, 10_000);
        assert_eq!(evicted, Some((track(0), 60)), "最早那条先走");
        assert_eq!(auditions.len(), SLOTS, "换进来一条，容量不变");
    }

    /// 真实松手不归试听管；试听到点也不许掐掉真实按住的键。
    #[test]
    fn held_keys_are_remembered_separately() {
        let mut held = HeldKeys::default();
        held.press(track(1), 60);
        held.press(track(1), 60);
        assert!(held.contains(track(1), 60));
        held.release(track(1), 60);
        assert!(
            !held.contains(track(1), 60),
            "按两次松一次就该没了（同键不计数）"
        );

        held.press(track(1), 60);
        held.press(track(2), 60);
        held.release(track(1), 60);
        assert!(held.contains(track(2), 60), "别的轨同一个键不算同一个");

        held.clear();
        assert!(!held.contains(track(2), 60));
    }
}
