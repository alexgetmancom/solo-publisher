//! When a publication goes out: slot buttons, typed times in the Studio's
//! zone, and the bounds every schedule must keep.

use std::sync::LazyLock;

use foundation::errors::StudioError;
use foundation::time::{Zone, format_zoned_clock, zoned_date_parts, zoned_slot};
use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use regex::Regex;

use crate::{Error, Result};

const MAX_SCHEDULE_AHEAD_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// The soonest a publication can be given. Delivery runs off the schedule, so
/// "now" is a timestamp a minute out rather than a second path to publication.
const IMMEDIATE_SCHEDULE_LEAD_MS: i64 = 60_000;

/// Resolves a slot-button clock (`HH:MM` in the configured zone) to today's
/// occurrence, or tomorrow's if today's has already passed.
pub fn publication_slot_time(clock: &str, zone: &Zone, now: Timestamp) -> Result<Timestamp> {
    let slot = |(year, month, day)| {
        zoned_slot(year, month, day, clock, zone).map_err(|error| Error::message(error.to_string()))
    };
    let today = zoned_date_parts(now, zone);
    let value = slot((today.year, today.month, today.day))?;
    if value > now {
        return Ok(value);
    }
    slot(calendar_date_after(today.year, today.month, today.day))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoScheduleDay {
    Weekday,
    Weekend,
}

impl VideoScheduleDay {
    fn of(date: Date) -> Self {
        match date.weekday() {
            Weekday::Saturday | Weekday::Sunday => Self::Weekend,
            _ => Self::Weekday,
        }
    }
}

fn local_date(at: Timestamp, zone: &Zone) -> Option<Date> {
    let parts = zoned_date_parts(at, zone);
    Date::new(parts.year as i16, parts.month as i8, parts.day as i8).ok()
}

/// One typical slot per day type. The median of recent local clocks is
/// resistant to one-off early uploads and late posts.
pub fn typical_video_slots(
    newest_first: &[Timestamp],
    zone: &Zone,
    now: Timestamp,
) -> Vec<(VideoScheduleDay, Timestamp)> {
    let Some(today) = local_date(now, zone) else {
        return Vec::new();
    };
    [VideoScheduleDay::Weekday, VideoScheduleDay::Weekend]
        .into_iter()
        .filter_map(|kind| {
            let mut clocks: Vec<_> = newest_first
                .iter()
                .copied()
                .filter(|&at| at <= now && local_date(at, zone).is_some_and(|date| VideoScheduleDay::of(date) == kind))
                .take(9)
                .map(|at| format_zoned_clock(at, zone))
                .collect();
            if clocks.len() < 3 {
                return None;
            }
            clocks.sort_unstable();
            let clock = &clocks[clocks.len() / 2];
            let mut date = today;
            for _ in 0..=7 {
                if VideoScheduleDay::of(date) == kind
                    && let Ok(at) = zoned_slot(date.year().into(), date.month().into(), date.day().into(), clock, zone)
                    && at > now
                {
                    return Some((kind, at));
                }
                date = date.tomorrow().ok()?;
            }
            None
        })
        .collect()
}

static WHITESPACE_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static CLOCK_ONLY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([0-9]{1,2}):([0-9]{2})$").unwrap());
static DATE_AND_CLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]{1,2})\.([0-9]{1,2})(?:\.([0-9]{4}))? ([0-9]{1,2}):([0-9]{2})$").unwrap());

fn parse_error() -> StudioError {
    StudioError::new("common.schedule-parse-error")
}

