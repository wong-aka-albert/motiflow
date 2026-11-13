//! 时间模型。
//!
//! 全工程只有一种位置表示：[`Tick`]（整数），以及把它换算成秒的 [`TempoMap`]。
//! **不允许**在工程数据里出现 `f64` 秒——秒只在音频回调里临时算，绝不落盘、
//! 绝不当成事件坐标。理由是浮点位置会随播放时长累积漂移，而且吸附、循环点
//! 判断、事件比较全都要退化成容差比较，是最典型的「越写越不准」的来源。
//!
//! [`PPQ`] = 960 与 MIDI 文件一致，导入导出时不需要重采样。

/// 每四分音符的 tick 数（MIDI 文件的事实标准）。
pub const PPQ: i64 = 960;

/// 绝对音乐位置，单位 tick。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Tick(pub i64);

impl Tick {
    pub const ZERO: Tick = Tick(0);

    /// 拍（四分音符）→ tick。
    pub const fn from_beats(beats: i64) -> Self {
        Tick(beats * PPQ)
    }

    pub fn as_beats(self) -> f64 {
        self.0 as f64 / PPQ as f64
    }
}

impl std::ops::Add for Tick {
    type Output = Tick;
    fn add(self, rhs: Self) -> Self {
        Tick(self.0 + rhs.0)
    }
}

impl std::ops::Sub for Tick {
    type Output = Tick;
    fn sub(self, rhs: Self) -> Self {
        Tick(self.0 - rhs.0)
    }
}

impl std::ops::AddAssign for Tick {
    fn add_assign(&mut self, rhs: Self) {
        self.0 += rhs.0;
    }
}

/// 拍号。`denominator` 表示「几分音符为一拍」，只接受 1/2/4/8/16/32。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TimeSignature {
    pub numerator: u8,
    pub denominator: u8,
}

impl Default for TimeSignature {
    fn default() -> Self {
        Self {
            numerator: 4,
            denominator: 4,
        }
    }
}

impl TimeSignature {
    pub const fn new(numerator: u8, denominator: u8) -> Self {
        Self {
            numerator,
            denominator,
        }
    }

    /// 一拍占多少 tick。4/4 下等于 [`PPQ`]。
    pub const fn ticks_per_beat(&self) -> i64 {
        4 * PPQ / self.denominator as i64
    }

    /// 一小节占多少 tick。
    pub const fn ticks_per_bar(&self) -> i64 {
        self.numerator as i64 * self.ticks_per_beat()
    }

    /// 拍号是否落在可渲染的范围里：分子 1..=32，分母只接受 1/2/4/8/16/32。
    ///
    /// 分母必须能整除 `4 * PPQ`，否则 [`Self::ticks_per_beat`] 会算出 0 tick，
    /// 调度和节拍器都会除以零。
    pub const fn is_valid(&self) -> bool {
        self.numerator >= 1
            && self.numerator <= 32
            && matches!(self.denominator, 1 | 2 | 4 | 8 | 16 | 32)
    }

    /// 解析顶栏输入的 `"6/8"`。非法输入返回 `None`，调用方保留原值并提示。
    ///
    /// 只认一个斜杠两侧的十进制整数，不做 Unicode 分数/空格的猜测：
    /// 输入框里写错的唯一结果就是不生效，不会被悄悄改成别的拍号。
    pub fn parse(text: &str) -> Option<Self> {
        let (num, den) = text.trim().split_once('/')?;
        let numerator: u8 = num.trim().parse().ok()?;
        let denominator: u8 = den.trim().parse().ok()?;
        let ts = Self::new(numerator, denominator);
        ts.is_valid().then_some(ts)
    }
}

impl std::fmt::Display for TimeSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.numerator, self.denominator)
    }
}

/// 顶栏能输入的速度范围。
///
/// 下限挡住 0/负数（`TempoMap` 会 assert），上限挡住手滑多打一位：
/// 12000 BPM 的 `ticks_per_sample` 会让播放头一帧飞出几百小节。
pub const BPM_MIN: f64 = 20.0;
pub const BPM_MAX: f64 = 400.0;

