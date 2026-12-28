use std::time::Duration;

use crate::error::ConfigError;

pub const MIN_RUNTIME_TIMEOUT: Duration = Duration::from_millis(10);
pub const MAX_RUNTIME_TIMEOUT: Duration = Duration::from_secs(600);

/// Parse a Go-style duration string and enforce the site `runtime_timeout`
/// range (10ms–10m).
pub fn parse_duration(raw: &str) -> Result<Duration, ConfigError> {
    let duration = parse_duration_unbounded(raw)?;
    if duration < MIN_RUNTIME_TIMEOUT || duration > MAX_RUNTIME_TIMEOUT {
        return Err(ConfigError::invalid(
            "runtime_timeout",
            format!("时长 {raw:?} 必须在 10ms–10m 之间"),
        ));
    }
    Ok(duration)
}

/// Parse a Go-style duration string (units `ms`, `s`, `m`, `h`, optional
/// decimals and bare `0`) without applying the site runtime range.
pub(crate) fn parse_duration_unbounded(raw: &str) -> Result<Duration, ConfigError> {
    let input = raw.trim();
    if input.is_empty() {
        return Err(ConfigError::invalid("duration", "时长不能为空"));
    }
    if input == "0" {
        return Ok(Duration::ZERO);
    }
    if input.starts_with('-') || input.starts_with('+') {
        return Err(ConfigError::invalid(
            "duration",
            format!("时长 {raw:?} 无效（不能带正负号）"),
        ));
    }

    let bytes = input.as_bytes();
    let mut index = 0usize;
    let mut total_nanos: u128 = 0;

    while index < bytes.len() {
        let number_start = index;
        let mut saw_digit = false;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            saw_digit = true;
            index += 1;
        }
        if !saw_digit {
            return Err(ConfigError::invalid(
                "duration",
                format!("时长 {raw:?} 无效"),
            ));
        }
        let int_part = &input[number_start..index];

        let mut frac_digits = 0usize;
        let mut frac_part = "0";
        if index < bytes.len() && bytes[index] == b'.' {
            index += 1;
            let frac_start = index;
            while index < bytes.len() && bytes[index].is_ascii_digit() {
                frac_digits += 1;
                index += 1;
            }
            if frac_digits == 0 {
                return Err(ConfigError::invalid(
                    "duration",
                    format!("时长 {raw:?} 无效"),
                ));
            }
            frac_part = &input[frac_start..index];
        }

        let unit_start = index;
        while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
            index += 1;
        }
        let unit = &input[unit_start..index];
        let unit_nanos: u128 = match unit {
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            "" => {
                return Err(ConfigError::invalid(
                    "duration",
                    format!("时长 {raw:?} 缺少单位"),
                ));
            }
            _ => {
                return Err(ConfigError::invalid(
                    "duration",
                    format!("时长 {raw:?} 包含不支持的单调单位 {unit:?}"),
                ));
            }
        };

        let int_value: u128 = int_part
            .parse()
            .map_err(|_| ConfigError::invalid("duration", format!("时长 {raw:?} 超出范围")))?;
        let mut component = int_value
            .checked_mul(unit_nanos)
            .ok_or_else(|| ConfigError::invalid("duration", format!("时长 {raw:?} 超出范围")))?;

        if frac_digits > 0 {
            // Only up to nanosecond precision is meaningful; ignore extra
            // fractional digits like Go's time.ParseDuration.
            let keep = frac_digits.min(9);
            let frac_value: u128 = frac_part[..keep]
                .parse()
                .map_err(|_| ConfigError::invalid("duration", format!("时长 {raw:?} 无效")))?;
            let scale = 10u128.pow(keep as u32);
            component = component
                .checked_add(frac_value * unit_nanos / scale)
                .ok_or_else(|| {
                    ConfigError::invalid("duration", format!("时长 {raw:?} 超出范围"))
                })?;
        }

        total_nanos = total_nanos
            .checked_add(component)
            .ok_or_else(|| ConfigError::invalid("duration", format!("时长 {raw:?} 超出范围")))?;
    }

    let secs = u64::try_from(total_nanos / 1_000_000_000)
        .map_err(|_| ConfigError::invalid("duration", format!("时长 {raw:?} 超出范围")))?;
    let nanos = (total_nanos % 1_000_000_000) as u32;
    Ok(Duration::new(secs, nanos))
}
