//! S1b security regression tests for the OxidOWL HTTP servers.
//!
//! Covers audit findings F-02 (authn/CORS), F-03 (body limits/timeouts),
//! F-06 (SPARQL limits) and F-07 (error sanitisation) against the real
//! warp filter stacks built by `into_routes()`.
//!
//! The whole target is gated on the `server` feature so the default test
//! suite compiles without it; SPARQL cases additionally need `sparql`.

#![cfg(feature = "server")]

use oxidowl::config::ReasonerConfig;
use oxidowl::explanation::ExplanationService;
use oxidowl::ontology::Ontology;
use oxidowl::reasoning::ReasoningService;
use oxidowl::server::guards;
use oxidowl::server::{OWLlinkServer, RestApiServer, SecurityConfig, ServerManager};
use std::sync::Arc;
use warp::http::StatusCode;
use warp::{Filter, Reply};

// ── Helpers ─────────────────────────────────────────────────────────────────

fn reasoning_service() -> Arc<ReasoningService> {
    Arc::new(
        ReasoningService::new(Ontology::new(), ReasonerConfig::default())
            .expect("reasoning service"),
    )
}

fn rest_routes(
    security: SecurityConfig,
) -> impl Filter<Extract = (impl Reply + Send,), Error = std::convert::Infallible> + Send + Clone + 'static
{
    RestApiServer::new(
        0,
        "127.0.0.1".to_string(),
        reasoning_service(),
        Arc::new(ExplanationService::new()),
    )
    .with_security(security)
    .into_routes()
}

fn owllink_routes(
    security: SecurityConfig,
) -> impl Filter<Extract = (impl Reply + Send,), Error = std::convert::Infallible> + Send + Clone + 'static
{
    OWLlinkServer::new(0, "127.0.0.1".to_string(), reasoning_service())
        .with_security(security)
        .into_routes()
}

#[cfg(feature = "sparql")]
fn sparql_routes(
    security: SecurityConfig,
) -> impl Filter<Extract = (impl Reply + Send,), Error = std::convert::Infallible> + Send + Clone + 'static
{
    oxidowl::server::SparqlServer::new(0, "127.0.0.1".to_string(), reasoning_service())
        .with_security(security)
        .into_routes()
}

fn body_of<B: AsRef<[u8]>>(response: &warp::http::Response<B>) -> String {
    String::from_utf8_lossy(response.body().as_ref()).into_owned()
}

fn json_body<B: AsRef<[u8]>>(response: &warp::http::Response<B>) -> serde_json::Value {
    serde_json::from_str(&body_of(response)).unwrap_or(serde_json::Value::Null)
}

/// Percent-encode a form value (RFC 6068-style; space → `%20`).
#[cfg(feature = "sparql")]
fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(feature = "sparql")]
fn form_body(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Authenticated `application/x-www-form-urlencoded` POST to a SPARQL route.
#[cfg(feature = "sparql")]
fn sparql_request(path: &str, body: String) -> warp::test::RequestBuilder {
    warp::test::request()
        .method("POST")
        .path(path)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
}

const TOKEN: &str = "sup3r-s3cret";

fn secured(extra: SecurityConfig) -> SecurityConfig {
    SecurityConfig {
        auth_token: Some(TOKEN.to_string()),
        ..extra
    }
}

// ── F-02: authentication (REST, OWLlink, SPARQL) ───────────────────────────

#[tokio::test]
async fn rest_requires_bearer_token_when_configured() {
    let routes = rest_routes(secured(SecurityConfig::default()));

    let missing = warp::test::request()
        .path("/api/v1/health")
        .reply(&routes)
        .await;
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    let body = body_of(&missing);
    assert!(
        body.contains("UNAUTHORIZED"),
        "stable code expected: {body}"
    );
    assert!(!body.contains(TOKEN), "token leaked into 401 body: {body}");

    let wrong = warp::test::request()
        .path("/api/v1/health")
        .header("authorization", "Bearer not-the-token")
        .reply(&routes)
        .await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    let wrong_scheme = warp::test::request()
        .path("/api/v1/health")
        .header("authorization", format!("Basic {}", base64_like()))
        .reply(&routes)
        .await;
    assert_eq!(wrong_scheme.status(), StatusCode::UNAUTHORIZED);

    let allowed = warp::test::request()
        .path("/api/v1/health")
        .header("authorization", format!("Bearer {TOKEN}"))
        .reply(&routes)
        .await;
    assert_eq!(allowed.status(), StatusCode::OK);
}

/// Fixed non-bearer credential used by the wrong-scheme case.
fn base64_like() -> &'static str {
    "dXNlcjpwYXNz"
}

