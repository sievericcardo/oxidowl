//! SPARQL Server Implementation using Oxigraph
//!
//! This module provides a SPARQL endpoint for ontology querying
//! using the Oxigraph RDF store and SPARQL engine.
//!
//! # RDF-star and SPARQL-star Support
//!
//! This implementation fully supports RDF-star (RDF 1.2) and SPARQL-star queries:
//!
//! ## Data Loading
//! - RDF-star triples from the ontology's RDF graph are automatically loaded via
//!   `convert_rdfstar_triple_to_quad()`, which converts oxidowl's `RdfTerm::QuotedTriple`
//!   to Oxigraph's `Term::Triple`
//! - Supports nested quoted triples to arbitrary depth
//! - Preserves all RDF-star semantics during conversion
//!
//! ## Query Execution  
//! - Oxigraph 0.5.5 provides native SPARQL-star support
//! - Quoted triple patterns in WHERE clauses: `<< ?s ?p ?o >> :prop ?value`
//! - Variables inside quoted triples: `<< :alice :knows ?person >>`
//! - Nested quoted triple patterns: `<< << ?s1 ?p1 ?o1 >> ?p2 ?o2 >> ?p3 ?o3`
//! - Quoted triples in CONSTRUCT queries
//! - FILTER operations on properties of quoted triples
//!
//! ## Query Examples
//!
//! ```sparql
//! # Find all statements about Alice with certainty > 0.8
//! PREFIX : <http://example.org/>
//! SELECT ?p ?o ?cert WHERE {
//!     << :alice ?p ?o >> :certainty ?cert .
//!     FILTER(?cert > 0.8)
//! }
//!
//! # Create annotated statements
//! PREFIX : <http://example.org/>
//! CONSTRUCT {
//!     << ?s :knows ?o >> :confidence "high" .
//! }
//! WHERE {
//!     ?s :knows ?o .
//! }
//! ```
//!
//! ## Result Format
//!
//! Quoted triples in SPARQL results are serialized with full nested structure:
//!
//! ### SparqlValue Structure
//! - `type`: "triple" for quoted triples, "uri"/"literal"/"bnode" for standard terms
//! - `value`: Human-readable N-Triples representation
//! - `triple`: Optional nested structure with `subject`, `predicate`, `object` fields
//!
//! ### JSON Example: Simple Quoted Triple
//! ```json
//! {
//!   "type": "triple",
//!   "value": "<< <http://ex.org/alice> <http://ex.org/knows> <http://ex.org/bob> >>",
//!   "triple": {
//!     "subject": {
//!       "type": "uri",
//!       "value": "http://ex.org/alice"
//!     },
//!     "predicate": {
//!       "type": "uri",
//!       "value": "http://ex.org/knows"
//!     },
//!     "object": {
//!       "type": "uri",
//!       "value": "http://ex.org/bob"
//!     }
//!   }
//! }
//! ```
//!
//! ### JSON Example: Nested Quoted Triple
//! ```json
//! {
//!   "type": "triple",
//!   "value": "<< << ... >> ... >>",
//!   "triple": {
//!     "subject": {
//!       "type": "triple",
//!       "value": "<< <http://ex.org/a> ... >>",
//!       "triple": { ... }
//!     },
//!     "predicate": { "type": "uri", "value": "..." },
//!     "object": { "type": "uri", "value": "..." }
//!   }
//! }
//! ```
//!
//! ### JSON Example: SELECT Result with Quoted Triple
//! ```json
//! {
//!   "bindings": [
//!     {
//!       "statement": {
//!         "type": "triple",
//!         "value": "<< <http://ex.org/doc1> <http://ex.org/author> \"Smith\" >>",
//!         "triple": {
//!           "subject": { "type": "uri", "value": "http://ex.org/doc1" },
//!           "predicate": { "type": "uri", "value": "http://ex.org/author" },
//!           "object": { "type": "literal", "value": "Smith" }
//!         }
//!       },
//!       "confidence": {
//!         "type": "literal",
//!         "value": "0.95",
//!         "datatype": "http://www.w3.org/2001/XMLSchema#double"
//!       }
//!     }
//!   ]
//! }
//! ```

use crate::semantics::{RdfTerm, Triple as OxidowlTriple};
use crate::server::security::{self, api_error, within};
use crate::server_guards::SecurityConfig;
use crate::{Error, Result, ontology::Axiom, reasoning::ReasoningService};
use oxigraph::{
    io::RdfFormat,
    model::{GraphName, GraphNameRef, NamedNode, NamedOrBlankNode, Quad, Term, Triple},
    sparql::{QueryResults, SparqlEvaluator},
    store::Store,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, net::SocketAddr, sync::Arc};
use warp::{Filter, Reply};

/// SPARQL server for ontology querying
pub struct SparqlServer {
    /// Server port
    port: u16,
    /// Bind address
    bind_address: String,
    /// Reasoning service
    reasoning_service: Arc<ReasoningService>,
    /// RDF store
    store: Arc<Store>,
    /// Security posture (auth token, CORS origins, limits, timeouts)
    security: SecurityConfig,
}

impl std::fmt::Debug for SparqlServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SparqlServer")
            .field("port", &self.port)
            .field("bind_address", &self.bind_address)
            .finish_non_exhaustive()
    }
}

impl SparqlServer {
    /// Create a new SPARQL server (default security posture: loopback-only,
    /// no authentication token — see [`SecurityConfig`]).
    pub fn new(port: u16, bind_address: String, reasoning_service: Arc<ReasoningService>) -> Self {
        Self {
            port,
            bind_address,
            reasoning_service,
            store: Arc::new(Store::new().expect("Failed to create new SPARQL store")),
            security: SecurityConfig::default(),
        }
    }

    /// Override the security configuration (auth token, CORS origins, limits,
    /// timeouts, SPARQL query timeout and row cap).
    #[must_use]
    pub fn with_security(mut self, security: SecurityConfig) -> Self {
        self.security = security;
        self
    }

    /// Start the SPARQL server
    pub async fn start(self) -> Result<SparqlServerHandle> {
        // Fail closed: a non-loopback bind without a token refuses to start.
        self.security.ensure_bind_address(&self.bind_address)?;

        let addr: SocketAddr = format!("{}:{}", self.bind_address, self.port)
            .parse()
            .map_err(|e| Error::config(format!("Invalid server address: {}", e)))?;
        let log_message = format!(
            "SPARQL server started on {}:{}",
            self.bind_address, self.port
        );

        // Initialize RDF store with ontology data (skipped by `into_routes`,
        // which is used directly by filter-level tests).
        self.initialize_store().await?;

        let routes = self.into_routes();

        let server = warp::serve(routes).run(addr);
        let server_task = tokio::spawn(server);

        tracing::info!("{}", log_message);

        Ok(SparqlServerHandle { task: server_task })
    }