/// 解析顶栏输入的 BPM。数字合法但超出范围时**夹到范围内**，不是拒绝——
/// 用户打 `12` 的本意几乎总是 `120`，夹比报错更接近意图。
pub fn parse_bpm(text: &str) -> Option<f64> {
    let bpm: f64 = text.trim().parse().ok()?;
    bpm.is_finite().then(|| bpm.clamp(BPM_MIN, BPM_MAX))
}

/// 0-based 的小节 / 拍 / 拍内 tick，只用于显示和吸附。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MusicalPosition {
    pub bar: i64,
    pub beat: i64,
    /// 拍内的 tick（0..ticks_per_beat）
    pub tick: i64,
}

impl std::fmt::Display for MusicalPosition {
    /// 显示习惯是 1-based：`5.3.120` = 第 5 小节第 3 拍的第 120 tick。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{:03}", self.bar + 1, self.beat + 1, self.tick)
    }
}

// ---------------------------------------------------------------- tempo map

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
struct TempoSeg {
    start: Tick,
    /// 该段起点对应的绝对秒数（前缀和缓存，避免每次换算都从头累加）。
    start_sec: f64,
    bpm: f64,
}

/// 速度变化表。至少含一段；第一段必须从 tick 0 开始。
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TempoMap {
    segs: Vec<TempoSeg>,
}

impl TempoMap {
    pub fn constant(bpm: f64) -> Self {
        assert!(bpm > 0.0, "bpm 必须为正");
        Self {
            segs: vec![TempoSeg {
                start: Tick::ZERO,
                start_sec: 0.0,
                bpm,
            }],
        }
    }

    /// 内部 `Vec` 占的堆内存估算。只给撤销预算用，不假装精确。
    pub fn heap_weight(&self) -> usize {
        self.segs.capacity() * std::mem::size_of::<TempoSeg>()
    }

    /// 播放中改速度也走这里：改的就是第一段。
    pub fn set_constant(&mut self, bpm: f64) {
        assert!(bpm > 0.0, "bpm 必须为正");
        self.segs.truncate(1);
        self.segs[0].bpm = bpm;
        self.segs[0].start = Tick::ZERO;
        self.segs[0].start_sec = 0.0;
    }

    /// 反序列化后检查表结构，避免空表/首段不在 0 导致下标 panic。
    pub fn is_valid(&self) -> bool {
        self.segs
            .first()
            .is_some_and(|seg| seg.start == Tick::ZERO && seg.bpm > 0.0)
            && self
                .segs
                .windows(2)
                .all(|pair| pair[1].start > pair[0].start)
    }

    fn seg_index_at(&self, t: Tick) -> usize {
        // 最后一个 start <= t 的段
        self.segs
            .partition_point(|s| s.start <= t)
            .saturating_sub(1)
    }

    pub fn bpm_at(&self, t: Tick) -> f64 {
        self.segs[self.seg_index_at(t)].bpm
    }

    /// 每个 tick 占多少秒。音频回调用它把 tick 长度换算成样本数。
    pub fn secs_per_tick_at(&self, t: Tick) -> f64 {
        60.0 / self.bpm_at(t) / PPQ as f64
    }

    pub fn tick_to_sec(&self, t: Tick) -> f64 {
        let seg = &self.segs[self.seg_index_at(t)];
        let beats = (t.0 - seg.start.0) as f64 / PPQ as f64;
        seg.start_sec + beats * 60.0 / seg.bpm
    }

    pub fn sec_to_tick(&self, sec: f64) -> Tick {
        if sec <= 0.0 {
            return Tick::ZERO;
        }
        let i = self
            .segs
            .partition_point(|s| s.start_sec <= sec)
            .saturating_sub(1);
        let seg = &self.segs[i];
        let beats = (sec - seg.start_sec) * seg.bpm / 60.0;
        Tick(seg.start.0 + (beats * PPQ as f64).round() as i64)
    }

