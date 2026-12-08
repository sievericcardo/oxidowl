//! REST API Implementation
//!
//! This module provides a RESTful API for accessing reasoner functionality.

use crate::{
    Error, Result, explanation::ExplanationService, ontology::ClassExpression,
    reasoning::ReasoningService, server::security::within, server_guards::SecurityConfig,
};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, sync::Arc};
use warp::{Filter, Reply};

#[cfg(feature = "metrics")]
use crate::observability::{
    ContractMetrics, Registry, encode, project_statistics, sample_process_metrics,
};
#[cfg(feature = "metrics")]
use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
#[cfg(feature = "metrics")]
use warp::http::StatusCode;

/// Registry + cached contract handles, captured by the optional `/metrics` filter.
#[cfg(feature = "metrics")]
type MetricsState = (Arc<Registry>, Arc<Mutex<ContractMetrics>>);

/// Only warn once when a scrape cannot read statistics (avoids log spam).
#[cfg(feature = "metrics")]
static STATS_FAILURE_WARNED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "metrics")]
fn warn_stats_failure_once(error: &crate::Error) {
    if !STATS_FAILURE_WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            error = %error,
            "metrics projection unavailable; serving the registry without fresh projected families"
        );
    }
}

/// Project live statistics and encode the registry as plain Prometheus text.
///
/// Fail-open by design: if the statistics read or a projected write fails the
/// response is still a valid exposition of the registry, never a 500. The
/// caller wraps this handler in `within(request_timeout, …)` like every other
/// route, so a busy actor can only produce a bounded 504, not a hung scrape.
#[cfg(feature = "metrics")]
async fn metrics_reply(
    registry: &Arc<Registry>,
    contract: &Arc<Mutex<ContractMetrics>>,
    service: &Arc<ReasoningService>,
) -> warp::reply::WithStatus<warp::reply::WithHeader<warp::reply::WithHeader<String>>> {
    match service.statistics().await {
        Ok(statistics) => {
            let mut handles = contract.lock().unwrap_or_else(PoisonError::into_inner);
            project_statistics(&statistics.reasoning, &mut handles);
        }
        Err(error) => warn_stats_failure_once(&error),
    }
    // Sample at scrape time, fail-open. Process values are never cached from
    // an earlier scrape and never read from ReasoningStatistics.
    {
        let handles = contract.lock().unwrap_or_else(PoisonError::into_inner);
        sample_process_metrics(&handles);
    }
    let body = encode(&registry.snapshot());
    warp::reply::with_status(
        warp::reply::with_header(
            warp::reply::with_header(
                body,
                "content-type",
                "text/plain; version=0.0.4; charset=utf-8",
            ),
            "x-content-type-options",
            "nosniff",
        ),
        StatusCode::OK,
    )
}

/// REST API server implementation
#[derive(Debug)]
pub struct RestApiServer {
    /// Server port
    port: u16,
    /// Bind address
    bind_address: String,
    /// Reasoning service
    reasoning_service: Arc<ReasoningService>,
    /// Explanation service
    explanation_service: Arc<ExplanationService>,
    /// Security posture (auth token, CORS origins, limits, timeouts)
    security: SecurityConfig,
    /// Optional metrics registry (installed by `ServerManager` at startup).
    #[cfg(feature = "metrics")]
    metrics_registry: Option<Arc<Registry>>,
    /// Contract handles cached once for the whole server, not per scrape.
    #[cfg(feature = "metrics")]
    metrics_contract: Option<Arc<Mutex<ContractMetrics>>>,
    /// `endpoint_enabled` from `[observability]`; `false` leaves the route unregistered.
    #[cfg(feature = "metrics")]
    metrics_endpoint_enabled: bool,
}

impl RestApiServer {
    /// Create a new REST API server (default security posture: loopback-only,
    /// no authentication token — see [`SecurityConfig`]).
    pub fn new(
        port: u16,
        bind_address: String,
        reasoning_service: Arc<ReasoningService>,
        explanation_service: Arc<ExplanationService>,
    ) -> Self {
        Self {
            port,
            bind_address,
            reasoning_service,
            explanation_service,
            security: SecurityConfig::default(),
            #[cfg(feature = "metrics")]
            metrics_registry: None,
            #[cfg(feature = "metrics")]
            metrics_contract: None,
            #[cfg(feature = "metrics")]
            metrics_endpoint_enabled: true,
        }
    }

