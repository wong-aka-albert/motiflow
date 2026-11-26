//! 音频线程的块调度：把 tick 位置切成不跨循环边界的渲染块。
//!
//! 这里不碰 cpal，也不碰 sfizz，纯计算，因此可以在没有声卡的环境里单测。
//! 关键约束：
//! - 一个 [`Segment`] 不会跨过循环终点；
//! - 循环回绕时由调用方 `all_sound_off()` 并重置事件游标；
//! - 事件偏移以“当前 segment 的第几个 frame”表示，直接喂给 sfizz。

use std::sync::Arc;

use motiflow_core::performance::ExpressionTarget;
use motiflow_core::schedule::TimedEvent;
use motiflow_core::time::{PPQ, TempoMap, Tick};

/// 一个不会跨循环边界的渲染段。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    /// 段起点，单位 tick（浮点）。
    pub start_tick: f64,
    /// 这段有多少 frame。
    pub frames: u32,
    /// 这段在循环终点结束，调用方需要回绕。
    pub wraps: bool,
    /// 非循环播放到了工程终点，调用方应停止。
    pub finished: bool,
}

/// 播放头。只在音频线程里推进；UI 只能读发布出去的原子量。
#[derive(Clone, Debug)]
pub struct Transport {
    tick: f64,
    loop_start: f64,
    loop_end: f64,
    project_end: f64,
    /// 工程里是否定义了有效循环区间。
    has_loop: bool,
    /// 当前是否启用循环。关闭后播放到 `project_end`。
    looping: bool,
    ticks_per_sample: f64,
    /// 建 transport 时的采样率。播放中改速度要按它重算 `ticks_per_sample`。
    sample_rate: u32,
    /// 速度表副本。每段开头按 `bpm_at(当前 tick)` 重算前进速率，
    /// 所以一「块」（512 frame ≈ 10.7ms）内的速度视为常量。
    tempo: Arc<TempoMap>,
}

impl Transport {
    pub fn new(
        start: Tick,
        loop_range: Option<(Tick, Tick)>,
        project_end: Tick,
        bpm: f64,
        sample_rate: u32,
    ) -> Self {
        let s = start.0.max(0) as f64;
        let project_end = project_end.0.max(1) as f64;
        let (loop_start, loop_end, has_loop) = match loop_range {
            Some((a, b)) if b > a => (a.0.max(0) as f64, b.0.max(0) as f64, true),
            _ => (0.0, project_end, false),
        };
        let bpm = bpm.max(1.0);
        let mut transport = Self {
            tick: s,
            loop_start,
            loop_end,
            project_end,
            has_loop,
            looping: has_loop,
            ticks_per_sample: bpm / 60.0 * PPQ as f64 / sample_rate.max(1) as f64,
            sample_rate: sample_rate.max(1),
            tempo: Arc::new(TempoMap::constant(bpm)),
        };
        transport.seek(start);
        transport
    }

    /// 整首改成恒定速度。播放头位置不动，只改前进速率。
    ///
    /// **不要在音频回调里调用**：这里会 `Arc::new(TempoMap::constant(..))`。
    /// 回调里的换表入口是 [`Self::replace_tempo_map`]，表由 UI 线程预分配。
    pub fn set_tempo(&mut self, bpm: f64) {
        if !bpm.is_finite() || bpm <= 0.0 {
            return;
        }
        self.tempo = Arc::new(TempoMap::constant(bpm));
        self.ticks_per_sample = bpm / 60.0 * PPQ as f64 / self.sample_rate as f64;
    }

