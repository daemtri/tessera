//! Five-field cron expression parsing and next-occurrence calculation.

use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time};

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
        let truncated = now.replace_nanosecond(0).ok()?;
        let start = truncated.replace_second(0).ok()? + Duration::minutes(1);
        let offset = now.offset();
        let mut date = start.date();
        for _ in 0..SEARCH_DAYS {
            let month = u8::from(date.month()) as usize;
            if self.months[month] && self.day_matches(date) {
                for hour in 0..24u8 {
                    if !self.hours[hour as usize] {
                        continue;
                    }
                    for minute in 0..60u8 {
                        if !self.minutes[minute as usize] {
                            continue;
                        }
                        let time = Time::from_hms(hour, minute, 0).ok()?;
                        let candidate = PrimitiveDateTime::new(date, time).assume_offset(offset);
                        if candidate >= start {
                            return Some(candidate);
                        }
                    }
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

    #[test]
    fn parses_fields_and_steps() {
        let schedule = CronSchedule::parse("*/15 0-5 1,15 * 1-5").unwrap();
        let next = schedule
            .next_after(dt(2026, Month::January, 2, 10, 7))
            .unwrap();
        assert_eq!(next, dt(2026, Month::January, 5, 0, 0));

        let every_15 = CronSchedule::parse("*/15 * * * *").unwrap();
        let next = every_15
            .next_after(dt(2026, Month::January, 2, 10, 7))
            .unwrap();
        assert_eq!(next, dt(2026, Month::January, 2, 10, 15));
    }

    #[test]
    fn vixie_day_or_weekday_and_sunday_seven() {
        let schedule = CronSchedule::parse("0 0 1 * 0").unwrap();
        let next = schedule
            .next_after(dt(2026, Month::January, 2, 12, 0))
            .unwrap();
        assert_eq!(next, dt(2026, Month::January, 4, 0, 0));

        let sunday_seven = CronSchedule::parse("0 0 * * 7").unwrap();
        let next = sunday_seven
            .next_after(dt(2026, Month::January, 2, 12, 0))
            .unwrap();
        assert_eq!(next, dt(2026, Month::January, 4, 0, 0));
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
