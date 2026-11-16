//! 片段内的演奏表情数据：普通 CC 与 14-bit Pitch Bend。
//!
//! 这一层只规定语义，不碰 IO/音频：
//!
//! - 每个事件都是**通道上的时间事件**，不是某个音符的属性；移动/复制单个音符
//!   不携带它，移动/复制整个片段才携带（`docs/EXPRESSION_PLAN.md` 4.1）。
//! - CC 保存原始 7-bit 值；Pitch Bend 保存完整 14-bit（-8192..=8191），不降精度。
//! - 同一 tick 的事件保持插入顺序：`sort_by_at` 使用稳定排序，不按值重排。
//! - 首版只开放 CC64 / CC1 / CC11 / Pitch Bend；其它控制器可以存进工程，
//!   但默认值不猜（见 [`ExpressionTarget::default_value`]），调度也不会替用户伪造。
//!
//! 时间坐标全部相对片段起点。

use crate::time::Tick;

/// Sustain 踏板。
pub const CC_SUSTAIN: u8 = 64;
/// Modulation。
pub const CC_MODULATION: u8 = 1;
/// Expression。
pub const CC_EXPRESSION: u8 = 11;

/// Pitch Bend 的最小值与最大值（MIDI 14-bit，中心 0）。
pub const PITCH_BEND_MIN: i16 = -8192;
pub const PITCH_BEND_MAX: i16 = 8191;

/// 首版开放的表情车道。顺序固定：延音 → 调制 → 表情 → 弯音。
///
/// 力度不是 [`PerformanceEvent`]：它属于 `Note`，随单个音符移动。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExpressionTarget {
    Sustain,
    Modulation,
    Expression,
    PitchBend,
}

impl ExpressionTarget {
    pub const ALL: [Self; 4] = [
        Self::Sustain,
        Self::Modulation,
        Self::Expression,
        Self::PitchBend,
    ];

    /// 控制器编号；弯音没有 CC 编号。
    pub fn controller(self) -> Option<u8> {
        match self {
            Self::Sustain => Some(CC_SUSTAIN),
            Self::Modulation => Some(CC_MODULATION),
            Self::Expression => Some(CC_EXPRESSION),
            Self::PitchBend => None,
        }
    }

    /// 中性/默认值。**不认识的控制器没有默认值**，不要拿 0 去猜。
    pub fn default_value(self) -> i16 {
        match self {
            Self::Sustain | Self::Modulation => 0,
            Self::Expression => 127,
            Self::PitchBend => 0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sustain => "延音",
            Self::Modulation => "调制",
            Self::Expression => "表情",
            Self::PitchBend => "弯音",
        }
    }

    /// 事件是不是属于这条车道。
    pub fn matches(self, kind: &PerformanceKind) -> bool {
        match (self, kind) {
            (Self::PitchBend, PerformanceKind::PitchBend { .. }) => true,
            (
                Self::Sustain | Self::Modulation | Self::Expression,
                PerformanceKind::ControlChange { controller, .. },
            ) => self.controller() == Some(*controller),
            _ => false,
        }
    }

    /// 事件在这条车道上的数值；不属于这条车道返回 `None`。
    pub fn value_of(self, kind: &PerformanceKind) -> Option<i16> {
        if !self.matches(kind) {
            return None;
        }
        match kind {
            PerformanceKind::ControlChange { value, .. } => Some(i16::from(*value)),
            PerformanceKind::PitchBend { value } => Some(*value),
        }
    }

    /// 造一个该车道的事件；数值越界返回 `None`。
    pub fn event(self, at: Tick, value: i16) -> Option<PerformanceEvent> {
        let kind = match self {
            Self::PitchBend => PerformanceKind::pitch_bend(value)?,
            _ => PerformanceKind::control_change(self.controller()?, u8::try_from(value).ok()?)?,
        };
        Some(PerformanceEvent { at, kind })
    }
}

/// 事件类型：CC 或 Pitch Bend。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PerformanceKind {
    ControlChange { controller: u8, value: u8 },
    PitchBend { value: i16 },
}

impl PerformanceKind {
    /// 合法控制器/值才构造。非法数据在解析时被 [`validate`] 拒绝，运行期不猜。
    pub fn control_change(controller: u8, value: u8) -> Option<Self> {
        (controller <= 127 && value <= 127).then_some(Self::ControlChange { controller, value })
    }

    pub fn pitch_bend(value: i16) -> Option<Self> {
        (PITCH_BEND_MIN..=PITCH_BEND_MAX)
            .contains(&value)
            .then_some(Self::PitchBend { value })
    }

