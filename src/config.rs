//! Configuration management for Oxidowl
//!
//! This module handles loading and managing configuration settings that control
//! the behavior of the reasoning engine, servers, and other components.

use crate::{Error, Result};
use enumset::{EnumSet, EnumSetType};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// Features that can be enabled in reasoning
#[derive(EnumSetType, Debug, Serialize, Deserialize)]
pub enum ReasoningFeature {
    /// Enable optimizations
    Optimizations,
    /// Enable explanation generation
    Explanations,
    /// Enable clash detection
    ClashDetection,
    /// Enable blockers cache (HermiT-style)
    BlockersCache,
}

/// Features that can be enabled in the cache
#[derive(EnumSetType, Debug, Serialize, Deserialize)]
pub enum CacheFeature {
    /// Enable satisfiability cache
    Satisfiability,
    /// Enable completion graph cache
    CompletionGraph,
    /// Enable unsatisfiability cache
    Unsatisfiability,
}

/// Features that can be enabled on the server
#[derive(EnumSetType, Debug, Serialize, Deserialize)]
pub enum ServerFeature {
    /// Enable server on startup
    Server,
    /// Enable CORS headers
    Cors,
    /// Enable `OWLlink` server
    OWLlink,
    /// Enable SPARQL endpoint
    SPARQL,
    /// Enable REST API
    RestAPI,
}

/// Performance features that can be enabled
#[derive(EnumSetType, Debug, Serialize, Deserialize)]
pub enum PerformanceFeature {
    /// Enable parallel tableau expansion
    ParallelExpansion,
    /// Enable SIMD optimizations
    SIMD,
    /// Enable NUMA-aware allocation
    NumaAwareness,
    /// Enable lock-free concurrent data structures
    LockFree,
    /// Enable persistent data structures for structural sharing
    PersistentCollections,
}

/// Import / remote-fetch network policy — the `[import]` config section.
///
/// This is the SSRF defence-in-depth policy for `owl:imports` resolution and
/// every other document-controlled HTTP(S) fetch:
///
/// - **Remote imports are denied by default** (`allow_remote_imports = false`).
///   With the default config an `http(s)` `owl:imports` IRI is *never* fetched
///   (no DNS query, no socket): it is skipped with a warning and the reason is
///   recorded, while `file://`/local imports keep working.  Opt in with
///   `allow_remote_imports = true` (config) or by calling an explicit
///   fetch API directly.
/// - When remote imports are enabled, every request **and every redirect hop**
///   is validated: the URL scheme must be `http`/`https` **and** listed in
///   `import_allowed_schemes`; the host must not be `localhost` / `*.local` /
///   `*.internal`; and **every** resolved IP address must not be loopback,
///   RFC1918 private, link-local (`169.254.0.0/16`, `fe80::/10`),
///   unique-local (`fc00::/7`), unspecified, multicast or an IPv4-mapped
///   private address (cloud-metadata endpoints such as `169.254.169.254` are
///   rejected).
/// - `import_timeout_secs` bounds connect + read time, `import_max_bytes`
///   aborts a streaming response that exceeds the cap, and
///   `import_max_redirects` caps (manual, re-validated) redirect hops.
///
/// `#[serde(default)]` (container level): a config file without an `[import]`
/// section, or missing individual keys, falls back to `ImportConfig::default()`
/// — legacy configs keep parsing unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImportConfig {
    /// Whether `owl:imports` may open network connections at all.
    /// Default `false` (default-deny remote imports).
    pub allow_remote_imports: bool,
    /// Connect + read timeout for remote import fetches, in seconds.
    /// Default 30.
    pub import_timeout_secs: u64,
    /// Maximum number of response bytes read for a remote import before the
    /// fetch is aborted (streaming cap — the body is never buffered past this
    /// limit). Default 16 MiB.
    pub import_max_bytes: u64,
    /// Maximum number of redirect hops; each hop is re-validated against this
    /// policy (scheme + host + resolved IPs) before being followed.
    /// Default 3.
    pub import_max_redirects: u32,
    /// URL schemes permitted for remote imports (case-insensitive).
    /// Default `["https", "http"]`; `file` is handled separately as a local
    /// path and must not be listed here.
    pub import_allowed_schemes: Vec<String>,
    /// Optional root directory that **every** local (`file://`, absolute or
    /// relative) import path must canonicalize under.  Default `None`.
    ///
    /// # Posture decision (backlog F-08)
    ///
    /// - **`None` (default) = local-CLI trust.**  This is the historical
    ///   behaviour and stays the default: a document's `owl:imports` may name
    ///   any path the process can read (the operator runs `OxidOWL` locally and
    ///   controls the files).  Nothing is confined, nothing is rewritten.
    /// - **Set it for service deployments.**  With a root configured, every
    ///   local path is canonicalized (resolving `..` components *and*
    ///   symlinks) and must live **under** the canonicalized root; anything
    ///   else is rejected with a clear error before the file is opened.  The
    ///   root itself is canonicalized fail-closed, so a missing/unreadable
    ///   root refuses local imports instead of silently widening the window.
    ///
    /// ```toml
    /// [import]
    /// local_root = "/srv/ontologies"   # service posture; omit for CLI trust
    /// ```
    ///
    /// Applied on every local read path: `ImportManager` file resolution,
    /// the async `ImportResolver`, `OntologyLoader` (import closure and its
    /// explicit `load_file`/`load_gzip`/`load_xz` entry points) and
    /// `FileDocumentSource`/`GzipDocumentSource` when a root is attached.
    pub local_root: Option<PathBuf>,
}

impl Default for ImportConfig {
    fn default() -> Self {
        Self {
            allow_remote_imports: false,
            import_timeout_secs: 30,
            import_max_bytes: 16 * 1024 * 1024, // 16 MiB
            import_max_redirects: 3,
            import_allowed_schemes: vec!["https".to_string(), "http".to_string()],
            // F-08: `None` = local-CLI trust (no confinement).  Service
            // deployments set `local_root` to confine every local import
            // path under one canonicalized directory.
            local_root: None,
        }
    }
}

/// Prometheus observability settings — the `[observability]` config section.
///
/// This type has **no dependencies beyond `std`** and is compiled
/// unconditionally: config files and the CLI parse identically whether or not
/// the `metrics` feature is enabled. `#[serde(default)]` (container level)
/// keeps every shipped/legacy config byte-compatible — an absent section or a
/// partial table falls back to [`ObservabilityConfig::default()`].
///
/// ```toml
/// [observability]
/// enabled = true            # collection; false = no registry, route or textfile
/// endpoint_enabled = true   # GET /metrics (top-level, inherits auth)
/// textfile_path = "/var/lib/node_exporter/textfile_collector/oxidowl.prom"
/// ```
///
/// A missing parent directory is **not** a parse-time error: it is warned and
/// skipped at write time, so a collector directory created after startup works.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ObservabilityConfig {
    /// Collection switch, default `true`. When `false` nothing is installed:
    /// no registry, no `GET /metrics` route and no textfile write. An explicit
    /// `--metrics-file <PATH>` CLI flag overrides this to `true`.
    pub enabled: bool,
    /// `GET /metrics` route switch, default `true`. Only meaningful when
    /// `enabled` is also true; disabled means the route is not registered
    /// (404 through the server's existing rejection handler).
    pub endpoint_enabled: bool,
    /// Optional node_exporter textfile target, default `None`. Written
    /// atomically at startup and graceful shutdown in server mode, and after
    /// each batch command when configured (or via `--metrics-file`).
    pub textfile_path: Option<PathBuf>,
    /// RTLOla runtime monitor, default enabled (only active with the
    /// `runtime-monitoring` feature). See [`RuntimeMonitoringConfig`].
    #[serde(default)]
    pub runtime_monitoring: RuntimeMonitoringConfig,
}

