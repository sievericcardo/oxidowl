//! Consolidated (Option B) adaptation of the round-3 tests.
//!
//! Kept: parse/verdict outcomes for quote runs, cardinality predicates (all
//! six, three spellings), truncation and bogus names. Deleted: the scanner
//! silence/numbering and bounded-error tests — with no text scanner, there
//! is no scanner state or legacy message to pin.

use oxidowl::parsers::{SyntaxValidator, parse_turtle};
use oxidowl::{Reasoner, ReasonerConfig};

const P: &str = "@prefix : <http://example.org/> .\n\
                 @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
                 @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n";
const OWL_NS: &str = "http://www.w3.org/2002/07/owl#";

#[test]
fn quote_run_content_is_not_a_statement() {
    // The trigger is inside a properly closed long literal: it must stay
    // literal content, so the document parses.
    let doc = format!(
        "{P}:s :p \"\"\"text owl:imports with no value and <http://example.org/ obj>\"\"\" .\n"
    );
    parse_turtle(&doc).unwrap_or_else(|e| panic!("literal content must stay inert: {e}"));

    // The same trigger after a closed literal is syntax and must fail.
    rejects(&format!("{P}:s :p \"\"\"text\"\"\" .\n:q owl:imports .\n"));
    rejects(&format!(
        "{P}:s :p \"\"\"\"text\"\"\" .\n:q owl:imports .\n"
    ));
}

fn rejects(doc: &str) {
    assert!(parse_turtle(doc).is_err(), "must fail loudly: {doc}");
}

#[test]
fn empty_long_literal_followed_by_lang_and_triple_parses() {
    let doc = format!("{P}:s :p \"\"\"\"\"\"@en ; :q :o .\n");
    parse_turtle(&doc).unwrap_or_else(|e| panic!("empty long literal must parse: {e}"));
}

#[test]
fn column_zero_long_literal_followed_by_bad_statement_fails() {
    rejects(&format!(
        "{P}:s :p \"\"\"A small ontology for the runtime states\nplain prose at column zero with several words\ncontinues here\"\"\" .\n:q owl:imports .\n"
    ));
}

const PREDS: [&str; 6] = [
    "cardinality",
    "minCardinality",
    "maxCardinality",
    "qualifiedCardinality",
    "minQualifiedCardinality",
    "maxQualifiedCardinality",
];

fn card_doc(pred: &str, value: &str) -> String {
    format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; {pred} {value} ] .\n:a a :C ; :p :b .\n"
    )
}

#[test]
fn all_six_cardinality_predicates_and_spellings_reject_non_numeric() {
    for pred in PREDS {
        for spelling in [
            format!("owl:{pred}"),
            format!("<{OWL_NS}{pred}>"),
            format!("ex:{pred}"),
        ] {
            let mut doc = card_doc(&spelling, "\"two\"");
            if spelling.starts_with("ex:") {
                doc = doc.replacen(
                    "@prefix rdfs:",
                    &format!("@prefix ex: <{OWL_NS}> .\n@prefix rdfs:"),
                    1,
                );
            }
            let err = parse_turtle(&doc).expect_err(&spelling);
            assert!(
                err.to_string().contains("non-negative integer"),
                "{spelling}: wrong error: {err}"
            );
        }
    }
}

#[test]
fn numeric_cardinality_spellings_stay_inconsistent() {
    for spelling in [
        "owl:cardinality",
        "<http://www.w3.org/2002/07/owl#cardinality>",
    ] {
        for value in ["0", "\"0\""] {
            let doc = card_doc(spelling, value);
            let ontology = parse_turtle(&doc).unwrap_or_else(|e| panic!("{spelling} {value}: {e}"));
            let mut r = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
            r.load_ontology(ontology).expect("load");
            assert!(
                !r.is_consistent().expect("verdict"),
                "{spelling} {value} must be false"
            );
        }
    }
    let doc = card_doc("ex:cardinality", "0").replacen(
        "@prefix rdfs:",
        &format!("@prefix ex: <{OWL_NS}> .\n@prefix rdfs:"),
        1,
    );
    let ontology = parse_turtle(&doc).unwrap_or_else(|e| panic!("alias: {e}"));
    let mut r = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    r.load_ontology(ontology).expect("load");
    assert!(
        !r.is_consistent().expect("verdict"),
        "alias numeric must be false"
    );
}

#[test]
fn truncated_tails_and_bad_names_fail() {
    rejects(&format!("{P}:s :p :o ;\n"));
    rejects(&format!("{P}:s :p :o ,\n"));
    rejects(&format!("{P}:s :p \"\"\"line one\nline two\"\"\"\n"));
    rejects(&format!("{P}:s :p _b0 .\n"));
    rejects(&format!("{P}:s :p :.bad .\n"));
}

#[test]
fn terminated_documents_still_parse() {
    for doc in [
        format!("{P}:s :p :o ; .\n"),
        format!("{P}:s :p \"\"\"line one\nline two\"\"\" .\n"),
    ] {
        parse_turtle(&doc).unwrap_or_else(|e| panic!("terminated document must parse: {e}"));
    }
    let doc = format!("{P}:s :p :o . # trailing comment\n");
    parse_turtle(&doc).unwrap_or_else(|e| panic!("trailing comment must parse: {e}"));
    assert!(SyntaxValidator::new().validate_turtle(&doc).is_ok());
}
