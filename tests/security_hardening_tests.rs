//! Security hardening regression tests (remediation S1a + F7 + F8).
//!
//! Covers the import/SSRF policy (F-01), the `file://`/local-import
//! confinement decision (F-08), decompression-bomb caps (F-09), the JSON-LD
//! response byte cap (F-10, logic shared with the HTTP cap), the Manchester
//! recursion-depth guard (F-04) and the F7 residuals (DNS-rebinding pinning,
//! the complete IP classifier, the guarded JSON-LD remote-context loader) —
//! all red-before / green-after.
//!
//! Rules honoured by this suite:
//! - **zero network I/O**: every policy test uses IP literals or blocked
//!   hostnames, or exercises the scheme/redirect/pin logic that runs *before*
//!   any DNS query or socket (the one loopback socket used to prove the pin
//!   lives in `src/import/mod.rs` unit tests, not here);
//! - **no real files outside `tempfile::tempdir()`**: every confinement test
//!   creates its root/inside/outside fixtures inside a fresh temp directory;
//! - no existing behaviour is weakened: `file://`/local imports keep working
//!   under the default posture (and under a configured root) and moderate
//!   Manchester nesting keeps parsing.

use oxidowl::config::{ImportConfig, ReasonerConfig};
use oxidowl::import::{
    ImportError, ImportManager, ImportManagerConfig, ImportResolver, ImportResolverConfig,
    check_url_scheme_and_host, confine_local_path, increment_redirect_hops, is_blocked_hostname,
    is_ip_addr_blocked, resolve_and_pin, resolve_redirect_target, validate_resolved_addrs,
};
use oxidowl::ontology::*;
use oxidowl::parsers::MAX_DECOMPRESSED_BYTES;
use oxidowl::parsers::rio::jsonld::JsonLdParser;
use oxidowl::parsers::{ManchesterParser, read_capped_bytes};
use oxidowl::{
    FileDocumentSource, GzipStringDocumentSource, LoaderConfig, MissingImportStrategy,
    OntologyDocumentSource, OntologyLoader, OntologyManager,
};
use std::io::Cursor;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use url::Url;

// ═══════════════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════════════

/// An ontology declaring a single `owl:imports` annotation.
fn ontology_importing(import_iri: &str) -> Ontology {
    let mut onto = Ontology::new();
    onto.set_iri(IRI::new("http://example.org/importing"));
    onto.annotations.push(Annotation::new(
        AnnotationProperty {
            iri: IRI::new("http://www.w3.org/2002/07/owl#imports"),
        },
        AnnotationValue::IRI(IRI::new(import_iri)),
        vec![],
    ));
    onto
}

