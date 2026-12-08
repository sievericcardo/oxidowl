//! Consolidated (Option B) adaptation of the round-1 hotfix tests.
//!
//! Kept: user-visible outcomes — valid documents parse, malformed ones fail
//! loudly through the oxttl read or the RDF→OWL mapper, no wrong verdict.
//! Deleted: assertions on removed scanner messages/numbering (F-7 bounded
//! echo, F-1 "validator stays silent" internals) — the scanner no longer
//! exists; those messages are gone by construction.

use oxidowl::parsers::{SyntaxValidator, parse_turtle};
use oxidowl::{Reasoner, ReasonerConfig};

const PREFIXES: &str = "@prefix : <http://example.org/> .\n\
                       @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
                       @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

fn rejects(doc: &str) {
    assert!(
        parse_turtle(doc).is_err(),
        "document must fail loudly: {doc}"
    );
}

#[test]
fn empty_literals_do_not_hide_invalid_statements() {
    for lit in ["\"\"", "''", "\"\"\"\"\"\""] {
        for tail in [
            ":q <http://example.org/ obj> .",
            ":q owl:imports .",
            ":q owl:hasSelf \"yes\" .",
        ] {
            rejects(&format!("{PREFIXES}:s :p {lit} .\n{tail}\n"));
        }
        rejects(&format!("{PREFIXES}:s :p {lit} .\n@prefix bad: badIRI .\n"));
    }
}

#[test]
fn escaped_quote_before_closer_still_parses() {
    let doc = format!("{PREFIXES}:s :p \"a\\\"\" ; :q :o .\n");
    parse_turtle(&doc).unwrap_or_else(|e| panic!("escaped quote must parse: {e}"));
}

const CARDINALITY_DOC: &str = "\
    @prefix : <http://example.org/> .\n\
    @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
    :C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality VALUE ] .\n\
    :a a :C ; :p :b .\n";

fn consistent(doc: &str) -> oxidowl::Result<bool> {
    let ontology = parse_turtle(doc)?;
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ontology)?;
    reasoner.is_consistent()
}

#[test]
fn cardinality_word_value_is_loud_and_does_not_flip_verdict() {
    let doc = CARDINALITY_DOC.replace("VALUE", "\"two\"");
    let err = parse_turtle(&doc).expect_err("non-numeric cardinality must be rejected");
    assert!(
        err.to_string().contains("non-negative integer"),
        "wrong error: {err}"
    );
    match parse_turtle(&doc) {
        Err(_) => {}
        Ok(_) => panic!("cardinality 'two' silently dropped the restriction"),
    }
}

#[test]
fn cardinality_numeric_forms_stay_inconsistent() {
    for value in ["0", "\"0\""] {
        let doc = CARDINALITY_DOC.replace("VALUE", value);
        let verdict = consistent(&doc).unwrap_or_else(|e| panic!("{value}: {e}"));
        assert!(!verdict, "{value}: expected CONSISTENT false");
    }
}

#[test]
fn has_self_non_boolean_and_language_tag_rejected() {
    for value in ["\"yes\"", "\"true\"@en", "\"false\"@en"] {
        rejects(&format!("{PREFIXES}:s owl:hasSelf {value} ."));
    }
    for value in ["true", "false", "\"true\"^^xsd:boolean"] {
        let doc = format!("{PREFIXES}:s owl:hasSelf {value} .");
        parse_turtle(&doc).unwrap_or_else(|e| panic!("{value} must stay valid: {e}"));
    }
}

#[test]
fn bad_names_rejected() {
    rejects(&format!("{PREFIXES}:b :p _b0 ."));
    rejects(&format!("{PREFIXES}:s :p :.bad ."));
    rejects(&format!(
        "{PREFIXES}@prefix ex: <http://example.org/> .\n:s :p ex:.bad ."
    ));
    assert!(
        SyntaxValidator::new()
            .validate_turtle(&format!("{PREFIXES}:s :p :o ."))
            .is_ok()
    );
}

#[test]
fn truncated_and_prefix_errors_rejected() {
    rejects(&format!("{PREFIXES}:s :p \"x\""));
    rejects(&format!("{PREFIXES}:s :p :o ;"));
    rejects("@prefix bad: badIRI .\n:s :p :o .\n");
    rejects(&format!("{PREFIXES}:s owl:imports .\n"));
    rejects(&format!(
        "{PREFIXES}:s owl:imports , <http://example.org/x> .\n"
    ));
}

#[test]
fn triple_term_and_literal_prose_still_parse() {
    let doc = format!("{PREFIXES}:s :p <<( :a :b \"x\" )>> .\n");
    SyntaxValidator::new()
        .validate_turtle(&doc)
        .unwrap_or_else(|e| panic!("triple-term preprocess must keep it legal: {e}"));
    let doc = format!(
        "{PREFIXES}:s :p \"\"\"This mentions @prefix bad: x, owl:imports with no value, \
         owl:hasSelf \"yes\" and <http://example.org/ with a space.\"\"\" .\n"
    );
    parse_turtle(&doc).unwrap_or_else(|e| panic!("literal prose must stay legal: {e}"));
}
