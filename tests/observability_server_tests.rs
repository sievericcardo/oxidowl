//! F48-T2 Part 3/4 — `GET /metrics` route wiring and authentication.
//!
//! RED-before: written against the additive `RestApiServer::with_metrics`,
//! `ServerManager::with_metrics` and `ReasoningService::statistics` APIs before
//! they exist. Each test uses warp's filter-level test harness (no sockets).

#![cfg(all(feature = "server", feature = "metrics"))]

use oxidowl::config::{ObservabilityConfig, ReasonerConfig};
use oxidowl::explanation::ExplanationService;
use oxidowl::observability::{Label, LabelKey, Registry};
use oxidowl::ontology::Ontology;
use oxidowl::reasoning::ReasoningService;
use oxidowl::server::{RestApiServer, SecurityConfig, ServerManager};
use std::sync::Arc;
use warp::http::StatusCode;

const TOKEN: &str = "metrics-onlies-secret";

fn reasoning_service() -> Arc<ReasoningService> {
    Arc::new(
        ReasoningService::new(Ontology::new(), ReasonerConfig::default())
            .expect("reasoning service"),
    )
}

fn registry_with_build_info() -> Arc<Registry> {
    let registry = Arc::new(Registry::new());
    registry.install_contract().expect("frozen contract");
    registry
        .gauge("oxidowl_build_info")
        .expect("build_info family")
        .set(
            &[Label::new(LabelKey::Version, env!("CARGO_PKG_VERSION"))],
            1.0,
        );
    registry
}

fn make_routes(
    registry: Option<Arc<Registry>>,
    endpoint_enabled: bool,
    security: SecurityConfig,
) -> impl warp::Filter<Extract = (impl warp::Reply + Send,), Error = std::convert::Infallible>
+ Send
+ Clone
+ 'static {
    let server = RestApiServer::new(
        0,
        "127.0.0.1".to_string(),
        reasoning_service(),
        Arc::new(ExplanationService::new()),
    )
    .with_security(security)
    .with_metrics_endpoint(endpoint_enabled);
    let server = match registry {
        Some(registry) => server.with_metrics(registry),
        None => server,
    };
    server.into_routes()
}

fn secured() -> SecurityConfig {
    SecurityConfig {
        auth_token: Some(TOKEN.to_string()),
        ..SecurityConfig::default()
    }
}

fn body_of<B: AsRef<[u8]>>(response: &warp::http::Response<B>) -> String {
    String::from_utf8_lossy(response.body().as_ref()).into_owned()
}

#[tokio::test]
async fn metrics_endpoint_returns_plain_prometheus_text_with_a_projected_value() {
    let service = reasoning_service();
    // A real reasoning operation so the projected counter has a live value.
    service.is_consistent().await.expect("consistency check");

    let server = RestApiServer::new(
        0,
        "127.0.0.1".to_string(),
        service,
        Arc::new(ExplanationService::new()),
    )
    .with_metrics(registry_with_build_info());
    let routes = server.into_routes();

    let response = warp::test::request().path("/metrics").reply(&routes).await;
    assert_eq!(response.status(), StatusCode::OK);
    let content_type = response
        .headers()
        .get("content-type")
        .expect("content-type header")
        .to_str()
        .expect("ascii content type");
    assert_eq!(content_type, "text/plain; version=0.0.4; charset=utf-8");
    assert_eq!(
        response
            .headers()
            .get("x-content-type-options")
            .expect("nosniff header")
            .to_str()
            .expect("ascii header"),
        "nosniff"
    );

    let body = body_of(&response);
    assert!(
        !body.starts_with('{'),
        "metrics body must not be JSON: {body}"
    );
    assert!(
        body.contains("# TYPE oxidowl_reasoner_consistency_checks_total counter"),
        "missing projected family type: {body}"
    );
    assert!(
        body.lines().any(|line| {
            line.starts_with("oxidowl_reasoner_consistency_checks_total ")
                && line
                    .split_whitespace()
                    .nth(1)
                    .is_some_and(|value| value.parse::<f64>().is_ok_and(|number| number >= 1.0))
        }),
        "missing live projected counter value: {body}"
    );
    assert!(
        body.contains("# TYPE oxidowl_reasoner_engine_info gauge"),
        "projected engine_info family missing: {body}"
    );
}

#[tokio::test]
async fn metrics_endpoint_requires_the_same_bearer_token_as_other_routes() {
    let routes = make_routes(Some(registry_with_build_info()), true, secured());

    let without = warp::test::request().path("/metrics").reply(&routes).await;
    assert_eq!(without.status(), StatusCode::UNAUTHORIZED);
    assert!(
        body_of(&without).contains("UNAUTHORIZED"),
        "stable 401 body expected"
    );
    assert!(
        !body_of(&without).contains(TOKEN),
        "token leaked into 401 body"
    );

    let with = warp::test::request()
        .path("/metrics")
        .header("authorization", format!("Bearer {TOKEN}"))
        .reply(&routes)
        .await;
    assert_eq!(with.status(), StatusCode::OK);
}

