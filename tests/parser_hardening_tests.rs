//! Parser hardening (security review follow-up): crash and abuse guards.
//!
//! * **F-1** — quoted/triple-term parsing used to recurse without a depth
//!   limit (N-Triples `parse_rdfstar_term` ↔ `parse_quoted_triple`, Turtle
//!   `process_quoted_triples`): a ~KB document with thousands of `<<` /
//!   `<<(` levels could exhaust the stack and **abort the process**
//!   (stack-overflow abort, not an `Err`). Both readers and the write-side
//!   renderer now cap nesting at [`MAX_QUOTED_TRIPLE_DEPTH`] and return
//!   `Error::excessive_quoted_triple_nesting` past it.
//! * **F-2** — the RDF/XML primary path delegates to `oxrdfxml`, whose
//!   custom DOCTYPE entity table expands `&name;` without a size limit
//!   (billion laughs: ~1.5 KB → GBs). `RdfXmlParser::parse_string` now
//!   pre-scans internal general entities and rejects documents whose
//!   *transitive* expansion exceeds the caps — DOCTYPE/ENTITY itself stays
//!   legal (the W3C corpus depends on it).
//! * **N-4** — the JSON-LD reader gained the `strict_rdf11_mode` flag the
//!   other RDF readers have: strict mode rejects the `rdf:reifies`
//!   component encoding instead of silently converting it.
//!
//! The N-2 (O(N²) → O(N) JSON-LD decode index) scaling test lives with the
//! private function in `src/parsers/rio/jsonld.rs`.

use oxidowl::JsonLdParser;
use oxidowl::ontology::OntologyFormat;
use oxidowl::parsers::parse_str;

// ══════════════════════════════════════════════════════════════════════════
// F-1 — depth caps: Err, never an abort
// ══════════════════════════════════════════════════════════════════════════

/// 2 000 nested `<< … >>` levels in one N-Triples line. Before the depth
/// cap this recursed 2 000 frames deep with no base case (the mutual
/// `parse_rdfstar_term` ↔ `parse_quoted_triple` recursion); deeper inputs
/// abort the process with a stack-overflow. It must be an `Err` instead.
#[test]
fn ntriples_2000_nested_quoted_triples_return_err_not_abort() {
    // Valid nesting: every level is `<< s p <inner> >>` (object position),
    // built as a flat repeat so the payload itself stays ~40 KB.
    let line = format!(
        "<http://example.org/x> <http://example.org/y> {}<http://example.org/o>{} .\n",
        "<< <http://example.org/s> <http://example.org/p> ".repeat(2000),
        " >>".repeat(2000)
    );

    let err = parse_str(&line, OntologyFormat::NTriples)
        .expect_err("2000 nested quoted triples must be rejected with an Err, not abort");
    let msg = err.to_string();
    assert!(
        msg.contains("nest") || msg.contains("depth"),
        "error must name the nesting/depth cap, got: {msg}"
    );
}

/// 6 000 nested `<<(` … `)>>` levels in one Turtle statement: same guard on
/// `process_quoted_triples` (and the statement never reaches the legacy
/// `resolve_token` path that used to die on it).
#[test]
fn turtle_6000_nested_triple_terms_return_err_not_abort() {
    // Valid nesting: every level is `<<( :s :p <inner> )>>` (object
    // position), built as a flat repeat so the payload itself stays ~70 KB.
    let statement = format!(
        ":s :p {} :a :b :c{} .",
        "<<( :s :p ".repeat(6000),
        " )>>".repeat(6000)
    );

    let doc = format!(
        "@prefix : <http://example.org/> .\n@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n{statement}\n"
    );
    let err = parse_str(&doc, OntologyFormat::Turtle)
        .expect_err("6000 nested triple terms must be rejected with an Err, not abort");
    let msg = err.to_string();
    assert!(
        msg.contains("nest") || msg.contains("depth"),
        "error must name the nesting/depth cap, got: {msg}"
    );
}

/// Nesting under the cap still parses (both syntaxes).
#[test]
fn under_cap_nesting_still_parses() {
    // N-Triples: 10 levels of `<< s p <inner> >>` (object position).
    let line = format!(
        "<http://example.org/x> <http://example.org/y> {}<http://example.org/o>{} .\n",
        "<< <http://example.org/s> <http://example.org/p> ".repeat(10),
        " >>".repeat(10)
    );
    parse_str(&line, OntologyFormat::NTriples)
        .expect("10-level quoted-triple nesting is under the cap and must parse");

    // Turtle: 10 levels of `<<( … )>>`.
    let mut inner = String::from(":a :b :c");
    for _ in 0..9 {
        inner = format!("<<( :s :p {inner} )>>");
    }
    let doc = format!("@prefix : <http://example.org/> .\n:s :p {inner} .\n");
    parse_str(&doc, OntologyFormat::Turtle)
        .expect("10-level triple-term nesting is under the cap and must parse");
}

