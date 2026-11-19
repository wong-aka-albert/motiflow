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

/// 两个速度点之间的过渡形状。
///
/// - [`Curve::Step`]：保持本点速度，到下一点次突跳。这是历史行为，也是默认值，
///   所以老工程读进来、老行为，一个字节都不会变。
/// - [`Curve::Ramp`]：两点之间按 **BPM 线性** 过渡，也就是乐谱上的 `rit.` / `accel.`。
///
/// 为什么线性插在 BPM 上、不是插在「每拍秒数」上：`accel.` 的听感是速度线性变化，
/// 周期线性变化在两端更突兀，也不符合谱面上的直觉。代价是时长不能乘出来，
/// 得对 `60/(PPQ·bpm(τ))` 积分 —— 见 [`TempoMap::span_sec`]。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum Curve {
    /// 阶梯：保持，到下一个点突跳。
    #[default]
    Step,
    /// 渐变：到下一个点按 BPM 线性过渡。
    Ramp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
struct TempoSeg {
    start: Tick,
    /// 该段起点对应的绝对秒数（前缀和缓存，避免每次换算都从头累加）。
    start_sec: f64,
    bpm: f64,
    /// **到下一段**的过渡形状。最后一段没有下一段，用不到。
    ///
    /// `serde(default)` 是关键：老工程里没有这个字段，读进来必须是 `Step`，
    /// 否则旧文件一打开就被悄悄改成渐变。
    #[cfg_attr(feature = "serde", serde(default))]
    curve: Curve,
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
                curve: Curve::Step,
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
        self.segs[0].curve = Curve::Step;
    }

    /// 反序列化后检查表结构，避免空表/首段不在 0 导致下标 panic。
    ///
    /// `bpm` 必须**有限且为正**：只查 `> 0.0` 会放过 `NaN`（`NaN > 0.0` 为假，
    /// 但 `NaN <= 0.0` 也为假，两种写法只有一种是错的），手改坏一个 NaN 进来，
    /// 后面所有 tick→秒换算都会变成 NaN，而 `clamp` 不会报错。
    pub fn is_valid(&self) -> bool {
        self.segs.first().is_some_and(|seg| seg.start == Tick::ZERO)
            && self
                .segs
                .iter()
                .all(|seg| seg.bpm.is_finite() && seg.bpm > 0.0)
            && self
                .segs
                .windows(2)
                .all(|pair| pair[1].start > pair[0].start)
    }

    /// 就地改第 `index` 个速度点的位置和值（拖动用）。
    ///
    /// 拖动每帧调它，**不重建整表**：`AGENTS.md` 禁止拖动时每帧克隆整份工程，
    /// 速度表是它的子集，同一个道理。位置必须落在左右邻居之间，否则拒绝。
    pub fn set_point(&mut self, index: usize, start: Tick, bpm: f64) -> bool {
        if index >= self.segs.len() || !bpm.is_finite() || bpm <= 0.0 {
            return false;
        }
        // 第一个点永远钉在 tick 0；其余点必须严格夹在邻居中间，顺序不能破。
        if index == 0 {
            if start != Tick::ZERO {
                return false;
            }
        } else if start <= self.segs[index - 1].start {
            return false;
        }
        if index + 1 < self.segs.len() && start >= self.segs[index + 1].start {
            return false;
        }
        self.segs[index].start = start;
        self.segs[index].bpm = bpm;
        // 本段的位置/速度变了，它和它后面所有段的前缀秒数都要重算。
        self.reflow_from(index.max(1));
        true
    }

    fn seg_index_at(&self, t: Tick) -> usize {
        self.seg_index_at_f(t.0 as f64)
    }

    /// 播放头是 f64，不能先 round 到整 tick 再查段——渐变段里 round 会丢采样级精度。
    fn seg_index_at_f(&self, t: f64) -> usize {
        // 最后一个 start <= t 的段
        self.segs
            .partition_point(|s| (s.start.0 as f64) <= t)
            .saturating_sub(1)
    }

    /// 第 `i` 段的 BPM 斜率（BPM / tick）。阶梯段或最后一段是 0。
    fn slope_at(&self, i: usize) -> f64 {
        let seg = &self.segs[i];
        if seg.curve != Curve::Ramp {
            return 0.0;
        }
        let Some(next) = self.segs.get(i + 1) else {
            return 0.0;
        };
        let span = (next.start.0 - seg.start.0) as f64;
        if span <= 0.0 {
            0.0
        } else {
            (next.bpm - seg.bpm) / span
        }
    }

    /// 段内积分：从段首往前走 `dtau` tick 需要多少秒。
    ///
    /// BPM 线性时 `∫ 60/(PPQ·b(τ)) dτ = (60/(PPQ·k))·ln(1 + k·dtau/b0)`，
    /// 一个 `ln_1p` 就够；`k→0` 退化成乘法。用 `ln_1p`/`exp_m1` 是为了
    /// 斜率极小的段（几乎渐变）也不丢精度。
    fn span_sec(b0: f64, k: f64, dtau: f64) -> f64 {
        if dtau <= 0.0 {
            return 0.0;
        }
        let ppq = PPQ as f64;
        if k.abs() < 1e-12 {
            dtau * 60.0 / (ppq * b0)
        } else {
            (60.0 / (ppq * k)) * (k * dtau / b0).ln_1p()
        }
    }

    /// [`Self::span_sec`] 的反函数：走 `dt` 秒能走多少 tick。
    fn span_ticks(b0: f64, k: f64, dt: f64) -> f64 {
        if dt <= 0.0 {
            return 0.0;
        }
        let ppq = PPQ as f64;
        if k.abs() < 1e-12 {
            dt * ppq * b0 / 60.0
        } else {
            b0 * ((dt * ppq * k / 60.0).exp_m1()) / k
        }
    }

    /// 当前位置的瞬时速度。渐变段里是连续值，不是段首那个数。
    pub fn bpm_at(&self, t: Tick) -> f64 {
        let i = self.seg_index_at(t);
        let k = self.slope_at(i);
        if k == 0.0 {
            return self.segs[i].bpm;
        }
        let dtau = (t.0 - self.segs[i].start.0) as f64;
        (self.segs[i].bpm + k * dtau).max(1e-3)
    }

    /// 每个 tick 占多少秒。音频回调用它把 tick 长度换算成样本数。
    ///
    /// 渐变段里这是**瞬时**值；要跨段时间必须用 [`Self::tick_to_sec`] 积分，
    /// 不能拿它乘 tick 数——那会把渐慢段的时长算短。
    pub fn secs_per_tick_at(&self, t: Tick) -> f64 {
        60.0 / self.bpm_at(t) / PPQ as f64
    }

    pub fn tick_to_sec(&self, t: Tick) -> f64 {
        self.tick_to_sec_f(t.0 as f64)
    }

    /// f64 版本：音频线程的播放头是 f64，渐变段里必须先按真实位置积分再取值。
    pub fn tick_to_sec_f(&self, t: f64) -> f64 {
        if t <= 0.0 {
            return 0.0;
        }
        let i = self.seg_index_at_f(t);
        let seg = &self.segs[i];
        let dtau = (t - seg.start.0 as f64).max(0.0);
        seg.start_sec + Self::span_sec(seg.bpm, self.slope_at(i), dtau)
    }

    pub fn sec_to_tick(&self, sec: f64) -> Tick {
        Tick(self.sec_to_tick_f(sec).round() as i64)
    }

    /// [`Self::sec_to_tick`] 的 f64 版本：导出时长、播放头回推都要它。
    pub fn sec_to_tick_f(&self, sec: f64) -> f64 {
        if sec <= 0.0 {
            return 0.0;
        }
        let i = self
            .segs
            .partition_point(|s| s.start_sec <= sec)
            .saturating_sub(1);
        let seg = &self.segs[i];
        let dt = (sec - seg.start_sec).max(0.0);
        seg.start.0 as f64 + Self::span_ticks(seg.bpm, self.slope_at(i), dt)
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
                // 切开一段时新点继承原来的形状：把一个 ramp 从中间插一个点，
                // 两半仍然是 ramp（BPM 也在原来的直线上），听感不变。
                let curve = self.segs[i - 1].curve;
                self.segs.insert(
                    i,
                    TempoSeg {
                        start: at,
                        start_sec: sec,
                        bpm,
                        curve,
                    },
                );
            }
        }
        self.reflow_from(1);
    }

    /// 改「`at` 这个点到下一个点」的过渡形状。
    ///
    /// 返回 `false` 表示这个 tick 上没有速度点，或者它是最后一个点
    /// （后面没有段，形状没有意义）。
    pub fn set_curve(&mut self, at: Tick, curve: Curve) -> bool {
        let Some(i) = self.segs.iter().position(|s| s.start == at) else {
            return false;
        };
        if i + 1 >= self.segs.len() {
            return false;
        }
        if self.segs[i].curve == curve {
            return true;
        }
        self.segs[i].curve = curve;
        // 形状变了，后面所有段的绝对秒数都要重算。
        self.reflow_from(i + 1);
        true
    }

    /// 这个速度点到下一个点的形状。没有点或是最后一个点返回 `None`。
    pub fn curve_at(&self, at: Tick) -> Option<Curve> {
        let i = self.segs.iter().position(|s| s.start == at)?;
        (i + 1 < self.segs.len()).then_some(self.segs[i].curve)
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

    /// 整表替换速度点（拖动时每帧重写用）。
    ///
    /// 校验：非空、第一点必须在 tick 0、tick 严格递增、bpm 为正。不合法整表不动，
    /// 返回 `false`——拖动中宁可这一帧不生效，也不能把表写坏。
    pub fn set_points(&mut self, points: &[(Tick, f64, Curve)]) -> bool {
        let Some(&(first, first_bpm, _)) = points.first() else {
            return false;
        };
        if first != Tick::ZERO || !first_bpm.is_finite() || first_bpm <= 0.0 {
            return false;
        }
        if points
            .windows(2)
            .any(|pair| pair[1].0 <= pair[0].0 || !pair[1].1.is_finite() || pair[1].1 <= 0.0)
        {
            return false;
        }
        self.segs = points
            .iter()
            .map(|(start, bpm, curve)| TempoSeg {
                start: *start,
                start_sec: 0.0,
                bpm: *bpm,
                curve: *curve,
            })
            .collect();
        self.reflow_from(1);
        true
    }

    /// 所有速度点（含 tick 0），按时间顺序。卷帘/标尺画标记、设置面板列表都用它。
    pub fn points(&self) -> impl Iterator<Item = (Tick, f64)> + '_ {
        self.segs.iter().map(|seg| (seg.start, seg.bpm))
    }

    /// 带过渡形状的速度点。标尺画斜线、MIDI 导出离散化都用它。
    ///
    /// 最后一个点的形状固定给 `Step`：它后面没有段，形状没有意义，
    /// 给个确定值好让调用方少写一层 `Option`。
    pub fn points_with_curve(&self) -> impl Iterator<Item = (Tick, f64, Curve)> + '_ {
        let len = self.segs.len();
        self.segs.iter().enumerate().map(move |(i, seg)| {
            let curve = if i + 1 < len { seg.curve } else { Curve::Step };
            (seg.start, seg.bpm, curve)
        })
    }

    /// 从第 `from` 段开始，逐段重算 `start_sec` 前缀和。
    ///
    /// 每段用上一段的**积分**，不能用 `拍数 × 60/bpm`：渐变段的时长不等于
    /// 两端点平均，乘法会把 `rit.` 算短。
    fn reflow_from(&mut self, from: usize) {
        // 从 1 起算：第 0 段是整首的起点，没有「上一段」可以接。
        debug_assert!(from >= 1, "reflow 不能从第 0 段开始");
        let from = from.max(1);
        for i in from..self.segs.len() {
            let prev = self.segs[i - 1];
            let span = (self.segs[i].start.0 - prev.start.0) as f64;
            let k = if prev.curve == Curve::Ramp {
                if span > 0.0 {
                    (self.segs[i].bpm - prev.bpm) / span
                } else {
                    0.0
                }
            } else {
                0.0
            };
            self.segs[i].start_sec = prev.start_sec + Self::span_sec(prev.bpm, k, span);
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

    // ------------------------------------------------------------ tempo ramp

    /// 渐变段：时长按积分算，不是两端点平均；BPM 在段内连续。
    ///
    /// 120 → 60 跨一小节，闭式解是 `(60/(PPQ·k))·ln(b1/b0)`，k = -60/3840。
    #[test]
    fn tempo_ramp_integrates_its_duration() {
        let mut map = TempoMap::constant(120.0);
        map.insert(Tick(3840), 60.0);
        assert_eq!(map.curve_at(Tick::ZERO), Some(Curve::Step), "默认是阶梯");
        assert!(map.set_curve(Tick::ZERO, Curve::Ramp));
        assert_eq!(map.curve_at(Tick::ZERO), Some(Curve::Ramp));

        let k = (60.0 - 120.0) / 3840.0;
        let want = (60.0 / (960.0 * k)) * (60.0f64 / 120.0).ln();
        let got = map.tick_to_sec(Tick(3840));
        assert!((got - want).abs() < 1e-9, "积分 {got}，闭式解 {want}");
        // 两头夹住：比 120 常速（2 秒）慢，比 60 常速（4 秒）快。
        assert!(got > 2.0 && got < 4.0, "渐变时长 {got} 不在合理区间");

        // 段内 BPM 是线性插值，不是段首那个数。
        assert!((map.bpm_at(Tick(1920)) - 90.0).abs() < 1e-9);

        // 段内往返换算不丢精度（允许 1 tick 的取整误差）。
        for t in [1, 137, 960, 1920, 3000, 3839] {
            let back = map.sec_to_tick(map.tick_to_sec(Tick(t)));
            assert!((back.0 - t).abs() <= 1, "tick {t} 往返回来是 {back:?}");
        }
    }

    /// 在 ramp 中间插一个「正好在直线上」的点，总时长不能变。
    ///
    /// 这条守住的是 [`TempoMap::insert`] 的形状继承：两半都还是 ramp，
    /// 而且 BPM 落在原直线上，所以积分结果完全一致。
    #[test]
    fn inserting_inside_a_ramp_keeps_the_shape() {
        let mut map = TempoMap::constant(120.0);
        map.insert(Tick(3840), 60.0);
        map.set_curve(Tick::ZERO, Curve::Ramp);
        let before = map.tick_to_sec(Tick(3840));

        map.insert(Tick(1920), 90.0); // 中点，也是线性插值该有的值
        assert_eq!(
            map.curve_at(Tick::ZERO),
            Some(Curve::Ramp),
            "前半段不该变阶梯"
        );
        assert_eq!(
            map.curve_at(Tick(1920)),
            Some(Curve::Ramp),
            "后半段也要继承"
        );
        assert!(
            (map.tick_to_sec(Tick(3840)) - before).abs() < 1e-9,
            "插点改变了总时长：{} → {}",
            before,
            map.tick_to_sec(Tick(3840))
        );
        assert!((map.bpm_at(Tick(960)) - 105.0).abs() < 1e-9);
    }

    /// 阶梯段被 set_curve 改回渐变、以及「最后一个点没有形状」的边界。
    #[test]
    fn curve_edge_cases() {
        let mut map = TempoMap::constant(120.0);
        map.insert(Tick(3840), 60.0);

        // 最后一个点后面没有段，形状没有意义，改不动。
        assert_eq!(map.curve_at(Tick(3840)), None);
        assert!(!map.set_curve(Tick(3840), Curve::Ramp));
        // 没有速度点的 tick 也改不动。
        assert!(!map.set_curve(Tick(999), Curve::Ramp));

        // 改成 ramp 之后，前面所有段的前缀秒数都要往前推：
        // 整首变长，但 tick 0 不变。
        let stepped = map.tick_to_sec(Tick(3840));
        map.set_curve(Tick::ZERO, Curve::Ramp);
        let ramp = map.tick_to_sec(Tick(3840));
        assert!(ramp > stepped, "渐慢比阶梯晚到：{stepped} → {ramp}");

        // 渐变段后面的阶梯段，起点秒数跟着重算。
        map.insert(Tick(2 * 3840), 60.0);
        assert!((map.tick_to_sec(Tick(2 * 3840)) - (ramp + 4.0)).abs() < 1e-9);
        assert!((map.bpm_at(Tick(2 * 3840 + 1920)) - 60.0).abs() < 1e-9);
    }

    /// 拖动用的就地改点：只动一个段，越界和破顺序都拒绝。
    #[test]
    fn set_point_moves_one_point_and_rejects_bad_ones() {
        let mut map = TempoMap::constant(120.0);
        map.insert(Tick(1920), 90.0);
        map.insert(Tick(3840), 60.0);

        // 中间的点可以左右挪，也可以改值。
        assert!(map.set_point(1, Tick(2400), 84.0));
        assert_eq!(map.points().collect::<Vec<_>>()[1], (Tick(2400), 84.0));
        assert!((map.bpm_at(Tick(2400)) - 84.0).abs() < 1e-9);

        // 不能越过邻居，也不能改到 tick 0 上。
        assert!(!map.set_point(1, Tick(3840), 84.0), "越过右邻居必须拒绝");
        assert!(!map.set_point(1, Tick(0), 84.0), "越过左邻居必须拒绝");
        assert!(!map.set_point(0, Tick(960), 100.0), "首点只能钉在 tick 0");
        assert!(!map.set_point(9, Tick(960), 100.0), "越界下标必须拒绝");
        assert!(!map.set_point(1, Tick(2400), f64::NAN), "NaN 必须拒绝");
        // 拒绝之后表还是原样。
        assert_eq!(map.points().collect::<Vec<_>>()[1], (Tick(2400), 84.0));
    }

    /// 手改坏的工程（NaN / 负数速度）必须被判非法，而不是让换算全线变 NaN。
    #[test]
    fn is_valid_rejects_non_finite_tempo() {
        let mut map = TempoMap::constant(120.0);
        assert!(map.is_valid());
        map.insert(Tick(1920), f64::NAN.max(1.0)); // 先塞一个合法值占位
        assert!(map.is_valid());
        // 直接构造一份坏的：借 set_points 的校验过不去，就手改内部字段。
        let mut bad = TempoMap::constant(120.0);
        bad.segs[0].bpm = f64::NAN;
        assert!(!bad.is_valid(), "NaN 速度必须判非法");
        let mut zero = TempoMap::constant(120.0);
        zero.segs[0].bpm = 0.0;
        assert!(!zero.is_valid(), "0 速度必须判非法");
    }

    /// 删掉 ramp 的终点后，剩下的段按上一段的形状接到新终点上。
    #[test]
    fn removing_a_point_keeps_the_remaining_shape() {
        let mut map = TempoMap::constant(120.0);
        map.insert(Tick(1920), 100.0);
        map.insert(Tick(3840), 60.0);
        map.set_curve(Tick::ZERO, Curve::Ramp);
        map.set_curve(Tick(1920), Curve::Ramp);

        assert!(map.remove(Tick(1920)));
        assert_eq!(map.curve_at(Tick::ZERO), Some(Curve::Ramp));
        // 现在是一段 0..3840 的 ramp：120 → 60
        assert!((map.bpm_at(Tick(1920)) - 90.0).abs() < 1e-9);
    }
}
