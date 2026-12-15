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
// `info!` fires only on the `http-imports` remote-fetch path.
#[cfg(feature = "http-imports")]
use log::info;
use log::warn;
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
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
    /// Remote-fetch network policy (SSRF guards, size/redirect caps) **and**
    /// the local-path confinement root (`import_policy.local_root`).
    /// **Remote imports are denied unless `import_policy.allow_remote_imports`
    /// is `true`** (default-deny); **local paths are confined only when
    /// `import_policy.local_root` is set** (default `None` = local-CLI trust).
    /// See [`crate::config::ImportConfig`] and [`confine_local_path`].
    pub import_policy: ImportConfig,
}

impl ImportManagerConfig {
    /// The configured local-import confinement root (single source of truth:
    /// [`ImportConfig::local_root`], `None` = local-CLI trust posture).
    #[must_use]
    pub fn local_root(&self) -> Option<&Path> {
        self.import_policy.local_root.as_deref()
    }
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

/// Returns `true` when the IPv4 address `a` falls inside the prefix
/// `net/prefix` (prefix-length addressing; `prefix == 0` matches everything).
fn ipv4_in_prefix(a: Ipv4Addr, net: Ipv4Addr, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    if prefix >= 32 {
        return a == net;
    }
    let mask = u32::MAX << u32::from(32 - prefix);
    (u32::from(a) & mask) == (u32::from(net) & mask)
}

/// Returns `true` when the IPv6 address `a` falls inside the prefix
/// `net/prefix`.
fn ipv6_in_prefix(a: Ipv6Addr, net: Ipv6Addr, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    if prefix >= 128 {
        return a == net;
    }
    let mask = u128::MAX << u32::from(128 - prefix);
    (u128::from(a) & mask) == (u128::from(net) & mask)
}

/// Non-global IPv4 prefixes that must never be reached by a remote-import
/// fetch, beyond the `std::net` checks in [`std_ipv4_blocked`] — exactly the
/// IANA *IPv4 Special-Purpose Address Registry* entries that are **not**
/// globally reachable (plus the RFC 5737 documentation ranges).  Each entry
/// is `(network, prefix-length)`.
const BLOCKED_IPV4_PREFIXES: [(Ipv4Addr, u8); 9] = [
    (Ipv4Addr::UNSPECIFIED, 8),           // 0.0.0.0/8 "this network"
    (Ipv4Addr::new(100, 64, 0, 0), 10),   // 100.64.0.0/10 CGNAT (RFC 6598)
    (Ipv4Addr::new(192, 0, 0, 0), 24),    // 192.0.0.0/24 IETF protocol assignments
    (Ipv4Addr::new(192, 0, 2, 0), 24),    // 192.0.2.0/24 TEST-NET-1 (RFC 5737)
    (Ipv4Addr::new(192, 88, 99, 0), 24),  // 192.88.99.0/24 6to4 relay (RFC 7526)
    (Ipv4Addr::new(198, 18, 0, 0), 15),   // 198.18.0.0/15 benchmarking (RFC 2544)
    (Ipv4Addr::new(198, 51, 100, 0), 24), // 198.51.100.0/24 TEST-NET-2
    (Ipv4Addr::new(203, 0, 113, 0), 24),  // 203.0.113.0/24 TEST-NET-3
    (Ipv4Addr::new(240, 0, 0, 0), 4),     // 240.0.0.0/4 reserved for future use
];

/// Non-global IPv6 prefixes that must never be reached by a remote-import
/// fetch, beyond the `std::net` checks in [`std_ipv6_blocked`] — the IANA
/// *IPv6 Special-Purpose Address Registry* entries inside global unicast
/// space that are not globally reachable.  Each entry is
/// `(network, prefix-length)`.  Everything outside `2000::/3` is refused
/// anyway by the default-deny rule in [`is_ip_addr_blocked`]; these entries
/// document the registry ranges explicitly (and keep the guard correct if
/// that rule is ever relaxed).
const BLOCKED_IPV6_PREFIXES: [(Ipv6Addr, u8); 6] = [
    // NAT64 well-known prefix (RFC 6052): embeds an arbitrary IPv4 target,
    // so the whole /96 must be refused (the embedded IPv4 is *not* decomposed
    // by `to_ipv4_mapped`, which only matches `::ffff:`).
    (Ipv6Addr::new(0x0064, 0xff9b, 0, 0, 0, 0, 0, 0), 96),
    // NAT64 local-use prefix (RFC 8215).
    (Ipv6Addr::new(0x0064, 0xff9b, 0x0001, 0, 0, 0, 0, 0), 48),
    // 100::/64 discard-only (RFC 6666).
    (Ipv6Addr::new(0x0100, 0, 0, 0, 0, 0, 0, 0), 64),
    // fec0::/10 deprecated site-local.
    (Ipv6Addr::new(0xfec0, 0, 0, 0, 0, 0, 0, 0), 10),
    // 2001:db8::/32 documentation (RFC 3849).
    (Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 0), 32),
    // 3fff::/20 documentation (RFC 9637).
    (Ipv6Addr::new(0x3fff, 0, 0, 0, 0, 0, 0, 0), 20),
];

