//! Specification loading, hard lexical caps and honest fail-open validation
//! (F49-T2 fix wave).
//!
//! # Trust model
//!
//! An operator spec is untrusted input.  Every structural bound below is
//! enforced **lexically, before any RTLola parser call**, because the release
//! profile uses `panic = "abort"`: a panic inside the upstream parser or
//! lowering cannot be caught and would abort the whole reasoning process.
//! `catch_unwind` around the parse only helps unwind builds and is not part
//! of the release mitigation.
//!
//! Covered by fail-open: file read errors, oversize, invalid UTF-8, NUL,
//! forbidden keywords, window bounds, recursion/token/depth caps, parse
//! errors returned as `Err`, and setup/evaluation errors returned as `Err`.
//! Not covered: a panic inside RTLola's parser/lowering under `panic = "abort"`.
//! The lexical caps are the mitigation and the residual risk is documented.
//!
//! Parsing happens exactly once, on the caller's 32 MB main stack, via
//! `rtlola_frontend::parse`; the resulting IR moves into the monitor thread
//! and is fed to `ConfigBuilder::with_ir`.  `spec_str` (which calls
//! `process::exit(1)` on a parse error) is never used.

use std::{fmt, path::Path};

use rtlola_interpreter::rtlola_frontend::{ParserConfig, mir::RtLolaMir, parse};

/// Maximum accepted operator spec size.  The file is rejected *before*
/// parsing when more than this many bytes are present.
pub const MAX_SPEC_BYTES: usize = 256 * 1024;
/// Maximum delimiter nesting depth.  RTLola 0.12 does not expose a parser
/// depth limit, so this lexical pre-pass is the enforced bound.
pub const MAX_SPEC_DEPTH: u32 = 32;
/// Maximum number of `if` keywords.  RTLola ternaries (`if c then a else b`)
/// carry no delimiters, so the depth cap cannot bound recursion; ~300 nested
/// ternaries were measured to exhaust a 2 MB stack.  128 is far above any
/// legitimate monitoring rule and still well below the 16 MB monitor stack.
pub const MAX_IF_KEYWORDS: usize = 128;
/// Maximum number of lexical tokens (identifier/number/keyword runs, each
/// structural delimiter and each operator character).  Operators are counted
/// individually on purpose: a chain like `a+a+…` has no delimiters and no
/// `if`, yet drives recursive expression lowering. The built-in spec is 113
/// tokens; 2_000 leaves a ~17.7x margin for real custom rules while bounding
/// expression-chain recursion well below the 16 MB monitor stack.
pub const MAX_TOKENS: usize = 2_000;
/// Largest accepted numeric bound on `over_discrete:` / `over_time:` windows.
/// A 10-million-event window was measured at 223.7 MiB RSS before any event;
/// 10_000 is orders of magnitude above a useful monitoring window while
/// keeping interpreter state bounded.
pub const MAX_WINDOW_BOUND: f64 = 10_000.0;
/// Number of input streams in the built-in contract (and in every custom spec
/// that wants to receive events).
pub const INPUT_COUNT: usize = 6;

/// The shipped, deterministic built-in specification.
pub const BUILTIN_SPEC: &str = include_str!("default.rtlola");

/// Operator-authored built-in trigger message → frozen static metric label.
/// Name-based (not positional): reordering triggers in `default.rtlola`
/// cannot remap a metric label.
pub const BUILTIN_TRIGGER_LABELS: [(&str, &str); 5] = [
    ("operation duration above 1000 ms", "slow_operation"),
    ("more than two failures within ten events", "error_burst"),
    ("resident memory above 1 GiB", "high_memory"),
    ("inconsistent ontology observed", "inconsistency"),
    (
        "failure with no subsequent success (staleness)",
        "missed_success",
    ),
];
pub const BUILTIN_RULE_LABELS: [&str; 5] = [
    "slow_operation",
    "error_burst",
    "high_memory",
    "inconsistency",
    "missed_success",
];
pub const CUSTOM_RULE_LABEL: &str = "custom";

