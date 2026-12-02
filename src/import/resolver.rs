//! Import Resolution System
//!
//! This module handles resolving and loading imported ontologies.

use crate::config::ImportConfig;
use crate::import::confine_local_path;
#[cfg(feature = "http-imports")]
use crate::import::{increment_redirect_hops, resolve_and_pin_async, resolve_redirect_target};
use crate::{Error, Result};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};
use tokio::sync::RwLock;
use url::Url;

/// Import resolution service
#[derive(Debug)]
pub struct ImportResolver {
    /// Mapping from IRIs to resolved locations
    iri_mappings: RwLock<HashMap<String, String>>,
    /// Cache of loaded ontologies
    ontology_cache: RwLock<HashMap<String, CachedOntology>>,
    /// Base directories for relative imports
    base_directories: Vec<PathBuf>,
    /// Whether to allow remote imports (**denied by default**)
    allow_remote: bool,
    /// Import recursion depth limit
    max_depth: usize,
    /// Import guards: remote-fetch policy (scheme allowlist, host/IP
    /// blocklist, response byte cap, redirect cap, timeout) **and** the local
    /// confinement root `import_policy.local_root` (F-08: `None` = local-CLI
    /// trust, set = every local read must canonicalize under it).  See
    /// [`ImportConfig`].
    import_policy: ImportConfig,
}