/// Opt-in RTLOla runtime monitoring (`[observability.runtime_monitoring]`).
///
/// This type is compiled unconditionally and is **inert** unless the
/// `runtime-monitoring` feature is enabled: no thread, channel or spec file is
/// touched in a build without it. `#[serde(default)]` keeps every existing
/// config byte-compatible; an absent section enables monitoring by default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeMonitoringConfig {
    /// Collection switch, default `true` when the feature is on. Set `false`
    /// here or use `--no-runtime-monitoring` to keep the monitor thread off.
    pub enabled: bool,
    /// Optional operator spec file. `None` uses the built-in spec. The file is
    /// size-capped, bounded-read and parsed as text (never as a path/URL).
    pub spec_path: Option<PathBuf>,
}

impl Default for RuntimeMonitoringConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            spec_path: None,
        }
    }
}

impl RuntimeMonitoringConfig {
    /// Apply the two monitor CLI overrides in a fixed, order-independent
    /// precedence: a spec file opts in, but `--no-runtime-monitoring` wins
    /// last regardless of flag order on the command line.
    pub fn apply_cli_overrides(
        &mut self,
        spec_path: Option<PathBuf>,
        disable: bool,
    ) -> crate::Result<()> {
        if let Some(path) = spec_path {
            if path.as_os_str().is_empty() {
                return Err(crate::Error::config(
                    "--monitor-spec cannot be an empty path".to_string(),
                ));
            }
            self.spec_path = Some(path);
            self.enabled = true;
        }
        if disable {
            self.enabled = false;
        }
        Ok(())
    }
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            endpoint_enabled: true,
            textfile_path: None,
            runtime_monitoring: RuntimeMonitoringConfig::default(),
        }
    }
}

/// Main configuration structure for Oxidowl
///
/// `#[serde(default)]` (container level): any missing section/field is filled
/// from `ReasonerConfig::default()` instead of failing with
/// `TOML parse error … missing field …`.  Unknown keys are ignored (no
/// `deny_unknown_fields`), so legacy/partial configs keep loading even when
/// new fields (e.g. A8 `enable_absorption_classification`) are introduced.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReasonerConfig {
    /// General settings for the reasoning engine
    pub reasoning: ReasoningConfig,
    /// Cache settings for optimizing reasoning performance
    pub cache: CacheConfig,
    /// Server configuration for the reasoning service
    pub server: ServerConfig,
    /// Logging configuration for debugging and monitoring
    pub logging: LoggingConfig,
    /// Performance tuning parameters
    pub performance: PerformanceConfig,
    /// Import / remote-fetch network policy (`[import]` section).
    /// Remote `owl:imports` are **denied by default**; see [`ImportConfig`].
    pub import: ImportConfig,
    /// Prometheus observability (`[observability]` section). Optional: absent
    /// sections use [`ObservabilityConfig::default()`], so existing config
    /// files need no new keys. See [`ObservabilityConfig`].
    pub observability: ObservabilityConfig,
}

/// Configuration for core reasoning tasks
///
/// Container-level `#[serde(default)]`: fields absent from a `[reasoning]`
/// table fall back to `ReasoningConfig::default()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReasoningConfig {
    /// Throw when a query is asked of an inconsistent ontology (HermiT's
    /// `throwInconsistentOntologyException`, on by default).
    ///
    /// * **`true`** (default) — `is_consistent()` still answers `false`, but
    ///   every other reasoning query (classification, realisation, instance /
    ///   type / property / individual queries, entailment, OWLAPI reads)
    ///   returns `Error::InconsistentOntology`. This is HermiT's behaviour at
    ///   its default configuration; on an inconsistent ontology every axiom
    ///   is entailed, so concrete answers would be vacuous.
    /// * **`false`** — global opt-out (HermiT's `-kNE`): all of those queries
    ///   answer as before (ex falso / asserted-only). This also un-gates the
    ///   three queries gated before this option existed (`get_instances`,
    ///   `get_types`, conjunctive queries): the flag governs all query gates,
    ///   not only the newly added ones. Explanations and unchecked helpers are
    ///   never gated in either mode.
    #[serde(default = "default_throw_inconsistent_ontology_exception")]
    pub throw_inconsistent_ontology_exception: bool,

    /// Engine-selection strategy: `Traditional` (default, historical
    /// behaviour), `Hypertableau` (one-time warning only; `OXIDOWL_HYPER`
    /// stays the hyper switch) or `ProfileOptimised` (specialised OWL 2 EL/RL
    /// profile reasoner with sound fallback).  See [`TableauAlgorithm`].
    pub tableau_algorithm: TableauAlgorithm,
    /// Blocking strategy for the tableau algorithm
    pub blocking_strategy: BlockingStrategy,
    /// Strategy for expanding the tableau
    pub expansion_strategy: ExpansionStrategy,
    /// Enabled reasoning features
    pub features: EnumSet<ReasoningFeature>,
    /// Maximum response time for reasoning tasks
    pub timeout: Option<Duration>,
    /// Maximum memory usage in MB for the reasoner.
    ///
    /// Enforced in-process by the RSS [`MemoryGuard`] wired into the tableau
    /// expansion loop, the classification / saturation loops and the EL
    /// completion worklist: when RSS exceeds this cap the reasoning call
    /// returns `Err("Memory limit exceeded: …")` instead of being OOM-killed.
    /// `None` or `Some(0)` = unlimited (never enforced).  Defaults to 4096 MB.
    pub max_memory_mb: Option<u64>,
    /// Enable incremental reasoning
    pub incremental_reasoning: bool,
    /// Maximum tableau expansion depth
    pub max_expansion_depth: u32,
    /// Ignore unsupported datatypes (unknown datatype IRIs outside the OWL 2
    /// datatype map, and constraining facets this implementation does not know).
    ///
    /// Two defaults, both mirroring HermiT:
    ///
    /// * **`false`** — `Reasoner::new(ReasonerConfig::default())` and the CLI
    ///   behave like HermiT `new Configuration()`: a datatype the engine cannot
    ///   interpret is an `Err` (OWL 2 conformance §2.2.1).
    /// * **`true`** — [`crate::reasoner_api::TableauReasonerFactory`] and
    ///   `TableauOWLReasoner` behave like HermiT's OWLAPI factory
    ///   configuration: emit one warning per distinct unsupported IRI and treat
    ///   membership as *arbitrary* (undecided) — never assert membership and
    ///   never raise a clash from that range. The verdict therefore matches the
    ///   same ontology with the unsupported datatype use removed.
    ///
    /// Wired into the tableau's and the classification service's
    /// `DatatypeValidator`; the hypertableau engine deliberately stays strict
    /// and keeps declining unknown ranges (F26).
    pub ignore_unsupported_datatypes: bool,
    /// Dump DL clauses for debugging
    pub dump_clauses: bool,
    /// Clause dump file path
    pub clause_dump_file: Option<String>,
    /// Target OWL profile for optimization.
    ///
    /// Under `TableauAlgorithm::ProfileOptimised` it selects which profile
    /// reasoner may run: `Auto` auto-detects (EL first, then RL, then QL),
    /// `EL`/`RL`/`QL` pin one specialised engine (the QL engine answers
    /// conjunctive queries by rewriting and falls back per ontology/query)
    /// and `DL` opts out of the specialised engines entirely.
    /// Under `Traditional` it keeps its historical role (an explicit
    /// `DL`/`QL`/`RL` target disables the automatic EL fast path).
    pub target_profile: OWLProfile,
    /// Enable absorption + dependency-graph (Elgot-style) classification
    /// (workstream A8).  When enabled, deterministic GCIs are discharged by
    /// absorption + saturation + told subsumers and the tableau is invoked only
    /// for genuinely non-deterministic concepts.
    pub enable_absorption_classification: bool,
}