/// Global unicast space (`2000::/3`): the only IPv6 range a remote-import
/// fetch may connect to.  Everything else — the IETF-reserved `0000::/8`
/// (which carries the NAT64/discard prefixes), link-local, ULA, deprecated
/// site-local, multicast and the rest of the reserved space — is refused by
/// default.  IPv4-mapped/compatible forms are judged by their embedded IPv4
/// address *before* this rule, so `::ffff:8.8.8.8` stays reachable.
const GLOBAL_UNICAST_V6: (Ipv6Addr, u8) = (Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0), 3);

/// The `std::net` IPv4 checks: loopback (127.0.0.0/8), RFC1918 private,
/// link-local (169.254.0.0/16 — cloud metadata lives at `169.254.169.254`),
/// unspecified, multicast and broadcast (255.255.255.255).
fn std_ipv4_blocked(a: Ipv4Addr) -> bool {
    a.is_loopback()
        || a.is_private()
        || a.is_link_local()
        || a.is_unspecified()
        || a.is_multicast()
        || a.is_broadcast()
}

/// The `std::net` IPv6 checks: `::1`, `::`, `ff00::/8` multicast,
/// `fe80::/10` link-local and `fc00::/7` unique-local.
fn std_ipv6_blocked(a: Ipv6Addr) -> bool {
    a.is_loopback()
        || a.is_unspecified()
        || a.is_multicast()
        || a.is_unicast_link_local()
        || (a.segments()[0] & 0xfe00) == 0xfc00 // fc00::/7 (ULA)
}

/// Returns `true` when `ip` must never be reached by a remote import fetch.
///
/// **IPv4** — loopback (127.0.0.0/8), RFC1918 private (10/8, 172.16/12,
/// 192.168/16), link-local (169.254.0.0/16), unspecified, multicast,
/// broadcast, plus every non-global range in `BLOCKED_IPV4_PREFIXES`:
/// `0.0.0.0/8` (the *whole* /8, not just `0.0.0.0`), CGNAT `100.64.0.0/10`,
/// `192.0.0.0/24`, the three TEST-NET documentation ranges
/// (`192.0.2.0/24`, `198.51.100.0/24`, `203.0.113.0/24`), the deprecated
/// 6to4 relay `192.88.99.0/24`, benchmarking `198.18.0.0/15` and reserved
/// `240.0.0.0/4`.
///
/// **IPv6** — `::1`, `::`, multicast, link-local (`fe80::/10`), unique-local
/// (`fc00::/7`), every non-global range in `BLOCKED_IPV6_PREFIXES`
/// (NAT64 `64:ff9b::/96` and `64:ff9b:1::/48`, discard-only `100::/64`,
/// deprecated site-local `fec0::/10`, documentation `2001:db8::/32` and
/// `3fff::/20`) and finally **default-deny outside `2000::/3`** (global
/// unicast), which closes every remaining non-global range.
///
/// IPv4-mapped (`::ffff:a.b.c.d`) and deprecated IPv4-compatible
/// (`::a.b.c.d`) embeddings are judged by their embedded IPv4 address —
/// always **after** the native IPv6 tests (so `::1`/`::` cannot slip through
/// as `0.0.0.1`/`0.0.0.0`) and **before** the default-deny rule (so
/// `::ffff:8.8.8.8` stays reachable while `::ffff:127.0.0.1` does not).
#[must_use]
pub fn is_ip_addr_blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            std_ipv4_blocked(a)
                || BLOCKED_IPV4_PREFIXES
                    .iter()
                    .any(|(net, prefix)| ipv4_in_prefix(a, *net, *prefix))
        }
        IpAddr::V6(a) => {
            if std_ipv6_blocked(a) {
                return true;
            }
            if let Some(embedded) = a.to_ipv4_mapped().or_else(|| a.to_ipv4()) {
                return is_ip_addr_blocked(IpAddr::V4(embedded));
            }
            if BLOCKED_IPV6_PREFIXES
                .iter()
                .any(|(net, prefix)| ipv6_in_prefix(a, *net, *prefix))
            {
                return true;
            }
            // Default-deny: anything outside global unicast is non-global.
            let (net, prefix) = GLOBAL_UNICAST_V6;
            !ipv6_in_prefix(a, net, prefix)
        }
    }
}

