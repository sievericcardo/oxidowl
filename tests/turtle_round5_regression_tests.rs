//! Round-5 defect: a raw newline in an unclosed *short* literal used to be
//! treated as a recoverable reset, so `scan_end` reported Clean and the
//! legacy fallback accepted documents oxttl had rejected. Written RED.
//!
//! The matrix covers quote runs 1..=8 for both delimiters and every terminator
//! shape. A run after `"""text"""` leaves an open literal only for
//! n ∈ {1,3,4,5,7} (state-machine arithmetic: 2/8 are empty short literals,
//! 6 is an empty long literal) — those are the rows where the newline reset
//! mattered. Every other row still asserts no panic and no fallback success.

use std::panic::{AssertUnwindSafe, catch_unwind};

use oxidowl::parsers::parse_turtle;

/// Quote runs that leave the scanner inside an unclosed literal.
fn is_dangling(n: usize) -> bool {
    matches!(n, 1 | 3 | 4 | 5 | 7)
}

fn doc(quote: char, n: usize, terminator: &str) -> String {
    format!(
        "@prefix : <http://example.org/> .\n\
         @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
         :s :p \"\"\"text\"\"\"{}{terminator}",
        quote.to_string().repeat(n)
    )
}

const TERMINATORS: [(&str, &str); 6] = [
    ("eof", ""),
    ("newline", "\n"),
    ("crlf", "\r\n"),
    ("space", " "),
    ("comment", " # trailing comment\n"),
    ("semi", " ; :q owl:imports .\n"),
];

#[test]
fn r5_1_dangling_quote_run_matrix_never_panics_and_never_falls_back() {
    let mut cells = 0;
    let mut dangling_cells = 0;
    for quote in ['"', '\''] {
        for n in 1..=8usize {
            for (term_name, terminator) in TERMINATORS {
                let input = doc(quote, n, terminator);
                let result = catch_unwind(AssertUnwindSafe(|| parse_turtle(&input)));
                assert!(result.is_ok(), "panic for {quote} run {n} + {term_name}");
                cells += 1;
                let parsed = result.expect("no panic");
                let err = parsed.expect_err(&format!(
                    "{quote} run {n} + {term_name}: no cell may fall back to success"
                ));
                let msg = err.to_string();
                if is_dangling(n) {
                    dangling_cells += 1;
                    assert!(
                        msg.contains("Parse error: Turtle:"),
                        "{quote} run {n} + {term_name}: expected oxttl error, got: {msg}"
                    );
                }
            }
        }
    }
    assert_eq!(cells, 96);
    assert_eq!(dangling_cells, 60);
}

#[test]
fn r5_1_exact_repro_newline_terminated_dangling_runs() {
    for n in [1usize, 7] {
        let input = doc('"', n, " ; :q owl:imports .\n");
        let err =
            parse_turtle(&input).expect_err("round-4 accepted this with one axiom; must now fail");
        assert!(
            err.to_string().contains("Parse error: Turtle:"),
            "wrong error for run {n}: {err}"
        );
    }
}

#[test]
fn r5_1_properly_closed_literals_with_each_terminator_still_parse() {
    for quote in ['"', '\''] {
        for (term_name, terminator) in TERMINATORS {
            let head = format!(
                "@prefix : <http://example.org/> .\n\
                 :s :p {q}text{q}",
                q = quote
            );
            // The `;` terminator supplies the statement continuation itself;
            // every other terminator needs the closing dot first.
            let input = if term_name == "semi" {
                // A real object (not a valueless `owl:imports`) so the
                // control exercises parsing, not the imports check.
                format!("{head} ; :q :o .\n")
            } else {
                format!("{head} .{terminator}")
            };
            parse_turtle(&input)
                .unwrap_or_else(|e| panic!("closed literal + {term_name} must parse: {e}"));
        }
    }
    let closed = "@prefix : <http://example.org/> .\n:s :p \"\"\"text\"\"\" .\n";
    parse_turtle(closed)
        .unwrap_or_else(|e| panic!("closed long literal + newline must parse: {e}"));
}
