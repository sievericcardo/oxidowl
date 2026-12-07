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

// ══════════════════════════════════════════════════════════════════════════════
// F-2 rev. 2 — regression tests for the two reproduced guard bypasses
// (declaration replay must match oxrdfxml's parse_doctype: document order,
// `%` stripped into the same map, every declaration measured against the
// then-current map — a later overwrite does not un-allocate an earlier one)
// ══════════════════════════════════════════════════════════════════════════════

/// **Bypass 1 — duplicate declarations.** The old guard kept the *first*
/// declaration of a name while oxrdfxml keeps the *last* (`HashMap::insert`)
/// and resolves every value at declaration time: `a` is declared once as
/// `"z"` (what the old guard measured) and once as `&b;&b;…×500` (~50 MB,
/// what ox materializes). ~101 KB in, ~50 MB out — must be an `Err`.
#[test]
fn rdf_xml_duplicate_declaration_bypass_is_rejected() {
    let chunk = "X".repeat(100_000); // 100 KB entity
    let mut doc = String::from("<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [\n<!ENTITY b \"");
    doc.push_str(&chunk);
    doc.push_str("\">\n<!ENTITY a \"z\">\n<!ENTITY a \"");
    for _ in 0..500 {
        doc.push_str("&b;");
    }
    doc.push_str("\">\n]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>\n");
    assert!(
        doc.len() > 100_000 && doc.len() < 110_000,
        "payload must be ~101 KB (got {} bytes)",
        doc.len()
    );

    let err = parse_str(&doc, OntologyFormat::RdfXml)
        .expect_err("the duplicate-declaration bypass must be rejected with an Err");
    assert!(
        err.to_string().contains("entity expansion limit exceeded"),
        "error must name the entity expansion limit, got: {err}"
    );
}

/// **Bypass 2 — parameter entities.** oxrdfxml strips the `%` and stores the
/// entity in the *same* map (`parser.rs:869`), so `&p;` inside `x` expands
/// to the 100 KB parameter entity — the old guard skipped `%` declarations
/// entirely and counted each `&p;` as 4 literal bytes. Must be an `Err`.
#[test]
fn rdf_xml_parameter_entity_bypass_is_rejected() {
    let chunk = "Y".repeat(100_000); // 100 KB parameter entity
    let mut doc = String::from("<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [\n<!ENTITY % p \"");
    doc.push_str(&chunk);
    doc.push_str("\">\n<!ENTITY x \"");
    for _ in 0..500 {
        doc.push_str("&p;");
    }
    doc.push_str("\">\n]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>\n");

    let err = parse_str(&doc, OntologyFormat::RdfXml)
        .expect_err("the parameter-entity bypass must be rejected with an Err");
    assert!(
        err.to_string().contains("entity expansion limit exceeded"),
        "error must name the entity expansion limit, got: {err}"
    );
}

/// Declared reference cycles are rejected outright (the graph caps kept by
/// rev. 2 of the guard) — the expansion never happens either way, since ox
/// resolves declarations in a single non-rescanning pass.
#[test]
fn rdf_xml_cyclic_entity_reference_is_rejected() {
    let doc = "<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [\n<!ENTITY a \"&b;\">\n<!ENTITY b \"&a;\">\n]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"http://example.org/x\"><http://example.org/t>&a;</http://example.org/t></rdf:Description></rdf:RDF>\n";
    let err = parse_str(doc, OntologyFormat::RdfXml)
        .expect_err("a cyclic entity reference must be rejected");
    assert!(
        err.to_string().contains("cyclic XML entity reference"),
        "error must name the cycle, got: {err}"
    );
}

/// A reference *chain* deeper than the cap is rejected as well.
#[test]
fn rdf_xml_deep_entity_reference_chain_is_rejected() {
    let mut doc =
        String::from("<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [\n<!ENTITY e1 \"x\">\n");
    for k in 2..=70 {
        doc.push_str(&format!("<!ENTITY e{k} \"&e{};\">\n", k - 1));
    }
    doc.push_str("]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>\n");
    let err = parse_str(&doc, OntologyFormat::RdfXml)
        .expect_err("a >64-deep entity reference chain must be rejected");
    assert!(
        err.to_string().contains("chain deeper than"),
        "error must name the chain cap, got: {err}"
    );
}