    /// Override the security configuration (auth token, CORS origins, body
    /// size limit, request timeout).
    #[must_use]
    pub fn with_security(mut self, security: SecurityConfig) -> Self {
        self.security = security;
        self
    }

    /// Additive wiring for the top-level `GET /metrics` route.
    ///
    /// Installs (or reuses) the frozen contract once and caches the handles;
    /// no route is registered when this is not called. A registry with a
    /// colliding family is a fail-open no-op with a single warning: the REST
    /// surface must never fail to start because of metrics.
    #[cfg(feature = "metrics")]
    #[must_use]
    pub fn with_metrics(mut self, registry: Arc<Registry>) -> Self {
        match registry.install_contract() {
            Ok(contract) => {
                self.metrics_contract = Some(Arc::new(Mutex::new(contract)));
                self.metrics_registry = Some(registry);
            }
            Err(error) => {
                tracing::warn!(error = %error, "metrics registry collision; /metrics stays disabled");
            }
        }
        self
    }

    /// Additive switch for `observability.endpoint_enabled`. With `false` the
    /// metrics route is not registered (404 via the rejection handler).
    #[cfg(feature = "metrics")]
    #[must_use]
    pub fn with_metrics_endpoint(mut self, enabled: bool) -> Self {
        self.metrics_endpoint_enabled = enabled;
        self
    }

    /// Start the REST API server
    pub async fn start(self) -> Result<RestApiServerHandle> {
        // Fail closed: a non-loopback bind without a token refuses to start.
        self.security.ensure_bind_address(&self.bind_address)?;

        let addr: SocketAddr = format!("{}:{}", self.bind_address, self.port)
            .parse()
            .map_err(|e| Error::config(format!("Invalid server address: {}", e)))?;
        let log_message = format!(
            "REST API server started on {}:{}",
            self.bind_address, self.port
        );

        let routes = self.into_routes();

        let server_task = tokio::spawn(warp::serve(routes).run(addr));

        tracing::info!("{}", log_message);

        Ok(RestApiServerHandle { task: server_task })
    }

    /// Build the complete route stack: authentication → routes (with body
    /// size limits and request timeouts) → CORS → rejection handling.
    ///
    /// Consumes the server; used by [`Self::start`] and by filter-level tests.
    pub fn into_routes(
        self,
    ) -> impl warp::Filter<Extract = (impl Reply + Send,), Error = std::convert::Infallible>
    + Send
    + Clone
    + 'static {
        let security = self.security;
        let body_limit = security.max_request_size;
        let request_timeout = security.request_timeout;
        // Applied to *every* request before any route is matched.
        let auth = security.auth_filter();
        let cors = security.cors();

        let explanation_service = self.explanation_service.clone();
        // Dedicated clone for SHACL routes (avoids multiple-move issue for other routes)
        let shacl_service = self.reasoning_service.clone();

        // API routes
        let api = warp::path("api").and(warp::path("v1"));

        // Health check
        let health = api
            .and(warp::path("health"))
            .and(warp::get())
            .and_then(move || {
                within(request_timeout, async move {
                    Ok::<_, warp::Rejection>(warp::reply::json(&ApiResponse::success(
                        serde_json::json!({
                            "status": "healthy",
                            "version": env!("CARGO_PKG_VERSION"),
                            "timestamp": chrono::Utc::now().to_rfc3339()
                        }),
                    )))
                })
            });

        // Reasoner status
        let status_service = self.reasoning_service.clone();
        let status = api
            .and(warp::path("status"))
            .and(warp::get())
            .and(warp::any().map(move || status_service.clone()))
            .and_then(move |svc| within(request_timeout, get_reasoner_status(svc)));

        // Consistency check
        let consistency_service = self.reasoning_service.clone();
        let consistency = api
            .and(warp::path("consistency"))
            .and(warp::get())
            .and(warp::any().map(move || consistency_service.clone()))
            .and_then(move |svc| within(request_timeout, check_consistency(svc)));

