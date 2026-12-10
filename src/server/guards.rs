//! Pure (transport-agnostic) security guards shared by the HTTP servers and
//! the CLI `OWLlink` file mode.
//!
//! This module is intentionally free of `warp`/HTTP types so it can be
//! compiled even when the `server` feature is disabled: the `OWLlink` file
//! mode must be protected regardless of which features are enabled.
//!
//! It is wired into the crate as `oxidowl::server_guards` (see `src/lib.rs`)
//! and re-exported as `oxidowl::server::guards`.

use crate::config::ServerConfig;
use crate::error::ErrorCategory;
use crate::{Error, Result};
use std::time::Duration;

// ── Environment variables ────────────────────────────────────────────────────

/// Shared secret required on every request when set (`Authorization: Bearer …`).
pub const AUTH_TOKEN_ENV: &str = "OXIDOWL_AUTH_TOKEN";

/// Comma-separated list of origins allowed for CORS (no wildcard support).
pub const ALLOWED_ORIGINS_ENV: &str = "OXIDOWL_ALLOWED_ORIGINS";

/// Upper bound (seconds) for a single SPARQL query/update execution.
pub const SPARQL_QUERY_TIMEOUT_ENV: &str = "OXIDOWL_SPARQL_QUERY_TIMEOUT_SECS";

/// Upper bound on rows (solutions or constructed triples) returned by one
/// SPARQL query.
pub const SPARQL_MAX_ROWS_ENV: &str = "OXIDOWL_SPARQL_MAX_ROWS";

// ── Defaults ────────────────────────────────────────────────────────────────

/// Default maximum request body size: 50 MB.
pub const DEFAULT_MAX_REQUEST_SIZE: u64 = 50 * 1024 * 1024;

/// Default request handling timeout: 30 seconds.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Default SPARQL query timeout: 10 seconds.
pub const DEFAULT_SPARQL_QUERY_TIMEOUT: Duration = Duration::from_secs(10);

/// Default SPARQL result row cap: 10 000 rows.
pub const DEFAULT_SPARQL_MAX_ROWS: usize = 10_000;

/// Maximum XML nesting depth accepted for an `OWLlink` document before it is
/// handed to the deserialiser (guards against stack exhaustion).
pub const MAX_OWLLINK_XML_DEPTH: usize = 64;

// ── Security configuration ───────────────────────────────────────────────────

/// Effective security posture for one server instance.
///
/// Built from [`ServerConfig`] plus environment overrides via
/// [`SecurityConfig::from_server_config`], or constructed directly (tests).
#[derive(Debug, Clone)]
pub struct SecurityConfig {
    /// Required bearer token; `None` = no authentication (loopback-only posture).
    pub auth_token: Option<String>,
    /// Explicit CORS origins; empty = no cross-origin access.
    pub allowed_origins: Vec<String>,
    /// Maximum request body size in bytes.
    pub max_request_size: u64,
    /// Per-request handling timeout.
    pub request_timeout: Duration,
    /// SPARQL query/update execution timeout.
    pub sparql_query_timeout: Duration,
    /// SPARQL result row cap (solutions or constructed triples).
    pub sparql_max_rows: usize,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            auth_token: None,
            allowed_origins: Vec::new(),
            max_request_size: DEFAULT_MAX_REQUEST_SIZE,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            sparql_query_timeout: DEFAULT_SPARQL_QUERY_TIMEOUT,
            sparql_max_rows: DEFAULT_SPARQL_MAX_ROWS,
        }
    }
}

impl SecurityConfig {
    /// Build the effective configuration from server config + environment.
    ///
    /// Unset or invalid environment values fall back to the defaults above.
    pub fn from_server_config(server: &ServerConfig) -> Result<Self> {
        let auth_token = env_value(AUTH_TOKEN_ENV);

        let allowed_origins = std::env::var(ALLOWED_ORIGINS_ENV)
            .map(|raw| parse_allowed_origins(&raw))
            .unwrap_or_default();

        let max_request_size = if server.max_request_size == 0 {
            DEFAULT_MAX_REQUEST_SIZE
        } else {
            server.max_request_size as u64
        };

        let request_timeout = if server.request_timeout.is_zero() {
            DEFAULT_REQUEST_TIMEOUT
        } else {
            server.request_timeout
        };

        let sparql_query_timeout =
            env_duration_secs(SPARQL_QUERY_TIMEOUT_ENV).unwrap_or(DEFAULT_SPARQL_QUERY_TIMEOUT);
        let sparql_max_rows = env_usize(SPARQL_MAX_ROWS_ENV).unwrap_or(DEFAULT_SPARQL_MAX_ROWS);

        Ok(Self {
            auth_token,
            allowed_origins,
            max_request_size,
            request_timeout,
            sparql_query_timeout,
            sparql_max_rows,
        })
    }