#[tokio::test]
async fn rest_loopback_posture_allows_access_without_token() {
    // Documented local-only posture: loopback bind, no token configured.
    let routes = rest_routes(SecurityConfig::default());
    let response = warp::test::request()
        .path("/api/v1/health")
        .reply(&routes)
        .await;
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn rest_unknown_path_returns_coded_404() {
    let routes = rest_routes(secured(SecurityConfig::default()));
    let response = warp::test::request()
        .path("/api/v1/does-not-exist")
        .header("authorization", format!("Bearer {TOKEN}"))
        .reply(&routes)
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = body_of(&response);
    assert!(
        body.contains("\"NOT_FOUND\""),
        "expected stable code: {body}"
    );
}

#[tokio::test]
async fn owllink_requires_bearer_token_when_configured() {
    let routes = owllink_routes(secured(SecurityConfig::default()));

    let missing = warp::test::request()
        .method("POST")
        .path("/owllink")
        .header("content-type", "application/xml")
        .body("<GetDescription/>")
        .reply(&routes)
        .await;
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    let body = body_of(&missing);
    assert!(
        !body.contains(TOKEN),
        "token leaked into OWLlink 401: {body}"
    );

    let allowed = warp::test::request()
        .method("POST")
        .path("/owllink")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/xml")
        .body("<GetDescription/>")
        .reply(&routes)
        .await;
    assert_ne!(
        allowed.status(),
        StatusCode::UNAUTHORIZED,
        "valid token must pass auth (remaining status depends on protocol parsing)"
    );
}

#[cfg(feature = "sparql")]
#[tokio::test]
async fn sparql_query_and_update_routes_require_bearer_token() {
    let routes = sparql_routes(secured(SecurityConfig::default()));

    let query = form_body(&[("query", "SELECT * WHERE { ?s ?p ?o }")]);
    let missing = warp::test::request()
        .method("POST")
        .path("/sparql")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(&query)
        .reply(&routes)
        .await;
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);

    let update = form_body(&[("update", "INSERT DATA { <http://a> <http://b> <http://c> }")]);
    let missing_update = warp::test::request()
        .method("POST")
        .path("/sparql-update")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(update)
        .reply(&routes)
        .await;
    assert_eq!(
        missing_update.status(),
        StatusCode::UNAUTHORIZED,
        "state-changing update must require auth even on loopback"
    );

    let allowed = sparql_request("/sparql", query).reply(&routes).await;
    assert_eq!(allowed.status(), StatusCode::OK);
}

// ── F-02: fail-closed bind guard ───────────────────────────────────────────

#[test]
fn non_loopback_bind_without_token_fails_closed() {
    // Loopback is allowed without a token (local-only posture).
    assert!(guards::ensure_bind_is_safe("127.0.0.1", None).is_ok());
    assert!(guards::ensure_bind_is_safe("::1", None).is_ok());
    assert!(guards::ensure_bind_is_safe("localhost", None).is_ok());

    // Non-loopback binds without a token are refused.
    for bind in ["0.0.0.0", "::", "192.168.1.10", "example.com", ""] {
        let err = guards::ensure_bind_is_safe(bind, None).expect_err("must fail closed");
        assert!(
            err.contains(guards::AUTH_TOKEN_ENV),
            "error must name the env var: {err}"
        );
    }

    // With a token the same binds are allowed.
    assert!(guards::ensure_bind_is_safe("0.0.0.0", Some("token")).is_ok());
    assert!(guards::ensure_bind_is_safe("example.com", Some("token")).is_ok());
}

#[tokio::test]
async fn server_manager_refuses_non_loopback_bind_without_token() {
    // Deterministic: the fail-closed test must not depend on the ambient env.
    unsafe { std::env::remove_var(guards::AUTH_TOKEN_ENV) };

    let mut manager =
        ServerManager::with_bind_and_port(reasoning_service(), "0.0.0.0".to_string(), 0);
    manager.enable_rest_api(true);

    let err = manager
        .start_all()
        .await
        .expect_err("non-loopback bind without token must refuse to start");
    assert!(
        err.to_string().contains(guards::AUTH_TOKEN_ENV),
        "startup error must name the env var: {err}"
    );
}