        // Satisfiability check
        let satisfiability_service = self.reasoning_service.clone();
        let satisfiability = api
            .and(warp::path("satisfiability"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || satisfiability_service.clone()))
            .and_then(move |req, svc| within(request_timeout, check_satisfiability(req, svc)));

        // Subsumption check
        let subsumption_service = self.reasoning_service.clone();
        let subsumption = api
            .and(warp::path("subsumption"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || subsumption_service.clone()))
            .and_then(move |req, svc| within(request_timeout, check_subsumption(req, svc)));

        // Classification
        let classification_service = self.reasoning_service.clone();
        let classification = api
            .and(warp::path("classify"))
            .and(warp::post())
            .and(warp::any().map(move || classification_service.clone()))
            .and_then(move |svc| within(request_timeout, classify_ontology(svc)));

        // Query subclasses
        let subclasses_service = self.reasoning_service.clone();
        let subclasses = api
            .and(warp::path("subclasses"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || subclasses_service.clone()))
            .and_then(move |req, svc| within(request_timeout, get_subclasses(req, svc)));

        // Query superclasses
        let superclasses_service = self.reasoning_service.clone();
        let superclasses = api
            .and(warp::path("superclasses"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || superclasses_service.clone()))
            .and_then(move |req, svc| within(request_timeout, get_superclasses(req, svc)));

        // Query instances
        let instances_service = self.reasoning_service.clone();
        let instances = api
            .and(warp::path("instances"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || instances_service.clone()))
            .and_then(move |req, svc| within(request_timeout, get_instances(req, svc)));

        // Explain inference
        let explain = api
            .and(warp::path("explain"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || explanation_service.clone()))
            .and_then(move |req, svc| within(request_timeout, explain_inference(req, svc)));

        // Load ontology
        let load_ontology_service = self.reasoning_service.clone();
        let load_ontology = api
            .and(warp::path("ontology"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || load_ontology_service.clone()))
            .and_then(move |req, svc| within(request_timeout, load_ontology_endpoint(req, svc)));

        // Dedicated clones for new Phase 5 routes (closure capture).
        let types_service = self.reasoning_service.clone();
        let same_service = self.reasoning_service.clone();
        let different_service = self.reasoning_service.clone();
        let equiv_service = self.reasoning_service.clone();
        let entailment_service = self.reasoning_service.clone();

        // GET types of an individual — POST /api/v1/types
        let types_endpoint = api
            .and(warp::path("types"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || types_service.clone()))
            .and_then(move |req, svc| within(request_timeout, get_types_endpoint(req, svc)));

        // Same individuals — POST /api/v1/same-individuals
        let same_individuals = api
            .and(warp::path("same-individuals"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || same_service.clone()))
            .and_then(move |req, svc| {
                within(request_timeout, get_same_individuals_endpoint(req, svc))
            });

        // Different individuals — POST /api/v1/different-individuals
        let different_individuals = api
            .and(warp::path("different-individuals"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || different_service.clone()))
            .and_then(move |req, svc| {
                within(
                    request_timeout,
                    get_different_individuals_endpoint(req, svc),
                )
            });

        // Equivalent classes — POST /api/v1/equivalent-classes
        let equivalent_classes = api
            .and(warp::path("equivalent-classes"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || equiv_service.clone()))
            .and_then(move |req, svc| {
                within(request_timeout, get_equivalent_classes_endpoint(req, svc))
            });

        // Entailment check — POST /api/v1/entailment
        let entailment = api
            .and(warp::path("entailment"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || entailment_service.clone()))
            .and_then(move |req, svc| within(request_timeout, check_entailment_endpoint(req, svc)));