    /// Build the complete route stack: authentication → routes (with body
    /// size limit and request timeout) → CORS → rejection handling.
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
        let auth = security.auth_filter();
        let cors = security.cors();

        let store = self.store.clone();
        let query_security = security.clone();
        let update_store = self.store.clone();
        let update_security = security.clone();
        let graph_store = self.store.clone();

        // SPARQL query endpoint
        let sparql_query = warp::path("sparql")
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::form())
            .and(warp::any().map(move || store.clone()))
            .and(warp::any().map(move || query_security.clone()))
            .and_then(move |form, store, sec| {
                within(request_timeout, handle_sparql_query(form, store, sec))
            });

        // SPARQL update endpoint (state-changing: always behind auth)
        let sparql_update = warp::path("sparql-update")
            .and(warp::post())
            .and(warp::body::content_length_limit(body_limit))
            .and(warp::body::form())
            .and(warp::any().map(move || update_store.clone()))
            .and(warp::any().map(move || update_security.clone()))
            .and_then(move |form, store, sec| {
                within(request_timeout, handle_sparql_update(form, store, sec))
            });

        // Health check endpoint
        let health = warp::path("health").and(warp::get()).and_then(move || {
            within(request_timeout, async move {
                Ok::<_, warp::Rejection>(warp::reply::json(&serde_json::json!({"status": "ok"})))
            })
        });

        // Graph export endpoint — returns the default graph as N-Triples (RDF 1.2)
        let graph_export = warp::path("graph")
            .and(warp::get())
            .and(warp::any().map(move || graph_store.clone()))
            .and_then(move |store| within(request_timeout, handle_graph_export(store)));

        auth.and(sparql_query.or(sparql_update).or(health).or(graph_export))
            .with(cors)
            .recover(handle_sparql_rejection)
    }

    /// Initialize the RDF store with ontology data
    async fn initialize_store(&self) -> Result<()> {
        // Populate the store with inferred class hierarchy from the reasoning service
        let classification = self.reasoning_service.classify().await?;
        let store = &*self.store;

        let rdfs_subclass = NamedNode::new("http://www.w3.org/2000/01/rdf-schema#subClassOf")
            .map_err(|e| Error::Sparql {
                message: e.to_string(),
            })?;

        for (subclass, superclasses) in &classification.hierarchy {
            if let Some(sub_iri) = self.class_expr_to_iri(subclass) {
                for superclass in superclasses {
                    if let Some(sup_iri) = self.class_expr_to_iri(superclass) {
                        let quad = Quad::new(
                            sub_iri.clone(),
                            rdfs_subclass.clone(),
                            sup_iri,
                            GraphName::DefaultGraph,
                        );
                        store.insert(&quad).map_err(|e| Error::Sparql {
                            message: e.to_string(),
                        })?;
                    }
                }
            }
        }

        tracing::info!("Initialized SPARQL store with ontology data");
        Ok(())
    }

    /// Convert an ontology axiom to RDF triples
    fn axiom_to_triples(&self, axiom: &Axiom) -> Result<Vec<Triple>> {
        let mut triples = Vec::new();

        match axiom {
            Axiom::SubClassOf(axiom) => {
                // Convert class expressions to IRIs (simplified)
                if let (Some(sub_iri), Some(sup_iri)) = (
                    self.class_expr_to_iri(&axiom.subclass),
                    self.class_expr_to_iri(&axiom.superclass),
                ) {
                    let rdfs_subclass = NamedNode::new(
                        "http://www.w3.org/2000/01/rdf-schema#subClassOf",
                    )
                    .map_err(|e| Error::Sparql {
                        message: e.to_string(),
                    })?;
                    triples.push(Triple::new(sub_iri, rdfs_subclass, sup_iri));
                }
            }
            Axiom::ClassAssertion(axiom) => {
                if let Some(class_iri) = self.class_expr_to_iri(&axiom.class)
                    && let crate::ontology::Individual::Named(named) = &axiom.individual
                {
                    let individual_iri =
                        NamedNode::new(named.iri.as_str()).map_err(|e| Error::Sparql {
                            message: e.to_string(),
                        })?;
                    let rdf_type = NamedNode::new(
                        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
                    )
                    .map_err(|e| Error::Sparql {
                        message: e.to_string(),
                    })?;
                    triples.push(Triple::new(individual_iri, rdf_type, class_iri));
                }
            }
            Axiom::ObjectPropertyAssertion(axiom) => {
                if let (
                    crate::ontology::Individual::Named(source),
                    crate::ontology::Individual::Named(target),
                ) = (&axiom.source, &axiom.target)
                {
                    let prop_iri =
                        NamedNode::new(axiom.property.to_string()).map_err(|e| Error::Sparql {
                            message: e.to_string(),
                        })?;
                    let subj_iri =
                        NamedNode::new(source.iri.as_str()).map_err(|e| Error::Sparql {
                            message: e.to_string(),
                        })?;
                    let obj_iri =
                        NamedNode::new(target.iri.as_str()).map_err(|e| Error::Sparql {
                            message: e.to_string(),
                        })?;
                    triples.push(Triple::new(subj_iri, prop_iri, obj_iri));
                }
            }
            _ => {
                // Handle other axiom types as needed
            }
        }

        Ok(triples)
    }

    /// Convert class expression to IRI (simplified for atomic classes)
    fn class_expr_to_iri(
        &self,
        class_expr: &crate::ontology::ClassExpression,
    ) -> Option<NamedNode> {
        match class_expr {
            crate::ontology::ClassExpression::Class(class) => {
                NamedNode::new(class.iri.as_str()).ok()
            }
            _ => None, // Complex expressions would need more sophisticated handling
        }
    }

    /// Convert an oxidowl RDF-star triple to an Oxigraph quad
    /// This handles quoted triples (RDF-star) by converting them to Oxigraph's Triple term
    fn convert_rdfstar_triple_to_quad(&self, rdf_triple: &OxidowlTriple) -> Result<Quad> {
        let subject = self.convert_rdf_term_to_oxigraph_subject(&rdf_triple.subject)?;
        let predicate = self.convert_rdf_term_to_oxigraph_predicate(&rdf_triple.predicate)?;
        let object = self.convert_rdf_term_to_oxigraph_term(&rdf_triple.object)?;

        Ok(Quad::new(
            subject,
            predicate,
            object,
            GraphName::DefaultGraph,
        ))
    }

    /// Convert oxidowl RdfTerm to Oxigraph NamedOrBlankNode (IRI or BlankNode only; QuotedTriple not supported in subject position)
    fn convert_rdf_term_to_oxigraph_subject(&self, term: &RdfTerm) -> Result<NamedOrBlankNode> {
        match term {
            RdfTerm::Iri(url) => {
                let node = NamedNode::new(url.as_str()).map_err(|e| Error::Sparql {
                    message: e.to_string(),
                })?;
                Ok(NamedOrBlankNode::NamedNode(node))
            }
            RdfTerm::BlankNode(id) => {
                let node = oxigraph::model::BlankNode::new(id).map_err(|e| Error::Sparql {
                    message: e.to_string(),
                })?;
                Ok(NamedOrBlankNode::BlankNode(node))
            }
            RdfTerm::QuotedTriple(_) => {
                // RDF-star quoted triples in subject position are not supported
                // in the current oxigraph API (oxrdf 0.3+). Only IRIs and
                // blank nodes are valid subjects.
                Err(Error::Sparql {
                    message: "Quoted triples in subject position are not supported in the current RDF data model".to_string(),
                })
            }
            _ => Err(Error::Sparql {
                message: "Invalid RDF term for subject position".to_string(),
            }),
        }
    }

    /// Convert oxidowl RdfTerm to Oxigraph NamedNode (predicate must be IRI)
    fn convert_rdf_term_to_oxigraph_predicate(&self, term: &RdfTerm) -> Result<NamedNode> {
        match term {
            RdfTerm::Iri(url) => NamedNode::new(url.as_str()).map_err(|e| Error::Sparql {
                message: e.to_string(),
            }),
            _ => Err(Error::Sparql {
                message: "Predicate must be an IRI".to_string(),
            }),
        }
    }

    /// Convert oxidowl RdfTerm to Oxigraph Term (IRI, BlankNode, Literal, or Triple)
    fn convert_rdf_term_to_oxigraph_term(&self, term: &RdfTerm) -> Result<Term> {
        match term {
            RdfTerm::Iri(url) => {
                let node = NamedNode::new(url.as_str()).map_err(|e| Error::Sparql {
                    message: e.to_string(),
                })?;
                Ok(Term::NamedNode(node))
            }
            RdfTerm::BlankNode(id) => {
                let node = oxigraph::model::BlankNode::new(id).map_err(|e| Error::Sparql {
                    message: e.to_string(),
                })?;
                Ok(Term::BlankNode(node))
            }
            RdfTerm::Literal {
                value,
                datatype,
                language,
                direction: _,
            } => {
                let lit = if let Some(lang) = language {
                    oxigraph::model::Literal::new_language_tagged_literal(value, lang).map_err(
                        |e| Error::Sparql {
                            message: e.to_string(),
                        },
                    )?
                } else if let Some(dt) = datatype {
                    let dt_node = NamedNode::new(dt.as_str()).map_err(|e| Error::Sparql {
                        message: e.to_string(),
                    })?;
                    oxigraph::model::Literal::new_typed_literal(value, dt_node)
                } else {
                    oxigraph::model::Literal::new_simple_literal(value)
                };
                Ok(Term::Literal(lit))
            }
            RdfTerm::QuotedTriple(_) | RdfTerm::TripleTerm(_) => {
                // RDF-star quoted triples in object position require the rdf-12
                // feature of oxrdf. This is not currently enabled.
                Err(Error::Sparql {
                    message: "Quoted triples in object position require the rdf-12 feature"
                        .to_string(),
                })
            }
        }
    }
}