#[tokio::test]
async fn head_metrics_is_authenticated_and_never_returns_a_metrics_body() {
    let routes = make_routes(Some(registry_with_build_info()), true, secured());

    // Auth wraps the whole route stack: it runs before method matching.
    let without_token = warp::test::request()
        .method("HEAD")
        .path("/metrics")
        .reply(&routes)
        .await;
    assert_eq!(without_token.status(), StatusCode::UNAUTHORIZED);
    assert!(!body_of(&without_token).contains("oxidowl_"));

    let with_token = warp::test::request()
        .method("HEAD")
        .path("/metrics")
        .header("authorization", format!("Bearer {TOKEN}"))
        .reply(&routes)
        .await;
    assert_ne!(
        with_token.status(),
        StatusCode::OK,
        "warp::get() must not answer HEAD with a 200 body"
    );
    assert!(!body_of(&with_token).contains("oxidowl_"));
}

#[tokio::test]
async fn options_preflight_returns_static_cors_headers_only() {
    let security = SecurityConfig {
        auth_token: Some(TOKEN.to_string()),
        allowed_origins: vec!["https://app.example".to_string()],
        ..SecurityConfig::default()
    };
    let routes = make_routes(Some(registry_with_build_info()), true, security);

    let response = warp::test::request()
        .method("OPTIONS")
        .path("/metrics")
        .header("origin", "https://app.example")
        .header("access-control-request-method", "GET")
        .reply(&routes)
        .await;
    assert!(
        response.status().is_success(),
        "preflight must short-circuit: {}",
        body_of(&response)
    );
    assert_eq!(
        response
            .headers()
            .get("access-control-allow-origin")
            .and_then(|value| value.to_str().ok()),
        Some("https://app.example")
    );
    let body = body_of(&response);
    assert!(
        !body.contains("oxidowl_"),
        "no metrics body on preflight: {body}"
    );
    assert!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            != Some("text/plain; version=0.0.4; charset=utf-8"),
        "preflight must not advertise a Prometheus body"
    );
}

#[tokio::test]
async fn metrics_scrape_is_bounded_by_the_request_timeout() {
    // Zero timeout makes the wrapper observable without a slow actor: the
    // same filter stack returns 504 instead of hanging or serving a body.
    let security = SecurityConfig {
        auth_token: Some(TOKEN.to_string()),
        request_timeout: std::time::Duration::ZERO,
        ..SecurityConfig::default()
    };
    let routes = make_routes(Some(registry_with_build_info()), true, security);
    let response = warp::test::request()
        .path("/metrics")
        .header("authorization", format!("Bearer {TOKEN}"))
        .reply(&routes)
        .await;
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    assert!(!body_of(&response).contains("oxidowl_"));
}

#[tokio::test]
async fn disabled_endpoint_and_disabled_collection_both_return_404() {
    let endpoint_off = make_routes(
        Some(registry_with_build_info()),
        false,
        SecurityConfig::default(),
    );
    let response = warp::test::request()
        .path("/metrics")
        .reply(&endpoint_off)
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let collection_off = make_routes(None, true, SecurityConfig::default());
    let response = warp::test::request()
        .path("/metrics")
        .reply(&collection_off)
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Control: unknown paths keep their historical behaviour.
    let response = warp::test::request()
        .path("/api/v1/does-not-exist")
        .reply(&collection_off)
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn disabled_metrics_does_not_become_an_auth_oracle() {
    let with_token = make_routes(None, false, secured());
    let unauthenticated = warp::test::request()
        .path("/metrics")
        .reply(&with_token)
        .await;
    assert_eq!(
        unauthenticated.status(),
        StatusCode::UNAUTHORIZED,
        "auth runs before the disabled-route rejection"
    );
    let authenticated = warp::test::request()
        .path("/metrics")
        .header("authorization", format!("Bearer {TOKEN}"))
        .reply(&with_token)
        .await;
    assert_eq!(authenticated.status(), StatusCode::NOT_FOUND);

    let without_token = make_routes(None, false, SecurityConfig::default());
    let response = warp::test::request()
        .path("/metrics")
        .reply(&without_token)
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn metrics_is_top_level_and_unknown_paths_are_unchanged() {
    let routes = make_routes(Some(registry_with_build_info()), true, secured());
    let auth = format!("Bearer {TOKEN}");

    let prefixed = warp::test::request()
        .path("/api/v1/metrics")
        .header("authorization", &auth)
        .reply(&routes)
        .await;
    assert_eq!(prefixed.status(), StatusCode::NOT_FOUND, "no aliased route");

    let health = warp::test::request()
        .path("/api/v1/health")
        .header("authorization", &auth)
        .reply(&routes)
        .await;
    assert_eq!(
        health.status(),
        StatusCode::OK,
        "existing route still works"
    );

    let unknown = warp::test::request()
        .path("/not-a-route")
        .header("authorization", &auth)
        .reply(&routes)
        .await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn build_info_appears_exactly_once_with_the_crate_version() {
    let routes = make_routes(
        Some(registry_with_build_info()),
        true,
        SecurityConfig::default(),
    );
    let response = warp::test::request().path("/metrics").reply(&routes).await;
    let body = body_of(&response);

    let needle = format!(
        "oxidowl_build_info{{version=\"{}\"}} 1\n",
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        body.matches(&needle).count(),
        1,
        "one build_info sample: {body}"
    );
    assert_eq!(body.matches("# TYPE oxidowl_build_info gauge\n").count(), 1);
}

#[tokio::test]
async fn server_manager_accepts_an_additive_metrics_registry() {
    let service = reasoning_service();
    let manager = ServerManager::with_defaults(service).with_metrics(registry_with_build_info());
    // The manager is still the same type and its status API is unchanged.
    assert_eq!(manager.get_status().running_servers, 0);
    let _observability: ObservabilityConfig = ObservabilityConfig::default();
}
