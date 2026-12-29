//! Timestamp and duration builtins: parsing, formatting, component accessors,
//! and the arithmetic helpers shared by timestamp/duration evaluation.
//!
//! These are leaf implementations dispatched from the evaluator core in the
//! parent [`eval`](super) module. They operate on already-evaluated [`Value`]s.

use chrono::{DateTime, Datelike, FixedOffset, SecondsFormat, Timelike, Utc};
#[cfg(feature = "timezones")]
use chrono_tz::Tz as ChronoTz;

use crate::{ErrorSet, Result, Value};

use super::memory::brief;
use super::no_overload;
use super::{
    DURATION_MAX_SECONDS, NANOS_PER_MILLISECOND, NANOS_PER_SECOND, TIMESTAMP_MAX_SECONDS,
    TIMESTAMP_MIN_SECONDS,
};

pub(crate) fn validate_timestamp_receiver_args(name: &str, args: &[Value]) -> Result<()> {
    match args {
        [] => Ok(()),
        [Value::String(_)] => Ok(()),
        [other] => Err(no_overload(format!(
            "{name} timezone argument must be a string, got {other:?}",
            other = brief(&other)
        ))),
        _ => Err(no_overload(format!("{name} expects zero or one argument"))),
    }
}

pub(crate) fn eval_timestamp_receiver_method(
    seconds: i64,
    nanos: u32,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    validate_timestamp_receiver_args(name, args)?;
    let datetime = timestamp_datetime(seconds, nanos)?;
    let parts = match args {
        [] => timestamp_parts(datetime),
        [Value::String(timezone)] => timestamp_parts_with_timezone(datetime, timezone)?,
        // Safety: validate_timestamp_receiver_args (called above) returns Ok only
        // for [] and [Value::String(_)].  Any other arity or type is rejected
        // before reaching this arm, so it is structurally unreachable under the
        // normal dispatch path.
        _ => unreachable!("timestamp receiver arguments are validated before evaluation"),
    };
    let value = match name {
        "getDate" => parts.day as i64,
        "getDayOfMonth" => parts.day as i64 - 1,
        "getDayOfWeek" => parts.weekday_sunday0 as i64,
        "getDayOfYear" => parts.ordinal as i64 - 1,
        "getFullYear" => parts.year as i64,
        "getHours" => parts.hour as i64,
        "getMilliseconds" => parts.millisecond as i64,
        "getMinutes" => parts.minute as i64,
        "getMonth" => parts.month as i64 - 1,
        "getSeconds" => parts.second as i64,
        _ => {
            return Err(no_overload(format!(
                "unbound timestamp receiver method in evaluation: {name}"
            )))
        }
    };
    Ok(Value::Int(value))
}

pub(crate) fn eval_duration_receiver_method(
    seconds: i64,
    nanos: i32,
    name: &str,
    args: &[Value],
) -> Result<Value> {
    if !args.is_empty() {
        return Err(no_overload(format!("{name} expects no arguments")));
    }
    let total_nanos = duration_total_nanos(seconds, nanos);
    let value = match name {
        "getHours" => total_nanos / (3_600 * NANOS_PER_SECOND),
        "getMinutes" => total_nanos / (60 * NANOS_PER_SECOND),
        "getSeconds" => total_nanos / NANOS_PER_SECOND,
        "getMilliseconds" => (total_nanos % NANOS_PER_SECOND).abs() / NANOS_PER_MILLISECOND,
        _ => {
            return Err(no_overload(format!(
                "unbound duration receiver method in evaluation: {name}"
            )))
        }
    };
    i64::try_from(value)
        .map(Value::Int)
        .map_err(|_| ErrorSet::eval("range error: duration selector result out of range"))
}

pub(crate) fn eval_timestamp_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Timestamp { seconds, nanos } => Ok(Value::Timestamp { seconds, nanos }),
        Value::Int(seconds) => make_timestamp(seconds, 0),
        Value::String(value) => parse_timestamp(&value),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to timestamp",
            other = brief(&other)
        ))),
    }
}

pub(crate) fn eval_duration_conversion(value: Value) -> Result<Value> {
    match value {
        Value::Duration { seconds, nanos } => Ok(Value::Duration { seconds, nanos }),
        Value::String(value) => parse_duration(&value),
        other => Err(no_overload(format!(
            "cannot convert {other:?} to duration",
            other = brief(&other)
        ))),
    }
}

fn parse_timestamp(value: &str) -> Result<Value> {
    let parsed = DateTime::parse_from_rfc3339(value)
        .map_err(|_| ErrorSet::eval("range error: timestamp is outside the supported range"))?;
    let utc = parsed.with_timezone(&Utc);
    make_timestamp(utc.timestamp(), utc.timestamp_subsec_nanos())
}

