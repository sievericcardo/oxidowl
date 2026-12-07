//! RDF 1.2 `rdf:reifies` — **write side** for Turtle, N-Triples and JSON-LD.
//!
//! `tests/rdfxml_reifies_tests.rs` pins the parser + RDF/XML writer (the
//! `rdf:parseType="Triple"` mapping). The other RDF writers used to silently
//! *omit* graph-reifying triples, so a document that carried them lost them on
//! the first serialization. This suite pins the fix:
//!
//! 1. **Round trip** — parse (RDF/XML fixture) → serialize in each of Turtle /
//!    N-Triples / JSON-LD → re-parse → the reifying triples are structurally
//!    equal to the originals (reifier + embedded s/p/o), and the ordinary OWL
//!    axioms survive too.
//! 2. **Byte-stability control** — a plain (non-reifying) ontology serializes
//!    to *exactly* the same bytes as before this change in all three formats:
//!    the reification append-path must add nothing when there is nothing to
//!    add. The golden strings were captured from the pre-change serializers.
//! 3. **Strict RDF 1.1** — the strict-mode rejection of RDF-star / RDF 1.2
//!    syntax stays in force for every reader (Turtle gate added here; the
//!    RDF/XML gate lives in `rdfxml_reifies_tests`, the N-Triples gate in
//!    `ntriples.rs` unit tests).
//!
//! Encoding notes (all enforced by the assertions below):
//! * Turtle / N-Triples use the RDF 1.2 **triple-term** syntax
//!   `… rdf:reifies <<( <s> <p> <o> )>> .` (W3C RDF 1.2 Turtle/N-Triples).
//! * JSON-LD 1.1 cannot express triple terms (`oxjsonld` refuses RDF 1.2
//!   terms), so `JsonLdRenderer` encodes them as a node object whose
//!   `rdf:reifies` value carries the RDF 1.1 reification components
//!   (`rdf:subject` / `rdf:predicate` / `rdf:object`); `JsonLdParser` decodes
//!   exactly that shape back. Nested triple terms are *not* expressible in
//!   JSON-LD — serialization fails loudly instead of dropping them.
//! * The `oxrdf`/`oxttl`/`oxrdfio` stack stays **without** its `rdf-12`
//!   feature in this workspace (`horned-pretty-rdf` matches `oxrdf::TermRef`
//!   exhaustively and would break), which is why the triple-term rendering
//!   lives in `src/parsers/reifies.rs` instead of the ox writers.

use oxidowl::ontology::{Axiom, Entity, Ontology, OntologyFormat};
use oxidowl::parsers::{
    NTriplesParser, TurtleParser, parse_str, save_to_string, turtle::TurtleParserConfig,
};
use oxidowl::semantics::{RdfTerm, Triple};

const RDF_REIFIES: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies";
const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

fn parse_rdfxml(content: &str) -> Ontology {
    parse_str(content, OntologyFormat::RdfXml)
        .unwrap_or_else(|e| panic!("parse failed: {e}\n---\n{content}"))
}

/// Canonical form of a term for cross-format structural comparison:
/// blank-node labels are compared without the `_: ` prefix (the JSON-LD
/// reader stores bare labels while the RDF/XML reader stores prefixed ones —
/// the same blank node either way) and `"…"^^xsd:string` is folded into the
/// equivalent simple literal (JSON-LD has no simple-literal distinction).
fn canon_term(term: &RdfTerm) -> RdfTerm {
    match term {
        RdfTerm::BlankNode(id) => {
            RdfTerm::BlankNode(id.strip_prefix("_:").unwrap_or(id).to_string())
        }
        RdfTerm::Literal {
            value,
            datatype,
            language,
            direction,
        } if datatype
            .as_ref()
            .is_some_and(|dt| dt.as_str() == XSD_STRING) =>
        {
            RdfTerm::Literal {
                value: value.clone(),
                datatype: None,
                language: language.clone(),
                direction: direction.clone(),
            }
        }
        RdfTerm::TripleTerm(inner) => RdfTerm::TripleTerm(Box::new(canon_triple(inner))),
        other => other.clone(),
    }
}