    /// Fail-closed bind validation.
    ///
    /// Refuses a non-loopback bind address when no authentication token is
    /// configured; a loopback bind without a token is allowed (local-only
    /// posture) but logged as a warning.
    pub fn ensure_bind_address(&self, bind_address: &str) -> Result<()> {
        ensure_bind_is_safe(bind_address, self.auth_token.as_deref()).map_err(Error::config)
    }
}

// ── Bind address guard ──────────────────────────────────────────────────────

/// Returns `Ok(())` only when the bind address is safe for the given token
/// posture. Non-loopback binds without a token are refused (fail closed).
///
/// Loopback covers `127.0.0.0/8`, `::1` and the literal `localhost`; anything
/// else — including unresolved hostnames — counts as non-loopback.
pub fn ensure_bind_is_safe(
    bind_address: &str,
    auth_token: Option<&str>,
) -> std::result::Result<(), String> {
    if is_loopback_bind(bind_address) {
        if auth_token.is_none() {
            tracing::warn!(
                bind_address,
                "server binds to a loopback address without an authentication token; \
                 access is restricted to this machine (set {} to enable authentication)",
                AUTH_TOKEN_ENV
            );
        }
        return Ok(());
    }

    if auth_token.is_some() {
        return Ok(());
    }

    Err(format!(
        "refusing to bind server to non-loopback address '{bind_address}': no authentication \
         token configured. Set the {AUTH_TOKEN_ENV} environment variable and restart."
    ))
}

/// Whether the given bind address refers to the local machine only.
#[must_use]
pub fn is_loopback_bind(bind_address: &str) -> bool {
    let address = bind_address.trim();
    if address.is_empty() {
        return false;
    }
    if address.eq_ignore_ascii_case("localhost") {
        return true;
    }
    address
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

// ── Token helpers ───────────────────────────────────────────────────────────

/// Constant-time byte comparison (content-independent execution time).
///
/// The *length* is compared first and is not secret; everything after that runs
/// in data-independent time.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Extract the token from an `Authorization: Bearer <token>` header value.
#[must_use]
pub fn parse_bearer(header_value: &str) -> Option<&str> {
    let value = header_value.trim();
    let (scheme, rest) = value.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() { None } else { Some(token) }
}

// ── CORS origin allowlist ────────────────────────────────────────────────────

/// Parse a comma-separated origin allowlist.
///
/// Entries that are not a valid `http://`/`https://` origin (including the
/// `*` wildcard, which is never accepted) are dropped with a warning.
#[must_use]
pub fn parse_allowed_origins(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| if let Some(origin) = validate_origin(entry) { Some(origin) } else {
            tracing::warn!(
                entry,
                "ignoring invalid entry in {ALLOWED_ORIGINS_ENV}; expected http(s)://host[:port]"
            );
            None
        })
        .collect()
}

/// Validate a single origin (`scheme://host[:port]`, no path, no wildcard)
/// and normalise the scheme to lowercase.
fn validate_origin(entry: &str) -> Option<String> {
    let (scheme, authority) = entry.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    if authority.is_empty()
        || authority.contains('/')
        || authority.contains('@')
        || authority.chars().any(char::is_whitespace)
        || !authority
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-:_[]".contains(c))
    {
        return None;
    }

    // Validate the optional port so the CORS builder can never panic.
    let host_port = if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: [::1]:8080
        let (host, tail) = rest.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        if let Some(port) = tail.strip_prefix(':') {
            port.parse::<u16>().ok()?;
        } else if !tail.is_empty() {
            return None;
        }
        true
    } else if authority.matches(':').count() == 1 {
        let (host, port) = authority.split_once(':')?;
        if host.is_empty() || port.is_empty() {
            return None;
        }
        port.parse::<u16>().ok()?;
        true
    } else {
        // No port (and not a bracketed IPv6 literal).
        !authority.contains(':')
    };
    if !host_port {
        return None;
    }

    Some(format!("{}://{}", scheme.to_ascii_lowercase(), authority))
}

// ── OWLlink payload guards ───────────────────────────────────────────────────