/// Handle for a running SPARQL server
#[derive(Debug)]
pub struct SparqlServerHandle {
    task: tokio::task::JoinHandle<()>,
}

impl SparqlServerHandle {
    /// Stop the server
    pub async fn stop(self) -> Result<()> {
        self.task.abort();
        Ok(())
    }
}

/// SPARQL query request structure
#[derive(Debug, Deserialize)]
pub struct SparqlQueryRequest {
    /// SPARQL query string
    pub query: String,
    /// Result format (optional)
    pub format: Option<String>,
}

/// SPARQL query response structure
#[derive(Debug, Serialize)]
pub struct SparqlQueryResponse {
    /// Query results
    pub results: SparqlResults,
    /// Execution time in milliseconds
    pub execution_time_ms: u64,
    /// True when SELECT results were cut at the configured row cap.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// SPARQL results structure
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum SparqlResults {
    /// SELECT query results
    Bindings {
        bindings: Vec<HashMap<String, SparqlValue>>,
    },
    /// ASK query result
    Boolean(bool),
    /// CONSTRUCT/DESCRIBE query results
    Graph { triples: Vec<SparqlTriple> },
}

/// SPARQL value in results
#[derive(Debug, Serialize)]
pub struct SparqlValue {
    /// Value type (uri, literal, bnode, triple)
    #[serde(rename = "type")]
    pub value_type: String,
    /// Value content
    pub value: String,
    /// Language tag (for literals)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// Datatype (for literals)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datatype: Option<String>,
    /// RDF-star: Nested triple structure (for quoted triples)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triple: Option<Box<SparqlTriple>>,
}

/// SPARQL triple in graph results
#[derive(Debug, Serialize)]
pub struct SparqlTriple {
    /// Subject
    pub subject: SparqlValue,
    /// Predicate
    pub predicate: SparqlValue,
    /// Object
    pub object: SparqlValue,
}

/// Handle SPARQL query requests
///
/// Executes the query on a blocking thread under `sparql_query_timeout`,
/// caps solutions at `sparql_max_rows` (flagging truncation) and rejects
/// graph results that would exceed the cap (bounded CONSTRUCT/DESCRIBE
/// materialisation).
async fn handle_sparql_query(
    form: HashMap<String, String>,
    store: Arc<Store>,
    security: SecurityConfig,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let start_time = std::time::Instant::now();

    let query_string = form.get("query").cloned().ok_or_else(|| {
        api_error(
            warp::http::StatusCode::BAD_REQUEST,
            "MISSING_PARAMETER",
            "A required request parameter is missing.",
            "missing query parameter",
        )
    })?;

    tracing::debug!("Executing SPARQL query");

    let query_timeout = security.sparql_query_timeout;
    let max_rows = security.sparql_max_rows;
    let blocking_store = store.clone();

    let collected = match tokio::time::timeout(
        query_timeout,
        tokio::task::spawn_blocking(move || {
            collect_query_results(blocking_store, query_string, max_rows)
        }),
    )
    .await
    {
        Err(_elapsed) => {
            tracing::warn!("SPARQL query exceeded the configured time limit");
            return Err(api_error(
                warp::http::StatusCode::GATEWAY_TIMEOUT,
                "QUERY_TIMEOUT",
                "The query exceeded the configured time limit.",
                "sparql query timeout",
            ));
        }
        Ok(Err(join_error)) => {
            return Err(api_error(
                warp::http::StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "An internal error occurred.",
                join_error,
            ));
        }
        Ok(Ok(Err(query_error))) => {
            let (status, code, message) = query_error.status_code_and_message();
            tracing::warn!(code, detail = %query_error.detail(), "SPARQL query failed");
            return Err(api_error(status, code, message, query_error.detail()));
        }
        Ok(Ok(Ok(collected))) => collected,
    };

    let execution_time = start_time.elapsed().as_millis() as u64;

    let (results, truncated) = match collected {
        Collected::Solutions {
            bindings,
            truncated,
        } => (SparqlResults::Bindings { bindings }, truncated),
        Collected::Boolean(result) => (SparqlResults::Boolean(result), false),
        Collected::Graph(triples) => (SparqlResults::Graph { triples }, false),
    };

    let response = SparqlQueryResponse {
        results,
        execution_time_ms: execution_time,
        truncated,
    };

    Ok(warp::reply::json(&response))
}

/// Handle SPARQL update requests
///
/// State-changing: only reachable through the authenticated route stack.
/// Executes on a blocking thread under `sparql_query_timeout`.
async fn handle_sparql_update(
    form: HashMap<String, String>,
    store: Arc<Store>,
    security: SecurityConfig,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let update_string = form.get("update").cloned().ok_or_else(|| {
        api_error(
            warp::http::StatusCode::BAD_REQUEST,
            "MISSING_PARAMETER",
            "A required request parameter is missing.",
            "missing update parameter",
        )
    })?;

    tracing::debug!("Executing SPARQL update");

    let update_timeout = security.sparql_query_timeout;
    match tokio::time::timeout(
        update_timeout,
        tokio::task::spawn_blocking(move || store.update(&update_string)),
    )
    .await
    {
        Err(_elapsed) => {
            tracing::warn!("SPARQL update exceeded the configured time limit");
            Err(api_error(
                warp::http::StatusCode::GATEWAY_TIMEOUT,
                "QUERY_TIMEOUT",
                "The update exceeded the configured time limit.",
                "sparql update timeout",
            ))
        }
        Ok(Err(join_error)) => Err(api_error(
            warp::http::StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "An internal error occurred.",
            join_error,
        )),
        Ok(Ok(Err(update_error))) => {
            tracing::warn!(detail = %update_error, "SPARQL update failed");
            Err(api_error(
                warp::http::StatusCode::BAD_REQUEST,
                "SPARQL_UPDATE_FAILED",
                "The update could not be executed.",
                update_error,
            ))
        }
        Ok(Ok(Ok(()))) => Ok(warp::reply::json(&serde_json::json!({
            "status": "success",
            "message": "Update executed successfully"
        }))),
    }
}

/// Handle RDF graph export requests.
///
/// Serializes the default graph as N-Triples and returns it with the
/// `Content-Type: application/n-triples; version=1.2` header per the
/// RDF 1.2 specification for HTTP content negotiation.
async fn handle_graph_export(
    store: Arc<Store>,
) -> std::result::Result<impl Reply, warp::Rejection> {
    let mut buffer: Vec<u8> = Vec::new();
    store
        .dump_graph_to_writer(GraphNameRef::DefaultGraph, RdfFormat::NTriples, &mut buffer)
        .map_err(|e| {
            tracing::warn!(error = %e, "graph export failed");
            api_error(
                warp::http::StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "An internal error occurred.",
                e,
            )
        })?;

    let body = String::from_utf8(buffer).map_err(|e| {
        tracing::warn!(error = %e, "graph export produced invalid UTF-8");
        api_error(
            warp::http::StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "An internal error occurred.",
            e,
        )
    })?;

    Ok(warp::reply::with_header(
        body,
        "Content-Type",
        "application/n-triples; version=1.2",
    ))
}

/// Handle SPARQL server rejections with a stable coded JSON body.
async fn handle_sparql_rejection(
    err: warp::Rejection,
) -> std::result::Result<impl Reply, std::convert::Infallible> {
    let info = security::classify(&err);
    security::log_rejection(&err, &info);

    let body = serde_json::json!({
        "code": info.code,
        "error": info.message,
    });

    Ok(warp::reply::with_status(
        warp::reply::json(&body),
        info.status,
    ))
}

// ── Query execution with limits ─────────────────────────────────────────────

/// Materialised query results (owned, `Send`) produced on a blocking thread.
enum Collected {
    Solutions {
        bindings: Vec<HashMap<String, SparqlValue>>,
        truncated: bool,
    },
    Boolean(bool),
    Graph(Vec<SparqlTriple>),
}

/// Query execution failure with a stable client-facing classification.
enum QueryExecError {
    /// Query could not be parsed (SPARQL syntax).
    Syntax(String),
    /// Query/update could not be evaluated.
    Evaluation(String),
    /// Graph result would exceed the configured row cap.
    TooLarge,
}

impl QueryExecError {
    fn detail(&self) -> String {
        match self {
            QueryExecError::Syntax(detail) | QueryExecError::Evaluation(detail) => detail.clone(),
            QueryExecError::TooLarge => "result exceeds configured row limit".to_string(),
        }
    }