/// Serde default for [`ReasoningConfig::throw_inconsistent_ontology_exception`]:
/// HermiT's `throwInconsistentOntologyException` is on by default.
#[must_use]
fn default_throw_inconsistent_ontology_exception() -> bool {
    true
}

impl ReasoningConfig {
    /// Check if a specific feature is enabled
    #[must_use]
    pub fn is_enabled(&self, feature: ReasoningFeature) -> bool {
        self.features.contains(feature)
    }

    /// Enable a specific feature
    pub fn enable(&mut self, feature: ReasoningFeature) {
        self.features.insert(feature);
    }

    /// Disable a specific feature
    pub fn disable(&mut self, feature: ReasoningFeature) {
        self.features.remove(feature);
    }
}

/// Tableau algorithm options stored in `ReasoningConfig::tableau_algorithm`.
///
/// The field selects the **engine-selection strategy** (it never rewrites
/// `OXIDOWL_HYPER`, which stays the only switch for the hypertableau
/// engine):
///
/// * [`Self::Traditional`] — the default: the general classification service
///   plus the historical automatic OWL 2 EL fast path when `target_profile`
///   is `Auto`/`EL`.  Unchanged behaviour.
/// * [`Self::Hypertableau`] — unchanged: only the one-time delegation
///   warning fires and the experimental hypertableau adapter (which cannot
///   seed `ABoxes`) still delegates every check to the traditional engine;
///   the real hypertableau engine is selected with `OXIDOWL_HYPER=1`.
/// * [`Self::ProfileOptimised`] — **profile-optimised engine selection**
///   (`crate::profiles::selection`): the matching specialised profile
///   reasoner (OWL 2 EL, RL or QL — chosen from `target_profile` or by
///   auto-detection) classifies the ontology when it *conforms* to the
///   profile **and** every axiom is covered by that reasoner, with a sound
///   completeness guard (told-subsumption check + consistency gate) and an
///   automatic fallback to the general engine otherwise.  The OWL 2 QL
///   engine additionally answers conjunctive queries by rewriting them into
///   unions of told queries (`Reasoner::answer_conjunctive_query`), falling
///   back per query when the query lies outside the supported QL fragment;
///   non-conforming ontologies fall back entirely.  The engine that actually
///   ran is reported in
///   [`crate::core::reasoner::statistics::ReasoningStatistics::last_engine`]
///   (`"traditional"`, `"hypertableau"`, `"el-profile"`, `"rl-profile"`,
///   `"ql-profile"`).
///
/// Selectable from a TOML config file (`--config`), e.g.:
///
/// ```toml
/// [reasoning]
/// tableau_algorithm = "ProfileOptimised"   # or "Traditional" / "Hypertableau"
/// target_profile = "Auto"                  # Auto | EL | QL | RL | DL
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TableauAlgorithm {
    /// Traditional tableau algorithm — the default value of this field: the
    /// general engine plus the historical automatic EL fast path (see the
    /// enum docs).
    Traditional,
    /// Experimental hypertableau option — **does not switch engines**: it
    /// only affects the one-time delegation warning, and every check is
    /// still served by the traditional engine (see the enum docs). The real
    /// hypertableau engine is selected with `OXIDOWL_HYPER=1`.
    Hypertableau,
    /// Profile-optimised option — selects the specialised OWL 2 EL / RL
    /// profile reasoner when the ontology conforms and is fully covered by
    /// it, otherwise the general engine (see the enum docs).
    ProfileOptimised,
}

/// OWL 2 Profile types for optimization
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OWLProfile {
    /// Full OWL 2 DL
    DL,
    /// OWL 2 EL (Existential Language)
    EL,
    /// OWL 2 QL (Query Language)
    QL,
    /// OWL 2 RL (Rule Language)
    RL,
    /// Auto-detect profile
    Auto,
}

/// Blocking strategy for the tableau algorithm
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockingStrategy {
    /// Anywhere blocking
    Anywhere,
    /// Ancestor blocking
    Ancestor,
    /// Pairwise blocking
    Pairwise,
    /// Dynamic blocking (adaptive)
    Dynamic,
    /// Single blocking (HermiT-style)
    Single,
    /// Core blocking (HermiT-style)
    Core,
    /// Optimal blocking (HermiT-style)
    Optimal,
    /// Indexed anywhere blocking (O(1) lookup with hash-based index)
    Indexed,
}

/// Existential expansion strategy for the tableau
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum ExpansionStrategy {
    /// Creation order strategy
    CreationOrder,
    /// Individual reuse strategy
    IndividualReuse,
    /// Priority-based expansion
    Priority,
    /// EL expansion strategy (HermiT-style)
    EL,
    /// Optimal expansion strategy (HermiT-style)
    Optimal,
}

/// Configuration for caching mechanisms
///
/// Container-level `#[serde(default)]`: fields absent from a `[cache]` table
/// fall back to `CacheConfig::default()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheConfig {
    /// Enabled cache features
    pub features: EnumSet<CacheFeature>,
    /// Maximum size of the cache in MB
    pub max_cache_size_mb: u64,
    /// Time to live for cache entries
    pub cache_ttl: Option<std::time::Duration>,
    /// Cache eviction strategy
    pub eviction_strategy: CacheEvictionStrategy,
    /// Cache persistence settings
    pub persistence: bool,
}

impl CacheConfig {
    /// Check if a specific feature is enabled
    #[must_use]
    pub fn is_enabled(&self, feature: CacheFeature) -> bool {
        self.features.contains(feature)
    }

    /// Enable a specific feature
    pub fn enable(&mut self, feature: CacheFeature) {
        self.features.insert(feature);
    }

    /// Disable a specific feature
    pub fn disable(&mut self, feature: CacheFeature) {
        self.features.remove(feature);
    }
}