/// Check a byte length against a configured payload limit (pre-read size gate).
pub fn ensure_payload_within_limit(len: u64, max_bytes: usize, what: &str) -> Result<()> {
    if len > max_bytes as u64 {
        return Err(Error::InvalidInput {
            message: format!("{what} exceeds the configured limit of {max_bytes} bytes"),
        });
    }
    Ok(())
}

/// Guard an `OWLlink` request payload before deserialisation:
/// enforces the size limit and the XML nesting depth cap.
pub fn check_owllink_payload(payload: &str, max_bytes: usize) -> Result<()> {
    ensure_payload_within_limit(payload.len() as u64, max_bytes, "OWLlink request")?;
    let depth = max_xml_depth(payload);
    if depth > MAX_OWLLINK_XML_DEPTH {
        return Err(Error::InvalidInput {
            message: format!(
                "OWLlink request nesting depth {depth} exceeds the maximum of {MAX_OWLLINK_XML_DEPTH}"
            ),
        });
    }
    Ok(())
}

/// Maximum element nesting depth of an XML document (best-effort scanner that
/// understands declarations, comments, CDATA and quoted attribute values).
///
/// Used as a cheap pre-deserialisation guard against stack exhaustion; it is
/// not a validating XML parser.
#[must_use]
pub fn max_xml_depth(xml: &str) -> usize {
    let bytes = xml.as_bytes();
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut max = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &xml[i..];

        // Processing instructions, comments, doctypes and CDDATA.
        if rest.starts_with("<?") {
            match rest.find("?>") {
                Some(p) => i += p + 2,
                None => break,
            }
            continue;
        }
        if rest.starts_with("<!--") {
            match rest.find("-->") {
                Some(p) => i += p + 3,
                None => break,
            }
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            match rest.find("]]>") {
                Some(p) => i += p + 3,
                None => break,
            }
            continue;
        }
        if rest.starts_with("<!") {
            match rest.find('>') {
                Some(p) => i += p + 1,
                None => break,
            }
            continue;
        }
        if bytes.get(i + 1) == Some(&b'/') {
            depth = depth.saturating_sub(1);
            i += 2;
            continue;
        }

        // Opening (possibly self-closing) tag: scan to '>' honouring quotes.
        let mut j = i + 1;
        let mut quote: Option<u8> = None;
        let mut closed = false;
        let mut self_closing = false;
        while j < bytes.len() {
            let c = bytes[j];
            match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                }
                None => {
                    if c == b'"' || c == b'\'' {
                        quote = Some(c);
                    } else if c == b'>' {
                        closed = true;
                        self_closing = j > i + 1 && bytes[j - 1] == b'/';
                        break;
                    } else if c == b'<' {
                        break; // malformed; stop scanning
                    }
                }
            }
            j += 1;
        }
        if !closed {
            break;
        }

        depth += 1;
        max = max.max(depth);
        if self_closing {
            depth = depth.saturating_sub(1);
        }
        i = j + 1;
    }

    max.max(depth)
}

// ── Error sanitisation (stable codes, generic messages) ─────────────────────

/// Map an internal error to a stable machine code and a generic
/// user-facing message. Details stay server-side (callers log them).
#[must_use]
pub fn public_error(err: &Error) -> (&'static str, &'static str) {
    match err {
        Error::OntologyParsing { .. }
        | Error::XmlParsing { .. }
        | Error::ParseError(_)
        | Error::DLQuery { .. }
        | Error::InvalidDatatype(_)
        | Error::InvalidLiteral(_)
        | Error::RdfStarSyntax { .. }
        | Error::InvalidQuotedTripleStructure { .. }
        | Error::InvalidDirectionalLiteral { .. }
        | Error::RdfVersionIncompatibility { .. }
        | Error::Shacl { .. } => ("PARSE_ERROR", "The request could not be parsed."),
        Error::InvalidInput { .. } => ("INVALID_REQUEST", "The request is invalid."),
        Error::Sparql { .. } | Error::ReasoningError(_) => {
            ("QUERY_ERROR", "The query could not be executed.")
        }
        Error::InconsistentOntology => (
            "INCONSISTENT_ONTOLOGY",
            "The ontology is inconsistent and this request cannot be answered.",
        ),
        Error::Reasoning { .. } => ("REASONING_ERROR", "The reasoning operation failed."),
        Error::Network { .. } | Error::ImportError { .. } => {
            ("NETWORK_ERROR", "A network operation failed.")
        }
        Error::ResourceExhaustion { .. }
        | Error::ResourceExhausted { .. }
        | Error::MaxDepthExceeded { .. }
        | Error::QueueFull
        | Error::LockPoisoned { .. }
        | Error::DataStructure { .. }
        | Error::CollectionError { .. }
        | Error::SystemError { .. } => (
            "RESOURCE_EXHAUSTED",
            "The request exceeded resource limits.",
        ),
        Error::Timeout { .. } => ("TIMEOUT", "The operation took too long to complete."),
        Error::Unsupported { .. } => ("UNSUPPORTED", "The operation is not supported."),
        _ => ("INTERNAL_ERROR", "An internal error occurred."),
    }
}

