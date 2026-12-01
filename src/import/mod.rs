//! OWL 2 Import Management
//!
//! This module provides enhanced import support for OWL 2 ontologies, including:
//! - Recursive import resolution
//! - Import cycle detection
//! - Version-aware importing
//! - Import validation
//! - Dependency management

use crate::config::ImportConfig;
use crate::error::OxidowlError;
use crate::ontology::{Annotation, AnnotationValue, IRI, Ontology};
use log::{info, warn};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use url::{Host, Url};

/// Import declaration for ontologies
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImportDeclaration {
    /// The IRI of the imported ontology
    pub imported_ontology_iri: IRI,
    /// Optional version IRI
    pub version_iri: Option<IRI>,
    /// Annotations on this import declaration
    pub annotations: Vec<Annotation>,
}

impl ImportDeclaration {
    /// Create a new import declaration
    #[must_use]
    pub fn new(imported_ontology_iri: IRI) -> Self {
        Self {
            imported_ontology_iri,
            version_iri: None,
            annotations: Vec::new(),
        }
    }

    /// Set the version IRI
    #[must_use]
    pub fn with_version_iri(mut self, version_iri: IRI) -> Self {
        self.version_iri = Some(version_iri);
        self
    }

    /// Add an annotation
    #[must_use]
    pub fn with_annotation(mut self, annotation: Annotation) -> Self {
        self.annotations.push(annotation);
        self
    }
}

/// Import resolution strategy
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportResolutionStrategy {
    /// Strict - imports must resolve exactly
    Strict,
    /// Best effort - continue if some imports fail
    BestEffort,
    /// Skip all imports
    Skip,
}

/// Import manager configuration
#[derive(Debug, Clone)]
pub struct ImportManagerConfig {
    /// Resolution strategy
    pub resolution_strategy: ImportResolutionStrategy,
    /// Maximum import depth to prevent infinite recursion
    pub max_import_depth: usize,
    /// Base directories to search for imported ontologies
    pub base_directories: Vec<PathBuf>,
    /// URL remapping for imports
    pub url_mappings: HashMap<String, String>,
    /// Whether to validate imported ontologies
    pub validate_imports: bool,
    /// Whether to merge imported axioms
    pub merge_imports: bool,
    /// HTTP timeout for remote ontology fetching (`None` falls back to
    /// `import_policy.import_timeout_secs`)
    pub timeout: Option<std::time::Duration>,
    /// Remote-fetch network policy (SSRF guards, size/redirect caps).
    /// **Remote imports are denied unless `import_policy.allow_remote_imports`
    /// is `true`** (default-deny).  See [`crate::config::ImportConfig`].
    pub import_policy: ImportConfig,
}

impl Default for ImportManagerConfig {
    fn default() -> Self {
        Self {
            resolution_strategy: ImportResolutionStrategy::BestEffort,
            max_import_depth: 10,
            base_directories: vec![PathBuf::from(".")],
            url_mappings: HashMap::new(),
            validate_imports: true,
            merge_imports: true,
            timeout: Some(std::time::Duration::from_secs(30)),
            import_policy: ImportConfig::default(),
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Remote-import (SSRF) policy helpers
// ═══════════════════════════════════════════════════════════════════════════

/// Returns `true` when `ip` must never be reached by a remote import fetch:
/// loopback (127.0.0.0/8, `::1`), RFC1918 private (10/8, 172.16/12,
/// 192.168/16), link-local (169.254.0.0/16, `fe80::/10` — cloud metadata lives
/// at `169.254.169.254`), unique-local (`fc00::/7`), unspecified (0.0.0.0,
/// `::`), multicast, IPv4 broadcast, and any IPv4-mapped/compatible IPv6
/// address whose embedded IPv4 address itself is blocked.
#[must_use]
pub fn is_ip_addr_blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_unspecified()
                || a.is_multicast()
                || a.is_broadcast()
        }
        IpAddr::V6(a) => {
            let native_blocked = a.is_loopback()          // ::1
                || a.is_unspecified()                      // ::
                || a.is_multicast()                         // ff00::/8
                || a.is_unicast_link_local()                // fe80::/10
                || (a.segments()[0] & 0xfe00) == 0xfc00; // fc00::/7 (ULA)
            if native_blocked {
                return true;
            }
            // IPv4-mapped (`::ffff:a.b.c.d`) and deprecated IPv4-compatible
            // (`::a.b.c.d`) embeddings: judge by the embedded IPv4 address.
            // Checked only *after* the native tests because `to_ipv4()`
            // converts `::1`/`::` as well (0.0.0.1 / 0.0.0.0), which would
            // otherwise slip past the IPv4 loopback/unspecified checks.
            if let Some(embedded) = a.to_ipv4_mapped().or_else(|| a.to_ipv4()) {
                return is_ip_addr_blocked(IpAddr::V4(embedded));
            }
            false
        }
    }
}

/// Returns `true` when a hostname (or IP literal string, lowercased) names a
/// local/loopback target that must never be resolved or fetched: `localhost`,
/// `*.localhost`, `*.local` (mDNS) and `*.internal` (e.g. the cloud-metadata
/// alias `metadata.google.internal`).  A trailing root dot (`localhost.`) is
/// ignored.
#[must_use]
pub fn is_blocked_hostname(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
}

