//! Output binding for SWRL built-in atoms (DL-safe materializer support).
//!
//! The materializer evaluates a body `SWRLAtom::BuiltInAtom` in one of two
//! shapes:
//!
//! * **filter** — every argument is bound: the atom succeeds iff the
//!   built-in holds for the bound values;
//! * **output binding** — the first argument is an *unbound variable* and
//!   every input after it is bound: the materializer computes the built-in's
//!   value and binds the variable, so later body atoms and head atoms can
//!   use it.  W3C SWRL puts the output argument first:
//!   `swrlb:add(?z, ?a, ?b)` means `?z = ?a + ?b`.
//!
//! Only **deterministic** built-ins whose value is a pure function of their
//! inputs get an output slot (see [`output_builtin`]).  Comparisons
//! (`swrlb:lessThan`, …) are predicates without an output and stay plain
//! filters; built-ins outside [`output_builtin`] (unknown IRIs, list,
//! regex, date-time, …) stay filters too — an *unknown* built-in is a
//! failing filter, warned once per materialization run by the caller.
//!
//! # Contract
//!
//! * The output slot is **argument 0**; inputs are arguments `1..`.
//!   [`BuiltinOutput::input_arity`] is the number of inputs that must
//!   follow the output (`None` = variadic, currently only
//!   `swrlb:stringConcat`, which accepts ≥ 1 input strings).
//! * An atom whose argument count equals `input_arity()` exactly (no output
//!   slot — e.g. the historical two-argument `swrlb:add(?a, ?b)`) can only
//!   *filter*, never bind: evaluating such an atom as a value is a failing
//!   filter, preserving the pre-output-binding behaviour.
//! * Values are computed locally with **overflow-safe** arithmetic
//!   (`checked_*`): integer overflow is an `Err` — the rule instance is
//!   dropped with a warning — instead of a debug-build panic or a wrapped
//!   (wrong) value in release builds.
//! * [`swrl_value_to_literal`] converts a computed value into the literal
//!   that gets bound.  Non-finite floats and value kinds without a
//!   faithful XSD lexical form are rejected (`None` ⇒ the instance is
//!   dropped), so the materializer never emits a malformed literal.
//! * [`values_equivalent`] compares a computed value against an
//!   already-bound output argument; it is numeric-aware (`3` ≡ `3.0`)
//!   because the math built-ins may legitimately produce `xsd:integer` or
//!   `xsd:double` for the same mathematical value.

use crate::ontology::{IRI, Literal};
use crate::swrl::builtins::SWRLValue;
use crate::{Error, Result};
use std::cmp::Ordering;

/// Built-ins whose first argument is an output slot.
///
/// See the module documentation for the evaluation contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuiltinOutput {
    Add,
    Subtract,
    Multiply,
    Divide,
    Mod,
    Pow,
    Abs,
    /// `swrlb:stringConcat` is variadic: ≥ 1 input strings.
    Concat,
    StringLength,
    /// Byte-indexed `substring(string, start, end)` (registry semantics:
    /// bounds-checked with `str::get`, so it never panics on non-character
    /// boundaries or negative indices).
    Substring,
    UpperCase,
    LowerCase,
    Floor,
    Ceiling,
    Round,
}

/// The deterministic built-in registered under `iri` that can bind its
/// first argument, or `None` when `iri` has no output mode.
pub(crate) fn output_builtin(iri: &IRI) -> Option<BuiltinOutput> {
    Some(match iri.as_str() {
        "http://www.w3.org/2003/11/swrlb#add" => BuiltinOutput::Add,
        "http://www.w3.org/2003/11/swrlb#subtract" => BuiltinOutput::Subtract,
        "http://www.w3.org/2003/11/swrlb#multiply" => BuiltinOutput::Multiply,
        "http://www.w3.org/2003/11/swrlb#divide" => BuiltinOutput::Divide,
        "http://www.w3.org/2003/11/swrlb#mod" => BuiltinOutput::Mod,
        "http://www.w3.org/2003/11/swrlb#pow" => BuiltinOutput::Pow,
        "http://www.w3.org/2003/11/swrlb#abs" => BuiltinOutput::Abs,
        "http://www.w3.org/2003/11/swrlb#stringConcat" => BuiltinOutput::Concat,
        "http://www.w3.org/2003/11/swrlb#stringLength" => BuiltinOutput::StringLength,
        "http://www.w3.org/2003/11/swrlb#substring" => BuiltinOutput::Substring,
        "http://www.w3.org/2003/11/swrlb#upperCase" => BuiltinOutput::UpperCase,
        "http://www.w3.org/2003/11/swrlb#lowerCase" => BuiltinOutput::LowerCase,
        "http://www.w3.org/2003/11/swrlb#floor" => BuiltinOutput::Floor,
        "http://www.w3.org/2003/11/swrlb#ceiling" => BuiltinOutput::Ceiling,
        "http://www.w3.org/2003/11/swrlb#round" => BuiltinOutput::Round,
        _ => return None,
    })
}