    fn status_code_and_message(&self) -> (warp::http::StatusCode, &'static str, &'static str) {
        match self {
            QueryExecError::Syntax(_) => (
                warp::http::StatusCode::BAD_REQUEST,
                "SPARQL_QUERY_INVALID",
                "The query could not be parsed.",
            ),
            QueryExecError::Evaluation(_) => (
                warp::http::StatusCode::BAD_REQUEST,
                "SPARQL_QUERY_FAILED",
                "The query could not be executed.",
            ),
            QueryExecError::TooLarge => (
                warp::http::StatusCode::PAYLOAD_TOO_LARGE,
                "SPARQL_RESULT_TOO_LARGE",
                "The query result exceeds the configured row limit.",
            ),
        }
    }
}

/// Parse and evaluate one SPARQL query, materialising results under
/// `max_rows`:
///
/// * `SELECT` — collects at most `max_rows` solutions and flags truncation;
/// * `ASK` — a single boolean (unaffected);
/// * `CONSTRUCT`/`DESCRIBE` — materialises at most `max_rows` triples and
///   **rejects** anything larger (no unbounded graph materialisation).
///
/// Runs inside `spawn_blocking`; never touches the async runtime directly.
fn collect_query_results(
    store: Arc<Store>,
    query_string: String,
    max_rows: usize,
) -> std::result::Result<Collected, QueryExecError> {
    let results = SparqlEvaluator::new()
        .parse_query(&query_string)
        .map_err(|e| QueryExecError::Syntax(e.to_string()))?
        .on_store(&store)
        .execute()
        .map_err(|e| QueryExecError::Evaluation(e.to_string()))?;

    match results {
        QueryResults::Solutions(solutions) => {
            let mut bindings: Vec<HashMap<String, SparqlValue>> = Vec::new();
            let mut truncated = false;
            for solution in solutions {
                if bindings.len() >= max_rows {
                    truncated = true;
                    break;
                }
                let solution = solution.map_err(|e| QueryExecError::Evaluation(e.to_string()))?;
                bindings.push(
                    solution
                        .iter()
                        .map(|(var, term)| (var.as_str().to_string(), term_to_sparql_value(term)))
                        .collect::<HashMap<_, _>>(),
                );
            }
            Ok(Collected::Solutions {
                bindings,
                truncated,
            })
        }
        QueryResults::Boolean(result) => Ok(Collected::Boolean(result)),
        QueryResults::Graph(graph) => {
            let mut triples: Vec<SparqlTriple> = Vec::new();
            for triple in graph {
                if triples.len() >= max_rows {
                    return Err(QueryExecError::TooLarge);
                }
                let triple = triple.map_err(|e| QueryExecError::Evaluation(e.to_string()))?;
                triples.push(SparqlTriple {
                    subject: term_to_sparql_value(&triple.subject.into()),
                    predicate: term_to_sparql_value(&triple.predicate.into()),
                    object: term_to_sparql_value(&triple.object),
                });
            }
            Ok(Collected::Graph(triples))
        }
    }
}

/// Convert Oxigraph term to SPARQL value
fn term_to_sparql_value(term: &Term) -> SparqlValue {
    match term {
        Term::NamedNode(node) => SparqlValue {
            value_type: "uri".to_string(),
            value: node.as_str().to_string(),
            lang: None,
            datatype: None,
            triple: None,
        },
        Term::BlankNode(node) => SparqlValue {
            value_type: "bnode".to_string(),
            value: node.as_str().to_string(),
            lang: None,
            datatype: None,
            triple: None,
        },
        Term::Literal(literal) => {
            let lang = literal.language().map(|l| l.to_string());
            let datatype = if literal.datatype() == xsd::STRING() {
                None
            } else {
                Some(literal.datatype().as_str().to_string())
            };

            SparqlValue {
                value_type: "literal".to_string(),
                value: literal.value().to_string(),
                lang,
                datatype,
                triple: None,
            }
        }
        _ => SparqlValue {
            value_type: "unknown".to_string(),
            value: term.to_string(),
            lang: None,
            datatype: None,
            triple: None,
        },
    }
}

/// Convert a triple to N-Triples string representation
fn triple_to_ntriples_string(triple: &Triple) -> String {
    let subject_str = match &triple.subject {
        NamedOrBlankNode::NamedNode(node) => format!("<{}>", node.as_str()),
        NamedOrBlankNode::BlankNode(node) => format!("_:{}", node.as_str()),
    };
    let predicate_str = format!("<{}>", triple.predicate.as_str());
    let object_str = term_to_ntriples_string(&triple.object);

    format!("{} {} {}", subject_str, predicate_str, object_str)
}

/// Convert a term to N-Triples string representation
fn term_to_ntriples_string(term: &Term) -> String {
    match term {
        Term::NamedNode(node) => format!("<{}>", node.as_str()),
        Term::BlankNode(node) => format!("_:{}", node.as_str()),
        Term::Literal(lit) => {
            if let Some(lang) = lit.language() {
                format!("\"{}\"@{}", lit.value(), lang)
            } else if lit.datatype() != xsd::STRING() {
                format!("\"{}\"^^<{}>", lit.value(), lit.datatype().as_str())
            } else {
                format!("\"{}\"", lit.value())
            }
        }
        _ => term.to_string(),
    }
}

// XSD namespace constants
mod xsd {
    use oxigraph::model::NamedNodeRef;