    /// 调度排序用的类别。**同一 tick 的顺序**：
    /// Note Off → CC/弯音 → Note On。
    ///
    /// 这样重复音仍然先关后开；踏板抬起/踩下都发生在同 tick 的 Note On 之前，
    /// 一个音从第一个采样起就处在确定的踏板状态里。
    pub fn control_rank(self) -> u8 {
        match self {
            Self::ControlChange { .. } => 1,
            Self::PitchBend { .. } => 2,
        }
    }
}

/// 片段内的一条演奏事件。`at` 相对片段起点。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PerformanceEvent {
    pub at: Tick,
    pub kind: PerformanceKind,
}

impl PerformanceEvent {
    /// 合法才构造：负 tick 不合法，CC/弯音值域见 [`PerformanceKind`]。
    pub fn new(at: Tick, kind: PerformanceKind) -> Option<Self> {
        (at.0 >= 0).then_some(Self { at, kind })
    }
}

/// 校验一组事件：负 tick、越界数值都返回可读错误，不静默夹取。
///
/// **不要求已排序**：手改工程文件的人可能乱序写；调度和 UI 读取时用
/// [`sort_by_at`] 统一，不在加载阶段改数据。
pub fn validate(events: &[PerformanceEvent]) -> Result<(), String> {
    for (index, event) in events.iter().enumerate() {
        if event.at.0 < 0 {
            return Err(format!("第 {index} 条演奏事件的 tick 不能为负"));
        }
        match event.kind {
            PerformanceKind::ControlChange { controller, value } => {
                if controller > 127 || value > 127 {
                    return Err(format!("第 {index} 条 CC 事件越界"));
                }
            }
            PerformanceKind::PitchBend { value } => {
                if !(PITCH_BEND_MIN..=PITCH_BEND_MAX).contains(&value) {
                    return Err(format!("第 {index} 条弯音事件越界（{value}）"));
                }
            }
        }
    }
    Ok(())
}

/// 按 tick 稳定排序。同一 tick 的事件保持原插入顺序。
pub fn sort_by_at(events: &mut [PerformanceEvent]) {
    events.sort_by_key(|event| event.at.0);
}

/// 某条车道在 `at` 处的值：`at` 及之前最近一条该车道事件；没有就用默认值。
///
/// 用于 seek/chase 与车道头读数。输入不要求排序；同 tick 时**后者覆盖前者**
/// （与调度里“同 tick 保序、最后一条生效”一致）。
pub fn value_at(events: &[PerformanceEvent], target: ExpressionTarget, at: Tick) -> i16 {
    let mut best: Option<(Tick, i16)> = None;
    for event in events {
        if !target.matches(&event.kind) || event.at > at {
            continue;
        }
        let value = target.value_of(&event.kind).unwrap_or_default();
        // 同 tick 取后出现的那条：`>=` 让后面的覆盖前面的。
        if best.is_none_or(|(best_at, _)| event.at >= best_at) {
            best = Some((event.at, value));
        }
    }
    best.map_or(target.default_value(), |(_, value)| value)
}

