//! Regression tests: the Turtle pre-validation must not mistake prose inside
//! a multi-line quoted literal for a new statement.
//!
//! Before the hotfix, `SyntaxValidator::validate_turtle` was line-oriented:
//! the first line of `rdfs:comment """…` passed `has_triple_pattern` because
//! it contained `:`, the following prose line (column 0, >=3 words, none of
//! `< : [ ( "`) was rejected with
//! `Line N: Invalid Turtle syntax - line doesn't match any valid pattern`.
//! oxttl parses these documents correctly; the validator is only allowed to
//! enforce semantic constraints on syntax it can actually see.

use std::fs;
use std::path::PathBuf;

use oxidowl::parsers::{SyntaxValidator, parse_turtle};

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Equivalent of the reported `microServices.ttl` (which has no license
/// header in its source repository): a `"""` literal whose continuation
/// starts at column 0. RED before: `Line 13: Invalid Turtle syntax ...`.
#[test]
fn multiline_double_quoted_literal_at_column_zero_parses() {
    let doc = fixture("turtle_multiline_double_quote.ttl");
    let ontology =
        parse_turtle(&doc).unwrap_or_else(|e| panic!("valid multi-line \"\"\" Turtle: {e}"));
    assert!(
        !ontology.axioms().is_empty(),
        "fixture must produce axioms, not an empty ontology"
    );
}

/// Same document class with `'''…'''` instead of `"""…"""`.
#[test]
fn multiline_single_quoted_literal_at_column_zero_parses() {
    let doc = fixture("turtle_multiline_single_quote.ttl");
    let ontology =
        parse_turtle(&doc).unwrap_or_else(|e| panic!("valid multi-line ''' Turtle: {e}"));
    assert!(
        !ontology.axioms().is_empty(),
        "fixture must produce axioms, not an empty ontology"
    );
}

/// Both fixtures must also be transparent to the validator itself (it may
/// not reject literal text even when called with the strict validator).
#[test]
fn validator_accepts_multiline_literals() {
    let validator = SyntaxValidator::new();
    for name in [
        "turtle_multiline_double_quote.ttl",
        "turtle_multiline_single_quote.ttl",
    ] {
        let doc = fixture(name);
        validator
            .validate_turtle(&doc)
            .unwrap_or_else(|e| panic!("{name}: validator must accept literal prose: {e}"));
    }
}

/// `<<(` is an RDF-star / RDF 1.2 triple-term marker: both `<` characters
/// are marker syntax, not the opener of a malformed IRI.
#[test]
fn triple_term_markers_are_not_mistaken_for_iris() {
    let doc = concat!(
        "@prefix : <http://example.org/> .\n",
        "@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n",
        ":s :p <<( :a :b \"x\" )>> .\n"
    );
    SyntaxValidator::new()
        .validate_turtle(doc)
        .unwrap_or_else(|e| panic!("triple-term markers must stay legal: {e}"));
}

/// Nothing that merely *looks* like a directive inside a literal may reach a
/// semantic check — the whole point of the context-aware scanner.
#[test]
fn literal_prose_cannot_fake_a_semantic_violation() {
    let doc = concat!(
        "@prefix : <http://example.org/> .\n",
        ":s :p \"\"\"This text mentions @prefix without an IRI, owl:imports with no value, ",
        "owl:hasSelf \"yes\", and <http://example.org/ with a space in it.\"\"\" .\n"
    );
    SyntaxValidator::new()
        .validate_turtle(doc)
        .unwrap_or_else(|e| panic!("literal prose must never be interpreted as syntax: {e}"));
}

// ── Negative controls: the semantic checks that survive the rewrite ──

#[test]
fn iri_with_unencoded_space_still_rejected() {
    assert!(
        SyntaxValidator::new()
            .validate_turtle("<http://example.org/ obj>")
            .is_err(),
        "an IRI with an unencoded space must be rejected loudly"
    );
}

#[test]
fn prefix_without_angle_bracket_iri_still_rejected() {
    assert!(
        SyntaxValidator::new()
            .validate_turtle("@prefix : http://example.org/ .\n:s :p :o .")
            .is_err(),
        "@prefix without <…> must be rejected loudly"
    );
}

#[test]
fn owl_imports_without_value_still_rejected() {
    assert!(
        SyntaxValidator::new()
            .validate_turtle("@prefix owl: <http://www.w3.org/2002/07/owl#> .\n:s owl:imports .")
            .is_err(),
        "owl:imports without a value must be rejected loudly"
    );
}

#[test]
fn owl_has_self_non_boolean_still_rejected() {
    // The mapper owns the hasSelf semantic check; validate_turtle only
    // answers "does this parse as Turtle".
    assert!(
        parse_turtle(
            "@prefix : <http://example.org/> .\n@prefix owl: <http://www.w3.org/2002/07/owl#> .\n:s owl:hasSelf \"yes\" .",
        )
        .is_err(),
        "owl:hasSelf with a non-boolean must be rejected loudly"
    );
}

#[test]
fn owl_has_self_boolean_still_accepted() {
    let validator = SyntaxValidator::new();
    for value in ["true", "false", "\"true\"^^xsd:boolean"] {
        let doc = format!(
            "@prefix : <http://example.org/> .\n@prefix owl: <http://www.w3.org/2002/07/owl#> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n:s owl:hasSelf {value} ."
        );
        validator
            .validate_turtle(&doc)
            .unwrap_or_else(|e| panic!("{value} must be accepted: {e}"));
    }
}

/// Statement/IRI termination is the real grammar's job. The validator no
/// longer emits "Unclosed IRI angle bracket" / "File ends with unterminated
/// statement (missing .)": oxttl rejects such input with a position, and the
/// parse stage as a whole must still fail.
#[test]
fn unterminated_document_fails_at_parse_stage_not_in_validator() {
    let doc = "@prefix : <http://example.org/> .\n:s :p <http://example.org/o\n";
    // The validator now uses the same oxttl front-end, so it rejects too.
    assert!(
        SyntaxValidator::new().validate_turtle(doc).is_err(),
        "validator must share oxttl's rejection"
    );

    // Proof that the rejection now belongs to the real Turtle grammar.
    let ox_error = oxttl::turtle::TurtleParser::new()
        .for_slice(doc.as_bytes())
        .find_map(|triple| triple.err());
    assert!(
        ox_error.is_some(),
        "oxttl must reject the unterminated IRI with a position"
    );

    let err = parse_turtle(doc).expect_err("unterminated IRI must fail parsing");
    let msg = err.to_string();
    assert!(
        !msg.contains("Unclosed IRI angle bracket")
            && !msg.contains("File ends with unterminated statement"),
        "removed validator message leaked: {msg}"
    );
}
