//! Shared UTC timestamp formatting and RFC 3339 parsing.
//!
//! These helpers replace the old `Utc::now().to_rfc3339()` call sites and are
//! deliberately byte-compatible with that formatting:
//!
//! * no fractional part when the nanosecond component is zero;
//! * 3 digits for an exact millisecond, 6 for an exact microsecond, 9 otherwise;
//! * a literal `+00:00` suffix (never `Z`).
//!
//! The current library's bare `%.f` only emits a fraction when nanoseconds are
//! non-zero, but then prints the exact number of significant digits (e.g.
//! `.12` where the old output was `.120`). The explicit `%.3f` / `%.6f` /
//! `%.9f` specifiers below reproduce the old `AutoSi` rule exactly. Keeping
//! this in one place makes a wire-format change in `/health` and in
//! `ApiResponse` error bodies impossible to introduce accidentally.

use std::borrow::Cow;

use jiff::{
    Timestamp, Zoned,
    civil::{DateTime as CivilDateTime, Time as CivilTime},
    fmt::strtime,
    tz::{TimeZone, TimeZoneDatabase},
};

/// Format string for the accepted RFC 3339 shape: an optional fraction followed
/// by a numeric UTC offset (`Z` is rewritten before parsing).
pub(crate) const RFC3339_STRFTIME: &str = "%Y-%m-%dT%H:%M:%S%.f%:z";

/// The `AutoSi` fraction specifier for a nanosecond component.
pub(crate) fn rfc3339_fraction_spec(nanos: i32) -> &'static str {
    match nanos {
        0 => "",
        n if n % 1_000_000 == 0 => "%.3f",
        n if n % 1_000 == 0 => "%.6f",
        _ => "%.9f",
    }
}

/// Full strtime format reproducing the old `to_rfc3339()` byte for byte.
pub(crate) fn rfc3339_format(nanos: i32) -> String {
    format!("%Y-%m-%dT%H:%M:%S{}%:z", rfc3339_fraction_spec(nanos))
}

/// XSD leap seconds unsupported after the jiff migration: jiff silently maps
/// `:60` to `:59`, which would make two distinct instants compare equal. The
/// lexical check fires on a seconds field regardless of fraction or offset.
pub(crate) fn has_leap_second(s: &str) -> bool {
    s.as_bytes().windows(3).any(|w| w == b":60")
}

/// A typed error for the fail-closed leap-second guard; jiff's `Error` has no
/// public constructor, so derive one from a deliberately invalid format input.
fn leap_second_error() -> jiff::Error {
    strtime::parse("%:z", "X").expect_err("`X` is not a UTC offset")
}

/// Parse an RFC 3339 instant the way the previous date-time parser did:
/// `Z` means `+00:00`, and fractional seconds beyond nine digits are
/// truncated (not rounded). The resulting `Zoned` keeps the lexical fixed
/// offset; ordering and equality on it are by instant. An empty time-zone
/// database is passed explicitly: RFC 3339 numeric offsets need no tzdb, and
/// this avoids initialising the global database (TZDIR / zoneinfo reads).
pub(crate) fn parse_rfc3339(s: &str) -> Result<Zoned, jiff::Error> {
    if has_leap_second(s) {
        return Err(leap_second_error());
    }
    let shortened = truncate_fraction(s);
    let utc = shortened
        .strip_suffix('Z')
        .map(|head| format!("{head}+00:00"));
    let input = utc.as_deref().unwrap_or_else(|| shortened.as_ref());
    strtime::parse(RFC3339_STRFTIME, input)?.to_zoned_with(&TimeZoneDatabase::none())
}

/// Civil time display with the former AutoSi fraction shape.
pub(crate) fn format_civil_time(time: CivilTime) -> String {
    let spec = rfc3339_fraction_spec(time.subsec_nanosecond());
    time.strftime(&format!("%H:%M:%S{spec}")).to_string()
}