/// A *forward* reference (not a cycle) is one ox itself rejects with
/// `UnrecognizedEntity` at declaration time — the document then parses via
/// the legacy extractor, exactly as before the guard existed. The guard must
/// never turn this into an entity-expansion error.
#[test]
fn rdf_xml_forward_reference_stays_on_the_legacy_fallback() {
    let doc = "<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [\n<!ENTITY a \"&b;\">\n<!ENTITY b \"ok\">\n]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"http://example.org/x\"><http://example.org/t>&a;</http://example.org/t></rdf:Description></rdf:RDF>\n";
    match parse_str(doc, OntologyFormat::RdfXml) {
        Ok(_) => {}
        Err(e) => assert!(
            !e.to_string().contains("entity expansion limit exceeded"),
            "the guard must not fire on a mere forward reference (legacy fallback must stay \
             reachable), got: {e}"
        ),
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// F-1 — depth-boundary alignment (Turtle used to fire one level early)
// ══════════════════════════════════════════════════════════════════════════════

/// Both readers must accept exactly `MAX_QUOTED_TRIPLE_DEPTH` (64) levels
/// and reject the 65th with the depth error — one shared boundary, whatever
/// the HashMap/parse path.
#[test]
fn depth_boundary_is_64_accept_65_reject_in_both_readers() {
    fn nt_levels(n: usize) -> Result<(), String> {
        let line = format!(
            "<http://example.org/x> <http://example.org/y> {}<http://example.org/o>{} .\n",
            "<< <http://example.org/s> <http://example.org/p> ".repeat(n),
            " >>".repeat(n)
        );
        parse_str(&line, OntologyFormat::NTriples)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn turtle_levels(n: usize) -> Result<(), String> {
        let doc = format!(
            "@prefix : <http://example.org/> .\n:s :p {} :a :b :c{} .\n",
            "<<( :s :p ".repeat(n),
            " )>>".repeat(n)
        );
        parse_str(&doc, OntologyFormat::Turtle)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    for (name, result) in [
        ("N-Triples n=64", nt_levels(64)),
        ("Turtle n=64", turtle_levels(64)),
    ] {
        result.unwrap_or_else(|e| panic!("{name} must be accepted (under/at the cap), got: {e}"));
    }
    for (name, result) in [
        ("N-Triples n=65", nt_levels(65)),
        ("Turtle n=65", turtle_levels(65)),
    ] {
        let err = result.expect_err(&format!("{name} must be rejected (past the cap)"));
        assert!(
            err.contains("nesting depth"),
            "{name}: error must name the depth cap, got: {err}"
        );
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// F-2 rev. 3 — comment/PI bypasses of the DOCTYPE subset scanner
// ══════════════════════════════════════════════════════════════════════════════

/// **Bypass A — comment-anchored DOCTYPE.** A `<!-- <!DOCTYPE fake > -->`
/// *before* the real DOCTYPE used to make `content.find("<!DOCTYPE")` anchor
/// inside the comment; the extent scan then hit the comment's `>` without a
/// `[` and disabled the guard, while quick-xml skips the comment and parses
/// the real DOCTYPE unguarded (~101 KB → ~50 MB).
#[test]
fn rdf_xml_comment_anchored_doctype_bypass_is_rejected() {
    let chunk = "X".repeat(100_000);
    let mut doc = String::from(
        "<?xml version=\"1.0\"?>\n<!-- <!DOCTYPE fake > -->\n<!DOCTYPE rdf:RDF [\n<!ENTITY b \"",
    );
    doc.push_str(&chunk);
    doc.push_str("\">\n<!ENTITY a \"");
    for _ in 0..500 {
        doc.push_str("&b;");
    }
    doc.push_str("\">\n]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>\n");
    assert!(
        doc.len() > 100_000 && doc.len() < 110_000,
        "payload ~101 KB"
    );

    let err = parse_str(&doc, OntologyFormat::RdfXml)
        .expect_err("the comment-anchored DOCTYPE bypass must be rejected with an Err");
    assert!(
        err.to_string().contains("entity expansion limit exceeded"),
        "error must name the entity expansion limit, got: {err}"
    );
}

/// **Bypass B — `]` inside a subset comment.** `<!-- ] -->` inside the
/// internal subset used to close the guard's scan early; the declarations
/// after it were invisible to the guard while quick-xml's `DtdParser`
/// delivers the full subset to ox (~101 KB → ~50 MB).
#[test]
fn rdf_xml_comment_close_bracket_bypass_is_rejected() {
    let chunk = "Y".repeat(100_000);
    let mut doc =
        String::from("<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [\n<!-- ] -->\n<!ENTITY b \"");
    doc.push_str(&chunk);
    doc.push_str("\">\n<!ENTITY a \"");
    for _ in 0..500 {
        doc.push_str("&b;");
    }
    doc.push_str("\">\n]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>\n");
    assert!(
        doc.len() > 100_000 && doc.len() < 110_000,
        "payload ~101 KB"
    );

    let err = parse_str(&doc, OntologyFormat::RdfXml)
        .expect_err("the comment-`]`-terminated subset bypass must be rejected with an Err");
    assert!(
        err.to_string().contains("entity expansion limit exceeded"),
        "error must name the entity expansion limit, got: {err}"
    );
}

/// A `>` or `]` *inside a quoted entity value* must not close the extent
/// scan (quote awareness), and the document still parses: the guard measures
/// the value correctly instead of truncating at the quoted `>`.
#[test]
fn rdf_xml_quoted_gt_and_bracket_in_entity_value_parses() {
    let doc = "<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [\n<!ENTITY v \"a>b]c\">\n]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"http://example.org/x\"><http://example.org/t>&v;</http://example.org/t></rdf:Description></rdf:RDF>\n";
    parse_str(doc, OntologyFormat::RdfXml)
        .expect("a small quoted `>`/`]` entity value must parse without tripping the scanner");
}

/// An external-only DOCTYPE (no internal subset) declares no locally
/// expandable entities: the guard stays out and the document parses.
#[test]
fn rdf_xml_external_only_doctype_still_parses() {
    let doc = "<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF SYSTEM \"http://example.org/mini.dtd\">\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"http://example.org/x\"/></rdf:RDF>\n";
    parse_str(doc, OntologyFormat::RdfXml)
        .expect("an external-only DOCTYPE must parse (the guard only bounds internal subsets)");
}

// ══════════════════════════════════════════════════════════════════════════════
// F-2 rev. 4 — extent taken from quick-xml's own DocType event
// ══════════════════════════════════════════════════════════════════════════════

/// **Bypass 3 — lone `]`.** quick-xml enters `AfterInternalSubset` on `]`
/// and keeps the DocType event open to the next `>`, so the declaration
/// after `]` is parsed by ox but was invisible to the hand-modelled extent
/// scanner (101,789 B → ~50 MB).
#[test]
fn rdf_xml_lone_bracket_doctype_bypass_is_rejected() {
    let chunk = "X".repeat(100_000);
    let mut doc = String::from("<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [ <!ENTITY b \"");
    doc.push_str(&chunk);
    doc.push_str("\"> ] <!ENTITY a \"");
    for _ in 0..500 {
        doc.push_str("&b;");
    }
    doc.push_str("\"> >\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>\n");
    assert!(
        doc.len() > 100_000 && doc.len() < 110_000,
        "payload ~101 KB"
    );

    let err = parse_str(&doc, OntologyFormat::RdfXml)
        .expect_err("the lone-`]` DocType bypass must be rejected with an Err");
    assert!(
        err.to_string().contains("entity expansion limit exceeded"),
        "error must name the entity expansion limit, got: {err}"
    );
}

/// **Bypass 4 — `<![CDATA[ … ]]` in the subset.** The hand-modelled scanner
/// cut at the `]` of `]]>` while quick-xml skips the unknown markup and
/// keeps the DocType event open, so `a` was parsed by ox but invisible to
/// the guard (101,801 B → ~50 MB).
#[test]
fn rdf_xml_cdata_doctype_bypass_is_rejected() {
    let chunk = "Y".repeat(100_000);
    let mut doc = String::from("<?xml version=\"1.0\"?>\n<!DOCTYPE rdf:RDF [ <!ENTITY b \"");
    doc.push_str(&chunk);
    doc.push_str("\"> <![CDATA[x]]> <!ENTITY a \"");
    for _ in 0..500 {
        doc.push_str("&b;");
    }
    doc.push_str("\"> ]>\n<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>\n");
    assert!(
        doc.len() > 100_000 && doc.len() < 110_000,
        "payload ~101 KB"
    );

    let err = parse_str(&doc, OntologyFormat::RdfXml)
        .expect_err("the CDATA DocType bypass must be rejected with an Err");
    assert!(
        err.to_string().contains("entity expansion limit exceeded"),
        "error must name the entity expansion limit, got: {err}"
    );
}