/// An operator's typed time: `HH:MM` (today, or tomorrow once it has passed)
/// or `DD.MM[.YYYY] HH:MM`, in the Studio's zone.
pub fn parse_manual_schedule(value: &str, zone: &Zone, now: Timestamp) -> std::result::Result<Timestamp, StudioError> {
    let input = WHITESPACE_RUN.replace_all(value.trim(), " ");
    let today = zoned_date_parts(now, zone);
    let number = |text: &str| text.parse::<i64>().expect("matched digits");
    if let Some(found) = CLOCK_ONLY.captures(&input) {
        let (hour, minute) = (number(&found[1]), number(&found[2]));
        if hour > 23 || minute > 59 {
            return Err(parse_error());
        }
        let clock = format!("{:0>2}:{}", &found[1], &found[2]);
        let candidate = parse_zoned_slot((today.year, today.month, today.day), &clock, zone)?;
        if candidate > now {
            return Ok(candidate);
        }
        return parse_zoned_slot(calendar_date_after(today.year, today.month, today.day), &clock, zone);
    }
    let found = DATE_AND_CLOCK.captures(&input).ok_or_else(parse_error)?;
    let year = found.get(3).map_or(today.year, |year| number(year.as_str()));
    let (month, day, hour, minute) = (
        number(&found[2]),
        number(&found[1]),
        number(&found[4]),
        number(&found[5]),
    );
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return Err(parse_error());
    }
    let clock = format!("{:0>2}:{}", &found[4], &found[5]);
    let candidate = parse_zoned_slot((year, month, day), &clock, zone)?;
    let parts = zoned_date_parts(candidate, zone);
    if parts.year != year || parts.month != month || parts.day != day {
        return Err(parse_error());
    }
    if found.get(3).is_none() && candidate <= now {
        return Err(StudioError::new("err.schedule-date-past"));
    }
    assert_future_schedule(candidate, now)?;
    Ok(candidate)
}

pub fn immediate_schedule_time(now: Timestamp) -> Timestamp {
    Timestamp::from_millisecond(now.as_millisecond() + IMMEDIATE_SCHEDULE_LEAD_MS).expect("instant within year ±9999")
}

pub fn is_immediate_schedule(value: Timestamp, now: Timestamp) -> bool {
    value.as_millisecond() - now.as_millisecond() <= IMMEDIATE_SCHEDULE_LEAD_MS
}

/// The application-level contract shared by post and video scheduling.
pub fn assert_future_schedule(value: Timestamp, now: Timestamp) -> std::result::Result<(), StudioError> {
    let ahead = value.as_millisecond() - now.as_millisecond();
    if ahead <= 0 {
        return Err(StudioError::new("err.schedule-time-past"));
    }
    if ahead > MAX_SCHEDULE_AHEAD_MS {
        return Err(StudioError::new("err.schedule-too-far"));
    }
    Ok(())
}

fn parse_zoned_slot(
    (year, month, day): (i64, i64, i64),
    clock: &str,
    zone: &Zone,
) -> std::result::Result<Timestamp, StudioError> {
    zoned_slot(year, month, day, clock, zone).map_err(|_| parse_error())
}

/// The calendar day after a date the zone produced.
fn calendar_date_after(year: i64, month: i64, day: i64) -> (i64, i64, i64) {
    let date = jiff::civil::Date::new(year as i16, month as i8, day as i8)
        .and_then(|date| date.tomorrow())
        .expect("a date the zone produced has a next day");
    (i64::from(date.year()), i64::from(date.month()), i64::from(date.day()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use foundation::time::parse_iso_instant;

    #[test]
    fn suggests_the_next_local_weekday_and_weekend_medians() {
        let zone = Zone::parse("Europe/Moscow").unwrap();
        let now = parse_iso_instant("2026-12-01T18:00:00Z").unwrap();
        let history: Vec<_> = [
            "2026-11-30T15:00:00Z",
            "2026-11-29T12:00:00Z",
            "2026-11-28T15:00:00Z",
            "2026-11-27T15:00:00Z",
            "2026-11-26T17:00:00Z",
            "2026-11-22T13:00:00Z",
        ]
        .into_iter()
        .map(|at| parse_iso_instant(at).unwrap())
        .collect();
        assert_eq!(
            typical_video_slots(&history, &zone, now),
            [
                (
                    VideoScheduleDay::Weekday,
                    parse_iso_instant("2026-12-02T15:00:00Z").unwrap()
                ),
                (
                    VideoScheduleDay::Weekend,
                    parse_iso_instant("2026-12-05T13:00:00Z").unwrap()
                ),
            ]
        );
        assert!(typical_video_slots(&history[..4], &zone, now).is_empty());
    }
}
