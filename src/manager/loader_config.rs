//! `OntologyLoaderConfiguration` — consolidated loader settings.

use crate::config::ImportConfig;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingImportStrategy {
    ThrowException,
    Silent,
}

#[derive(Debug, Clone)]
pub struct LoaderConfig {
    pub connection_timeout: Duration,
    pub read_timeout: Duration,
    pub retry_count: u32,
    pub retry_backoff: Duration,
    pub strict_parsing: bool,
    pub follow_redirects: bool,
    pub accept_compression: bool,
    pub missing_import_strategy: MissingImportStrategy,
    pub max_import_depth: usize,
    /// Whether `OntologyLoader` should recursively resolve and register the
    /// `owl:imports` closure of a loaded ontology (mirroring `ImportManager`).
    pub resolve_imports: bool,
    /// Remote-fetch network policy for document-controlled `owl:imports`
    /// resolution: **denied by default** (`allow_remote_imports = false`) and,
    /// when opted in, guarded by the SSRF checks (scheme/host/IP per redirect
    /// hop), timeout, response byte cap and redirect cap of
    /// [`ImportConfig`].  The explicit `load_from_url` / `UrlDocumentSource`
    /// APIs count as an opt-in by construction and use this policy for the
    /// guards only.
    ///
    /// The same struct carries the **local-path confinement root**
    /// [`ImportConfig::local_root`] (F-08): `None` (default) = local-CLI
    /// trust, a path = every local read performed by `OntologyLoader`
    /// must canonicalize under it.  Single source of truth — read it through
    /// [`LoaderConfig::local_root`].
    pub import_policy: ImportConfig,
}

impl LoaderConfig {
    /// The configured local-import confinement root (single source of truth:
    /// [`ImportConfig::local_root`], `None` = local-CLI trust posture).
    #[must_use]
    pub fn local_root(&self) -> Option<&std::path::Path> {
        self.import_policy.local_root.as_deref()
    }
}

impl Default for LoaderConfig {
    fn default() -> Self {
        Self {
            connection_timeout: Duration::from_secs(30),
            read_timeout: Duration::from_secs(60),
            retry_count: 3,
            retry_backoff: Duration::from_secs(1),
            strict_parsing: false,
            follow_redirects: true,
            accept_compression: true,
            missing_import_strategy: MissingImportStrategy::Silent,
            max_import_depth: 20,
            resolve_imports: false,
            import_policy: ImportConfig::default(),
        }
    }
}