/// Civil date-time display with the former space separator and AutoSi shape.
pub(crate) fn format_civil_datetime(datetime: CivilDateTime) -> String {
    let spec = rfc3339_fraction_spec(datetime.subsec_nanosecond());
    datetime
        .strftime(&format!("%Y-%m-%d %H:%M:%S{spec}"))
        .to_string()
}

/// Arbitrarily long fractional seconds were accepted (and truncated) before;
/// the current `%.f` accepts at most nine digits. Trim the excess before parsing
/// so both libraries produce the same instant.
fn truncate_fraction(s: &str) -> Cow<'_, str> {
    let Some(t) = s.find('T') else {
        return Cow::Borrowed(s);
    };
    let Some(dot) = s[t + 1..].find('.') else {
        return Cow::Borrowed(s);
    };
    let start = t + 1 + dot + 1;
    let digits = s[start..].bytes().take_while(u8::is_ascii_digit).count();
    if digits <= 9 {
        return Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    out.push_str(&s[..start + 9]);
    out.push_str(&s[start + digits..]);
    Cow::Owned(out)
}

/// Format an instant with the exact lexical shape of the former offset-aware
/// `to_rfc3339()` output at UTC offset zero.
pub(crate) fn format_rfc3339_utc(timestamp: Timestamp) -> String {
    let zoned = timestamp.to_zoned(TimeZone::UTC);
    zoned
        .strftime(&rfc3339_format(timestamp.subsec_nanosecond()))
        .to_string()
}

/// Current time, formatted byte-compatibly with the former
/// `Utc::now().to_rfc3339()` call sites.
#[must_use]
pub fn now_rfc3339() -> String {
    format_rfc3339_utc(Timestamp::now())
}

