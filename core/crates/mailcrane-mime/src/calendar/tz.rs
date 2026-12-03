//! The UTC offset a VTIMEZONE (RFC 5545 §3.6.5) gives a wall-clock time.
//!
//! Only the rules real invites carry are read: observances with a DTSTART,
//! RDATEs, and a yearly RRULE that picks one day a year (`BYMONTH` with
//! `BYDAY=-1SU`, `2SU`, or `BYDAY=SU;BYMONTHDAY=8,…,14`, or `BYSETPOS`).
//! Anything else makes the zone unresolved, and the time is shown with its
//! TZID instead of a guessed offset.

use super::time::{days_in_month, parse_utc_offset, Date, LocalDateTime};
use super::Component;

/// One STANDARD or DAYLIGHT observance.
struct Observance {
    start: LocalDateTime,
    offset_from: i32,
    offset_to: i32,
    rule: Option<YearlyRule>,
    rdates: Vec<LocalDateTime>,
}

/// A yearly rule that picks one day in one month.
struct YearlyRule {
    month: u8,
    day: DayRule,
    until: Option<LocalDateTime>,
    /// UNTIL was written in UTC (`...Z`), as RFC 5545 §3.3.10 asks when
    /// DTSTART has a zone: compare onsets in UTC, not on the wall clock.
    until_utc: bool,
    count: Option<u32>,
}

enum DayRule {
    /// The same day of the month as DTSTART.
    MonthDay(u8),
    /// The `n`th weekday (0 = Sunday) of the month; negative counts from
    /// the end.
    Nth(i8, u8),
    /// The first of these days of the month that falls on the weekday.
    WeekdayIn(u8, Vec<u8>),
}

/// The offset in seconds east of UTC that `tz` gives the wall-clock time
/// `t`, or `None` if its rules can't be read.
pub(super) fn offset_at(tz: &Component, t: LocalDateTime) -> Option<i32> {
    let observances = tz
        .children
        .iter()
        .filter(|c| c.name == "STANDARD" || c.name == "DAYLIGHT")
        .map(observance)
        .collect::<Option<Vec<_>>>()?;
    let mut latest: Option<(LocalDateTime, i32)> = None;
    for obs in &observances {
        if let Some(onset) = latest_onset(obs, t) {
            if latest.is_none_or(|(at, _)| onset > at) {
                latest = Some((onset, obs.offset_to));
            }
        }
    }
    match latest {
        Some((_, offset)) => Some(offset),
        // Before every onset: the offset in force before the first one.
        None => observances
            .iter()
            .min_by_key(|o| o.start)
            .map(|o| o.offset_from),
    }
}

fn observance(c: &Component) -> Option<Observance> {
    let start = LocalDateTime::parse(c.value("DTSTART")?.trim())?;
    let offset_from = parse_utc_offset(c.value("TZOFFSETFROM")?.trim())?;
    let offset_to = parse_utc_offset(c.value("TZOFFSETTO")?.trim())?;
    let rule = match c.value("RRULE") {
        Some(r) => Some(yearly_rule(r, start)?),
        None => None,
    };
    let mut rdates = Vec::new();
    for p in c.props.iter().filter(|p| p.name == "RDATE") {
        for v in p.value.split(',') {
            rdates.push(LocalDateTime::parse(v.trim().trim_end_matches(['Z', 'z']))?);
        }
    }
    Some(Observance {
        start,
        offset_from,
        offset_to,
        rule,
        rdates,
    })
}

/// 0 = Sunday … 6 = Saturday.
fn weekday_code(code: &str) -> Option<u8> {
    Some(match code.to_ascii_uppercase().as_str() {
        "SU" => 0,
        "MO" => 1,
        "TU" => 2,
        "WE" => 3,
        "TH" => 4,
        "FR" => 5,
        "SA" => 6,
        _ => return None,
    })
}