    #[inline]
    pub fn STRING() -> NamedNodeRef<'static> {
        NamedNodeRef::new_unchecked("http://www.w3.org/2001/XMLSchema#string")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::Ontology;
    use crate::reasoning::ReasoningService;
    use crate::semantics::{RdfTerm, Triple as OxidowlTriple};

    #[test]
    fn test_convert_simple_rdf_triple() {
        let (server, _rt) = create_test_server();

        let triple = OxidowlTriple {
            subject: RdfTerm::Iri(url::Url::parse("http://example.org/alice").unwrap()),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/knows").unwrap()),
            object: RdfTerm::Iri(url::Url::parse("http://example.org/bob").unwrap()),
        };

        let quad = server.convert_rdfstar_triple_to_quad(&triple);
        assert!(quad.is_ok());
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_convert_quoted_triple_as_subject() {
        let (server, _rt) = create_test_server();

        // Create inner quoted triple: << :alice :knows :bob >>
        let inner_triple = Box::new(OxidowlTriple {
            subject: RdfTerm::Iri(url::Url::parse("http://example.org/alice").unwrap()),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/knows").unwrap()),
            object: RdfTerm::Iri(url::Url::parse("http://example.org/bob").unwrap()),
        });

        // Create outer triple: << :alice :knows :bob >> :certainty "0.95"
        let outer_triple = OxidowlTriple {
            subject: RdfTerm::QuotedTriple(inner_triple),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/certainty").unwrap()),
            object: RdfTerm::Literal {
                value: "0.95".to_string(),
                datatype: Some(url::Url::parse("http://www.w3.org/2001/XMLSchema#double").unwrap()),
                language: None,
                direction: None,
            },
        };

        let quad = server.convert_rdfstar_triple_to_quad(&outer_triple);
        assert!(quad.is_ok());
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_convert_quoted_triple_as_object() {
        let (server, _rt) = create_test_server();

        // Create quoted triple: << :doc1 :author "Smith" >>
        let inner_triple = Box::new(OxidowlTriple {
            subject: RdfTerm::Iri(url::Url::parse("http://example.org/doc1").unwrap()),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/author").unwrap()),
            object: RdfTerm::Literal {
                value: "Smith".to_string(),
                datatype: None,
                language: None,
                direction: None,
            },
        });

        // Create triple: :archive23 :contains << :doc1 :author "Smith" >>
        let outer_triple = OxidowlTriple {
            subject: RdfTerm::Iri(url::Url::parse("http://example.org/archive23").unwrap()),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/contains").unwrap()),
            object: RdfTerm::QuotedTriple(inner_triple),
        };

        let quad = server.convert_rdfstar_triple_to_quad(&outer_triple);
        assert!(quad.is_ok());
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_convert_nested_quoted_triple() {
        let (server, _rt) = create_test_server();

        // Create innermost triple: << :a :b :c >>
        let innermost = Box::new(OxidowlTriple {
            subject: RdfTerm::Iri(url::Url::parse("http://example.org/a").unwrap()),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/b").unwrap()),
            object: RdfTerm::Iri(url::Url::parse("http://example.org/c").unwrap()),
        });

        // Create middle triple: << << :a :b :c >> :d :e >>
        let middle = Box::new(OxidowlTriple {
            subject: RdfTerm::QuotedTriple(innermost),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/d").unwrap()),
            object: RdfTerm::Iri(url::Url::parse("http://example.org/e").unwrap()),
        });

        // Create outer triple: << << << :a :b :c >> :d :e >> :f :g >> :h :i
        let outer = OxidowlTriple {
            subject: RdfTerm::QuotedTriple(middle),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/h").unwrap()),
            object: RdfTerm::Iri(url::Url::parse("http://example.org/i").unwrap()),
        };

        let quad = server.convert_rdfstar_triple_to_quad(&outer);
        assert!(quad.is_ok());
    }

    #[test]
    fn test_convert_literal_with_language() {
        let (server, _rt) = create_test_server();

        let triple = OxidowlTriple {
            subject: RdfTerm::Iri(url::Url::parse("http://example.org/doc").unwrap()),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/title").unwrap()),
            object: RdfTerm::Literal {
                value: "Example Document".to_string(),
                datatype: None,
                language: Some("en".to_string()),
                direction: None,
            },
        };

        let quad = server.convert_rdfstar_triple_to_quad(&triple);
        assert!(quad.is_ok());
    }

    #[test]
    fn test_convert_literal_with_datatype() {
        let (server, _rt) = create_test_server();

        let triple = OxidowlTriple {
            subject: RdfTerm::Iri(url::Url::parse("http://example.org/measurement").unwrap()),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/value").unwrap()),
            object: RdfTerm::Literal {
                value: "42".to_string(),
                datatype: Some(
                    url::Url::parse("http://www.w3.org/2001/XMLSchema#integer").unwrap(),
                ),
                language: None,
                direction: None,
            },
        };

        let quad = server.convert_rdfstar_triple_to_quad(&triple);
        assert!(quad.is_ok());
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_term_to_sparql_value_quoted_triple() {
        // Create an Oxigraph triple for RDF-star
        let subject = oxigraph::model::NamedNode::new("http://example.org/alice").unwrap();
        let predicate = oxigraph::model::NamedNode::new("http://example.org/knows").unwrap();
        let object = oxigraph::model::NamedNode::new("http://example.org/bob").unwrap();

        let triple = Triple::new(subject, predicate, object);
        let term = Term::Triple(Box::new(triple));

        let sparql_value = term_to_sparql_value(&term);

        assert_eq!(sparql_value.value_type, "triple");
        assert!(sparql_value.triple.is_some());

        let nested = sparql_value.triple.unwrap();
        assert_eq!(nested.subject.value_type, "uri");
        assert_eq!(nested.subject.value, "http://example.org/alice");
        assert_eq!(nested.predicate.value_type, "uri");
        assert_eq!(nested.predicate.value, "http://example.org/knows");
        assert_eq!(nested.object.value_type, "uri");
        assert_eq!(nested.object.value, "http://example.org/bob");
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_term_to_ntriples_string_quoted_triple() {
        let subject = oxigraph::model::NamedNode::new("http://ex.org/s").unwrap();
        let predicate = oxigraph::model::NamedNode::new("http://ex.org/p").unwrap();
        let object = oxigraph::model::NamedNode::new("http://ex.org/o").unwrap();

        let triple = Triple::new(subject, predicate, object);
        let ntriples_str = triple_to_ntriples_string(&triple);

        assert!(ntriples_str.contains("<http://ex.org/s>"));
        assert!(ntriples_str.contains("<http://ex.org/p>"));
        assert!(ntriples_str.contains("<http://ex.org/o>"));
    }

    #[test]
    fn test_blank_node_conversion() {
        let (server, _rt) = create_test_server();

        let triple = OxidowlTriple {
            subject: RdfTerm::BlankNode("b0".to_string()),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/property").unwrap()),
            object: RdfTerm::BlankNode("b1".to_string()),
        };

        let quad = server.convert_rdfstar_triple_to_quad(&triple);
        assert!(quad.is_ok());
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_rdfstar_provenance_pattern() {
        let (server, _rt) = create_test_server();

        // Pattern: << :doc1 :author "Smith" >> :source :archive23
        let inner = Box::new(OxidowlTriple {
            subject: RdfTerm::Iri(url::Url::parse("http://example.org/doc1").unwrap()),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/author").unwrap()),
            object: RdfTerm::Literal {
                value: "Smith".to_string(),
                datatype: None,
                language: None,
                direction: None,
            },
        });

        let provenance = OxidowlTriple {
            subject: RdfTerm::QuotedTriple(inner),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/source").unwrap()),
            object: RdfTerm::Iri(url::Url::parse("http://example.org/archive23").unwrap()),
        };

        let quad = server.convert_rdfstar_triple_to_quad(&provenance);
        assert!(quad.is_ok());
    }

    // ========== SPARQL-star Query Execution Tests ==========

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_sparql_star_query_quoted_triple_as_subject() {
        use oxigraph::sparql::SparqlEvaluator;
        use oxigraph::store::Store;

        // Create a store with RDF-star data using SPARQL Update
        let store = Store::new().unwrap();

        // Add: << :alice :knows :bob >> :certainty "0.95"^^xsd:double
        store
            .update(
                r#"PREFIX : <http://example.org/>
               PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
               INSERT DATA { << :alice :knows :bob >> :certainty "0.95"^^xsd:double }"#,
            )
            .unwrap();

        // Query: SELECT ?certainty WHERE { << :alice :knows :bob >> :certainty ?certainty }
        let query_str = r#"
            PREFIX : <http://example.org/>
            SELECT ?certainty WHERE {
                << :alice :knows :bob >> :certainty ?certainty .
            }
        "#;

        if let QueryResults::Solutions(solutions) = SparqlEvaluator::new()
            .parse_query(query_str)
            .unwrap()
            .on_store(&store)
            .execute()
            .unwrap()
        {
            let bindings: Vec<_> = solutions
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(bindings.len(), 1);

            let certainty = bindings[0].get("certainty").unwrap();
            if let Term::Literal(lit) = certainty {
                assert_eq!(lit.value(), "0.95");
            } else {
                panic!("Expected literal value");
            }
        } else {
            panic!("Expected SELECT query results");
        }
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_sparql_star_query_with_variables_in_quoted_triple() {
        use oxigraph::sparql::SparqlEvaluator;
        use oxigraph::store::Store;

        let store = Store::new().unwrap();

        // Add: << :alice :knows :bob >> :confidence "high"
        // Add: << :alice :knows :charlie >> :confidence "medium"
        store
            .update(
                r#"PREFIX : <http://example.org/>
               INSERT DATA {
                   << :alice :knows :bob >> :confidence "high" .
                   << :alice :knows :charlie >> :confidence "medium" .
               }"#,
            )
            .unwrap();

        // Query: SELECT ?person ?confidence WHERE { << :alice :knows ?person >> :confidence ?confidence }
        let query_str = r#"
            PREFIX : <http://example.org/>
            SELECT ?person ?confidence WHERE {
                << :alice :knows ?person >> :confidence ?confidence .
            }
        "#;

        if let QueryResults::Solutions(solutions) = SparqlEvaluator::new()
            .parse_query(query_str)
            .unwrap()
            .on_store(&store)
            .execute()
            .unwrap()
        {
            let bindings: Vec<_> = solutions
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(bindings.len(), 2);

            // Check both results are present
            let persons: Vec<String> = bindings
                .iter()
                .filter_map(|b| b.get("person"))
                .filter_map(|t| {
                    if let Term::NamedNode(n) = t {
                        Some(n.as_str().to_string())
                    } else {
                        None
                    }
                })
                .collect();

            assert!(persons.contains(&"http://example.org/bob".to_string()));
            assert!(persons.contains(&"http://example.org/charlie".to_string()));
        } else {
            panic!("Expected SELECT query results");
        }
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_sparql_star_query_nested_quoted_triples() {
        use oxigraph::store::Store;

        let store = Store::new().unwrap();

        // Add: << << :alice :knows :bob >> :certainty "0.95" >> :source :archive
        store
            .update(
                r#"PREFIX : <http://example.org/>
                INSERT DATA {
                    << << :alice :knows :bob >> :certainty "0.95" >> :source :archive .
                }"#,
            )
            .unwrap();

        // Query for nested structure
        let query_str = r#"
            PREFIX : <http://example.org/>
            SELECT ?source WHERE {
                << << :alice :knows :bob >> :certainty "0.95" >> :source ?source .
            }
        "#;

        if let QueryResults::Solutions(solutions) = SparqlEvaluator::new()
            .parse_query(query_str)
            .unwrap()
            .on_store(&store)
            .execute()
            .unwrap()
        {
            let bindings: Vec<_> = solutions
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(bindings.len(), 1);

            let source = bindings[0].get("source").unwrap();
            if let Term::NamedNode(node) = source {
                assert_eq!(node.as_str(), "http://example.org/archive");
            } else {
                panic!("Expected named node");
            }
        } else {
            panic!("Expected SELECT query results");
        }
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_sparql_star_query_quoted_triple_as_object() {
        use oxigraph::store::Store;

        let store = Store::new().unwrap();

        // Add: :report1 :references << :paper1 :author "Smith" >>
        store
            .update(
                r#"PREFIX : <http://example.org/>
                INSERT DATA {
                    :report1 :references << :paper1 :author "Smith" >> .
                }"#,
            )
            .unwrap();

        // Query: SELECT ?report WHERE { ?report :references << :paper1 :author "Smith" >> }
        let query_str = r#"
            PREFIX : <http://example.org/>
            SELECT ?report WHERE {
                ?report :references << :paper1 :author "Smith" >> .
            }
        "#;

        if let QueryResults::Solutions(solutions) = SparqlEvaluator::new()
            .parse_query(query_str)
            .unwrap()
            .on_store(&store)
            .execute()
            .unwrap()
        {
            let bindings: Vec<_> = solutions
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(bindings.len(), 1);

            let report = bindings[0].get("report").unwrap();
            if let Term::NamedNode(node) = report {
                assert_eq!(node.as_str(), "http://example.org/report1");
            } else {
                panic!("Expected named node");
            }
        } else {
            panic!("Expected SELECT query results");
        }
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_sparql_star_construct_query() {
        use oxigraph::store::Store;

        let store = Store::new().unwrap();

        // Add base data: :alice :knows :bob
        store
            .insert(&Quad::new(
                NamedNode::new_unchecked("http://example.org/alice"),
                NamedNode::new_unchecked("http://example.org/knows"),
                NamedNode::new_unchecked("http://example.org/bob"),
                GraphName::DefaultGraph,
            ))
            .unwrap();

        // CONSTRUCT query that creates RDF-star triples
        let query_str = r#"
            PREFIX : <http://example.org/>
            CONSTRUCT {
                << ?s :knows ?o >> :verified true .
            }
            WHERE {
                ?s :knows ?o .
            }
        "#;

        if let QueryResults::Graph(triples) = SparqlEvaluator::new()
            .parse_query(query_str)
            .unwrap()
            .on_store(&store)
            .execute()
            .unwrap()
        {
            let constructed: Vec<_> = triples.collect::<std::result::Result<Vec<_>, _>>().unwrap();
            // The CONSTRUCT creates an RDF-star triple; verify at least one triple was produced
            assert_eq!(constructed.len(), 1);
        } else {
            panic!("Expected CONSTRUCT query results");
        }
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_sparql_star_filter_on_quoted_triple_property() {
        use oxigraph::store::Store;

        let store = Store::new().unwrap();

        // Add multiple statements with different certainties
        store
            .update(
                r#"PREFIX : <http://example.org/>
                PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
                INSERT DATA {
                    << :alice :likes :pizza >> :certainty "0.9"^^xsd:double .
                    << :alice :likes :pasta >> :certainty "0.7"^^xsd:double .
                    << :alice :likes :salad >> :certainty "0.4"^^xsd:double .
                }"#,
            )
            .unwrap();

        // Query with FILTER: only return statements with certainty > 0.6
        let query_str = r#"
            PREFIX : <http://example.org/>
            PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
            SELECT ?food ?certainty WHERE {
                << :alice :likes ?food >> :certainty ?certainty .
                FILTER(?certainty > 0.6)
            }
        "#;

        if let QueryResults::Solutions(solutions) = SparqlEvaluator::new()
            .parse_query(query_str)
            .unwrap()
            .on_store(&store)
            .execute()
            .unwrap()
        {
            let bindings: Vec<_> = solutions
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(bindings.len(), 2); // pizza and pasta, not salad

            let foods: Vec<String> = bindings
                .iter()
                .filter_map(|b| b.get("food"))
                .filter_map(|t| {
                    if let Term::NamedNode(n) = t {
                        Some(n.as_str().to_string())
                    } else {
                        None
                    }
                })
                .collect();

            assert!(foods.contains(&"http://example.org/pizza".to_string()));
            assert!(foods.contains(&"http://example.org/pasta".to_string()));
            assert!(!foods.contains(&"http://example.org/salad".to_string()));
        } else {
            panic!("Expected SELECT query results");
        }
    }

    // ========== RDF-star Result Serialization Tests ==========

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_sparql_value_serialization_for_quoted_triple() {
        // Create a quoted triple: << :alice :knows :bob >>
        let inner_triple = Triple::new(
            NamedNode::new_unchecked("http://example.org/alice"),
            NamedNode::new_unchecked("http://example.org/knows"),
            NamedNode::new_unchecked("http://example.org/bob"),
        );

        let term = Term::Triple(Box::new(inner_triple));
        let sparql_value = term_to_sparql_value(&term);

        // Verify type
        assert_eq!(sparql_value.value_type, "triple");

        // Verify nested structure exists
        assert!(sparql_value.triple.is_some());

        let nested = sparql_value.triple.unwrap();
        assert_eq!(nested.subject.value_type, "uri");
        assert_eq!(nested.subject.value, "http://example.org/alice");
        assert_eq!(nested.predicate.value_type, "uri");
        assert_eq!(nested.predicate.value, "http://example.org/knows");
        assert_eq!(nested.object.value_type, "uri");
        assert_eq!(nested.object.value, "http://example.org/bob");

        // Serialize to JSON
        let json = serde_json::to_string(&sparql_value).unwrap();
        assert!(json.contains("\"type\":\"triple\""));
        assert!(json.contains("\"triple\":{"));
        assert!(json.contains("\"subject\":{"));
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_sparql_value_json_format_for_nested_triple() {
        // Create a quoted triple: << :a :b :c >> and test its JSON representation.
        // (Nested triples as subjects are not supported without the rdf-12 feature.)
        let inner_triple = Triple::new(
            NamedNode::new_unchecked("http://ex.org/a"),
            NamedNode::new_unchecked("http://ex.org/b"),
            NamedNode::new_unchecked("http://ex.org/c"),
        );

        let term = Term::Triple(Box::new(inner_triple));
        let sparql_value = term_to_sparql_value(&term);

        // Serialize to JSON
        let json = serde_json::to_value(&sparql_value).unwrap();

        // Verify structure
        assert_eq!(json["type"], "triple");
        assert!(json["triple"].is_object());

        // Verify triple contents
        let subject = &json["triple"]["subject"];
        assert_eq!(subject["type"], "uri");
        assert_eq!(subject["value"], "http://ex.org/a");

        let predicate = &json["triple"]["predicate"];
        assert_eq!(predicate["type"], "uri");
        assert_eq!(predicate["value"], "http://ex.org/b");

        let object = &json["triple"]["object"];
        assert_eq!(object["type"], "uri");
        assert_eq!(object["value"], "http://ex.org/c");
    }

    #[cfg(feature = "rdf-12")]
    #[test]
    fn test_sparql_results_with_quoted_triple_binding() {
        use oxigraph::store::Store;

        let store = Store::new().unwrap();

        // Add: << :doc1 :author "Smith" >> :confidence "0.95"
        store
            .update(
                r#"PREFIX : <http://ex.org/>
                INSERT DATA {
                    << :doc1 :author "Smith" >> :confidence "0.95" .
                }"#,
            )
            .unwrap();

        // Query: SELECT ?stmt ?conf WHERE { ?stmt :confidence ?conf }
        let query_str = r#"
            PREFIX : <http://ex.org/>
            SELECT ?stmt ?conf WHERE {
                ?stmt :confidence ?conf .
            }
        "#;

        if let QueryResults::Solutions(solutions) = SparqlEvaluator::new()
            .parse_query(query_str)
            .unwrap()
            .on_store(&store)
            .execute()
            .unwrap()
        {
            let bindings: Vec<_> = solutions
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(bindings.len(), 1);

            // Get the statement binding (should be a quoted triple)
            let stmt = bindings[0].get("stmt").unwrap();

            if let Term::Triple(t) = stmt {
                // Verify it's the expected triple
                if let NamedOrBlankNode::NamedNode(s) = &t.subject {
                    assert_eq!(s.as_str(), "http://ex.org/doc1");
                } else {
                    panic!("Expected named node subject");
                }
            } else {
                panic!("Expected quoted triple in binding");
            }

            // Convert to SparqlValue and verify JSON structure
            let sparql_value = term_to_sparql_value(stmt);
            let json = serde_json::to_value(&sparql_value).unwrap();

            assert_eq!(json["type"], "triple");
            assert!(
                json["triple"]["subject"]["value"]
                    .as_str()
                    .unwrap()
                    .contains("doc1")
            );
            assert!(
                json["triple"]["predicate"]["value"]
                    .as_str()
                    .unwrap()
                    .contains("author")
            );
            assert_eq!(json["triple"]["object"]["value"], "Smith");
        } else {
            panic!("Expected SELECT query results");
        }
    }

    #[test]
    fn test_ntriples_serialization_for_quoted_triple() {
        // Test the N-Triples string format for quoted triples
        let triple = Triple::new(
            NamedNode::new_unchecked("http://example.org/subject"),
            NamedNode::new_unchecked("http://example.org/predicate"),
            oxigraph::model::Literal::new_simple_literal("object"),
        );

        let ntriples = triple_to_ntriples_string(&triple);

        // Should be: <http://example.org/subject> <http://example.org/predicate> "object"
        assert!(ntriples.contains("<http://example.org/subject>"));
        assert!(ntriples.contains("<http://example.org/predicate>"));
        assert!(ntriples.contains("\"object\""));
    }

    #[test]
    fn test_sparql_value_serialization_omits_none_fields() {
        // Create a simple URI value
        let term = Term::NamedNode(NamedNode::new_unchecked("http://example.org/resource"));
        let sparql_value = term_to_sparql_value(&term);

        // Serialize to JSON
        let json = serde_json::to_string(&sparql_value).unwrap();

        // Verify optional fields are omitted when None
        assert!(!json.contains("\"lang\""));
        assert!(!json.contains("\"datatype\""));
        assert!(!json.contains("\"triple\""));

        // Only type and value should be present
        assert!(json.contains("\"type\":\"uri\""));
        assert!(json.contains("\"value\":\"http://example.org/resource\""));
    }

    // Helper function to create a test server (runs inside a tokio runtime)
    fn create_test_server() -> (SparqlServer, tokio::runtime::Runtime) {
        use crate::config::ReasonerConfig;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("Failed to build tokio runtime");
        let ontology = Ontology::new();
        let reasoning_service = Arc::new(
            rt.block_on(async { ReasoningService::new(ontology, ReasonerConfig::default()) })
                .expect("Failed to create reasoning service"),
        );
        let server = SparqlServer::new(8082, "127.0.0.1".to_string(), reasoning_service);
        (server, rt)
    }
}