/// Suggested HTTP status for an internal error (used by the OWLlink/SPARQL
/// rejection paths, which previously returned bare 500s).
#[must_use]
pub fn public_error_category(err: &Error) -> ErrorCategory {
    err.category()
}

// ── Environment helpers ─────────────────────────────────────────────────────

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn env_duration_secs(name: &str) -> Option<Duration> {
    env_value(name)
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(Duration::from_secs)
}

fn env_usize(name: &str) -> Option<usize> {
    env_value(name)
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_matches_only_identical_content() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secre"));
        assert!(!constant_time_eq(b"", b"x"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn parse_bearer_accepts_only_bearer_scheme() {
        assert_eq!(parse_bearer("Bearer abc123"), Some("abc123"));
        assert_eq!(parse_bearer("  bearer   abc123  "), Some("abc123"));
        assert_eq!(parse_bearer("Basic abc123"), None);
        assert_eq!(parse_bearer("Bearer"), None);
        assert_eq!(parse_bearer("Bearer    "), None);
        assert_eq!(parse_bearer(""), None);
    }

    #[test]
    fn loopback_bind_classification() {
        assert!(is_loopback_bind("127.0.0.1"));
        assert!(is_loopback_bind("127.1.2.3"));
        assert!(is_loopback_bind("::1"));
        assert!(is_loopback_bind("localhost"));
        assert!(is_loopback_bind(" LOCALHOST "));
        assert!(!is_loopback_bind("0.0.0.0"));
        assert!(!is_loopback_bind("::"));
        assert!(!is_loopback_bind("192.168.1.10"));
        assert!(!is_loopback_bind("example.com"));
        assert!(!is_loopback_bind(""));
    }

    #[test]
    fn non_loopback_bind_without_token_fails_closed() {
        assert!(ensure_bind_is_safe("127.0.0.1", None).is_ok());
        assert!(ensure_bind_is_safe("::1", None).is_ok());
        assert!(ensure_bind_is_safe("localhost", None).is_ok());

        assert!(ensure_bind_is_safe("0.0.0.0", None).is_err());
        assert!(ensure_bind_is_safe("192.168.1.10", None).is_err());
        assert!(ensure_bind_is_safe("example.com", None).is_err());

        // With a token, non-loopback binds are allowed.
        assert!(ensure_bind_is_safe("0.0.0.0", Some("token")).is_ok());
        assert!(ensure_bind_is_safe("example.com", Some("token")).is_ok());
    }

    #[test]
    fn bind_error_message_is_actionable() {
        let err = ensure_bind_is_safe("0.0.0.0", None).unwrap_err();
        assert!(err.contains("0.0.0.0"));
        assert!(err.contains(AUTH_TOKEN_ENV));
    }

    #[test]
    fn allowed_origins_parse_drops_wildcard_and_invalid_entries() {
        let origins =
            parse_allowed_origins("https://app.example, *, bad origin, http://localhost:3000,");
        assert_eq!(
            origins,
            vec![
                "https://app.example".to_string(),
                "http://localhost:3000".to_string(),
            ]
        );
        assert!(
            !origins.iter().any(|o| o.contains('*')),
            "wildcard must never be accepted"
        );
    }

    #[test]
    fn allowed_origins_reject_paths_schemes_and_bad_ports() {
        assert!(parse_allowed_origins("http://evil.example/path").is_empty());
        assert!(parse_allowed_origins("ftp://files.example").is_empty());
        assert!(parse_allowed_origins("https://host:99999").is_empty());
        assert!(parse_allowed_origins("https://").is_empty());
        assert!(parse_allowed_origins("https://user@host").is_empty());
        assert!(parse_allowed_origins("").is_empty());
        assert!(parse_allowed_origins("   ").is_empty());
    }

    #[test]
    fn allowed_origins_normalise_scheme_case() {
        let origins = parse_allowed_origins("HTTPS://App.Example:8443");
        assert_eq!(origins, vec!["https://App.Example:8443".to_string()]);
    }

    #[test]
    fn allowed_origins_accept_ipv6_literal() {
        let origins = parse_allowed_origins("http://[::1]:8080");
        assert_eq!(origins, vec!["http://[::1]:8080".to_string()]);
    }

    #[test]
    fn xml_depth_scanner_basic() {
        assert_eq!(max_xml_depth("<a/>"), 1);
        assert_eq!(max_xml_depth("<a></a>"), 1);
        assert_eq!(max_xml_depth("<a><b></b></a>"), 2);
        assert_eq!(max_xml_depth("<a><b><c/></b></a>"), 3);
        assert_eq!(max_xml_depth("plain text"), 0);
        assert_eq!(max_xml_depth("<?xml version=\"1.0\"?><a/>"), 1);
        assert_eq!(max_xml_depth("<a><!-- <b> --></a>"), 1);
        assert_eq!(max_xml_depth("<a attr=\">\">"), 1);
        assert_eq!(max_xml_depth("<![CDATA[<deep>]]><a/>"), 1);
    }

    #[test]
    fn xml_depth_scanner_flags_deep_nesting() {
        let shallow = "<r><a><b></b></a></r>";
        assert!(max_xml_depth(shallow) <= MAX_OWLLINK_XML_DEPTH);

        let mut deep = String::new();
        for i in 0..(MAX_OWLLINK_XML_DEPTH + 10) {
            deep.push_str(&format!("<n{i}>"));
        }
        assert!(max_xml_depth(&deep) > MAX_OWLLINK_XML_DEPTH);
        assert!(check_owllink_payload(&deep, DEFAULT_MAX_REQUEST_SIZE as usize).is_err());
    }

    #[test]
    fn owllink_payload_size_guard() {
        let mut large = String::from("<r>");
        large.push_str(&"x".repeat(2000));
        large.push_str("</r>");
        assert!(check_owllink_payload(&large, 1000).is_err());
        assert!(check_owllink_payload(&large, 10_000).is_ok());
        assert!(ensure_payload_within_limit(10, 1000, "test file").is_ok());
        assert!(ensure_payload_within_limit(1001, 1000, "test file").is_err());
    }

    #[test]
    fn public_error_returns_stable_codes_and_generic_messages() {
        let cases = vec![
            (
                Error::parse_error("Manchester syntax error: unexpected token at /tmp/x.owl"),
                "PARSE_ERROR",
                "The request could not be parsed.",
            ),
            (
                Error::reasoning("tableau blew up in src/core"),
                "REASONING_ERROR",
                "The reasoning operation failed.",
            ),
            (
                Error::InconsistentOntology,
                "INCONSISTENT_ONTOLOGY",
                "The ontology is inconsistent and this request cannot be answered.",
            ),
            (
                Error::sparql("bad query"),
                "QUERY_ERROR",
                "The query could not be executed.",
            ),
            (
                Error::timeout(format!("waited for token {}", "tok_abc123")),
                "TIMEOUT",
                "The operation took too long to complete.",
            ),
            (
                Error::InvalidInput {
                    message: "internal detail".to_string(),
                },
                "INVALID_REQUEST",
                "The request is invalid.",
            ),
            (
                Error::config("secret value leaked"),
                "INTERNAL_ERROR",
                "An internal error occurred.",
            ),
        ];
        for (err, expected_code, expected_message) in cases {
            let (code, message) = public_error(&err);
            assert_eq!(code, expected_code);
            // Exact generic message: proves no parser internals, paths or
            // secrets from `err` are ever surfaced to a client.
            assert_eq!(
                message, expected_message,
                "message must be generic, got: {message}"
            );
            let full = err.to_string();
            assert_ne!(
                message, full,
                "client message must differ from the internal error display"
            );
        }
    }

    #[test]
    fn default_security_config_is_local_only() {
        let config = SecurityConfig::default();
        assert!(config.auth_token.is_none());
        assert!(config.allowed_origins.is_empty());
        assert_eq!(config.max_request_size, DEFAULT_MAX_REQUEST_SIZE);
        assert_eq!(config.request_timeout, DEFAULT_REQUEST_TIMEOUT);
        assert_eq!(config.sparql_query_timeout, DEFAULT_SPARQL_QUERY_TIMEOUT);
        assert_eq!(config.sparql_max_rows, DEFAULT_SPARQL_MAX_ROWS);
        assert!(config.ensure_bind_address("127.0.0.1").is_ok());
        assert!(config.ensure_bind_address("0.0.0.0").is_err());
    }
}