#[tokio::test]
async fn server_manager_starts_on_loopback_without_token() {
    unsafe { std::env::remove_var(guards::AUTH_TOKEN_ENV) };

    let mut manager =
        ServerManager::with_bind_and_port(reasoning_service(), "127.0.0.1".to_string(), 0);
    manager.enable_rest_api(true);

    manager
        .start_all()
        .await
        .expect("loopback bind without token must be allowed");
    manager.stop_all().await.expect("server must stop cleanly");
}

// ── F-02: CORS ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn cors_default_has_no_wildcard_and_rejects_foreign_origin() {
    let routes = rest_routes(SecurityConfig::default());

    // Non-CORS (no Origin header): unaffected, and no ACAO header emitted.
    let plain = warp::test::request()
        .path("/api/v1/health")
        .reply(&routes)
        .await;
    assert_eq!(plain.status(), StatusCode::OK);
    assert!(
        plain.headers().get("access-control-allow-origin").is_none(),
        "no ACAO expected without an Origin"
    );

    // Foreign origin on a simple request: rejected before any route runs.
    let foreign = warp::test::request()
        .path("/api/v1/health")
        .header("origin", "https://evil.example")
        .reply(&routes)
        .await;
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let body = body_of(&foreign);
    assert!(
        body.contains("ORIGIN_NOT_ALLOWED"),
        "stable code expected: {body}"
    );

    // Preflight from a foreign origin is rejected too.
    let preflight = warp::test::request()
        .method("OPTIONS")
        .path("/api/v1/health")
        .header("origin", "https://evil.example")
        .header("access-control-request-method", "GET")
        .reply(&routes)
        .await;
    assert_eq!(preflight.status(), StatusCode::FORBIDDEN);

    // Nothing ever carries `Access-Control-Allow-Origin: *`.
    for response in [plain, foreign, preflight] {
        if let Some(acao) = response.headers().get("access-control-allow-origin") {
            assert_ne!(acao, "*", "wildcard ACAO must never be emitted");
        }
    }
}

#[tokio::test]
async fn cors_allowlist_grants_origin_but_grants_no_access_without_token() {
    let security = SecurityConfig {
        allowed_origins: vec!["https://app.example".to_string()],
        ..secured(SecurityConfig::default())
    };
    let routes = rest_routes(security);

    // Actual request from the allowlisted origin with a valid token.
    let allowed = warp::test::request()
        .path("/api/v1/health")
        .header("origin", "https://app.example")
        .header("authorization", format!("Bearer {TOKEN}"))
        .reply(&routes)
        .await;
    assert_eq!(allowed.status(), StatusCode::OK);
    assert_eq!(
        allowed
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        "https://app.example"
    );

    // Actual request from the allowlisted origin WITHOUT a token: still 401.
    let unauthenticated = warp::test::request()
        .path("/api/v1/health")
        .header("origin", "https://app.example")
        .reply(&routes)
        .await;
    assert_eq!(
        unauthenticated.status(),
        StatusCode::UNAUTHORIZED,
        "CORS allowlisting must not bypass authentication"
    );

    // Preflight is answered statically: empty body, CORS headers only —
    // it never reaches a route, so it cannot return any data.
    let preflight = warp::test::request()
        .method("OPTIONS")
        .path("/api/v1/health")
        .header("origin", "https://app.example")
        .header("access-control-request-method", "GET")
        .header("access-control-request-headers", "authorization")
        .reply(&routes)
        .await;
    assert_eq!(preflight.status(), StatusCode::OK);
    assert!(
        body_of(&preflight).is_empty(),
        "preflight must carry no data: {:?}",
        body_of(&preflight)
    );
    assert_eq!(
        preflight
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        "https://app.example"
    );

    // …and the route behind that preflight still demands the token.
    let still_denied = warp::test::request()
        .path("/api/v1/health")
        .header("origin", "https://app.example")
        .reply(&routes)
        .await;
    assert_eq!(still_denied.status(), StatusCode::UNAUTHORIZED);
}

// ── F-03: request body size limit ──────────────────────────────────────────