    /// 在 `at` 处插入速度变化（同一 tick 上视为覆盖），并重算其后所有段的前缀秒数。
    pub fn insert(&mut self, at: Tick, bpm: f64) {
        assert!(bpm > 0.0, "bpm 必须为正");
        match self.segs.iter().position(|s| s.start == at) {
            Some(i) => self.segs[i].bpm = bpm,
            None => {
                // 先算出这个 tick 的绝对秒数（基于改动之前的表），再插入
                let sec = self.tick_to_sec(at);
                let i = self.segs.partition_point(|s| s.start < at);
                self.segs.insert(
                    i,
                    TempoSeg {
                        start: at,
                        start_sec: sec,
                        bpm,
                    },
                );
            }
        }
        self.reflow_from(1);
    }

    /// 删除一个速度点。`tick 0` 是第一段（整首的起始速度），删不掉。
    ///
    /// 返回是否真的删了——UI 靠它决定要不要提示「这里没有速度点」。
    pub fn remove(&mut self, at: Tick) -> bool {
        if at == Tick::ZERO {
            return false;
        }
        let Some(index) = self.segs.iter().position(|seg| seg.start == at) else {
            return false;
        };
        self.segs.remove(index);
        self.reflow_from(1);
        true
    }

    /// 所有速度点（含 tick 0），按时间顺序。卷帘/标尺画标记、设置面板列表都用它。
    pub fn points(&self) -> impl Iterator<Item = (Tick, f64)> + '_ {
        self.segs.iter().map(|seg| (seg.start, seg.bpm))
    }

    /// 从第 `from` 段开始，逐段重算 `start_sec` 前缀和。
    fn reflow_from(&mut self, from: usize) {
        for i in from..self.segs.len() {
            let prev = self.segs[i - 1];
            let beats = (self.segs[i].start.0 - prev.start.0) as f64 / PPQ as f64;
            self.segs[i].start_sec = prev.start_sec + beats * 60.0 / prev.bpm;
        }
    }
}

// ---------------------------------------------------------------- meter map

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
struct MeterSeg {
    start: Tick,
    /// 该段起点的 0-based 小节号
    start_bar: i64,
    ts: TimeSignature,
}

/// 拍号 / 小节划分表。小节号在小节线变化处是连续的。
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MeterMap {
    segs: Vec<MeterSeg>,
}

impl MeterMap {
    pub fn constant(ts: TimeSignature) -> Self {
        Self {
            segs: vec![MeterSeg {
                start: Tick::ZERO,
                start_bar: 0,
                ts,
            }],
        }
    }

    /// 内部 `Vec` 占的堆内存估算。只给撤销预算用，不假装精确。
    pub fn heap_weight(&self) -> usize {
        self.segs.capacity() * std::mem::size_of::<MeterSeg>()
    }

    fn seg_index_at(&self, t: Tick) -> usize {
        self.segs
            .partition_point(|s| s.start <= t)
            .saturating_sub(1)
    }

    /// 反序列化后检查表结构：首段从 tick/bar 0 开始，拍号合法，段起点递增，
    /// 且每段的 `start_bar` 都与前一段的实际小节长度一致。
    pub fn is_valid(&self) -> bool {
        let Some(first) = self.segs.first() else {
            return false;
        };
        if first.start != Tick::ZERO || first.start_bar != 0 || !first.ts.is_valid() {
            return false;
        }
        self.segs.windows(2).all(|pair| {
            let prev = &pair[0];
            let next = &pair[1];
            if next.start <= prev.start || !next.ts.is_valid() {
                return false;
            }
            let Some(bars) = Self::bars_between(prev, next.start) else {
                return false;
            };
            prev.start_bar.checked_add(bars) == Some(next.start_bar)
        })
    }

    pub fn ts_at(&self, t: Tick) -> TimeSignature {
        self.segs[self.seg_index_at(t)].ts
    }

