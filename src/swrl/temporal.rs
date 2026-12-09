use crate::error::Error;
use crate::ontology::Literal;
use crate::swrl::SWRLValue;
use crate::time::{
    format_civil_datetime, format_civil_time, format_rfc3339_utc, has_leap_second, parse_rfc3339,
};
use iso8601_duration::Duration as IsoDuration;
use jiff::{
    SignedDuration, Zoned,
    civil::{Date, DateTime as CivilDateTime, Time},
    tz::TimeZone,
};
use std::str::FromStr;
use thiserror::Error as ThisError;

/// jiff reports calendar components as `i8`; widen them to the public `u32`
/// API (negative values cannot occur and map to zero, as before).
fn as_u32(value: i8) -> u32 {
    u32::try_from(value).unwrap_or(0)
}

/// Represents temporal values used in SWRL date/time built-ins.
///
/// Payload types are jiff-based since the chrono → jiff migration (public API
/// change; recorded by the product owner as a release-note decision).
#[derive(Debug, Clone, PartialEq)]
pub enum TemporalValue {
    /// Date without time (e.g., 2023-12-25)
    Date(Date),
    /// Time without date (e.g., 14:30:00)
    Time(Time),
    /// `DateTime` without timezone (e.g., 2023-12-25T14:30:00)
    DateTime(CivilDateTime),
    /// `DateTime` with timezone (e.g., 2023-12-25T14:30:00Z), normalised to UTC
    DateTimeWithTz(Zoned),
    /// Year-month duration (e.g., P1Y2M)
    YearMonthDuration(IsoDuration),
    /// Day-time duration (e.g., P1DT2H30M)
    DayTimeDuration(SignedDuration),
    /// Year only (e.g., 2023)
    GYear(i32),
    /// Year and month (e.g., 2023-12)
    GYearMonth(i32, u32),
    /// Month and day (e.g., --12-25)
    GMonthDay(u32, u32),
    /// Month only (e.g., --12)
    GMonth(u32),
    /// Day only (e.g., ---25)
    GDay(u32),
}

/// Errors that can occur during temporal operations
#[derive(ThisError, Debug)]
pub enum TemporalError {
    #[error("Invalid date format: {0}")]
    InvalidDateFormat(String),
    #[error("Invalid time format: {0}")]
    InvalidTimeFormat(String),
    #[error("Invalid duration format: {0}")]
    InvalidDurationFormat(String),
    #[error("Arithmetic overflow in temporal operation")]
    ArithmeticOverflow,
    #[error("Invalid timezone: {0}")]
    InvalidTimezone(String),
    #[error("Unsupported temporal operation: {0}")]
    UnsupportedOperation(String),
}

impl From<TemporalError> for Error {
    fn from(err: TemporalError) -> Self {
        Error::reasoning(format!("Temporal error: {err}"))
    }
}

impl PartialOrd for TemporalValue {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self, other) {
            // DateTime comparisons
            (TemporalValue::DateTime(dt1), TemporalValue::DateTime(dt2)) => dt1.partial_cmp(dt2),

            // Date comparisons
            (TemporalValue::Date(d1), TemporalValue::Date(d2)) => d1.partial_cmp(d2),

            // Time comparisons
            (TemporalValue::Time(t1), TemporalValue::Time(t2)) => t1.partial_cmp(t2),

            // For durations, we'll convert to total seconds for comparison
            (TemporalValue::DayTimeDuration(_), TemporalValue::DayTimeDuration(_)) => {
                let seconds1 = self.to_total_seconds();
                let seconds2 = other.to_total_seconds();
                seconds1.partial_cmp(&seconds2)
            }

            (TemporalValue::YearMonthDuration(_), TemporalValue::YearMonthDuration(_)) => {
                let months1 = self.to_total_months();
                let months2 = other.to_total_months();
                months1.partial_cmp(&months2)
            }

            // Cross-type comparisons
            (TemporalValue::DateTime(dt), TemporalValue::Date(d)) => {
                let dt_date = dt.date();
                dt_date.partial_cmp(d)
            }
            (TemporalValue::Date(d), TemporalValue::DateTime(dt)) => {
                let dt_date = dt.date();
                d.partial_cmp(&dt_date)
            }

            // For other cross-type comparisons, return None (incomparable)
            _ => None,
        }
    }
}