fn canon_triple(t: &Triple) -> Triple {
    Triple {
        subject: canon_term(&t.subject),
        predicate: canon_term(&t.predicate),
        object: canon_term(&t.object),
    }
}

/// Every `… rdf:reifies <<s p o>>` triple of the graph as
/// `(canonical reifier, canonical embedded triple)`, sorted so two parses can
/// be compared regardless of `HashSet` iteration order.
fn reifying_triples(ontology: &Ontology) -> Vec<(RdfTerm, Triple)> {
    let Some(graph) = &ontology.rdf_graph else {
        return Vec::new();
    };
    let mut out: Vec<(RdfTerm, Triple)> = graph
        .triples()
        .iter()
        .filter(|t| matches!(&t.predicate, RdfTerm::Iri(u) if u.as_str() == RDF_REIFIES))
        .filter_map(|t| match &t.object {
            RdfTerm::TripleTerm(term) | RdfTerm::QuotedTriple(term) => {
                Some((canon_term(&t.subject), canon_triple(term)))
            }
            _ => None,
        })
        .collect();
    out.sort_by_key(|(reifier, t)| {
        (
            format!("{reifier:?}"),
            format!("{:?}", t.subject),
            format!("{:?}", t.predicate),
            format!("{:?}", t.object),
        )
    });
    out
}