#[tokio::test]
async fn rest_body_over_max_request_size_is_rejected() {
    let security = SecurityConfig {
        max_request_size: 64,
        ..secured(SecurityConfig::default())
    };
    let routes = rest_routes(security);

    let oversized = format!(r#"{{"class_expression":"{}"}}"#, "A".repeat(200));
    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/satisfiability")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        .body(oversized)
        .reply(&routes)
        .await;

    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = body_of(&response);
    assert!(
        body.contains("PAYLOAD_TOO_LARGE"),
        "stable code expected: {body}"
    );
    assert!(!body.contains(TOKEN), "token leaked: {body}");
    assert!(!body.contains("/Users/"), "path leaked: {body}");
}

#[tokio::test]
async fn owllink_body_over_max_request_size_is_rejected() {
    let security = SecurityConfig {
        max_request_size: 8,
        ..secured(SecurityConfig::default())
    };
    let routes = owllink_routes(security);

    let response = warp::test::request()
        .method("POST")
        .path("/owllink")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/xml")
        .body("<GetDescription/>")
        .reply(&routes)
        .await;

    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(body_of(&response).contains("PAYLOAD_TOO_LARGE"));
}

// ── F-07: error bodies are stable codes + generic messages ─────────────────

#[tokio::test]
async fn rest_error_body_has_stable_code_and_no_internals() {
    let routes = rest_routes(secured(SecurityConfig::default()));

    // Deeply nested Manchester expression: guaranteed parse failure via the
    // parser's own depth guard, with an internals-bearing error message.
    let deep = format!("{}A{}", "(".repeat(1500), ")".repeat(1500));
    let payload = serde_json::json!({ "class_expression": deep }).to_string();

    let response = warp::test::request()
        .method("POST")
        .path("/api/v1/satisfiability")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        .body(payload)
        .reply(&routes)
        .await;

    // Handler-level errors keep the existing envelope/status contract.
    assert_eq!(response.status(), StatusCode::OK);
    let value = json_body(&response);
    assert_eq!(value["success"], false);
    assert_eq!(
        value["code"], "PARSE_ERROR",
        "stable machine code expected, got: {value}"
    );
    assert_eq!(
        value["error"], "The request could not be parsed.",
        "generic message expected, got: {value}"
    );

    let body = body_of(&response);
    // No parser internals, paths, or secrets may leak.
    for forbidden in [
        "Manchester",
        "nests deeper",
        "1024",
        "src/",
        TOKEN,
        "/Users/",
    ] {
        assert!(
            !body.contains(forbidden),
            "error body leaked {forbidden:?}: {body}"
        );
    }
}

// ── OWLlink XML depth guard (no abort on deeply nested input) ──────────────

#[tokio::test]
async fn owllink_deeply_nested_xml_rejected_without_abort() {
    let routes = owllink_routes(secured(SecurityConfig::default()));

    // 100 levels of nesting — above MAX_OWLLINK_XML_DEPTH (64).
    let mut deep = String::new();
    for i in 0..100 {
        deep.push_str(&format!("<n{i}>"));
    }
    for i in (0..100).rev() {
        deep.push_str(&format!("</n{i}>"));
    }

    let response = warp::test::request()
        .method("POST")
        .path("/owllink")
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/xml")
        .body(deep)
        .reply(&routes)
        .await;

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = body_of(&response);
    assert!(
        body.contains("INVALID_REQUEST"),
        "stable code expected: {body}"
    );
    assert!(
        body.contains("too deeply nested"),
        "depth-guard message expected: {body}"
    );

    // The process survived: subsequent requests still answer.
    let alive = warp::test::request()
        .path("/health")
        .header("authorization", format!("Bearer {TOKEN}"))
        .reply(&routes)
        .await;
    assert_eq!(
        alive.status(),
        StatusCode::OK,
        "server must survive deep XML"
    );
}

// ── F-06: SPARQL limits ────────────────────────────────────────────────────

#[cfg(feature = "sparql")]
mod sparql_limits {
    use super::*;

    /// Seed `count` triples (20 distinct subjects + 15 on a single subject)
    /// through the authenticated update endpoint.
    async fn seed(
        routes: &(
             impl Filter<Extract = (impl Reply + Send,), Error = std::convert::Infallible> + 'static
         ),
        count: usize,
    ) {
        let mut triples: Vec<String> = Vec::new();
        for i in 0..count {
            triples.push(format!("<http://ex/s{i}> <http://ex/p> <http://ex/o{i}> ."));
        }
        for i in 0..15 {
            triples.push(format!(
                "<http://ex/star> <http://ex/p> <http://ex/star{i}> ."
            ));
        }
        let update = format!("INSERT DATA {{ {} }}", triples.join(" "));
        let body = form_body(&[("update", &update)]);
        let response = sparql_request("/sparql-update", body).reply(routes).await;
        assert_eq!(response.status(), StatusCode::OK, "seeding failed");
    }

    async fn query(
        routes: &(
             impl Filter<Extract = (impl Reply + Send,), Error = std::convert::Infallible> + 'static
         ),
        query: &str,
    ) -> warp::http::Response<bytes::Bytes> {
        let body = form_body(&[("query", query)]);
        sparql_request("/sparql", body).reply(routes).await
    }

    #[tokio::test]
    async fn select_row_cap_truncates_and_graph_queries_over_cap_are_rejected() {
        let security = SecurityConfig {
            sparql_max_rows: 10,
            ..secured(SecurityConfig::default())
        };
        let routes = sparql_routes(security);
        seed(&routes, 20).await;

        // SELECT: capped at 10 rows, flagged as truncated.
        let response = query(&routes, "SELECT * WHERE { ?s ?p ?o }").await;
        assert_eq!(response.status(), StatusCode::OK);
        let value = json_body(&response);
        let bindings = value["results"]["bindings"]
            .as_array()
            .expect("bindings array");
        assert_eq!(
            bindings.len(),
            10,
            "row cap must truncate SELECT results: {value}"
        );
        assert_eq!(
            value["truncated"], true,
            "truncation must be flagged: {value}"
        );

        // Untruncated queries keep the original wire shape (no `truncated` key).
        let single = query(
            &routes,
            "ASK { <http://ex/s0> <http://ex/p> <http://ex/o0> }",
        )
        .await;
        assert_eq!(single.status(), StatusCode::OK);
        assert!(
            !body_of(&single).contains("truncated"),
            "flag must be omitted when not truncated: {}",
            body_of(&single)
        );

        // CONSTRUCT over the whole store would materialise 35 triples > cap.
        let construct = query(&routes, "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }").await;
        assert_eq!(construct.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(
            body_of(&construct).contains("SPARQL_RESULT_TOO_LARGE"),
            "stable code expected: {}",
            body_of(&construct)
        );

        // DESCRIBE of the heavily-connected subject: 15 triples > cap.
        let describe = query(&routes, "DESCRIBE <http://ex/star>").await;
        assert_eq!(describe.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(
            body_of(&describe).contains("SPARQL_RESULT_TOO_LARGE"),
            "stable code expected: {}",
            body_of(&describe)
        );
    }

    #[tokio::test]
    async fn sparql_query_timeout_returns_504_with_stable_code() {
        let security = SecurityConfig {
            sparql_query_timeout: std::time::Duration::from_millis(100),
            // No row cap: the query must run into the timeout, not truncation.
            sparql_max_rows: usize::MAX,
            ..secured(SecurityConfig::default())
        };
        let routes = sparql_routes(security);
        seed(&routes, 20).await;

        // 4-way self-join over 35 triples = 1.5M solutions, each materialised
        // into a map: far longer than the 100 ms timeout on any machine.
        let response = query(
            &routes,
            "SELECT * WHERE { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i . ?j ?k ?l }",
        )
        .await;

        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        let body = body_of(&response);
        assert!(body.contains("QUERY_TIMEOUT"), "stable code: {body}");
        assert!(
            !body.contains("1.5") && !body.contains("SELECT"),
            "no internals in timeout body: {body}"
        );
    }

    #[tokio::test]
    async fn sparql_invalid_query_returns_coded_400_without_parser_internals() {
        let routes = sparql_routes(secured(SecurityConfig::default()));

        let response = query(&routes, "SELECT * WHERE { ?s ?p ").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let value = json_body(&response);
        assert_eq!(value["code"], "SPARQL_QUERY_INVALID", "got: {value}");
        assert_eq!(
            value["error"], "The query could not be parsed.",
            "generic message expected: {value}"
        );
    }
}