    /// 原位改采样率：播放头 tick 不动，只改每样本前进的 tick 数。
    ///
    /// 只能在 Renderer 已经交接给控制线程之后调用。
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if sample_rate == 0 {
            return;
        }
        self.sample_rate = sample_rate;
        self.refresh_tempo();
    }

    /// 换一张速度表，**返回被换下来的旧表**。
    ///
    /// 调用方（音频线程）必须接住返回值交给控制线程释放：`TempoMap` 里有 `Vec`，
    /// 如果在回调里 drop 最后一个引用，就会在实时线程 dealloc。
    pub fn replace_tempo_map(&mut self, map: Arc<TempoMap>) -> Arc<TempoMap> {
        let old = std::mem::replace(&mut self.tempo, map);
        self.refresh_tempo();
        old
    }

    /// 非实时入口：换表并丢弃旧表。测试/控制线程用；音频回调用
    /// [`Self::replace_tempo_map`] 接住旧表。
    pub fn set_tempo_map(&mut self, map: Arc<TempoMap>) {
        drop(self.replace_tempo_map(map));
    }

    /// 按当前 tick 的速度重算「每样本多少 tick」。
    fn refresh_tempo(&mut self) {
        let tick = Tick(self.tick.max(0.0).round() as i64);
        let bpm = self.tempo.bpm_at(tick).max(1.0);
        self.ticks_per_sample = bpm / 60.0 * PPQ as f64 / self.sample_rate as f64;
    }

    pub fn tick_f64(&self) -> f64 {
        self.tick
    }

    pub fn tick(&self) -> Tick {
        Tick(self.tick.round() as i64)
    }

    pub fn ticks_per_sample(&self) -> f64 {
        self.ticks_per_sample
    }

    /// 当前速度表。音频轨按它把片段起点从 tick 换算成秒。
    pub fn tempo_map(&self) -> &TempoMap {
        &self.tempo
    }

    /// 速度表的拥有型克隆：块内换算（[`SegmentTime`]）要它，避免借住 `&mut self`。
    pub(crate) fn tempo_map_arc(&self) -> Arc<TempoMap> {
        Arc::clone(&self.tempo)
    }

    /// 建 transport 时的采样率。音频线程换算块内 sample offset 要用。
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// 下一段最多会渲染多少帧（**不推进播放头**）。
    ///
    /// 实时演奏事件的块内偏移必须按这个上限夹取：一个块里如果撞上循环终点，
    /// 第一段会比整块短，偏移超过段长就落到了不存在的采样上。
    /// 到 `end_tick` 还有多少帧。
    ///
    /// 走**积分**（`tick_to_sec`）而不是「tick 数 ÷ 瞬时 tick/样本」：
    /// 渐变速度段里瞬时值乘长度会把 `rit.` 的时长算短，循环终点会提前到。
    fn frames_to_tick(&self, end_tick: f64) -> f64 {
        let sec =
            (self.tempo.tick_to_sec_f(end_tick) - self.tempo.tick_to_sec_f(self.tick)).max(0.0);
        sec * self.sample_rate as f64
    }

    pub fn peek_segment_frames(&self, max_frames: u32) -> u32 {
        if max_frames == 0 {
            return 0;
        }
        let frames_to_end = (self.frames_to_tick(self.end_tick()).ceil() as u32).max(1);
        max_frames.min(frames_to_end)
    }

    pub fn loop_start(&self) -> f64 {
        self.loop_start
    }

    pub fn loop_end(&self) -> f64 {
        self.loop_end
    }

    pub fn is_looping(&self) -> bool {
        self.looping
    }

    /// 打开/关闭循环。关闭后从当前位置一直播到工程终点。
    pub fn set_looping(&mut self, enabled: bool) {
        self.looping = enabled && self.has_loop;
        if self.looping && (self.tick < self.loop_start || self.tick >= self.loop_end) {
            self.tick = self.loop_start;
        }
        if self.tick > self.project_end {
            self.tick = self.project_end;
        }
    }

    /// 换循环区间（`None` = 没有循环）。
    ///
    /// 播放头在区间外时必须折回起点：不折的话会一直播到工程结尾才回绕，
    /// 用户看到的是「循环开关亮着但没循环」。区间非法（终点 ≤ 起点）等于取消循环。
    pub fn set_loop_range(&mut self, range: Option<(Tick, Tick)>) {
        match range {
            Some((start, end)) if end.0 > start.0 => {
                self.loop_start = start.0.max(0) as f64;
                self.loop_end = end.0.max(0) as f64;
                self.has_loop = true;
                if self.looping && (self.tick < self.loop_start || self.tick >= self.loop_end) {
                    self.tick = self.loop_start;
                }
            }
            _ => {
                self.has_loop = false;
                self.looping = false;
                self.loop_start = 0.0;
                self.loop_end = self.project_end;
            }
        }
    }

    /// 结构热同步时换工程终点（改小节数）。播放头不重置：还在范围内的就继续，
    /// 越界的才夹到新终点。
    pub fn set_project_end(&mut self, end: Tick) {
        self.project_end = end.0.max(1) as f64;
        if !self.has_loop {
            self.loop_end = self.project_end;
        }
        if self.tick > self.project_end {
            self.tick = self.project_end;
        }
    }

    fn end_tick(&self) -> f64 {
        if self.looping {
            self.loop_end
        } else {
            self.project_end
        }
    }

    /// 定位。循环开启时把位置折回循环区间，避免停在区间外。
    pub fn seek(&mut self, tick: Tick) {
        let mut t = tick.0.max(0) as f64;
        if self.looping {
            let len = self.loop_end - self.loop_start;
            if len > 0.0 {
                t = (t - self.loop_start).rem_euclid(len) + self.loop_start;
            }
        } else {
            t = t.clamp(0.0, self.project_end);
        }
        self.tick = t;
    }

    /// 定位但不折回循环区间，只 clamp 到工程范围。UI 的“跳到结尾”用。
    pub fn seek_clamped(&mut self, tick: Tick) {
        self.tick = (tick.0.max(0) as f64).min(self.project_end);
    }

    /// 回到起点（循环开启时是循环起点）。开始播放、停止时用。
    pub fn rewind(&mut self) {
        self.tick = if self.looping { self.loop_start } else { 0.0 };
    }

    /// 取下一个渲染段，最多 `max_frames`。返回 `frames == 0` 表示没有可播内容。
    pub fn next_segment(&mut self, max_frames: u32) -> Segment {
        if max_frames == 0 {
            return Segment {
                start_tick: self.tick,
                frames: 0,
                wraps: false,
                finished: false,
            };
        }

        let start = self.tick;
        self.refresh_tempo();
        let end_tick = self.end_tick();
        let frames_to_end = (self.frames_to_tick(end_tick).ceil() as u32).max(1);
        let frames = max_frames.min(frames_to_end);
        // 推进也走积分：块内如果有速度点，瞬时速率在块内是变的。
        let sec_end = self.tempo.tick_to_sec_f(start) + frames as f64 / self.sample_rate as f64;
        let end = self.tempo.sec_to_tick_f(sec_end);
        let reaches_end = end >= end_tick - 1e-9;

        self.tick = end;
        if reaches_end {
            if self.looping {
                self.tick = self.loop_start;
            } else {
                self.tick = end_tick;
            }
        }

        Segment {
            start_tick: start,
            frames,
            wraps: reaches_end && self.looping,
            finished: reaches_end && !self.looping,
        }
    }
}

