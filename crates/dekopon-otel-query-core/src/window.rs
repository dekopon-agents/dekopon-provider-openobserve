use std::fmt;

pub const MAX_WINDOW_SECONDS: u64 = 24 * 60 * 60;
pub const MAX_SEARCH_WINDOW_SECONDS: u64 = 7 * 24 * 60 * 60;
pub const AGGREGATE_WINDOW_SECONDS: u64 = 300;

pub const MIN_WINDOW_SECONDS: u64 = 1;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WindowError {
    Malformed(String),
    TooLong { seconds: u64, maximum: u64 },
    TooShort,
}

impl fmt::Display for WindowError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(value) => write!(
                formatter,
                "--since {value}: expected a duration like 30m, 24h, 7d (units s, m, h, d)"
            ),
            Self::TooLong { seconds, maximum } => write!(
                formatter,
                "--since is {seconds}s; the maximum window is {maximum}s ({}h)",
                maximum / 3_600
            ),
            Self::TooShort => formatter.write_str("--since must be at least 1s"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Window {
    start_us: u64,
    end_us: u64,
}

impl Window {
    #[must_use]
    pub fn ending_at(now_us: u64, seconds: u64) -> Self {
        Self {
            start_us: now_us.saturating_sub(seconds.saturating_mul(1_000_000)),
            end_us: now_us,
        }
    }

    #[must_use]
    pub fn between(start_us: u64, end_us: u64) -> Self {
        Self { start_us, end_us }
    }

    #[must_use]
    pub fn start_us(&self) -> u64 {
        self.start_us
    }

    #[must_use]
    pub fn end_us(&self) -> u64 {
        self.end_us
    }

    #[must_use]
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "sinceUs": self.start_us,
            "untilUs": self.end_us,
        })
    }
}

pub fn parse_since(value: &str, maximum: u64) -> Result<u64, WindowError> {
    let malformed = || WindowError::Malformed(value.to_owned());
    let (digits, unit) = value.split_at(value.len().saturating_sub(1));
    let multiplier = match unit {
        "s" => 1_u64,
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        _ => return Err(malformed()),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(malformed());
    }
    let seconds = digits
        .parse::<u64>()
        .map_err(|_| malformed())?
        .checked_mul(multiplier)
        .ok_or_else(malformed)?;
    if seconds < MIN_WINDOW_SECONDS {
        return Err(WindowError::TooShort);
    }
    if seconds > maximum {
        return Err(WindowError::TooLong { seconds, maximum });
    }
    Ok(seconds)
}

#[cfg(test)]
mod tests {
    use super::{MAX_SEARCH_WINDOW_SECONDS, MAX_WINDOW_SECONDS, Window, WindowError};

    fn parse_since(value: &str) -> Result<u64, WindowError> {
        super::parse_since(value, MAX_WINDOW_SECONDS)
    }

    #[test]
    fn a_search_reaches_seven_days_and_no_further() {
        let parse = |value| super::parse_since(value, MAX_SEARCH_WINDOW_SECONDS);
        assert_eq!(parse("7d"), Ok(604_800));
        let refused = parse("8d").unwrap_err().to_string();
        assert!(refused.contains("604800s (168h)"), "{refused}");
    }

    #[test]
    fn the_four_units_parse_and_nothing_else_does() {
        assert_eq!(parse_since("90s"), Ok(90));
        assert_eq!(parse_since("30m"), Ok(1_800));
        assert_eq!(parse_since("24h"), Ok(86_400));
        assert_eq!(parse_since("1d"), Ok(86_400));
        for bad in ["", "h", "24", "1.5h", "24H", "1h30m", "-1h", "24w", " 24h"] {
            assert!(
                matches!(parse_since(bad), Err(WindowError::Malformed(_))),
                "{bad} was accepted"
            );
        }
    }

    #[test]
    fn twenty_four_hours_is_the_ceiling_and_zero_is_the_floor() {
        assert_eq!(parse_since("24h"), Ok(MAX_WINDOW_SECONDS));
        assert_eq!(parse_since("1440m"), Ok(MAX_WINDOW_SECONDS));
        assert_eq!(
            parse_since("31d"),
            Err(WindowError::TooLong {
                seconds: 31 * 24 * 60 * 60,
                maximum: MAX_WINDOW_SECONDS
            })
        );
        assert_eq!(
            parse_since("721h"),
            Err(WindowError::TooLong {
                seconds: 721 * 60 * 60,
                maximum: MAX_WINDOW_SECONDS
            })
        );
        assert_eq!(parse_since("0s"), Err(WindowError::TooShort));
        assert!(
            parse_since("31d").unwrap_err().to_string().contains("24h"),
            "the refusal names the cap"
        );
    }

    #[test]
    fn the_window_resolves_to_microseconds() {
        let window = Window::ending_at(1_789_000_000_000_000, 86_400);
        assert_eq!(window.end_us(), 1_789_000_000_000_000);
        assert_eq!(window.start_us(), 1_788_913_600_000_000);
        assert_eq!(window.end_us() - window.start_us(), 86_400_000_000);
    }

    #[test]
    fn a_window_longer_than_the_clock_saturates_at_the_epoch() {
        assert_eq!(Window::ending_at(1_000, 86_400).start_us(), 0);
    }
}