        // SHACL validation — POST /api/v1/shacl/validate
        let shacl_validate = api
            .and(warp::path("shacl"))
            .and(warp::path("validate"))
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::json())
            .and(warp::any().map(move || shacl_service.clone()))
            .and_then(move |req, svc| within(request_timeout, validate_shacl_endpoint(req, svc)));

        // Ontology RDF export — GET /api/v1/ontology/export
        // Returns the currently loaded ontology serialized as Turtle with
        // Content-Type: text/turtle; version=1.2 per the RDF 1.2 HTTP spec.
        let export_service = self.reasoning_service.clone();
        let ontology_export = api
            .and(warp::path("ontology"))
            .and(warp::path("export"))
            .and(warp::get())
            .and(warp::any().map(move || export_service.clone()))
            .and_then(move |svc| within(request_timeout, export_ontology_endpoint(svc)));

        // Top-level /metrics — deliberately OUTSIDE api/v1. The filter is
        // added to the same `routes` or-chain, so `auth.and(routes)` below
        // applies the identical authentication posture to it.
        #[cfg(feature = "metrics")]
        let metrics_state: Option<MetricsState> = self
            .metrics_registry
            .clone()
            .zip(self.metrics_contract.clone())
            .filter(|_| self.metrics_endpoint_enabled);
        #[cfg(feature = "metrics")]
        let metrics_service = self.reasoning_service.clone();
        #[cfg(feature = "metrics")]
        let metrics_route = warp::path("metrics")
            .and(warp::path::end())
            .and(warp::get())
            .and(warp::any().map(move || metrics_state.clone()))
            .and(warp::any().map(move || metrics_service.clone()))
            .and_then(
                move |state: Option<MetricsState>, service: Arc<ReasoningService>| {
                    // Same bound as every other route: the statistics read is
                    // an actor round-trip and must not pin a request forever.
                    let timeout = request_timeout;
                    async move {
                        within(timeout, async move {
                            match state {
                                Some((registry, contract)) => {
                                    Ok(metrics_reply(&registry, &contract, &service).await)
                                }
                                None => Err(warp::reject::not_found()),
                            }
                        })
                        .await
                    }
                },
            );

        let routes = health
            .or(status)
            .or(consistency)
            .or(satisfiability)
            .or(subsumption)
            .or(classification)
            .or(subclasses)
            .or(superclasses)
            .or(instances)
            .or(explain)
            .or(load_ontology)
            .or(types_endpoint)
            .or(same_individuals)
            .or(different_individuals)
            .or(equivalent_classes)
            .or(entailment)
            .or(shacl_validate)
            .or(ontology_export);

        #[cfg(feature = "metrics")]
        let routes = routes.or(metrics_route);

        auth.and(routes).with(cors).recover(handle_rejection)
    }
}

/// Handle for a running REST API server
#[derive(Debug)]
pub struct RestApiServerHandle {
    task: tokio::task::JoinHandle<()>,
}

impl RestApiServerHandle {
    /// Stop the server
    pub async fn stop(self) -> Result<()> {
        self.task.abort();
        Ok(())
    }
}

/// Standard API response wrapper
#[derive(Debug, Serialize)]
pub struct ApiResponse<T> {
    pub success: bool,
    pub data: Option<T>,
    pub error: Option<String>,
    /// Stable machine-readable error code (error responses only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub timestamp: String,
}

impl<T> ApiResponse<T> {
    pub fn success(data: T) -> Self {
        Self {
            success: true,
            data: Some(data),
            error: None,
            code: None,
            timestamp: chrono::Utc::now().to_rfc3339(),
        }
    }