/// 段内时间换算：块内 tick ↔ 采样偏移一律按速度表**积分**。
///
/// 不能再用「当前瞬时 tick/样本 × 帧数」：块里可能落着速度点，120→240 BPM
/// 的一步变化在半个块（512 帧 ≈ 10.7 ms）里就能差出十几 tick，节拍器、实时
/// 录音时间戳和事件偏移会各错各的。这里只有一份换算。
///
/// 持有 `Arc<TempoMap>` 而不是借用：`Renderer::handle_live(&mut self, ...)`
/// 需要同时拿到时间换算和 `&mut self`。引用计数只加不减表、不分配；旧表由
/// `Transport` 继续持有，不会在回调里被释放。
#[derive(Clone)]
pub(crate) struct SegmentTime {
    start_tick: f64,
    start_sec: f64,
    frames: u32,
    sample_rate: u32,
    tempo: Arc<TempoMap>,
}

impl SegmentTime {
    pub(crate) fn new(
        start_tick: f64,
        frames: u32,
        sample_rate: u32,
        tempo: Arc<TempoMap>,
    ) -> Self {
        let start_tick = if start_tick.is_finite() {
            start_tick.max(0.0)
        } else {
            0.0
        };
        let start_sec = tempo.tick_to_sec_f(start_tick);
        Self {
            start_tick,
            start_sec,
            frames,
            sample_rate: sample_rate.max(1),
            tempo,
        }
    }

    pub(crate) fn start_tick(&self) -> f64 {
        self.start_tick
    }

    pub(crate) fn frames(&self) -> u32 {
        self.frames
    }

    pub(crate) fn tempo(&self) -> &TempoMap {
        &self.tempo
    }