/// Current time in the report format previously produced by
/// `Utc::now().format("%Y-%m-%d %H:%M:%S UTC")` (no fractional part).
#[must_use]
pub fn now_report_timestamp() -> String {
    Timestamp::now()
        .to_zoned(TimeZone::UTC)
        .strftime("%Y-%m-%d %H:%M:%S UTC")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    fn at(seconds: &str) -> Timestamp {
        Timestamp::from_str(seconds).expect("valid RFC 3339 test timestamp")
    }

    #[test]
    fn rfc3339_auto_si_is_byte_compatible() {
        // The four AutoSi shapes emitted before: none / ms / us / ns.
        assert_eq!(
            format_rfc3339_utc(at("2024-01-02T03:04:05Z")),
            "2024-01-02T03:04:05+00:00"
        );
        assert_eq!(
            format_rfc3339_utc(at("2024-01-02T03:04:05.001Z")),
            "2024-01-02T03:04:05.001+00:00"
        );
        assert_eq!(
            format_rfc3339_utc(at("2024-01-02T03:04:05.000001Z")),
            "2024-01-02T03:04:05.000001+00:00"
        );
        assert_eq!(
            format_rfc3339_utc(at("2024-01-02T03:04:05.000000001Z")),
            "2024-01-02T03:04:05.000000001+00:00"
        );
        // A non-round nanosecond value keeps all 9 digits.
        assert_eq!(
            format_rfc3339_utc(at("2024-01-02T03:04:05.123456789Z")),
            "2024-01-02T03:04:05.123456789+00:00"
        );
    }

    #[test]
    fn rfc3339_auto_si_pads_short_fractional_inputs() {
        // The former library accepted 1/2-digit fractions and padded them to 3
        // digits; bare `%.f` would print `.12`. Both rules must stay identical.
        let short = parse_rfc3339("2024-01-02T03:04:05.12+00:00").expect("parse");
        assert_eq!(
            format_rfc3339_utc(short.timestamp()),
            "2024-01-02T03:04:05.120+00:00"
        );
        let one = parse_rfc3339("2024-01-02T03:04:05.1Z").expect("parse");
        assert_eq!(
            format_rfc3339_utc(one.timestamp()),
            "2024-01-02T03:04:05.100+00:00"
        );
    }

    #[test]
    fn rfc3339_long_fraction_is_truncated() {
        let parsed = parse_rfc3339("2024-01-02T03:04:05.123456789012Z").expect("parse");
        assert_eq!(parsed.subsec_nanosecond(), 123_456_789);
        assert_eq!(
            format_rfc3339_utc(parsed.timestamp()),
            "2024-01-02T03:04:05.123456789+00:00"
        );
    }

    #[test]
    fn parse_keeps_the_lexical_offset_and_compares_by_instant() {
        let a = parse_rfc3339("2024-01-15T10:30:00+02:00").expect("parse");
        assert_eq!(a.offset().seconds(), 2 * 3600);
        let b = parse_rfc3339("2024-01-15T08:30:00Z").expect("parse");
        assert_eq!(a, b);
        assert_ne!(a, parse_rfc3339("2024-01-15T10:30:00Z").expect("parse"));
    }

    #[test]
    fn leap_second_is_rejected_by_the_shared_parser() {
        assert!(has_leap_second("2024-01-02T03:04:60Z"));
        assert!(!has_leap_second("2024-01-02T03:04:59Z"));
        assert!(parse_rfc3339("2024-01-02T03:04:60Z").is_err());
        assert!(parse_rfc3339("2024-01-02T03:04:60.1+00:00").is_err());
        assert!(parse_rfc3339("2024-01-02T03:04:59Z").is_ok());
    }

    #[test]
    fn numeric_offset_parse_uses_no_time_zone_database() {
        let parsed = parse_rfc3339("2024-01-15T10:30:00+02:00").expect("parse");
        let direct = strtime::parse(RFC3339_STRFTIME, "2024-01-15T10:30:00+02:00")
            .expect("parse")
            .to_zoned_with(&TimeZoneDatabase::none())
            .expect("zoned with empty tzdb");
        assert_eq!(parsed, direct);
    }

    #[test]
    fn civil_display_keeps_the_former_separator_and_auto_si_shape() {
        let time = CivilTime::strptime("%H:%M:%S%.f", "14:30:45.12").expect("time");
        assert_eq!(format_civil_time(time), "14:30:45.120");
        let dt = CivilDateTime::strptime("%Y-%m-%dT%H:%M:%S%.f", "2015-09-18T23:56:04.12")
            .expect("datetime");
        assert_eq!(format_civil_datetime(dt), "2015-09-18 23:56:04.120");
    }

    #[test]
    fn now_keeps_the_rfc3339_shape() {
        let now = now_rfc3339();
        assert!(now.ends_with("+00:00"), "{now}");
        let (date_time, fraction_and_offset) = now.split_once('T').expect("T separator");
        assert_eq!(date_time.len(), 10, "{now}");
        let fraction = fraction_and_offset
            .strip_suffix("+00:00")
            .expect("+00:00 suffix")
            .split_once('.')
            .map_or(0, |(_, digits)| digits.len());
        assert!(matches!(fraction, 0 | 3 | 6 | 9), "{now}");
    }

    #[test]
    fn report_timestamp_has_no_fraction() {
        let now = now_report_timestamp();
        assert!(now.ends_with(" UTC"), "{now}");
        assert_eq!(now.len(), 10 + 1 + 8 + 4, "{now}");
        assert!(!now.contains('.'), "{now}");
    }

    #[test]
    fn strftime_format_is_the_only_fraction_source() {
        // Guard the exact specifier against accidental replacement with `%f`,
        // which would emit a fraction even at zero nanoseconds.
        let timestamp = at("2024-01-02T03:04:05Z");
        let zoned = timestamp.to_zoned(TimeZone::UTC);
        let direct = strtime::format(rfc3339_format(0), &zoned)
            .expect("formatting")
            .to_string();
        assert_eq!(format_rfc3339_utc(timestamp), direct);
        assert_eq!(direct, "2024-01-02T03:04:05+00:00");
    }
}
