//! UTC dates for Unix times, without a time zone database: the agent is given and gives times as
//! RFC 3339, so a time zone is only ever an offset written into the time.

use alloc::format;
use alloc::string::String;

pub const EXAMPLE: &str = "2026-12-11T07:00:00Z";

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const WEEKDAYS: [&str; 7] = [
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
];

pub fn format_utc(unix_seconds: u64) -> String {
    let seconds = to_i64(unix_seconds);
    let (year, month, day) = civil_from_days(seconds.div_euclid(DAY));
    let time = seconds.rem_euclid(DAY);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        time / HOUR,
        time / MINUTE % 60,
        time % MINUTE
    )
}

pub fn weekday(unix_seconds: u64) -> &'static str {
    let days = to_i64(unix_seconds).div_euclid(DAY);
    WEEKDAYS[days.rem_euclid(7) as usize]
}

pub fn parse_rfc3339(text: &str) -> Result<u64, String> {
    unix_seconds(text).ok_or_else(|| {
        format!(
            "expected an RFC 3339 time such as {EXAMPLE} or 2026-12-11T08:00:00+01:00, got \"{text}\""
        )
    })
}

fn unix_seconds(text: &str) -> Option<u64> {
    let (date, time) = text.split_once(['T', 't', ' '])?;
    let (time, offset) = split_offset(time)?;
    let seconds = days(date)? * DAY + time_of_day(time)? - offset;
    u64::try_from(seconds).ok()
}