    pub fn position(&self, t: Tick) -> MusicalPosition {
        let seg = &self.segs[self.seg_index_at(t)];
        let rel = t.0 - seg.start.0;
        let bar_len = seg.ts.ticks_per_bar();
        let beat_len = seg.ts.ticks_per_beat();
        // rel 可能为负（tick 在第一个段起点之前），div_euclid 保证向下取整
        MusicalPosition {
            bar: seg.start_bar + rel.div_euclid(bar_len),
            beat: rel.rem_euclid(bar_len) / beat_len,
            tick: rel.rem_euclid(beat_len),
        }
    }

    /// 把位置吸附到 `grid` tick 的整数倍（`grid <= 0` 表示不吸附）。
    pub fn snap(&self, t: Tick, grid: i64) -> Tick {
        if grid <= 0 {
            return t;
        }
        Tick((t.0 as f64 / grid as f64).round() as i64 * grid)
    }

    /// 该 tick 所在小节的序号（0 起）。
    ///
    /// 新代码用这个，不要再写 `tick / bar_ticks`——拍号变化点上线后，
    /// "一小节多少 tick" 会随位置变。
    pub fn bar_index_at(&self, t: Tick) -> i64 {
        self.position(t).bar
    }

    /// 小节序号 → 该小节起点的 tick。
    ///
    /// 段表里每段自带 `start_bar`，所以拍号变化后编号仍然连续。
    ///
    /// **返回 `None` 只表示「这个 tick 装不下」**：`bar` 太靠后（或太靠前），
    /// `(bar - start_bar) * ticks_per_bar` 出了 `i64`。以往这里是裸乘加，
    /// debug 下 panic、release 下环绕出一个错得离谱的 Tick，
    /// 而调用方还会以为 `bar_index_at(bar_start(b)) == b` 永远成立。
    pub fn bar_start(&self, bar: i64) -> Option<Tick> {
        let seg = self
            .segs
            .iter()
            .rev()
            .find(|seg| seg.start_bar <= bar)
            .unwrap_or(&self.segs[0]);
        let bars = bar.checked_sub(seg.start_bar)?;
        let offset = bars.checked_mul(seg.ts.ticks_per_bar())?;
        Some(Tick(seg.start.0.checked_add(offset)?))
    }

    /// 该 tick 所在小节有多少 tick（拍号变化后与全局 `ts_at(0)` 不同）。
    pub fn ticks_per_bar_at(&self, t: Tick) -> i64 {
        self.ts_at(t).ticks_per_bar()
    }

    /// 在 `at` 处插入/覆盖拍号变化点，并重排其后各段的 `start_bar`。
    ///
    /// `at` 所在的小节会被当作**新段的第 0 小节**：正好落在小节线上时就是正常换拍号；
    /// 落在小节中间时，前一拍号的那一小节被截断（UI 只在小节线上插，正常不会碰到）。
    ///
    /// 后续段保持自己的 `start` tick 不动，`start_bar` 按前一段的拍号向上取整重算：
    /// 如果它不在新拍号的小节线上，它自己就从新的一小节开始。每个段起点都独占一个
    /// 小节号，否则 `bar_start` 的反解会撞号；音频事件的 tick 始终不动。
    pub fn insert(&mut self, at: Tick, ts: TimeSignature) {
        if !ts.is_valid() {
            return;
        }
        let at = Tick(at.0.max(0));
        match self.segs.iter().position(|seg| seg.start == at) {
            Some(index) => self.segs[index].ts = ts,
            None => {
                let index = self.seg_index_at(at);
                let seg = &self.segs[index];
                let bars = (at.0 - seg.start.0).div_euclid(seg.ts.ticks_per_bar());
                let start_bar = seg.start_bar + bars;
                self.segs.insert(
                    index + 1,
                    MeterSeg {
                        start: at,
                        start_bar,
                        ts,
                    },
                );
            }
        }
        self.reflow_bars_from(1);
    }