impl TemporalValue {
    /// Convert duration to total seconds (for comparison purposes)
    fn to_total_seconds(&self) -> f64 {
        match self {
            TemporalValue::DayTimeDuration(duration) => duration.as_secs() as f64,
            _ => 0.0,
        }
    }

    /// Convert duration to total months (for comparison purposes)
    fn to_total_months(&self) -> i32 {
        match self {
            TemporalValue::YearMonthDuration(duration) => {
                let mut total_months = 0;

                // Years (convert f32 to i32)
                if duration.year > 0.0 {
                    total_months += (duration.year * 12.0) as i32;
                }

                // Months (convert f32 to i32)
                if duration.month > 0.0 {
                    total_months += duration.month as i32;
                }

                total_months
            }
            _ => 0,
        }
    }

    /// Parse a temporal value from a literal
    pub fn from_literal(literal: &Literal) -> Result<Self, TemporalError> {
        let value = &literal.value;
        let datatype = literal
            .datatype
            .as_ref()
            .ok_or_else(|| TemporalError::InvalidDateFormat("No datatype specified".to_string()))?;

        match datatype.as_str() {
            "http://www.w3.org/2001/XMLSchema#date" => Self::parse_date(value),
            "http://www.w3.org/2001/XMLSchema#time" => Self::parse_time(value),
            "http://www.w3.org/2001/XMLSchema#dateTime" => Self::parse_datetime(value),
            "http://www.w3.org/2001/XMLSchema#duration" => Self::parse_duration(value),
            "http://www.w3.org/2001/XMLSchema#dayTimeDuration" => {
                Self::parse_day_time_duration(value)
            }
            "http://www.w3.org/2001/XMLSchema#yearMonthDuration" => {
                Self::parse_year_month_duration(value)
            }
            "http://www.w3.org/2001/XMLSchema#gYear" => Self::parse_gyear(value),
            "http://www.w3.org/2001/XMLSchema#gYearMonth" => Self::parse_gyear_month(value),
            "http://www.w3.org/2001/XMLSchema#gMonthDay" => Self::parse_gmonth_day(value),
            "http://www.w3.org/2001/XMLSchema#gMonth" => Self::parse_gmonth(value),
            "http://www.w3.org/2001/XMLSchema#gDay" => Self::parse_gday(value),
            _ => Err(TemporalError::UnsupportedOperation(format!(
                "Unsupported temporal datatype: {datatype}"
            ))),
        }
    }