/// 某条车道在 `at` 处的**折线值**：连续车道按相邻断点线性插值。
///
/// 这是 [`value_at`] 的连续版本，两者用途不同，**不要互相替换**：
///
/// - [`value_at`] 是车道头读数 / seek-chase 用的**阶梯**值（`at` 及之前最近一条
///   事件的原始值），UI 读一个断点就该读到断点自己的数；
/// - 本函数算的是「这一刻实际响着的数」：调制/表情/弯音在断点之间是折线，
///   调度（`schedule::flatten_track`）就是按折线补点的。拆分片段必须用它，
///   否则切点会被算成阶梯值，跨切点的斜坡被剪断。
///
/// 与调度补点完全同一个模型：
///
/// - 时间相对片段起点（`Tick::ZERO` 就是片段左边界）；
/// - 车道在起点没有断点时，起点按[默认值](ExpressionTarget::default_value)参与折线；
/// - 同一 tick 后点覆盖前点（同 [`value_at`] 的 last-wins）；
/// - 最后一个断点之后保持它的值。
///
/// 延音是开关，这里仍然返回阶梯值（与 [`value_at`] 相同）。
pub fn ramp_value_at(events: &[PerformanceEvent], target: ExpressionTarget, at: Tick) -> i16 {
    if target == ExpressionTarget::Sustain {
        return value_at(events, target, at);
    }
    let mut points: Vec<(Tick, i16)> = events
        .iter()
        .filter(|event| event.at.0 >= 0 && target.matches(&event.kind))
        .filter_map(|event| target.value_of(&event.kind).map(|value| (event.at, value)))
        .collect();
    points.sort_by_key(|(at, _)| at.0);
    // 同一 tick 只留最后一条：否则折线会从同 tick 的第一条开始画。
    let mut lane: Vec<(Tick, i16)> = Vec::with_capacity(points.len());
    for point in points {
        match lane.last_mut() {
            Some(last) if last.0 == point.0 => *last = point,
            _ => lane.push(point),
        }
    }
    if lane.first().is_some_and(|(at, _)| *at > Tick::ZERO) {
        lane.insert(0, (Tick::ZERO, target.default_value()));
    }
    let Some(&(start_at, start_value)) = lane.first() else {
        return target.default_value();
    };
    if at <= start_at {
        return start_value;
    }
    let index = lane
        .partition_point(|(tick, _)| *tick <= at)
        .saturating_sub(1);
    let (a_tick, a_value) = lane[index];
    let Some(&(b_tick, b_value)) = lane.get(index + 1) else {
        return a_value;
    };
    if b_tick <= a_tick {
        return a_value;
    }
    let fraction = (at.0 - a_tick.0) as f64 / (b_tick.0 - a_tick.0) as f64;
    // 两个端点都合法时，凸组合必然落在它们之间，不需要再夹一次。
    (f64::from(a_value) + f64::from(b_value - a_value) * fraction).round() as i16
}

/// 把一条车道的事件替换成 `replacement`（调用方负责只传该车道的事件）。
///
/// 批量编辑（画笔、拖整组、删除）统一走这里：先摘掉旧车道，再整体放回，
/// 然后稳定排序。这样不会出现“按索引删了一半、下标全错”的中间状态。
pub fn replace_lane(
    events: &mut Vec<PerformanceEvent>,
    target: ExpressionTarget,
    replacement: Vec<PerformanceEvent>,
) {
    events.retain(|event| !target.matches(&event.kind));
    events.extend(replacement);
    sort_by_at(events);
}

/// 拆分片段时的演奏事件分配，并处理切点状态。
///
/// - `at < cut` 留左；`at >= cut` 进右并重算相对位置；
/// - **连续车道**（调制/表情/弯音）在切点上的实际值是折线值
///   （[`ramp_value_at`]），不是阶梯值：
///   - 左段末尾（`at == cut`，也就是左段自己的 `clip_end`）补一个切点值断点，
///     让左段沿原斜坡走到切点。这个点落在播放边界上，调度**不会**把它当用户
///     事件发声（`schedule::flatten_track` 过滤 `clip_end`），只把它当斜坡终点；
///   - 右段 tick 0 补同一个值，右段单独播放时从切点值继续走；
/// - **延音**是开关，按阶梯语义：左段不需要额外断点，右段只在“切点前还踩着”
///   这类非默认状态时补 tick 0 状态点；
/// - 右段 tick 0 已经有该车道用户事件时不重复写（用户事件就是状态）；
/// - 边界点排在右段其它 tick 0 事件之前（先立状态，再应用切点上的变化），
///   左右两半单独播放时状态都确定；同 tick 的其余相对顺序保持稳定。
pub fn split_at(
    events: &[PerformanceEvent],
    cut: Tick,
) -> (Vec<PerformanceEvent>, Vec<PerformanceEvent>) {
    let cut = cut.max(Tick::ZERO);
    let mut left = Vec::new();
    let mut right = Vec::new();
    for event in events {
        if event.at < cut {
            left.push(*event);
        } else {
            right.push(PerformanceEvent {
                at: event.at - cut,
                ..*event
            });
        }
    }
    sort_by_at(&mut left);
    sort_by_at(&mut right);

    let mut left_boundary = Vec::new();
    let mut right_boundary = Vec::new();
    for target in ExpressionTarget::ALL {
        let ramp = ramp_value_at(events, target, cut);
        // 左段自己的状态：只看 `< cut` 的事件，和右段完全无关。
        let held = value_at(&left, target, cut);
        let continuous = target != ExpressionTarget::Sustain;
        // 连续车道：左段收尾的值要沿原斜坡走过去，否则斜坡被剪在阶梯值上。
        // （阶梯值等于折线值时说明这一段是平的，补了也是重复点。）
        if continuous
            && ramp != held
            && cut > Tick::ZERO
            && let Some(event) = target.event(cut, ramp)
        {
            left_boundary.push(event);
        }
        // 右段的起始状态：切点上的值不是默认值才需要显式立一个点——默认值
        // 调度本来就会在片段起点补上。延音用阶梯值（切点前是否还踩着）。
        let start = if continuous { ramp } else { held };
        if start == target.default_value() {
            continue;
        }
        let already = right
            .iter()
            .any(|event| event.at == Tick::ZERO && target.matches(&event.kind));
        if already {
            continue;
        }
        if let Some(event) = target.event(Tick::ZERO, start) {
            right_boundary.push(event);
        }
    }
    if !left_boundary.is_empty() {
        left.extend(left_boundary);
        sort_by_at(&mut left);
    }
    if !right_boundary.is_empty() {
        // 边界事件在 tick 0 排最前：它们代表“切点之前的状态”，
        // 切点上的用户事件必须在它之后生效。
        right_boundary.extend(right);
        right = right_boundary;
        sort_by_at(&mut right);
    }
    (left, right)
}