impl BuiltinOutput {
    /// The exact number of inputs that must follow the output slot, or
    /// `None` for the variadic `Concat` (≥ 1 inputs).
    #[must_use]
    pub(crate) fn input_arity(&self) -> Option<usize> {
        match self {
            Self::Concat => None,
            Self::Add | Self::Subtract | Self::Multiply | Self::Divide | Self::Mod | Self::Pow => {
                Some(2)
            }
            Self::Substring => Some(3),
            Self::Abs
            | Self::StringLength
            | Self::UpperCase
            | Self::LowerCase
            | Self::Floor
            | Self::Ceiling
            | Self::Round => Some(1),
        }
    }

    /// Whether `argument_count` arguments form an output-first atom for
    /// this built-in (`inputs + 1`, or ≥ 2 for the variadic `Concat`).
    #[must_use]
    pub(crate) fn has_output_slot(&self, argument_count: usize) -> bool {
        match self.input_arity() {
            Some(inputs) => argument_count == inputs + 1,
            None => argument_count >= 2,
        }
    }

    /// Whether `argument_count` arguments form the legacy, output-less
    /// shape (`inputs` exactly) — such an atom can only filter.
    #[must_use]
    pub(crate) fn is_input_only_shape(&self, argument_count: usize) -> bool {
        match self.input_arity() {
            Some(inputs) => argument_count == inputs,
            None => argument_count == 1,
        }
    }