/// Local-only host suffixes checked by [`is_blocked_hostname`] (applied to the
/// already-lowercased host, so the match is on the normalized form).
const LOCAL_HOST_SUFFIXES: [&str; 3] = [".localhost", ".local", ".internal"];

/// Returns `true` when a hostname (or IP literal string, lowercased) names a
/// local/loopback target that must never be resolved or fetched: `localhost`,
/// `*.localhost`, `*.local` (mDNS) and `*.internal` (e.g. the cloud-metadata
/// alias `metadata.google.internal`).  A trailing root dot (`localhost.`) is
/// ignored.
#[must_use]
pub fn is_blocked_hostname(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "localhost"
        || LOCAL_HOST_SUFFIXES
            .iter()
            .any(|suffix| host.ends_with(*suffix))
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
            "address {ip} is in a blocked range (loopback/private/link-local/ULA/unspecified/multicast/non-global)"
        ))
    } else {
        Ok(())
    }
}

// ── DNS pinning (DNS-rebinding TOCTOU closure) ───────────────────────────

/// A validated DNS pin for **one** request hop: the exact addresses the
/// connection is allowed to use, plus the host key they are pinned under.
///
/// # Why this exists
///
/// Validating a host's DNS answers and *then* letting the HTTP client resolve
/// the name again at connect time is a classic TOCTOU: an attacker-controlled
/// authoritative server can answer the validation query with a public address
/// and the connect-time query with `127.0.0.1` / `169.254.169.254`
/// (DNS rebinding).  A `ResolvedPin` closes that window — the addresses are
/// resolved and validated **once**, then injected into the client with
/// [`ClientBuilder::resolve_to_addrs`] so no second lookup ever happens.
///
/// [`ClientBuilder::resolve_to_addrs`]: reqwest::ClientBuilder::resolve_to_addrs
///
/// Only DNS is overridden: the request URL (and therefore TLS SNI and the
/// `Host` header) is untouched, and redirects are followed manually with
/// every hop re-resolved and re-pinned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPin {
    /// Host key the addresses are pinned under (lowercase domain).  `None`
    /// for IP-literal hosts: hyper connects to a literal without consulting
    /// the resolver, so there is nothing to pin.
    host: Option<String>,
    /// The validated addresses for this hop (port `0` = "use the URL's port",
    /// see hyper-util's `set_port`).
    addrs: Vec<SocketAddr>,
}

impl ResolvedPin {
    /// Build a pin for `host` from already-validated addresses.
    /// (Used by tests and by callers that resolved the host themselves; the
    /// addresses must already have passed [`validate_resolved_addrs`].)
    #[must_use]
    pub fn new(host: impl Into<String>, addrs: Vec<SocketAddr>) -> Self {
        Self {
            host: Some(host.into().to_ascii_lowercase()),
            addrs,
        }
    }

    /// The host key this pin is registered under, or `None` for IP literals.
    #[must_use]
    pub fn host(&self) -> Option<&str> {
        self.host.as_deref()
    }

    /// The exact addresses this hop may connect to.
    #[must_use]
    pub fn addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    /// Inject this pin into a reqwest client builder so the connection
    /// **cannot** be re-pointed by a second DNS answer.  Builders for IP
    /// literals are returned unchanged (no DNS lookup happens for them).
    #[cfg(feature = "http-imports")]
    #[must_use]
    pub fn apply<B: PinnableClientBuilder>(&self, builder: B) -> B {
        match &self.host {
            Some(host) => builder.pinned_resolve(host, &self.addrs),
            None => builder,
        }
    }
}