    /// Parse date from string
    fn parse_date(value: &str) -> Result<Self, TemporalError> {
        Date::strptime("%Y-%m-%d", value)
            .map(TemporalValue::Date)
            .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))
    }

    /// Parse time from string
    fn parse_time(value: &str) -> Result<Self, TemporalError> {
        // XSD leap seconds unsupported after the migration: fail closed
        // instead of folding `:60` into `:59`.
        if has_leap_second(value) {
            return Err(TemporalError::InvalidTimeFormat(value.to_string()));
        }
        Time::strptime("%H:%M:%S%.f", value)
            .or_else(|_| Time::strptime("%H:%M:%S", value))
            .or_else(|_| Time::strptime("%H:%M", value))
            .map(TemporalValue::Time)
            .map_err(|e| TemporalError::InvalidTimeFormat(format!("{value}: {e}")))
    }

    /// Parse datetime from string
    fn parse_datetime(value: &str) -> Result<Self, TemporalError> {
        // XSD leap seconds unsupported after the migration: `:60` would be
        // folded to `:59` and silently equate two distinct instants.
        if has_leap_second(value) {
            return Err(TemporalError::InvalidDateFormat(value.to_string()));
        }
        // Try to detect timezone
        if Self::has_timezone(value) {
            // Parse with timezone and normalise the instant to UTC, exactly as
            // the former `with_timezone(FixedOffset::east_opt(0))` did.
            let dt = parse_rfc3339(value)
                .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))?;
            Ok(TemporalValue::DateTimeWithTz(
                dt.with_time_zone(TimeZone::UTC),
            ))
        } else {
            // Parse without timezone. The old `FromStr` accepted a fractional
            // `T`-separated timestamp but rejected a space separator.
            CivilDateTime::strptime("%Y-%m-%dT%H:%M:%S%.f", value)
                .or_else(|_| CivilDateTime::strptime("%Y-%m-%dT%H:%M:%S", value))
                .map(TemporalValue::DateTime)
                .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))
        }
    }

    /// Check if a datetime string has timezone information
    fn has_timezone(value: &str) -> bool {
        // Byte access avoids slicing through a multi-byte UTF-8 character:
        // untrusted ontology literals must yield a verdict, never a panic.
        value
            .as_bytes()
            .get(19)
            .is_some_and(|b| matches!(b, b'Z' | b'+' | b'-'))
    }

    /// Parse duration from string
    fn parse_duration(value: &str) -> Result<Self, TemporalError> {
        // Try to parse as ISO 8601 duration first
        if let Ok(iso_duration) = IsoDuration::from_str(value) {
            // Determine if it's a year-month or day-time duration
            if iso_duration.year > 0.0 || iso_duration.month > 0.0 {
                Ok(TemporalValue::YearMonthDuration(iso_duration))
            } else {
                // Convert to an exact signed duration
                let mut total_seconds = 0i64;

                if iso_duration.day > 0.0 {
                    total_seconds += (iso_duration.day * 24.0 * 3600.0) as i64;
                }
                if iso_duration.hour > 0.0 {
                    total_seconds += (iso_duration.hour * 3600.0) as i64;
                }
                if iso_duration.minute > 0.0 {
                    total_seconds += (iso_duration.minute * 60.0) as i64;
                }
                if iso_duration.second > 0.0 {
                    total_seconds += iso_duration.second as i64;
                }

                Ok(TemporalValue::DayTimeDuration(SignedDuration::new(
                    total_seconds,
                    0,
                )))
            }
        } else {
            Err(TemporalError::InvalidDurationFormat(value.to_string()))
        }
    }

    /// Parse day-time duration from string
    fn parse_day_time_duration(value: &str) -> Result<Self, TemporalError> {
        let iso_duration = IsoDuration::from_str(value)
            .map_err(|e| TemporalError::InvalidDurationFormat(format!("{value}: {e:?}")))?;

        // Convert to an exact signed duration
        let mut total_seconds = 0i64;

        if iso_duration.day > 0.0 {
            total_seconds += (iso_duration.day * 24.0 * 3600.0) as i64;
        }
        if iso_duration.hour > 0.0 {
            total_seconds += (iso_duration.hour * 3600.0) as i64;
        }
        if iso_duration.minute > 0.0 {
            total_seconds += (iso_duration.minute * 60.0) as i64;
        }
        if iso_duration.second > 0.0 {
            total_seconds += iso_duration.second as i64;
        }

        Ok(TemporalValue::DayTimeDuration(SignedDuration::new(
            total_seconds,
            0,
        )))
    }

    /// Parse year-month duration from string
    fn parse_year_month_duration(value: &str) -> Result<Self, TemporalError> {
        IsoDuration::from_str(value)
            .map(TemporalValue::YearMonthDuration)
            .map_err(|e| TemporalError::InvalidDurationFormat(format!("{value}: {e:?}")))
    }

    /// Parse gYear from string
    fn parse_gyear(value: &str) -> Result<Self, TemporalError> {
        value
            .parse::<i32>()
            .map(TemporalValue::GYear)
            .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))
    }

    /// Parse gYearMonth from string  
    fn parse_gyear_month(value: &str) -> Result<Self, TemporalError> {
        let parts: Vec<&str> = value.split('-').collect();
        if parts.len() != 2 {
            return Err(TemporalError::InvalidDateFormat(value.to_string()));
        }

        let year = parts[0]
            .parse::<i32>()
            .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))?;
        let month = parts[1]
            .parse::<u32>()
            .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))?;

        Ok(TemporalValue::GYearMonth(year, month))
    }

    /// Parse gMonthDay from string
    fn parse_gmonth_day(value: &str) -> Result<Self, TemporalError> {
        if !value.starts_with("--") {
            return Err(TemporalError::InvalidDateFormat(value.to_string()));
        }

        let value = &value[2..]; // Remove --
        let parts: Vec<&str> = value.split('-').collect();
        if parts.len() != 2 {
            return Err(TemporalError::InvalidDateFormat(value.to_string()));
        }

        let month = parts[0]
            .parse::<u32>()
            .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))?;
        let day = parts[1]
            .parse::<u32>()
            .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))?;

        Ok(TemporalValue::GMonthDay(month, day))
    }

    /// Parse gMonth from string
    fn parse_gmonth(value: &str) -> Result<Self, TemporalError> {
        if !value.starts_with("--") {
            return Err(TemporalError::InvalidDateFormat(value.to_string()));
        }

        let month_str = &value[2..];
        let month = month_str
            .parse::<u32>()
            .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))?;

        Ok(TemporalValue::GMonth(month))
    }

    /// Parse gDay from string
    fn parse_gday(value: &str) -> Result<Self, TemporalError> {
        if !value.starts_with("---") {
            return Err(TemporalError::InvalidDateFormat(value.to_string()));
        }

        let day_str = &value[3..];
        let day = day_str
            .parse::<u32>()
            .map_err(|e| TemporalError::InvalidDateFormat(format!("{value}: {e}")))?;

        Ok(TemporalValue::GDay(day))
    }

    /// Convert `TemporalValue` to `SWRLValue`
    #[must_use]
    pub fn to_swrl_value(&self) -> SWRLValue {
        match self {
            TemporalValue::Date(date) => SWRLValue::String(date.to_string()),
            TemporalValue::Time(time) => SWRLValue::String(format_civil_time(*time)),
            TemporalValue::DateTime(dt) => SWRLValue::String(format_civil_datetime(*dt)),
            TemporalValue::DateTimeWithTz(dt) => {
                SWRLValue::String(format_rfc3339_utc(dt.timestamp()))
            }
            TemporalValue::DayTimeDuration(duration) => {
                SWRLValue::String(format!("PT{}S", duration.as_secs()))
            }
            TemporalValue::YearMonthDuration(duration) => SWRLValue::String(duration.to_string()),
            TemporalValue::GYear(year) => SWRLValue::String(year.to_string()),
            TemporalValue::GYearMonth(year, month) => {
                SWRLValue::String(format!("{year:04}-{month:02}"))
            }
            TemporalValue::GMonthDay(month, day) => {
                SWRLValue::String(format!("--{month:02}-{day:02}"))
            }
            TemporalValue::GMonth(month) => SWRLValue::String(format!("--{month:02}")),
            TemporalValue::GDay(day) => SWRLValue::String(format!("---{day:02}")),
        }
    }

    /// Convert from `SWRLValue`
    pub fn from_swrl_value(value: &SWRLValue) -> Result<Self, TemporalError> {
        match value {
            SWRLValue::String(s) => {
                // Try to parse as different temporal types
                Self::parse_datetime(s)
                    .or_else(|_| Self::parse_date(s))
                    .or_else(|_| Self::parse_time(s))
                    .or_else(|_| Self::parse_duration(s))
            }
            SWRLValue::Literal(literal) => Self::from_literal(literal),
            _ => Err(TemporalError::UnsupportedOperation(
                "Cannot convert to temporal value".to_string(),
            )),
        }
    }

    /// Get year component
    #[must_use]
    pub fn year(&self) -> Option<i32> {
        match self {
            TemporalValue::Date(date) => Some(i32::from(date.year())),
            TemporalValue::DateTime(dt) => Some(i32::from(dt.year())),
            TemporalValue::DateTimeWithTz(dt) => Some(i32::from(dt.datetime().year())),
            TemporalValue::GYear(year) => Some(*year),
            TemporalValue::GYearMonth(year, _) => Some(*year),
            _ => None,
        }
    }

    /// Get month component (jiff's `month()` is an `i8`; widen it to `u32`)
    #[must_use]
    pub fn month(&self) -> Option<u32> {
        match self {
            TemporalValue::Date(date) => Some(as_u32(date.month())),
            TemporalValue::DateTime(dt) => Some(as_u32(dt.month())),
            TemporalValue::DateTimeWithTz(dt) => Some(as_u32(dt.datetime().month())),
            TemporalValue::GYearMonth(_, month) => Some(*month),
            TemporalValue::GMonthDay(month, _) => Some(*month),
            TemporalValue::GMonth(month) => Some(*month),
            _ => None,
        }
    }

    /// Get day component
    #[must_use]
    pub fn day(&self) -> Option<u32> {
        match self {
            TemporalValue::Date(date) => Some(as_u32(date.day())),
            TemporalValue::DateTime(dt) => Some(as_u32(dt.day())),
            TemporalValue::DateTimeWithTz(dt) => Some(as_u32(dt.datetime().day())),
            TemporalValue::GMonthDay(_, day) => Some(*day),
            TemporalValue::GDay(day) => Some(*day),
            _ => None,
        }
    }

    /// Get hour component
    #[must_use]
    pub fn hour(&self) -> Option<u32> {
        match self {
            TemporalValue::Time(time) => Some(as_u32(time.hour())),
            TemporalValue::DateTime(dt) => Some(as_u32(dt.hour())),
            TemporalValue::DateTimeWithTz(dt) => Some(as_u32(dt.datetime().hour())),
            _ => None,
        }
    }

    /// Get minute component
    #[must_use]
    pub fn minute(&self) -> Option<u32> {
        match self {
            TemporalValue::Time(time) => Some(as_u32(time.minute())),
            TemporalValue::DateTime(dt) => Some(as_u32(dt.minute())),
            TemporalValue::DateTimeWithTz(dt) => Some(as_u32(dt.datetime().minute())),
            _ => None,
        }
    }

    /// Get second component
    #[must_use]
    pub fn second(&self) -> Option<u32> {
        match self {
            TemporalValue::Time(time) => Some(as_u32(time.second())),
            TemporalValue::DateTime(dt) => Some(as_u32(dt.second())),
            TemporalValue::DateTimeWithTz(dt) => Some(as_u32(dt.datetime().second())),
            _ => None,
        }
    }

    /// Add a duration to this temporal value
    pub fn add_duration(&self, duration: &TemporalValue) -> Result<TemporalValue, TemporalError> {
        match (self, duration) {
            (TemporalValue::DateTime(dt), TemporalValue::DayTimeDuration(dur)) => dt
                .checked_add(*dur)
                .map(TemporalValue::DateTime)
                .map_err(|_| TemporalError::ArithmeticOverflow),
            (TemporalValue::Date(date), TemporalValue::DayTimeDuration(dur)) => {
                let midnight = Time::new(0, 0, 0, 0).map_err(|_| {
                    TemporalError::InvalidDateFormat(
                        "Failed to convert date to datetime".to_string(),
                    )
                })?;
                date.to_datetime(midnight)
                    .checked_add(*dur)
                    .map(|dt| TemporalValue::Date(dt.date()))
                    .map_err(|_| TemporalError::ArithmeticOverflow)
            }
            _ => Err(TemporalError::UnsupportedOperation(
                "Unsupported duration addition".to_string(),
            )),
        }
    }

    /// Subtract a duration from this temporal value
    pub fn subtract_duration(
        &self,
        duration: &TemporalValue,
    ) -> Result<TemporalValue, TemporalError> {
        match (self, duration) {
            (TemporalValue::DateTime(dt), TemporalValue::DayTimeDuration(dur)) => dt
                .checked_sub(*dur)
                .map(TemporalValue::DateTime)
                .map_err(|_| TemporalError::ArithmeticOverflow),
            (TemporalValue::Date(date), TemporalValue::DayTimeDuration(dur)) => {
                let midnight = Time::new(0, 0, 0, 0).map_err(|_| {
                    TemporalError::InvalidDateFormat(
                        "Failed to convert date to datetime".to_string(),
                    )
                })?;
                date.to_datetime(midnight)
                    .checked_sub(*dur)
                    .map(|dt| TemporalValue::Date(dt.date()))
                    .map_err(|_| TemporalError::ArithmeticOverflow)
            }
            _ => Err(TemporalError::UnsupportedOperation(
                "Unsupported duration subtraction".to_string(),
            )),
        }
    }
}

pub mod utils {
    use super::{TemporalError, TemporalValue};

    /// Add day-time duration to a temporal value
    pub fn add_day_time_duration(
        temporal: &TemporalValue,
        duration: &TemporalValue,
    ) -> Result<TemporalValue, TemporalError> {
        temporal.add_duration(duration)
    }

    /// Subtract day-time duration from a temporal value
    pub fn subtract_day_time_duration(
        temporal: &TemporalValue,
        duration: &TemporalValue,
    ) -> Result<TemporalValue, TemporalError> {
        temporal.subtract_duration(duration)
    }
}