impl ImportResolver {
    /// Create a new import resolver.
    ///
    /// Remote imports are **disabled by default** (default-deny); opt in with
    /// [`Self::with_config`] + [`ImportResolverConfig::allow_remote`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            iri_mappings: RwLock::new(HashMap::new()),
            ontology_cache: RwLock::new(HashMap::new()),
            base_directories: vec![std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))],
            allow_remote: false,
            max_depth: 10,
            import_policy: ImportConfig::default(),
        }
    }

    /// Configure the resolver
    #[must_use]
    pub fn with_config(mut self, config: ImportResolverConfig) -> Self {
        self.base_directories = config.base_directories;
        self.allow_remote = config.allow_remote;
        self.max_depth = config.max_depth;
        self.import_policy = config.import_policy;
        self
    }

    /// Add IRI mapping
    pub async fn add_iri_mapping(&self, iri: String, location: String) -> Result<()> {
        let mut mappings = self.iri_mappings.write().await;
        mappings.insert(iri, location);
        Ok(())
    }

    /// Resolve import IRI to actual location
    pub fn resolve_import<'a>(
        &'a self,
        import_iri: &'a str,
        base_iri: Option<&'a str>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ResolvedImport>> + Send + 'a>>
    {
        Box::pin(async move {
            // Check mappings first
            {
                let mappings = self.iri_mappings.read().await;
                if let Some(mapped_location) = mappings.get(import_iri) {
                    return self
                        .create_resolved_import(import_iri, mapped_location)
                        .await;
                }
            }

            // Try to resolve as absolute URL
            if let Ok(url) = Url::parse(import_iri) {
                match url.scheme() {
                    "http" | "https" => {
                        if self.allow_remote {
                            return self.create_resolved_import(import_iri, import_iri).await;
                        }
                        return Err(Error::import_error(format!(
                            "Remote imports disabled: {import_iri}"
                        )));
                    }
                    "file" => {
                        let path = url.to_file_path().map_err(|()| {
                            Error::import_error(format!("Invalid file URL: {import_iri}"))
                        })?;
                        return self
                            .create_resolved_import(import_iri, &path.to_string_lossy())
                            .await;
                    }
                    _ => {
                        return Err(Error::import_error(format!(
                            "Unsupported URL scheme: {}",
                            url.scheme()
                        )));
                    }
                }
            }

            // Try relative resolution
            if let Some(base) = base_iri
                && let Ok(base_url) = Url::parse(base)
                && let Ok(resolved_url) = base_url.join(import_iri)
            {
                return self.resolve_import(resolved_url.as_ref(), None).await;
            }

            // Try file system resolution
            for base_dir in &self.base_directories {
                let candidate_path = base_dir.join(import_iri);
                if candidate_path.exists() {
                    return self
                        .create_resolved_import(import_iri, &candidate_path.to_string_lossy())
                        .await;
                }

                // Try with common extensions
                for ext in &[".owl", ".rdf", ".ttl", ".n3"] {
                    let with_ext = candidate_path.with_extension(&ext[1..]);
                    if with_ext.exists() {
                        return self
                            .create_resolved_import(import_iri, &with_ext.to_string_lossy())
                            .await;
                    }
                }
            }

            Err(Error::import_error(format!(
                "Cannot resolve import: {import_iri}"
            )))
        })
    }

    /// Load ontology with imports
    pub async fn load_with_imports(
        &self,
        ontology_iri: &str,
        max_depth: Option<usize>,
    ) -> Result<ImportedOntology> {
        let max_depth = max_depth.unwrap_or(self.max_depth);
        let mut loaded = HashSet::new();
        let mut pending = vec![(ontology_iri.to_string(), 0)];
        let mut imports = HashMap::new();

        while let Some((iri, depth)) = pending.pop() {
            if depth > max_depth {
                return Err(Error::import_error(format!(
                    "Import depth limit exceeded: {max_depth}"
                )));
            }

            if loaded.contains(&iri) {
                continue;
            }

            // Check cache first
            {
                let cache = self.ontology_cache.read().await;
                if let Some(cached) = cache.get(&iri) {
                    imports.insert(iri.clone(), cached.clone());
                    loaded.insert(iri);
                    continue;
                }
            }

            // Resolve and load the ontology
            let resolved = self.resolve_import(&iri, None).await?;
            let content = self.load_content(&resolved).await?;
            let import_iris = self.extract_imports(&content)?;

            let cached_ontology = CachedOntology {
                iri: iri.clone(),
                location: resolved.location.clone(),
                content: content.clone(),
                imports: import_iris.clone(),
                loaded_at: std::time::SystemTime::now(),
            };

            // Cache the ontology
            {
                let mut cache = self.ontology_cache.write().await;
                cache.insert(iri.clone(), cached_ontology.clone());
            }

            imports.insert(iri.clone(), cached_ontology);
            loaded.insert(iri);

            // Add imports to pending queue
            for import_iri in import_iris {
                if !loaded.contains(&import_iri) {
                    pending.push((import_iri, depth + 1));
                }
            }
        }

        Ok(ImportedOntology {
            root_iri: ontology_iri.to_string(),
            imports,
        })
    }

    /// Clear cache
    pub async fn clear_cache(&self) -> Result<()> {
        let mut cache = self.ontology_cache.write().await;
        cache.clear();
        Ok(())
    }

    /// Get cache statistics
    pub async fn get_cache_stats(&self) -> CacheStats {
        let cache = self.ontology_cache.read().await;
        CacheStats {
            cached_ontologies: cache.len(),
            total_size_bytes: cache.values().map(|ont| ont.content.len()).sum(),
        }
    }

    // Helper methods

    async fn create_resolved_import(&self, iri: &str, location: &str) -> Result<ResolvedImport> {
        Ok(ResolvedImport {
            original_iri: iri.to_string(),
            location: location.to_string(),
            import_type: self.determine_import_type(location),
        })
    }

    fn determine_import_type(&self, location: &str) -> ImportType {
        if location.starts_with("http://") || location.starts_with("https://") {
            ImportType::Remote
        } else {
            ImportType::Local
        }
    }

    async fn load_content(&self, resolved: &ResolvedImport) -> Result<String> {
        match resolved.import_type {
            ImportType::Local => {
                // F-08: the location is document-controlled (an `owl:imports`
                // IRI or an IRI mapping), so it is confined before the read.
                // No-op while `import_policy.local_root` is unset (default =
                // local-CLI trust); with a root configured it canonicalizes
                // (resolving `..` and symlinks) and rejects anything outside.
                confine_local_path(
                    std::path::Path::new(&resolved.location),
                    self.import_policy.local_root.as_deref(),
                )
                .map_err(|reason| {
                    Error::import_error(format!(
                        "Blocked local import of {}: {reason}",
                        resolved.location
                    ))
                })?;
                tokio::fs::read_to_string(&resolved.location)
                    .await
                    .map_err(|e| {
                        Error::import_error(format!(
                            "Failed to read local file {}: {}",
                            resolved.location, e
                        ))
                    })
            }
            ImportType::Remote => {
                #[cfg(feature = "http-imports")]
                {
                    if !self.allow_remote {
                        return Err(Error::import_error(format!(
                            "Remote imports disabled: {}",
                            resolved.location
                        )));
                    }
                    self.fetch_remote_guarded(&resolved.location).await
                }
                #[cfg(not(feature = "http-imports"))]
                {
                    Err(Error::import_error(format!(
                        "Remote import loading requires the 'http-imports' feature: {}",
                        resolved.location
                    )))
                }
            }
        }
    }

    /// Fetch a remote ontology with the full import-policy guard set:
    ///
    /// - configured `reqwest::Client` (connect + read timeout, redirect
    ///   following **disabled** — redirects are walked manually so every hop
    ///   is re-validated against scheme allowlist + hostname blocklist +
    ///   resolved-IP checks);
    /// - **DNS pinning per hop**: the target host is resolved once with the
    ///   Tokio resolver, every address is validated, and exactly those
    ///   addresses are pinned into the client used for that hop
    ///   (`ResolvedPin::apply` → `ClientBuilder::resolve_to_addrs`), so the
    ///   connection cannot be re-pointed by a second DNS answer
    ///   (DNS-rebinding TOCTOU).  TLS SNI / `Host` stay those of the URL;
    /// - redirect budget from `import_policy.import_max_redirects`;
    /// - a streaming response byte cap (`import_policy.import_max_bytes`)
    ///   that aborts the transfer on exceed.
    ///
    /// The `allow_remote` gate has already been checked by the caller, so the
    /// policy's `allow_remote_imports` flag (the same gate, for the shared
    /// [`ImportConfig`] type) is irrelevant here and ignored.
    #[cfg(feature = "http-imports")]
    async fn fetch_remote_guarded(&self, location: &str) -> Result<String> {
        let policy = &self.import_policy;
        let url = Url::parse(location)
            .map_err(|e| Error::import_error(format!("Invalid import URL {location}: {e}")))?;
        let timeout = std::time::Duration::from_secs(policy.import_timeout_secs.max(1));

        let mut target = url;
        let mut hops: u32 = 0;
        loop {
            // Per-hop validation (scheme, hostname, every resolved IP) *and*
            // pinning — a public URL redirecting to 127.0.0.1 /
            // 169.254.169.254 dies here, and a rebind cannot move the
            // connection because only these addresses are used.
            let pin = resolve_and_pin_async(&target, policy)
                .await
                .map_err(|reason| {
                    Error::import_error(format!("Blocked remote import of {target}: {reason}"))
                })?;
            let client = pin
                .apply(
                    reqwest::Client::builder()
                        .timeout(timeout)
                        .connect_timeout(timeout)
                        .redirect(reqwest::redirect::Policy::none())
                        .user_agent(concat!("oxidowl/", env!("CARGO_PKG_VERSION"))),
                )
                .build()
                .map_err(|e| Error::import_error(format!("Failed to create HTTP client: {e}")))?;

            let mut response = client
                .get(target.clone())
                .header(
                    "Accept",
                    "application/rdf+xml, text/turtle, application/owl+xml, application/x-turtle, */*",
                )
                .send()
                .await
                .map_err(|e| Error::import_error(format!("HTTP request failed: {e}")))?;

            let status = response.status();
            if status.is_redirection() {
                hops = increment_redirect_hops(hops, policy).map_err(|reason| {
                    Error::import_error(format!("Redirect from {target} blocked: {reason}"))
                })?;
                let location_hdr = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| {
                        Error::import_error(format!(
                            "Redirect from {target} without Location header"
                        ))
                    })?
                    .to_string();
                target =
                    resolve_redirect_target(&target, &location_hdr, policy).map_err(|reason| {
                        Error::import_error(format!("Redirect from {target} blocked: {reason}"))
                    })?;
                continue;
            }
            if !status.is_success() {
                return Err(Error::import_error(format!(
                    "HTTP request failed with status: {status}"
                )));
            }

            // Streaming byte cap: never buffer more than `import_max_bytes`.
            let mut body: Vec<u8> = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| Error::import_error(format!("Failed to read response: {e}")))?
            {
                if u64::try_from(body.len()).unwrap_or(u64::MAX) + chunk.len() as u64
                    > policy.import_max_bytes
                {
                    return Err(Error::import_error(format!(
                        "response from {target} exceeds the {}-byte import limit; aborting fetch",
                        policy.import_max_bytes
                    )));
                }
                body.extend_from_slice(&chunk);
            }
            return Ok(String::from_utf8_lossy(&body).into_owned());
        }
    }

    fn extract_imports(&self, content: &str) -> Result<Vec<String>> {
        // Extract owl:imports declarations via pattern matching on RDF/Turtle syntax.
        // For full precision, a proper RDF parser (e.g., horned-owl) should be used
        // to extract import triples rather than line-based pattern matching.
        let mut imports = Vec::new();

        // Look for owl:imports patterns
        for line in content.lines() {
            if line.contains("owl:imports") {
                // Very basic extraction - would need proper parsing
                if let Some(start) = line.find('"')
                    && let Some(end) = line[start + 1..].find('"')
                {
                    let import_iri = &line[start + 1..start + 1 + end];
                    imports.push(import_iri.to_string());
                }
            }
        }

        Ok(imports)
    }
}