/// The two reqwest client builders this crate pins (`http-imports` only):
/// the blocking builder used by `ImportManager::fetch_url_guarded` / the
/// JSON-LD context loader and the async builder used by [`ImportResolver`].
#[cfg(feature = "http-imports")]
pub trait PinnableClientBuilder: Sized {
    /// See [`reqwest::ClientBuilder::resolve_to_addrs`].
    #[must_use]
    fn pinned_resolve(self, host: &str, addrs: &[SocketAddr]) -> Self;
}

#[cfg(feature = "http-imports")]
impl PinnableClientBuilder for reqwest::blocking::ClientBuilder {
    fn pinned_resolve(self, host: &str, addrs: &[SocketAddr]) -> Self {
        self.resolve_to_addrs(host, addrs)
    }
}

#[cfg(feature = "http-imports")]
impl PinnableClientBuilder for reqwest::ClientBuilder {
    fn pinned_resolve(self, host: &str, addrs: &[SocketAddr]) -> Self {
        self.resolve_to_addrs(host, addrs)
    }
}

/// Scheme + host gate shared by the sync and async resolvers: rejects
/// non-`http(s)` / non-allowlisted schemes, blocked hostnames and blocked IP
/// literals **without touching DNS**, then reports what has to be resolved.
enum HostTarget {
    /// A domain name: must be resolved (and every answer validated).
    Domain(String),
    /// An IP literal: already validated, nothing to resolve.
    Literal(IpAddr),
}

fn scheme_host_gate(url: &Url, policy: &ImportConfig) -> Result<HostTarget, String> {
    check_url_scheme_and_host(url, policy)?;
    match url.host() {
        Some(Host::Domain(domain)) => Ok(HostTarget::Domain(domain.to_string())),
        Some(Host::Ipv4(a)) => {
            check_ip_address(IpAddr::V4(a))?;
            Ok(HostTarget::Literal(IpAddr::V4(a)))
        }
        Some(Host::Ipv6(a)) => {
            check_ip_address(IpAddr::V6(a))?;
            Ok(HostTarget::Literal(IpAddr::V6(a)))
        }
        None => Err("URL has no host".to_string()),
    }
}

/// Validate a set of addresses resolved for `host`: **every** address must be
/// allowed and the set must not be empty (fail-closed — a host that resolves
/// to nothing is rejected rather than silently skipped).
///
/// This is the exact set that ends up in a [`ResolvedPin`], so validating it
/// here means the client can only ever connect to addresses that passed the
/// policy.
pub fn validate_resolved_addrs(host: &str, addrs: &[SocketAddr]) -> Result<(), String> {
    if addrs.is_empty() {
        return Err(format!("host '{host}' resolved to no addresses"));
    }
    for addr in addrs {
        check_ip_address(addr.ip())?;
    }
    Ok(())
}

/// Turn validated addresses into a pin for `domain`.  Ports are zeroed: the
/// port in the URL (explicit, or the scheme default) always wins — see
/// hyper-util's `set_port`.
fn domain_pin(domain: &str, mut addrs: Vec<SocketAddr>) -> ResolvedPin {
    for addr in &mut addrs {
        addr.set_port(0);
    }
    ResolvedPin::new(domain, addrs)
}

/// Resolve `url`'s host **once**, validate every resolved address against
/// [`is_ip_addr_blocked`], and return the [`ResolvedPin`] to inject into the
/// client used for this request.
///
/// - IP-literal hosts are validated inline and produce a pin with no DNS
///   entries (hyper connects to a literal directly);
/// - domain hosts are resolved with `to_socket_addrs` — an error or an empty
///   answer is **fail-closed**;
/// - the returned pin is what [`ResolvedPin::apply`] hands to
///   `ClientBuilder::resolve_to_addrs`, so reqwest/hyper never resolve the
///   name a second time at connect time (DNS-rebinding TOCTOU).
///
/// The scheme allowlist, hostname blocklist and IP-literal checks run first
/// and before any DNS query (see [`check_url_scheme_and_host`]).
pub fn resolve_and_pin(url: &Url, policy: &ImportConfig) -> Result<ResolvedPin, String> {
    use std::net::ToSocketAddrs;

    match scheme_host_gate(url, policy)? {
        HostTarget::Literal(ip) => Ok(ResolvedPin {
            host: None,
            addrs: vec![SocketAddr::new(ip, 0)],
        }),
        HostTarget::Domain(domain) => {
            let port = url.port_or_known_default().unwrap_or(443);
            let addrs: Vec<SocketAddr> = (domain.as_str(), port)
                .to_socket_addrs()
                .map_err(|e| format!("cannot resolve host '{domain}': {e}"))?
                .collect();
            validate_resolved_addrs(&domain, &addrs)?;
            Ok(domain_pin(&domain, addrs))
        }
    }
}