fn parse_duration(value: &str) -> Result<Value> {
    let mut input = value.trim();
    if input.is_empty() {
        return Err(ErrorSet::eval("duration parse error: empty duration"));
    }

    let sign = if let Some(rest) = input.strip_prefix('-') {
        input = rest;
        -1
    } else if let Some(rest) = input.strip_prefix('+') {
        input = rest;
        1
    } else {
        1
    };
    if input.is_empty() {
        return Err(ErrorSet::eval(
            "duration parse error: missing duration body",
        ));
    }

    let mut total = 0i128;
    let mut index = 0usize;
    while index < input.len() {
        let (whole, fraction, next_index) = parse_duration_number(input, index)?;
        index = next_index;
        let (unit_nanos, next_index) = parse_duration_unit(input, index)?;
        index = next_index;
        let part = whole
            .checked_mul(unit_nanos)
            .and_then(|value| value.checked_add(fraction_to_nanos(fraction, unit_nanos)?))
            .ok_or_else(|| {
                ErrorSet::eval("range error: duration is outside the supported range")
            })?;
        total = total.checked_add(part).ok_or_else(|| {
            ErrorSet::eval("range error: duration is outside the supported range")
        })?;
    }

    make_duration_total(total * sign)
}

fn parse_duration_number(input: &str, start: usize) -> Result<(i128, Option<&str>, usize)> {
    let mut index = start;
    while input[index..]
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_digit())
    {
        // Safety: .next() is called only when the loop condition above already
        // confirmed Some(ascii_digit) at this byte position.  The iterator is not
        // advanced between the condition check and the advance here.
        index += input[index..]
            .chars()
            .next()
            .expect("peeked digit exists")
            .len_utf8();
    }
    if index == start {
        return Err(ErrorSet::eval("duration parse error: expected digits"));
    }
    let whole = input[start..index]
        .parse::<i128>()
        .map_err(|_| ErrorSet::eval("range error: duration is outside the supported range"))?;
    let fraction = if input[index..].starts_with('.') {
        let fraction_start = index + 1;
        index = fraction_start;
        while index < input.len()
            && input[index..]
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_digit())
        {
            // Safety: same as the outer loop above.
            index += input[index..]
                .chars()
                .next()
                .expect("peeked digit exists")
                .len_utf8();
        }
        if index == fraction_start {
            return Err(ErrorSet::eval(
                "duration parse error: expected fractional digits",
            ));
        }
        Some(&input[fraction_start..index])
    } else {
        None
    };
    Ok((whole, fraction, index))
}

fn parse_duration_unit(input: &str, start: usize) -> Result<(i128, usize)> {
    for (unit, nanos) in [
        ("ns", 1),
        ("us", 1_000),
        ("\u{00b5}s", 1_000),
        ("ms", 1_000_000),
        ("s", 1_000_000_000),
        ("m", 60_000_000_000),
        ("h", 3_600_000_000_000),
    ] {
        if input[start..].starts_with(unit) {
            return Ok((nanos, start + unit.len()));
        }
    }
    Err(ErrorSet::eval(
        "duration parse error: expected duration unit",
    ))
}

fn fraction_to_nanos(fraction: Option<&str>, unit_nanos: i128) -> Option<i128> {
    let Some(fraction) = fraction else {
        return Some(0);
    };
    let mut numerator = fraction.parse::<i128>().ok()?;
    let mut denominator = 10i128.checked_pow(fraction.len() as u32)?;
    while numerator != 0 && numerator % 10 == 0 {
        numerator /= 10;
        denominator /= 10;
    }
    numerator.checked_mul(unit_nanos)?.checked_div(denominator)
}

fn make_timestamp(seconds: i64, nanos: u32) -> Result<Value> {
    let total = timestamp_total_nanos(seconds, nanos);
    let min = (TIMESTAMP_MIN_SECONDS as i128) * NANOS_PER_SECOND;
    let max = (TIMESTAMP_MAX_SECONDS as i128) * NANOS_PER_SECOND + (NANOS_PER_SECOND - 1);
    if !(min..=max).contains(&total) || timestamp_datetime(seconds, nanos).is_err() {
        return Err(ErrorSet::eval(
            "range error: timestamp is outside the supported range",
        ));
    }
    Ok(Value::Timestamp { seconds, nanos })
}

pub(crate) fn make_timestamp_total(total_nanos: i128) -> Result<Value> {
    let seconds = total_nanos.div_euclid(NANOS_PER_SECOND);
    let nanos = total_nanos.rem_euclid(NANOS_PER_SECOND);
    let seconds = i64::try_from(seconds)
        .map_err(|_| ErrorSet::eval("range error: timestamp is outside the supported range"))?;
    // Safety: rem_euclid(NANOS_PER_SECOND) is in [0, 999_999_999], which fits u32.
    let nanos = u32::try_from(nanos).expect("euclidean timestamp nanos remainder fits u32");
    make_timestamp(seconds, nanos)
}

pub(crate) fn make_duration_total(total_nanos: i128) -> Result<Value> {
    let max = (DURATION_MAX_SECONDS as i128) * NANOS_PER_SECOND;
    if !(-max..=max).contains(&total_nanos) {
        return Err(ErrorSet::eval(
            "range error: duration is outside the supported range",
        ));
    }
    let seconds = total_nanos / NANOS_PER_SECOND;
    let nanos = total_nanos % NANOS_PER_SECOND;
    Ok(Value::Duration {
        seconds: i64::try_from(seconds)
            .map_err(|_| ErrorSet::eval("range error: duration is outside the supported range"))?,
        // Safety: `nanos = total_nanos % NANOS_PER_SECOND` is in
        // (-999_999_999, 999_999_999), which fits i32.
        nanos: i32::try_from(nanos).expect("duration nanos remainder fits i32"),
    })
}