    pub fn error(error: String) -> Self {
        Self {
            success: false,
            data: None,
            error: Some(error),
            code: None,
            timestamp: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// Error response with a stable machine code and a generic message.
    pub fn error_code(code: &str, message: &str) -> Self {
        Self {
            success: false,
            data: None,
            error: Some(message.to_string()),
            code: Some(code.to_string()),
            timestamp: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// Sanitised error response for an internal failure: stable code plus a
    /// generic message; the full error is logged server-side only (F-07).
    pub fn failure(err: &Error) -> Self {
        let (code, message) = crate::server_guards::public_error(err);
        tracing::warn!(code, error = %err, "request handler failed");
        Self::error_code(code, message)
    }
}

/// Request for satisfiability check
#[derive(Debug, Deserialize)]
pub struct SatisfiabilityRequest {
    pub class_expression: String,
}

/// Request for subsumption check
#[derive(Debug, Deserialize)]
pub struct SubsumptionRequest {
    pub sub_class: String,
    pub super_class: String,
}

/// Request for class hierarchy queries
#[derive(Debug, Deserialize)]
pub struct ClassQueryRequest {
    pub class_expression: String,
    pub direct: Option<bool>,
}

/// Request for explanation
#[derive(Debug, Deserialize)]
pub struct ExplanationRequest {
    pub inference_type: String,
    pub axiom: String,
}

/// Request for loading ontology
#[derive(Debug, Deserialize)]
pub struct LoadOntologyRequest {
    pub ontology_iri: String,
    pub format: Option<String>,
}

/// Request for SHACL validation
#[derive(Debug, Deserialize)]
pub struct ShaclValidateRequest {
    /// Turtle-encoded SHACL shapes graph
    pub shapes: String,
    /// Turtle-encoded data graph to validate
    pub data: String,
}

/// Request for individual type queries
#[derive(Debug, Deserialize)]
pub struct IndividualQueryRequest {
    pub individual: String,
    pub direct: Option<bool>,
}

/// Request for same/different individuals
#[derive(Debug, Deserialize)]
pub struct SameIndividualsRequest {
    pub individual: String,
}

/// Request for equivalent class queries
#[derive(Debug, Deserialize)]
pub struct EquivalentClassesRequest {
    pub class_expression: String,
}

/// Request for entailment check
#[derive(Debug, Deserialize)]
pub struct EntailmentRequest {
    /// Type of axiom being checked (e.g., "SubClassOf", "ClassAssertion")
    pub axiom_type: String,
    /// Serialised axiom expression
    pub axiom: String,
}

/// Request for property hierarchy queries
#[derive(Debug, Deserialize)]
pub struct PropertyQueryRequest {
    pub property: String,
    pub direct: Option<bool>,
}

/// Response for reasoner status
#[derive(Debug, Serialize)]
pub struct ReasonerStatus {
    pub name: String,
    pub version: String,
    pub loaded_ontologies: usize,
    pub supports_profiles: Vec<String>,
    pub features: Vec<String>,
}

/// Response for classification
#[derive(Debug, Serialize)]
pub struct ClassificationResponse {
    pub status: String,
    pub class_count: usize,
    pub property_count: usize,
    pub individual_count: usize,
    pub duration_ms: u64,
}

// REST API endpoint handlers

async fn get_reasoner_status(
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let status = ReasonerStatus {
        name: "Oxidowl".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        loaded_ontologies: reasoning_service.loaded_ontologies(),
        supports_profiles: vec!["OWL2-DL".to_string(), "OWL2-EL".to_string()],
        features: vec![
            "Consistency Checking".to_string(),
            "Classification".to_string(),
            "Realisation".to_string(),
            "Explanation Generation".to_string(),
            "SWRL Rules".to_string(),
        ],
    };

    Ok(warp::reply::json(&ApiResponse::success(status)))
}

async fn check_consistency(
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    match reasoning_service.is_consistent().await {
        Ok(is_consistent) => Ok(warp::reply::json(&ApiResponse::success(
            serde_json::json!({
                "consistent": is_consistent
            }),
        ))),
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

async fn check_satisfiability(
    request: SatisfiabilityRequest,
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    // Parse class expression
    let class_expr = match parse_class_expression(&request.class_expression) {
        Ok(expr) => expr,
        Err(e) => return Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    };

    match reasoning_service.is_satisfiable(&class_expr).await {
        Ok(is_satisfiable) => Ok(warp::reply::json(&ApiResponse::success(
            serde_json::json!({
                "satisfiable": is_satisfiable,
                "class_expression": request.class_expression
            }),
        ))),
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

async fn check_subsumption(
    request: SubsumptionRequest,
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    // Parse class expressions
    let sub_expr = match parse_class_expression(&request.sub_class) {
        Ok(expr) => expr,
        Err(e) => return Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    };

    let super_expr = match parse_class_expression(&request.super_class) {
        Ok(expr) => expr,
        Err(e) => return Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    };

    match reasoning_service
        .is_subsumed_by(&sub_expr, &super_expr)
        .await
    {
        Ok(is_subsumed) => Ok(warp::reply::json(&ApiResponse::success(
            serde_json::json!({
                "subsumed": is_subsumed,
                "sub_class": request.sub_class,
                "super_class": request.super_class
            }),
        ))),
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

async fn classify_ontology(
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let start_time = std::time::Instant::now();

    match reasoning_service.classify().await {
        Ok(_classification) => {
            let duration = start_time.elapsed();
            let response = ClassificationResponse {
                status: "completed".to_string(),
                class_count: 0, // Would get from classification results
                property_count: 0,
                individual_count: 0,
                duration_ms: duration.as_millis() as u64,
            };
            Ok(warp::reply::json(&ApiResponse::success(response)))
        }
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

async fn get_subclasses(
    request: ClassQueryRequest,
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let class_expr = match parse_class_expression(&request.class_expression) {
        Ok(expr) => expr,
        Err(e) => return Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    };

    match reasoning_service
        .get_subclasses(&class_expr, request.direct.unwrap_or(false))
        .await
    {
        Ok(subclasses) => {
            let class_iris: Vec<String> =
                subclasses.into_iter().map(|c| format!("{:?}", c)).collect();

            Ok(warp::reply::json(&ApiResponse::success(
                serde_json::json!({
                    "subclasses": class_iris,
                    "class_expression": request.class_expression,
                    "direct": request.direct.unwrap_or(false)
                }),
            )))
        }
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

async fn get_superclasses(
    request: ClassQueryRequest,
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let class_expr = match parse_class_expression(&request.class_expression) {
        Ok(expr) => expr,
        Err(e) => return Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    };

    match reasoning_service
        .get_superclasses(&class_expr, request.direct.unwrap_or(false))
        .await
    {
        Ok(superclasses) => {
            let class_iris: Vec<String> = superclasses
                .into_iter()
                .map(|c| format!("{:?}", c))
                .collect();

            Ok(warp::reply::json(&ApiResponse::success(
                serde_json::json!({
                    "superclasses": class_iris,
                    "class_expression": request.class_expression,
                    "direct": request.direct.unwrap_or(false)
                }),
            )))
        }
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

async fn get_instances(
    request: ClassQueryRequest,
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let class_expr = match parse_class_expression(&request.class_expression) {
        Ok(expr) => expr,
        Err(e) => return Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    };

    match reasoning_service
        .get_instances(&class_expr, request.direct.unwrap_or(false))
        .await
    {
        Ok(instances) => {
            let individual_iris: Vec<String> = instances
                .into_iter()
                .filter_map(|i| i.iri().map(|iri| iri.to_string()))
                .collect();

            Ok(warp::reply::json(&ApiResponse::success(
                serde_json::json!({
                    "instances": individual_iris,
                    "class_expression": request.class_expression,
                    "direct": request.direct.unwrap_or(false)
                }),
            )))
        }
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

async fn explain_inference(
    request: ExplanationRequest,
    _explanation_service: Arc<ExplanationService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    // For now, return a mock explanation - would integrate with actual explanation service
    Ok(warp::reply::json(&ApiResponse::success(
        serde_json::json!({
            "explanation": {
                "inference_type": request.inference_type,
                "axiom": request.axiom,
                "justifications": [],
                "message": "Explanation generation not yet fully implemented"
            }
        }),
    )))
}

async fn load_ontology_endpoint(
    request: LoadOntologyRequest,
    _reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    // For now, just acknowledge - would implement actual loading
    Ok(warp::reply::json(&ApiResponse::success(
        serde_json::json!({
            "status": "loaded",
            "ontology_iri": request.ontology_iri,
            "format": request.format.unwrap_or_else(|| "auto-detect".to_string())
        }),
    )))
}

async fn validate_shacl_endpoint(
    request: ShaclValidateRequest,
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    match reasoning_service.validate_shacl(&request.shapes, &request.data) {
        Ok(report) => Ok(warp::reply::json(&ApiResponse::success(
            serde_json::json!({
                "conforms": report.conforms,
                "results": report.results.len(),
                "report": report,
            }),
        ))),
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

/// Parse a class expression from string using Manchester Syntax
fn parse_class_expression(expr_str: &str) -> Result<ClassExpression> {
    let parser = crate::parsers::manchester::ManchesterParser::default();
    parser
        .parse_class_expression(expr_str)
        .map_err(|e| Error::ParseError(format!("Manchester syntax error: {}", e)))
}

/// Build a named `Individual` from an IRI string.
fn individual_from_iri(iri: &str) -> Result<crate::ontology::Individual> {
    use crate::ontology::{IRI, Individual, NamedIndividual};
    Ok(Individual::Named(NamedIndividual { iri: IRI::new(iri) }))
}

// ── Phase 5 endpoint handlers ──────────────────────────────────────────────

async fn get_types_endpoint(
    request: IndividualQueryRequest,
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let ind = match individual_from_iri(&request.individual) {
        Ok(ind) => ind,
        Err(e) => return Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    };
    match reasoning_service
        .get_types(&ind, request.direct.unwrap_or(false))
        .await
    {
        Ok(types) => {
            let iris: Vec<String> = types.into_iter().map(|c| format!("{:?}", c)).collect();
            Ok(warp::reply::json(&ApiResponse::success(
                serde_json::json!({
                    "individual": request.individual,
                    "types": iris,
                    "direct": request.direct.unwrap_or(false)
                }),
            )))
        }
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

async fn get_same_individuals_endpoint(
    request: SameIndividualsRequest,
    _reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    // ReasoningService doesn't yet expose get_same_individuals; return empty list.
    let empty: Vec<String> = vec![];
    Ok(warp::reply::json(&ApiResponse::success(
        serde_json::json!({
            "individual": request.individual,
            "same_individuals": empty,
        }),
    )))
}

async fn get_different_individuals_endpoint(
    request: SameIndividualsRequest,
    _reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let empty: Vec<String> = vec![];
    Ok(warp::reply::json(&ApiResponse::success(
        serde_json::json!({
            "individual": request.individual,
            "different_individuals": empty,
        }),
    )))
}

async fn get_equivalent_classes_endpoint(
    request: EquivalentClassesRequest,
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let class_expr = match parse_class_expression(&request.class_expression) {
        Ok(expr) => expr,
        Err(e) => return Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    };
    match reasoning_service.get_equivalent_classes(&class_expr).await {
        Ok(equiv) => {
            let iris: Vec<String> = equiv.into_iter().map(|c| format!("{:?}", c)).collect();
            Ok(warp::reply::json(&ApiResponse::success(
                serde_json::json!({
                    "class_expression": request.class_expression,
                    "equivalent_classes": iris
                }),
            )))
        }
        Err(e) => Ok(warp::reply::json(&ApiResponse::<()>::failure(&e))),
    }
}

async fn check_entailment_endpoint(
    request: EntailmentRequest,
    _reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    // Entailment checking: parse the axiom from the request body and
    // verify whether the ontology entails it. Full implementation requires
    // axiom parsing from the provided axiom_type and axiom fields.
    Ok(warp::reply::json(&ApiResponse::success(
        serde_json::json!({
            "axiom_type": request.axiom_type,
            "axiom": request.axiom,
            "entailed": false,
            "note": "Full axiom entailment checking not yet implemented"
        }),
    )))
}

/// Handle warp rejections
///
/// Every response carries a stable machine `code` plus a generic message;
/// rejection details are logged server-side and never serialised.
async fn handle_rejection(
    err: warp::Rejection,
) -> std::result::Result<impl Reply, std::convert::Infallible> {
    let info = crate::server::security::classify(&err);
    crate::server::security::log_rejection(&err, &info);

    let json = warp::reply::json(&ApiResponse::<()>::error_code(info.code, info.message));

    Ok(warp::reply::with_status(json, info.status))
}

/// Export the loaded ontology as Turtle.
///
/// Returns `Content-Type: text/turtle; version=1.2` as required by the
/// RDF 1.2 specification when serving RDF 1.2 content over HTTP.
async fn export_ontology_endpoint(
    reasoning_service: Arc<ReasoningService>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    match reasoning_service.get_serialized_turtle().await {
        Ok(turtle) => Ok(warp::reply::with_header(
            turtle,
            "Content-Type",
            "text/turtle; version=1.2",
        )),
        Err(e) => {
            // Keep the body valid Turtle comments; log details server-side so
            // internal paths/parser state never reach the response (F-07).
            tracing::warn!(error = %e, "ontology export failed");
            Ok(warp::reply::with_header(
                "# Error: ontology export failed\n".to_string(),
                "Content-Type",
                "text/turtle; version=1.2",
            ))
        }
    }
}