/// Async variant of [`resolve_and_pin`] (Tokio DNS resolver) used by the
/// async [`ImportResolver`].  Same semantics: every resolved address must be
/// allowed, and failure to resolve is fail-closed.
pub async fn resolve_and_pin_async(
    url: &Url,
    policy: &ImportConfig,
) -> Result<ResolvedPin, String> {
    match scheme_host_gate(url, policy)? {
        HostTarget::Literal(ip) => Ok(ResolvedPin {
            host: None,
            addrs: vec![SocketAddr::new(ip, 0)],
        }),
        HostTarget::Domain(domain) => {
            let port = url.port_or_known_default().unwrap_or(443);
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((domain.as_str(), port))
                .await
                .map_err(|e| format!("cannot resolve host '{domain}': {e}"))?
                .collect();
            validate_resolved_addrs(&domain, &addrs)?;
            Ok(domain_pin(&domain, addrs))
        }
    }
}

/// Full URL security check: [`check_url_scheme_and_host`] **plus** DNS
/// resolution of domain hosts and validation of *every* resolved address
/// (fail-closed: unresolvable hosts are rejected).  IP-literal hosts are fully
/// checked by the scheme/host pass, so this adds no network traffic for them.
///
/// Equivalent to [`resolve_and_pin`] with the pin discarded — call
/// [`resolve_and_pin`] directly when the addresses will be pinned into an
/// HTTP client.
pub fn check_url_security(url: &Url, policy: &ImportConfig) -> Result<(), String> {
    resolve_and_pin(url, policy).map(|_| ())
}

