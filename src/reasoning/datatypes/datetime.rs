//! `DateTime` Value Space Handler (xsd:dateTime, xsd:date, xsd:time, xsd:duration)

use super::ValueSpaceHandler;
use crate::{
    error::Error,
    time::{format_civil_time, has_leap_second, parse_rfc3339, rfc3339_format},
};
use jiff::{
    Zoned,
    civil::{Date, DateTime as CivilDateTime, Time},
    tz::TimeZone,
};

/// Handler for xsd:dateTime.
#[derive(Debug, Clone, Default)]
pub struct DateTimeValueSpace;

/// Handler for xsd:date.
#[derive(Debug, Clone, Default)]
pub struct DateValueSpace;

/// Handler for xsd:time.
#[derive(Debug, Clone, Default)]
pub struct TimeValueSpace;

impl ValueSpaceHandler for DateTimeValueSpace {
    fn datatype_iri(&self) -> &'static str {
        "http://www.w3.org/2001/XMLSchema#dateTime"
    }

    fn is_valid_literal(&self, value: &str) -> bool {
        parse_datetime(value).is_ok()
    }

    fn normalise(&self, value: &str) -> String {
        parse_datetime(value).map_or_else(|_| value.to_string(), format_rfc3339)
    }

    fn are_equal(&self, a: &str, b: &str) -> Result<bool, Error> {
        let da = parse_datetime(a)?;
        let db = parse_datetime(b)?;
        // Zoned equality compares the instant, not the lexical offset, just as
        // the former offset-aware date-time value did.
        Ok(da == db)
    }

    fn satisfies_facet(
        &self,
        value: &str,
        facet_iri: &str,
        facet_value: &str,
    ) -> Result<bool, Error> {
        let v = parse_datetime(value)?;
        let fv = parse_datetime(facet_value)?;
        match facet_iri {
            "http://www.w3.org/2001/XMLSchema#minInclusive" => Ok(v >= fv),
            "http://www.w3.org/2001/XMLSchema#maxInclusive" => Ok(v <= fv),
            "http://www.w3.org/2001/XMLSchema#minExclusive" => Ok(v > fv),
            "http://www.w3.org/2001/XMLSchema#maxExclusive" => Ok(v < fv),
            other => Err(Error::invalid_input(format!("Unsupported facet: {other}"))),
        }
    }

    fn is_finite(&self) -> bool {
        false
    }

    fn is_clash(&self, _values: &[&str]) -> bool {
        false
    }
}

impl ValueSpaceHandler for DateValueSpace {
    fn datatype_iri(&self) -> &'static str {
        "http://www.w3.org/2001/XMLSchema#date"
    }

    fn is_valid_literal(&self, value: &str) -> bool {
        Date::strptime("%Y-%m-%d", value).is_ok()
    }

    fn normalise(&self, value: &str) -> String {
        Date::strptime("%Y-%m-%d", value).map_or_else(|_| value.to_string(), |d| d.to_string())
    }

    fn are_equal(&self, a: &str, b: &str) -> Result<bool, Error> {
        let da = Date::strptime("%Y-%m-%d", a)
            .map_err(|_| Error::invalid_input(format!("Invalid date: {a}")))?;
        let db = Date::strptime("%Y-%m-%d", b)
            .map_err(|_| Error::invalid_input(format!("Invalid date: {b}")))?;
        Ok(da == db)
    }

    fn satisfies_facet(
        &self,
        value: &str,
        facet_iri: &str,
        facet_value: &str,
    ) -> Result<bool, Error> {
        let v = Date::strptime("%Y-%m-%d", value)
            .map_err(|_| Error::invalid_input(format!("Invalid date: {value}")))?;
        let fv = Date::strptime("%Y-%m-%d", facet_value)
            .map_err(|_| Error::invalid_input(format!("Invalid date: {facet_value}")))?;
        match facet_iri {
            "http://www.w3.org/2001/XMLSchema#minInclusive" => Ok(v >= fv),
            "http://www.w3.org/2001/XMLSchema#maxInclusive" => Ok(v <= fv),
            "http://www.w3.org/2001/XMLSchema#minExclusive" => Ok(v > fv),
            "http://www.w3.org/2001/XMLSchema#maxExclusive" => Ok(v < fv),
            other => Err(Error::invalid_input(format!(
                "Unsupported date facet: {other}"
            ))),
        }
    }

    fn is_finite(&self) -> bool {
        false
    }

    fn is_clash(&self, _values: &[&str]) -> bool {
        false
    }
}

impl ValueSpaceHandler for TimeValueSpace {
    fn datatype_iri(&self) -> &'static str {
        "http://www.w3.org/2001/XMLSchema#time"
    }

    fn is_valid_literal(&self, value: &str) -> bool {
        // XSD leap seconds unsupported after the jiff migration: `:60` folds
        // to `:59`, which would silently equate distinct instants.
        !has_leap_second(value)
            && (Time::strptime("%H:%M:%S", value).is_ok()
                || Time::strptime("%H:%M:%S%.f", value).is_ok())
    }

    fn normalise(&self, value: &str) -> String {
        // Fail closed: never canonicalise an invalid leap-second literal.
        if has_leap_second(value) {
            return value.to_string();
        }
        Time::strptime("%H:%M:%S%.f", value)
            .or_else(|_| Time::strptime("%H:%M:%S", value))
            .map_or_else(|_| value.to_string(), format_civil_time)
    }

    fn are_equal(&self, a: &str, b: &str) -> Result<bool, Error> {
        let ta = parse_time(a)?;
        let tb = parse_time(b)?;
        Ok(ta == tb)
    }

    fn satisfies_facet(
        &self,
        value: &str,
        facet_iri: &str,
        facet_value: &str,
    ) -> Result<bool, Error> {
        let v = parse_time(value)?;
        let fv = parse_time(facet_value)?;
        match facet_iri {
            "http://www.w3.org/2001/XMLSchema#minInclusive" => Ok(v >= fv),
            "http://www.w3.org/2001/XMLSchema#maxInclusive" => Ok(v <= fv),
            "http://www.w3.org/2001/XMLSchema#minExclusive" => Ok(v > fv),
            "http://www.w3.org/2001/XMLSchema#maxExclusive" => Ok(v < fv),
            other => Err(Error::invalid_input(format!(
                "Unsupported time facet: {other}"
            ))),
        }
    }

    fn is_finite(&self) -> bool {
        false
    }

    fn is_clash(&self, _values: &[&str]) -> bool {
        false
    }
}

