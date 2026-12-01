//! Warp-level security plumbing shared by the REST, OWLlink and SPARQL
//! servers: bearer-token authentication, CORS allowlisting, request timeouts
//! and rejection classification.
//!
//! Pure guards (token parsing, bind validation, origin parsing, XML depth,
//! error sanitisation) live in [`crate::server_guards`].

use crate::Error as CrateError;
use crate::server_guards::SecurityConfig;
use std::future::Future;
use std::time::Duration;
use warp::Filter as _;
use warp::http::StatusCode;

// ── Custom rejections ───────────────────────────────────────────────────────

/// Missing or invalid bearer token (→ 401).
#[derive(Debug)]
pub struct Unauthorized;

impl warp::reject::Reject for Unauthorized {}

/// Request handling exceeded `ServerConfig::request_timeout` (→ 504).
#[derive(Debug)]
pub struct RequestTimeout;

impl warp::reject::Reject for RequestTimeout {}

/// Structured handler/route error.
///
/// `code` and `message` are sent to the client (stable, generic);
/// `detail` is logged server-side only and never serialised.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: &'static str,
    pub detail: String,
}

impl warp::reject::Reject for ApiError {}

/// Build an [`ApiError`] rejection carrying a stable code plus a generic
/// client message; the detail string is logged, never returned.
#[must_use = "builds a rejection that must be returned"]
pub fn api_error(
    status: StatusCode,
    code: &'static str,
    message: &'static str,
    detail: impl std::fmt::Display,
) -> warp::Rejection {
    warp::reject::custom(ApiError {
        status,
        code,
        message,
        detail: detail.to_string(),
    })
}

// ── Request timeout ─────────────────────────────────────────────────────────

/// Enforce `ServerConfig::request_timeout` around one handler future.
///
/// On expiry the request is rejected with [`RequestTimeout`] (504).
pub async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, warp::Rejection>> + Send,
) -> Result<T, warp::Rejection> {
    match tokio::time::timeout(limit, work).await {
        Ok(result) => result,
        Err(_) => {
            tracing::warn!("request handling exceeded the configured time limit");
            Err(warp::reject::custom(RequestTimeout))
        }
    }
}

// ── Rejection classification ────────────────────────────────────────────────

/// Normalised description of a rejection, shared by every server's
/// `recover` handler so all three dialects return the same stable codes.
#[derive(Debug)]
pub struct RejectionInfo {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: &'static str,
    pub detail: Option<String>,
}

/// Map a rejection to an HTTP status, a machine code and a generic message.
#[must_use]
pub fn classify(err: &warp::Rejection) -> RejectionInfo {
    if let Some(api) = err.find::<ApiError>() {
        return RejectionInfo {
            status: api.status,
            code: api.code,
            message: api.message,
            detail: Some(api.detail.clone()),
        };
    }
    if err.find::<Unauthorized>().is_some() {
        return RejectionInfo {
            status: StatusCode::UNAUTHORIZED,
            code: "UNAUTHORIZED",
            message: "Authentication required.",
            detail: None,
        };
    }
    if err.find::<RequestTimeout>().is_some() {
        return RejectionInfo {
            status: StatusCode::GATEWAY_TIMEOUT,
            code: "REQUEST_TIMEOUT",
            message: "The request took too long to process.",
            detail: None,
        };
    }
    if err.find::<warp::reject::PayloadTooLarge>().is_some() {
        return RejectionInfo {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            code: "PAYLOAD_TOO_LARGE",
            message: "The request body exceeds the configured size limit.",
            detail: None,
        };
    }
    if err.find::<warp::reject::LengthRequired>().is_some() {
        return RejectionInfo {
            status: StatusCode::LENGTH_REQUIRED,
            code: "LENGTH_REQUIRED",
            message: "A valid Content-Length header is required.",
            detail: None,
        };
    }
    if err.find::<warp::cors::CorsForbidden>().is_some() {
        return RejectionInfo {
            status: StatusCode::FORBIDDEN,
            code: "ORIGIN_NOT_ALLOWED",
            message: "The request origin is not allowed.",
            detail: None,
        };
    }
    if err
        .find::<warp::filters::body::BodyDeserializeError>()
        .is_some()
    {
        return RejectionInfo {
            status: StatusCode::BAD_REQUEST,
            code: "INVALID_REQUEST_BODY",
            message: "The request body could not be parsed.",
            detail: None,
        };
    }
    if err.find::<warp::reject::MissingHeader>().is_some() {
        return RejectionInfo {
            status: StatusCode::BAD_REQUEST,
            code: "MISSING_HEADER",
            message: "A required request header is missing.",
            detail: None,
        };
    }
    if err.find::<warp::reject::UnsupportedMediaType>().is_some() {
        return RejectionInfo {
            status: StatusCode::UNSUPPORTED_MEDIA_TYPE,
            code: "UNSUPPORTED_MEDIA_TYPE",
            message: "The request content type is not supported.",
            detail: None,
        };
    }
    if err.find::<warp::reject::MethodNotAllowed>().is_some() {
        return RejectionInfo {
            status: StatusCode::METHOD_NOT_ALLOWED,
            code: "METHOD_NOT_ALLOWED",
            message: "The HTTP method is not allowed for this route.",
            detail: None,
        };
    }
    if err.is_not_found() {
        return RejectionInfo {
            status: StatusCode::NOT_FOUND,
            code: "NOT_FOUND",
            message: "The requested resource was not found.",
            detail: None,
        };
    }
    RejectionInfo {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        code: "INTERNAL_ERROR",
        message: "An internal error occurred.",
        detail: None,
    }
}

