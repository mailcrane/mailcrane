//! Dates and times as iCalendar writes them (RFC 5545 §3.3.4, §3.3.5,
//! §3.3.6), with the arithmetic the time-zone rules need. Everything is
//! checked: a date outside years 1–9999 or a day that doesn't exist is an
//! error, never a panic.

/// Seconds in a day.
pub(crate) const DAY: i64 = 86_400;

/// A calendar date, proleptic Gregorian, years 1–9999.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

/// A wall-clock date and time with no zone attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalDateTime {
    pub date: Date,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl std::fmt::Display for Date {
    /// `2026-12-03` (ISO 8601).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl std::fmt::Display for LocalDateTime {
    /// `2026-12-03T09:00:00` (ISO 8601, no zone).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}T{:02}:{:02}:{:02}",
            self.date, self.hour, self.minute, self.second
        )
    }
}

pub(crate) fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub(crate) fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

impl Date {
    /// A date, if it exists and its year is 1–9999.
    pub fn new(year: i64, month: u8, day: u8) -> Option<Self> {
        if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
            return None;
        }
        if day == 0 || day > days_in_month(year, month) {
            return None;
        }
        Some(Self {
            year: u16::try_from(year).ok()?,
            month,
            day,
        })
    }

    /// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
    pub(crate) fn days(self) -> i64 {
        let y = i64::from(self.year) - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let m = i64::from(self.month);
        let mp = if m > 2 { m - 3 } else { m + 9 };
        let doy = (153 * mp + 2) / 5 + i64::from(self.day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    /// The date `days` after 1970-01-01, if its year is 1–9999.
    pub(crate) fn from_days(days: i64) -> Option<Self> {
        // Years 1–9999 are about ±3.6 million days; refuse anything far
        // outside before the arithmetic can overflow.
        if !(-800_000..=3_000_000).contains(&days) {
            return None;
        }
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        Self::new(y, u8::try_from(m).ok()?, u8::try_from(d).ok()?)
    }

    /// 0 = Sunday … 6 = Saturday. 1970-01-01 was a Thursday.
    pub(crate) fn weekday(self) -> u8 {
        u8::try_from((self.days() + 4).rem_euclid(7)).unwrap_or(0)
    }

    /// `YYYYMMDD` (RFC 5545 §3.3.4).
    pub(crate) fn parse(s: &str) -> Option<Self> {
        if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let year = s.get(0..4)?.parse().ok()?;
        let month = s.get(4..6)?.parse().ok()?;
        let day = s.get(6..8)?.parse().ok()?;
        Self::new(year, month, day)
    }
}

impl LocalDateTime {
    /// Seconds since 1970-01-01T00:00:00 on the same wall clock.
    pub(crate) fn seconds(self) -> i64 {
        self.date.days() * DAY
            + i64::from(self.hour) * 3600
            + i64::from(self.minute) * 60
            + i64::from(self.second)
    }

    /// The wall-clock time `secs` after 1970-01-01T00:00:00, if its year is
    /// 1–9999.
    pub(crate) fn from_seconds(secs: i64) -> Option<Self> {
        let date = Date::from_days(secs.div_euclid(DAY))?;
        let rem = secs.rem_euclid(DAY);
        Some(Self {
            date,
            hour: u8::try_from(rem / 3600).ok()?,
            minute: u8::try_from(rem % 3600 / 60).ok()?,
            second: u8::try_from(rem % 60).ok()?,
        })
    }

    /// `YYYYMMDDTHHMMSS` (RFC 5545 §3.3.5), without a trailing `Z`. A leap
    /// second (60) is read as 59.
    pub(crate) fn parse(s: &str) -> Option<Self> {
        let (date, time) = s.split_once(['T', 't'])?;
        let date = Date::parse(date)?;
        if time.len() != 6 || !time.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let hour: u8 = time.get(0..2)?.parse().ok()?;
        let minute: u8 = time.get(2..4)?.parse().ok()?;
        let second: u8 = time.get(4..6)?.parse().ok()?;
        if hour > 23 || minute > 59 || second > 60 {
            return None;
        }
        Some(Self {
            date,
            hour,
            minute,
            second: second.min(59),
        })
    }
}

/// A `DURATION` (RFC 5545 §3.3.6). Weeks and days are nominal: they move
/// the wall clock, whatever a DST change does that day. Hours, minutes and
/// seconds are exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Duration {
    /// Whole days (a week is 7), negative for a negative duration.
    pub(crate) days: i64,
    /// Exact seconds, with the same sign as `days`.
    pub(crate) seconds: i64,
}

impl Duration {
    /// Both parts in seconds, counting a day as 86 400.
    #[cfg(test)]
    pub(crate) fn total(self) -> i64 {
        self.days * DAY + self.seconds
    }
}

/// A `DURATION` value (RFC 5545 §3.3.6): `P1D`, `PT1H30M`, `-PT15M`, `P2W`.
/// `None` if malformed or absurdly long (over 100 years).
pub(crate) fn parse_duration(s: &str) -> Option<Duration> {
    let (negative, rest) = match s.as_bytes().first()? {
        b'-' => (true, s.get(1..)?),
        b'+' => (false, s.get(1..)?),
        _ => (false, s),
    };
    let rest = rest.strip_prefix(['P', 'p'])?;
    let mut days: i64 = 0;
    let mut seconds: i64 = 0;
    let mut number: Option<i64> = None;
    let mut in_time = false;
    let mut any = false;
    for c in rest.chars() {
        match c.to_ascii_uppercase() {
            d @ '0'..='9' => {
                let digit = i64::from(u32::from(d) - u32::from('0'));
                number = Some(number.unwrap_or(0).checked_mul(10)?.checked_add(digit)?);
                if number? > 10_000_000_000 {
                    return None;
                }
            }
            'T' if !in_time && number.is_none() => in_time = true,
            unit => {
                let n = number.take()?;
                let (part, scale) = match (unit, in_time) {
                    ('W', false) => (&mut days, 7),
                    ('D', false) => (&mut days, 1),
                    ('H', true) => (&mut seconds, 3600),
                    ('M', true) => (&mut seconds, 60),
                    ('S', true) => (&mut seconds, 1),
                    _ => return None,
                };
                *part = part.checked_add(n.checked_mul(scale)?)?;
                any = true;
            }
        }
    }
    let total = days.checked_mul(DAY)?.checked_add(seconds)?;
    if number.is_some() || !any || total > 100 * 366 * DAY {
        return None;
    }
    let sign = if negative { -1 } else { 1 };
    Some(Duration {
        days: sign * days,
        seconds: sign * seconds,
    })
}

/// A UTC offset such as `+0100`, `-0500` or `+053000` (RFC 5545 §3.3.14),
/// in seconds. `None` if malformed or beyond ±14:00, the widest offset in
/// use (spec #263: anything wider is "time zone not given").
pub(crate) fn parse_utc_offset(s: &str) -> Option<i32> {
    let sign = match s.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits = s.get(1..)?;
    if !(digits.len() == 4 || digits.len() == 6) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let hours: i32 = digits.get(0..2)?.parse().ok()?;
    let minutes: i32 = digits.get(2..4)?.parse().ok()?;
    let seconds: i32 = match digits.get(4..6) {
        Some(sec) if !sec.is_empty() => sec.parse().ok()?,
        _ => 0,
    };
    if minutes > 59 || seconds > 59 {
        return None;
    }
    let total = hours * 3600 + minutes * 60 + seconds;
    if total > 14 * 3600 {
        return None;
    }
    Some(sign * total)
}