/// Every rejection reason is operator-facing text; none becomes a metric label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecError {
    EmptyPath,
    TooLarge { bytes: usize },
    Io(String),
    InvalidUtf8,
    NulByte,
    ForbiddenKeyword(&'static str),
    WindowTooLarge(String),
    WindowNotNumeric,
    TooManyIfs { count: usize },
    TooManyTokens { count: usize },
    TooDeep { depth: u32 },
    Invalid(String),
}

impl fmt::Display for SpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPath => write!(f, "monitor spec path is empty"),
            Self::TooLarge { bytes } => write!(
                f,
                "monitor spec is {bytes} bytes; limit is {MAX_SPEC_BYTES} bytes"
            ),
            Self::Io(message) => write!(f, "monitor spec could not be read: {message}"),
            Self::InvalidUtf8 => write!(f, "monitor spec is not valid UTF-8"),
            Self::NulByte => write!(f, "monitor spec contains a NUL byte"),
            Self::ForbiddenKeyword(word) => {
                write!(f, "monitor spec uses the unsupported keyword '{word}'")
            }
            Self::WindowTooLarge(value) => write!(
                f,
                "monitor spec window bound {value} exceeds {MAX_WINDOW_BOUND}"
            ),
            Self::WindowNotNumeric => write!(f, "monitor spec window bound must be numeric"),
            Self::TooManyIfs { count } => write!(
                f,
                "monitor spec has {count} conditional expressions; limit is {MAX_IF_KEYWORDS}"
            ),
            Self::TooManyTokens { count } => {
                write!(f, "monitor spec has {count} tokens; limit is {MAX_TOKENS}")
            }
            Self::TooDeep { depth } => write!(
                f,
                "monitor spec nesting depth {depth} exceeds {MAX_SPEC_DEPTH}"
            ),
            Self::Invalid(message) => write!(f, "monitor spec is invalid: {message}"),
        }
    }
}

impl std::error::Error for SpecError {}

/// Read an operator spec with a bounded read and a pre-parse size cap.
///
/// At most `MAX_SPEC_BYTES + 1` bytes are pulled from the file: one extra byte
/// is enough to prove the file is over the cap without reading the rest.
pub fn read_spec_file(path: &Path) -> Result<String, SpecError> {
    if path.as_os_str().is_empty() {
        return Err(SpecError::EmptyPath);
    }
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|error| SpecError::Io(error.to_string()))?;
    let mut bytes = Vec::new();
    let mut bounded = file.take(MAX_SPEC_BYTES as u64 + 1);
    let read = bounded
        .read_to_end(&mut bytes)
        .map_err(|error| SpecError::Io(error.to_string()))?;
    if read > MAX_SPEC_BYTES {
        return Err(SpecError::TooLarge { bytes: read });
    }
    String::from_utf8(bytes).map_err(|_| SpecError::InvalidUtf8)
}