impl Default for CacheConfig {
    fn default() -> Self {
        let mut features = EnumSet::new();
        features.insert(CacheFeature::Satisfiability);
        features.insert(CacheFeature::CompletionGraph);

        Self {
            features,
            max_cache_size_mb: 100,
            cache_ttl: None,
            eviction_strategy: CacheEvictionStrategy::LRU,
            persistence: false,
        }
    }
}

/// Cache eviction strategies
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum CacheEvictionStrategy {
    /// Least Recently Used (LRU) eviction
    LRU,
    /// Least Frequently Used (LFU) eviction
    LFU,
    /// Time-based eviction
    TimeToLive,
    /// Random eviction
    Random,
}

/// Server configuration for the reasoning service
///
/// Container-level `#[serde(default)]`: fields absent from a `[server]` table
/// fall back to `ServerConfig::default()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Enabled server features
    pub features: EnumSet<ServerFeature>,
    /// Default port for the reasoning server
    pub port: u16,
    /// Default bind address for the server
    pub bind_address: String,
    /// Maximum number of concurrent connections
    pub max_connections: usize,
    /// Request timeout duration
    pub request_timeout: Duration,
    /// Maximum request size in bytes
    pub max_request_size: usize,
    /// `OWLlink` server port
    pub owllink_port: u16,
    /// SPARQL endpoint port
    pub sparql_port: u16,
    /// REST API port
    pub rest_api_port: u16,
}

impl ServerConfig {
    /// Check if a specific feature is enabled
    #[must_use]
    pub fn is_enabled(&self, feature: ServerFeature) -> bool {
        self.features.contains(feature)
    }

    /// Enable a specific feature
    pub fn enable(&mut self, feature: ServerFeature) {
        self.features.insert(feature);
    }

    /// Disable a specific feature
    pub fn disable(&mut self, feature: ServerFeature) {
        self.features.remove(feature);
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            features: EnumSet::empty(),
            port: 8080,
            bind_address: "127.0.0.1".to_string(),
            max_connections: 100,
            request_timeout: Duration::from_secs(30),
            max_request_size: 50 * 1024 * 1024,
            owllink_port: 8081,
            sparql_port: 8082,
            rest_api_port: 8080,
        }
    }
}

/// Logging configuration for the reasoner
///
/// Container-level `#[serde(default)]`: fields absent from a `[logging]` table
/// fall back to `LoggingConfig::default()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LoggingConfig {
    /// Logging level
    pub level: LogLevel,
    /// Enable or disable file logging
    pub enable_file_logging: bool,
    /// Path to the log file
    pub log_file_path: Option<String>,
    /// Log rotation settings in MB
    pub log_rotation_size_mb: u64,
    /// Maximum number of log files to keep
    pub max_log_files: u32,
}

impl Default for LoggingConfig {
    /// Same values as the `logging` section of `ReasonerConfig::default()`
    /// (the struct previously had no `Default`, which container-level
    /// `#[serde(default)]` requires).
    fn default() -> Self {
        Self {
            level: LogLevel::Info,
            enable_file_logging: false,
            log_file_path: None,
            log_rotation_size_mb: 100, // 100 MB
            max_log_files: 5,
        }
    }
}

/// Logging levels
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum LogLevel {
    /// Debug level logging
    Debug,
    /// Info level logging
    Info,
    /// Warning level logging
    Warning,
    /// Error level logging
    Error,
    /// Trace level logging
    Trace,
}

/// Performance configuration for the reasoner
///
/// Container-level `#[serde(default)]`: fields absent from a `[performance]`
/// table fall back to `PerformanceConfig::default()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformanceConfig {
    /// Performance profile (Low/Medium/High/Ultra)
    pub profile: PerformanceProfile,
    /// Number of threads for parallel reasoning (overrides profile default)
    pub worker_threads: Option<usize>,
    /// Enabled performance features
    pub features: EnumSet<PerformanceFeature>,
    /// Memory pool in MB
    pub memory_pool_size_mb: u64,
    /// Garbage collection threshold
    pub gc_threshold: f64,
    /// Maximum classification parallelism (concurrent subsumption tests)
    pub max_parallel_classification_tasks: Option<usize>,
    /// Per-probe deadline for the F-32 unsatisfiable-class sweep, in
    /// milliseconds.  `0` disables it (a probe then runs unbounded, which is
    /// the pre-F4 behaviour).
    ///
    /// The *effective* deadline of a probe is the smaller of this budget and
    /// what is left of [`Self::max_real_tableau_time_ms`], so the sweep's own
    /// time cap bounds the probe in flight — not only the gaps between
    /// probes.
    ///
    /// The sweep's contract is *incomplete but never wrong*: a probe that
    /// cannot decide within this budget aborts as `Unknown` and the class is
    /// simply **left unflagged** — a `C ⊑ owl:Nothing` edge is only ever
    /// published from a proven `Unsatisfiable` verdict.  Raise it (or set `0`)
    /// when completeness of the unsatisfiable-class list matters more than
    /// bounding a classification run; see README *Known Limitations*,
    /// "budgeted unsat sweep".
    pub unsat_sweep_probe_deadline_ms: u64,
    /// Total wall-clock budget for the whole F-32 unsatisfiable-class sweep,
    /// in milliseconds.  `0` disables it.
    ///
    /// In practice the pre-existing 250 ms *inter-probe* budget usually binds
    /// first (it stops the sweep after any probe that already overran), so
    /// this is the outer bound for configurations that raise that budget.
    pub unsat_sweep_total_deadline_ms: u64,
    /// Cap on the **full-tableau probes** the phase-3 fallback and the F-32
    /// unsatisfiable-class sweep may run per classification (was the
    /// compile-time `512` in `ClassificationService::new`).  `0` = unlimited.
    ///
    /// The cap is a completeness/performance trade, not a speed preset: it
    /// bounds how long one classification can spend in real-tableau probes
    /// on a very large ontology.  When it truncates, the sweep **signals**
    /// the truncation (`counters.bottom_sweep_truncated` + a `warn!` naming
    /// this key) and the classes beyond the budget keep their pre-existing,
    /// unflagged taxonomy row — *incomplete, never wrong*: only a proven
    /// `Unsatisfiable` verdict ever becomes a `C ⊑ owl:Nothing` edge.
    pub max_real_tableau_checks: usize,
    /// Total wall-clock budget for the **full-tableau probes** of the
    /// phase-3 fallback / F-32 sweep, in milliseconds (was the
    /// compile-time `250 ms` in `ClassificationService::new`).  `0` =
    /// unlimited.
    ///
    /// Same contract as [`Self::max_real_tableau_checks`]: an aborted or
    /// skipped probe leaves the class unflagged and the truncation is
    /// recorded, never silently dropped.  The budget is checked between
    /// probes **and** bounds the probe in flight — a probe may not start with
    /// less than the budget left, and its effective deadline is the smaller
    /// of this budget and [`Self::unsat_sweep_probe_deadline_ms`].  Raise it
    /// together with [`Self::unsat_sweep_total_deadline_ms`] when
    /// completeness of the unsatisfiable-class list matters more than
    /// bounding a run.
    pub max_real_tableau_time_ms: u64,
    /// Optional bound on the **explicit `get_unsatisfiable_classes` API** sweep,
    /// in satisfiability probes. `0` = unlimited (**default** — the API is
    /// complete, HermiT parity).
    ///
    /// This knob is deliberately separate from the classification budgets
    /// above: classification keeps its 512/250 ms caps, while the explicit API
    /// must never silently under-report a named class entailed
    /// `⊑ owl:Nothing`. A positive value is an explicit opt-out: when it is
    /// hit the API warns naming this key, increments
    /// [`crate::core::reasoner::statistics::ReasoningStatistics::unsat_api_truncations`]
    /// and returns a subset. Only classes not already proved bottom by the
    /// published hierarchy consume the bound.
    pub max_unsat_api_checks: usize,
    /// Explicit bound of the **bounded type-candidate policy** used by
    /// `Reasoner::get_types` and realisation: at most this many *derived
    /// candidate classes* (the named operands of complex `EquivalentClasses`
    /// definitions plus the named heads of complex GCIs —
    /// `SubClassOf(∃R.C, D)`, `SubClassOf(A ⊓ B, D)`, …) are checked against
    /// one individual per call.  `0` = unlimited.
    ///
    /// The bound is a completeness/performance trade: when it truncates the
    /// candidate list, the query **signals** the truncation instead of
    /// dropping the remaining entailed types silently — a `warn!` log line
    /// plus [`crate::core::reasoner::statistics::ReasoningStatistics::type_candidate_truncations`]
    /// in `Reasoner::get_statistics()`.  Raise the value (or set `0`) when
    /// completeness of the type list matters more than bounding a query on
    /// very large ontologies; see README *Known Limitations*,
    /// "bounded type-candidate policy".
    pub max_type_candidates: usize,
    /// Optional bound on the named-signature probes made on demand by the
    /// OWLAPI `getSubClasses` / `getSuperClasses` queries for a **complex**
    /// class expression (one or two entailment checks per named candidate).
    /// `0` = unlimited (**default** — a complete answer, HermiT parity).
    ///
    /// Simple named expressions are answered from the cached hierarchy and do
    /// not consume this budget. A positive value is a latency safety valve for
    /// very large ontologies: when it is hit the query warns naming this key
    /// and returns a **lower bound**, never an unsound answer.
    pub max_hierarchy_probe_candidates: usize,
    /// Explicit bound on the **fresh type-pair decisions** made by the
    /// derived disjoint-type scan of `get_different_individuals`: at most this
    /// many not-yet-memoised `(type, type)` disjointness checks per call.
    /// `0` = unlimited (**default**, HermiT parity).
    ///
    /// The scan is already memoised, so repeated types are free: the bound
    /// only bites on `ABoxes` with many *distinct* most-specific types. With
    /// the default `0` the answer is complete; a positive bound is a safety
    /// valve for pathological `ABoxes` and is **never silent** — when it is
    /// hit the call emits a `warn!` naming this key and increments
    /// [`crate::core::reasoner::statistics::ReasoningStatistics::different_individual_truncations`],
    /// so a lower bound can always be detected. Memoised decisions (and the
    /// explicit `DifferentIndividuals` answer) are unaffected by the bound.
    ///
    /// Cost of the default: the scan is `O(n·k + T²·c)` — `n` candidates with
    /// `k` most-specific types each, `T` distinct type pairs (memoised) and
    /// `c` the cost of one disjointness decision. `T` is at most the number
    /// of distinct types, so a pathological `ABox` with thousands of unique
    /// types can be expensive; raise this bound only if that latency matters
    /// more than completeness of the derived differences.
    pub max_disjoint_individual_pair_checks: usize,
}

