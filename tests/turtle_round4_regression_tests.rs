//! Consolidated (Option B) adaptation of the round-4 tests.
//!
//! Kept: no-panic guarantees, dangling-literal rejection, trailing-comment
//! legality, and the scoped triple-term preprocessing path. Deleted: the
//! whole-document fallback controls (`@version`, lenient multi-line) — that
//! fallback no longer exists by design, so there is nothing to pin.

use std::panic::{AssertUnwindSafe, catch_unwind};

use oxidowl::parsers::{SyntaxValidator, parse_turtle};

fn validate(doc: &str) -> oxidowl::Result<()> {
    SyntaxValidator::new().validate_turtle(doc)
}

#[test]
fn quote_runs_at_eof_do_not_panic() {
    for quote in ['"', '\''] {
        for n in [1usize, 3, 4, 5, 6, 7] {
            let run = quote.to_string().repeat(n);
            let doc = format!("@prefix : <http://example.org/> .\n:s :p {run}\n");
            assert!(
                catch_unwind(AssertUnwindSafe(|| validate(&doc))).is_ok(),
                "validator panicked on run {n}"
            );
            assert!(
                catch_unwind(AssertUnwindSafe(|| parse_turtle(&doc))).is_ok(),
                "parse_turtle panicked on run {n}"
            );
        }
    }
}

#[test]
fn dangling_quote_openers_do_not_reach_a_fallback() {
    for tail in [
        ":s :p \"\"\"text\"\"\"\" ; :q owl:imports .",
        ":s :p \"\"\"text\"\"\"\"\"\" ; :q owl:imports .",
        ":s :p \"\"\"",
        ":s :p <http://example.org/x",
    ] {
        let doc = format!(
            "@prefix : <http://example.org/> .\n@prefix owl: <http://www.w3.org/2002/07/owl#> .\n{tail}\n"
        );
        let result = catch_unwind(AssertUnwindSafe(|| parse_turtle(&doc)));
        assert!(result.is_ok(), "panic on {tail}");
        assert!(
            result.expect("no panic").is_err(),
            "{tail} must fail loudly"
        );
    }
}

#[test]
fn trailing_comment_is_legal() {
    let doc = "@prefix : <http://example.org/> .\n:s :p :o . # trailing comment\n";
    parse_turtle(doc).unwrap_or_else(|e| panic!("trailing comment must be legal: {e}"));
}

#[test]
fn scoped_triple_term_preprocessing_still_works() {
    let doc = concat!(
        "@prefix : <http://example.org/> .\n",
        "@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n",
        ":statement rdf:reifies <<( :alice :name \"Alice\" )>> .\n"
    );
    parse_turtle(doc).unwrap_or_else(|e| panic!("triple-term extraction must still work: {e}"));
}

#[test]
fn version_directive_has_no_special_support() {
    // Evidence check: no fixture or W3C case uses `@version`; support was
    // removed with the whole-document fallback. It is now a loud error.
    let doc = "@version \"1.2\" .\n@prefix : <http://example.org/> .\n:s :p :o .\n";
    assert!(parse_turtle(doc).is_err(), "@version must fail loudly");
}
