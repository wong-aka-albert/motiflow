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

/// 请求是否使用依赖片段摆放/拍号表的局部 bar.beat.tick。
/// 纯 tick 与固定四分音符 beat:tick 不依赖 placement_rev。
pub fn uses_bar_coordinates(input: &PositionInput) -> bool {
    let PositionInput::Text(text) = input else {
        return false;
    };
    let parts: Vec<&str> = text.trim().split('.').collect();
    parts.len() == 3 && parts.iter().all(|part| part.parse::<i64>().is_ok())
}

/// 片段内偏移。bar.beat.tick 只允许起点对齐小节线的片段；beat:tick 的拍
/// 永远是 PPQ 四分音符拍，不随 6/8 等拍号改变。
pub fn parse_clip_offset(
    input: &PositionInput,
    meter: &MeterMap,
    clip: &motiflow_core::project::Clip,
    field: &str,
) -> Result<Tick, ApiError> {
    let tick = match input {
        PositionInput::Ticks(input) => Tick(input.tick),
        PositionInput::Text(text) if text.contains(':') => parse_beat_offset(text, field)?,
        PositionInput::Text(text) => parse_local_musical_offset(text, meter, clip, field)?,
    };
    if tick < Tick::ZERO {
        return Err(ApiError::invalid_field(field, "片段内偏移不能为负"));
    }
    Ok(tick)
}

fn parse_beat_offset(text: &str, field: &str) -> Result<Tick, ApiError> {
    let Some((beats, tick)) = text.trim().split_once(':') else {
        return Err(invalid_clip_offset(field, text));
    };
    let (Ok(beats), Ok(tick)) = (beats.parse::<i64>(), tick.parse::<i64>()) else {
        return Err(invalid_clip_offset(field, text));
    };
    if beats < 0 || !(0..motiflow_core::time::PPQ).contains(&tick) {
        return Err(invalid_clip_offset(field, text));
    }
    beats
        .checked_mul(motiflow_core::time::PPQ)
        .and_then(|value| value.checked_add(tick))
        .map(Tick)
        .ok_or_else(|| ApiError::invalid_field(field, "片段内偏移超出 Tick 可表示范围"))
}

fn parse_local_musical_offset(
    text: &str,
    meter: &MeterMap,
    clip: &motiflow_core::project::Clip,
    field: &str,
) -> Result<Tick, ApiError> {
    let clip_bar = meter.bar_index_at(clip.start);
    if meter.bar_start(clip_bar) != Some(clip.start) {
        let mut error = ApiError::invalid_field(
            field,
            "非小节线对齐片段没有残小节语义；请使用 {tick} 或 beat:tick",
        );
        error.hint = Some("例如 {\"tick\":0} 或 \"4:120\"".to_owned());
        return Err(error);
    }
    let parts: Vec<&str> = text.trim().split('.').collect();
    let [bar, beat, tick] = parts.as_slice() else {
        return Err(invalid_clip_offset(field, text));
    };
    let (Ok(bar), Ok(beat), Ok(tick)) =
        (bar.parse::<i64>(), beat.parse::<i64>(), tick.parse::<i64>())
    else {
        return Err(invalid_clip_offset(field, text));
    };
    if bar < 1 || beat < 1 || tick < 0 {
        return Err(invalid_clip_offset(field, text));
    }
    let Some(bar_index) = clip_bar.checked_add(bar - 1) else {
        return Err(ApiError::invalid_field(field, "局部小节号超出范围"));
    };
    let Some(start) = meter.bar_start(bar_index) else {
        return Err(ApiError::invalid_field(field, "局部小节号超出可表示范围"));
    };
    let ts = meter.ts_at(start);
    if beat > i64::from(ts.numerator) || tick >= ts.ticks_per_beat() {
        return Err(ApiError::invalid_field(
            field,
            format!("局部位置 `{text}` 不符合该小节的 {ts} 拍号"),
        ));
    }
    start
        .0
        .checked_add((beat - 1) * ts.ticks_per_beat())
        .and_then(|value| value.checked_add(tick))
        .and_then(|value| value.checked_sub(clip.start.0))
        .map(Tick)
        .ok_or_else(|| ApiError::invalid_field(field, "片段内偏移超出 Tick 可表示范围"))
}

fn invalid_clip_offset(field: &str, text: &str) -> ApiError {
    let mut error = ApiError::invalid_field(
        field,
        format!("无法解析片段内位置 `{text}`；应为 bar.beat.tick、beat:tick 或 {{tick}}"),
    );
    error.allowed_values = Some(vec![
        "1.1.0".to_owned(),
        "4:120".to_owned(),
        "{\"tick\":0}".to_owned(),
    ]);
    error
}

/// 以四分音符为基准解析 1/16、1/8.、1/8T。不能精确落成整数 Tick 时拒绝，
/// 不做静默四舍五入。
pub fn parse_duration_text(text: &str, field: &str) -> Result<Tick, ApiError> {
    let text = text.trim();
    let (body, numerator, denominator_factor) = if let Some(body) = text.strip_suffix('.') {
        (body, 3_i128, 2_i128)
    } else if let Some(body) = text.strip_suffix('T') {
        (body, 2_i128, 3_i128)
    } else {
        (text, 1_i128, 1_i128)
    };
    let Some((numerator_text, denominator_text)) = body.split_once('/') else {
        return Err(invalid_duration(field, text));
    };
    let (Ok(note_value), Ok(denominator)) = (
        numerator_text.parse::<i128>(),
        denominator_text.parse::<i128>(),
    ) else {
        return Err(invalid_duration(field, text));
    };
    if note_value <= 0 || denominator <= 0 {
        return Err(invalid_duration(field, text));
    }
    let scaled = (i128::from(motiflow_core::time::PPQ) * 4)
        .checked_mul(note_value)
        .and_then(|value| value.checked_mul(numerator))
        .ok_or_else(|| ApiError::invalid_field(field, "duration 超出可计算范围"))?;
    let divisor = denominator
        .checked_mul(denominator_factor)
        .ok_or_else(|| ApiError::invalid_field(field, "duration 超出可计算范围"))?;
    if divisor <= 0 || scaled % divisor != 0 {
        return Err(ApiError::invalid_field(
            field,
            format!("duration `{text}` 不能精确表示为整数 Tick"),
        ));
    }
    let ticks = scaled / divisor;
    i64::try_from(ticks)
        .ok()
        .filter(|ticks| *ticks > 0)
        .map(Tick)
        .ok_or_else(|| ApiError::invalid_field(field, "duration 必须大于 0 且不超出 Tick 范围"))
}