    /// tick 落在段内第几帧（四舍五入到采样）。可能为负或超出段长——
    /// 调用方按语义决定「夹到块首」还是「这一块不触发」。
    pub(crate) fn frame_of(&self, at: f64) -> f64 {
        (self.tempo.tick_to_sec_f(at) - self.start_sec) * f64::from(self.sample_rate)
    }

    /// tick 落在段内时返回帧号；段外返回 `None`。
    pub(crate) fn offset_of(&self, at: f64) -> Option<u32> {
        let frame = self.frame_of(at).round();
        (frame >= 0.0 && frame < f64::from(self.frames)).then_some(frame as u32)
    }

    /// 第 `offset` 帧对应的 tick。`offset == frames` 就是段末（半开区间的右端）。
    pub(crate) fn tick_at(&self, offset: u32) -> f64 {
        let sec = self.start_sec + f64::from(offset) / f64::from(self.sample_rate);
        self.tempo.sec_to_tick_f(sec)
    }

    /// 段末 tick（不含）。
    pub(crate) fn end_tick(&self) -> f64 {
        self.tick_at(self.frames)
    }
}

fn target_index(target: ExpressionTarget) -> usize {
    match target {
        ExpressionTarget::Sustain => 0,
        ExpressionTarget::Modulation => 1,
        ExpressionTarget::Expression => 2,
        ExpressionTarget::PitchBend => 3,
    }
}

/// 一轨的事件游标。事件本身由 `motiflow-core::schedule` 排好序。
///
/// 除了按 tick 前进的事件队列，还预计算了四条表情车道的 chase 索引：
/// seek / loop 回绕时用二分查找取「当前位置之前最近的值」，O(log n)、
/// 不分配、不扫描整条事件流（音频线程安全）。
pub struct TrackTimeline {
    events: Arc<[TimedEvent]>,
    cursor: usize,
    chase: [Vec<(Tick, i16)>; 4],
}

impl TrackTimeline {
    pub fn new(events: Vec<TimedEvent>) -> Self {
        let mut chase: [Vec<(Tick, i16)>; 4] = std::array::from_fn(|_| Vec::new());
        for event in &events {
            let Some(target) = event.kind.target() else {
                continue;
            };
            let Some(value) = event.kind.target_value(target) else {
                continue;
            };
            let index = target_index(target);
            chase[index].push((event.at, value));
        }
        Self {
            events: Arc::from(events),
            cursor: 0,
            chase,
        }
    }