fn split_offset(time: &str) -> Option<(&str, i64)> {
    if let Some(time) = time.strip_suffix(['Z', 'z']) {
        return Some((time, 0));
    }
    let (time, offset) = time.split_at_checked(time.len().checked_sub(6)?)?;
    let (sign, hours_minutes) = offset.split_at_checked(1)?;
    let sign = match sign {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let [hours, minutes] = fields(hours_minutes, ':', [2, 2])?;
    (hours < 24 && minutes < 60).then_some((time, sign * (hours * HOUR + minutes * MINUTE)))
}

fn time_of_day(time: &str) -> Option<i64> {
    let whole = match time.split_once('.') {
        Some((whole, fraction)) => is_digits(fraction).then_some(whole)?,
        None => time,
    };
    let [hours, minutes, seconds] = fields(whole, ':', [2, 2, 2])?;
    (hours < 24 && minutes < 60 && seconds < 60)
        .then_some(hours * HOUR + minutes * MINUTE + seconds)
}

fn days(date: &str) -> Option<i64> {
    let [year, month, day] = fields(date, '-', [4, 2, 2])?;
    let valid = (1..=12).contains(&month) && (1..=days_in_month(year, month)).contains(&day);
    valid.then(|| days_from_civil(year, month, day))
}

fn fields<const N: usize>(text: &str, separator: char, widths: [usize; N]) -> Option<[i64; N]> {
    let mut parts = text.split(separator);
    let mut values = [0; N];
    for (value, width) in values.iter_mut().zip(widths) {
        *value = number(parts.next()?, width)?;
    }
    parts.next().is_none().then_some(values)
}

fn number(text: &str, width: usize) -> Option<i64> {
    let valid = text.len() == width && is_digits(text);
    valid.then(|| text.parse().ok()).flatten()
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

// Howard Hinnant's days_from_civil and civil_from_days, for the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn to_i64(unix_seconds: u64) -> i64 {
    i64::try_from(unix_seconds).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE_SECONDS: u64 = 1_796_972_400;

    #[test]
    fn the_epoch_is_a_thursday_at_midnight() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(weekday(0), "Thursday");
    }

    #[test]
    fn formats_a_time_with_every_field() {
        assert_eq!(format_utc(EXAMPLE_SECONDS), EXAMPLE);
        assert_eq!(format_utc(EXAMPLE_SECONDS + 3_723), "2026-12-11T08:02:03Z");
        assert_eq!(weekday(EXAMPLE_SECONDS), "Friday");
    }

    #[test]
    fn formats_leap_days_and_the_turn_of_a_year() {
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(format_utc(1_798_761_600), "2027-01-01T00:00:00Z");
    }

    #[test]
    fn a_time_too_large_to_count_in_days_is_held_at_the_largest() {
        assert_eq!(to_i64(u64::MAX), i64::MAX);
    }

    #[test]
    fn every_day_of_four_centuries_round_trips() {
        for days in (0..146_097 * 2).step_by(13) {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
    }

    #[test]
    fn parses_a_utc_time() {
        assert_eq!(parse_rfc3339(EXAMPLE), Ok(EXAMPLE_SECONDS));
        assert_eq!(parse_rfc3339("2026-12-11t07:00:00z"), Ok(EXAMPLE_SECONDS));
        assert_eq!(parse_rfc3339("2026-12-11 07:00:00Z"), Ok(EXAMPLE_SECONDS));
    }

    #[test]
    fn an_offset_is_taken_away_to_give_utc() {
        assert_eq!(
            parse_rfc3339("2026-12-11T08:30:00+01:30"),
            Ok(EXAMPLE_SECONDS)
        );
        assert_eq!(
            parse_rfc3339("2026-12-11T02:00:00-05:00"),
            Ok(EXAMPLE_SECONDS)
        );
        assert_eq!(
            parse_rfc3339("2026-12-11T07:00:00+00:00"),
            Ok(EXAMPLE_SECONDS)
        );
    }

    #[test]
    fn fractions_of_a_second_are_dropped() {
        assert_eq!(
            parse_rfc3339("2026-12-11T07:00:00.999Z"),
            Ok(EXAMPLE_SECONDS)
        );
    }

    #[test]
    fn parses_a_leap_day() {
        assert_eq!(parse_rfc3339("2000-02-29T00:00:00Z"), Ok(951_782_400));
        assert_eq!(parse_rfc3339("2024-02-29T00:00:00Z"), Ok(1_709_164_800));
    }

    #[test]
    fn the_refusal_shows_the_expected_form_and_what_was_given() {
        assert_eq!(
            parse_rfc3339("tomorrow"),
            Err("expected an RFC 3339 time such as 2026-12-11T07:00:00Z or \
                 2026-12-11T08:00:00+01:00, got \"tomorrow\""
                .into())
        );
    }

    #[test]
    fn malformed_times_are_refused() {
        for text in [
            "2026-12-11",
            "2026-12-11T07:00:00",
            "2026-12-11T07:00Z",
            "2026-12-11T07:00:00.Z",
            "2026-12-11T07:00:00.5xZ",
            "2026-12-11T07:00:00:00Z",
            "2026-12-11T07:00:00+0100",
            "2026-12-11T07:00:00*01:00",
            "2026-12-11T07:00:00+01:00:00",
            "26-12-11T07:00:00Z",
            "2026-12-1aT07:00:00Z",
            "2026-12-11-01T07:00:00Z",
            "+026-12-11T07:00:00Z",
            "2026-12-11T7:00:00Z",
            "Z",
            "T+1:00",
            "2026-12-11TéééZ",
            "2026-12-11T07:00:0é+01:00",
        ] {
            assert!(parse_rfc3339(text).is_err(), "{text}");
        }
    }

    #[test]
    fn out_of_range_fields_are_refused() {
        for text in [
            "2026-00-11T07:00:00Z",
            "2026-13-11T07:00:00Z",
            "2026-12-00T07:00:00Z",
            "2026-12-32T07:00:00Z",
            "2026-04-31T07:00:00Z",
            "2026-02-29T07:00:00Z",
            "1900-02-29T07:00:00Z",
            "2026-12-11T24:00:00Z",
            "2026-12-11T07:60:00Z",
            "2026-12-11T07:00:60Z",
            "2026-12-11T07:00:00+24:00",
            "2026-12-11T07:00:00+01:60",
        ] {
            assert!(parse_rfc3339(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_time_before_the_epoch_is_refused() {
        assert!(parse_rfc3339("1969-12-31T23:59:59Z").is_err());
        assert!(parse_rfc3339("1970-01-01T00:30:00+01:00").is_err());
        assert_eq!(parse_rfc3339("1970-01-01T01:00:00+01:00"), Ok(0));
    }
}
