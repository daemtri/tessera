//! Five-field cron expression parsing and next-occurrence calculation.

use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

const SEARCH_DAYS: usize = 366 * 10;

#[derive(Debug, Clone)]
pub(crate) struct CronSchedule {
    minutes: [bool; 60],
    hours: [bool; 24],
    days: [bool; 32],
    months: [bool; 13],
    weekdays: [bool; 7],
    dom_restricted: bool,
    dow_restricted: bool,
}

impl CronSchedule {
    pub(crate) fn parse(expr: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(format!(
                "cron expression must have 5 fields, got {}",
                fields.len()
            ));
        }
        let mut minutes = [false; 60];
        for value in parse_field(fields[0], 0, 59)? {
            minutes[value as usize] = true;
        }
        let mut hours = [false; 24];
        for value in parse_field(fields[1], 0, 23)? {
            hours[value as usize] = true;
        }
        let mut days = [false; 32];
        for value in parse_field(fields[2], 1, 31)? {
            days[value as usize] = true;
        }
        let mut months = [false; 13];
        for value in parse_field(fields[3], 1, 12)? {
            months[value as usize] = true;
        }
        let mut weekdays = [false; 7];
        for value in parse_field(fields[4], 0, 7)? {
            weekdays[(value % 7) as usize] = true;
        }
        Ok(Self {
            minutes,
            hours,
            days,
            months,
            weekdays,
            dom_restricted: !fields[2].starts_with('*'),
            dow_restricted: !fields[4].starts_with('*'),
        })
    }

    pub(crate) fn next_after(&self, now: OffsetDateTime) -> Option<OffsetDateTime> {
        self.next_after_with_offset(now, |instant| UtcOffset::local_offset_at(instant).ok())
    }

    fn next_after_with_offset<F>(&self, now: OffsetDateTime, offset_at: F) -> Option<OffsetDateTime>
    where
        F: Fn(OffsetDateTime) -> Option<UtcOffset>,
    {
        let now_utc = now.to_offset(UtcOffset::UTC);
        let mut date = now.date();
        for _ in 0..SEARCH_DAYS {
            let month = u8::from(date.month()) as usize;
            if self.months[month] && self.day_matches(date) {
                let mut best: Option<OffsetDateTime> = None;
                for hour in 0..24u8 {
                    if !self.hours[hour as usize] {
                        continue;
                    }
                    for minute in 0..60u8 {
                        if !self.minutes[minute as usize] {
                            continue;
                        }
                        let time = Time::from_hms(hour, minute, 0).ok()?;
                        let local = PrimitiveDateTime::new(date, time);
                        for candidate in resolve_local(local, now.offset(), &offset_at) {
                            if candidate.to_offset(UtcOffset::UTC) > now_utc
                                && best.is_none_or(|current| candidate < current)
                            {
                                best = Some(candidate);
                            }
                        }
                    }
                }
                if let Some(candidate) = best {
                    return Some(candidate);
                }
            }
            date = date.next_day()?;
        }
        None
    }

    fn day_matches(&self, date: Date) -> bool {
        let dom_match = self.days[date.day() as usize];
        let dow_match = self.weekdays[date.weekday().number_days_from_sunday() as usize];
        if self.dom_restricted && self.dow_restricted {
            dom_match || dow_match
        } else {
            dom_match && dow_match
        }
    }
}

fn resolve_local<F>(
    local: PrimitiveDateTime,
    reference_offset: UtcOffset,
    offset_at: &F,
) -> Vec<OffsetDateTime>
where
    F: Fn(OffsetDateTime) -> Option<UtcOffset>,
{
    let utc_probe = local.assume_utc();
    let mut guesses = vec![reference_offset];
    for delta in [
        Duration::days(-2),
        Duration::days(-1),
        Duration::ZERO,
        Duration::days(1),
        Duration::days(2),
    ] {
        if let Some(instant) = utc_probe.checked_add(delta)
            && let Some(offset) = offset_at(instant)
            && !guesses.contains(&offset)
        {
            guesses.push(offset);
        }
    }
    let mut results = Vec::new();
    for guess in guesses {
        let first = local.assume_offset(guess);
        let Some(offset1) = offset_at(first.to_offset(UtcOffset::UTC)) else {
            continue;
        };
        let resolved = local.assume_offset(offset1);
        let Some(offset2) = offset_at(resolved.to_offset(UtcOffset::UTC)) else {
            continue;
        };
        if offset1 != offset2 {
            continue;
        }
        if !results.contains(&resolved) {
            results.push(resolved);
        }
    }
    results
}

fn parse_field(field: &str, min: u32, max: u32) -> Result<Vec<u32>, String> {
    if field.is_empty() {
        return Err("cron field is empty".to_string());
    }
    let mut values = Vec::new();
    for part in field.split(',') {
        if part.is_empty() {
            return Err(format!("cron field has empty list item: {field:?}"));
        }
        let (base, step_part) = match part.split_once('/') {
            Some((base, step)) => (base, Some(step)),
            None => (part, None),
        };
        let step = match step_part {
            Some(raw) => {
                let parsed = parse_number(raw)?;
                if parsed == 0 {
                    return Err(format!("cron step must be >= 1: {part:?}"));
                }
                parsed
            }
            None => 1,
        };
        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((a, b)) = base.split_once('-') {
            let start = parse_number(a)?;
            let end = parse_number(b)?;
            if start > end {
                return Err(format!("cron range start exceeds end: {part:?}"));
            }
            (start, end)
        } else {
            let value = parse_number(base)?;
            if step_part.is_some() {
                (value, max)
            } else {
                (value, value)
            }
        };
        if start < min || end > max {
            return Err(format!("cron value out of range {min}-{max}: {part:?}"));
        }
        let mut value = start;
        while value <= end {
            values.push(value);
            let Some(next) = value.checked_add(step) else {
                break;
            };
            value = next;
        }
    }
    if values.is_empty() {
        return Err(format!("cron field matched no values: {field:?}"));
    }
    Ok(values)
}