/// Default per-probe deadline for the F-32 sweep (5 s).
pub const DEFAULT_UNSAT_SWEEP_PROBE_DEADLINE_MS: u64 = 5_000;
/// Default total budget for the F-32 sweep (60 s).
pub const DEFAULT_UNSAT_SWEEP_TOTAL_DEADLINE_MS: u64 = 60_000;
/// Default cap on full-tableau probes per classification (512 checks).
pub const DEFAULT_MAX_REAL_TABLEAU_CHECKS: usize = 512;
/// Default total budget for those probes (250 ms).
pub const DEFAULT_MAX_REAL_TABLEAU_TIME_MS: u64 = 250;
/// Default bound of the explicit unsatisfiable-class API sweep (`0` = unlimited,
/// i.e. a complete answer).
pub const DEFAULT_MAX_UNSAT_API_CHECKS: usize = 0;
/// Default bound of the bounded type-candidate policy (`0` = unlimited).
pub const DEFAULT_MAX_TYPE_CANDIDATES: usize = 1024;
/// Default bound of complex-expression hierarchy probes (`0` = unlimited).
pub const DEFAULT_MAX_HIERARCHY_PROBE_CANDIDATES: usize = 0;
/// Default cap on fresh disjoint-type pair decisions of
/// `get_different_individuals` (`0` = unlimited => HermiT-complete parity).
pub const DEFAULT_MAX_DISJOINT_INDIVIDUAL_PAIR_CHECKS: usize = 0;

impl PerformanceConfig {
    /// Check if a specific feature is enabled
    #[must_use]
    pub fn is_enabled(&self, feature: PerformanceFeature) -> bool {
        self.features.contains(feature)
    }

    /// Enable a specific feature
    pub fn enable(&mut self, feature: PerformanceFeature) {
        self.features.insert(feature);
    }

    /// Disable a specific feature
    pub fn disable(&mut self, feature: PerformanceFeature) {
        self.features.remove(feature);
    }
}

/// Performance profile presets for different resource levels
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PerformanceProfile {
    /// Low: Minimal resources (1-2 cores, basic caching, minimal memory)
    /// Good for: Embedded systems, resource-constrained environments
    Low,
    /// Medium: Balanced resources (4-8 cores, standard caching, moderate memory)
    /// Good for: Desktop applications, typical servers
    Medium,
    /// High: Performance-focused (16+ cores, aggressive caching, SIMD, optimized memory)
    /// Good for: High-performance servers, classification workloads [DEFAULT]
    #[default]
    High,
    /// Ultra: Maximum performance (all cores, NUMA-aware, maximum caching, maximum memory)
    /// Good for: Multi-socket servers, very large ontologies (100K+ concepts)
    Ultra,
}

impl PerformanceProfile {
    /// Get the recommended number of worker threads for this profile
    #[must_use]
    pub fn worker_threads(&self) -> usize {
        match self {
            Self::Low => 2,
            Self::Medium => num_cpus::get().min(8),
            Self::High => num_cpus::get().min(32),
            Self::Ultra => num_cpus::get(),
        }
    }

    /// Get the recommended cache size in MB for this profile
    #[must_use]
    pub fn cache_size_mb(&self) -> u64 {
        match self {
            Self::Low => 50,
            Self::Medium => 200,
            Self::High => 1024,
            Self::Ultra => 4096,
        }
    }