/// Parse an xsd:dateTime exactly as the former implementation did:
/// RFC 3339 first (preserving the lexical offset), then a timestamp without
/// an offset interpreted as UTC. `%:z` does not accept `Z`, so that
/// suffix is rewritten to `+00:00` before the offset-aware parse.
fn parse_datetime(s: &str) -> Result<Zoned, Error> {
    // XSD leap seconds unsupported after the jiff migration (fail closed).
    if has_leap_second(s) {
        return Err(Error::invalid_input(format!("Invalid dateTime: {s}")));
    }
    parse_rfc3339(s)
        .or_else(|_| {
            CivilDateTime::strptime("%Y-%m-%dT%H:%M:%S", s)
                .and_then(|dt| dt.to_zoned(TimeZone::UTC))
        })
        .map_err(|_| Error::invalid_input(format!("Invalid dateTime: {s}")))
}

/// The exact lexical form of the former `to_rfc3339()` output:
/// AutoSi fractional seconds plus a `+00:00`-style offset (never `Z`).
fn format_rfc3339(dt: Zoned) -> String {
    let nanos = dt.subsec_nanosecond();
    dt.strftime(&rfc3339_format(nanos)).to_string()
}

fn parse_time(s: &str) -> Result<Time, Error> {
    if has_leap_second(s) {
        return Err(Error::invalid_input(format!("Invalid time: {s}")));
    }
    Time::strptime("%H:%M:%S%.f", s)
        .or_else(|_| Time::strptime("%H:%M:%S", s))
        .map_err(|_| Error::invalid_input(format!("Invalid time: {s}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_datetime_valid() {
        let h = DateTimeValueSpace;
        assert!(h.is_valid_literal("2024-01-15T10:30:00+00:00"));
        assert!(!h.is_valid_literal("not-a-date"));
    }

    #[test]
    fn test_date_facet() {
        let h = DateValueSpace;
        assert!(
            h.satisfies_facet(
                "2024-06-01",
                "http://www.w3.org/2001/XMLSchema#minInclusive",
                "2024-01-01",
            )
            .unwrap()
        );
    }

    #[test]
    fn normalise_keeps_the_lexical_offset() {
        let h = DateTimeValueSpace;
        assert_eq!(
            h.normalise("2024-01-15T10:30:00+02:00"),
            "2024-01-15T10:30:00+02:00"
        );
        assert_eq!(
            h.normalise("2024-01-15T10:30:00Z"),
            "2024-01-15T10:30:00+00:00"
        );
        assert_eq!(
            h.normalise("2024-01-15T10:30:00.123456789Z"),
            "2024-01-15T10:30:00.123456789+00:00"
        );
        assert_eq!(
            h.normalise("2024-01-15T10:30:00"),
            "2024-01-15T10:30:00+00:00"
        );
    }

    #[test]
    fn offset_equality_is_by_instant() {
        let h = DateTimeValueSpace;
        assert!(
            h.are_equal("2024-01-15T10:30:00+02:00", "2024-01-15T08:30:00Z")
                .unwrap()
        );
        assert!(
            !h.are_equal("2024-01-15T10:30:00+02:00", "2024-01-15T10:30:00Z")
                .unwrap()
        );
    }

    #[test]
    fn fractional_seconds_and_bad_inputs() {
        let h = DateTimeValueSpace;
        assert_eq!(
            h.normalise("2024-01-15T10:30:00.001Z"),
            "2024-01-15T10:30:00.001+00:00"
        );
        // The former library accepted 1-2 digit fractions and padded them to 3.
        assert_eq!(
            h.normalise("2024-01-15T10:30:00.12Z"),
            "2024-01-15T10:30:00.120+00:00"
        );
        // Fractions with >9 digits were truncated (not rounded) to nanos.
        assert_eq!(
            h.normalise("2024-01-15T10:30:00.1234567899Z"),
            "2024-01-15T10:30:00.123456789+00:00"
        );
        assert!(h.are_equal("2024-01-15T10:30:00.001Z", "bogus").is_err());
    }

    #[test]
    fn midnight_24_and_year_boundaries() {
        let h = DateTimeValueSpace;
        // The former library rejected a 24:00:00 clock time in both RFC 3339
        // and the naive fallback; the current one rejects it too.
        assert!(!h.is_valid_literal("2024-01-15T24:00:00Z"));
        assert!(!h.is_valid_literal("2024-01-15T24:00:00"));
        // Both libraries cover the standard four-digit civil range, though
        // the new instant type stops a day earlier than the old one did.
        assert!(h.is_valid_literal("0001-01-01T00:00:00Z"));
        assert!(h.is_valid_literal("9999-12-30T21:00:00Z"));
        assert!(!h.is_valid_literal("9999-12-31T23:59:59Z"));
        assert!(!h.is_valid_literal("10000-01-01T00:00:00Z"));
    }
}