fn parse_number(raw: &str) -> Result<u32, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid cron number: {raw:?}"));
    }
    raw.parse::<u32>()
        .map_err(|_| format!("invalid cron number: {raw:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Month;

    fn dt(year: i32, month: Month, day: u8, hour: u8, minute: u8) -> OffsetDateTime {
        let date = Date::from_calendar_date(year, month, day).unwrap();
        let time = Time::from_hms(hour, minute, 0).unwrap();
        PrimitiveDateTime::new(date, time).assume_utc()
    }

    fn fixed_next(schedule: &CronSchedule, now: OffsetDateTime) -> Option<OffsetDateTime> {
        let offset = now.offset();
        schedule.next_after_with_offset(now, |_| Some(offset))
    }

    #[test]
    fn parses_fields_and_steps() {
        let schedule = CronSchedule::parse("*/15 0-5 1,15 * 1-5").unwrap();
        let next = fixed_next(&schedule, dt(2026, Month::January, 2, 10, 7)).unwrap();
        assert_eq!(next, dt(2026, Month::January, 5, 0, 0));

        let every_15 = CronSchedule::parse("*/15 * * * *").unwrap();
        let next = fixed_next(&every_15, dt(2026, Month::January, 2, 10, 7)).unwrap();
        assert_eq!(next, dt(2026, Month::January, 2, 10, 15));
    }

    #[test]
    fn vixie_day_or_weekday_and_sunday_seven() {
        let schedule = CronSchedule::parse("0 0 1 * 0").unwrap();
        let next = fixed_next(&schedule, dt(2026, Month::January, 2, 12, 0)).unwrap();
        assert_eq!(next, dt(2026, Month::January, 4, 0, 0));

        let sunday_seven = CronSchedule::parse("0 0 * * 7").unwrap();
        let next = fixed_next(&sunday_seven, dt(2026, Month::January, 2, 12, 0)).unwrap();
        assert_eq!(next, dt(2026, Month::January, 4, 0, 0));
    }

    #[test]
    fn tracks_dst_offset_changes_across_candidates() {
        let winter = UtcOffset::from_hms(-5, 0, 0).unwrap();
        let summer = UtcOffset::from_hms(-4, 0, 0).unwrap();

        // Spring forward: 2026-03-08 02:00 EST -> 03:00 EDT (07:00 UTC).
        let spring_transition = PrimitiveDateTime::new(
            Date::from_calendar_date(2026, Month::March, 8).unwrap(),
            Time::from_hms(7, 0, 0).unwrap(),
        )
        .assume_utc();
        let spring_lookup = move |instant: OffsetDateTime| {
            Some(if instant.to_offset(UtcOffset::UTC) >= spring_transition {
                summer
            } else {
                winter
            })
        };
        let schedule = CronSchedule::parse("0 3 * * *").unwrap();
        let now = PrimitiveDateTime::new(
            Date::from_calendar_date(2026, Month::March, 7).unwrap(),
            Time::from_hms(3, 30, 0).unwrap(),
        )
        .assume_offset(winter);
        let next = schedule.next_after_with_offset(now, spring_lookup).unwrap();
        let expected = PrimitiveDateTime::new(
            Date::from_calendar_date(2026, Month::March, 8).unwrap(),
            Time::from_hms(3, 0, 0).unwrap(),
        )
        .assume_offset(summer);
        assert_eq!(next.offset(), summer);
        assert_eq!(
            next.to_offset(UtcOffset::UTC),
            expected.to_offset(UtcOffset::UTC)
        );

        // Fall back: 2026-11-01 02:00 EDT -> 01:00 EST (06:00 UTC).
        let fall_transition = PrimitiveDateTime::new(
            Date::from_calendar_date(2026, Month::November, 1).unwrap(),
            Time::from_hms(6, 0, 0).unwrap(),
        )
        .assume_utc();
        let fall_lookup = move |instant: OffsetDateTime| {
            Some(if instant.to_offset(UtcOffset::UTC) >= fall_transition {
                winter
            } else {
                summer
            })
        };
        let now = PrimitiveDateTime::new(
            Date::from_calendar_date(2026, Month::October, 31).unwrap(),
            Time::from_hms(3, 30, 0).unwrap(),
        )
        .assume_offset(summer);
        let next = schedule.next_after_with_offset(now, fall_lookup).unwrap();
        let expected = PrimitiveDateTime::new(
            Date::from_calendar_date(2026, Month::November, 1).unwrap(),
            Time::from_hms(3, 0, 0).unwrap(),
        )
        .assume_offset(winter);
        assert_eq!(next.offset(), winter);
        assert_eq!(
            next.to_offset(UtcOffset::UTC),
            expected.to_offset(UtcOffset::UTC)
        );
    }

    #[test]
    fn rejects_invalid_expressions() {
        for expr in [
            "bad",
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * * 13 *",
            "* * * * 8",
            "5-3 * * * *",
            "*/0 * * * *",
            "1,,2 * * * *",
            "-1 * * * *",
        ] {
            assert!(CronSchedule::parse(expr).is_err(), "{expr}");
        }
    }
}