// ══════════════════════════════════════════════════════════════════════════
// F-2 — entity expansion (billion laughs)
// ══════════════════════════════════════════════════════════════════════════

/// Classic `lol9` payload: ~1 KB of declarations whose transitive expansion
/// is 3 × 10⁹ characters. `oxrdfxml` would expand it without a limit (the
/// historical 1.5 KB → 3 GB abort); the pre-scan must reject it as an `Err`.
#[test]
fn rdf_xml_billion_laughs_is_rejected() {
    let mut doc = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE rdf:RDF [\n<!ENTITY lol0 \"lol\">\n",
    );
    for k in 1..=9 {
        let prev = format!("&lol{};", k - 1);
        let mut value = String::with_capacity(prev.len() * 10);
        for _ in 0..10 {
            value.push_str(&prev);
        }
        doc.push_str(&format!("<!ENTITY lol{k} \"{value}\">\n"));
    }
    doc.push_str(
        "]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n</rdf:RDF>\n",
    );
    assert!(
        doc.len() < 4096,
        "the payload must stay small on disk (got {} bytes)",
        doc.len()
    );

    let err = parse_str(&doc, OntologyFormat::RdfXml)
        .expect_err("the billion-laughs payload must be rejected with an Err, not expanded");
    let msg = err.to_string().to_lowercase();
    assert!(
        msg.contains("entity"),
        "error must name entity expansion, got: {err}"
    );
}

/// A legitimate small DOCTYPE + internal entity still parses — the guard
/// bounds *expansion*, it never rejects DOCTYPE/ENTITY outright (the W3C
/// corpus's DOCTYPE/ENTITY cases depend on this).
#[test]
fn rdf_xml_small_doctype_entity_still_parses() {
    let doc = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE rdf:RDF [
  <!ENTITY writer "Donald Duck">
  <!ENTITY copyright "Copyright 2026 Example Corp">
]>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/">
  <rdf:Description rdf:about="http://example.org/note1">
    <ex:author>&writer;</ex:author>
    <ex:notice>&copyright;</ex:notice>
  </rdf:Description>
</rdf:RDF>
"#;
    parse_str(doc, OntologyFormat::RdfXml)
        .expect("a small legitimate DOCTYPE/ENTITY document must still parse");
}

// ══════════════════════════════════════════════════════════════════════════
// N-4 — JSON-LD strict RDF 1.1 mode
// ══════════════════════════════════════════════════════════════════════════

const JSONLD_COMPONENT_DOC: &str = r#"{
  "@context": { "rdf": "http://www.w3.org/1999/02/22-rdf-syntax-ns#" },
  "@graph": [
    {
      "@id": "http://example.org/statement1",
      "rdf:reifies": {
        "rdf:subject": { "@id": "http://example.org/alice" },
        "rdf:predicate": { "@id": "http://example.org/name" },
        "rdf:object": { "@value": "Alice" }
      }
    }
  ]
}"#;

/// Strict mode rejects the RDF 1.2 component encoding, mirroring the Turtle,
/// N-Triples and RDF/XML `strict_rdf11_mode` gates.
#[test]
fn jsonld_strict_rdf11_rejects_reifies_component_shape() {
    let err = JsonLdParser::new()
        .with_strict_rdf11_mode(true)
        .parse(JSONLD_COMPONENT_DOC)
        .expect_err("strict RDF 1.1 must reject the rdf:reifies component encoding");
    assert!(
        err.to_string().contains("strict RDF 1.1"),
        "error must name the strict RDF 1.1 mode, got: {err}"
    );
}

/// Default (non-strict) keeps converting it — the lossless round trip stays.
#[test]
fn jsonld_default_mode_still_decodes_reifies_components() {
    let ontology = JsonLdParser::new()
        .parse(JSONLD_COMPONENT_DOC)
        .expect("default mode must decode the component encoding");
    let reifying = oxidowl::semantics::RdfGraph::reifying_triples(
        ontology.rdf_graph.as_ref().expect("graph present"),
    );
    assert_eq!(
        reifying.len(),
        1,
        "the component shape must decode into one real triple term"
    );
}