fn yearly_rule(rule: &str, start: LocalDateTime) -> Option<YearlyRule> {
    let mut freq = None;
    let mut month = start.date.month;
    let mut byday: Option<(Option<i8>, u8)> = None;
    let mut monthdays: Vec<u8> = Vec::new();
    let mut setpos: Option<i8> = None;
    let mut until = None;
    let mut until_utc = false;
    let mut count = None;
    for part in rule.split(';').filter(|p| !p.is_empty()) {
        let (key, value) = part.split_once('=')?;
        let value = value.trim();
        match key.trim().to_ascii_uppercase().as_str() {
            "FREQ" => freq = Some(value.to_ascii_uppercase()),
            "INTERVAL" if value == "1" => {}
            "BYMONTH" => month = value.parse().ok().filter(|m| (1..=12).contains(m))?,
            "BYDAY" => {
                // One day only: `-1SU`, `2SU`, `SU`.
                let split = value.len().checked_sub(2)?;
                let (ordinal, code) = (value.get(..split)?, value.get(split..)?);
                let ordinal = match ordinal {
                    "" => None,
                    o => Some(
                        o.trim_start_matches('+')
                            .parse::<i8>()
                            .ok()
                            .filter(|n| *n != 0 && n.abs() <= 5)?,
                    ),
                };
                byday = Some((ordinal, weekday_code(code)?));
            }
            "BYMONTHDAY" => {
                for d in value.split(',') {
                    monthdays.push(d.trim().parse().ok().filter(|d| (1..=31).contains(d))?);
                }
            }
            "BYSETPOS" => {
                setpos = Some(
                    value
                        .parse()
                        .ok()
                        .filter(|n: &i8| *n != 0 && n.abs() <= 5)?,
                )
            }
            "UNTIL" => {
                let v = value.trim_end_matches(['Z', 'z']);
                until_utc = v.len() < value.len();
                until = Some(LocalDateTime::parse(v).or_else(|| {
                    Date::parse(v).map(|date| LocalDateTime {
                        date,
                        hour: 23,
                        minute: 59,
                        second: 59,
                    })
                })?);
            }
            "COUNT" => count = Some(value.parse().ok()?),
            "WKST" => {}
            _ => return None,
        }
    }
    if freq.as_deref() != Some("YEARLY") {
        return None;
    }
    let day = match (byday, setpos, monthdays.is_empty()) {
        (None, None, true) => DayRule::MonthDay(start.date.day),
        (Some((Some(n), wd)), None, true) => DayRule::Nth(n, wd),
        (Some((None, wd)), Some(n), true) => DayRule::Nth(n, wd),
        (Some((None, wd)), None, false) => DayRule::WeekdayIn(wd, monthdays),
        _ => return None,
    };
    Some(YearlyRule {
        month,
        day,
        until,
        until_utc,
        count,
    })
}

/// The day `rule` picks in `year`, if there is one.
fn day_in(year: u16, month: u8, rule: &DayRule) -> Option<Date> {
    let dim = days_in_month(i64::from(year), month);
    let day = match rule {
        DayRule::MonthDay(d) => *d,
        DayRule::Nth(n, wd) => {
            if *n > 0 {
                let first = Date::new(i64::from(year), month, 1)?.weekday();
                1 + (7 + wd - first) % 7 + 7 * (n.unsigned_abs() - 1)
            } else {
                let last = Date::new(i64::from(year), month, dim)?.weekday();
                let back = (7 + last - wd) % 7 + 7 * (n.unsigned_abs() - 1);
                dim.checked_sub(back)?
            }
        }
        DayRule::WeekdayIn(wd, days) => {
            let mut sorted: Vec<u8> = days.iter().copied().filter(|d| *d <= dim).collect();
            sorted.sort_unstable();
            sorted.into_iter().find(|d| {
                Date::new(i64::from(year), month, *d).is_some_and(|date| date.weekday() == *wd)
            })?
        }
    };
    Date::new(i64::from(year), month, day)
}

/// The observance's latest onset at or before `t`.
fn latest_onset(obs: &Observance, t: LocalDateTime) -> Option<LocalDateTime> {
    let mut best: Option<LocalDateTime> = None;
    let mut consider = |onset: LocalDateTime| {
        if onset <= t && best.is_none_or(|b| onset > b) {
            best = Some(onset);
        }
    };
    consider(obs.start);
    for r in &obs.rdates {
        consider(*r);
    }
    if let Some(rule) = &obs.rule {
        // A rule that stopped (UNTIL or COUNT) had its last onset in its last
        // year, not in t's: try the two years up to that one.
        let mut last = t.date.year;
        if let Some(u) = rule.until {
            last = last.min(u.date.year);
        }
        if let Some(n) = rule.count {
            let final_year = u32::from(obs.start.date.year).saturating_add(n.saturating_sub(1));
            last = last.min(u16::try_from(final_year).unwrap_or(u16::MAX));
        }
        for year in [last.saturating_sub(1), last] {
            if year < obs.start.date.year {
                continue;
            }
            let Some(date) = day_in(year, rule.month, &rule.day) else {
                continue;
            };
            let onset = LocalDateTime { date, ..obs.start };
            let within_count = rule
                .count
                .is_none_or(|n| u32::from(year - obs.start.date.year) < n);
            // The onset is on the wall clock of the offset in force before it.
            let within_until = rule.until.is_none_or(|u| {
                if rule.until_utc {
                    onset.seconds() - i64::from(obs.offset_from) <= u.seconds()
                } else {
                    onset <= u
                }
            });
            if onset >= obs.start && within_count && within_until {
                consider(onset);
            }
        }
    }
    best
}
