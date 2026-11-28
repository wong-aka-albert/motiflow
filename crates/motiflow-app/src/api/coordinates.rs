//! 对外音乐坐标与内部 Tick 的唯一换算入口。

use motiflow_core::time::{MeterMap, Tick};

use super::dto::{Position, PositionInput};
use super::error::ApiError;

pub fn parse_position(
    input: &PositionInput,
    meter: &MeterMap,
    field: &str,
) -> Result<Tick, ApiError> {
    let tick = match input {
        PositionInput::Ticks(input) => Tick(input.tick),
        PositionInput::Text(text) => parse_musical_position(text, meter, field)?,
    };
    if tick < Tick::ZERO {
        return Err(ApiError::invalid_field(field, "位置不能为负"));
    }
    Ok(tick)
}

fn parse_musical_position(text: &str, meter: &MeterMap, field: &str) -> Result<Tick, ApiError> {
    let parts: Vec<&str> = text.trim().split('.').collect();
    let [bar, beat, tick] = parts.as_slice() else {
        return Err(invalid_position(field, text));
    };
    let (Ok(bar), Ok(beat), Ok(tick)) =
        (bar.parse::<i64>(), beat.parse::<i64>(), tick.parse::<i64>())
    else {
        return Err(invalid_position(field, text));
    };
    if bar < 1 || beat < 1 || tick < 0 {
        return Err(invalid_position(field, text));
    }
    let Some(start) = meter.bar_start(bar - 1) else {
        return Err(ApiError::invalid_field(field, "小节号超出可表示范围"));
    };
    let ts = meter.ts_at(start);
    if beat > i64::from(ts.numerator) || tick >= ts.ticks_per_beat() {
        return Err(ApiError::invalid_field(
            field,
            format!("位置 `{text}` 不符合该小节的 {ts} 拍号"),
        ));
    }
    start
        .0
        .checked_add((beat - 1) * ts.ticks_per_beat())
        .and_then(|value| value.checked_add(tick))
        .map(Tick)
        .ok_or_else(|| ApiError::invalid_field(field, "位置超出 Tick 可表示范围"))
}

fn invalid_position(field: &str, text: &str) -> ApiError {
    let mut error = ApiError::invalid_field(
        field,
        format!("无法解析位置 `{text}`；应为 1-based 的 bar.beat.tick"),
    );
    error.allowed_values = Some(vec!["9.1.0".to_owned(), "{\"tick\":30720}".to_owned()]);
    error
}

pub fn position(meter: &MeterMap, tick: Tick) -> Position {
    let musical = meter.position(tick);
    Position::new(
        tick,
        format!("{}.{}.{}", musical.bar + 1, musical.beat + 1, musical.tick),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use motiflow_core::time::TimeSignature;

    fn parse(text: &str, meter: &MeterMap) -> Result<Tick, ApiError> {
        parse_position(&PositionInput::Text(text.to_owned()), meter, "at")
    }

    #[test]
    fn positions_respect_the_local_meter() {
        let mut meter = MeterMap::constant(TimeSignature::new(4, 4));
        meter.insert(Tick(4 * 3840), TimeSignature::new(6, 8));
        assert_eq!(parse("1.1.0", &meter).unwrap(), Tick::ZERO);
        assert_eq!(parse("1.4.120", &meter).unwrap(), Tick(3 * 960 + 120));
        assert_eq!(parse("5.1.0", &meter).unwrap(), Tick(4 * 3840));
        assert_eq!(
            parse("5.6.479", &meter).unwrap(),
            Tick(4 * 3840 + 5 * 480 + 479)
        );
        assert!(parse("5.7.0", &meter).is_err());
        assert!(parse("5.6.480", &meter).is_err());
        assert!(parse("0.1.0", &meter).is_err());
        assert!(parse("4:120", &meter).is_err());
    }

    #[test]
    fn tick_positions_are_exact() {
        let meter = MeterMap::constant(TimeSignature::new(6, 8));
        assert_eq!(
            parse_position(
                &PositionInput::Ticks(super::super::dto::TickInput { tick: 123 }),
                &meter,
                "at"
            )
            .unwrap(),
            Tick(123)
        );
        assert!(
            parse_position(
                &PositionInput::Ticks(super::super::dto::TickInput { tick: -1 }),
                &meter,
                "at"
            )
            .is_err()
        );
    }
}