fn invalid_duration(field: &str, text: &str) -> ApiError {
    let mut error = ApiError::invalid_field(
        field,
        format!("无法解析 duration `{text}`；应为整数 tick、{{\"tick\":N}}、1/16、1/8. 或 1/8T"),
    );
    error.allowed_values = Some(vec![
        "1/16".to_owned(),
        "1/8.".to_owned(),
        "1/8T".to_owned(),
        "240".to_owned(),
        "{\"tick\":240}".to_owned(),
    ]);
    error
}

pub fn parse_pitch_text(text: &str, field: &str) -> Result<u8, ApiError> {
    let text = text.trim();
    let mut chars = text.chars();
    let Some(letter) = chars.next() else {
        return Err(invalid_pitch(field, text));
    };
    let base = match letter.to_ascii_uppercase() {
        'C' => 0_i32,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(invalid_pitch(field, text)),
    };
    let rest = chars.as_str();
    let (accidental, octave) = if let Some(rest) = rest.strip_prefix('#') {
        (1_i32, rest)
    } else if let Some(rest) = rest.strip_prefix('b') {
        (-1_i32, rest)
    } else {
        (0_i32, rest)
    };
    let Ok(octave) = octave.parse::<i32>() else {
        return Err(invalid_pitch(field, text));
    };
    let midi = octave
        .checked_add(1)
        .and_then(|octave| octave.checked_mul(12))
        .and_then(|midi| midi.checked_add(base + accidental))
        .ok_or_else(|| invalid_pitch(field, text))?;
    u8::try_from(midi)
        .ok()
        .filter(|midi| *midi <= 127)
        .ok_or_else(|| invalid_pitch(field, text))
}

fn invalid_pitch(field: &str, text: &str) -> ApiError {
    let mut error = ApiError::invalid_field(
        field,
        format!("音高 `{text}` 无效；MIDI 60 = C4，范围 0..=127"),
    );
    error.allowed_values = Some(vec!["60".to_owned(), "C4".to_owned(), "F#3".to_owned()]);
    error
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

    #[test]
    fn durations_and_pitches_are_exact_and_do_not_silently_round() {
        for (text, expected) in [
            ("1/16", 240),
            ("1/8.", 720),
            ("1/8T", 320),
            ("1/3", 1280),
            ("1/4", 960),
            ("3/4", 2880),
            ("3/8", 1440),
            ("3/8.", 2160),
            ("2/1", 7680),
        ] {
            assert_eq!(
                parse_duration_text(text, "duration").unwrap(),
                Tick(expected)
            );
        }
        assert!(parse_duration_text("1/2048", "duration").is_err());
        assert!(parse_duration_text("0/4", "duration").is_err());
        for (text, expected) in [
            ("C4", 60),
            ("C#4", 61),
            ("Db4", 61),
            ("C-1", 0),
            ("G9", 127),
        ] {
            assert_eq!(parse_pitch_text(text, "pitch").unwrap(), expected);
        }
        assert!(parse_pitch_text("C10", "pitch").is_err());
        assert!(parse_pitch_text("H4", "pitch").is_err());
    }

    #[test]
    fn clip_offsets_distinguish_local_meter_from_fixed_quarter_beats() {
        let mut meter = MeterMap::constant(TimeSignature::new(4, 4));
        meter.insert(Tick(4 * 3840), TimeSignature::new(6, 8));
        let clip = motiflow_core::project::Clip::new(
            motiflow_core::project::ClipId(1),
            "6/8",
            Tick(4 * 3840),
            Tick(2 * 6 * 480),
        );
        assert_eq!(
            parse_clip_offset(
                &PositionInput::Text("2.6.479".to_owned()),
                &meter,
                &clip,
                "offset"
            )
            .unwrap(),
            Tick(2880 + 5 * 480 + 479)
        );
        assert_eq!(
            parse_clip_offset(
                &PositionInput::Text("4:120".to_owned()),
                &meter,
                &clip,
                "offset"
            )
            .unwrap(),
            Tick(4 * 960 + 120)
        );
        assert!(
            parse_clip_offset(
                &PositionInput::Text("2.7.0".to_owned()),
                &meter,
                &clip,
                "offset"
            )
            .is_err()
        );

        let offbeat = motiflow_core::project::Clip::new(
            motiflow_core::project::ClipId(2),
            "offbeat",
            Tick(960),
            Tick(3840),
        );
        assert!(
            parse_clip_offset(
                &PositionInput::Text("1.1.0".to_owned()),
                &meter,
                &offbeat,
                "offset"
            )
            .is_err()
        );
        assert_eq!(
            parse_clip_offset(
                &PositionInput::Text("4:120".to_owned()),
                &meter,
                &offbeat,
                "offset"
            )
            .unwrap(),
            Tick(3960)
        );
    }
}
