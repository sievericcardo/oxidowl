//! Security hardening regression tests (remediation S1a).
//!
//! Covers the import/SSRF policy (F-01/F-08), decompression-bomb caps
//! (F-09), the JSON-LD response byte cap (F-10, logic shared with the HTTP
//! cap) and the Manchester recursion-depth guard (F-04) — all red-before /
//! green-after.
//!
//! Rules honoured by this suite:
//! - **zero network I/O**: every policy test uses IP literals or blocked
//!   hostnames, or exercises the scheme/redirect logic that runs *before* any
//!   DNS query or socket;
//! - no existing behaviour is weakened: `file://`/local imports keep working
//!   and moderate Manchester nesting keeps parsing.

use oxidowl::config::{ImportConfig, ReasonerConfig};
use oxidowl::import::{
    ImportError, ImportManager, ImportManagerConfig, ImportResolver, ImportResolverConfig,
    check_url_scheme_and_host, increment_redirect_hops, is_blocked_hostname, is_ip_addr_blocked,
    resolve_redirect_target,
};
use oxidowl::ontology::*;
use oxidowl::parsers::{MAX_DECOMPRESSED_BYTES, ManchesterParser, read_capped_bytes};
use oxidowl::{GzipStringDocumentSource, OntologyDocumentSource};
use std::io::Cursor;
use std::net::IpAddr;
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
    let err = resolver
        .load_with_imports("http://169.254.169.254/latest/meta-data/", None)
        .await
        .expect_err("metadata endpoint must be rejected even when remote is enabled");
    assert!(
        err.to_string().contains("blocked"),
        "unexpected error: {err}"
    );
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