    /// Get the memory pool size in MB for this profile
    #[must_use]
    pub fn memory_pool_size_mb(&self) -> u64 {
        match self {
            Self::Low => 128,
            Self::Medium => 512,
            Self::High => 2048,
            Self::Ultra => 8192,
        }
    }

    /// Whether SIMD should be enabled for this profile
    #[must_use]
    pub fn enable_simd(&self) -> bool {
        matches!(self, Self::High | Self::Ultra)
    }

    /// Whether NUMA awareness should be enabled for this profile
    #[must_use]
    pub fn enable_numa_awareness(&self) -> bool {
        matches!(self, Self::Ultra)
    }

    /// Whether lock-free data structures should be enabled
    #[must_use]
    pub fn enable_lock_free(&self) -> bool {
        matches!(self, Self::High | Self::Ultra)
    }

    /// Whether persistent collections should be enabled
    #[must_use]
    pub fn enable_persistent_collections(&self) -> bool {
        matches!(self, Self::High | Self::Ultra)
    }

    /// Get the recommended performance features for this profile
    #[must_use]
    pub fn features(&self) -> EnumSet<PerformanceFeature> {
        let mut features = EnumSet::new();
        features.insert(PerformanceFeature::ParallelExpansion);

        if self.enable_simd() {
            features.insert(PerformanceFeature::SIMD);
        }
        if self.enable_numa_awareness() {
            features.insert(PerformanceFeature::NumaAwareness);
        }
        if self.enable_lock_free() {
            features.insert(PerformanceFeature::LockFree);
        }
        if self.enable_persistent_collections() {
            features.insert(PerformanceFeature::PersistentCollections);
        }

        features
    }

    /// Maximum parallel classification tasks
    #[must_use]
    pub fn max_parallel_classification_tasks(&self) -> usize {
        match self {
            Self::Low => 4,
            Self::Medium => 64,
            Self::High => 1024,
            Self::Ultra => 10000,
        }
    }
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        let profile = PerformanceProfile::default();
        Self {
            profile,
            worker_threads: None, // Will use profile default
            features: profile.features(),
            memory_pool_size_mb: profile.memory_pool_size_mb(),
            gc_threshold: 0.75,
            max_parallel_classification_tasks: Some(profile.max_parallel_classification_tasks()),
            unsat_sweep_probe_deadline_ms: DEFAULT_UNSAT_SWEEP_PROBE_DEADLINE_MS,
            unsat_sweep_total_deadline_ms: DEFAULT_UNSAT_SWEEP_TOTAL_DEADLINE_MS,
            max_real_tableau_checks: DEFAULT_MAX_REAL_TABLEAU_CHECKS,
            max_real_tableau_time_ms: DEFAULT_MAX_REAL_TABLEAU_TIME_MS,
            max_unsat_api_checks: DEFAULT_MAX_UNSAT_API_CHECKS,
            max_type_candidates: DEFAULT_MAX_TYPE_CANDIDATES,
            max_hierarchy_probe_candidates: DEFAULT_MAX_HIERARCHY_PROBE_CANDIDATES,
            max_disjoint_individual_pair_checks: DEFAULT_MAX_DISJOINT_INDIVIDUAL_PAIR_CHECKS,
        }
    }
}

impl PerformanceConfig {
    /// Create a configuration from a performance profile
    #[must_use]
    pub fn from_profile(profile: PerformanceProfile) -> Self {
        Self {
            profile,
            worker_threads: None,
            features: profile.features(),
            memory_pool_size_mb: profile.memory_pool_size_mb(),
            gc_threshold: 0.75,
            max_parallel_classification_tasks: Some(profile.max_parallel_classification_tasks()),
            // The sweep budget is a correctness/completeness trade, not a
            // speed knob: every profile gets the same default.
            unsat_sweep_probe_deadline_ms: DEFAULT_UNSAT_SWEEP_PROBE_DEADLINE_MS,
            unsat_sweep_total_deadline_ms: DEFAULT_UNSAT_SWEEP_TOTAL_DEADLINE_MS,
            // Same reasoning: the type-candidate bound is a completeness
            // trade with a loud truncation signal, not a speed preset.
            max_type_candidates: DEFAULT_MAX_TYPE_CANDIDATES,
            // Same completeness-first policy for the OWLAPI hierarchy probes.
            max_hierarchy_probe_candidates: DEFAULT_MAX_HIERARCHY_PROBE_CANDIDATES,
            // The real-tableau caps bound one classification run on a large
            // ontology; they are a completeness trade with a loud
            // truncation signal, so every profile gets the same default.
            max_real_tableau_checks: DEFAULT_MAX_REAL_TABLEAU_CHECKS,
            max_real_tableau_time_ms: DEFAULT_MAX_REAL_TABLEAU_TIME_MS,
            // API completeness is not a speed preset: every profile is complete.
            max_unsat_api_checks: DEFAULT_MAX_UNSAT_API_CHECKS,
            max_disjoint_individual_pair_checks: DEFAULT_MAX_DISJOINT_INDIVIDUAL_PAIR_CHECKS,
        }
    }

    /// Per-probe deadline of the F-32 unsatisfiable-class sweep, or `None`
    /// when the budget is disabled (`0`).
    #[must_use]
    pub fn unsat_sweep_probe_deadline(&self) -> Option<std::time::Duration> {
        (self.unsat_sweep_probe_deadline_ms > 0)
            .then(|| std::time::Duration::from_millis(self.unsat_sweep_probe_deadline_ms))
    }

    /// Total budget of the F-32 unsatisfiable-class sweep, or `None` when the
    /// budget is disabled (`0`).
    #[must_use]
    pub fn unsat_sweep_total_deadline(&self) -> Option<std::time::Duration> {
        (self.unsat_sweep_total_deadline_ms > 0)
            .then(|| std::time::Duration::from_millis(self.unsat_sweep_total_deadline_ms))
    }

    /// Effective cap on the full-tableau probes of the phase-3 fallback /
    /// F-32 sweep (`performance.max_real_tableau_checks`; `0` = unlimited).
    #[must_use]
    pub fn real_tableau_check_limit(&self) -> usize {
        if self.max_real_tableau_checks == 0 {
            usize::MAX
        } else {
            self.max_real_tableau_checks
        }
    }

    /// Effective cap on fresh disjoint-type pair decisions of
    /// `get_different_individuals` (`performance.max_disjoint_individual_pair_checks`;
    /// `0` = unlimited). Returning `usize::MAX` for `0` keeps the hot loop free
    /// of a branch on the sentinel: the budget simply never binds.
    #[must_use]
    pub fn disjoint_individual_pair_check_limit(&self) -> usize {
        if self.max_disjoint_individual_pair_checks == 0 {
            usize::MAX
        } else {
            self.max_disjoint_individual_pair_checks
        }
    }

    /// Effective total budget for those probes
    /// (`performance.max_real_tableau_time_ms`; `0` = unlimited).
    #[must_use]
    pub fn real_tableau_time_limit(&self) -> std::time::Duration {
        if self.max_real_tableau_time_ms == 0 {
            std::time::Duration::MAX
        } else {
            std::time::Duration::from_millis(self.max_real_tableau_time_ms)
        }
    }