// ---------------------------------------------------------------- Track 自动化

/// 混音自动化目标。Clip 内的 CC 与它**不是一层**：这里的时间是工程绝对 tick。
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AutomationTarget {
    Volume,
    Pan,
}

impl AutomationTarget {
    pub const ALL: [Self; 2] = [Self::Volume, Self::Pan];

    pub fn label(self) -> &'static str {
        match self {
            Self::Volume => "音量",
            Self::Pan => "声像",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Volume => 0,
            Self::Pan => 1,
        }
    }
}

/// 首版只做离散与线性；切线/贝塞尔不引入。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AutomationShape {
    Step,
    #[default]
    Linear,
}

/// 自动化断点。`at` 是工程绝对 tick。
#[derive(Copy, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AutomationPoint {
    pub at: Tick,
    pub value: f32,
    #[cfg_attr(feature = "serde", serde(default))]
    pub shape: AutomationShape,
}

/// 一条轨道自动化车道。
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TrackAutomationLane {
    pub target: AutomationTarget,
    #[cfg_attr(feature = "serde", serde(default))]
    pub points: Vec<AutomationPoint>,
}

impl TrackAutomationLane {
    pub fn new(target: AutomationTarget) -> Self {
        Self {
            target,
            points: Vec::new(),
        }
    }

    pub fn sort(&mut self) {
        self.points.sort_by_key(|point| point.at.0);
    }

    /// 值域：音量 0..=1，声像 -1..=1。
    pub fn clamp_value(target: AutomationTarget, value: f32) -> f32 {
        if !value.is_finite() {
            return 0.0;
        }
        match target {
            AutomationTarget::Volume => value.clamp(0.0, 1.0),
            AutomationTarget::Pan => value.clamp(-1.0, 1.0),
        }
    }

    /// 求值：第一个点之前保持第一个点的值；点与点之间按起点的 `shape` 求值。
    ///
    /// **同一 tick 上的重复点一律 last-wins**（包括首点：`tick == 首点时间`
    /// 返回的是该 tick 上最后一条，不再是第一条）。这样求值语义就只有一个：
    /// 某个 tick 的值 = 该 tick 及之前最后一条点的值。
    ///
    /// 返回 `None` 表示这条车道没有点，调用方应回落到推子/声像的当前值。
    pub fn value_at(&self, tick: Tick) -> Option<f32> {
        let first = self.points.first()?;
        if tick < first.at {
            // 首点之前保持首点的值；首点上有重复点时同样取最后一条。
            let first_at = first.at;
            let index = self
                .points
                .partition_point(|point| point.at <= first_at)
                .saturating_sub(1);
            return Some(self.points[index].value);
        }
        let index = self
            .points
            .partition_point(|point| point.at <= tick)
            .saturating_sub(1);
        let current = &self.points[index];
        let Some(next) = self.points.get(index + 1) else {
            return Some(current.value);
        };
        if next.at <= current.at {
            return Some(current.value);
        }
        match current.shape {
            AutomationShape::Step => Some(current.value),
            AutomationShape::Linear => {
                let span = (next.at - current.at).0 as f32;
                let t = ((tick - current.at).0 as f32 / span).clamp(0.0, 1.0);
                Some(current.value + (next.value - current.value) * t)
            }
        }
    }
}

/// 一条轨道的自动化求值结果。
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct AutomationState {
    pub volume: Option<f32>,
    pub pan: Option<f32>,
}