    /// Compute the value of the built-in for the given (all bound) inputs.
    ///
    /// Returns `Err` for wrong input counts, type errors,
    /// division/modulo by zero, invalid substring indices and integer
    /// overflow; the caller drops the rule instance with a warning.
    pub(crate) fn compute(&self, inputs: &[SWRLValue]) -> Result<SWRLValue> {
        match self.input_arity() {
            Some(expected) if inputs.len() != expected => {
                return Err(Error::reasoning(format!(
                    "{self:?} expects {expected} input argument(s), got {}",
                    inputs.len()
                )));
            }
            None if inputs.is_empty() => {
                return Err(Error::reasoning(
                    "StringConcat expects at least one input argument",
                ));
            }
            _ => {}
        }

        match self {
            Self::Add => {
                let (a, b) = numeric_pair(inputs, "Add")?;
                Ok(match (a, b) {
                    (Num::Int(x), Num::Int(y)) => SWRLValue::Integer(
                        x.checked_add(y)
                            .ok_or_else(|| Error::reasoning("Add integer overflow"))?,
                    ),
                    (x, y) => SWRLValue::Float(x.as_f64() + y.as_f64()),
                })
            }
            Self::Subtract => {
                let (a, b) = numeric_pair(inputs, "Subtract")?;
                Ok(match (a, b) {
                    (Num::Int(x), Num::Int(y)) => SWRLValue::Integer(
                        x.checked_sub(y)
                            .ok_or_else(|| Error::reasoning("Subtract integer overflow"))?,
                    ),
                    (x, y) => SWRLValue::Float(x.as_f64() - y.as_f64()),
                })
            }
            Self::Multiply => {
                let (a, b) = numeric_pair(inputs, "Multiply")?;
                Ok(match (a, b) {
                    (Num::Int(x), Num::Int(y)) => SWRLValue::Integer(
                        x.checked_mul(y)
                            .ok_or_else(|| Error::reasoning("Multiply integer overflow"))?,
                    ),
                    (x, y) => SWRLValue::Float(x.as_f64() * y.as_f64()),
                })
            }
            Self::Divide => {
                let (a, b) = numeric_pair(inputs, "Divide")?;
                // Registry semantics: integer division yields a float.
                match (a, b) {
                    (Num::Int(x), Num::Int(y)) => {
                        if y == 0 {
                            return Err(Error::reasoning("Division by zero"));
                        }
                        Ok(SWRLValue::Float(x as f64 / y as f64))
                    }
                    (x, y) => {
                        let (x, y) = (x.as_f64(), y.as_f64());
                        if y == 0.0 {
                            return Err(Error::reasoning("Division by zero"));
                        }
                        Ok(SWRLValue::Float(x / y))
                    }
                }
            }
            Self::Mod => {
                let (a, b) = numeric_pair(inputs, "Mod")?;
                match (a, b) {
                    (Num::Int(x), Num::Int(y)) => {
                        if y == 0 {
                            return Err(Error::reasoning("Modulo by zero"));
                        }
                        // `checked_rem` also rejects i64::MIN % -1.
                        x.checked_rem(y)
                            .map(SWRLValue::Integer)
                            .ok_or_else(|| Error::reasoning("Mod integer overflow"))
                    }
                    (x, y) => {
                        let (x, y) = (x.as_f64(), y.as_f64());
                        if y == 0.0 {
                            return Err(Error::reasoning("Modulo by zero"));
                        }
                        Ok(SWRLValue::Float(x % y))
                    }
                }
            }
            Self::Pow => {
                let (a, b) = numeric_pair(inputs, "Pow")?;
                Ok(SWRLValue::Float(a.as_f64().powf(b.as_f64())))
            }
            Self::Abs => Ok(match first_numeric(inputs, "Abs")? {
                Num::Int(x) => SWRLValue::Integer(
                    x.checked_abs()
                        .ok_or_else(|| Error::reasoning("Abs integer overflow"))?,
                ),
                Num::Float(x) => SWRLValue::Float(x.abs()),
            }),
            Self::Concat => {
                let mut out = String::new();
                for input in inputs {
                    match input {
                        SWRLValue::String(part) => out.push_str(part),
                        _ => {
                            return Err(Error::reasoning("StringConcat requires string arguments"));
                        }
                    }
                }
                Ok(SWRLValue::String(out))
            }
            Self::StringLength => {
                let input = single_string(inputs, "StringLength")?;
                Ok(SWRLValue::Integer(
                    i64::try_from(input.chars().count()).unwrap_or(i64::MAX),
                ))
            }
            Self::Substring => {
                let (input, start, end) = match (&inputs[0], &inputs[1], &inputs[2]) {
                    (SWRLValue::String(s), SWRLValue::Integer(start), SWRLValue::Integer(end)) => {
                        (s, *start, *end)
                    }
                    _ => {
                        return Err(Error::reasoning(
                            "Substring requires string and integer arguments",
                        ));
                    }
                };
                if start < 0 || end < 0 || start > end {
                    return Err(Error::reasoning("Invalid substring indices"));
                }
                input
                    .get(start as usize..end as usize)
                    .map(|slice| SWRLValue::String(slice.to_string()))
                    .ok_or_else(|| Error::reasoning("Invalid substring indices"))
            }
            Self::UpperCase => Ok(SWRLValue::String(
                single_string(inputs, "UpperCase")?.to_uppercase(),
            )),
            Self::LowerCase => Ok(SWRLValue::String(
                single_string(inputs, "LowerCase")?.to_lowercase(),
            )),
            Self::Floor | Self::Ceiling | Self::Round => {
                let who = match self {
                    Self::Floor => "Floor",
                    Self::Ceiling => "Ceiling",
                    _ => "Round",
                };
                match &inputs[0] {
                    // floor/ceil/round of an integer is the integer itself
                    // (the registry predicates only accept float inputs;
                    // the materializer accepts both, which is strictly
                    // more defined behaviour).
                    SWRLValue::Integer(value) => Ok(SWRLValue::Integer(*value)),
                    SWRLValue::Float(value) => {
                        let result = match self {
                            Self::Floor => value.floor(),
                            Self::Ceiling => value.ceil(),
                            _ => value.round(),
                        };
                        // Emit an integer while the result is exactly
                        // representable as i64, otherwise keep the float
                        // (the caller rejects non-finite values).
                        if result >= i64::MIN as f64 && result < i64::MAX as f64 {
                            Ok(SWRLValue::Integer(result as i64))
                        } else {
                            Ok(SWRLValue::Float(result))
                        }
                    }
                    _ => Err(Error::reasoning(format!("{who} requires numeric argument"))),
                }
            }
        }
    }
}

/// A numeric argument of a math built-in.
#[derive(Debug, Clone, Copy)]
enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    fn parse(value: &SWRLValue) -> Option<Self> {
        match value {
            SWRLValue::Integer(integer) => Some(Self::Int(*integer)),
            SWRLValue::Float(float) => Some(Self::Float(*float)),
            _ => None,
        }
    }

    fn as_f64(self) -> f64 {
        match self {
            Self::Int(integer) => integer as f64,
            Self::Float(float) => float,
        }
    }
}

/// Parse the first input of a unary math built-in.
fn first_numeric(inputs: &[SWRLValue], who: &str) -> Result<Num> {
    inputs
        .first()
        .and_then(Num::parse)
        .ok_or_else(|| Error::reasoning(format!("{who} requires numeric arguments")))
}