pub(crate) fn timestamp_total_nanos(seconds: i64, nanos: u32) -> i128 {
    (seconds as i128) * NANOS_PER_SECOND + nanos as i128
}

pub(crate) fn duration_total_nanos(seconds: i64, nanos: i32) -> i128 {
    (seconds as i128) * NANOS_PER_SECOND + nanos as i128
}

fn timestamp_datetime(seconds: i64, nanos: u32) -> Result<DateTime<Utc>> {
    DateTime::<Utc>::from_timestamp(seconds, nanos)
        .ok_or_else(|| ErrorSet::eval("range error: timestamp is outside the supported range"))
}

pub(crate) fn format_timestamp(seconds: i64, nanos: u32) -> Result<String> {
    Ok(timestamp_datetime(seconds, nanos)?.to_rfc3339_opts(SecondsFormat::AutoSi, true))
}

pub(crate) fn format_duration(seconds: i64, nanos: i32) -> String {
    let total = duration_total_nanos(seconds, nanos);
    let sign = if total < 0 { "-" } else { "" };
    let absolute = total.abs();
    let whole = absolute / NANOS_PER_SECOND;
    let fraction = absolute % NANOS_PER_SECOND;
    if fraction == 0 {
        return format!("{sign}{whole}s");
    }

    let mut fraction = format!("{fraction:09}");
    while fraction.ends_with('0') {
        fraction.pop();
    }
    format!("{sign}{whole}.{fraction}s")
}

#[derive(Debug, Clone, Copy)]
struct TimestampParts {
    year: i32,
    month: u32,
    day: u32,
    ordinal: u32,
    weekday_sunday0: u32,
    hour: u32,
    minute: u32,
    second: u32,
    millisecond: u32,
}

fn timestamp_parts<Z: chrono::TimeZone>(datetime: DateTime<Z>) -> TimestampParts {
    TimestampParts {
        year: datetime.year(),
        month: datetime.month(),
        day: datetime.day(),
        ordinal: datetime.ordinal(),
        weekday_sunday0: datetime.weekday().num_days_from_sunday(),
        hour: datetime.hour(),
        minute: datetime.minute(),
        second: datetime.second(),
        millisecond: datetime.timestamp_subsec_millis(),
    }
}

fn timestamp_parts_with_timezone(
    datetime: DateTime<Utc>,
    timezone: &str,
) -> Result<TimestampParts> {
    if let Some(offset) = parse_fixed_timezone(timezone) {
        return Ok(timestamp_parts(datetime.with_timezone(&offset)));
    }
    // "UTC" is the one named zone CEL must support without the IANA timezone
    // database (it is a fixed zero offset), so it is handled directly. All
    // other named zones require the `timezones` feature.
    if timezone == "UTC" {
        return Ok(timestamp_parts(datetime.with_timezone(&Utc)));
    }
    timestamp_parts_with_named_timezone(datetime, timezone)
}

#[cfg(feature = "timezones")]
fn timestamp_parts_with_named_timezone(
    datetime: DateTime<Utc>,
    timezone: &str,
) -> Result<TimestampParts> {
    let tz = timezone
        .parse::<ChronoTz>()
        .map_err(|_| ErrorSet::eval(format!("invalid timezone: {timezone}")))?;
    let local = datetime.with_timezone(&tz);
    Ok(TimestampParts {
        year: local.year(),
        month: local.month(),
        day: local.day(),
        ordinal: local.ordinal(),
        weekday_sunday0: local.weekday().num_days_from_sunday(),
        hour: local.hour(),
        minute: local.minute(),
        second: local.second(),
        millisecond: local.timestamp_subsec_millis(),
    })
}

#[cfg(not(feature = "timezones"))]
fn timestamp_parts_with_named_timezone(
    _datetime: DateTime<Utc>,
    timezone: &str,
) -> Result<TimestampParts> {
    // The IANA timezone database is compiled out (the `timezones` feature is
    // disabled). Fixed-offset zones and UTC are handled before reaching here;
    // any other named zone cannot be resolved.
    Err(ErrorSet::eval(format!(
        "timezone database support disabled: cannot resolve named timezone '{timezone}' \
         (enable the `timezones` feature for IANA zone support)"
    )))
}

fn parse_fixed_timezone(timezone: &str) -> Option<FixedOffset> {
    let (sign, rest) = if let Some(rest) = timezone.strip_prefix('-') {
        (-1, rest)
    } else if let Some(rest) = timezone.strip_prefix('+') {
        (1, rest)
    } else {
        (1, timezone)
    };
    let (hours, minutes) = rest.split_once(':')?;
    if hours.len() != 2 || minutes.len() != 2 {
        return None;
    }
    let hours = hours.parse::<i32>().ok()?;
    let minutes = minutes.parse::<i32>().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    FixedOffset::east_opt(sign * (hours * 3_600 + minutes * 60))
}