/// Every declared class IRI of the ontology (ordinary OWL axioms — the
/// control that reification handling never disturbs the axiom path).
fn class_declarations(ontology: &Ontology) -> Vec<String> {
    ontology
        .axioms()
        .iter()
        .filter_map(|axiom| match axiom {
            Axiom::Declaration(decl) => match &decl.entity {
                Entity::Class(iri) => Some(iri.as_str().to_string()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Parse the RDF/XML fixture, serialize in `format`, re-parse, and assert the
/// reifying triples survive (the core structural-equality claim).
fn round_trip(fixture: &str, format: OntologyFormat) -> String {
    let first = parse_rdfxml(fixture);
    let before = reifying_triples(&first);
    assert!(
        !before.is_empty(),
        "fixture must carry at least one reifying triple"
    );

    let serialized =
        save_to_string(&first, format).unwrap_or_else(|e| panic!("{format:?} serialize: {e}"));

    let second = parse_str(&serialized, format)
        .unwrap_or_else(|e| panic!("{format:?} re-parse failed: {e}\n---\n{serialized}"));
    let after = reifying_triples(&second);
    assert_eq!(
        before, after,
        "reifying triples must survive a {format:?} round trip\n--- serialized ---\n{serialized}"
    );
    // Ordinary OWL axioms keep working: every class declaration of the
    // source parse must be rebuilt by the target format's reader.
    let expected = class_declarations(&first);
    let rebuilt = class_declarations(&second);
    for iri in &expected {
        assert!(
            rebuilt.contains(iri),
            "class declaration {iri} must survive the {format:?} round trip\n\
             --- serialized ---\n{serialized}"
        );
    }
    serialized
}

const FIXTURE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/"
         xmlns:owl="http://www.w3.org/2002/07/owl#">
  <owl:Class rdf:about="http://example.org/A"/>
  <rdf:Description rdf:about="http://example.org/statement1">
    <rdf:reifies rdf:parseType="Triple">
      <rdf:Description rdf:about="http://example.org/alice">
        <ex:name>Alice</ex:name>
      </rdf:Description>
    </rdf:reifies>
  </rdf:Description>
</rdf:RDF>
"#;

/// Blank reifier + blank embedded subject + IRI object (the label-folding
/// control for the JSON-LD reader, which stores bare blank-node labels).
const BLANK_FIXTURE: &str = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/">
  <rdf:Description rdf:nodeID="reif1">
    <rdf:reifies rdf:parseType="Triple">
      <rdf:Description rdf:nodeID="s1">
        <ex:p rdf:resource="http://example.org/o"/>
      </rdf:Description>
    </rdf:reifies>
  </rdf:Description>
</rdf:RDF>
"#;

/// Typed and language-tagged literals *inside* the embedded triple — the
/// term shapes each serializer must render (`"…"^^<dt>`, `"…"@lang`).
const TYPED_FIXTURE: &str = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/">
  <rdf:Description rdf:about="http://example.org/r1">
    <rdf:reifies rdf:parseType="Triple">
      <rdf:Description rdf:about="http://example.org/s1">
        <ex:typed rdf:datatype="http://www.w3.org/2001/XMLSchema#int">42</ex:typed>
      </rdf:Description>
    </rdf:reifies>
  </rdf:Description>
  <rdf:Description rdf:about="http://example.org/r2">
    <rdf:reifies rdf:parseType="Triple">
      <rdf:Description rdf:about="http://example.org/s2">
        <ex:tagged xml:lang="fr">bonjour</ex:tagged>
      </rdf:Description>
    </rdf:reifies>
  </rdf:Description>
</rdf:RDF>
"#;

// ══════════════════════════════════════════════════════════════════════════════
// 1. Round trips: parse → serialize → parse, per format
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn turtle_roundtrip_is_lossless() {
    let serialized = round_trip(FIXTURE, OntologyFormat::Turtle);
    assert!(
        serialized.contains(&format!("<{RDF_REIFIES}>")) && serialized.contains("<<("),
        "Turtle must emit the RDF 1.2 triple-term shape:\n{serialized}"
    );
}

#[test]
fn ntriples_roundtrip_is_lossless() {
    let serialized = round_trip(FIXTURE, OntologyFormat::NTriples);
    assert!(
        serialized.contains("<<(") && serialized.contains(RDF_REIFIES),
        "N-Triples must emit the RDF 1.2 triple-term shape:\n{serialized}"
    );
}

#[test]
fn jsonld_roundtrip_is_lossless() {
    let serialized = round_trip(FIXTURE, OntologyFormat::JsonLd);
    assert!(
        serialized.contains("rdf:reifies") && serialized.contains("rdf:subject"),
        "JSON-LD must emit the reification-component encoding:\n{serialized}"
    );
}

/// Blank reifier / blank embedded subject (label folding) and the typed +
/// language literal shapes must all survive every serializer.
#[test]
fn blank_and_literal_variants_roundtrip_in_all_formats() {
    let formats = [
        OntologyFormat::Turtle,
        OntologyFormat::NTriples,
        OntologyFormat::JsonLd,
    ];
    for fixture in [BLANK_FIXTURE, TYPED_FIXTURE] {
        for format in formats {
            round_trip(fixture, format);
        }
    }

    // Explicit shape checks on the JSON-LD output of the typed fixture: the
    // typed literal must keep its datatype and the language one its tag.
    let first = parse_rdfxml(TYPED_FIXTURE);
    let jsonld = save_to_string(&first, OntologyFormat::JsonLd).expect("JSON-LD serialize");
    assert!(
        jsonld.contains("XMLSchema#int") || jsonld.contains("xsd:int"),
        "typed literal datatype missing:\n{jsonld}"
    );
    assert!(
        jsonld.contains("\"@language\": \"fr\""),
        "language tag missing:\n{jsonld}"
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// 2. Byte-stability control: a plain graph serializes exactly as before
// ══════════════════════════════════════════════════════════════════════════════

const PLAIN: &str = r#"
@prefix ex: <http://example.org/> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .

ex:A a owl:Class .
ex:B a owl:Class .
ex:A rdfs:subClassOf ex:B .
ex:p a owl:ObjectProperty .
ex:i a ex:A ; ex:p ex:j .
ex:A ex:label "hello"@en .
"#;

const GOLDEN_TURTLE: &str = "\
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .

<http://example.org/A> a <http://www.w3.org/2002/07/owl#Class> .
<http://example.org/B> a <http://www.w3.org/2002/07/owl#Class> .
<http://example.org/p> a <http://www.w3.org/2002/07/owl#ObjectProperty> .
<http://example.org/A> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://example.org/B> .
<http://example.org/i> a <http://example.org/A> ;
\t<http://example.org/p> <http://example.org/j> .
<http://example.org/A> <http://example.org/label> \"hello\"@en .
";

const GOLDEN_NTRIPLES: &str = "\
<http://example.org/A> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .
<http://example.org/B> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .
<http://example.org/p> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#ObjectProperty> .
<http://example.org/A> <http://www.w3.org/2000/01/rdf-schema#subClassOf> <http://example.org/B> .
<http://example.org/i> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://example.org/A> .
<http://example.org/i> <http://example.org/p> <http://example.org/j> .
";

const GOLDEN_JSONLD: &str = r#"{
  "@context": {
    "example.org": "http://example.org/",
    "owl": "http://www.w3.org/2002/07/owl#",
    "rdf": "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
    "rdfs": "http://www.w3.org/2000/01/rdf-schema#",
    "xsd": "http://www.w3.org/2001/XMLSchema#"
  },
  "@graph": [
    {
      "@id": "example.org:A",
      "@type": [
        "owl:Class"
      ]
    },
    {
      "@id": "example.org:B",
      "@type": [
        "owl:Class"
      ]
    },
    {
      "@id": "example.org:p",
      "@type": [
        "owl:ObjectProperty"
      ]
    },
    {
      "@id": "example.org:A",
      "rdfs:subClassOf": [
        {
          "@id": "example.org:B"
        }
      ]
    },
    {
      "@id": "example.org:i",
      "@type": [
        "example.org:A"
      ],
      "example.org:p": [
        {
          "@id": "example.org:j"
        }
      ]
    },
    {
      "@id": "example.org:A",
      "example.org:label": [
        {
          "@language": "en",
          "@value": "hello"
        }
      ]
    }
  ]
}"#;

/// The reification append-path must be inert for a graph with no reifying
/// triples: byte-identical to the golden output captured from the
/// pre-change serializers (Turtle and N-Triples end with a newline, JSON-LD
/// does not).
#[test]
fn plain_graph_serialization_is_byte_stable() {
    let plain = parse_str(PLAIN, OntologyFormat::Turtle).expect("plain fixture must parse");
    assert!(
        reifying_triples(&plain).is_empty(),
        "the control fixture must not contain reifying triples"
    );

    let turtle = save_to_string(&plain, OntologyFormat::Turtle).expect("Turtle serialize");
    assert_eq!(turtle, GOLDEN_TURTLE, "plain Turtle output changed");

    let ntriples = save_to_string(&plain, OntologyFormat::NTriples).expect("N-Triples serialize");
    assert_eq!(ntriples, GOLDEN_NTRIPLES, "plain N-Triples output changed");

    let jsonld = save_to_string(&plain, OntologyFormat::JsonLd).expect("JSON-LD serialize");
    assert_eq!(jsonld, GOLDEN_JSONLD, "plain JSON-LD output changed");

    // Determinism: serializing twice yields the same bytes (the graph's
    // triples live in a HashSet — the reifying append sorts its output).
    for format in [
        OntologyFormat::Turtle,
        OntologyFormat::NTriples,
        OntologyFormat::JsonLd,
    ] {
        let a = save_to_string(&plain, format).expect("serialize");
        let b = save_to_string(&plain, format).expect("serialize");
        assert_eq!(a, b, "{format:?} output is not deterministic");
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// 3. Strict RDF 1.1 rejection (documented behaviour, must stay in force)
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn turtle_strict_rdf11_rejects_triple_term_syntax() {
    let ttl = r#"
@prefix : <http://example.org/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
:statement1 rdf:reifies <<( :alice :name "Alice" )>> .
"#;
    let config = TurtleParserConfig {
        strict_rdf11_mode: true,
        ..Default::default()
    };
    let err = TurtleParser::with_config(config)
        .parse_string(ttl)
        .expect_err("strict RDF 1.1 must reject RDF 1.2 triple-term syntax");
    assert!(
        err.to_string().contains("strict RDF 1.1"),
        "error must name the strict RDF 1.1 mode, got: {err}"
    );
}

#[test]
fn ntriples_strict_rdf11_rejects_triple_term_syntax() {
    let nt = "<http://example.org/s> <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( <http://example.org/a> <http://example.org/b> <http://example.org/c> )>> .\n";
    let config = oxidowl::parsers::ntriples::NTriplesConfig {
        strict_rdf11_mode: true,
        parse_rdf_star: false,
        ..Default::default()
    };
    let err = NTriplesParser::with_config(config)
        .parse_string(nt)
        .expect_err("strict RDF 1.1 must reject RDF 1.2 triple-term syntax");
    assert!(
        err.to_string().contains("strict RDF 1.1"),
        "error must name the strict RDF 1.1 mode, got: {err}"
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// 4. Write-side depth cap (security review F-1): nested triple terms must
//    not recurse without bound in `reifies::render_term`.
// ══════════════════════════════════════════════════════════════════════════════

/// An ontology whose RDF graph carries one reifying triple whose embedded
/// triple nests `depth` triple-term levels.
fn nested_reifying_ontology(depth: usize) -> Ontology {
    let mut inner = Triple {
        subject: RdfTerm::Iri(url::Url::parse("http://example.org/s").expect("static IRI")),
        predicate: RdfTerm::Iri(url::Url::parse("http://example.org/p").expect("static IRI")),
        object: RdfTerm::Literal {
            value: "leaf".to_string(),
            datatype: None,
            language: None,
            direction: None,
        },
    };
    for _ in 0..depth {
        inner = Triple {
            subject: RdfTerm::Iri(url::Url::parse("http://example.org/s").expect("static IRI")),
            predicate: RdfTerm::Iri(url::Url::parse("http://example.org/p").expect("static IRI")),
            object: RdfTerm::TripleTerm(Box::new(inner)),
        };
    }
    let mut ontology = Ontology::new();
    let graph = ontology.get_or_create_rdf_graph();
    graph.add_reifying_triple(
        RdfTerm::Iri(url::Url::parse("http://example.org/reifier").expect("static IRI")),
        inner,
    );
    ontology
}

#[test]
fn write_side_nested_triple_term_under_cap_serializes() {
    let ontology = nested_reifying_ontology(10);
    let turtle = save_to_string(&ontology, OntologyFormat::Turtle)
        .expect("10-level nesting is under the cap and must serialize");
    assert!(
        turtle.contains("<<(") && turtle.contains(">>"),
        "the triple-term shape must be written:\n{turtle}"
    );
    save_to_string(&ontology, OntologyFormat::NTriples)
        .expect("10-level nesting must serialize as N-Triples too");
}

#[test]
fn write_side_nested_triple_term_over_cap_is_a_loud_error() {
    // Past MAX_QUOTED_TRIPLE_DEPTH (64): Err, never an unbounded recursion.
    let ontology = nested_reifying_ontology(70);
    let err = save_to_string(&ontology, OntologyFormat::Turtle)
        .expect_err("70-level nesting must be rejected, not recursed");
    assert!(
        err.to_string().contains("nesting depth"),
        "error must name the depth cap, got: {err}"
    );
    save_to_string(&ontology, OntologyFormat::NTriples)
        .expect_err("N-Triples must apply the same depth cap");
}