/// Parse the two numeric inputs of a binary math built-in.
fn numeric_pair(inputs: &[SWRLValue], who: &str) -> Result<(Num, Num)> {
    let parse = |value: &SWRLValue| {
        Num::parse(value)
            .ok_or_else(|| Error::reasoning(format!("{who} requires numeric arguments")))
    };
    Ok((parse(&inputs[0])?, parse(&inputs[1])?))
}

/// The single string input of a unary string built-in.
fn single_string<'a>(inputs: &'a [SWRLValue], who: &str) -> Result<&'a str> {
    match inputs.first() {
        Some(SWRLValue::String(value)) => Ok(value),
        _ => Err(Error::reasoning(format!("{who} requires string argument"))),
    }
}

/// Convert a computed built-in value into the literal bound to the output
/// variable.  Returns `None` for value kinds without a faithful XSD
/// lexical form (date-times, URIs, individuals, verbatim literals) and for
/// non-finite floats — the caller drops the instance rather than emitting
/// a malformed literal.
pub(crate) fn swrl_value_to_literal(value: &SWRLValue) -> Option<Literal> {
    fn xsd(local: &str) -> IRI {
        IRI::new(&format!("http://www.w3.org/2001/XMLSchema#{local}"))
    }
    match value {
        SWRLValue::Integer(integer) => {
            Some(Literal::with_datatype(integer.to_string(), xsd("integer")))
        }
        SWRLValue::Float(float) if float.is_finite() => {
            Some(Literal::with_datatype(float.to_string(), xsd("double")))
        }
        SWRLValue::Decimal(decimal) if decimal.is_finite() => {
            Some(Literal::with_datatype(decimal.to_string(), xsd("decimal")))
        }
        SWRLValue::String(string) => Some(Literal::with_datatype(string.clone(), xsd("string"))),
        SWRLValue::Boolean(boolean) => {
            Some(Literal::with_datatype(boolean.to_string(), xsd("boolean")))
        }
        _ => None,
    }
}