    /// Effective cap on the explicit `get_unsatisfiable_classes` API sweep
    /// (`performance.max_unsat_api_checks`; `0` = unlimited => complete).
    /// Classification budgets are deliberately *not* reused here.
    #[must_use]
    pub fn unsat_api_check_limit(&self) -> usize {
        if self.max_unsat_api_checks == 0 {
            usize::MAX
        } else {
            self.max_unsat_api_checks
        }
    }

    /// Get the effective number of worker threads
    #[must_use]
    pub fn get_worker_threads(&self) -> usize {
        self.worker_threads
            .unwrap_or_else(|| self.profile.worker_threads())
    }

    /// Set performance profile from environment variable
    #[must_use]
    pub fn from_env() -> Self {
        let profile = std::env::var("OXIDOWL_PERFORMANCE_PROFILE")
            .ok()
            .and_then(|s| match s.to_lowercase().as_str() {
                "low" => Some(PerformanceProfile::Low),
                "medium" => Some(PerformanceProfile::Medium),
                "high" => Some(PerformanceProfile::High),
                "ultra" => Some(PerformanceProfile::Ultra),
                _ => None,
            })
            .unwrap_or_default();

        Self::from_profile(profile)
    }
}

/// Configuration specific to tableau reasoning
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableauConfig {
    /// Maximum tableau expansion depth
    pub max_depth: u32,
    /// Timeout for tableau expansion
    pub timeout: Option<Duration>,
    /// Enforce `reasoning.max_memory_mb` inside the tableau expansion loop
    /// (`None`/`Some(0)` = unlimited).  Flows from `ReasoningConfig` exactly
    /// like `timeout`, so the executor checks both side by side.
    #[serde(default)]
    pub max_memory_mb: Option<u64>,
    /// Enable/disable blocking optimization
    pub blocking_enabled: bool,
    /// Enable/disable general optimizations
    pub optimization_enabled: bool,
    /// RDF 1.1 compatibility mode (disables RDF-star features)
    pub rdf11_mode: bool,
    /// Maximum depth for quoted triple reasoning (0 = disabled)
    pub quoted_triple_reasoning_depth: usize,
    /// Enable preemptive clause querying optimization
    pub enable_clause_optimization: bool,
}

impl Default for TableauConfig {
    fn default() -> Self {
        Self {
            max_depth: 100,
            timeout: None,
            max_memory_mb: None,
            blocking_enabled: true,
            optimization_enabled: true,
            rdf11_mode: false,                // RDF-star enabled by default
            quoted_triple_reasoning_depth: 2, // Allow 2 levels of nesting
            enable_clause_optimization: true, // Enable clause optimization by default
        }
    }
}

impl Default for ReasoningConfig {
    fn default() -> Self {
        let mut features = EnumSet::new();
        features.insert(ReasoningFeature::Optimizations);
        features.insert(ReasoningFeature::ClashDetection);

        Self {
            throw_inconsistent_ontology_exception: default_throw_inconsistent_ontology_exception(),
            tableau_algorithm: TableauAlgorithm::Traditional,
            blocking_strategy: BlockingStrategy::Anywhere,
            expansion_strategy: ExpansionStrategy::CreationOrder,
            features,
            timeout: None,
            max_memory_mb: Some(4096), // 4 GB
            incremental_reasoning: false,
            max_expansion_depth: 100,
            ignore_unsupported_datatypes: false,
            dump_clauses: false,
            clause_dump_file: None,
            target_profile: OWLProfile::Auto,
            enable_absorption_classification: true,
        }
    }
}

impl Default for ReasonerConfig {
    fn default() -> Self {
        let mut reasoning_features = EnumSet::new();
        reasoning_features.insert(ReasoningFeature::Optimizations);
        reasoning_features.insert(ReasoningFeature::ClashDetection);

        let mut cache_features = EnumSet::new();
        cache_features.insert(CacheFeature::Satisfiability);
        cache_features.insert(CacheFeature::CompletionGraph);

        let mut server_features = EnumSet::new();
        server_features.insert(ServerFeature::Cors);
        server_features.insert(ServerFeature::RestAPI);

        Self {
            reasoning: ReasoningConfig {
                throw_inconsistent_ontology_exception:
                    default_throw_inconsistent_ontology_exception(),
                tableau_algorithm: TableauAlgorithm::Traditional,
                blocking_strategy: BlockingStrategy::Anywhere,
                expansion_strategy: ExpansionStrategy::CreationOrder,
                features: reasoning_features,
                timeout: None,
                max_memory_mb: Some(4096), // 4 GB
                incremental_reasoning: false,
                max_expansion_depth: 100,
                ignore_unsupported_datatypes: false,
                dump_clauses: false,
                clause_dump_file: None,
                target_profile: OWLProfile::Auto,
                enable_absorption_classification: true,
            },
            cache: CacheConfig {
                features: cache_features,
                max_cache_size_mb: 1024, // 1 GB
                cache_ttl: Some(Duration::from_secs(3600)),
                eviction_strategy: CacheEvictionStrategy::LRU,
                persistence: false,
            },
            server: ServerConfig {
                features: server_features,
                port: 8080,
                bind_address: "127.0.0.1".to_string(),
                max_connections: 100,
                request_timeout: Duration::from_secs(30),
                max_request_size: 50 * 1024 * 1024, // 50MB
                owllink_port: 8081,
                sparql_port: 8082,
                rest_api_port: 8080,
            },
            logging: LoggingConfig {
                level: LogLevel::Info,
                enable_file_logging: false,
                log_file_path: None,
                log_rotation_size_mb: 100, // 100 MB
                max_log_files: 5,
            },
            performance: PerformanceConfig::default(),
            import: ImportConfig::default(),
            observability: ObservabilityConfig::default(),
        }
    }
}

impl ReasonerConfig {
    /// Load configuration from TOML file
    pub fn load_from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let content = fs::read_to_string(path)?;
        let config: ReasonerConfig = toml::from_str(&content)
            .map_err(|e| Error::config(format!("Failed to parse TOML config: {e}")))?;