    /// 把游标放到 `at_tick` 及之后。循环回绕/seek 时调用。
    pub fn reset(&mut self, at_tick: f64) {
        self.cursor = self
            .events
            .partition_point(|event| (event.at.0 as f64) < at_tick - 1e-9);
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// 当前位置的四条表情状态（含默认值）。
    ///
    /// `at_tick` 上的事件算**已经生效**：seek 到某条 CC 的正上方时，游标从
    /// 它之后开始，不会再触发这条事件，因此必须由 chase 补上，否则会漏掉状态。
    pub fn chase_values(&self, at_tick: f64) -> [(ExpressionTarget, i16); 4] {
        let tick = Tick(at_tick.floor() as i64);
        std::array::from_fn(|index| {
            let target = ExpressionTarget::ALL[index];
            let points = &self.chase[index];
            let position = points.partition_point(|(at, _)| *at <= tick);
            let value = position
                .checked_sub(1)
                .and_then(|prev| points.get(prev))
                .map_or(target.default_value(), |(_, value)| *value);
            (target, value)
        })
    }

    /// 遍历落在 `[start_tick, start_tick + frames * ticks_per_sample)` 的事件。
    ///
    /// 回调的 `offset` 是段内 frame 偏移，保证 `< frames`。同一偏移上可能
    /// 连续回调多个事件（例如同 tick 的 note-off/note-on）。
    #[inline]
    pub(crate) fn for_each_in_segment(
        &mut self,
        time: &SegmentTime,
        mut f: impl FnMut(&TimedEvent, u32),
    ) {
        if time.frames() == 0 {
            return;
        }
        let end_tick = time.end_tick();
        while let Some(event) = self.events.get(self.cursor) {
            let at = event.at.0 as f64;
            if at >= end_tick - 1e-9 {
                break;
            }
            // 段首之前的事件（游标没对齐时的兜底）夹到第 0 帧。
            let offset = time.offset_of(at).unwrap_or(0);
            f(event, offset);
            self.cursor += 1;
        }
    }

    /// 跳过整段，不触发事件。离线轨用，保持游标与其它轨同步。
    pub(crate) fn skip_segment(&mut self, time: &SegmentTime) {
        if time.frames() == 0 {
            return;
        }
        let end_tick = time.end_tick();
        self.cursor = self
            .events
            .partition_point(|event| (event.at.0 as f64) < end_tick - 1e-9);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::schedule::{EventKind, TimedEvent};
    use motiflow_core::time::Curve;

    fn segment(transport: &mut Transport, frames: u32) -> Segment {
        transport.next_segment(frames)
    }

    #[test]
    fn segments_do_not_cross_loop_end() {
        // 120 BPM：1 tick = 1/1920 sample? 实际每 sample 0.04 tick。
        let mut t = Transport::new(
            Tick(0),
            Some((Tick(0), Tick(3840))),
            Tick(3840),
            120.0,
            48_000,
        );
        let a = segment(&mut t, 1000);
        assert!(a.frames <= 1000);
        assert!(!a.wraps);
        let mut total = a.frames;
        let mut wraps = 0;
        while total < 96_000 {
            let s = segment(&mut t, 1000);
            assert!(s.frames > 0);
            if s.wraps {
                wraps += 1;
            }
            total += s.frames;
        }
        assert!(wraps >= 1, "一整小节至少应回绕一次");
    }

    #[test]
    fn tempo_change_rescales_advance_without_moving_playhead() {
        let mut t = Transport::new(
            Tick(0),
            Some((Tick(0), Tick(3840))),
            Tick(3840),
            120.0,
            48_000,
        );
        // 120 BPM @48k：每采样 0.04 tick。
        let before = t.ticks_per_sample();
        let s = segment(&mut t, 1000);
        let after_first = t.tick_f64();
        assert!((after_first - 40.0).abs() < 1e-9);

        // 翻倍：同一段帧数应该走两倍 tick，且播放头不被重置成 0。
        t.set_tempo(240.0);
        assert!((t.ticks_per_sample() - before * 2.0).abs() < 1e-12);
        assert!((t.tick_f64() - after_first).abs() < 1e-9);
        let s2 = segment(&mut t, 1000);
        assert_eq!(s.frames, s2.frames);
        assert!((t.tick_f64() - after_first - 80.0).abs() < 1e-9);
    }

    /// 实时事件的偏移上限：peek 只算不改播放头，并且和真正的段长一致。
    #[test]
    fn peek_segment_frames_never_advances_the_playhead() {
        let mut t = Transport::new(
            Tick(0),
            Some((Tick(0), Tick(3_840))),
            Tick(3_840),
            120.0,
            48_000,
        );
        // 120 BPM @48k：一个 512 帧块走 20.48 tick，离循环终点还很远。
        assert_eq!(t.peek_segment_frames(512), 512);
        assert_eq!(t.tick_f64(), 0.0, "peek 不能推进播放头");

        // 贴着循环终点：一段只剩 96_000-95_999 = 1 帧。
        t.seek(Tick(3_839));
        let peeked = t.peek_segment_frames(512);
        assert!(peeked < 512, "块里撞上循环终点时第一段应该更短：{peeked}");
        let segment = t.next_segment(512);
        assert_eq!(segment.frames, peeked, "peek 必须等于真正的段长");
        assert_eq!(t.peek_segment_frames(0), 0);
    }

    #[test]
    fn tempo_change_rejects_junk() {
        let mut t = Transport::new(Tick(0), None, Tick(3840), 120.0, 48_000);
        let before = t.ticks_per_sample();
        t.set_tempo(f64::NAN);
        t.set_tempo(0.0);
        t.set_tempo(-60.0);
        assert_eq!(t.ticks_per_sample(), before);
    }

    /// 速度点：块边界按当前 tick 的速度重算前进速率，播放头不动。
    #[test]
    fn tempo_map_takes_effect_at_the_next_segment() {
        let mut t = Transport::new(Tick(0), None, Tick(10_000), 120.0, 48_000);
        let mut map = TempoMap::constant(120.0);
        map.insert(Tick(480), 60.0);
        t.set_tempo_map(Arc::new(map));

        // 变化点之前是 120 BPM。
        t.seek(Tick(400));
        let seg = segment(&mut t, 8);
        assert_eq!(seg.start_tick, 400.0);
        let fast = t.ticks_per_sample();
        assert!((fast - 0.04).abs() < 1e-12, "120 BPM 时每样本 0.04 tick");

        // 越过变化点：下一段按 60 BPM 走，速度正好减半，位置不被重置。
        t.seek(Tick(480));
        segment(&mut t, 8);
        let slow = t.ticks_per_sample();
        assert!(
            (slow - fast / 2.0).abs() < 1e-12,
            "60 BPM 时每样本前进的 tick 应该减半"
        );
        assert!(t.tick_f64() > 480.0);
    }

    #[test]
    fn loop_wrap_resets_position_to_loop_start() {
        let mut t = Transport::new(
            Tick(0),
            Some((Tick(0), Tick(3840))),
            Tick(3840),
            120.0,
            48_000,
        );
        for _ in 0..1000 {
            let s = segment(&mut t, 1000);
            if s.wraps {
                assert!((t.tick_f64() - 0.0).abs() < 1e-6);
                return;
            }
        }
        panic!("没有发生循环回绕");
    }

    #[test]
    fn seek_wraps_into_loop_range() {
        let mut t = Transport::new(
            Tick(0),
            Some((Tick(3840), Tick(7680))),
            Tick(7680),
            120.0,
            48_000,
        );
        t.seek(Tick(7680));
        assert!((t.tick_f64() - 3840.0).abs() < 1e-6);
        t.seek(Tick(8000));
        assert!((t.tick_f64() - 4160.0).abs() < 1e-6);
    }

    #[test]
    fn changing_the_loop_range_folds_the_playhead_into_it() {
        let mut t = Transport::new(
            Tick(0),
            Some((Tick(0), Tick(3840))),
            Tick(7680),
            120.0,
            48_000,
        );
        t.seek(Tick(1000));
        // 新区间不含当前播放头：必须折回区间起点，否则「循环亮着却不循环」。
        t.set_loop_range(Some((Tick(3840), Tick(7680))));
        assert!((t.loop_start() - 3840.0).abs() < 1e-6);
        assert!((t.loop_end() - 7680.0).abs() < 1e-6);
        assert!((t.tick_f64() - 3840.0).abs() < 1e-6);
        // 播放头已经在区间里就原地不动。
        t.seek(Tick(4000));
        t.set_loop_range(Some((Tick(3840), Tick(7680))));
        assert!((t.tick_f64() - 4000.0).abs() < 1e-6);
    }

    #[test]
    fn invalid_loop_range_clears_looping() {
        let mut t = Transport::new(
            Tick(0),
            Some((Tick(0), Tick(3840))),
            Tick(7680),
            120.0,
            48_000,
        );
        assert!(t.is_looping());
        // 终点不大于起点 = 没有循环区间。
        t.set_loop_range(Some((Tick(3840), Tick(3840))));
        assert!(!t.is_looping());
        assert!((t.loop_end() - 7680.0).abs() < 1e-6, "退回工程终点");
        // 之后即使再打开循环也不会生效（没有区间）。
        t.set_looping(true);
        assert!(!t.is_looping());
    }

    #[test]
    fn can_disable_loop_and_play_to_project_end() {
        let mut t = Transport::new(
            Tick(0),
            Some((Tick(0), Tick(3840))),
            Tick(7680),
            120.0,
            48_000,
        );
        assert!(t.is_looping());
        t.set_looping(false);
        let mut finished = false;
        for _ in 0..1000 {
            if segment(&mut t, 1000).finished {
                finished = true;
                break;
            }
        }
        assert!(finished, "关闭循环后应能播到工程终点");
        assert!((t.tick_f64() - 7680.0).abs() < 1e-6);
    }

    #[test]
    fn non_looping_finishes_at_project_end() {
        let mut t = Transport::new(Tick(0), None, Tick(3840), 120.0, 48_000);
        let mut finished = false;
        for _ in 0..1000 {
            let s = segment(&mut t, 1000);
            if s.finished {
                finished = true;
                break;
            }
        }
        assert!(finished);
        assert!((t.tick_f64() - 3840.0).abs() < 1e-6);
    }

    #[test]
    fn events_get_segment_offsets_and_loop_reset() {
        let events = vec![
            TimedEvent {
                at: Tick(0),
                kind: EventKind::NoteOn {
                    key: 60,
                    velocity: 100,
                },
            },
            TimedEvent {
                at: Tick(960),
                kind: EventKind::NoteOff { key: 60 },
            },
        ];
        let mut timeline = TrackTimeline::new(events);
        let tempo = || Arc::new(TempoMap::constant(120.0));
        let mut got = Vec::new();
        timeline.for_each_in_segment(
            &SegmentTime::new(0.0, 480, 48_000, tempo()),
            |event, off| {
                got.push((event.kind, off));
            },
        );
        // 960 tick / 0.04 = 24000 frame，不在这个 480 frame 段内
        assert_eq!(
            got,
            vec![(
                EventKind::NoteOn {
                    key: 60,
                    velocity: 100
                },
                0
            )]
        );
        timeline.reset(0.0);
        timeline.for_each_in_segment(
            &SegmentTime::new(0.0, 48_000, 48_000, tempo()),
            |event, off| {
                got.push((event.kind, off));
            },
        );
        assert!(got.contains(&(EventKind::NoteOff { key: 60 }, 24_000)));
    }

    /// 一段块内跨过 120→240 BPM 的一步变化。旧写法用瞬时速率线性外推，
    /// 会把 tick 10 算成 250 帧；积分结果是 150 帧。
    fn stepping_tempo() -> Arc<TempoMap> {
        let mut map = TempoMap::constant(120.0);
        assert!(map.set_points(&[
            (Tick::ZERO, 120.0, Curve::Step),
            (Tick(2), 240.0, Curve::Step),
        ]));
        Arc::new(map)
    }

    #[test]
    fn segment_time_integrates_across_a_tempo_change_inside_the_block() {
        let time = SegmentTime::new(0.0, 512, 48_000, stepping_tempo());
        // 前 2 tick 按 120 BPM（1920 tick/s），之后按 240 BPM（3840 tick/s）：
        // (2/1920 + 8/3840) s × 48000 = 150 帧。
        assert!(
            (time.frame_of(10.0) - 150.0).abs() < 1e-6,
            "积分应得 150 帧，实际 {}",
            time.frame_of(10.0)
        );
        assert!(
            (time.frame_of(10.0) - 250.0).abs() > 90.0,
            "线性外推（10 tick ÷ 0.04）会得到 250 帧，必须能区分出来"
        );
        assert!((time.tick_at(150) - 10.0).abs() < 1e-6);
        assert!((time.end_tick() - time.tick_at(512)).abs() < 1e-12);
    }

    #[test]
    fn event_offsets_follow_the_tempo_map_inside_the_block() {
        let mut timeline = TrackTimeline::new(vec![TimedEvent {
            at: Tick(10),
            kind: EventKind::NoteOn {
                key: 60,
                velocity: 100,
            },
        }]);
        let time = SegmentTime::new(0.0, 512, 48_000, stepping_tempo());
        let mut offsets = Vec::new();
        timeline.for_each_in_segment(&time, |_, offset| offsets.push(offset));
        assert_eq!(offsets, vec![150], "事件偏移要走积分，不是 250");
    }

    #[test]
    fn chase_indexes_the_last_control_values_without_scanning() {
        let events = vec![
            TimedEvent {
                at: Tick(0),
                kind: EventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            },
            TimedEvent {
                at: Tick(480),
                kind: EventKind::PitchBend { value: 2048 },
            },
            TimedEvent {
                at: Tick(960),
                kind: EventKind::ControlChange {
                    controller: 64,
                    value: 0,
                },
            },
        ];
        let timeline = TrackTimeline::new(events);
        let at_100 = timeline.chase_values(100.0);
        assert_eq!(
            at_100,
            [
                (ExpressionTarget::Sustain, 127),
                (ExpressionTarget::Modulation, 0),
                (ExpressionTarget::Expression, 127),
                (ExpressionTarget::PitchBend, 0),
            ]
        );
        let at_960 = timeline.chase_values(960.0);
        assert_eq!(
            at_960[0],
            (ExpressionTarget::Sustain, 0),
            "seek 点上的事件算已生效"
        );
        assert_eq!(at_960[3], (ExpressionTarget::PitchBend, 2048));
        // 超过所有事件：保持最后值。
        assert_eq!(timeline.chase_values(5000.0)[3].1, 2048);
    }
}