/// Async variant of [`check_url_security`] (Tokio DNS resolver) used by the
/// async [`ImportResolver`].  Same semantics: every resolved address must be
/// allowed, and failure to resolve is fail-closed.
pub async fn check_url_security_async(url: &Url, policy: &ImportConfig) -> Result<(), String> {
    resolve_and_pin_async(url, policy).await.map(|_| ())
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

// ═══════════════════════════════════════════════════════════════════════════
// Local-path confinement (F-08)
// ═══════════════════════════════════════════════════════════════════════════

/// Confine a **local** path to the configured import root
/// ([`ImportConfig::local_root`]).
///
/// # Posture decision (backlog F-08)
///
/// - **`root` is `None` (the default) → `Ok(())` immediately.**  That is the
///   *local-CLI trust* posture: the operator runs `OxidOWL` locally, controls
///   the files, and a document's `owl:imports` may name any readable path.
///   Nothing is resolved, rewritten or rejected — behaviour is bit-for-bit
///   the historical one.
/// - **`root` is `Some` → the service posture.**  Both the root and the
///   candidate path are `canonicalize`d (which resolves `..` components
///   *and* symlinks, so a symlink planted inside the root cannot escape it)
///   and the candidate must then live **under** the canonicalized root
///   (`Path::starts_with` compares whole path components, so `/srv/ontologies-evil`
///   does not match the root `/srv/ontologies`).  Anything else — including a
///   path or root that cannot be canonicalized — is rejected **fail-closed**
///   with a clear message *before* the file is opened.
///
/// Every local read path funnels through this helper: `ImportManager` file
/// resolution, the async `ImportResolver`, `OntologyLoader` and the file
/// document sources.
pub fn confine_local_path(path: &Path, root: Option<&Path>) -> Result<(), String> {
    let Some(root) = root else {
        // Default posture: local-CLI trust, no confinement.
        return Ok(());
    };
    let canonical_root = root.canonicalize().map_err(|e| {
        format!(
            "cannot canonicalize the configured import root {}: {e} (import.local_root is set, failing closed)",
            root.display()
        )
    })?;
    let canonical_path = path.canonicalize().map_err(|e| {
        format!(
            "cannot validate local path {}: {e} (import.local_root confinement)",
            path.display()
        )
    })?;
    if canonical_path.starts_with(&canonical_root) {
        return Ok(());
    }
    Err(format!(
        "local path {} resolves outside the configured import root {} (import.local_root confinement; unset [import] local_root for the local-CLI trust posture)",
        canonical_path.display(),
        canonical_root.display()
    ))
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

    /// Try to resolve import as a file path.
    ///
    /// The IRI is **document-controlled**, so every candidate that exists is
    /// passed through [`confine_local_path`] first: no-op under the default
    /// local-CLI trust posture, hard rejection outside
    /// [`ImportConfig::local_root`] when a root is configured (F-08).
    fn try_resolve_as_file(&self, path_str: &str) -> Result<Option<Ontology>, OxidowlError> {
        // `file://` URIs denote local documents (e.g.
        // `Import(<file:///abs/child.owl>)`) — strip the scheme so they
        // resolve as paths instead of being attempted as HTTP fetches.
        let local_str = file_uri_to_path(path_str);

        // F-08: the path comes from the *document*, so it must pass the local
        // confinement gate before it is opened.  `confine_local_path` is a
        // no-op while `import.local_root` is unset (default = local-CLI
        // trust); with a root configured it canonicalizes (resolving `..`
        // and symlinks) and rejects anything outside — fail-closed.
        let confine = |candidate: &Path| -> Result<(), OxidowlError> {
            confine_local_path(candidate, self.config.local_root()).map_err(|reason| {
                OxidowlError::ImportError {
                    message: format!("Blocked local import of {path_str}: {reason}"),
                }
            })
        };

        // First try the path as-is
        let path = Path::new(local_str.as_ref());
        if path.exists() {
            confine(path)?;
            return Ok(Some(self.load_ontology_from_file(path)?));
        }

        // Try with base directories
        for base_dir in &self.config.base_directories {
            let full_path = base_dir.join(local_str.as_ref());
            if full_path.exists() {
                confine(&full_path)?;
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
    /// - **DNS pinning**: each hop's host is resolved exactly once, every
    ///   resolved address is validated, and *only* those addresses are pinned
    ///   into the client used for that hop ([`ResolvedPin::apply`] →
    ///   `ClientBuilder::resolve_to_addrs`), so reqwest/hyper cannot resolve
    ///   the name again at connect time (DNS-rebinding TOCTOU).  TLS SNI and
    ///   the `Host` header stay those of the URL because only DNS is
    ///   overridden;
    /// - a **manual** redirect loop (client redirect following is disabled)
    ///   capped at `policy.import_max_redirects`; every hop is re-resolved,
    ///   re-validated and re-pinned with its own client;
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
        Self::fetch_url_resolving(url, policy, timeout, accept, |target| {
            resolve_and_pin(target, policy).map_err(|reason| OxidowlError::ImportError {
                message: format!("Blocked remote import of {target}: {reason}"),
            })
        })
    }

    /// [`Self::fetch_url_guarded`] with the resolve-and-pin step injected, so
    /// unit tests can drive the whole fetch (client build, request, redirect
    /// loop, byte cap) from a synthetic pin without any DNS lookup.  `resolve`
    /// must return a pin whose addresses have already passed
    /// [`validate_resolved_addrs`].
    #[cfg(feature = "http-imports")]
    fn fetch_url_resolving<F>(
        url: &Url,
        policy: &ImportConfig,
        timeout: std::time::Duration,
        accept: &str,
        resolve: F,
    ) -> Result<(Option<String>, Vec<u8>), OxidowlError>
    where
        F: Fn(&Url) -> Result<ResolvedPin, OxidowlError>,
    {
        let mut current = url.clone();
        let mut hops: u32 = 0;
        loop {
            // Resolve + validate + pin *before* each connection — a redirect
            // from a public URL to 127.0.0.1 or 169.254.169.254 dies here,
            // and a DNS answer that changes between the check and the connect
            // cannot move the connection: the addresses below are the only
            // ones this hop's client is allowed to use.
            //
            // The URL-level guards run here as well (not only inside the
            // injected resolver), so no hop can ever skip the scheme/host/IP
            // gate — only the DNS step itself is injectable for tests.
            check_url_scheme_and_host(&current, policy).map_err(|reason| {
                OxidowlError::ImportError {
                    message: format!("Blocked remote import of {current}: {reason}"),
                }
            })?;
            let pin = resolve(&current)?;
            let builder = reqwest::blocking::Client::builder()
                .timeout(timeout)
                .connect_timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(concat!("oxidowl/", env!("CARGO_PKG_VERSION")));
            let client = pin
                .apply(builder)
                .build()
                .map_err(|e| OxidowlError::ImportError {
                    message: format!("Failed to create HTTP client: {e}"),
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
        let mut seen: HashSet<String> = HashSet::with_capacity(target.axioms().len());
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
        for axiom in source.axioms() {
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

    // ── F7: DNS pinning (DNS-rebinding TOCTOU) ───────────────────────────

    /// Every entry of the blocked-prefix tables is asserted at both
    /// boundaries: the first and last address of the prefix must be *in* it,
    /// the address immediately below and above must be *out* of it.
    #[test]
    fn blocked_prefix_tables_cover_both_boundaries_of_every_range() {
        // The tables must contain exactly the ranges the policy documents.
        let v4: Vec<String> = BLOCKED_IPV4_PREFIXES
            .iter()
            .map(|(net, prefix)| format!("{net}/{prefix}"))
            .collect();
        assert_eq!(
            v4,
            [
                "0.0.0.0/8",
                "100.64.0.0/10",
                "192.0.0.0/24",
                "192.0.2.0/24",
                "192.88.99.0/24",
                "198.18.0.0/15",
                "198.51.100.0/24",
                "203.0.113.0/24",
                "240.0.0.0/4",
            ]
        );
        let v6: Vec<String> = BLOCKED_IPV6_PREFIXES
            .iter()
            .map(|(net, prefix)| format!("{net}/{prefix}"))
            .collect();
        assert_eq!(
            v6,
            [
                "64:ff9b::/96",
                "64:ff9b:1::/48",
                "100::/64",
                "fec0::/10",
                "2001:db8::/32",
                "3fff::/20",
            ]
        );

        for (net, prefix) in BLOCKED_IPV4_PREFIXES {
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << u32::from(32 - prefix)
            };
            let first = u32::from(net);
            let last = first | !mask;
            assert!(ipv4_in_prefix(net, net, prefix), "{net}/{prefix}: first");
            assert!(
                ipv4_in_prefix(Ipv4Addr::from(last), net, prefix),
                "{net}/{prefix}: last"
            );
            if first > 0 {
                assert!(
                    !ipv4_in_prefix(Ipv4Addr::from(first - 1), net, prefix),
                    "{net}/{prefix}: address below must be outside"
                );
            }
            if last < u32::MAX {
                assert!(
                    !ipv4_in_prefix(Ipv4Addr::from(last + 1), net, prefix),
                    "{net}/{prefix}: address above must be outside"
                );
            }
        }

        for (net, prefix) in BLOCKED_IPV6_PREFIXES {
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << u32::from(128 - prefix)
            };
            let first = u128::from(net);
            let last = first | !mask;
            assert!(ipv6_in_prefix(net, net, prefix), "{net}/{prefix}: first");
            assert!(
                ipv6_in_prefix(Ipv6Addr::from(last), net, prefix),
                "{net}/{prefix}: last"
            );
            if first > 0 {
                assert!(
                    !ipv6_in_prefix(Ipv6Addr::from(first - 1), net, prefix),
                    "{net}/{prefix}: address below must be outside"
                );
            }
            if last < u128::MAX {
                assert!(
                    !ipv6_in_prefix(Ipv6Addr::from(last + 1), net, prefix),
                    "{net}/{prefix}: address above must be outside"
                );
            }
        }

        // Global unicast 2000::/3: its own boundaries decide the default-deny
        // rule for everything else.
        let (net, prefix) = GLOBAL_UNICAST_V6;
        assert!(ipv6_in_prefix(
            Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 0),
            net,
            prefix
        ));
        assert!(ipv6_in_prefix(
            Ipv6Addr::new(
                0x3fff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff
            ),
            net,
            prefix
        ));
        assert!(!ipv6_in_prefix(
            Ipv6Addr::new(
                0x1fff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff, 0xffff
            ),
            net,
            prefix
        ));
        assert!(!ipv6_in_prefix(
            Ipv6Addr::new(0x4000, 0, 0, 0, 0, 0, 0, 0),
            net,
            prefix
        ));
    }

    /// The pin must actually reach the reqwest client builders: both the
    /// blocking builder (import fetch / JSON-LD contexts) and the async
    /// builder (ImportResolver) record the host→addresses override that
    /// `DnsResolverWithOverrides` short-circuits at connect time.
    #[test]
    #[cfg(feature = "http-imports")]
    fn resolved_pin_is_recorded_in_both_client_builders() {
        let addrs = [SocketAddr::from(([93, 184, 216, 34], 0))];
        // `new` lower-cases the key exactly as reqwest does.
        let pin = ResolvedPin::new("Example.COM", addrs.to_vec());
        assert_eq!(pin.host(), Some("example.com"));

        let blocking = format!("{:?}", pin.apply(reqwest::blocking::Client::builder()));
        assert!(blocking.contains("example.com"), "{blocking}");
        assert!(blocking.contains("93.184.216.34"), "{blocking}");

        let asynchronous = format!("{:?}", pin.apply(reqwest::Client::builder()));
        assert!(asynchronous.contains("example.com"), "{asynchronous}");
        assert!(asynchronous.contains("93.184.216.34"), "{asynchronous}");

        // An IP-literal pin carries no override: hyper connects to a literal
        // without consulting the resolver at all.
        let literal = ResolvedPin {
            host: None,
            addrs: vec![SocketAddr::from(([93, 184, 216, 34], 0))],
        };
        let unpinned = format!("{:?}", literal.apply(reqwest::blocking::Client::builder()));
        assert!(
            !unpinned.contains("dns_overrides"),
            "an IP literal must not register a DNS override: {unpinned}"
        );
    }

    /// End-to-end proof that the pin is load-bearing: the target host does
    /// **not resolve** (`.test` is a reserved, non-resolvable TLD), yet the
    /// guarded fetch succeeds because the client is pinned to the loopback
    /// server — i.e. no DNS lookup happens at connect time, so a second
    /// (attacker) answer cannot re-point the connection.  Loopback only: no
    /// external network, no external DNS.
    #[test]
    #[cfg(feature = "http-imports")]
    fn pinned_fetch_connects_without_a_dns_lookup() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback bind");
        let port = listener.local_addr().expect("local addr").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            // Read the request head before answering.
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = stream.read(&mut buf).expect("read request");
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            assert!(
                request.starts_with(b"GET /onto "),
                "unexpected request head: {:?}",
                String::from_utf8_lossy(&request)
            );
            let body = b"pinned";
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .expect("write response head");
            stream.write_all(body).expect("write response body");
        });

        let url = Url::parse(&format!("http://oxidowl-rebind.test:{port}/onto")).expect("url");
        let policy = ImportConfig::default();
        let pin = ResolvedPin::new(
            "oxidowl-rebind.test",
            vec![SocketAddr::from(([127, 0, 0, 1], port))],
        );
        let (_content_type, bytes) = ImportManager::fetch_url_resolving(
            &url,
            &policy,
            std::time::Duration::from_secs(10),
            "*/*",
            |_| Ok(pin.clone()),
        )
        .expect("the pinned address must be used without any DNS lookup");
        assert_eq!(bytes, b"pinned");
        server.join().expect("loopback server thread");
    }

    /// The URL-level gate runs even when the DNS step is injected: a blocked
    /// IP-literal target cannot be fetched through the internal fetch, no
    /// matter what pin the caller supplies.
    #[test]
    #[cfg(feature = "http-imports")]
    fn injected_resolver_still_gates_blocked_targets() {
        let url = Url::parse("http://169.254.169.254/latest/meta-data/").expect("url");
        let policy = ImportConfig::default();
        let err = ImportManager::fetch_url_resolving(
            &url,
            &policy,
            std::time::Duration::from_secs(1),
            "*/*",
            |_| {
                Ok(ResolvedPin::new(
                    "169.254.169.254",
                    vec![SocketAddr::from(([169, 254, 169, 254], 80))],
                ))
            },
        )
        .expect_err("the metadata endpoint must be rejected before any connection");
        assert!(
            err.to_string().contains("blocked"),
            "unexpected error: {err}"
        );
    }
}

// Re-export the additional resolver module
pub mod resolver;
pub use resolver::{ImportResolver, ImportResolverConfig, ImportedOntology, ResolvedImport};