/// Lexically validate the spec, then parse it exactly once and return its IR.
///
/// All caps run before the parser; a rejection is always a clean `SpecError`.
pub fn validate_spec_text(spec: &str) -> Result<RtLolaMir, SpecError> {
    // Check order: blank strings/comments → size/NUL → include → depth →
    // conditionals → window bounds → tokens. Every check runs before parse.
    let code = blank_strings_and_comments(spec);

    if spec.len() > MAX_SPEC_BYTES {
        return Err(SpecError::TooLarge { bytes: spec.len() });
    }
    if spec.as_bytes().contains(&0) {
        return Err(SpecError::NulByte);
    }
    if let Some(keyword) = first_forbidden_keyword(&code) {
        return Err(SpecError::ForbiddenKeyword(keyword));
    }
    let depth = nesting_depth(&code);
    if depth > MAX_SPEC_DEPTH {
        return Err(SpecError::TooDeep { depth });
    }
    let ifs = count_keyword(&code, b"if");
    if ifs > MAX_IF_KEYWORDS {
        return Err(SpecError::TooManyIfs { count: ifs });
    }
    match first_oversized_window(&code) {
        Ok(Some(value)) => return Err(SpecError::WindowTooLarge(value)),
        Err(()) => return Err(SpecError::WindowNotNumeric),
        Ok(None) => {}
    }
    let tokens = count_tokens(&code);
    if tokens > MAX_TOKENS {
        return Err(SpecError::TooManyTokens { count: tokens });
    }

    // Only validated text reaches the parser. `catch_unwind` helps unwind
    // builds; under release `panic = "abort"` the lexical caps above are the
    // actual mitigation, as documented in the module header.
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let config = ParserConfig::for_string(spec.to_owned());
        parse(&config)
    }));
    match parsed {
        Ok(Ok(ir)) => Ok(ir),
        Ok(Err(error)) => Err(SpecError::Invalid(error.to_string())),
        Err(_) => Err(SpecError::Invalid(
            "parser aborted on an unsupported construct".to_owned(),
        )),
    }
}

/// Replace string/comment contents with spaces, preserving length and LF.
fn blank_strings_and_comments(spec: &str) -> String {
    let bytes = spec.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            out.push(b' ');
            out.push(b' ');
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    out.push(b' ');
                    out.push(b' ');
                    i += 2;
                    break;
                }
                out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                i += 1;
            }
            continue;
        }
        if b == b'"' {
            out.push(b' ');
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    out.push(b' ');
                    if i + 1 < bytes.len() {
                        out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
                    }
                    i += 2;
                } else if bytes[i] == b'"' {
                    out.push(b' ');
                    i += 1;
                    break;
                } else {
                    out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
                    i += 1;
                }
            }
            continue;
        }
        out.push(b);
        i += 1;
    }
    // Every source byte became one output byte, so UTF-8 validity is kept.
    String::from_utf8(out).unwrap_or_else(|_| spec.to_owned())
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Count whole-word occurrences of an ASCII keyword outside strings/comments.
fn count_keyword(code: &str, keyword: &[u8]) -> usize {
    let bytes = code.as_bytes();
    if keyword.is_empty() || bytes.len() < keyword.len() {
        return 0;
    }
    (0..=bytes.len() - keyword.len())
        .filter(|&i| {
            bytes[i..i + keyword.len()] == *keyword
                && (i == 0 || !is_word_byte(bytes[i - 1]))
                && (i + keyword.len() == bytes.len() || !is_word_byte(bytes[i + keyword.len()]))
        })
        .count()
}

/// `include` is reserved in rtlola-hir and crashes rtlola-parser 0.5.0's
/// lowering (`unreachable!()`); reject it before any parser call.
fn first_forbidden_keyword(code: &str) -> Option<&'static str> {
    for keyword in [b"include".as_slice()] {
        if count_keyword(code, keyword) > 0 {
            return Some("include");
        }
    }
    None
}

/// Byte offset of the next whole-word occurrence of an ASCII identifier at or
/// after `from`. Comments/strings are already blanked, so `over_discrete/*x*/:`
/// is seen as `over_discrete   :` and `my_over_discrete` never matches.
fn find_word(code: &str, word: &[u8], from: usize) -> Option<usize> {
    let bytes = code.as_bytes();
    let mut start = from;
    while start + word.len() <= bytes.len() {
        let relative = bytes[start..]
            .windows(word.len())
            .position(|window| window == word)?;
        let at = start + relative;
        let before_ok = at == 0 || !is_word_byte(bytes[at - 1]);
        let after = at + word.len();
        let after_ok = after == bytes.len() || !is_word_byte(bytes[after]);
        if before_ok && after_ok {
            return Some(at);
        }
        start = at + 1;
    }
    None
}