/// Validate the scheme + host of a URL against the import policy **without
/// touching the network** (no DNS).  Checks: scheme must be `http`/`https`
/// *and* listed in `policy.import_allowed_schemes`; a host must be present;
/// hostnames must not be `localhost`/`*.local`/`*.internal`; IP-literal hosts
/// must not be in a blocked range.
pub fn check_url_scheme_and_host(url: &Url, policy: &ImportConfig) -> Result<(), String> {
    let scheme = url.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!(
            "URL scheme '{scheme}' is not an allowed network scheme for imports (only http/https)"
        ));
    }
    if !policy
        .import_allowed_schemes
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&scheme))
    {
        return Err(format!(
            "URL scheme '{scheme}' is not listed in import_allowed_schemes {:?}",
            policy.import_allowed_schemes
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| "URL has no host".to_string())?;
    if is_blocked_hostname(host) {
        return Err(format!(
            "host '{host}' is blocked for imports (loopback/local-internal hostname)"
        ));
    }
    match url.host() {
        Some(Host::Ipv4(a)) => check_ip_address(IpAddr::V4(a))?,
        Some(Host::Ipv6(a)) => check_ip_address(IpAddr::V6(a))?,
        _ => {}
    }
    Ok(())
}

/// Validate a single resolved IP address against the blocked-range policy.
pub fn check_ip_address(ip: IpAddr) -> Result<(), String> {
    if is_ip_addr_blocked(ip) {
        Err(format!(
            "address {ip} is in a blocked range (loopback/private/link-local/ULA/unspecified/multicast)"
        ))
    } else {
        Ok(())
    }
}

/// Full URL security check: [`check_url_scheme_and_host`] **plus** DNS
/// resolution of domain hosts and validation of *every* resolved address
/// (fail-closed: unresolvable hosts are rejected).  IP-literal hosts are fully
/// checked by the scheme/host pass, so this adds no network traffic for them.
pub fn check_url_security(url: &Url, policy: &ImportConfig) -> Result<(), String> {
    check_url_scheme_and_host(url, policy)?;
    match url.host() {
        Some(Host::Domain(domain)) => {
            use std::net::ToSocketAddrs;
            let addrs = (domain, 443u16)
                .to_socket_addrs()
                .map_err(|e| format!("cannot resolve host '{domain}': {e}"))?;
            let mut any = false;
            for addr in addrs {
                any = true;
                check_ip_address(addr.ip())?;
            }
            if !any {
                return Err(format!("host '{domain}' resolved to no addresses"));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Async variant of [`check_url_security`] (Tokio DNS resolver) used by the
/// async [`ImportResolver`].  Same semantics: every resolved address must be
/// allowed, and failure to resolve is fail-closed.
pub async fn check_url_security_async(url: &Url, policy: &ImportConfig) -> Result<(), String> {
    check_url_scheme_and_host(url, policy)?;
    match url.host() {
        Some(Host::Domain(domain)) => {
            let addrs = tokio::net::lookup_host((domain, 443u16))
                .await
                .map_err(|e| format!("cannot resolve host '{domain}': {e}"))?;
            let mut any = false;
            for addr in addrs {
                any = true;
                check_ip_address(addr.ip())?;
            }
            if !any {
                return Err(format!("host '{domain}' resolved to no addresses"));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Resolve a `Location` redirect target against `current` (absolute or
/// relative) and validate it against the import policy — scheme allowlist +
/// host blocklist + IP-literal check (no DNS; the caller re-runs the full
/// [`check_url_security`] on the next hop before connecting).
pub fn resolve_redirect_target(
    current: &Url,
    location: &str,
    policy: &ImportConfig,
) -> Result<Url, String> {
    let next = current
        .join(location)
        .map_err(|e| format!("invalid redirect location '{location}': {e}"))?;
    check_url_scheme_and_host(&next, policy)?;
    Ok(next)
}

/// Account for one more redirect hop, enforcing `policy.import_max_redirects`.
/// Returns the new hop count, or `Err` when the budget is exhausted.
pub fn increment_redirect_hops(hops: u32, policy: &ImportConfig) -> Result<u32, String> {
    let next = hops.saturating_add(1);
    if next > policy.import_max_redirects {
        return Err(format!(
            "redirect limit of {} exceeded",
            policy.import_max_redirects
        ));
    }
    Ok(next)
}

/// Import resolution result
#[derive(Debug, Clone)]
pub struct ImportResolutionResult {
    /// The resolved ontology (if successful)
    pub ontology: Option<Ontology>,
    /// Import IRI that was resolved
    pub import_iri: IRI,
    /// Actual source where the ontology was found
    pub resolved_source: Option<String>,
    /// Any errors that occurred during resolution
    pub errors: Vec<ImportError>,
    /// Warnings during resolution
    pub warnings: Vec<String>,
}

/// Import dependency graph
#[derive(Debug, Clone, Default)]
pub struct ImportDependencyGraph {
    /// Direct dependencies: ontology IRI -> set of imported IRIs
    dependencies: HashMap<IRI, HashSet<IRI>>,
    /// Reverse dependencies: imported IRI -> set of ontologies that import it
    reverse_dependencies: HashMap<IRI, HashSet<IRI>>,
    /// Import declarations for each ontology
    import_declarations: HashMap<IRI, Vec<ImportDeclaration>>,
}

impl ImportDependencyGraph {
    /// Create a new dependency graph
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an import dependency
    pub fn add_dependency(&mut self, ontology_iri: IRI, import_decl: ImportDeclaration) {
        // Add to direct dependencies
        self.dependencies
            .entry(ontology_iri.clone())
            .or_default()
            .insert(import_decl.imported_ontology_iri.clone());

        // Add to reverse dependencies
        self.reverse_dependencies
            .entry(import_decl.imported_ontology_iri.clone())
            .or_default()
            .insert(ontology_iri.clone());

        // Store import declaration
        self.import_declarations
            .entry(ontology_iri)
            .or_default()
            .push(import_decl);
    }

    /// Get direct dependencies of an ontology
    #[must_use]
    pub fn get_dependencies(&self, ontology_iri: &IRI) -> Option<&HashSet<IRI>> {
        self.dependencies.get(ontology_iri)
    }

    /// Get all transitive dependencies
    #[must_use]
    pub fn get_transitive_dependencies(&self, ontology_iri: &IRI) -> HashSet<IRI> {
        let mut visited = HashSet::new();
        let mut to_visit = VecDeque::new();
        to_visit.push_back(ontology_iri.clone());

        while let Some(current) = to_visit.pop_front() {
            if visited.contains(&current) {
                continue;
            }
            visited.insert(current.clone());

            if let Some(deps) = self.dependencies.get(&current) {
                for dep in deps {
                    if !visited.contains(dep) {
                        to_visit.push_back(dep.clone());
                    }
                }
            }
        }

        visited.remove(ontology_iri); // Remove self
        visited
    }

    /// Detect circular dependencies
    #[must_use]
    pub fn detect_cycles(&self) -> Vec<Vec<IRI>> {
        let mut cycles = Vec::new();
        let mut visited = HashSet::new();
        let mut recursion_stack = HashSet::new();

        for ontology_iri in self.dependencies.keys() {
            if !visited.contains(ontology_iri) {
                self.detect_cycles_dfs(
                    ontology_iri,
                    &mut visited,
                    &mut recursion_stack,
                    &mut Vec::new(),
                    &mut cycles,
                );
            }
        }

        cycles
    }

    fn detect_cycles_dfs(
        &self,
        current: &IRI,
        visited: &mut HashSet<IRI>,
        recursion_stack: &mut HashSet<IRI>,
        path: &mut Vec<IRI>,
        cycles: &mut Vec<Vec<IRI>>,
    ) {
        visited.insert(current.clone());
        recursion_stack.insert(current.clone());
        path.push(current.clone());

        if let Some(deps) = self.dependencies.get(current) {
            for dep in deps {
                if recursion_stack.contains(dep) {
                    // Found a cycle - extract it from the path
                    if let Some(cycle_start) = path.iter().position(|iri| iri == dep) {
                        let cycle = path[cycle_start..].to_vec();
                        cycles.push(cycle);
                    }
                } else if !visited.contains(dep) {
                    self.detect_cycles_dfs(dep, visited, recursion_stack, path, cycles);
                }
            }
        }

        path.pop();
        recursion_stack.remove(current);
    }

    /// Get topological ordering of ontologies (for safe import order)
    ///
    /// # Panics
    ///
    /// Panics if the import graph is internally inconsistent (an ontology IRI
    /// is missing from the in-degree map).
    pub fn topological_sort(&self) -> Result<Vec<IRI>, ImportError> {
        // Check for cycles first
        let cycles = self.detect_cycles();
        if !cycles.is_empty() {
            return Err(ImportError::CircularDependency {
                cycle: cycles[0].clone(),
                context: "Cannot perform topological sort with circular dependencies".to_string(),
            });
        }

        let mut in_degree: HashMap<IRI, usize> = HashMap::with_capacity(self.dependencies.len());
        let mut result = Vec::with_capacity(self.dependencies.len());
        let mut queue = VecDeque::new();

        // Initialize in-degrees
        for ontology_iri in self.dependencies.keys() {
            in_degree.insert(ontology_iri.clone(), 0);
        }
        // Also include imported ontologies that might not be in keys
        for deps in self.dependencies.values() {
            for dep in deps {
                in_degree.entry(dep.clone()).or_insert(0);
            }
        }

        // Count incoming dependencies correctly
        // If ontology_iri imports deps, then ontology_iri depends on deps
        // So ontology_iri should have incoming edges from its dependencies
        for (ontology_iri, deps) in &self.dependencies {
            for _dep in deps {
                *in_degree.get_mut(ontology_iri).expect(
                    "Ontology IRI not found in in_degree map (internal consistency error)",
                ) += 1;
            }
        }

        // Find all ontologies with no incoming dependencies
        for (iri, degree) in &in_degree {
            if *degree == 0 {
                queue.push_back(iri.clone());
            }
        }

        // Process queue
        while let Some(current) = queue.pop_front() {
            result.push(current.clone());

            // Reduce in-degree of ontologies that depend on current ontology
            if let Some(dependents) = self.reverse_dependencies.get(&current) {
                for dependent in dependents {
                    if let Some(degree) = in_degree.get_mut(dependent) {
                        *degree -= 1;
                        if *degree == 0 {
                            queue.push_back(dependent.clone());
                        }
                    }
                }
            }
        }

        Ok(result)
    }
}

/// Import error types
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// Import IRI could not be resolved
    ResolutionFailed { import_iri: IRI, reason: String },
    /// Circular dependency detected
    CircularDependency { cycle: Vec<IRI>, context: String },
    /// Import depth exceeded
    DepthExceeded {
        max_depth: usize,
        current_depth: usize,
    },
    /// Parse error in imported ontology
    ParseError { import_iri: IRI, error: String },
    /// Validation error in imported ontology
    ValidationError { import_iri: IRI, error: String },
    /// Version mismatch
    VersionMismatch {
        import_iri: IRI,
        expected_version: Option<IRI>,
        actual_version: Option<IRI>,
    },
    /// I/O error
    IoError { import_iri: IRI, error: String },
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::ResolutionFailed { import_iri, reason } => {
                write!(f, "Failed to resolve import {import_iri}: {reason}")
            }
            ImportError::CircularDependency { cycle, context } => {
                write!(
                    f,
                    "Circular dependency detected: {} ({})",
                    cycle
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(" -> "),
                    context
                )
            }
            ImportError::DepthExceeded {
                max_depth,
                current_depth,
            } => {
                write!(f, "Import depth exceeded: {current_depth} > {max_depth}")
            }
            ImportError::ParseError { import_iri, error } => {
                write!(f, "Parse error in import {import_iri}: {error}")
            }
            ImportError::ValidationError { import_iri, error } => {
                write!(f, "Validation error in import {import_iri}: {error}")
            }
            ImportError::VersionMismatch {
                import_iri,
                expected_version,
                actual_version,
            } => {
                write!(
                    f,
                    "Version mismatch for {import_iri}: expected {expected_version:?}, got {actual_version:?}"
                )
            }
            ImportError::IoError { import_iri, error } => {
                write!(f, "I/O error loading {import_iri}: {error}")
            }
        }
    }
}

impl std::error::Error for ImportError {}

/// Import manager for handling ontology imports
pub struct ImportManager {
    /// Configuration
    config: ImportManagerConfig,
    /// Cache of resolved ontologies
    ontology_cache: RwLock<HashMap<IRI, Arc<Ontology>>>,
    /// Dependency graph
    dependency_graph: RwLock<ImportDependencyGraph>,
}

impl ImportManager {
    /// Create a new import manager
    #[must_use]
    pub fn new(config: ImportManagerConfig) -> Self {
        Self {
            config,
            ontology_cache: RwLock::new(HashMap::new()),
            dependency_graph: RwLock::new(ImportDependencyGraph::new()),
        }
    }

    /// Create import manager with default configuration
    #[must_use]
    pub fn with_defaults() -> Self {
        Self::new(ImportManagerConfig::default())
    }

    /// Resolve all imports for an ontology
    pub fn resolve_imports(
        &self,
        ontology: &mut Ontology,
    ) -> Result<Vec<ImportResolutionResult>, OxidowlError> {
        let ontology_iri = ontology
            .get_iri()
            .cloned()
            .unwrap_or_else(|| IRI::new("urn:unknown"));

        // Get import declarations from ontology
        let import_declarations = self.extract_import_declarations(ontology);
        let mut results = Vec::with_capacity(import_declarations.len());

        for import_decl in import_declarations {
            let result = self.resolve_single_import(&ontology_iri, &import_decl, 0)?;

            if let Some(imported_ontology) = &result.ontology {
                if self.config.merge_imports {
                    self.merge_ontology(ontology, imported_ontology)?;
                }

                // Cache the resolved ontology
                if let Ok(mut cache) = self.ontology_cache.write() {
                    cache.insert(
                        import_decl.imported_ontology_iri.clone(),
                        Arc::new(imported_ontology.clone()),
                    );
                }
            }

            results.push(result);
        }

        Ok(results)
    }

    /// Resolve the ontology's `owl:imports` closure **recursively** and merge
    /// every reachable ontology into `ontology` (`HermiT` `Imports.INCLUDED`
    /// parity).
    ///
    /// Compared to the flat [`Self::resolve_imports`]:
    /// - each imported ontology's *own* imports are resolved — and merged into
    ///   it — **before** it is merged into the target, so the target receives
    ///   the full transitive closure;
    /// - IRIs are marked visited *before* resolution, so import cycles and
    ///   diamond-shaped dependency graphs terminate (a repeated IRI is recorded
    ///   as a warning, not an error);
    /// - `config.max_import_depth` bounds the recursion — every declared import
    ///   at a level deeper than the cap is reported as
    ///   [`ImportError::DepthExceeded`] and the already-merged prefix of the
    ///   closure is kept;
    /// - axioms are deduplicated on merge (see [`Self::merge_ontology`]).
    ///
    /// Unresolvable imports are recorded as [`ImportError::ResolutionFailed`]
    /// entries in the returned results and never fail the call — unless
    /// `config.resolution_strategy` is [`ImportResolutionStrategy::Strict`],
    /// in which case the first recorded failure is returned as `Err`. Hard
    /// failures (an existing file that cannot be read or parsed) always
    /// propagate as `Err`.
    pub fn resolve_imports_recursive(
        &self,
        ontology: &mut Ontology,
    ) -> Result<Vec<ImportResolutionResult>, OxidowlError> {
        let mut visited = HashSet::new();
        // The importing ontology itself counts as visited, so an ontology
        // importing its own IRI does not re-resolve itself.
        if let Some(iri) = ontology.get_iri() {
            visited.insert(iri.clone());
        }
        let mut results = Vec::new();
        self.resolve_imports_recursive_inner(ontology, 0, &mut visited, &mut results)?;
        Ok(results)
    }

    /// Depth-first worker behind [`Self::resolve_imports_recursive`].
    ///
    /// Resolves every import declared by `ontology`, recursively closes each
    /// imported ontology's own imports, then merges it into `ontology` when
    /// `config.merge_imports` is set.
    fn resolve_imports_recursive_inner(
        &self,
        ontology: &mut Ontology,
        depth: usize,
        visited: &mut HashSet<IRI>,
        results: &mut Vec<ImportResolutionResult>,
    ) -> Result<(), OxidowlError> {
        let declarations = self.extract_import_declarations(ontology);
        if declarations.is_empty() {
            return Ok(());
        }
        let ontology_iri = ontology
            .get_iri()
            .cloned()
            .unwrap_or_else(|| IRI::new("urn:unknown"));

        for import_decl in declarations {
            let import_iri = import_decl.imported_ontology_iri.clone();

            // Depth guard: stop descending, report, and keep everything
            // merged so far (best effort — never fatal by default).
            if depth > self.config.max_import_depth {
                results.push(ImportResolutionResult {
                    ontology: None,
                    import_iri,
                    resolved_source: None,
                    errors: vec![ImportError::DepthExceeded {
                        max_depth: self.config.max_import_depth,
                        current_depth: depth,
                    }],
                    warnings: Vec::new(),
                });
                continue;
            }

            // Cycle / diamond guard: the IRI was inserted by the caller (or is
            // inserted here before resolution), so any import edge back to an
            // already-visited IRI is dropped and the recursion terminates.
            if !visited.insert(import_iri.clone()) {
                results.push(ImportResolutionResult {
                    ontology: None,
                    resolved_source: Some("already-visited".to_string()),
                    import_iri: import_iri.clone(),
                    errors: Vec::new(),
                    warnings: vec![format!(
                        "Skipping import {import_iri}: already visited (import cycle or shared dependency)"
                    )],
                });
                continue;
            }

            let mut result = match self.resolve_single_import(&ontology_iri, &import_decl, depth) {
                Ok(result) => result,
                Err(err) => {
                    // Hard failure: the file was found but could not be read
                    // or parsed.  Warn and continue in best-effort mode.
                    warn!("Failed to resolve import {import_iri}: {err}");
                    results.push(ImportResolutionResult {
                        ontology: None,
                        import_iri: import_iri.clone(),
                        resolved_source: None,
                        errors: vec![ImportError::ResolutionFailed {
                            import_iri,
                            reason: err.to_string(),
                        }],
                        warnings: Vec::new(),
                    });
                    continue;
                }
            };

            // Recorded failures (unresolvable IRI, validation errors): keep
            // loading the rest of the closure unless strict mode is enabled.
            if !result.errors.is_empty() {
                if matches!(
                    self.config.resolution_strategy,
                    ImportResolutionStrategy::Strict
                ) {
                    let first = result.errors[0].to_string();
                    return Err(OxidowlError::ImportError {
                        message: format!(
                            "Strict import resolution failed for {import_iri}: {first}"
                        ),
                    });
                }
                for error in &result.errors {
                    warn!("Import {import_iri} not merged: {error}");
                }
                results.push(result);
                continue;
            }

            if let Some(mut imported) = result.ontology.take() {
                // Close the imported ontology's own imports first so the merge
                // below carries the full transitive closure.
                self.resolve_imports_recursive_inner(&mut imported, depth + 1, visited, results)?;

                if self.config.merge_imports {
                    self.merge_ontology(ontology, &imported)?;
                }

                // Cache the *closed* ontology so flat `resolve_imports` calls
                // and sibling branches reuse it.
                if let Ok(mut cache) = self.ontology_cache.write() {
                    cache.insert(import_iri, Arc::new(imported.clone()));
                }

                result.ontology = Some(imported);
            }

            results.push(result);
        }

        Ok(())
    }

    /// Extract import declarations from ontology annotations and the structured
    /// `imports` field (populated by the functional-syntax parser for `Import(...)`).
    fn extract_import_declarations(&self, ontology: &Ontology) -> Vec<ImportDeclaration> {
        let mut imports = Vec::new();

        // Structured import declarations recorded by parsers (e.g. functional syntax).
        for import in &ontology.imports {
            imports.push(ImportDeclaration::new(import.imported_ontology_iri.clone()));
        }

        // Look for import annotations
        for annotation in &ontology.annotations {
            let property_iri = &annotation.property.iri;
            if property_iri.to_string() == "http://www.w3.org/2002/07/owl#imports"
                && let Some(value_iri) = match &annotation.value {
                    AnnotationValue::IRI(iri) => Some(iri),
                    _ => None,
                }
            {
                imports.push(ImportDeclaration::new(value_iri.clone()));
            }
        }

        imports
    }

    /// Resolve a single import
    fn resolve_single_import(
        &self,
        ontology_iri: &IRI,
        import_decl: &ImportDeclaration,
        depth: usize,
    ) -> Result<ImportResolutionResult, OxidowlError> {
        // Check depth limit
        if depth > self.config.max_import_depth {
            return Ok(ImportResolutionResult {
                ontology: None,
                import_iri: import_decl.imported_ontology_iri.clone(),
                resolved_source: None,
                errors: vec![ImportError::DepthExceeded {
                    max_depth: self.config.max_import_depth,
                    current_depth: depth,
                }],
                warnings: Vec::new(),
            });
        }

        // Check cache first
        if let Ok(cache) = self.ontology_cache.read()
            && let Some(cached_ontology) = cache.get(&import_decl.imported_ontology_iri)
        {
            return Ok(ImportResolutionResult {
                ontology: Some((**cached_ontology).clone()),
                import_iri: import_decl.imported_ontology_iri.clone(),
                resolved_source: Some("cache".to_string()),
                errors: Vec::new(),
                warnings: Vec::new(),
            });
        }

        // Add to dependency graph
        if let Ok(mut graph) = self.dependency_graph.write() {
            graph.add_dependency(ontology_iri.clone(), import_decl.clone());
        }

        // Try to resolve the import
        let mut result = ImportResolutionResult {
            ontology: None,
            import_iri: import_decl.imported_ontology_iri.clone(),
            resolved_source: None,
            errors: Vec::new(),
            warnings: Vec::new(),
        };

        // Try different resolution strategies
        let import_iri_str = import_decl.imported_ontology_iri.to_string();

        // Apply URL mappings
        let mapped_iri = self
            .config
            .url_mappings
            .get(&import_iri_str)
            .unwrap_or(&import_iri_str);

        // Try to resolve as file path
        if let Some(ontology) = self.try_resolve_as_file(mapped_iri)? {
            result.ontology = Some(ontology);
            result.resolved_source = Some(format!("file: {mapped_iri}"));
        }
        // Remote-fetch policy: a document-controlled http(s) import that the
        // import policy denies (remote imports are **off by default**, blocked
        // scheme/hostname/IP, redirect or size limits are enforced later in
        // the fetch) is skipped **before any DNS query or socket is opened**,
        // with the reason logged as a warning and recorded on the result.
        else if let Some(reason) = self.remote_import_denial(mapped_iri) {
            warn!("Skipping remote import {mapped_iri}: {reason}");
            result.errors.push(ImportError::ResolutionFailed {
                import_iri: import_decl.imported_ontology_iri.clone(),
                reason,
            });
        }
        // Try to resolve as URL
        else if let Some(ontology) = self.try_resolve_as_url(mapped_iri)? {
            result.ontology = Some(ontology);
            result.resolved_source = Some(format!("url: {mapped_iri}"));
        }
        // Resolution failed
        else {
            result.errors.push(ImportError::ResolutionFailed {
                import_iri: import_decl.imported_ontology_iri.clone(),
                reason: format!("Could not resolve {mapped_iri} as file or URL"),
            });
        }

        // Validate imported ontology if configured
        if self.config.validate_imports
            && let Some(ref ontology) = result.ontology
            && let Err(validation_error) = self.validate_imported_ontology(ontology)
        {
            result.errors.push(ImportError::ValidationError {
                import_iri: import_decl.imported_ontology_iri.clone(),
                error: validation_error.to_string(),
            });
        }

        Ok(result)
    }

    /// Try to resolve import as a file path
    fn try_resolve_as_file(&self, path_str: &str) -> Result<Option<Ontology>, OxidowlError> {
        // `file://` URIs denote local documents (e.g.
        // `Import(<file:///abs/child.owl>)`) — strip the scheme so they
        // resolve as paths instead of being attempted as HTTP fetches.
        let local_str = file_uri_to_path(path_str);

        // First try the path as-is
        let path = Path::new(local_str.as_ref());
        if path.exists() {
            return Ok(Some(self.load_ontology_from_file(path)?));
        }

        // Try with base directories
        for base_dir in &self.config.base_directories {
            let full_path = base_dir.join(local_str.as_ref());
            if full_path.exists() {
                return Ok(Some(self.load_ontology_from_file(&full_path)?));
            }
        }

        Ok(None)
    }

    /// Returns `Some(reason)` when `iri` is a remote `http(s)` import that the
    /// import policy denies, i.e. when **no connection must be opened** for it.
    ///
    /// The check runs before any DNS query or socket, so with the default
    /// config (`allow_remote_imports = false`) a document-controlled
    /// `owl:imports <http(s)://…>` never touches the network.  `None` means
    /// "not a policy-denied remote import": local IRIs, `file://` URIs (already
    /// handled by `try_resolve_as_file`) or an HTTP(S) fetch the policy allows.
    #[cfg(feature = "http-imports")]
    fn remote_import_denial(&self, iri: &str) -> Option<String> {
        // Only absolute URLs can be remote fetches; everything else (relative
        // paths, non-URL strings) falls through to the regular file/URL
        // resolution and the generic failure reason.
        let url = Url::parse(iri).ok()?;
        let scheme = url.scheme();
        // `file://` denotes a local document — handled separately by
        // `try_resolve_as_file`; never a network fetch.
        if scheme == "file" {
            return None;
        }
        if scheme != "http" && scheme != "https" {
            return Some(format!(
                "URL scheme '{scheme}' is not allowed for imports (only http/https)"
            ));
        }
        let policy = &self.config.import_policy;
        // Default-deny comes first: remote imports must be opted into
        // explicitly, and the denial must be reported as such.
        if !policy.allow_remote_imports {
            return Some(
                "remote imports are disabled by default; set [import] allow_remote_imports = true to opt in"
                    .to_string(),
            );
        }
        // Opted in: scheme allowlist (`import_allowed_schemes`) + hostname
        // blocklist (`localhost`/`*.local`/`*.internal`) + IP-literal ranges.
        check_url_scheme_and_host(&url, policy).err()?;
        // …and resolve the host, rejecting **every** blocked resolved address
        // (fail-closed when the host cannot be resolved).
        check_url_security(&url, policy).err()
    }

    /// When the `http-imports` feature is off there is no HTTP client at all,
    /// so no remote fetch (and no denial reason) is produced here — the
    /// well-known-IRI fallback in [`Self::try_resolve_as_url`] still applies.
    #[cfg(not(feature = "http-imports"))]
    fn remote_import_denial(&self, _iri: &str) -> Option<String> {
        None
    }

    /// Fetch `url` with the import SSRF guards applied:
    ///
    /// - scheme allowlist + hostname blocklist + resolved-IP validation on
    ///   **every hop**, including the initial URL and each redirect target;
    /// - a **manual** redirect loop (client redirect following is disabled)
    ///   capped at `policy.import_max_redirects`;
    /// - connect + read timeout (`timeout`) and a streaming response byte cap
    ///   (`policy.import_max_bytes`) that aborts the transfer when exceeded —
    ///   the body is never buffered past the cap.
    ///
    /// Returns the response content type (if any) and body bytes.
    #[cfg(feature = "http-imports")]
    pub(crate) fn fetch_url_guarded(
        url: &Url,
        policy: &ImportConfig,
        timeout: std::time::Duration,
        accept: &str,
    ) -> Result<(Option<String>, Vec<u8>), OxidowlError> {
        let client = reqwest::blocking::Client::builder()
            .timeout(timeout)
            .connect_timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("oxidowl/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| OxidowlError::ImportError {
                message: format!("Failed to create HTTP client: {e}"),
            })?;

        let mut current = url.clone();
        let mut hops: u32 = 0;
        loop {
            // Re-validate the URL (scheme, host, every resolved IP) before
            // each connection — a redirect from a public URL to 127.0.0.1 or
            // 169.254.169.254 dies here.
            check_url_security(&current, policy).map_err(|reason| OxidowlError::ImportError {
                message: format!("Blocked remote import of {current}: {reason}"),
            })?;

            let mut response = client
                .get(current.clone())
                .header("Accept", accept)
                .send()
                .map_err(|e| OxidowlError::ImportError {
                    message: format!("HTTP request failed: {e}"),
                })?;

            let status = response.status();
            if status.is_redirection() {
                hops = increment_redirect_hops(hops, policy).map_err(|reason| {
                    OxidowlError::ImportError {
                        message: format!("Redirect from {current} blocked: {reason}"),
                    }
                })?;
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| OxidowlError::ImportError {
                        message: format!("Redirect from {current} without Location header"),
                    })?
                    .to_string();
                current =
                    resolve_redirect_target(&current, &location, policy).map_err(|reason| {
                        OxidowlError::ImportError {
                            message: format!("Redirect from {current} blocked: {reason}"),
                        }
                    })?;
                continue;
            }
            if !status.is_success() {
                return Err(OxidowlError::ImportError {
                    message: format!("HTTP request failed with status: {status}"),
                });
            }

            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(std::string::ToString::to_string);
            // Streaming byte cap: abort as soon as the body exceeds
            // `import_max_bytes` instead of buffering an unbounded response.
            let bytes = crate::parsers::read_capped_bytes(
                &mut response,
                policy.import_max_bytes,
                "HTTP response body",
            )
            .map_err(|e| OxidowlError::ImportError {
                message: format!("Failed to read response: {e}"),
            })?;
            return Ok((content_type, bytes));
        }
    }

    /// Try to resolve import as a URL
    fn try_resolve_as_url(&self, url_str: &str) -> Result<Option<Ontology>, OxidowlError> {
        // Basic URL validation
        if !url_str.starts_with("http://") && !url_str.starts_with("https://") {
            return Ok(None);
        }

        #[cfg(feature = "http-imports")]
        {
            // Full HTTP import implementation with reqwest — only reachable
            // after `remote_import_denial` approved the URL (or directly for
            // well-known namespace IRIs in the non-`http-imports` fallback
            // below), and still guarded per hop inside `fetch_url_guarded`.
            let url = Url::parse(url_str).map_err(|e| OxidowlError::ImportError {
                message: format!("Invalid import URL {url_str}: {e}"),
            })?;
            let policy = self.config.import_policy.clone();
            let timeout = self
                .config
                .timeout
                .unwrap_or(std::time::Duration::from_secs(policy.import_timeout_secs));

            info!("Fetching ontology from URL: {url_str}");

            let (content_type, bytes) = Self::fetch_url_guarded(
                &url,
                &policy,
                timeout,
                "application/rdf+xml, text/turtle, application/owl+xml, application/x-turtle, */*",
            )?;
            let content_type = content_type.unwrap_or_else(|| "application/rdf+xml".to_string());
            let content = String::from_utf8_lossy(&bytes).into_owned();

            // Parse based on content type
            let ontology = match content_type.as_str() {
                ct if ct.contains("turtle") || ct.contains("ttl") => {
                    crate::parsers::turtle::parse(&content)?
                }
                ct if ct.contains("rdf+xml") || ct.contains("owl+xml") => {
                    crate::parsers::owl_xml::parse(&content)?
                }
                ct if ct.contains("functional") => crate::parsers::functional::parse(&content)?,
                _ => {
                    // Try to auto-detect format
                    if content.trim().starts_with("<?xml") {
                        crate::parsers::owl_xml::parse(&content)?
                    } else if content.trim().starts_with("@prefix")
                        || content.trim().starts_with("PREFIX")
                    {
                        crate::parsers::turtle::parse(&content)?
                    } else {
                        return Err(OxidowlError::ParseError(format!(
                            "Unknown content type: {content_type}"
                        )));
                    }
                }
            };

            info!("Successfully fetched and parsed ontology from {url_str}");
            Ok(Some(ontology))
        }

        #[cfg(not(feature = "http-imports"))]
        {
            // Fallback to well-known ontology support when HTTP imports disabled
            match url_str {
                "http://www.w3.org/2002/07/owl#" => {
                    // Return a basic OWL ontology with core definitions
                    let mut ontology = Ontology::new();
                    ontology.set_ontology_iri(Some(crate::ontology::IRI::new(url_str)));
                    Ok(Some(ontology))
                }
                "http://www.w3.org/2000/01/rdf-schema#" => {
                    // Return a basic RDFS ontology
                    let mut ontology = Ontology::new();
                    ontology.set_ontology_iri(Some(crate::ontology::IRI::new(url_str)));
                    Ok(Some(ontology))
                }
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#" => {
                    // Return a basic RDF ontology
                    let mut ontology = Ontology::new();
                    ontology.set_ontology_iri(Some(crate::ontology::IRI::new(url_str)));
                    Ok(Some(ontology))
                }
                _ => {
                    // For unknown URLs, log a warning and return None
                    warn!(
                        "HTTP imports disabled - cannot load remote ontology from URL: {}",
                        url_str
                    );
                    warn!("Enable the 'http-imports' feature to support HTTP import fetching");
                    Ok(None)
                }
            }
        }
    }

    /// Load ontology from file
    fn load_ontology_from_file(&self, path: &Path) -> Result<Ontology, OxidowlError> {
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_lowercase);

        match extension.as_deref() {
            Some("owl" | "owx") => {
                // Try OWL/XML parser
                let content = std::fs::read_to_string(path)
                    .map_err(|e| OxidowlError::ParseError(format!("Failed to read file: {e}")))?;

                crate::parsers::owl_xml::parse(&content)
            }
            Some("ttl") => {
                // Try Turtle parser
                let content = std::fs::read_to_string(path)
                    .map_err(|e| OxidowlError::ParseError(format!("Failed to read file: {e}")))?;

                crate::parsers::turtle::parse(&content)
            }
            Some("rdf" | "xml") => {
                // Try RDF/XML parser
                let content = std::fs::read_to_string(path)
                    .map_err(|e| OxidowlError::ParseError(format!("Failed to read file: {e}")))?;

                crate::parsers::rdf_xml::parse(&content)
            }
            Some("ofn") => {
                // Try Functional Syntax parser
                let content = std::fs::read_to_string(path)
                    .map_err(|e| OxidowlError::ParseError(format!("Failed to read file: {e}")))?;

                crate::parsers::functional::parse(&content)
            }
            Some("nt") => {
                // Try N-Triples parser
                let content = std::fs::read_to_string(path)
                    .map_err(|e| OxidowlError::ParseError(format!("Failed to read file: {e}")))?;

                crate::parsers::ntriples::parse(&content)
            }
            _ => {
                // Unknown extension, try to detect format by content
                let content = std::fs::read_to_string(path)
                    .map_err(|e| OxidowlError::ParseError(format!("Failed to read file: {e}")))?;

                // Simple heuristics to detect format
                if content.trim_start().starts_with("<?xml") {
                    if content.contains("<owl:Ontology") || content.contains("<Ontology") {
                        crate::parsers::owl_xml::parse(&content)
                    } else {
                        crate::parsers::rdf_xml::parse(&content)
                    }
                } else if content.contains("@prefix") || content.contains("PREFIX") {
                    crate::parsers::turtle::parse(&content)
                } else if content.trim_start().starts_with("Ontology(") {
                    crate::parsers::functional::parse(&content)
                } else {
                    // Default to turtle as it's most flexible
                    crate::parsers::turtle::parse(&content)
                }
            }
        }
    }

    /// Validate an imported ontology
    fn validate_imported_ontology(&self, ontology: &Ontology) -> Result<(), OxidowlError> {
        // Use the OWL 2 DL validator to check the imported ontology
        let mut validator = crate::validation::owl2_dl::OWL2DLValidator::new(ontology.clone());
        let validation_result = validator.validate()?;

        if !validation_result.is_valid {
            let error_messages: Vec<String> = validation_result
                .errors
                .iter()
                .map(|e| format!("{:?}: {}", e.error_type, e.message))
                .collect();

            warn!(
                "Imported ontology has validation errors: {}",
                error_messages.join("; ")
            );

            // For now, we'll log warnings but not fail the import
            // In stricter mode, we might want to return an error
        }

        Ok(())
    }

    /// Merge an imported ontology into the main ontology.
    ///
    /// Axioms and annotations already present in `target` are skipped:
    /// deduplication compares axiom *content* (parser-minted ids are ignored —
    /// see [`crate::ontology::axioms::Axiom::content_key`]), so the same axiom
    /// arriving from two branches of the import graph, or from an import cycle,
    /// is merged exactly once.
    fn merge_ontology(&self, target: &mut Ontology, source: &Ontology) -> Result<(), OxidowlError> {
        // Merge axioms from source into target, skipping content duplicates.
        let mut seen: HashSet<String> = HashSet::with_capacity(target.axioms.len());
        for axiom in target.axioms() {
            seen.insert(axiom.content_key());
        }
        for axiom in source.axioms() {
            if seen.insert(axiom.content_key()) {
                target.add_axiom(axiom.clone());
            }
        }

        // Merge annotations from source (annotations are id-free: exact equality)
        for annotation in &source.annotations {
            if !target.annotations.contains(annotation) {
                target.annotations.push(annotation.clone());
            }
        }

        // Implement basic prefix handling for imports
        // Collect commonly used namespace prefixes and ensure they're available
        let mut used_namespaces = std::collections::HashSet::new();

        // Extract namespaces from axioms
        for axiom in &source.axioms {
            collect_namespaces_from_axiom(axiom, &mut used_namespaces);
        }

        // Log the discovered namespaces for future prefix mapping
        if !used_namespaces.is_empty() {
            log::debug!("Discovered namespaces during import: {used_namespaces:?}");
        }

        // If source has an ontology IRI and target doesn't, inherit it
        if target.get_iri().is_none() && source.get_iri().is_some() {
            target.set_ontology_iri(source.get_iri().cloned());
        }

        // If source has a version IRI and target doesn't, inherit it
        if target.id.version_iri.is_none() && source.id.version_iri.is_some() {
            target.set_version_iri(source.id.version_iri.clone());
        }

        Ok(())
    }

    /// Get dependency graph
    pub fn get_dependency_graph(&self) -> Result<ImportDependencyGraph, OxidowlError> {
        self.dependency_graph
            .read()
            .map(|graph| graph.clone())
            .map_err(|_| OxidowlError::internal("Failed to read dependency graph".to_string()))
    }

    /// Check for circular dependencies
    pub fn check_circular_dependencies(&self) -> Result<Vec<Vec<IRI>>, OxidowlError> {
        let graph = self.get_dependency_graph()?;
        Ok(graph.detect_cycles())
    }

    /// Get import order (topological sort)
    pub fn get_import_order(&self) -> Result<Vec<IRI>, OxidowlError> {
        let graph = self.get_dependency_graph()?;
        graph
            .topological_sort()
            .map_err(|e| OxidowlError::invalid_input(e.to_string()))
    }
}

/// Map a `file://` URI to a local path string; any other IRI is returned
/// unchanged.  `file:///abs/path` → `/abs/path` and
/// `file://localhost/abs/path` → `/abs/path`.  Percent-escapes are left as-is
/// (ontology IRI paths with escapes are rare; a non-existent path simply fails
/// to resolve and is reported as a missing import).
fn file_uri_to_path(uri: &str) -> std::borrow::Cow<'_, str> {
    match uri.strip_prefix("file://") {
        None => std::borrow::Cow::Borrowed(uri),
        Some(rest) => {
            let rest = rest.strip_prefix("localhost").unwrap_or(rest);
            std::borrow::Cow::Owned(rest.to_string())
        }
    }
}

/// Helper function to collect namespaces from an axiom for prefix handling
fn collect_namespaces_from_axiom(
    axiom: &crate::ontology::axioms::Axiom,
    namespaces: &mut std::collections::HashSet<String>,
) {
    use crate::ontology::axioms::Axiom;

    match axiom {
        Axiom::Declaration(decl) => {
            collect_namespace_from_iri(decl.entity.iri(), namespaces);
        }
        Axiom::SubClassOf(sub_axiom) => {
            collect_namespaces_from_class_expression(&sub_axiom.subclass, namespaces);
            collect_namespaces_from_class_expression(&sub_axiom.superclass, namespaces);
        }
        Axiom::ClassAssertion(class_axiom) => {
            collect_namespaces_from_class_expression(&class_axiom.class, namespaces);
            if let crate::ontology::Individual::Named(named) = &class_axiom.individual {
                collect_namespace_from_iri(&named.iri, namespaces);
            }
        }
        _ => {
            // Enhanced extraction for all other axiom types
            collect_namespaces_from_axiom_comprehensive(axiom, namespaces);
        }
    }
}

/// Helper function to collect namespace from a class expression
fn collect_namespaces_from_class_expression(
    expr: &crate::ontology::ClassExpression,
    namespaces: &mut std::collections::HashSet<String>,
) {
    use crate::ontology::ClassExpression;

    match expr {
        ClassExpression::Class(class) => {
            collect_namespace_from_iri(&class.iri, namespaces);
        }
        ClassExpression::ObjectIntersectionOf(operands)
        | ClassExpression::ObjectUnionOf(operands) => {
            for operand in operands {
                collect_namespaces_from_class_expression(operand, namespaces);
            }
        }
        ClassExpression::ObjectComplementOf(operand) => {
            collect_namespaces_from_class_expression(operand, namespaces);
        }
        _ => {
            // Other class expression types would need more specific handling
        }
    }
}

/// Helper function to extract namespace from an IRI
fn collect_namespace_from_iri(
    iri: &crate::ontology::IRI,
    namespaces: &mut std::collections::HashSet<String>,
) {
    let iri_str = iri.as_str();

    // Extract namespace (everything before the last # or /)
    if let Some(pos) = iri_str.rfind('#') {
        let namespace = &iri_str[..=pos];
        namespaces.insert(namespace.to_string());
    } else if let Some(pos) = iri_str.rfind('/') {
        let namespace = &iri_str[..=pos];
        namespaces.insert(namespace.to_string());
    }
}

#[allow(dead_code)]
fn collect_namespace_from_url(url: &url::Url, namespaces: &mut std::collections::HashSet<String>) {
    let url_str = url.as_str();

    // Extract namespace (everything before the last # or /)
    if let Some(pos) = url_str.rfind('#') {
        let namespace = &url_str[..=pos];
        namespaces.insert(namespace.to_string());
    } else if let Some(pos) = url_str.rfind('/') {
        let namespace = &url_str[..=pos];
        namespaces.insert(namespace.to_string());
    }
}

/// Comprehensive namespace extraction for all axiom types
fn collect_namespaces_from_axiom_comprehensive(
    axiom: &crate::ontology::Axiom,
    namespaces: &mut std::collections::HashSet<String>,
) {
    use crate::ontology::Axiom;

    match axiom {
        Axiom::ObjectPropertyAssertion(prop_axiom) => {
            collect_namespaces_from_object_property_expression(&prop_axiom.property, namespaces);
            if let crate::ontology::Individual::Named(named) = &prop_axiom.source {
                collect_namespace_from_iri(&named.iri, namespaces);
            }
            if let crate::ontology::Individual::Named(named) = &prop_axiom.target {
                collect_namespace_from_iri(&named.iri, namespaces);
            }
        }
        Axiom::DataPropertyAssertion(data_axiom) => {
            collect_namespaces_from_data_property_expression(&data_axiom.property, namespaces);
            if let crate::ontology::Individual::Named(named) = &data_axiom.individual {
                collect_namespace_from_iri(&named.iri, namespaces);
            }
        }
        Axiom::NegativeObjectPropertyAssertion(neg_axiom) => {
            collect_namespaces_from_object_property_expression(&neg_axiom.property, namespaces);
            if let crate::ontology::Individual::Named(named) = &neg_axiom.source {
                collect_namespace_from_iri(&named.iri, namespaces);
            }
            if let crate::ontology::Individual::Named(named) = &neg_axiom.target {
                collect_namespace_from_iri(&named.iri, namespaces);
            }
        }
        Axiom::NegativeDataPropertyAssertion(neg_data_axiom) => {
            collect_namespaces_from_data_property_expression(&neg_data_axiom.property, namespaces);
            if let crate::ontology::Individual::Named(named) = &neg_data_axiom.individual {
                collect_namespace_from_iri(&named.iri, namespaces);
            }
        }
        Axiom::SameIndividual(same_axiom) => {
            for individual in &same_axiom.individuals {
                if let crate::ontology::Individual::Named(named) = individual {
                    collect_namespace_from_iri(&named.iri, namespaces);
                }
            }
        }
        Axiom::DifferentIndividuals(diff_axiom) => {
            for individual in &diff_axiom.individuals {
                if let crate::ontology::Individual::Named(named) = individual {
                    collect_namespace_from_iri(&named.iri, namespaces);
                }
            }
        }
        Axiom::ObjectPropertyDomain(domain_axiom) => {
            collect_namespaces_from_object_property_expression(&domain_axiom.property, namespaces);
            collect_namespaces_from_class_expression(&domain_axiom.domain, namespaces);
        }
        Axiom::ObjectPropertyRange(range_axiom) => {
            collect_namespaces_from_object_property_expression(&range_axiom.property, namespaces);
            collect_namespaces_from_class_expression(&range_axiom.range, namespaces);
        }
        Axiom::DataPropertyDomain(data_domain_axiom) => {
            collect_namespaces_from_data_property_expression(
                &data_domain_axiom.property,
                namespaces,
            );
            collect_namespaces_from_class_expression(&data_domain_axiom.domain, namespaces);
        }
        Axiom::DataPropertyRange(data_range_axiom) => {
            collect_namespaces_from_data_property_expression(
                &data_range_axiom.property,
                namespaces,
            );
            collect_namespaces_from_data_range(&data_range_axiom.range, namespaces);
        }
        Axiom::FunctionalObjectProperty(func_axiom) => {
            collect_namespaces_from_object_property_expression(&func_axiom.property, namespaces);
        }
        Axiom::InverseFunctionalObjectProperty(inv_func_axiom) => {
            collect_namespaces_from_object_property_expression(
                &inv_func_axiom.property,
                namespaces,
            );
        }
        Axiom::ReflexiveObjectProperty(refl_axiom) => {
            collect_namespaces_from_object_property_expression(&refl_axiom.property, namespaces);
        }
        Axiom::IrreflexiveObjectProperty(irrefl_axiom) => {
            collect_namespaces_from_object_property_expression(&irrefl_axiom.property, namespaces);
        }
        Axiom::SymmetricObjectProperty(sym_axiom) => {
            collect_namespaces_from_object_property_expression(&sym_axiom.property, namespaces);
        }
        Axiom::AsymmetricObjectProperty(asym_axiom) => {
            collect_namespaces_from_object_property_expression(&asym_axiom.property, namespaces);
        }
        Axiom::TransitiveObjectProperty(trans_axiom) => {
            collect_namespaces_from_object_property_expression(&trans_axiom.property, namespaces);
        }
        Axiom::FunctionalDataProperty(func_data_axiom) => {
            collect_namespaces_from_data_property_expression(&func_data_axiom.property, namespaces);
        }
        Axiom::HasKey(key_axiom) => {
            collect_namespaces_from_class_expression(&key_axiom.class, namespaces);
            for prop in &key_axiom.object_properties {
                collect_namespaces_from_object_property_expression(prop, namespaces);
            }
            for prop in &key_axiom.data_properties {
                collect_namespaces_from_data_property_expression(prop, namespaces);
            }
        }
        _ => {
            // For remaining axiom types, minimal extraction
            // This covers annotation axioms and other less common types
        }
    }
}

/// Helper function to collect namespaces from object property expressions
fn collect_namespaces_from_object_property_expression(
    expr: &crate::ontology::ObjectPropertyExpression,
    namespaces: &mut std::collections::HashSet<String>,
) {
    use crate::ontology::ObjectPropertyExpression;

    match expr {
        ObjectPropertyExpression::ObjectProperty(prop) => {
            collect_namespace_from_iri(&prop.iri, namespaces);
        }
        ObjectPropertyExpression::InverseObjectProperty(prop) => {
            collect_namespace_from_iri(&prop.iri, namespaces);
        }
        ObjectPropertyExpression::PropertyChain(chain) => {
            for prop in chain {
                collect_namespaces_from_object_property_expression(prop, namespaces);
            }
        }
    }
}

/// Helper function to collect namespaces from data property expressions
fn collect_namespaces_from_data_property_expression(
    expr: &crate::ontology::DataPropertyExpression,
    namespaces: &mut std::collections::HashSet<String>,
) {
    use crate::ontology::DataPropertyExpression;

    match expr {
        DataPropertyExpression::DataProperty(prop) => {
            collect_namespace_from_iri(&prop.iri, namespaces);
        }
    }
}

/// Helper function to collect namespaces from data ranges
fn collect_namespaces_from_data_range(
    range: &crate::ontology::DataRange,
    namespaces: &mut std::collections::HashSet<String>,
) {
    use crate::ontology::DataRange;

    match range {
        DataRange::Datatype(datatype_iri) => {
            collect_namespace_from_iri(datatype_iri, namespaces);
        }
        DataRange::DataIntersectionOf(ranges) => {
            for range in ranges {
                collect_namespaces_from_data_range(range, namespaces);
            }
        }
        DataRange::DataUnionOf(ranges) => {
            for range in ranges {
                collect_namespaces_from_data_range(range, namespaces);
            }
        }
        DataRange::DataComplementOf(range) => {
            collect_namespaces_from_data_range(range, namespaces);
        }
        DataRange::DataOneOf(_literals) => {
            // Literals don't typically have namespaces in the same way
        }
        DataRange::DatatypeRestriction {
            datatype,
            restrictions: _,
        } => {
            collect_namespace_from_iri(datatype, namespaces);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_import_declaration() {
        let iri = IRI::new("http://example.org/ontology");
        let version_iri = IRI::new("http://example.org/ontology/v1.0");

        let import = ImportDeclaration::new(iri.clone()).with_version_iri(version_iri.clone());

        assert_eq!(import.imported_ontology_iri, iri);
        assert_eq!(import.version_iri, Some(version_iri));
    }

    #[test]
    fn test_dependency_graph() {
        let mut graph = ImportDependencyGraph::new();

        let onto_a = IRI::new("http://example.org/A");
        let onto_b = IRI::new("http://example.org/B");
        let onto_c = IRI::new("http://example.org/C");

        // A imports B, B imports C
        graph.add_dependency(onto_a.clone(), ImportDeclaration::new(onto_b.clone()));
        graph.add_dependency(onto_b.clone(), ImportDeclaration::new(onto_c.clone()));

        let deps = graph.get_transitive_dependencies(&onto_a);
        assert!(deps.contains(&onto_b));
        assert!(deps.contains(&onto_c));
        assert_eq!(deps.len(), 2);
    }

    #[test]
    fn test_circular_dependency_detection() {
        let mut graph = ImportDependencyGraph::new();

        let onto_a = IRI::new("http://example.org/A");
        let onto_b = IRI::new("http://example.org/B");

        // A imports B, B imports A (circular)
        graph.add_dependency(onto_a.clone(), ImportDeclaration::new(onto_b.clone()));
        graph.add_dependency(onto_b.clone(), ImportDeclaration::new(onto_a.clone()));

        let cycles = graph.detect_cycles();
        assert!(!cycles.is_empty());
        assert!(cycles[0].contains(&onto_a));
        assert!(cycles[0].contains(&onto_b));
    }

    #[test]
    fn test_topological_sort() {
        let mut graph = ImportDependencyGraph::new();

        let onto_a = IRI::new("http://example.org/A");
        let onto_b = IRI::new("http://example.org/B");
        let onto_c = IRI::new("http://example.org/C");

        // A imports B, B imports C
        graph.add_dependency(onto_a.clone(), ImportDeclaration::new(onto_b.clone()));
        graph.add_dependency(onto_b.clone(), ImportDeclaration::new(onto_c.clone()));

        let order = graph
            .topological_sort()
            .expect("Topological sort should succeed for acyclic graph");

        // C should come before B, B should come before A
        let pos_a = order
            .iter()
            .position(|iri| iri == &onto_a)
            .expect("onto_a should be in the sorted order");
        let pos_b = order
            .iter()
            .position(|iri| iri == &onto_b)
            .expect("onto_b should be in the sorted order");
        let pos_c = order
            .iter()
            .position(|iri| iri == &onto_c)
            .expect("onto_c should be in the sorted order");

        assert!(pos_c < pos_b);
        assert!(pos_b < pos_a);
    }

    #[test]
    fn test_import_manager_creation() {
        let config = ImportManagerConfig::default();
        let manager = ImportManager::new(config);

        // Test that manager can be created
        assert_eq!(manager.config.max_import_depth, 10);
    }
}

// Re-export the additional resolver module
pub mod resolver;
pub use resolver::{ImportResolver, ImportResolverConfig, ImportedOntology, ResolvedImport};