impl Default for ImportResolver {
    fn default() -> Self {
        Self::new()
    }
}

/// Configuration for import resolver
#[derive(Debug, Clone)]
pub struct ImportResolverConfig {
    /// Base directories for resolving relative imports
    pub base_directories: Vec<PathBuf>,
    /// Whether to allow remote imports (**`false` by default**: remote
    /// `http(s)` imports are denied until explicitly opted into)
    pub allow_remote: bool,
    /// Maximum import depth
    pub max_depth: usize,
    /// Remote-fetch guards applied when `allow_remote` is enabled: scheme
    /// allowlist, hostname/IP blocklist (per redirect hop), response byte
    /// cap, redirect cap and timeout.
    pub import_policy: ImportConfig,
}

impl Default for ImportResolverConfig {
    fn default() -> Self {
        Self {
            base_directories: vec![std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))],
            allow_remote: false,
            max_depth: 10,
            import_policy: ImportConfig::default(),
        }
    }
}

/// Resolved import information
#[derive(Debug, Clone)]
pub struct ResolvedImport {
    /// Original import IRI
    pub original_iri: String,
    /// Resolved location (file path or URL)
    pub location: String,
    /// Type of import
    pub import_type: ImportType,
}

/// Type of import
#[derive(Debug, Clone, PartialEq)]
pub enum ImportType {
    /// Local file
    Local,
    /// Remote URL
    Remote,
}

/// Cached ontology
#[derive(Debug, Clone)]
pub struct CachedOntology {
    /// Ontology IRI
    pub iri: String,
    /// Location where it was loaded from
    pub location: String,
    /// Ontology content
    pub content: String,
    /// Import IRIs found in this ontology
    pub imports: Vec<String>,
    /// When it was loaded
    pub loaded_at: std::time::SystemTime,
}

/// Imported ontology with all its dependencies
#[derive(Debug)]
pub struct ImportedOntology {
    /// Root ontology IRI
    pub root_iri: String,
    /// Map of all imported ontologies (including transitive imports)
    pub imports: HashMap<String, CachedOntology>,
}

/// Cache statistics
#[derive(Debug)]
pub struct CacheStats {
    /// Number of cached ontologies
    pub cached_ontologies: usize,
    /// Total size in bytes
    pub total_size_bytes: usize,
}