    /// 删除一个拍号点。`tick 0` 是首段（整首的起始拍号），删不掉。
    /// 后续段保持自己的 tick 不动，只按删除后的前段重排小节号。
    pub fn remove(&mut self, at: Tick) -> bool {
        if at == Tick::ZERO {
            return false;
        }
        let Some(index) = self.segs.iter().position(|seg| seg.start == at) else {
            return false;
        };
        self.segs.remove(index);
        self.reflow_bars_from(1);
        true
    }

    /// 所有拍号点（含 tick 0），按时间顺序。标尺画标记和编辑弹层都用它。
    pub fn points(&self) -> impl Iterator<Item = (Tick, TimeSignature)> + '_ {
        self.segs.iter().map(|seg| (seg.start, seg.ts))
    }

    /// 前一拍号段到下一个段起点经过了多少小节。不足一小节也算新起一小节，
    /// 从而保证段与段不会共用 `start_bar`。
    fn bars_between(prev: &MeterSeg, next_start: Tick) -> Option<i64> {
        if !prev.ts.is_valid() {
            return None;
        }
        let delta = next_start.0.checked_sub(prev.start.0)?.max(0);
        let bar = prev.ts.ticks_per_bar();
        Some(delta.div_euclid(bar) + i64::from(delta.rem_euclid(bar) != 0))
    }

    /// 从第 `from` 段起重排 `start_bar`：每段起点都当作小节线。
    fn reflow_bars_from(&mut self, from: usize) {
        for i in from..self.segs.len() {
            let prev = self.segs[i - 1];
            let bars = Self::bars_between(&prev, self.segs[i].start).unwrap_or(0);
            self.segs[i].start_bar = prev.start_bar + bars;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_math() {
        let four_four = TimeSignature::new(4, 4);
        assert_eq!(four_four.ticks_per_beat(), 960);
        assert_eq!(four_four.ticks_per_bar(), 3840);

        let six_eight = TimeSignature::new(6, 8);
        assert_eq!(six_eight.ticks_per_beat(), 480);
        assert_eq!(six_eight.ticks_per_bar(), 2880);

        let three_one = TimeSignature::new(3, 1); // 3 个全音符
        assert_eq!(three_one.ticks_per_bar(), 3 * 3840);
    }

    #[test]
    fn tempo_conversion_roundtrip() {
        let map = TempoMap::constant(120.0);
        // 120 BPM：一拍 0.5 秒，一小节 2 秒
        assert!((map.tick_to_sec(Tick(3840)) - 2.0).abs() < 1e-9);
        assert_eq!(map.sec_to_tick(2.0), Tick(3840));

        // 往返一圈不错位
        for bar in 0..500 {
            let t = Tick(bar * 3840);
            let back = map.sec_to_tick(map.tick_to_sec(t));
            assert_eq!(back, t, "bar {bar} 往返丢精度");
        }
    }

    #[test]
    fn tempo_change_prefix_is_correct() {
        let mut map = TempoMap::constant(120.0);
        // 前 4 小节 @120 = 8 秒
        assert!((map.tick_to_sec(Tick(4 * 3840)) - 8.0).abs() < 1e-9);

        // 第 4 小节的线上切到 60 BPM，之后一拍 1 秒
        map.insert(Tick(4 * 3840), 60.0);
        assert!((map.tick_to_sec(Tick(4 * 3840)) - 8.0).abs() < 1e-9);
        assert!((map.tick_to_sec(Tick(5 * 3840)) - 12.0).abs() < 1e-9);
        assert_eq!(map.sec_to_tick(12.0), Tick(5 * 3840));

        // 改动点之前不受影响
        assert!((map.tick_to_sec(Tick(2 * 3840)) - 4.0).abs() < 1e-9);
        assert_eq!(map.bpm_at(Tick(0)), 120.0);
        assert_eq!(map.bpm_at(Tick(4 * 3840)), 60.0);
    }

    /// 速度点：`points` 按时间列出；删掉中间的点后前缀秒数要重算；tick 0 删不掉。
    #[test]
    fn tempo_points_roundtrip_and_remove() {
        let mut map = TempoMap::constant(120.0);
        map.insert(Tick(4 * 3840), 60.0);
        assert_eq!(
            map.points().collect::<Vec<_>>(),
            vec![(Tick::ZERO, 120.0), (Tick(4 * 3840), 60.0)]
        );
        assert!(!map.remove(Tick::ZERO), "第一段是整首起始速度，不能删");
        assert!(map.remove(Tick(4 * 3840)));
        assert_eq!(map.points().collect::<Vec<_>>(), vec![(Tick::ZERO, 120.0)]);
        // 删掉之后回到 120：第 5 小节 4 秒整。
        assert!((map.tick_to_sec(Tick(4 * 3840)) - 8.0).abs() < 1e-9);
        assert!(!map.remove(Tick(4 * 3840)), "已经没有了");
    }

    #[test]
    fn meter_positioning() {
        let map = MeterMap::constant(TimeSignature::new(4, 4));
        assert_eq!(
            map.position(Tick::ZERO),
            MusicalPosition {
                bar: 0,
                beat: 0,
                tick: 0
            }
        );
        assert_eq!(
            map.position(Tick(960)),
            MusicalPosition {
                bar: 0,
                beat: 1,
                tick: 0
            }
        );
        assert_eq!(
            map.position(Tick(3840 + 1920 + 120)),
            MusicalPosition {
                bar: 1,
                beat: 2,
                tick: 120
            }
        );
    }

    /// 在 4/4 的第 5 小节线上插 3/4：前 4 小节不变，后面的小节号跟着连续。
    #[test]
    fn meter_insert_renumbers_following_bars() {
        let bar4 = 4 * 3840;
        let mut map = MeterMap::constant(TimeSignature::new(4, 4));
        map.insert(Tick(bar4), TimeSignature::new(3, 4));
        assert!(map.is_valid());
        assert_eq!(map.ts_at(Tick(bar4)), TimeSignature::new(3, 4));
        assert_eq!(map.position(Tick(bar4)).bar, 4, "第 5 小节换拍号");
        assert_eq!(map.ticks_per_bar_at(Tick(bar4)), 3 * 960);
        // 3/4 的第 2 小节从 bar4 + 3 拍开始。
        assert_eq!(map.bar_start(5), Some(Tick(bar4 + 3 * 960)));
        assert_eq!(map.position(Tick(bar4 + 3 * 960)).bar, 5);
        // 变化点之前完全不受影响。
        assert_eq!(map.position(Tick(bar4 - 1)).bar, 3);
        assert_eq!(map.ticks_per_bar_at(Tick::ZERO), 3840);
    }

    /// 后面已经有别的拍号段时，插入点会把它的小节号重排，但不动它的 tick。
    #[test]
    fn meter_insert_keeps_later_segments_in_place() {
        let bar4 = 4 * 3840;
        let mut map = MeterMap::constant(TimeSignature::new(4, 4));
        map.insert(Tick(bar4), TimeSignature::new(3, 4));
        let back_to_4 = bar4 + 2 * 3 * 960;
        map.insert(Tick(back_to_4), TimeSignature::new(4, 4));
        assert!(map.is_valid());
        // 3/4 从第 5 小节（0 起 4）开始，占两小节 → 回到 4/4 是第 7 小节（0 起 6）。
        assert_eq!(map.position(Tick(back_to_4)).bar, 6);
        assert_eq!(map.bar_start(6), Some(Tick(back_to_4)));
        assert_eq!(map.ts_at(Tick(back_to_4 + 1)), TimeSignature::new(4, 4));

        // 在 4/4 段里再插一个 6/8：它只影响自己之后的小节号。
        let six_eight_at = back_to_4 + 3840;
        map.insert(Tick(six_eight_at), TimeSignature::new(6, 8));
        assert_eq!(map.position(Tick(six_eight_at)).bar, 7);
        assert_eq!(map.ts_at(Tick(six_eight_at)), TimeSignature::new(6, 8));
        assert_eq!(
            map.bar_start(8),
            Some(Tick(six_eight_at + 6 * 480)),
            "6/8 的一小节是 6 个八分音符"
        );
    }

    /// 同一 tick 重复插入 = 覆盖；非法拍号直接忽略。
    #[test]
    fn meter_insert_overwrites_and_rejects_junk() {
        let mut map = MeterMap::constant(TimeSignature::new(4, 4));
        map.insert(Tick(3840), TimeSignature::new(3, 4));
        map.insert(Tick(3840), TimeSignature::new(5, 4));
        assert_eq!(map.ts_at(Tick(3840)), TimeSignature::new(5, 4));
        assert_eq!(map.position(Tick(3840)).bar, 1);
        let before = map.clone();
        map.insert(Tick(7680), TimeSignature::new(0, 4));
        assert_eq!(map, before, "非法拍号不该改动表");
    }

    /// 拍号点按时间列出；删除中间段只重排小节号，不移动后续段的 tick。
    #[test]
    fn meter_points_roundtrip_and_remove() {
        let mut map = MeterMap::constant(TimeSignature::new(4, 4));
        let three_four_at = Tick(4 * 3840);
        let six_eight_at = Tick(three_four_at.0 + 4 * 3 * 960);
        map.insert(three_four_at, TimeSignature::new(3, 4));
        map.insert(six_eight_at, TimeSignature::new(6, 8));
        assert_eq!(
            map.points().collect::<Vec<_>>(),
            vec![
                (Tick::ZERO, TimeSignature::new(4, 4)),
                (three_four_at, TimeSignature::new(3, 4)),
                (six_eight_at, TimeSignature::new(6, 8)),
            ]
        );
        assert_eq!(map.position(six_eight_at).bar, 8);
        assert!(!map.remove(Tick::ZERO), "首段是整首起始拍号，不能删");

        assert!(map.remove(three_four_at));
        assert_eq!(
            map.points().collect::<Vec<_>>(),
            vec![
                (Tick::ZERO, TimeSignature::new(4, 4)),
                (six_eight_at, TimeSignature::new(6, 8)),
            ]
        );
        assert_eq!(six_eight_at, Tick(7 * 3840));
        assert_eq!(map.position(six_eight_at).bar, 7);
        assert_eq!(map.ts_at(six_eight_at), TimeSignature::new(6, 8));
        assert!(!map.remove(three_four_at), "已经没有了");
        assert!(map.remove(six_eight_at));
        assert_eq!(
            map.points().collect::<Vec<_>>(),
            vec![(Tick::ZERO, TimeSignature::new(4, 4))]
        );
    }

    /// 反序列化校验不只看段起点：拍号和小节前缀也必须自洽。
    #[test]
    fn meter_validation_checks_bar_prefixes_and_signatures() {
        let mut valid = MeterMap::constant(TimeSignature::new(4, 4));
        valid.insert(Tick(4 * 3840), TimeSignature::new(6, 8));
        assert!(valid.is_valid());

        let mut wrong_first_bar = valid.clone();
        wrong_first_bar.segs[0].start_bar = 1;
        assert!(!wrong_first_bar.is_valid());

        let mut wrong_later_bar = valid.clone();
        wrong_later_bar.segs[1].start_bar += 1;
        assert!(!wrong_later_bar.is_valid());

        let mut invalid_ts = valid;
        invalid_ts.segs[1].ts = TimeSignature::new(0, 4);
        assert!(!invalid_ts.is_valid());
    }

    /// 即使前一段被改得比后段间隔还长，后段也必须从新的小节开始；
    /// 否则两段共用 start_bar，`bar_start(0)` 会反解到后面的段。
    #[test]
    fn meter_reflow_never_reuses_a_bar_number() {
        let change = Tick(4 * 3840);
        let back = change + Tick(6 * 480);
        let mut map = MeterMap::constant(TimeSignature::new(4, 4));
        map.insert(change, TimeSignature::new(6, 8));
        map.insert(back, TimeSignature::new(4, 4));

        map.insert(Tick::ZERO, TimeSignature::new(32, 1));

        assert!(map.is_valid());
        assert_eq!(map.bar_start(0), Some(Tick::ZERO));
        assert_eq!(map.position(Tick::ZERO).bar, 0);
        assert_eq!(map.position(change).bar, 1);
        assert_eq!(map.bar_start(1), Some(change));
        assert_eq!(map.position(back).bar, 2);
    }

    #[test]
    fn time_signature_parsing_accepts_real_meters() {
        assert_eq!(TimeSignature::parse("6/8"), Some(TimeSignature::new(6, 8)));
        assert_eq!(
            TimeSignature::parse(" 7 / 16 "),
            Some(TimeSignature::new(7, 16))
        );
        assert_eq!(TimeSignature::parse("3/1"), Some(TimeSignature::new(3, 1)));
        assert_eq!(TimeSignature::new(4, 4).to_string(), "4/4");
    }

    #[test]
    fn time_signature_parsing_rejects_junk() {
        // 分母 3 会让 ticks_per_beat 变成 1280 的整除不了的值 → 必须拒绝。
        for text in [
            "4/3", "0/4", "33/4", "4/64", "abc", "4/", "/4", "", "4 / / 4",
        ] {
            assert_eq!(TimeSignature::parse(text), None, "{text:?} 不该被接受");
        }
    }

    #[test]
    fn bpm_parsing_clamps_and_rejects_junk() {
        assert_eq!(parse_bpm("128"), Some(128.0));
        assert_eq!(parse_bpm(" 99.5 "), Some(99.5));
        // 手滑打少一位：夹到下限而不是拒绝。
        assert_eq!(parse_bpm("12"), Some(BPM_MIN));
        assert_eq!(parse_bpm("12000"), Some(BPM_MAX));
        assert_eq!(parse_bpm("nan"), None);
        assert_eq!(parse_bpm("inf"), None);
        assert_eq!(parse_bpm("fast"), None);
    }

    #[test]
    fn snap_to_grid() {
        let map = MeterMap::constant(TimeSignature::new(4, 4));
        let sixteenth = PPQ / 4; // 240
        assert_eq!(map.snap(Tick(250), sixteenth), Tick(240));
        assert_eq!(map.snap(Tick(370), sixteenth), Tick(480));
        // grid=0 是关闭吸附
        assert_eq!(map.snap(Tick(371), 0), Tick(371));
    }

    #[test]
    fn bar_start_roundtrips_with_position() {
        // 6/8：一拍 480、一小节 2880，和 4/4 不同，正好能验证换算没写死。
        let map = MeterMap::constant(TimeSignature::new(6, 8));
        assert_eq!(map.ticks_per_bar_at(Tick::ZERO), 2880);
        for bar in 0..8 {
            let start = map.bar_start(bar).unwrap();
            assert_eq!(map.bar_index_at(start), bar, "bar {bar} 起点反解不回去");
            assert_eq!(start, Tick(bar * 2880));
        }
        // 小节中间：还是同一小节，但位置换算要知道偏移。
        assert_eq!(map.bar_index_at(Tick(2880 + 500)), 1);
        assert_eq!(map.position(Tick(2880 + 500)).beat, 1);
    }

    /// 极端小节号不许 panic，也不许环绕出一个假 Tick。
    #[test]
    fn bar_start_rejects_overflowing_bars() {
        let map = MeterMap::constant(TimeSignature::new(4, 4));
        let per_bar = TimeSignature::new(4, 4).ticks_per_bar();
        let last = i64::MAX / per_bar;

        assert_eq!(map.bar_start(last), Some(Tick(last * per_bar)));
        assert_eq!(map.bar_start(last + 1), None, "越界必须明说，不能环绕");
        assert_eq!(map.bar_start(i64::MAX), None);
        assert_eq!(map.bar_start(i64::MIN), None);

        // 段表从第 0 小节起，负小节号是「段前」：能算就照算，算不了就是 None。
        assert_eq!(map.bar_start(-1), Some(Tick(-per_bar)));
    }
}