/// Grammar-faithful window-bound scan: RTLola's `FunctionArg` grammar allows
/// whitespace/comments between the identifier and the colon, and the colon is
/// optional, so the old contiguous `over_discrete:` match could be bypassed
/// with `over_discrete : 10000000` or `over_discrete/*x*/: 10000000`.
/// Every occurrence of both markers is checked. `Ok(Some(value))` is a
/// too-large literal; `Err(())` means the bound was not numeric.
fn first_oversized_window(code: &str) -> Result<Option<String>, ()> {
    let bytes = code.as_bytes();
    for marker in [b"over_discrete".as_slice(), b"over_time".as_slice()] {
        let mut from = 0usize;
        while let Some(at) = find_word(code, marker, from) {
            let mut i = at + marker.len();
            // Blanked comments are spaces, so this covers both real whitespace
            // and the `/*x*/` bypass.
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            // The colon is optional in `FunctionArg = (Ident ~ ":")? ~ Expr`.
            if i < bytes.len() && bytes[i] == b':' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
            }
            let number_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'.' {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                let exponent_start = i;
                i += 1;
                if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                    i += 1;
                }
                let digits_start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i == digits_start {
                    i = exponent_start;
                }
            }
            if i == number_start {
                return Err(());
            }
            // Optional unit suffix (`s`, `ms`, …) is written text, not a
            // separate bound; only the numeric literal itself is capped.
            let number_end = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            let literal = std::str::from_utf8(&bytes[number_start..i]).unwrap_or("?");
            let numeric = std::str::from_utf8(&bytes[number_start..number_end]).unwrap_or("?");
            let value: f64 = match numeric.parse() {
                Ok(value) => value,
                Err(_) => return Err(()),
            };
            if !value.is_finite() || value > MAX_WINDOW_BOUND {
                return Ok(Some(literal.to_owned()));
            }
            from = i.max(at + marker.len());
        }
    }
    Ok(None)
}