/// Log a rejection server-side (details stay out of the response body).
pub fn log_rejection(err: &warp::Rejection, info: &RejectionInfo) {
    match &info.detail {
        Some(detail) => tracing::warn!(
            code = info.code,
            detail = detail.as_str(),
            "request rejected"
        ),
        None => tracing::warn!(code = info.code, error = ?err, "request rejected"),
    }
}

/// HTTP status for an internal [`crate::Error`] surfaced by the OWLlink or
/// SPARQL rejection paths.
#[must_use]
pub fn status_for_error(err: &CrateError) -> StatusCode {
    use crate::error::ErrorCategory;
    match err.category() {
        ErrorCategory::Input => StatusCode::BAD_REQUEST,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

// ── SecurityConfig warp extensions ─────────────────────────────────────────

impl SecurityConfig {
    /// Root authentication filter.
    ///
    /// Extracts nothing and rejects with [`Unauthorized`] when a token is
    /// configured and the `Authorization: Bearer …` header is missing or
    /// invalid. Without a configured token the filter is a no-op (documented
    /// loopback-only posture, validated at startup).
    ///
    /// The header is read leniently (a malformed header is treated as absent)
    /// so every auth failure answers 401 rather than 400.
    pub fn auth_filter(
        &self,
    ) -> impl warp::Filter<Extract = (), Error = warp::Rejection> + Clone + use<> {
        let expected = self.auth_token.clone();
        warp::header::optional::<String>("authorization")
            .or_else(|_| std::future::ready(Ok::<(Option<String>,), warp::Rejection>((None,))))
            .and_then(move |provided: Option<String>| {
                let expected = expected.clone();
                async move {
                    match expected {
                        None => Ok(()),
                        Some(expected) => match provided
                            .as_deref()
                            .and_then(crate::server_guards::parse_bearer)
                        {
                            Some(presented)
                                if crate::server_guards::constant_time_eq(
                                    presented.as_bytes(),
                                    expected.as_bytes(),
                                ) =>
                            {
                                Ok(())
                            }
                            _ => {
                                tracing::warn!("request rejected: missing or invalid bearer token");
                                Err(warp::reject::custom(Unauthorized))
                            }
                        },
                    }
                }
            })
            .untuple_one()
    }

    /// CORS wrapper with an explicit origin allowlist.
    ///
    /// Never emits `Access-Control-Allow-Origin: *`. With an empty allowlist
    /// (the default) any request bearing an `Origin` header is rejected with
    /// 403, while headerless (non-browser/same-origin-equivalent) clients are
    /// unaffected. Preflight responses carry static CORS headers only — they
    /// short-circuit before authentication but return no data and never reach
    /// a route; every non-`OPTIONS` request still requires the bearer token.
    pub fn cors(&self) -> warp::cors::Builder {
        warp::cors()
            .allow_methods(vec!["GET", "POST", "OPTIONS"])
            .allow_headers(vec!["content-type", "authorization"])
            // Always sets an origin set (empty ⇒ no cross-origin access);
            // `warp::cors()` alone would default to *any* origin.
            .allow_origins(self.allowed_origins.iter().map(String::as_str))
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn security_with_token(token: Option<&str>) -> SecurityConfig {
        SecurityConfig {
            auth_token: token.map(str::to_string),
            ..SecurityConfig::default()
        }
    }

    #[tokio::test]
    async fn auth_filter_enforces_bearer_token() {
        let filter = security_with_token(Some("s3cr3t"))
            .auth_filter()
            .and(warp::path("x").map(|| "ok"))
            .recover(|err: warp::Rejection| async move {
                let info = classify(&err);
                Ok::<_, std::convert::Infallible>(warp::reply::with_status(info.code, info.status))
            });

        let missing = warp::test::request().path("/x").reply(&filter).await;
        assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);

        let wrong = warp::test::request()
            .path("/x")
            .header("authorization", "Bearer nope")
            .reply(&filter)
            .await;
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

        let malformed = warp::test::request()
            .path("/x")
            .header("authorization", "Basic dXNlcg==")
            .reply(&filter)
            .await;
        assert_eq!(malformed.status(), StatusCode::UNAUTHORIZED);

        let ok = warp::test::request()
            .path("/x")
            .header("authorization", "Bearer s3cr3t")
            .reply(&filter)
            .await;
        assert_eq!(ok.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn auth_filter_is_noop_without_token() {
        let filter = security_with_token(None)
            .auth_filter()
            .and(warp::path("x").map(|| "ok"));

        let ok = warp::test::request().path("/x").reply(&filter).await;
        assert_eq!(ok.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn within_times_out_slow_handlers() {
        let slow = within(Duration::from_millis(10), async {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok::<_, warp::Rejection>("done")
        })
        .await;
        let err = slow.expect_err("must time out");
        assert!(err.find::<RequestTimeout>().is_some());

        let fast = within(Duration::from_secs(5), async {
            Ok::<_, warp::Rejection>("done")
        })
        .await;
        assert_eq!(fast.expect("must complete"), "done");
    }

    #[test]
    fn classify_uses_stable_codes() {
        let cases: Vec<(warp::Rejection, StatusCode, &str)> = vec![
            (
                warp::reject::custom(Unauthorized),
                StatusCode::UNAUTHORIZED,
                "UNAUTHORIZED",
            ),
            (
                warp::reject::custom(RequestTimeout),
                StatusCode::GATEWAY_TIMEOUT,
                "REQUEST_TIMEOUT",
            ),
            (
                api_error(
                    StatusCode::BAD_REQUEST,
                    "SPARQL_QUERY_INVALID",
                    "The query could not be parsed.",
                    "parser detail",
                ),
                StatusCode::BAD_REQUEST,
                "SPARQL_QUERY_INVALID",
            ),
        ];
        for (rejection, status, code) in cases {
            let info = classify(&rejection);
            assert_eq!(info.status, status);
            assert_eq!(info.code, code);
            assert!(
                !info.message.contains('/'),
                "generic message must not leak paths"
            );
            assert!(
                info.detail.as_deref().unwrap_or_default() != info.message,
                "detail stays server-side only"
            );
        }
    }

    #[tokio::test]
    async fn classify_maps_warp_builtin_rejections() {
        // Body over the content-length limit → 413.
        let rejection = warp::test::request()
            .path("/")
            .method("POST")
            .body("this body is definitely longer than ten bytes")
            .filter(
                &warp::body::content_length_limit(10)
                    .and_then(|| async { Ok::<_, warp::Rejection>(()) }),
            )
            .await
            .expect_err("over-limit body must be rejected");
        let info = classify(&rejection);
        assert_eq!(info.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(info.code, "PAYLOAD_TOO_LARGE");

        // Method mismatch → 405.
        let rejection = warp::test::request()
            .path("/")
            .method("POST")
            .filter(&warp::get())
            .await
            .expect_err("method mismatch must be rejected");
        let info = classify(&rejection);
        assert_eq!(info.code, "METHOD_NOT_ALLOWED");

        // Unknown path → 404.
        let rejection = warp::test::request()
            .path("/definitely-missing")
            .filter(&warp::path("nope"))
            .await
            .expect_err("unknown path must be rejected");
        let info = classify(&rejection);
        assert_eq!(info.code, "NOT_FOUND");
    }
}