/// 校验自动化数据：负 tick、非有限值、越界值都报错。
///
/// **允许同一 tick 上有重复点**（不报错）：求值层统一 last-wins
/// （见 [`TrackAutomationLane::value_at`]），和演奏事件、调度里的同 tick 语义一致。
pub fn validate_automation(lanes: &[TrackAutomationLane]) -> Result<(), String> {
    for lane in lanes {
        if !lane.points.windows(2).all(|w| w[0].at <= w[1].at) {
            return Err(format!("{}自动化点未按时间排序", lane.target.label()));
        }
        for point in &lane.points {
            if point.at.0 < 0 {
                return Err(format!("{}自动化点 tick 不能为负", lane.target.label()));
            }
            if !point.value.is_finite() {
                return Err(format!("{}自动化值不是有限数", lane.target.label()));
            }
            let clamped = TrackAutomationLane::clamp_value(lane.target, point.value);
            if (clamped - point.value).abs() > f32::EPSILON {
                return Err(format!(
                    "{}自动化值越界（{}）",
                    lane.target.label(),
                    point.value
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::PPQ;

    fn cc(at: i64, controller: u8, value: u8) -> PerformanceEvent {
        PerformanceEvent::new(
            Tick(at),
            PerformanceKind::control_change(controller, value).unwrap(),
        )
        .unwrap()
    }

    fn bend(at: i64, value: i16) -> PerformanceEvent {
        PerformanceEvent::new(Tick(at), PerformanceKind::pitch_bend(value).unwrap()).unwrap()
    }

    #[test]
    fn defaults_match_the_plan() {
        assert_eq!(ExpressionTarget::Sustain.default_value(), 0);
        assert_eq!(ExpressionTarget::Modulation.default_value(), 0);
        assert_eq!(ExpressionTarget::Expression.default_value(), 127);
        assert_eq!(ExpressionTarget::PitchBend.default_value(), 0);
    }

    #[test]
    fn value_at_reads_the_last_event_and_defaults() {
        let events = vec![
            cc(0, CC_SUSTAIN, 0),
            cc(240, CC_SUSTAIN, 127),
            cc(480, CC_SUSTAIN, 0),
        ];
        assert_eq!(value_at(&events, ExpressionTarget::Sustain, Tick(0)), 0);
        assert_eq!(value_at(&events, ExpressionTarget::Sustain, Tick(239)), 0);
        assert_eq!(value_at(&events, ExpressionTarget::Sustain, Tick(240)), 127);
        assert_eq!(value_at(&events, ExpressionTarget::Sustain, Tick(479)), 127);
        assert_eq!(value_at(&events, ExpressionTarget::Sustain, Tick(999)), 0);
        // 没有事件时不是「上一个位置残留」，而是明确默认值。
        assert_eq!(
            value_at(&events, ExpressionTarget::Expression, Tick(999)),
            127
        );
    }

    #[test]
    fn same_tick_keeps_insertion_order_and_last_wins() {
        let events = vec![cc(0, CC_MODULATION, 10), cc(0, CC_MODULATION, 20)];
        assert_eq!(value_at(&events, ExpressionTarget::Modulation, Tick(0)), 20);
        let mut sorted = events.clone();
        sort_by_at(&mut sorted);
        assert_eq!(sorted, events, "同 tick 不许按值重排");
    }

    #[test]
    fn the_three_supported_continuous_lanes_interpolate() {
        let events = vec![
            cc(0, CC_MODULATION, 0),
            cc(960, CC_MODULATION, 127),
            cc(0, CC_EXPRESSION, 127),
            cc(960, CC_EXPRESSION, 0),
            bend(0, 0),
            bend(960, 4096),
        ];
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Modulation, Tick(480)),
            64,
            "调制跨切点要取折线值"
        );
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Expression, Tick(240)),
            95,
            "表情 127 → 0 的四分之一处是 95（round）"
        );
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::PitchBend, Tick(480)),
            2048
        );
        // 关键：通用 value_at 仍然是阶梯值，不能被这里带成线性的。
        assert_eq!(
            value_at(&events, ExpressionTarget::Modulation, Tick(480)),
            0
        );
        assert_eq!(
            value_at(&events, ExpressionTarget::Expression, Tick(480)),
            127
        );
        assert_eq!(value_at(&events, ExpressionTarget::PitchBend, Tick(480)), 0);
        // 断点之后保持最后一条；没有事件时是默认值。
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Modulation, Tick(2000)),
            127
        );
        assert_eq!(
            ramp_value_at(&[], ExpressionTarget::Expression, Tick(0)),
            127
        );
    }

    #[test]
    fn ramp_value_at_starts_from_the_lane_default_and_collapses_same_tick_points() {
        // 首点不在起点：折线从片段起点的默认值开始（与调度补点同一模型）。
        let events = vec![cc(960, CC_MODULATION, 32)];
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Modulation, Tick(0)),
            0
        );
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Modulation, Tick(480)),
            16
        );
        // 同 tick 重复点 last-wins：折线从最后一条开始画。
        let events = vec![
            cc(480, CC_MODULATION, 10),
            cc(480, CC_MODULATION, 100),
            cc(960, CC_MODULATION, 120),
        ];
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Modulation, Tick(480)),
            100
        );
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Modulation, Tick(720)),
            110
        );
    }

    #[test]
    fn ramp_value_at_keeps_sustain_a_switch() {
        let events = vec![cc(0, CC_SUSTAIN, 127), cc(960, CC_SUSTAIN, 0)];
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Sustain, Tick(480)),
            127,
            "踏板是开关，切点值只能是阶梯值"
        );
        // 拆分也按阶梯语义：右段 tick 0 立状态点，左段不多写一个收尾点。
        let (left, right) = split_at(&events, Tick(480));
        assert_eq!(left, vec![cc(0, CC_SUSTAIN, 127)]);
        assert_eq!(right, vec![cc(0, CC_SUSTAIN, 127), cc(480, CC_SUSTAIN, 0)]);
    }

    #[test]
    fn split_at_zero_and_at_the_last_point_are_harmless() {
        // 切在 0：左段是空的，不该凭空多出一个 tick 0 断点。
        let events = vec![cc(0, CC_MODULATION, 40), cc(960, CC_MODULATION, 127)];
        let (left, right) = split_at(&events, Tick(0));
        assert!(left.is_empty());
        assert_eq!(right, events);
        // 切在最后一个断点上：左段沿斜坡走满，右段由用户事件自己当状态。
        let (left, right) = split_at(&events, Tick(960));
        assert_eq!(
            left,
            vec![cc(0, CC_MODULATION, 40), cc(960, CC_MODULATION, 127)]
        );
        assert_eq!(right, vec![cc(0, CC_MODULATION, 127)]);
    }

    #[test]
    fn only_the_three_supported_controllers_are_lanes() {
        // 未开放的控制器没有 `ExpressionTarget`，不会被 chase 猜成 0。
        let events = vec![cc(100, 74, 90)];
        for target in ExpressionTarget::ALL {
            assert!(target.value_of(&events[0].kind).is_none());
        }
    }

    #[test]
    fn validation_rejects_negative_ticks_and_out_of_range_values() {
        let mut events = vec![cc(0, CC_SUSTAIN, 127)];
        assert!(validate(&events).is_ok());
        events.push(PerformanceEvent {
            at: Tick(-1),
            kind: PerformanceKind::ControlChange {
                controller: CC_SUSTAIN,
                value: 127,
            },
        });
        assert!(validate(&events).is_err());

        let mut bends = vec![bend(0, PITCH_BEND_MIN)];
        assert!(validate(&bends).is_ok());
        bends.push(PerformanceEvent {
            at: Tick(1),
            kind: PerformanceKind::PitchBend { value: 9000 },
        });
        assert!(validate(&bends).is_err());
    }

    #[test]
    fn split_keeps_events_on_the_right_and_writes_boundary_state() {
        let events = vec![
            cc(0, CC_SUSTAIN, 127),
            cc(480, CC_MODULATION, 64),
            cc(960, CC_SUSTAIN, 0),
        ];
        let (left, right) = split_at(&events, Tick(480));
        // 左段：踏板状态 + 调制车道在切点上的折线收尾点（默认 0 → 64 已经走完）。
        assert_eq!(left.len(), 2, "{left:?}");
        assert_eq!(left[0], cc(0, CC_SUSTAIN, 127));
        assert_eq!(left[1], cc(480, CC_MODULATION, 64));
        // 右段第一条是切点状态（踏板还踩着），第二条是 MOD=64，最后是踏板抬起。
        assert_eq!(right[0].at, Tick::ZERO);
        assert_eq!(
            right[0].kind,
            PerformanceKind::ControlChange {
                controller: CC_SUSTAIN,
                value: 127
            }
        );
        assert_eq!(right[1], cc(0, CC_MODULATION, 64));
        assert_eq!(right[2], cc(480, CC_SUSTAIN, 0));
    }

    #[test]
    fn split_keeps_a_continuous_ramp_across_the_cut() {
        // 调制 0 → 127 跨在切点上：切点值约 64，两段都要沿原斜坡。
        let events = vec![cc(0, CC_MODULATION, 0), cc(960, CC_MODULATION, 127)];
        let (left, right) = split_at(&events, Tick(480));
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Modulation, Tick(480)),
            64,
            "切点值必须是折线值，不是阶梯值 0"
        );
        // 左段末尾的断点落在左段自己的 clip_end 上：它是斜坡终点，不是发声事件。
        assert_eq!(
            left,
            vec![cc(0, CC_MODULATION, 0), cc(480, CC_MODULATION, 64)]
        );
        assert_eq!(
            right,
            vec![cc(0, CC_MODULATION, 64), cc(480, CC_MODULATION, 127)]
        );
        // 右段单独播放从切点值继续：默认值不再插一脚。
        assert_eq!(
            ramp_value_at(&right, ExpressionTarget::Modulation, Tick(0)),
            64
        );
        // 左段自己的折线到切点为止仍是 0 → 64。
        assert_eq!(
            ramp_value_at(&left, ExpressionTarget::Modulation, Tick(240)),
            32
        );
    }

    #[test]
    fn split_interpolates_expression_and_pitch_bend_too() {
        let events = vec![
            cc(0, CC_EXPRESSION, 127),
            cc(960, CC_EXPRESSION, 0),
            bend(0, 0),
            bend(960, 4096),
        ];
        let (left, right) = split_at(&events, Tick(480));
        assert!(
            left.contains(&cc(480, CC_EXPRESSION, 64)),
            "表情车道左段要在切点收尾：{left:?}"
        );
        assert!(
            left.contains(&bend(480, 2048)),
            "弯音车道左段要在切点收尾：{left:?}"
        );
        assert_eq!(
            ramp_value_at(&right, ExpressionTarget::Expression, Tick(0)),
            64
        );
        assert_eq!(
            ramp_value_at(&right, ExpressionTarget::PitchBend, Tick(0)),
            2048
        );
        // 半程值的取整和调度补点一致（round）。
        assert_eq!(
            ramp_value_at(&events, ExpressionTarget::Expression, Tick(480)),
            64
        );
    }

    #[test]
    fn split_writes_the_cut_value_even_when_the_next_point_is_beyond_it() {
        // 唯一断点在切点之后：左段原本是“默认值斜坡”的一半，切点值 16。
        let events = vec![cc(960, CC_MODULATION, 32)];
        let (left, right) = split_at(&events, Tick(480));
        assert_eq!(left, vec![cc(480, CC_MODULATION, 16)]);
        assert_eq!(
            right,
            vec![cc(0, CC_MODULATION, 16), cc(480, CC_MODULATION, 32)]
        );
    }

    #[test]
    fn split_does_not_write_default_state_points() {
        let events = vec![cc(0, CC_MODULATION, 0), cc(960, CC_MODULATION, 0)];
        let (left, right) = split_at(&events, Tick(480));
        assert_eq!(
            left,
            vec![cc(0, CC_MODULATION, 0)],
            "平的车道不需要额外的切点断点"
        );
        assert_eq!(
            right,
            vec![cc(480, CC_MODULATION, 0)],
            "默认状态不需要额外事件"
        );
        // 车道空着就更没有可写的东西。
        let (left, right) = split_at(&[], Tick(480));
        assert!(left.is_empty() && right.is_empty());
    }

    #[test]
    fn split_leaves_an_existing_state_point_alone() {
        let events = vec![cc(480, CC_SUSTAIN, 127), cc(960, CC_SUSTAIN, 0)];
        let (_, right) = split_at(&events, Tick(480));
        assert_eq!(right.len(), 2, "右段自己已经有 tick 0 的状态点");
        assert_eq!(right[0], cc(0, CC_SUSTAIN, 127));
    }

    #[test]
    fn split_keeps_same_tick_order_at_the_boundary() {
        // 切点上同车道有两条用户事件：它们自己就是状态，不写边界点，
        // 并保持原插入顺序。
        let events = vec![
            cc(0, CC_SUSTAIN, 127),
            cc(480, CC_SUSTAIN, 0),
            cc(480, CC_SUSTAIN, 127),
        ];
        let (left, right) = split_at(&events, Tick(480));
        assert_eq!(left, vec![cc(0, CC_SUSTAIN, 127)]);
        assert_eq!(
            right,
            vec![cc(0, CC_SUSTAIN, 0), cc(0, CC_SUSTAIN, 127)],
            "切点上的用户事件按原插入顺序生效"
        );
        // 切点上没有这条车道的事件时，边界状态点排在同 tick 的其它事件之前。
        let events = vec![cc(0, CC_SUSTAIN, 127), cc(480, CC_MODULATION, 64)];
        let (_, right) = split_at(&events, Tick(480));
        assert_eq!(
            right,
            vec![cc(0, CC_SUSTAIN, 127), cc(0, CC_MODULATION, 64)],
            "先立切点前的状态，再按顺序应用切点上的事件"
        );
    }

    #[test]
    fn replace_lane_only_touches_its_own_target() {
        let mut events = vec![cc(0, CC_SUSTAIN, 127), cc(0, CC_MODULATION, 10)];
        replace_lane(
            &mut events,
            ExpressionTarget::Modulation,
            vec![cc(240, CC_MODULATION, 20)],
        );
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], cc(0, CC_SUSTAIN, 127));
        assert_eq!(events[1], cc(240, CC_MODULATION, 20));
    }

    #[test]
    fn automation_holds_first_value_before_the_first_point_and_interpolates() {
        let lane = TrackAutomationLane {
            target: AutomationTarget::Volume,
            points: vec![
                AutomationPoint {
                    at: Tick(PPQ),
                    value: 0.2,
                    shape: AutomationShape::Linear,
                },
                AutomationPoint {
                    at: Tick(2 * PPQ),
                    value: 1.0,
                    shape: AutomationShape::Linear,
                },
            ],
        };
        assert_eq!(lane.value_at(Tick(0)), Some(0.2));
        assert_eq!(lane.value_at(Tick(PPQ)), Some(0.2));
        let mid = lane.value_at(Tick(PPQ + PPQ / 2)).unwrap();
        assert!((mid - 0.6).abs() < 1e-5);
        assert_eq!(lane.value_at(Tick(9 * PPQ)), Some(1.0));
    }

    #[test]
    fn automation_step_shape_holds() {
        let lane = TrackAutomationLane {
            target: AutomationTarget::Pan,
            points: vec![
                AutomationPoint {
                    at: Tick(0),
                    value: -1.0,
                    shape: AutomationShape::Step,
                },
                AutomationPoint {
                    at: Tick(PPQ),
                    value: 1.0,
                    shape: AutomationShape::Linear,
                },
            ],
        };
        assert_eq!(lane.value_at(Tick(PPQ - 1)), Some(-1.0));
        assert_eq!(lane.value_at(Tick(PPQ)), Some(1.0));
    }

    #[test]
    fn automation_duplicate_points_at_the_first_tick_follow_last_wins() {
        // 同一 tick 的重复点：其它位置一直取最后一条，首点也不能例外。
        let lane = TrackAutomationLane {
            target: AutomationTarget::Volume,
            points: vec![
                AutomationPoint {
                    at: Tick(PPQ),
                    value: 0.25,
                    shape: AutomationShape::Linear,
                },
                AutomationPoint {
                    at: Tick(PPQ),
                    value: 0.75,
                    shape: AutomationShape::Linear,
                },
                AutomationPoint {
                    at: Tick(2 * PPQ),
                    value: 0.5,
                    shape: AutomationShape::Linear,
                },
            ],
        };
        assert_eq!(lane.value_at(Tick(PPQ)), Some(0.75), "首点也得 last-wins");
        assert_eq!(
            lane.value_at(Tick(0)),
            Some(0.75),
            "首点之前保持首点（同 tick 最后一条）的值"
        );
        assert_eq!(lane.value_at(Tick(3 * PPQ / 2)), Some(0.625));
        // 校验层不因为重复 tick 拒绝：合法数据照旧能加载，求值有唯一语义。
        assert!(validate_automation(std::slice::from_ref(&lane)).is_ok());
    }

    #[test]
    fn automation_validation_rejects_unsorted_or_out_of_range_points() {
        let mut lane = TrackAutomationLane {
            target: AutomationTarget::Volume,
            points: vec![AutomationPoint {
                at: Tick(10),
                value: 0.5,
                shape: AutomationShape::Linear,
            }],
        };
        assert!(validate_automation(std::slice::from_ref(&lane)).is_ok());
        lane.points[0].value = 1.5;
        assert!(validate_automation(std::slice::from_ref(&lane)).is_err());

        lane.points = vec![
            AutomationPoint {
                at: Tick(10),
                value: 0.5,
                shape: AutomationShape::Linear,
            },
            AutomationPoint {
                at: Tick(5),
                value: 0.5,
                shape: AutomationShape::Linear,
            },
        ];
        assert!(validate_automation(std::slice::from_ref(&lane)).is_err());
    }
}