        config.validate()?;
        Ok(config)
    }

    /// Save configuration to TOML file
    pub fn save_to_file<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        let content = toml::to_string(self)
            .map_err(|e| Error::config(format!("Failed to serialize TOML config: {e}")))?;

        fs::write(path, content)?;
        Ok(())
    }

    /// Load configuration from JSON file
    pub fn load_from_json<P: AsRef<Path>>(path: P) -> Result<Self> {
        let content = fs::read_to_string(path)?;
        let config: ReasonerConfig = serde_json::from_str(&content)
            .map_err(|e| Error::config(format!("Failed to parse JSON config: {e}")))?;

        config.validate()?;
        Ok(config)
    }

    /// Save configuration to JSON file
    pub fn save_to_json<P: AsRef<Path>>(&self, path: P) -> Result<()> {
        let content = serde_json::to_string_pretty(self)
            .map_err(|e| Error::config(format!("Failed to serialize JSON config: {e}")))?;

        fs::write(path, content)?;
        Ok(())
    }

    /// Validate the configuration settings
    pub fn validate(&self) -> Result<()> {
        // Validate timeouts
        if let Some(timeout) = self.reasoning.timeout
            && timeout.as_secs() == 0
        {
            return Err(Error::config("Timeout cannot be zero".to_string()));
        }

        // Validate memory limits
        // NOTE: no zero-check here by design — `max_memory_mb = 0` (like
        // `None`) means "unlimited", the documented escape hatch for the
        // enforced RSS guard (`crate::performance::MemoryGuard`).

        // Validate the real-tableau probe budget.  `max_real_tableau_time_ms
        // = 0` is the documented "unlimited" escape hatch (like
        // `max_memory_mb = 0` above) and is never rejected: it maps to *no
        // deadline* (`checked_add` → `None` at both classification deadline
        // sites), not to a deadline value.  Every non-zero value must be
        // usable as an `Instant` deadline — a value that cannot be
        // represented is rejected here, at config-load time, instead of
        // letting `classify()` overflow later (security review F-3).
        if self.performance.max_real_tableau_time_ms != 0
            && std::time::Instant::now()
                .checked_add(std::time::Duration::from_millis(
                    self.performance.max_real_tableau_time_ms,
                ))
                .is_none()
        {
            return Err(Error::config(
                "performance.max_real_tableau_time_ms is too large to represent as a \
                 deadline; use a smaller value or 0 (unlimited)"
                    .to_string(),
            ));
        }

        // Validate cache settings
        if self.cache.max_cache_size_mb == 0 {
            return Err(Error::config(
                "Maximum cache size cannot be zero".to_string(),
            ));
        }

        // Validate server settings
        if self.server.max_connections == 0 {
            return Err(Error::config(
                "Maximum connections cannot be zero".to_string(),
            ));
        }

        if self.server.request_timeout.as_secs() == 0 {
            return Err(Error::config("Request timeout cannot be zero".to_string()));
        }

        // Validate the import / remote-fetch network policy
        if self.import.import_timeout_secs == 0 {
            return Err(Error::config("Import timeout cannot be zero".to_string()));
        }
        if self.import.import_max_bytes == 0 {
            return Err(Error::config(
                "Import maximum response size cannot be zero".to_string(),
            ));
        }
        if self.import.import_allowed_schemes.is_empty() {
            return Err(Error::config(
                "import.import_allowed_schemes cannot be empty".to_string(),
            ));
        }
        if self
            .import
            .local_root
            .as_ref()
            .is_some_and(|root| root.as_os_str().is_empty())
        {
            return Err(Error::config(
                "import.local_root cannot be empty when set".to_string(),
            ));
        }

        // An empty path can never be opened; reject it at parse time. A
        // *missing parent* is deliberately accepted here and warned at write
        // time (the collector directory may be created after startup).
        if self
            .observability
            .textfile_path
            .as_ref()
            .is_some_and(|path| path.as_os_str().is_empty())
        {
            return Err(Error::config(
                "observability.textfile_path cannot be empty when set".to_string(),
            ));
        }

        // The monitor spec is optional, but an explicitly set empty path can
        // never be opened. Reject it here, exactly like the textfile path.
        if self
            .observability
            .runtime_monitoring
            .spec_path
            .as_ref()
            .is_some_and(|path| path.as_os_str().is_empty())
        {
            return Err(Error::config(
                "observability.runtime_monitoring.spec_path cannot be empty when set".to_string(),
            ));
        }

        Ok(())
    }

    /// Get the worker threads to use
    pub fn worker_thread_count(&self) -> usize {
        self.performance
            .worker_threads
            .unwrap_or_else(num_cpus::get)
    }

    /// Check if parallel processing is enabled
    #[must_use]
    pub fn is_parallel_processing_enabled(&self) -> bool {
        self.performance
            .is_enabled(PerformanceFeature::ParallelExpansion)
            && self.worker_thread_count() > 1
    }
}

/// Create a configuration for specific use cases
impl ReasonerConfig {
    /// Configuration for large ontologies
    #[must_use]
    pub fn large_ontology_config() -> Self {
        let mut config = Self::default();
        config.reasoning.max_memory_mb = Some(8192); // 8 GB
        config.cache.max_cache_size_mb = 2048; // 2 GB
        config.performance.memory_pool_size_mb = 1024; // 1 GB
        config.reasoning.timeout = Some(Duration::from_secs(1800)); // 30 minutes
        config.reasoning.max_expansion_depth = 200; // Increase depth for large ontologies
        config.reasoning.enable(ReasoningFeature::Optimizations); // Enable optimisations
        config
    }

    /// Configuration for web services
    #[must_use]
    pub fn web_service_config() -> Self {
        let mut config = Self::default();
        config.server.max_connections = 500; // Increase for web service
        config.server.request_timeout = Duration::from_secs(60); // 1 minute timeout
        config.reasoning.timeout = Some(Duration::from_secs(120)); // 2 minutes
        config.cache.persistence = true; // Enable cache persistence
        config
    }

    /// Configuration for debugging and development
    #[must_use]
    pub fn debug_config() -> Self {
        let mut config = Self::default();
        config.logging.level = LogLevel::Debug; // Set logging to debug level
        config.reasoning.enable(ReasoningFeature::Explanations); // Enable explanations
        config.reasoning.disable(ReasoningFeature::ClashDetection); // Disable clash detection for debugging
        config.cache.disable(CacheFeature::Satisfiability); // Disable satisfiability cache for debugging
        config.performance.worker_threads = Some(1); // Use single thread for debugging
        config
    }

    /// Configuration for production environments
    #[must_use]
    pub fn production_config() -> Self {
        let mut config = Self::default();
        config.logging.level = LogLevel::Info; // Set logging to info level
        config.reasoning.disable(ReasoningFeature::Explanations); // Disable explanations in production
        config.reasoning.enable(ReasoningFeature::ClashDetection); // Enable clash detection
        config.cache.enable(CacheFeature::Satisfiability); // Enable satisfiability cache
        config.performance.worker_threads = Some(8); // Use multiple threads for production
        config
            .performance
            .enable(PerformanceFeature::ParallelExpansion); // Enable parallel expansion
        config
    }

    /// Configuration for testing purposes
    #[must_use]
    pub fn test_config() -> Self {
        let mut config = Self::default();
        config.logging.level = LogLevel::Debug; // Set logging to debug level for tests
        config.reasoning.enable(ReasoningFeature::Explanations); // Enable explanations for tests
        config.reasoning.disable(ReasoningFeature::ClashDetection); // Disable clash detection for tests
        config.cache.enable(CacheFeature::Satisfiability); // Enable satisfiability cache for tests
        config.performance.worker_threads = Some(2); // Use 2 threads for testing
        config
            .performance
            .disable(PerformanceFeature::ParallelExpansion); // Disable parallel expansion for tests
        config
    }
}

/// Network service configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkConfig {
    pub enable_owllink: bool,
    pub enable_sparql: bool,
    pub enable_http: bool,
    pub enable_websocket: bool,
    pub owllink_address: std::net::SocketAddr,
    pub sparql_address: std::net::SocketAddr,
    pub http_address: std::net::SocketAddr,
    pub websocket_address: std::net::SocketAddr,
    pub request_timeout_seconds: u64,
}