/// The recorded skip/failure reason of the first resolution result.
fn recorded_reason(results: &[oxidowl::import::ImportResolutionResult]) -> String {
    results
        .iter()
        .flat_map(|r| &r.errors)
        .find_map(|e| match e {
            ImportError::ResolutionFailed { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .expect("a resolution failure reason must be recorded")
}

fn gzip_encode(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(data).expect("gzip write");
    encoder.finish().expect("gzip finish")
}

// ═══════════════════════════════════════════════════════════════════════════
// 1. IP classifier — every blocked range, and public addresses unaffected
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn ip_classifier_blocks_loopback_private_linklocal_ula_unspecified_multicast() {
    let blocked = [
        // IPv4 loopback
        "127.0.0.1",
        "127.1.2.3",
        // RFC1918 private
        "10.0.0.1",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.0.1",
        "192.168.255.255",
        // link-local / cloud metadata
        "169.254.0.1",
        "169.254.169.254",
        // unspecified + broadcast + multicast
        "0.0.0.0",
        "255.255.255.255",
        "224.0.0.1",
        "239.255.255.250",
        // IPv6 loopback / unspecified / link-local / ULA / multicast
        "::1",
        "::",
        "fe80::1",
        "fc00::1",
        "fd12:3456:789a::1",
        "ff02::1",
        // IPv4-mapped / compatible IPv6 carrying blocked IPv4
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
    ];
    for addr in blocked {
        let ip: IpAddr = addr.parse().expect("valid test address");
        assert!(is_ip_addr_blocked(ip), "{addr} must be blocked");
    }
}

#[test]
fn ip_classifier_allows_public_addresses() {
    let allowed = [
        "8.8.8.8",
        "1.1.1.1",
        "93.184.216.34",
        "172.15.255.255",  // just below 172.16/12
        "172.32.0.1",      // just above 172.16/12
        "172.15.0.1",      // outside the RFC1918 block
        "11.0.0.1",        // outside 10/8
        "169.253.255.255", // just below 169.254/16
        "2001:4860:4860::8888",
        "2606:4700::1111",
        "::ffff:8.8.8.8", // IPv4-mapped public address stays allowed
    ];
    for addr in allowed {
        let ip: IpAddr = addr.parse().expect("valid test address");
        assert!(!is_ip_addr_blocked(ip), "{addr} must NOT be blocked");
    }
}

/// F7 — the classifier must cover **every** non-global range from IANA's
/// special-purpose registries, at both boundaries of each prefix (R-S1a-2).
#[test]
fn ip_classifier_blocks_every_non_global_range_at_both_boundaries() {
    let blocked = [
        // 0.0.0.0/8 "this network" — the whole /8, not just 0.0.0.0
        "0.0.0.1",
        "0.1.2.3",
        "0.255.255.255",
        // CGNAT 100.64.0.0/10 (RFC 6598)
        "100.64.0.0",
        "100.100.100.100",
        "100.127.255.255",
        // 192.0.0.0/24 IETF protocol assignments
        "192.0.0.0",
        "192.0.0.255",
        // TEST-NET-1/2/3 documentation ranges (RFC 5737)
        "192.0.2.0",
        "192.0.2.255",
        "198.51.100.0",
        "198.51.100.255",
        "203.0.113.0",
        "203.0.113.255",
        // 192.88.99.0/24 deprecated 6to4 relay anycast (RFC 7526)
        "192.88.99.1",
        // benchmarking 198.18.0.0/15 (RFC 2544)
        "198.18.0.0",
        "198.18.1.1",
        "198.19.255.255",
        // reserved 240.0.0.0/4 (includes the broadcast address)
        "240.0.0.0",
        "255.255.255.254",
        "255.255.255.255",
        // NAT64 64:ff9b::/96 (RFC 6052) — embeds an arbitrary IPv4 target
        "64:ff9b::127.0.0.1",
        "64:ff9b::169.254.169.254",
        "64:ff9b::ffff:ffff",
        // NAT64 local-use 64:ff9b:1::/48 (RFC 8215)
        "64:ff9b:1::1",
        // discard-only 100::/64 (RFC 6666)
        "100::1",
        "100::ffff:ffff:ffff:ffff",
        // deprecated site-local fec0::/10
        "fec0::1",
        "feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        // documentation 2001:db8::/32 (RFC 3849) and 3fff::/20 (RFC 9637)
        "2001:db8::1",
        "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff",
        "3fff::1",
        "3fff:0fff:ffff:ffff:ffff:ffff:ffff:ffff",
        // every remaining non-global IPv6 range (default-deny outside 2000::/3)
        "4000::1",
        "fe7f::1",
        "ff05::1",
    ];
    for addr in blocked {
        let ip: IpAddr = addr.parse().expect("valid test address");
        assert!(is_ip_addr_blocked(ip), "{addr} must be blocked");
    }

    // …and the address just outside each prefix must stay reachable.
    let allowed = [
        "1.0.0.0",                                 // just above 0.0.0.0/8
        "100.63.255.255",                          // just below 100.64.0.0/10
        "100.128.0.0",                             // just above 100.64.0.0/10
        "192.0.1.255",                             // just above 192.0.0.0/24
        "192.0.3.0",                               // just above 192.0.2.0/24
        "198.51.99.255",                           // just below 198.51.100.0/24
        "198.51.101.0",                            // just above 198.51.100.0/24
        "203.0.112.255",                           // just below 203.0.113.0/24
        "203.0.114.0",                             // just above 203.0.113.0/24
        "192.88.98.255",                           // just below 192.88.99.0/24
        "192.88.100.0",                            // just above 192.88.99.0/24
        "198.17.255.255",                          // just below 198.18.0.0/15
        "198.20.0.0",                              // just above 198.19.255.255
        "2001:db7::1",                             // just below 2001:db8::/32
        "2001:db9::1",                             // just above 2001:db8::/32
        "3ffe:ffff:ffff:ffff:ffff:ffff:ffff:ffff", // just below 3fff::/20
        "2000::1",                                 // first address of global unicast 2000::/3
        "3fff:1000::1",                            // just above 3fff::/20, still in 2000::/3
    ];
    for addr in allowed {
        let ip: IpAddr = addr.parse().expect("valid test address");
        assert!(!is_ip_addr_blocked(ip), "{addr} must NOT be blocked");
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 2. Hostname blocklist (no DNS involved)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn hostname_blocklist_rejects_local_names() {
    for host in [
        "localhost",
        "LOCALHOST",
        "localhost.", // trailing root dot
        "a.localhost",
        "dev.localhost",
        "printer.local",
        "foo.bar.local",
        "metadata.google.internal",
        "svc.internal",
    ] {
        assert!(is_blocked_hostname(host), "'{host}' must be blocked");
    }
    for host in ["example.com", "ontology.example.org", "db.corp.example"] {
        assert!(!is_blocked_hostname(host), "'{host}' must NOT be blocked");
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 3. Scheme policy (pure logic — no network)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn scheme_policy_rejects_non_http_and_non_allowed_schemes() {
    let policy = ImportConfig::default();

    for url in [
        "ftp://example.com/x",
        "file:///etc/passwd",
        "data:text/plain,x",
    ] {
        let parsed = Url::parse(url).expect("valid test URL");
        let err = check_url_scheme_and_host(&parsed, &policy)
            .expect_err(&format!("{url} must be rejected"));
        assert!(err.contains("not an allowed network scheme"), "{err}");
    }

    // Default allowlist accepts https/http (host/IP checked separately)…
    let https = Url::parse("https://example.com/onto").unwrap();
    check_url_scheme_and_host(&https, &policy).expect("https must pass the scheme check");
    // …but a tightened allowlist rejects plain http.
    let strict = ImportConfig {
        import_allowed_schemes: vec!["https".to_string()],
        ..ImportConfig::default()
    };
    let http = Url::parse("http://example.com/onto").unwrap();
    let err = check_url_scheme_and_host(&http, &strict)
        .expect_err("http must be rejected when only https is allowed");
    assert!(
        err.contains("not listed in import_allowed_schemes"),
        "{err}"
    );

    // IP-literal hosts are validated inline (no DNS): metadata endpoint dies
    // here even before any connection.
    let metadata = Url::parse("http://169.254.169.254/latest/meta-data/").unwrap();
    let err = check_url_scheme_and_host(&metadata, &policy)
        .expect_err("cloud metadata endpoint must be rejected");
    assert!(err.contains("blocked"), "{err}");
}

// ═══════════════════════════════════════════════════════════════════════════
// 4. Redirect logic (pure logic — no network): every hop re-validated
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn redirect_targets_are_revalidated_against_the_policy() {
    let policy = ImportConfig::default();
    let current = Url::parse("https://public.example.org/onto").unwrap();

    // A public URL must not be allowed to bounce to local/private targets.
    for evil in [
        "http://127.0.0.1:1/x",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.1/x",
        "http://192.168.1.1/x",
        "http://localhost/x",
        "http://metadata.google.internal/x",
        "http://[::1]:1/x",
        "https://other.example.org/ok", // sanity: public target is fine
    ] {
        let target = resolve_redirect_target(&current, evil, &policy);
        if evil == "https://other.example.org/ok" {
            let next = target.expect("public redirect target must be allowed");
            assert_eq!(next.as_str(), evil);
        } else {
            let err = target.expect_err(&format!("redirect to {evil} must be rejected"));
            assert!(
                err.contains("blocked") || err.contains("not an allowed"),
                "{err}"
            );
        }
    }

    // Relative redirects resolve and pass the scheme/host check.
    let rel = resolve_redirect_target(&current, "/child", &policy).expect("relative redirect");
    assert_eq!(rel.as_str(), "https://public.example.org/child");

    // Non-http(s) redirect targets are rejected outright.
    let err = resolve_redirect_target(&current, "file:///etc/passwd", &policy)
        .expect_err("file redirect must be rejected");
    assert!(err.contains("not an allowed network scheme"), "{err}");
}

#[test]
fn redirect_hop_budget_is_enforced() {
    let policy = ImportConfig::default(); // import_max_redirects = 3
    let mut hops = 0u32;
    for _ in 0..3 {
        hops = increment_redirect_hops(hops, &policy).expect("3 redirects allowed");
    }
    assert_eq!(hops, 3);
    let err = increment_redirect_hops(hops, &policy).expect_err("4th redirect must be rejected");
    assert!(err.contains("redirect limit of 3 exceeded"), "{err}");

    let none = ImportConfig {
        import_max_redirects: 0,
        ..ImportConfig::default()
    };
    increment_redirect_hops(0, &none).expect_err("any redirect must be rejected when cap is 0");
}

// ═══════════════════════════════════════════════════════════════════════════
// 5. Streaming byte cap (shared by HTTP responses and decompression)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn byte_cap_aborts_past_the_limit_and_allows_the_boundary() {
    // Exactly at the cap: OK.
    let ok = read_capped_bytes(Cursor::new(vec![7u8; 1024]), 1024, "test body")
        .expect("body of exactly max bytes must be accepted");
    assert_eq!(ok.len(), 1024);

    // One byte over: rejected with a clear message.
    let err = read_capped_bytes(Cursor::new(vec![7u8; 1025]), 1024, "test body")
        .expect_err("body over the cap must be rejected");
    assert!(
        err.to_string().contains("exceeds the 1024-byte limit"),
        "{err}"
    );

    // Empty body at a zero cap still works (nothing was read).
    read_capped_bytes(Cursor::new(Vec::<u8>::new()), 0, "test body")
        .expect("empty body must be accepted even at cap 0");
}

// ═══════════════════════════════════════════════════════════════════════════
// 6. Config: serde defaults + backward-compatible parsing (F-01 switches)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn import_policy_defaults_to_deny_and_parses_backward_compatibly() {
    // A legacy config with no `[import]` section keeps loading and yields the
    // default-deny policy.
    let legacy: ReasonerConfig =
        toml::from_str("[reasoning]\ntableau_algorithm = \"Traditional\"\n")
            .expect("legacy config without [import] must still parse");
    assert_eq!(legacy.import, ImportConfig::default());
    assert!(
        !legacy.import.allow_remote_imports,
        "remote imports must default to DENIED"
    );
    assert!(!ReasonerConfig::default().import.allow_remote_imports);

    // Explicit opt-in; unspecified keys keep their defaults.
    let opt_in: ReasonerConfig =
        toml::from_str("[import]\nallow_remote_imports = true\nimport_max_redirects = 5\n")
            .expect("[import] section must parse");
    assert!(opt_in.import.allow_remote_imports);
    assert_eq!(opt_in.import.import_max_redirects, 5);
    assert_eq!(opt_in.import.import_timeout_secs, 30);
    assert_eq!(opt_in.import.import_max_bytes, 16 * 1024 * 1024);
    assert_eq!(
        opt_in.import.import_allowed_schemes,
        vec!["https".to_string(), "http".to_string()]
    );

    // Documented defaults used by the guards.
    let default = ImportConfig::default();
    assert_eq!(default.import_timeout_secs, 30);
    assert_eq!(default.import_max_redirects, 3);
    assert!(!default.import_allowed_schemes.iter().any(|s| s == "file"));
}

// ═══════════════════════════════════════════════════════════════════════════
// 7. Default deny remote (requirement 1): no socket, warning + reason recorded
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn default_policy_skips_remote_import_and_records_the_reason() {
    let mut onto = ontology_importing("http://127.0.0.1:1/x");
    let axioms_before = onto.axioms().len();

    let manager = ImportManager::with_defaults(); // default ImportManagerConfig
    let results = manager
        .resolve_imports_recursive(&mut onto)
        .expect("best-effort load must succeed although the remote import is skipped");

    assert_eq!(results.len(), 1, "one import -> one result");
    let reason = recorded_reason(&results);
    assert!(
        reason.contains("remote imports are disabled by default"),
        "skip reason must name the policy denial, got: {reason}"
    );
    assert_eq!(
        onto.axioms().len(),
        axioms_before,
        "nothing may be merged from a skipped import"
    );
}

#[test]
fn reasoner_load_ontology_succeeds_with_remote_import_skipped() {
    let mut reasoner =
        oxidowl::Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    let onto = ontology_importing("http://127.0.0.1:1/x");

    // The load itself must not fail because a remote import was skipped.
    reasoner
        .load_ontology(onto)
        .expect("load must succeed with the denied remote import skipped");
}

#[test]
fn file_imports_keep_working_while_remote_is_denied() {
    let dir = tempfile::tempdir().expect("tempdir");
    let child_path = dir.path().join("child.ttl");
    std::fs::write(
        &child_path,
        "@prefix ex: <http://example.org/> .\n\
         @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
         <http://example.org/child> a owl:Ontology .\n\
         ex:Child a owl:Class .\n",
    )
    .expect("write child ontology");

    let mut onto = ontology_importing(&format!("file://{}", child_path.display()));
    let axioms_before = onto.axioms().len();

    let manager = ImportManager::with_defaults(); // default-deny remote
    let results = manager
        .resolve_imports_recursive(&mut onto)
        .expect("file import must resolve under the default policy");
    assert!(
        results[0].errors.is_empty(),
        "file:// import must resolve, got: {:?}",
        results[0].errors
    );
    assert!(
        onto.axioms().len() > axioms_before,
        "imported axioms must be merged from the file import"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 8. Opt-in + SSRF guards (requirements 2 & 3): enabled, but still filtered
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn opted_in_remote_imports_still_reject_private_loopback_and_local_hosts() {
    let targets = [
        "http://169.254.169.254/latest/meta-data/", // cloud metadata
        "http://127.0.0.1:1/x",                     // loopback
        "http://10.1.2.3/x",                        // RFC1918
        "http://192.168.1.1/x",                     // RFC1918
        "http://[::1]:1/x",                         // IPv6 loopback
        "http://localhost:9/x",                     // loopback by name
        "http://service.internal/x",                // internal by name
        // F7 — the completed classifier (opt-in must not open these either)
        "http://0.0.0.1/x",       // 0.0.0.0/8
        "http://100.64.0.1/x",    // CGNAT 100.64.0.0/10
        "http://192.0.2.1/x",     // TEST-NET-1 documentation
        "http://198.18.0.1/x",    // benchmarking 198.18.0.0/15
        "http://[fec0::1]/x",     // deprecated site-local
        "http://[64:ff9b::1]/x",  // NAT64 (embeds 0.0.0.1)
        "http://[2001:db8::1]/x", // documentation
    ];

    for target in targets {
        let mut onto = ontology_importing(target);
        let manager = ImportManager::new(ImportManagerConfig {
            // The explicit opt-in required by requirement 2 …
            import_policy: ImportConfig {
                allow_remote_imports: true,
                ..ImportConfig::default()
            },
            ..ImportManagerConfig::default()
        });
        // … must still be subject to every SSRF guard (requirement 3).
        let results = manager
            .resolve_imports_recursive(&mut onto)
            .unwrap_or_else(|e| panic!("best-effort resolution must not fail for {target}: {e}"));
        let reason = recorded_reason(&results);
        assert!(
            reason.contains("blocked"),
            "{target} must be rejected by an IP/hostname guard, got: {reason}"
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 9. ImportResolver: default-deny + guarded opt-in (requirement 3/4)
// ═══════════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn import_resolver_denies_remote_fetches_by_default() {
    let resolver = ImportResolver::new();
    let err = resolver
        .resolve_import("http://127.0.0.1:1/x", None)
        .await
        .expect_err("remote import must be denied by default");
    assert!(
        err.to_string().contains("Remote imports disabled"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn import_resolver_opt_in_still_rejects_metadata_endpoint() {
    let resolver = ImportResolver::new().with_config(ImportResolverConfig {
        allow_remote: true, // explicit opt-in
        ..ImportResolverConfig::default()
    });
    for target in [
        "http://169.254.169.254/latest/meta-data/",
        "http://127.0.0.1:1/x",
        "http://100.64.0.1/x",    // CGNAT (F7)
        "http://[fec0::1]/x",     // site-local (F7)
        "http://[64:ff9b::1]/x",  // NAT64 (F7)
        "http://[2001:db8::1]/x", // documentation (F7)
    ] {
        let err = resolver
            .load_with_imports(target, None)
            .await
            .expect_err(&format!(
                "{target} must be rejected even when remote is enabled"
            ));
        assert!(err.to_string().contains("blocked"), "{target}: {err}");
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 10. Decompression bomb caps (F-09): gzip + xz stop at the configured max
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn gzip_bomb_is_capped_at_max_decompressed_bytes() {
    // ~65 MiB of zeros compresses to a few hundred KB — a classic bomb.
    let bomb = gzip_encode(&vec![0u8; MAX_DECOMPRESSED_BYTES as usize + 1024 * 1024]);

    // Low-level cap logic on the decompressed stream.
    let mut decoder = flate2::read::GzDecoder::new(&bomb[..]);
    let err = read_capped_bytes(&mut decoder, MAX_DECOMPRESSED_BYTES, "gzip decompression")
        .expect_err("decompression past the cap must fail");
    assert!(err.to_string().contains("exceeds"), "{err}");

    // End-to-end through the document source used by the manager.
    let mut source = GzipStringDocumentSource::new(bomb, IRI::new("urn:test:gzip-bomb"));
    let err = source
        .read_to_string()
        .expect_err("gzip bomb must be rejected");
    assert!(err.to_string().contains("exceeds"), "{err}");
}

#[test]
fn xz_bomb_is_capped_at_max_decompressed_bytes() {
    use std::io::Write;

    let payload = vec![0u8; MAX_DECOMPRESSED_BYTES as usize + 1024 * 1024];
    let mut encoder = xz2::write::XzEncoder::new(Vec::new(), 1); // preset 1 = fast
    encoder.write_all(&payload).expect("xz write");
    let compressed = encoder.finish().expect("xz finish");

    let file = tempfile::NamedTempFile::new().expect("temp file");
    std::fs::write(file.path(), compressed).expect("write xz file");

    let err = oxidowl::parsers::load_xz_to_string(file.path())
        .expect_err("xz bomb must be rejected with a clear error");
    assert!(err.to_string().contains("exceeds"), "{err}");
}

// ═══════════════════════════════════════════════════════════════════════════
// 11. Manchester recursion depth (F-04): Err in bounded time, no abort
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn manchester_deeply_nested_input_returns_err_without_crashing() {
    let parser = ManchesterParser::default();

    // ~100k nested parentheses (the REST/OWLlink DoS shape).
    let deep = format!("{}A{}", "(".repeat(100_000), ")".repeat(100_000));
    let started = std::time::Instant::now();
    let err = parser
        .parse_class_expression(&deep)
        .expect_err("100k-deep nesting must be rejected with Err");
    assert!(
        err.to_string().contains("nests deeper than"),
        "unexpected error: {err}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "rejection must happen in bounded time, took {:?}",
        started.elapsed()
    );

    // Same guard for `not` chains.
    let nots = format!("{}A", "not ".repeat(5_000));
    parser
        .parse_class_expression(&nots)
        .expect_err("deep `not` chain must be rejected");

    // Sanity: moderate nesting still parses (guard must not over-trigger).
    let fine = format!("{}Person{}", "(".repeat(64), ")".repeat(64));
    parser
        .parse_class_expression(&fine)
        .expect("64-deep nesting must still parse");

    // Unbalanced input must not panic the depth bookkeeping.
    let _ = parser.parse_class_expression("A) and (B");
}

// ═══════════════════════════════════════════════════════════════════════════
// 12. F7 — DNS pinning helper (zero network: IP literals + blocklists only)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn resolve_and_pin_gates_targets_before_any_dns_query() {
    let policy = ImportConfig::default();

    // Everything here dies in the scheme/host/IP gate — no `to_socket_addrs`
    // call is ever reached, so the suite stays network-free.
    for target in [
        "http://127.0.0.1/x",                       // loopback
        "http://169.254.169.254/latest/meta-data/", // cloud metadata
        "http://0.0.0.1/x",                         // 0.0.0.0/8
        "http://100.64.0.1/x",                      // CGNAT
        "http://192.0.2.1/x",                       // TEST-NET-1
        "http://198.18.0.1/x",                      // benchmarking
        "http://[fec0::1]/x",                       // site-local
        "http://[64:ff9b::1]/x",                    // NAT64 (embeds 0.0.0.1)
        "http://[2001:db8::1]/x",                   // documentation
        "http://[::1]/x",                           // IPv6 loopback
        "http://localhost/x",                       // loopback by name
        "http://metadata.google.internal/x",        // metadata alias
        "file:///etc/passwd",                       // local scheme
        "ftp://example.com/x",                      // non-http scheme
    ] {
        let url = Url::parse(target).expect("valid test URL");
        let err = resolve_and_pin(&url, &policy)
            .expect_err(&format!("{target} must be rejected before DNS"));
        assert!(
            err.contains("blocked") || err.contains("not an allowed"),
            "{target}: {err}"
        );
    }

    // A public IP literal passes with no DNS at all: the pin reports the
    // literal itself (hyper connects to an IP literal without consulting the
    // resolver, so there is nothing to override).
    let url = Url::parse("https://93.184.216.34/onto").expect("valid URL");
    let pin = resolve_and_pin(&url, &policy).expect("public IP literal must be allowed");
    assert_eq!(pin.host(), None, "an IP literal needs no DNS override");
    assert_eq!(
        pin.addrs(),
        &[SocketAddr::from(([93, 184, 216, 34], 0))],
        "the validated address must be carried in the pin"
    );

    // …and the port is normalized to 0 (the URL's port always wins — see
    // hyper-util's `set_port`), while the host key is lower-cased exactly as
    // reqwest does when it registers the override.
    let url = Url::parse("https://93.184.216.34:8443/onto").expect("valid URL");
    let pin = resolve_and_pin(&url, &policy).expect("public IP literal must be allowed");
    assert_eq!(pin.addrs()[0].port(), 0);
}

#[test]
fn validated_pin_rejects_any_blocked_address_and_an_empty_set() {
    let public_v4 = SocketAddr::from(([93, 184, 216, 34], 0));
    let public_v6: SocketAddr = "[2606:4700::1111]:0".parse().expect("valid address");

    // An all-public set passes untouched.
    validate_resolved_addrs("example.org", &[public_v4, public_v6])
        .expect("a public address set must be accepted");

    // One poisoned address poisons the whole set (a rebinding answer that
    // slips in a loopback/metadata address must fail the pin).
    for (label, poisoned) in [
        ("loopback", "127.0.0.1:0"),
        ("metadata", "169.254.169.254:0"),
        ("cgnat", "100.64.0.1:0"),
        ("documentation", "192.0.2.1:0"),
        ("reserved", "240.0.0.1:0"),
        ("v6-loopback", "[::1]:0"),
        ("v6-site-local", "[fec0::1]:0"),
        ("v6-nat64", "[64:ff9b::1]:0"),
        ("v6-documentation", "[2001:db8::1]:0"),
        ("v6-non-global", "[4000::1]:0"),
    ] {
        let poisoned: SocketAddr = poisoned.parse().expect("valid address");
        let err = validate_resolved_addrs("rebind.example", &[public_v4, poisoned])
            .expect_err(&format!("the {label} address must poison the pin"));
        assert!(err.contains("blocked"), "{label}: {err}");
    }

    // Fail-closed: a host that resolves to nothing is refused rather than
    // silently skipped.
    let err = validate_resolved_addrs("empty.example", &[])
        .expect_err("an empty address set must be refused");
    assert!(err.contains("no addresses"), "{err}");
}

// ═══════════════════════════════════════════════════════════════════════════
// 13. F7 — JSON-LD remote @context goes through the guarded import fetch
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn json_ld_remote_context_to_local_targets_is_rejected_when_opted_in() {
    // Opting in with `with_remote_contexts(true)` must NOT weaken the guards:
    // the loader is now `ImportManager::fetch_url_guarded`, so every target
    // below is rejected by the scheme/host/IP gate *before* any socket (and
    // before any DNS query — they are IP literals or blocklisted names).
    for ctx in [
        "http://127.0.0.1/ctx.jsonld",
        "http://169.254.169.254/latest/meta-data/",
        "http://0.0.0.1/ctx.jsonld",
        "http://100.64.0.1/ctx.jsonld",
        "http://192.0.2.1/ctx.jsonld",
        "http://localhost/ctx.jsonld",
        "http://metadata.google.internal/ctx.jsonld",
        "http://[::1]/ctx.jsonld",
        "http://[fec0::1]/ctx.jsonld",
        "http://[64:ff9b::1]/ctx.jsonld",
        "http://[2001:db8::1]/ctx.jsonld",
        "ftp://example.org/ctx.jsonld",
    ] {
        let doc = format!(r#"{{"@context":"{ctx}","@id":"http://example.org/a"}}"#);
        let err = JsonLdParser::new()
            .with_remote_contexts(true)
            .parse(&doc)
            .expect_err(&format!("{ctx} must be rejected by the import guards"));
        let msg = err.to_string();
        assert!(
            msg.contains("blocked") || msg.contains("not an allowed"),
            "{ctx}: {msg}"
        );
    }
}

#[test]
fn json_ld_public_remote_context_still_requires_the_opt_in_flag() {
    // A *public* context URL is reachable only through the explicit opt-in:
    // with the default parser no document loader is installed at all, so the
    // parse fails immediately with a clear error and no HTTP request is made
    // (zero-network property of this suite).  With the opt-in set the same
    // document would be fetched through the guarded path — which is exactly
    // what the flag is for, and cannot be asserted here without a network.
    let doc = r#"{"@context":"https://example.org/remote.jsonld","@id":"http://example.org/a"}"#;
    let err = JsonLdParser::new()
        .parse(doc)
        .expect_err("a public remote context must be gated by the opt-in flag");
    let msg = err.to_string().to_lowercase();
    assert!(
        msg.contains("remote context") || msg.contains("load document"),
        "the error must clearly name the remote-context problem, got: {msg}"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 14. F8 — local-path confinement (`[import] local_root`)
// ═══════════════════════════════════════════════════════════════════════════

/// The child ontology body shared by the confinement fixtures.
const CONFINED_CHILD_TTL: &str = "@prefix ex: <http://example.org/> .\n\
     @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
     <http://example.org/child> a owl:Ontology .\n\
     ex:Child a owl:Class .\n";

/// Fixtures for the F8 confinement tests — **everything lives inside a fresh
/// `tempfile::tempdir()`**, never a real system path:
///
/// ```text
/// <tmp>/root/child.ttl        ← `inside`  (under the root)
/// <tmp>/outside.ttl           ← `outside` (absolute, outside the root)
/// <tmp>/root-evil/child.ttl   ← `sibling` (shares the root's name as a
///                                            *string* prefix only)
/// ```
struct LocalRootFixture {
    /// Kept alive for the duration of the test (dropped → temp dir removed).
    _dir: tempfile::TempDir,
    root: PathBuf,
    inside: PathBuf,
    outside: PathBuf,
    sibling: PathBuf,
}

impl LocalRootFixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("root");
        std::fs::create_dir(&root).expect("create root");
        let inside = root.join("child.ttl");
        std::fs::write(&inside, CONFINED_CHILD_TTL).expect("write in-root child");

        let outside = dir.path().join("outside.ttl");
        std::fs::write(&outside, CONFINED_CHILD_TTL).expect("write outside child");

        let root_evil = dir.path().join("root-evil");
        std::fs::create_dir(&root_evil).expect("create sibling dir");
        let sibling = root_evil.join("child.ttl");
        std::fs::write(&sibling, CONFINED_CHILD_TTL).expect("write sibling child");

        Self {
            _dir: dir,
            root,
            inside,
            outside,
            sibling,
        }
    }

    /// An `ImportManager` whose import policy confines local reads to this
    /// fixture's root (service posture).
    fn confined_manager(&self) -> ImportManager {
        ImportManager::new(ImportManagerConfig {
            import_policy: ImportConfig {
                local_root: Some(self.root.clone()),
                ..ImportConfig::default()
            },
            ..ImportManagerConfig::default()
        })
    }

    /// The `file://` IRI of one of this fixture's paths.
    fn file_iri(&self, path: &Path) -> String {
        format!("file://{}", path.display())
    }
}

#[test]
fn confine_local_path_is_a_noop_by_default_and_enforces_the_root_when_set() {
    // Default posture (local-CLI trust): nothing is resolved and nothing is
    // rejected — proven with a path that does not even exist, so no
    // canonicalization can be happening either.
    confine_local_path(Path::new("/definitely/not/a/real/file.owl"), None)
        .expect("an unset local_root must never reject a local path");

    let fx = LocalRootFixture::new();

    // Under the root: allowed (both sides are canonicalized, so the temp
    // dir's platform symlink — /var -> /private/var on macOS — is fine).
    confine_local_path(&fx.inside, Some(fx.root.as_path()))
        .expect("an in-root path must be allowed");
    confine_local_path(&fx.root, Some(fx.root.as_path())).expect("the root is inside itself");

    // Absolute path outside: rejected with a clear, greppable reason.
    let err = confine_local_path(&fx.outside, Some(fx.root.as_path()))
        .expect_err("an absolute path outside the root must be rejected");
    assert!(err.contains("outside the configured import root"), "{err}");

    // `..` escape: canonicalized away, then rejected.
    let dotted = fx.root.join("../outside.ttl");
    let err = confine_local_path(&dotted, Some(fx.root.as_path()))
        .expect_err("a `..` escape must be rejected");
    assert!(err.contains("outside the configured import root"), "{err}");

    // A sibling directory that shares the root's name as a *string* prefix
    // (`root-evil` vs `root`): matching must be component-wise.
    let err = confine_local_path(&fx.sibling, Some(fx.root.as_path()))
        .expect_err("a string-prefix sibling must not match the root");
    assert!(err.contains("outside the configured import root"), "{err}");

    // Fail-closed when the candidate cannot be canonicalized …
    let err = confine_local_path(&fx.root.join("missing.ttl"), Some(fx.root.as_path()))
        .expect_err("an unresolvable candidate must be refused");
    assert!(err.contains("cannot validate local path"), "{err}");

    // … and when the configured root itself cannot be.
    let missing_root = fx._dir.path().join("nope");
    let err = confine_local_path(&fx.inside, Some(missing_root.as_path()))
        .expect_err("an unresolvable root must be refused");
    assert!(
        err.contains("cannot canonicalize the configured import root"),
        "{err}"
    );
}

#[test]
fn local_root_confines_import_manager_file_resolution() {
    let fx = LocalRootFixture::new();
    let manager = fx.confined_manager();

    // 1. `file://` **under** the root keeps working and merging (requirement 4).
    let mut onto = ontology_importing(&fx.file_iri(&fx.inside));
    let before = onto.axioms().len();
    let results = manager
        .resolve_imports_recursive(&mut onto)
        .expect("an in-root file import must resolve");
    assert!(
        results[0].errors.is_empty(),
        "the in-root import must succeed, got: {:?}",
        results[0].errors
    );
    assert!(
        onto.axioms().len() > before,
        "axioms must be merged from the in-root import"
    );

    // 2. Every route out of the root is rejected with the same clear reason
    //    and merges nothing.
    for escape in [
        fx.file_iri(&fx.outside),                     // absolute, outside
        fx.file_iri(&fx.root.join("../outside.ttl")), // `..` escape
        fx.file_iri(&fx.sibling),                     // string-prefix sibling
    ] {
        let mut onto = ontology_importing(&escape);
        let axioms_before = onto.axioms().len();
        let results = manager
            .resolve_imports_recursive(&mut onto)
            .expect("best-effort resolution must record the rejection, not hard-fail");
        let reason = recorded_reason(&results);
        assert!(
            reason.contains("outside the configured import root"),
            "{escape} must be confined, got: {reason}"
        );
        assert_eq!(
            onto.axioms().len(),
            axioms_before,
            "nothing may be merged from a confined import"
        );
    }
}

/// Symlink escape: a link *inside* the root that points out of it must be
/// rejected — `canonicalize` resolves the link before the containment check.
#[cfg(unix)]
#[test]
fn local_root_rejects_symlink_escapes() {
    let fx = LocalRootFixture::new();
    let link = fx.root.join("link.ttl");
    std::os::unix::fs::symlink(&fx.outside, &link).expect("create symlink");

    let mut onto = ontology_importing(&fx.file_iri(&link));
    let axioms_before = onto.axioms().len();
    let results = fx
        .confined_manager()
        .resolve_imports_recursive(&mut onto)
        .expect("best-effort resolution must record the rejection, not hard-fail");
    let reason = recorded_reason(&results);
    assert!(
        reason.contains("outside the configured import root"),
        "a symlink pointing out of the root must be confined, got: {reason}"
    );
    assert_eq!(onto.axioms().len(), axioms_before);
}

#[test]
fn unset_local_root_preserves_the_local_trust_posture() {
    let fx = LocalRootFixture::new();

    // The default configuration keeps the historical behaviour: a local path
    // outside any root still loads and merges.
    let mut onto = ontology_importing(&fx.file_iri(&fx.outside));
    let before = onto.axioms().len();
    let results = ImportManager::with_defaults()
        .resolve_imports_recursive(&mut onto)
        .expect("the default posture must keep resolving local file imports");
    assert!(
        results[0].errors.is_empty(),
        "no confinement without an explicit local_root, got: {:?}",
        results[0].errors
    );
    assert!(
        onto.axioms().len() > before,
        "the local-CLI trust posture must keep merging local imports"
    );
}

#[test]
fn local_root_defaults_to_none_and_threads_through_both_configs() {
    // Legacy config (no `[import]` section at all) keeps parsing → None.
    let legacy: ReasonerConfig =
        toml::from_str("[reasoning]\ntableau_algorithm = \"Traditional\"\n")
            .expect("a legacy config without [import] must still parse");
    assert_eq!(legacy.import.local_root, None);
    assert_eq!(ImportConfig::default().local_root, None);

    // Explicit service posture.
    let service: ReasonerConfig = toml::from_str("[import]\nlocal_root = \"/srv/ontologies\"\n")
        .expect("[import] local_root must parse");
    assert_eq!(
        service.import.local_root.as_deref(),
        Some(Path::new("/srv/ontologies"))
    );

    // Threaded through both configs with a single source of truth each.
    let manager_config = ImportManagerConfig {
        import_policy: service.import.clone(),
        ..ImportManagerConfig::default()
    };
    assert_eq!(
        manager_config.local_root(),
        Some(Path::new("/srv/ontologies"))
    );
    let loader_config = LoaderConfig {
        import_policy: service.import.clone(),
        ..LoaderConfig::default()
    };
    assert_eq!(
        loader_config.local_root(),
        Some(Path::new("/srv/ontologies"))
    );
    assert_eq!(ImportManagerConfig::default().local_root(), None);
    assert_eq!(LoaderConfig::default().local_root(), None);

    // An empty root is a configuration error, never a silent "no confinement".
    let mut bad = service;
    bad.import.local_root = Some(PathBuf::new());
    let err = bad
        .validate()
        .expect_err("an empty local_root must be rejected at load time");
    assert!(err.to_string().contains("local_root"), "{err}");
}

#[test]
fn ontology_loader_confines_local_reads_when_a_root_is_configured() {
    let fx = LocalRootFixture::new();
    let manager = Arc::new(RwLock::new(OntologyManager::new()));
    let loader = OntologyLoader::new_with_config(
        manager,
        LoaderConfig {
            import_policy: ImportConfig {
                local_root: Some(fx.root.clone()),
                ..ImportConfig::default()
            },
            // Surface a confined import as an error instead of a warning.
            missing_import_strategy: MissingImportStrategy::ThrowException,
            resolve_imports: true,
            ..LoaderConfig::default()
        },
    );

    // Explicit local reads are confined too (service posture) …
    loader
        .load_file(&fx.inside)
        .expect("an in-root load must succeed");
    let err = loader
        .load_file(&fx.outside)
        .expect_err("a load outside the root must be rejected");
    assert!(
        err.to_string()
            .contains("outside the configured import root"),
        "{err}"
    );

    // … and so is the document-controlled `owl:imports` closure.  The loader
    // resolves structured `Import(<…>)` declarations (functional syntax).
    let parent = |target: &Path| {
        format!(
            "Ontology(<http://example.org/parent>\n  Import(<file://{}>)\n)\n",
            target.display()
        )
    };

    let err = loader
        .load_from_string(
            &parent(&fx.outside),
            OntologyFormat::Functional,
            "parent-outside",
        )
        .expect_err("an import outside the root must be rejected");
    assert!(
        err.to_string()
            .contains("outside the configured import root"),
        "{err}"
    );

    loader
        .load_from_string(
            &parent(&fx.inside),
            OntologyFormat::Functional,
            "parent-inside",
        )
        .expect("an import under the root must resolve");
}

#[test]
fn file_document_source_confines_only_when_a_root_is_attached() {
    let fx = LocalRootFixture::new();

    // No root attached = the default local-CLI trust posture (unchanged).
    let mut trusted = FileDocumentSource::new(fx.outside.clone()).expect("source");
    trusted
        .read_to_string()
        .expect("without a root the source keeps the local-trust behaviour");

    // Root attached = service posture: outside rejected, inside allowed.
    let mut confined = FileDocumentSource::new(fx.outside.clone())
        .expect("source")
        .with_local_root(fx.root.clone());
    let err = confined
        .read_to_string()
        .expect_err("a file outside the root must be rejected");
    assert!(
        err.to_string()
            .contains("outside the configured import root"),
        "{err}"
    );

    let mut allowed = FileDocumentSource::new(fx.inside.clone())
        .expect("source")
        .with_local_root(fx.root.clone());
    allowed
        .read_to_string()
        .expect("a file under the root must still be readable");
}

#[tokio::test]
async fn import_resolver_confines_local_reads_when_a_root_is_configured() {
    let fx = LocalRootFixture::new();
    let resolver = ImportResolver::new().with_config(ImportResolverConfig {
        import_policy: ImportConfig {
            local_root: Some(fx.root.clone()),
            ..ImportConfig::default()
        },
        ..ImportResolverConfig::default()
    });

    // Under the root: still resolves and reads.
    resolver
        .load_with_imports(&fx.inside.display().to_string(), None)
        .await
        .expect("an in-root local import must load");

    // Outside the root: rejected before the file is opened.
    let err = resolver
        .load_with_imports(&fx.outside.display().to_string(), None)
        .await
        .expect_err("an out-of-root local import must be rejected");
    assert!(
        err.to_string()
            .contains("outside the configured import root"),
        "{err}"
    );
}