fn nesting_depth(code: &str) -> u32 {
    let mut depth = 0u32;
    for b in code.bytes() {
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                if depth > MAX_SPEC_DEPTH {
                    return depth;
                }
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

/// A token is a maximal run of ASCII identifier/number/keyword characters, or
/// one structural delimiter `(){}[],:;`, one ASCII operator `+-*/%<>=!&|?`, or
/// one non-ASCII codepoint. Counting operators — including Unicode operators
/// such as `∧` and `¬` — individually bounds delimiter-free recursion chains;
/// a byte-based scan folded their UTF-8 bytes into a word run and let a 5 000
/// term chain reach the parser. Strings and comments are blanked before this
/// scan, so legitimate Unicode rule messages are unaffected.
fn count_tokens(code: &str) -> usize {
    let mut count = 0usize;
    let mut in_word = false;
    for ch in code.chars() {
        if !ch.is_ascii() {
            count += 1;
            in_word = false;
            continue;
        }
        let b = ch as u8;
        if b.is_ascii_whitespace() {
            in_word = false;
        } else if matches!(
            b,
            b'(' | b')'
                | b'['
                | b']'
                | b'{'
                | b'}'
                | b','
                | b':'
                | b';'
                | b'+'
                | b'-'
                | b'*'
                | b'/'
                | b'%'
                | b'<'
                | b'>'
                | b'='
                | b'!'
                | b'&'
                | b'|'
                | b'?'
        ) {
            count += 1;
            in_word = false;
        } else if !in_word {
            count += 1;
            in_word = true;
        }
    }
    count
}

/// Oversized window bound of the code portion of a spec (test-only helper).
#[doc(hidden)]
#[allow(clippy::result_unit_err)]
pub fn window_bound_for_tests(spec: &str) -> Result<Option<String>, ()> {
    first_oversized_window(&blank_strings_and_comments(spec))
}

/// Token count of the code portion of a spec (test-only visibility helper).
#[doc(hidden)]
#[must_use]
pub fn token_count_for_tests(spec: &str) -> usize {
    count_tokens(&blank_strings_and_comments(spec))
}

/// Map an operator-authored trigger message to a static metric label.
/// Name-based mapping is independent of trigger declaration order.
#[must_use]
pub fn label_for_trigger(builtin: bool, message: &str) -> &'static str {
    if builtin {
        BUILTIN_TRIGGER_LABELS
            .iter()
            .find(|(text, _)| *text == message)
            .map_or(CUSTOM_RULE_LABEL, |(_, label)| *label)
    } else {
        CUSTOM_RULE_LABEL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_spec_passes_all_caps_and_parses_once() {
        let ir = validate_spec_text(BUILTIN_SPEC).expect("built-in spec must validate");
        assert_eq!(ir.triggers.len(), 5);
        assert_eq!(ir.inputs.len(), INPUT_COUNT);
    }

    #[test]
    fn depth_cap_counts_nesting_but_not_strings_or_comments() {
        let mut nested = String::from("input a: UInt64\noutput b := ");
        for _ in 0..MAX_SPEC_DEPTH + 1 {
            nested.push('(');
        }
        nested.push_str("a // )))\n");
        assert!(nesting_depth(&blank_strings_and_comments(&nested)) > MAX_SPEC_DEPTH);
        let comment = format!("// {}((((\ninput a: UInt64\n", "(".repeat(100));
        assert_eq!(nesting_depth(&blank_strings_and_comments(&comment)), 0);
    }

    #[test]
    fn oversized_text_is_rejected_before_parse() {
        let huge = format!("input a: UInt64\n// {}\n", "x".repeat(MAX_SPEC_BYTES));
        assert!(matches!(
            validate_spec_text(&huge),
            Err(SpecError::TooLarge { .. })
        ));
    }

    #[test]
    fn include_is_rejected_before_any_parser_call() {
        for spec in [
            format!("{BUILTIN_SPEC}\ninclude \"x\"\n"),
            format!("{BUILTIN_SPEC}\ninclude \"/etc/passwd\"\n"),
            format!("{BUILTIN_SPEC}\ninclude \"http://example.invalid/x\"\n"),
        ] {
            assert!(matches!(
                validate_spec_text(&spec),
                Err(SpecError::ForbiddenKeyword("include"))
            ));
        }
    }

    #[test]
    fn if_cap_rejects_nested_ternaries_without_delimiters() {
        let mut spec = String::from("input a: Bool\noutput b := ");
        for _ in 0..300 {
            spec.push_str("if a then ");
        }
        spec.push_str("a");
        for _ in 0..300 {
            spec.push_str(" else a");
        }
        spec.push('\n');
        assert!(matches!(
            validate_spec_text(&spec),
            Err(SpecError::TooManyIfs { .. })
        ));
    }

    #[test]
    fn window_bounds_are_capped() {
        for bad in ["10000000", "1e9", "1000000000", "abc"] {
            let spec = format!(
                "{BUILTIN_SPEC}\noutput z := op_error.aggregate(over_discrete: {bad}, using: sum)\n"
            );
            assert!(
                matches!(
                    validate_spec_text(&spec),
                    Err(SpecError::WindowTooLarge(_) | SpecError::WindowNotNumeric)
                ),
                "bound {bad} must be rejected"
            );
        }
        let ok = format!(
            "{BUILTIN_SPEC}\noutput z := op_error.aggregate(over_discrete: 10000, using: sum)\n"
        );
        assert!(validate_spec_text(&ok).is_ok(), "10_000 must be accepted");
    }

    #[test]
    fn window_cap_is_grammar_faithful() {
        // Whitespace and blanked comments between the identifier and the
        // colon must not bypass the cap (rtlola FunctionArg grammar).
        for marker in [
            "over_discrete : 10000000",
            "over_discrete/*x*/: 10000000",
            "over_time : 10001",
        ] {
            let spec =
                format!("{BUILTIN_SPEC}\noutput z := op_error.aggregate({marker}, using: sum)\n");
            assert!(
                window_bound_for_tests(&spec).is_ok_and(|bound| bound.is_some()),
                "grammar-faithful scan must catch {marker} before parse"
            );
            assert!(
                matches!(validate_spec_text(&spec), Err(SpecError::WindowTooLarge(_))),
                "{marker} must be rejected before parse"
            );
        }
        // Every occurrence is checked, not just the first one.
        let multiple = format!(
            "{BUILTIN_SPEC}\noutput z := op_error.aggregate(over_discrete: 10, using: sum)\n\
             output w := op_error.aggregate(over_discrete : 10000000, using: sum)\n"
        );
        assert!(matches!(
            validate_spec_text(&multiple),
            Err(SpecError::WindowTooLarge(_))
        ));

        // Word boundaries and positive controls.
        let lookalike = format!(
            "{BUILTIN_SPEC}\noutput z := op_error.aggregate(my_over_discrete: 10000000, using: sum)\n"
        );
        assert!(
            !matches!(
                validate_spec_text(&lookalike),
                Err(SpecError::WindowTooLarge(_))
            ),
            "my_over_discrete must not match the marker inside a longer identifier"
        );
        for ok in ["over_discrete : 10000", "// comment\nover_discrete : 10"] {
            let spec =
                format!("{BUILTIN_SPEC}\noutput z := op_error.aggregate({ok}, using: sum)\n");
            assert!(validate_spec_text(&spec).is_ok(), "{ok} must be accepted");
        }
    }

    #[test]
    fn nul_and_token_cap_are_enforced() {
        let nul = format!("{BUILTIN_SPEC}\n\0");
        assert!(matches!(validate_spec_text(&nul), Err(SpecError::NulByte)));
        let many = format!(
            "input a: UInt64\noutput b := {}\n",
            "a+".repeat(MAX_TOKENS / 2 + 1)
        );
        assert!(matches!(
            validate_spec_text(&many),
            Err(SpecError::TooManyTokens { .. })
        ));
    }

    #[test]
    fn unicode_operators_are_counted_as_tokens_before_parsing() {
        for (operator, repeats) in [("∧", 5_000usize), ("¬", 20_000)] {
            let spec = format!(
                "input a: UInt64\noutput b := a{}\n",
                operator.repeat(repeats)
            );
            assert!(
                token_count_for_tests(&spec) > MAX_TOKENS,
                "byte-based counting would fold {repeats} Unicode operators into one word"
            );
            assert!(
                matches!(
                    validate_spec_text(&spec),
                    Err(SpecError::TooManyTokens { .. })
                ),
                "{repeats} Unicode operators must be rejected before the parser"
            );
        }
    }

    #[test]
    fn unicode_messages_inside_strings_are_allowed() {
        let spec = format!("{BUILTIN_SPEC}\n// tést ∧ ¬\n");
        assert!(validate_spec_text(&spec).is_ok());
        let message = spec_with_unicode_message();
        assert!(validate_spec_text(&message).is_ok());
    }

    fn spec_with_unicode_message() -> String {
        format!(
            "{BUILTIN_SPEC}\noutput unicode_probe := op_duration_ms > 5\n\
             trigger unicode_probe \"règle ∧ valide ¬\"\n"
        )
    }

    #[test]
    fn label_mapping_is_name_based() {
        for (message, label) in BUILTIN_TRIGGER_LABELS {
            assert_eq!(label_for_trigger(true, message), label);
        }
        assert_eq!(label_for_trigger(true, "unknown"), CUSTOM_RULE_LABEL);
        assert_eq!(
            label_for_trigger(false, BUILTIN_TRIGGER_LABELS[0].0),
            CUSTOM_RULE_LABEL
        );
    }
}