/// Compare a computed built-in value with an already-bound output value.
///
/// Integer/float pairs compare numerically (`3` ≡ `3.0`) because the math
/// built-ins may produce either type for the same mathematical value;
/// everything else uses exact equality (NaN never equals NaN, matching the
/// registry predicates).
pub(crate) fn values_equivalent(left: &SWRLValue, right: &SWRLValue) -> bool {
    match (left, right) {
        (SWRLValue::Integer(integer), SWRLValue::Float(float))
        | (SWRLValue::Float(float), SWRLValue::Integer(integer)) => {
            (*integer as f64).partial_cmp(float) == Some(Ordering::Equal)
        }
        _ => left == right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn integer(value: i64) -> SWRLValue {
        SWRLValue::Integer(value)
    }

    fn float(value: f64) -> SWRLValue {
        SWRLValue::Float(value)
    }

    fn string(value: &str) -> SWRLValue {
        SWRLValue::String(value.to_string())
    }

    #[test]
    fn output_specs_cover_the_documented_builtins() {
        let output = |local: &str| {
            output_builtin(&IRI::new(&format!(
                "http://www.w3.org/2003/11/swrlb#{local}"
            )))
        };
        assert!(output("add").is_some());
        assert!(output("stringConcat").is_some());
        assert!(output("substring").is_some());
        assert!(output("abs").is_some());
        assert!(output("floor").is_some());
        assert!(output("ceiling").is_some());
        assert!(output("round").is_some());
        assert!(output("mod").is_some());
        assert!(output("pow").is_some());
        // Predicates and unknown IRIs have no output mode.
        assert!(output("lessThan").is_none());
        assert!(output("equal").is_none());
        assert!(output("notARealBuiltIn").is_none());
    }

    #[test]
    fn output_shape_detection_matches_the_w3c_argument_order() {
        let add = output_builtin(&IRI::new("http://www.w3.org/2003/11/swrlb#add")).expect("add");
        assert!(add.has_output_slot(3), "add(out, a, b)");
        assert!(add.is_input_only_shape(2), "legacy add(a, b)");
        assert!(!add.has_output_slot(2));
        assert!(!add.is_input_only_shape(3));

        let concat = output_builtin(&IRI::new("http://www.w3.org/2003/11/swrlb#stringConcat"))
            .expect("stringConcat");
        assert!(concat.has_output_slot(3));
        assert!(concat.has_output_slot(4), "variadic inputs");
        assert!(concat.is_input_only_shape(1));
        assert!(!concat.has_output_slot(1));
    }

    #[test]
    fn arithmetic_is_checked_and_matches_registry_semantics() {
        let add = BuiltinOutput::Add;
        assert_eq!(
            add.compute(&[integer(2), integer(3)]).expect("add"),
            integer(5)
        );
        assert_eq!(
            add.compute(&[integer(2), float(0.5)]).expect("add"),
            float(2.5)
        );
        assert!(add.compute(&[integer(i64::MAX), integer(1)]).is_err());

        let divide = BuiltinOutput::Divide;
        assert_eq!(
            divide.compute(&[integer(7), integer(2)]).expect("divide"),
            float(3.5),
            "integer division yields a float (registry semantics)"
        );
        assert!(divide.compute(&[integer(1), integer(0)]).is_err());

        let modulo = BuiltinOutput::Mod;
        assert_eq!(
            modulo.compute(&[integer(7), integer(3)]).expect("mod"),
            integer(1)
        );
        assert!(modulo.compute(&[integer(i64::MIN), integer(-1)]).is_err());

        let abs = BuiltinOutput::Abs;
        assert_eq!(abs.compute(&[integer(-4)]).expect("abs"), integer(4));
        assert!(abs.compute(&[integer(i64::MIN)]).is_err());
    }

    #[test]
    fn rounding_builtins_produce_integers() {
        let floor = BuiltinOutput::Floor;
        assert_eq!(floor.compute(&[float(3.7)]).expect("floor"), integer(3));
        assert_eq!(floor.compute(&[float(-1.5)]).expect("floor"), integer(-2));
        assert_eq!(floor.compute(&[integer(10)]).expect("floor"), integer(10));

        let ceiling = BuiltinOutput::Ceiling;
        assert_eq!(ceiling.compute(&[float(3.2)]).expect("ceil"), integer(4));

        let round = BuiltinOutput::Round;
        assert_eq!(round.compute(&[float(3.5)]).expect("round"), integer(4));
        assert_eq!(round.compute(&[float(-3.5)]).expect("round"), integer(-4));
    }

    #[test]
    fn string_builtins_computate_deterministically() {
        let concat = BuiltinOutput::Concat;
        assert_eq!(
            concat
                .compute(&[string("Hello, "), string("world")])
                .expect("concat"),
            string("Hello, world")
        );
        assert!(concat.compute(&[integer(1), string("x")]).is_err());

        let length = BuiltinOutput::StringLength;
        assert_eq!(length.compute(&[string("abcd")]).expect("len"), integer(4));
        // Code points, not bytes (SWRL stringLength semantics).
        assert_eq!(length.compute(&[string("héllo")]).expect("len"), integer(5));

        let substring = BuiltinOutput::Substring;
        assert_eq!(
            substring
                .compute(&[string("hello"), integer(1), integer(3)])
                .expect("substring"),
            string("el")
        );
        // Bounds-checked: never panics on bad indices.
        assert!(
            substring
                .compute(&[string("hello"), integer(3), integer(1)])
                .is_err()
        );
        assert!(
            substring
                .compute(&[string("hello"), integer(0), integer(99)])
                .is_err()
        );
        assert!(
            substring
                .compute(&[string("hello"), integer(-1), integer(2)])
                .is_err()
        );
    }

    #[test]
    fn literal_conversion_rejects_malformed_values() {
        assert_eq!(
            swrl_value_to_literal(&integer(7)).expect("int"),
            Literal::with_datatype(
                "7".to_string(),
                IRI::new("http://www.w3.org/2001/XMLSchema#integer")
            )
        );
        assert_eq!(
            swrl_value_to_literal(&string("x")).expect("string"),
            Literal::with_datatype(
                "x".to_string(),
                IRI::new("http://www.w3.org/2001/XMLSchema#string")
            )
        );
        assert!(swrl_value_to_literal(&float(f64::NAN)).is_none());
        assert!(swrl_value_to_literal(&float(f64::INFINITY)).is_none());
        assert!(
            swrl_value_to_literal(&SWRLValue::Individual(crate::ontology::Individual::Named(
                crate::ontology::NamedIndividual {
                    iri: IRI::new("http://ex.org/a")
                }
            )))
            .is_none()
        );
    }

    #[test]
    fn value_equivalence_is_numeric_aware() {
        assert!(values_equivalent(&integer(3), &float(3.0)));
        assert!(values_equivalent(&float(3.0), &integer(3)));
        assert!(!values_equivalent(&integer(3), &float(3.5)));
        assert!(!values_equivalent(&float(f64::NAN), &float(f64::NAN)));
        assert!(values_equivalent(&string("a"), &string("a")));
        assert!(!values_equivalent(&string("a"), &string("b")));
    }
}
