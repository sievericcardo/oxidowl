use crate::error::OxidowlError;
use crate::ontology::axioms::AxiomId;
use std::collections::{HashMap, HashSet};
use std::str::FromStr;

/// Complete OWL 2 Datatype Map implementation according to Section 4 of OWL 2 Specification
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OWL2Datatype {
    // Core XML Schema datatypes (Section 4.2)
    String,
    Boolean,
    Decimal,
    Float,
    Double,
    DateTime,
    Time,
    Date,
    GYearMonth,
    GYear,
    GMonthDay,
    GDay,
    GMonth,
    Duration,
    DateTimeStamp,
    Base64Binary,
    HexBinary,
    AnyURI,

    // Numeric datatypes derived from decimal and integer (Section 4.3)
    Integer,
    NonNegativeInteger,
    NonPositiveInteger,
    PositiveInteger,
    NegativeInteger,
    Long,
    Int,
    Short,
    Byte,
    UnsignedLong,
    UnsignedInt,
    UnsignedShort,
    UnsignedByte,

    // RDF datatypes (Section 4.5)
    XMLLiteral,
    Literal,
    PlainLiteral,

    // OWL 2 specific datatypes (Section 4.1)
    Real,
    Rational,

    // ── Extended XSD string subtypes ──
    NormalizedString,
    Token,
    Language,
    Name,
    NCName,
    NMTOKEN,
    NMTOKENS,

    // ── XSD duration subtypes ──
    DayTimeDuration,
    YearMonthDuration,

    // ── RDF extended datatypes ──
    LangString,
    RdfText,

    // ── OWL extended ──
    RdfPlainLiteral,
    RdfXMLLiteral,
}

impl OWL2Datatype {
    /// Get the IRI for this datatype
    #[must_use]
    pub fn iri(&self) -> crate::ontology::IRI {
        let iri_string = match self {
            // XML Schema datatypes
            OWL2Datatype::String => "http://www.w3.org/2001/XMLSchema#string",
            OWL2Datatype::Boolean => "http://www.w3.org/2001/XMLSchema#boolean",
            OWL2Datatype::Decimal => "http://www.w3.org/2001/XMLSchema#decimal",
            OWL2Datatype::Float => "http://www.w3.org/2001/XMLSchema#float",
            OWL2Datatype::Double => "http://www.w3.org/2001/XMLSchema#double",
            OWL2Datatype::DateTime => "http://www.w3.org/2001/XMLSchema#dateTime",
            OWL2Datatype::Time => "http://www.w3.org/2001/XMLSchema#time",
            OWL2Datatype::Date => "http://www.w3.org/2001/XMLSchema#date",
            OWL2Datatype::GYearMonth => "http://www.w3.org/2001/XMLSchema#gYearMonth",
            OWL2Datatype::GYear => "http://www.w3.org/2001/XMLSchema#gYear",
            OWL2Datatype::GMonthDay => "http://www.w3.org/2001/XMLSchema#gMonthDay",
            OWL2Datatype::GDay => "http://www.w3.org/2001/XMLSchema#gDay",
            OWL2Datatype::GMonth => "http://www.w3.org/2001/XMLSchema#gMonth",
            OWL2Datatype::Duration => "http://www.w3.org/2001/XMLSchema#duration",
            OWL2Datatype::DateTimeStamp => "http://www.w3.org/2001/XMLSchema#dateTimeStamp",
            OWL2Datatype::Base64Binary => "http://www.w3.org/2001/XMLSchema#base64Binary",
            OWL2Datatype::HexBinary => "http://www.w3.org/2001/XMLSchema#hexBinary",
            OWL2Datatype::AnyURI => "http://www.w3.org/2001/XMLSchema#anyURI",

            // Numeric datatypes
            OWL2Datatype::Integer => "http://www.w3.org/2001/XMLSchema#integer",
            OWL2Datatype::NonNegativeInteger => {
                "http://www.w3.org/2001/XMLSchema#nonNegativeInteger"
            }
            OWL2Datatype::NonPositiveInteger => {
                "http://www.w3.org/2001/XMLSchema#nonPositiveInteger"
            }
            OWL2Datatype::PositiveInteger => "http://www.w3.org/2001/XMLSchema#positiveInteger",
            OWL2Datatype::NegativeInteger => "http://www.w3.org/2001/XMLSchema#negativeInteger",
            OWL2Datatype::Long => "http://www.w3.org/2001/XMLSchema#long",
            OWL2Datatype::Int => "http://www.w3.org/2001/XMLSchema#int",
            OWL2Datatype::Short => "http://www.w3.org/2001/XMLSchema#short",
            OWL2Datatype::Byte => "http://www.w3.org/2001/XMLSchema#byte",
            OWL2Datatype::UnsignedLong => "http://www.w3.org/2001/XMLSchema#unsignedLong",
            OWL2Datatype::UnsignedInt => "http://www.w3.org/2001/XMLSchema#unsignedInt",
            OWL2Datatype::UnsignedShort => "http://www.w3.org/2001/XMLSchema#unsignedShort",
            OWL2Datatype::UnsignedByte => "http://www.w3.org/2001/XMLSchema#unsignedByte",

            // RDF datatypes
            OWL2Datatype::XMLLiteral => "http://www.w3.org/1999/02/22-rdf-syntax-ns#XMLLiteral",
            OWL2Datatype::Literal => "http://www.w3.org/2000/01/rdf-schema#Literal",
            OWL2Datatype::PlainLiteral => "http://www.w3.org/1999/02/22-rdf-syntax-ns#PlainLiteral",

            // OWL 2 datatypes
            OWL2Datatype::Real => "http://www.w3.org/2002/07/owl#real",
            OWL2Datatype::Rational => "http://www.w3.org/2002/07/owl#rational",

            // Extended string subtypes
            OWL2Datatype::NormalizedString => "http://www.w3.org/2001/XMLSchema#normalizedString",
            OWL2Datatype::Token => "http://www.w3.org/2001/XMLSchema#token",
            OWL2Datatype::Language => "http://www.w3.org/2001/XMLSchema#language",
            OWL2Datatype::Name => "http://www.w3.org/2001/XMLSchema#Name",
            OWL2Datatype::NCName => "http://www.w3.org/2001/XMLSchema#NCName",
            OWL2Datatype::NMTOKEN => "http://www.w3.org/2001/XMLSchema#NMTOKEN",
            OWL2Datatype::NMTOKENS => "http://www.w3.org/2001/XMLSchema#NMTOKENS",

            // Duration subtypes
            OWL2Datatype::DayTimeDuration => "http://www.w3.org/2001/XMLSchema#dayTimeDuration",
            OWL2Datatype::YearMonthDuration => "http://www.w3.org/2001/XMLSchema#yearMonthDuration",

            // RDF extended
            OWL2Datatype::LangString => "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString",
            OWL2Datatype::RdfText => "http://www.w3.org/1999/02/22-rdf-syntax-ns#HTML",

            // OWL extended (aliases)
            OWL2Datatype::RdfPlainLiteral => {
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#PlainLiteral"
            }
            OWL2Datatype::RdfXMLLiteral => "http://www.w3.org/1999/02/22-rdf-syntax-ns#XMLLiteral",
        };

        crate::ontology::IRI::new(iri_string)
    }

    /// Check if this datatype is numeric
    #[must_use]
    pub fn is_numeric(&self) -> bool {
        matches!(
            self,
            OWL2Datatype::Decimal
                | OWL2Datatype::Float
                | OWL2Datatype::Double
                | OWL2Datatype::Integer
                | OWL2Datatype::NonNegativeInteger
                | OWL2Datatype::NonPositiveInteger
                | OWL2Datatype::PositiveInteger
                | OWL2Datatype::NegativeInteger
                | OWL2Datatype::Long
                | OWL2Datatype::Int
                | OWL2Datatype::Short
                | OWL2Datatype::Byte
                | OWL2Datatype::UnsignedLong
                | OWL2Datatype::UnsignedInt
                | OWL2Datatype::UnsignedShort
                | OWL2Datatype::UnsignedByte
                | OWL2Datatype::Real
                | OWL2Datatype::Rational
        )
    }

    /// Check if this datatype is a date/time type
    #[must_use]
    pub fn is_datetime(&self) -> bool {
        matches!(
            self,
            OWL2Datatype::DateTime
                | OWL2Datatype::Time
                | OWL2Datatype::Date
                | OWL2Datatype::GYearMonth
                | OWL2Datatype::GYear
                | OWL2Datatype::GMonthDay
                | OWL2Datatype::GDay
                | OWL2Datatype::GMonth
                | OWL2Datatype::Duration
                | OWL2Datatype::DateTimeStamp
        )
    }

    /// Check if this datatype supports ordering
    #[must_use]
    pub fn is_ordered(&self) -> bool {
        self.is_numeric() || self.is_datetime() || matches!(self, OWL2Datatype::String)
    }

    /// Get the parent datatype in the hierarchy
    #[must_use]
    pub fn parent_datatype(&self) -> Option<OWL2Datatype> {
        match self {
            // Integer hierarchy
            OWL2Datatype::Integer => Some(OWL2Datatype::Decimal),
            OWL2Datatype::NonNegativeInteger => Some(OWL2Datatype::Integer),
            OWL2Datatype::NonPositiveInteger => Some(OWL2Datatype::Integer),
            OWL2Datatype::PositiveInteger => Some(OWL2Datatype::NonNegativeInteger),
            OWL2Datatype::NegativeInteger => Some(OWL2Datatype::NonPositiveInteger),
            OWL2Datatype::Long => Some(OWL2Datatype::Integer),
            OWL2Datatype::Int => Some(OWL2Datatype::Long),
            OWL2Datatype::Short => Some(OWL2Datatype::Int),
            OWL2Datatype::Byte => Some(OWL2Datatype::Short),
            OWL2Datatype::UnsignedLong => Some(OWL2Datatype::NonNegativeInteger),
            OWL2Datatype::UnsignedInt => Some(OWL2Datatype::UnsignedLong),
            OWL2Datatype::UnsignedShort => Some(OWL2Datatype::UnsignedInt),
            OWL2Datatype::UnsignedByte => Some(OWL2Datatype::UnsignedShort),

            // Real hierarchy
            OWL2Datatype::Decimal => Some(OWL2Datatype::Real),
            OWL2Datatype::Rational => Some(OWL2Datatype::Real),

            _ => None,
        }
    }
}

impl FromStr for OWL2Datatype {
    type Err = OxidowlError;

    fn from_str(iri: &str) -> Result<Self, Self::Err> {
        match iri {
            "http://www.w3.org/2001/XMLSchema#string" => Ok(OWL2Datatype::String),
            "http://www.w3.org/2001/XMLSchema#boolean" => Ok(OWL2Datatype::Boolean),
            "http://www.w3.org/2001/XMLSchema#decimal" => Ok(OWL2Datatype::Decimal),
            "http://www.w3.org/2001/XMLSchema#float" => Ok(OWL2Datatype::Float),
            "http://www.w3.org/2001/XMLSchema#double" => Ok(OWL2Datatype::Double),
            "http://www.w3.org/2001/XMLSchema#dateTime" => Ok(OWL2Datatype::DateTime),
            "http://www.w3.org/2001/XMLSchema#time" => Ok(OWL2Datatype::Time),
            "http://www.w3.org/2001/XMLSchema#date" => Ok(OWL2Datatype::Date),
            "http://www.w3.org/2001/XMLSchema#gYearMonth" => Ok(OWL2Datatype::GYearMonth),
            "http://www.w3.org/2001/XMLSchema#gYear" => Ok(OWL2Datatype::GYear),
            "http://www.w3.org/2001/XMLSchema#gMonthDay" => Ok(OWL2Datatype::GMonthDay),
            "http://www.w3.org/2001/XMLSchema#gDay" => Ok(OWL2Datatype::GDay),
            "http://www.w3.org/2001/XMLSchema#gMonth" => Ok(OWL2Datatype::GMonth),
            "http://www.w3.org/2001/XMLSchema#duration" => Ok(OWL2Datatype::Duration),
            "http://www.w3.org/2001/XMLSchema#dateTimeStamp" => Ok(OWL2Datatype::DateTimeStamp),
            "http://www.w3.org/2001/XMLSchema#base64Binary" => Ok(OWL2Datatype::Base64Binary),
            "http://www.w3.org/2001/XMLSchema#hexBinary" => Ok(OWL2Datatype::HexBinary),
            "http://www.w3.org/2001/XMLSchema#anyURI" => Ok(OWL2Datatype::AnyURI),
            "http://www.w3.org/2001/XMLSchema#integer" => Ok(OWL2Datatype::Integer),
            "http://www.w3.org/2001/XMLSchema#nonNegativeInteger" => {
                Ok(OWL2Datatype::NonNegativeInteger)
            }
            "http://www.w3.org/2001/XMLSchema#nonPositiveInteger" => {
                Ok(OWL2Datatype::NonPositiveInteger)
            }
            "http://www.w3.org/2001/XMLSchema#positiveInteger" => Ok(OWL2Datatype::PositiveInteger),
            "http://www.w3.org/2001/XMLSchema#negativeInteger" => Ok(OWL2Datatype::NegativeInteger),
            "http://www.w3.org/2001/XMLSchema#long" => Ok(OWL2Datatype::Long),
            "http://www.w3.org/2001/XMLSchema#int" => Ok(OWL2Datatype::Int),
            "http://www.w3.org/2001/XMLSchema#short" => Ok(OWL2Datatype::Short),
            "http://www.w3.org/2001/XMLSchema#byte" => Ok(OWL2Datatype::Byte),
            "http://www.w3.org/2001/XMLSchema#unsignedLong" => Ok(OWL2Datatype::UnsignedLong),
            "http://www.w3.org/2001/XMLSchema#unsignedInt" => Ok(OWL2Datatype::UnsignedInt),
            "http://www.w3.org/2001/XMLSchema#unsignedShort" => Ok(OWL2Datatype::UnsignedShort),
            "http://www.w3.org/2001/XMLSchema#unsignedByte" => Ok(OWL2Datatype::UnsignedByte),
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#XMLLiteral" => Ok(OWL2Datatype::XMLLiteral),
            "http://www.w3.org/2000/01/rdf-schema#Literal" => Ok(OWL2Datatype::Literal),
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#PlainLiteral" => {
                Ok(OWL2Datatype::PlainLiteral)
            }
            "http://www.w3.org/2002/07/owl#real" => Ok(OWL2Datatype::Real),
            "http://www.w3.org/2002/07/owl#rational" => Ok(OWL2Datatype::Rational),
            "http://www.w3.org/2001/XMLSchema#normalizedString" => {
                Ok(OWL2Datatype::NormalizedString)
            }
            "http://www.w3.org/2001/XMLSchema#token" => Ok(OWL2Datatype::Token),
            "http://www.w3.org/2001/XMLSchema#language" => Ok(OWL2Datatype::Language),
            "http://www.w3.org/2001/XMLSchema#Name" => Ok(OWL2Datatype::Name),
            "http://www.w3.org/2001/XMLSchema#NCName" => Ok(OWL2Datatype::NCName),
            "http://www.w3.org/2001/XMLSchema#NMTOKEN" => Ok(OWL2Datatype::NMTOKEN),
            "http://www.w3.org/2001/XMLSchema#NMTOKENS" => Ok(OWL2Datatype::NMTOKENS),
            "http://www.w3.org/2001/XMLSchema#dayTimeDuration" => Ok(OWL2Datatype::DayTimeDuration),
            "http://www.w3.org/2001/XMLSchema#yearMonthDuration" => {
                Ok(OWL2Datatype::YearMonthDuration)
            }
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString" => Ok(OWL2Datatype::LangString),
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#HTML" => Ok(OWL2Datatype::RdfText),
            _ => Err(OxidowlError::InvalidDatatype(format!(
                "Unknown datatype IRI: {iri}"
            ))),
        }
    }
}

// ── DatatypeCategory ─────────────────────────────────────────────────────────

/// Category for OWL 2 datatype classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatatypeCategory {
    Numeric,
    String,
    Time,
    Boolean,
    Binary,
    URI,
    RdfSpecial,
    OwlSpecial,
}

// ── Exact numeric & temporal value model (B4a) ───────────────────────────────
//
// The value-space model shared by `DatatypeManager` and
// `crate::core::reasoner::datatype_validation`:
//
// * exact arithmetic for the `xsd:decimal` / `xsd:integer` / `owl:rational`
//   family (`i128` integer, `(coefficient, scale)` decimal, reduced fraction) —
//   never `f64`, so `9007199254740993` and `9007199254740992` stay distinct;
// * IEEE-754 `f32`/`f64` **only** for `xsd:float`/`xsd:double`;
// * a parsed seven-property model for the date/time datatypes.
//
// Every comparison is *checked*: when an exact comparison would overflow
// `i128`, or the values are incomparable (`NaN`, a `dateTime` with a timezone
// versus one without), the result is `None` — an explicit "indeterminate" that
// callers treat as *not equal / not satisfied*. An overflow never silently
// degrades to an `f64` rounding.

/// Numeric family of a value space.
///
/// XML Schema declares the value spaces of *primitive* datatypes pairwise
/// disjoint (XSD 1.1 §2.2.3: "the value spaces of primitive datatypes are
/// disjoint, even in cases where the abstractions they represent might be
/// thought of as having values in common"), so `"2"^^xsd:decimal` and
/// `"2"^^xsd:double` denote different values and `xsd:decimal ⊓ xsd:double` is
/// the empty value space. HermiT 1.4.6.519 agrees: `decimal ⊓ double`,
/// `float ⊓ double` and `owl:rational ⊓ double` are unsatisfiable while
/// `decimal ⊓ integer` and `decimal ⊓ owl:rational` are satisfiable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NumericFamily {
    /// The exact rational numbers: `xsd:decimal`, the whole `xsd:integer`
    /// family, `owl:rational` and exact-lexical `owl:real`.
    Exact,
    /// `xsd:float` (IEEE-754 binary32).
    Float,
    /// `xsd:double` (IEEE-754 binary64).
    Double,
}

/// A numeric value in one of the three families of [`NumericFamily`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Numeric {
    /// Integer value (all `xsd:integer` subtypes, and fraction-free
    /// `owl:rational`/`owl:real` lexicals).
    Int(i128),
    /// Exact decimal `coeff × 10^{-scale}` (`xsd:decimal`).
    Dec {
        /// Signed unscaled coefficient.
        coeff: i128,
        /// Number of digits after the decimal point (already trimmed).
        scale: u32,
    },
    /// Reduced fraction `num / den` with `den > 0` (`owl:rational`/`owl:real`).
    Rat {
        /// Signed numerator.
        num: i128,
        /// Positive denominator.
        den: i128,
    },
    /// `xsd:float`.
    Float(f32),
    /// `xsd:double`.
    Double(f64),
}

impl Numeric {
    /// The value family this value belongs to.
    #[must_use]
    pub(crate) fn family(&self) -> NumericFamily {
        match self {
            Numeric::Int(_) | Numeric::Dec { .. } | Numeric::Rat { .. } => NumericFamily::Exact,
            Numeric::Float(_) => NumericFamily::Float,
            Numeric::Double(_) => NumericFamily::Double,
        }
    }

    /// Parse an *exact* numeric lexical form: integer (`-17`), decimal
    /// (`1.5`, `.5`, `5.`) or fraction (`1/3`).
    ///
    /// Returns `None` for exponent notation, `INF`/`NaN` (not exact numerics),
    /// malformed input and coefficients that overflow `i128`.
    #[must_use]
    pub(crate) fn parse_exact(lexical: &str) -> Option<Numeric> {
        let s = lexical.trim();
        if s.is_empty() {
            return None;
        }
        if let Some((n, d)) = s.split_once('/') {
            let num = i128::from_str(n.trim()).ok()?;
            let den = i128::from_str(d.trim()).ok()?;
            if den == 0 {
                return None;
            }
            return Numeric::reduce(num, den);
        }
        let body = s.strip_prefix(['+', '-']).unwrap_or(s);
        if body.is_empty() {
            return None;
        }
        let dots = body.bytes().filter(|b| *b == b'.').count();
        if dots > 1 {
            return None;
        }
        let digits: String = body
            .bytes()
            .filter(u8::is_ascii_digit)
            .map(char::from)
            .collect();
        if digits.is_empty() || digits.len() + dots != body.len() {
            return None;
        }
        let mut coeff = i128::from_str(&digits).ok()?;
        if s.starts_with('-') && coeff != 0 {
            coeff = -coeff;
        }
        let mut scale = if dots == 0 {
            0
        } else {
            (body.len() - body.find('.').unwrap_or(0) - 1) as u32
        };
        // Trim trailing zeros so `1.10` and `1.1` share one representation.
        while scale > 0 && coeff != 0 && coeff % 10 == 0 {
            coeff /= 10;
            scale -= 1;
        }
        if scale == 0 {
            Some(Numeric::Int(coeff))
        } else {
            Some(Numeric::Dec { coeff, scale })
        }
    }

    /// Reduce a fraction (normalising the sign onto the numerator) and collapse
    /// `den == 1` into an integer. `None` only on `i128::MIN` negation.
    fn reduce(num: i128, den: i128) -> Option<Numeric> {
        let (mut n, mut d) = if den < 0 {
            (num.checked_neg()?, den.checked_neg()?)
        } else {
            (num, den)
        };
        let mut a = n.unsigned_abs();
        let mut b = d.unsigned_abs();
        while b != 0 {
            let t = a % b;
            a = b;
            b = t;
        }
        if a > 1 {
            let g = i128::try_from(a).ok()?;
            n /= g;
            d /= g;
        }
        if d == 1 {
            Some(Numeric::Int(n))
        } else {
            Some(Numeric::Rat { num: n, den: d })
        }
    }

    /// Whether `lexical` is a well-formed *integer* lexical form
    /// (optional sign + digits only).
    #[must_use]
    pub(crate) fn is_integer_lexical(lexical: &str) -> bool {
        let s = lexical.trim();
        let body = s.strip_prefix(['+', '-']).unwrap_or(s);
        !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit())
    }

    /// Whether `lexical` is a well-formed `xsd:decimal` lexical form
    /// (integer or decimal, no exponent, no fraction).
    #[must_use]
    pub(crate) fn is_decimal_lexical(lexical: &str) -> bool {
        matches!(
            Numeric::parse_exact(lexical),
            Some(Numeric::Int(_) | Numeric::Dec { .. })
        )
    }

    /// Whether `lexical` is a numeric lexical form that maps into the exact
    /// value space of `owl:real` / `owl:rational` (integer, decimal or
    /// fraction — never `INF`, `NaN` or exponent notation).
    #[must_use]
    pub(crate) fn is_exact_numeric_lexical(lexical: &str) -> bool {
        Numeric::parse_exact(lexical).is_some()
    }

    /// Parse a numeric lexical form according to a (possibly absent)
    /// declared datatype.
    ///
    /// * `xsd:float` / `xsd:double` parse as IEEE-754;
    /// * `xsd:decimal`, the integer family, `owl:rational` and `owl:real`
    ///   parse exactly;
    /// * a non-numeric declared datatype yields `None` (not numerically
    ///   comparable);
    /// * no declared datatype → the lexical form is inferred (exact first,
    ///   exponent/`INF`/`NaN` spellings as `xsd:double`).
    #[must_use]
    pub(crate) fn parse_for(lexical: &str, datatype: Option<&OWL2Datatype>) -> Option<Numeric> {
        use OWL2Datatype as D;
        match datatype {
            Some(D::Float) => Some(Numeric::Float(lexical.trim().parse::<f32>().ok()?)),
            Some(D::Double) => Some(Numeric::Double(lexical.trim().parse::<f64>().ok()?)),
            Some(D::Integer)
            | Some(D::NonNegativeInteger)
            | Some(D::NonPositiveInteger)
            | Some(D::PositiveInteger)
            | Some(D::NegativeInteger)
            | Some(D::Long)
            | Some(D::Int)
            | Some(D::Short)
            | Some(D::Byte)
            | Some(D::UnsignedLong)
            | Some(D::UnsignedInt)
            | Some(D::UnsignedShort)
            | Some(D::UnsignedByte)
            | Some(D::Decimal)
            | Some(D::Rational)
            | Some(D::Real) => Numeric::parse_exact(lexical),
            Some(_) => None,
            None => Numeric::parse_inferred(lexical),
        }
    }

    /// Infer the numeric value of a lexical form with no declared datatype.
    #[must_use]
    pub(crate) fn parse_inferred(lexical: &str) -> Option<Numeric> {
        if let Some(n) = Numeric::parse_exact(lexical) {
            return Some(n);
        }
        let s = lexical.trim();
        let looks_ieee = s.contains('e')
            || s.contains('E')
            || s.eq_ignore_ascii_case("inf")
            || s.eq_ignore_ascii_case("+inf")
            || s.eq_ignore_ascii_case("-inf")
            || s.eq_ignore_ascii_case("nan")
            || s.eq_ignore_ascii_case("+nan")
            || s.eq_ignore_ascii_case("-nan");
        if !looks_ieee {
            return None;
        }
        Some(Numeric::Double(s.parse::<f64>().ok()?))
    }

    /// Exact ordering of two numeric values across families.
    ///
    /// Returns `None` when the comparison is indeterminate (`NaN`) or would
    /// overflow the `i128` model.
    #[must_use]
    pub(crate) fn cmp(&self, other: &Numeric) -> Option<std::cmp::Ordering> {
        use NumericFamily::*;
        let exact_ieee = |ex: &Numeric, ie: &Numeric| -> Option<std::cmp::Ordering> {
            let f = match ie {
                Numeric::Float(v) => f64::from(*v),
                Numeric::Double(v) => *v,
                _ => return None,
            };
            if f.is_nan() {
                return None;
            }
            if f == f64::INFINITY {
                return Some(std::cmp::Ordering::Less);
            }
            if f == f64::NEG_INFINITY {
                return Some(std::cmp::Ordering::Greater);
            }
            // Decompose the IEEE value into ± mantissa × 2^exp (exact).
            let bits = f.to_bits();
            let neg = bits & (1u64 << 63) != 0;
            let biased = ((bits >> 52) & 0x7FF) as u32;
            let frac = i128::from(bits & 0x000F_FFFF_FFFF_FFFF);
            let (mant, exp2) = if biased == 0 {
                (frac, -1074i32)
            } else {
                (frac | (1i128 << 52), biased as i32 - 1075)
            };
            let mant = if neg { -mant } else { mant };
            let (rn, rd) = if exp2 >= 0 {
                (mant.checked_mul(1i128.checked_shl(exp2 as u32)?)?, 1)
            } else {
                (mant, 1i128.checked_shl((-exp2) as u32)?)
            };
            let (en, ed) = ex.exact_rational()?;
            Some(en.checked_mul(rd)?.cmp(&rn.checked_mul(ed)?))
        };
        match (self.family(), other.family()) {
            (Exact, Exact) => {
                let (an, ad) = self.exact_rational()?;
                let (bn, bd) = other.exact_rational()?;
                Some(an.checked_mul(bd)?.cmp(&bn.checked_mul(ad)?))
            }
            (Float, Float) | (Float, Double) | (Double, Float) | (Double, Double) => {
                self.as_f64()?.partial_cmp(&other.as_f64()?)
            }
            (Exact, Float) | (Exact, Double) => exact_ieee(self, other),
            (Float, Exact) | (Double, Exact) => exact_ieee(other, self).map(|o| o.reverse()),
        }
    }

    /// The value as an exact rational `(num, den)` with `den > 0`,
    /// or `None` when the exact representation does not fit `i128`.
    fn exact_rational(&self) -> Option<(i128, i128)> {
        match *self {
            Numeric::Int(v) => Some((v, 1)),
            Numeric::Dec { coeff, scale } => {
                let den = 10u128
                    .checked_pow(scale)
                    .and_then(|v| i128::try_from(v).ok())?;
                Some((coeff, den))
            }
            Numeric::Rat { num, den } => Some((num, den)),
            Numeric::Float(_) | Numeric::Double(_) => None,
        }
    }

    /// The value as `f64` — exact only for the IEEE families (an `f32`
    /// widens to `f64` without loss).
    fn as_f64(&self) -> Option<f64> {
        match *self {
            Numeric::Float(v) => Some(f64::from(v)),
            Numeric::Double(v) => Some(v),
            _ => None,
        }
    }

    /// Smallest integer `≥ self`, or `None` for `NaN`/non-finite values.
    pub(crate) fn ceil_i128(&self) -> Option<i128> {
        match *self {
            Numeric::Int(v) => Some(v),
            Numeric::Dec { coeff, scale } => {
                let p = 10u128
                    .checked_pow(scale)
                    .and_then(|v| i128::try_from(v).ok())?;
                let q = coeff.div_euclid(p);
                Some(if coeff.rem_euclid(p) == 0 { q } else { q + 1 })
            }
            Numeric::Rat { num, den } => Some(if num % den == 0 {
                num / den
            } else {
                num.div_euclid(den) + 1
            }),
            Numeric::Float(v) => v.is_finite().then(|| v.ceil() as i128),
            Numeric::Double(v) => v.is_finite().then(|| v.ceil() as i128),
        }
    }

    /// Largest integer `≤ self`, or `None` for `NaN`/non-finite values.
    pub(crate) fn floor_i128(&self) -> Option<i128> {
        match *self {
            Numeric::Int(v) => Some(v),
            Numeric::Dec { coeff, scale } => {
                let p = 10u128
                    .checked_pow(scale)
                    .and_then(|v| i128::try_from(v).ok())?;
                Some(coeff.div_euclid(p))
            }
            Numeric::Rat { num, den } => Some(num.div_euclid(den)),
            Numeric::Float(v) => v.is_finite().then(|| v.floor() as i128),
            Numeric::Double(v) => v.is_finite().then(|| v.floor() as i128),
        }
    }

    /// Render back to a lexical form that is valid for the datatype the value
    /// was parsed for (exact decimal rendering keeps its scale).
    #[must_use]
    pub(crate) fn to_lexical(&self) -> String {
        match *self {
            Numeric::Int(v) => v.to_string(),
            Numeric::Dec { coeff, scale } => {
                let sign = if coeff < 0 { "-" } else { "" };
                let digits = coeff.unsigned_abs().to_string();
                if scale == 0 {
                    return format!("{sign}{digits}");
                }
                let padded = format!("{digits:0>width$}", width = scale as usize + 1);
                let split = padded.len() - scale as usize;
                format!("{sign}{}.{}", &padded[..split], &padded[split..])
            }
            Numeric::Rat { num, den } => format!("{num}/{den}"),
            // XSD spelling for the IEEE special values (`INF`/`-INF`/`NaN`);
            // Rust's `Display` would emit the non-XSD `inf`/`NaN`.
            Numeric::Float(v) if v.is_nan() => "NaN".to_string(),
            Numeric::Float(v) if v == f32::INFINITY => "INF".to_string(),
            Numeric::Float(v) if v == f32::NEG_INFINITY => "-INF".to_string(),
            Numeric::Float(v) => v.to_string(),
            Numeric::Double(v) if v.is_nan() => "NaN".to_string(),
            Numeric::Double(v) if v == f64::INFINITY => "INF".to_string(),
            Numeric::Double(v) if v == f64::NEG_INFINITY => "-INF".to_string(),
            Numeric::Double(v) => v.to_string(),
        }
    }

    /// Advance the value by `n` (integer step for integer values, one
    /// coefficient unit at the current scale for decimals, a plain addition
    /// otherwise) — used when minting seed-distinct witnesses.
    pub(crate) fn advanced(&self, n: i128) -> Numeric {
        match *self {
            Numeric::Int(v) => Numeric::Int(v.saturating_add(n)),
            Numeric::Dec { coeff, scale } => Numeric::Dec {
                coeff: coeff.saturating_add(n),
                scale,
            },
            Numeric::Rat { num, den } => Numeric::Rat {
                num: num.saturating_add(n.saturating_mul(den)),
                den,
            },
            Numeric::Float(v) => Numeric::Float(v + n as f32),
            Numeric::Double(v) => Numeric::Double(v + n as f64),
        }
    }
}

// ── Temporal model ──────────────────────────────────────────────────────────

/// The temporal "shape" of a date/time datatype. Datatypes with the same kind
/// share one value space; datatypes with different kinds are disjoint
/// (`xsd:date ⊓ xsd:dateTime` is the empty value space, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TemporalKind {
    /// `xsd:dateTime` and `xsd:dateTimeStamp`.
    DateTime,
    /// `xsd:date`.
    Date,
    /// `xsd:time`.
    Time,
    /// `xsd:gYear`.
    GYear,
    /// `xsd:gYearMonth`.
    GYearMonth,
    /// `xsd:gMonth`.
    GMonth,
    /// `xsd:gMonthDay`.
    GMonthDay,
    /// `xsd:gDay`.
    GDay,
    /// `xsd:duration` and its `dayTimeDuration`/`yearMonthDuration` subtypes.
    Duration,
}

impl TemporalKind {
    /// The kind of a built-in datatype, if it is one of the twelve temporal
    /// datatypes.
    #[must_use]
    pub(crate) fn of_datatype(dt: &OWL2Datatype) -> Option<TemporalKind> {
        use OWL2Datatype as D;
        Some(match dt {
            D::DateTime | D::DateTimeStamp => TemporalKind::DateTime,
            D::Date => TemporalKind::Date,
            D::Time => TemporalKind::Time,
            D::GYear => TemporalKind::GYear,
            D::GYearMonth => TemporalKind::GYearMonth,
            D::GMonth => TemporalKind::GMonth,
            D::GMonthDay => TemporalKind::GMonthDay,
            D::GDay => TemporalKind::GDay,
            D::Duration | D::DayTimeDuration | D::YearMonthDuration => TemporalKind::Duration,
            _ => return None,
        })
    }

    /// Infer the kind of an untyped lexical form (only used for literals and
    /// facet values without an explicit datatype).
    #[must_use]
    pub(crate) fn infer(lexical: &str) -> Option<TemporalKind> {
        let s = lexical.trim();
        let body = s.strip_prefix('-').unwrap_or(s);
        if s.starts_with("P") || s.starts_with("-P") {
            return Some(TemporalKind::Duration);
        }
        if s.contains('T') && s.contains('-') {
            return Some(TemporalKind::DateTime);
        }
        if s.starts_with("---") {
            return Some(TemporalKind::GDay);
        }
        if s.starts_with("--") {
            return Some(if body.get(2..).is_some_and(|rest| rest.contains('-')) {
                TemporalKind::GMonthDay
            } else {
                TemporalKind::GMonth
            });
        }
        if s.contains(':') {
            return Some(TemporalKind::Time);
        }
        // Strip the sign, then count `YYYY[-MM[-DD]]` components.
        let parts: Vec<&str> = body.split('-').collect();
        match parts.len() {
            3 => Some(TemporalKind::Date),
            2 => Some(TemporalKind::GYearMonth),
            1 if parts[0].bytes().all(|b| b.is_ascii_digit()) && !parts[0].is_empty() => {
                Some(TemporalKind::GYear)
            }
            _ => None,
        }
    }
}

/// A parsed temporal value in the XSD seven-property model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Temporal {
    /// Which datatype family this value belongs to.
    pub(crate) kind: TemporalKind,
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    sec: u32,
    nanos: u32,
    /// Remembered timezone offset in seconds east of UTC (`None` = absent).
    tz: Option<i32>,
    /// `duration` months component (sign already applied).
    dur_months: i128,
    /// `duration` seconds component (sign already applied, sub-second included
    /// in `dur_nanos`).
    dur_secs: i128,
    /// `duration` sub-second component (sign already applied).
    dur_nanos: i32,
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Proleptic Gregorian days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) as i64 + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Split a trailing timezone designator (`Z`, `+hh:mm`, `-hh:mm`) off a
/// lexical form. Returns `None` for a present-but-malformed offset.
fn split_tz(s: &str) -> Option<(&str, Option<i32>)> {
    if let Some(rest) = s.strip_suffix('Z') {
        return Some((rest, Some(0)));
    }
    if s.len() >= 6 {
        let (head, tz) = s.split_at(s.len() - 6);
        let b = tz.as_bytes();
        if (b[0] == b'+' || b[0] == b'-') && b[3] == b':' {
            let hours: i32 = tz[1..3].parse().ok()?;
            let minutes: i32 = tz[4..6].parse().ok()?;
            if hours > 14 || minutes > 59 || (hours == 14 && minutes != 0) {
                return None; // XSD restricts offsets to ±14:00
            }
            let offset = hours * 3600 + minutes * 60;
            return Some((head, Some(if b[0] == b'-' { -offset } else { offset })));
        }
    }
    Some((s, None))
}

/// Parse `YYYY-MM-DD` (an optional leading `-` denotes a BCE year).
fn parse_ymd(s: &str) -> Option<(i64, u32, u32)> {
    let (neg, body) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let parts: Vec<&str> = body.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let year: i64 = parts[0].parse().ok()?;
    let month: u32 = parts[1].parse().ok()?;
    let day: u32 = parts[2].parse().ok()?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    Some((if neg { -year } else { year }, month, day))
}

/// Parse `HH:MM:SS[(.fraction)]` (up to any number of fraction digits,
/// truncated to nanosecond precision).
fn parse_hms(s: &str) -> Option<(u32, u32, u32, u32)> {
    let (main, frac) = match s.split_once('.') {
        Some((m, f)) => (m, Some(f)),
        None => (s, None),
    };
    let parts: Vec<&str> = main.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let hour: u32 = parts[0].parse().ok()?;
    let minute: u32 = parts[1].parse().ok()?;
    let sec: u32 = parts[2].parse().ok()?;
    if hour > 23 || minute > 59 || sec > 59 {
        return None; // XSD 1.1 does not admit leap seconds
    }
    let nanos = match frac {
        None => 0,
        Some(f) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let mut padded = f[..f.len().min(9)].to_string();
            while padded.len() < 9 {
                padded.push('0');
            }
            padded.parse::<u32>().ok()?
        }
    };
    Some((hour, minute, sec, nanos))
}

impl Temporal {
    /// Parse a lexical form as the given temporal kind. Returns `None` when
    /// the form does not belong to that kind's lexical space (callers then
    /// fall back to lexical comparison, or to an indeterminate ordering).
    #[must_use]
    pub(crate) fn parse(lexical: &str, kind: TemporalKind) -> Option<Temporal> {
        let empty = Temporal {
            kind,
            year: 0,
            month: 0,
            day: 0,
            hour: 0,
            minute: 0,
            sec: 0,
            nanos: 0,
            tz: None,
            dur_months: 0,
            dur_secs: 0,
            dur_nanos: 0,
        };
        match kind {
            TemporalKind::Duration => Self::parse_duration(lexical, empty),
            TemporalKind::DateTime => {
                let t = lexical.find('T')?;
                let (date_part, time_part) = lexical.split_at(t);
                let time_part = &time_part[1..];
                let (time_body, tz) = split_tz(time_part)?;
                let (year, month, day) = parse_ymd(date_part)?;
                let (hour, minute, sec, nanos) = parse_hms(time_body)?;
                Some(Temporal {
                    tz,
                    year,
                    month,
                    day,
                    hour,
                    minute,
                    sec,
                    nanos,
                    ..empty
                })
            }
            TemporalKind::Date => {
                let (body, tz) = split_tz(lexical)?;
                let (year, month, day) = parse_ymd(body)?;
                Some(Temporal {
                    tz,
                    year,
                    month,
                    day,
                    ..empty
                })
            }
            TemporalKind::Time => {
                let (body, tz) = split_tz(lexical)?;
                let (hour, minute, sec, nanos) = parse_hms(body)?;
                Some(Temporal {
                    tz,
                    hour,
                    minute,
                    sec,
                    nanos,
                    ..empty
                })
            }
            TemporalKind::GYear | TemporalKind::GYearMonth => {
                let (body, tz) = split_tz(lexical)?;
                let (neg, unsigned) = match body.strip_prefix('-') {
                    Some(rest) => (true, rest),
                    None => (false, body),
                };
                let parts: Vec<&str> = unsigned.split('-').collect();
                let expected = if kind == TemporalKind::GYear { 1 } else { 2 };
                if parts.len() != expected
                    || parts
                        .iter()
                        .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
                {
                    return None;
                }
                let year: i64 = parts[0].parse().ok()?;
                let month = if expected == 2 {
                    let m: u32 = parts[1].parse().ok()?;
                    if !(1..=12).contains(&m) {
                        return None;
                    }
                    m
                } else {
                    0
                };
                Some(Temporal {
                    tz,
                    year: if neg { -year } else { year },
                    month,
                    ..empty
                })
            }
            TemporalKind::GMonth | TemporalKind::GMonthDay | TemporalKind::GDay => {
                let (body, tz) = split_tz(lexical)?;
                let (month, day_opt): (u32, Option<u32>) = if kind == TemporalKind::GDay {
                    let rest = body.strip_prefix("---")?;
                    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    (0, Some(rest.parse::<u32>().ok()?))
                } else {
                    let rest = body.strip_prefix("--")?;
                    let mut it = rest.split('-');
                    let m = it.next().unwrap_or("");
                    if m.is_empty() || !m.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    let month = m.parse::<u32>().ok()?;
                    let d = match it.next() {
                        Some(d) => {
                            if d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) {
                                return None;
                            }
                            Some(d.parse::<u32>().ok()?)
                        }
                        None => None,
                    };
                    if it.next().is_some() {
                        return None;
                    }
                    (month, d)
                };
                let day = match kind {
                    TemporalKind::GDay => {
                        let Some(d) = day_opt else {
                            return None;
                        };
                        if d == 0 || d > 31 {
                            return None;
                        }
                        d
                    }
                    TemporalKind::GMonth => {
                        if day_opt.is_some() || month == 0 || month > 12 {
                            return None;
                        }
                        0
                    }
                    TemporalKind::GMonthDay => {
                        // 2000 is a leap year, so `--02-29` is admitted.
                        let Some(d) = day_opt else {
                            return None;
                        };
                        if month == 0 || month > 12 || d == 0 || d > days_in_month(2000, month) {
                            return None;
                        }
                        d
                    }
                    _ => return None,
                };
                Some(Temporal {
                    tz,
                    month,
                    day,
                    ..empty
                })
            }
        }
    }

    /// Parse `[-]P[nY][nM][nD][T[nH][nM][n[.f]S]]?`, applying the sign to
    /// every component (XSD's negation rule) and requiring at least one
    /// component (`P` alone is not a value).
    fn parse_duration(lexical: &str, mut out: Temporal) -> Option<Temporal> {
        fn scan_segment(
            segment: &str,
            date_side: bool,
            months: &mut i128,
            secs: &mut i128,
            nanos: &mut i128,
            any: &mut bool,
        ) -> Option<()> {
            let mut digits = String::new();
            let mut chars = segment.chars().peekable();
            while let Some(c) = chars.next() {
                if c.is_ascii_digit() {
                    digits.push(c);
                    continue;
                }
                if c == '.' {
                    // Fractional seconds: digits `.` digits `S`, nowhere else.
                    if digits.is_empty() || date_side {
                        return None;
                    }
                    let mut frac = String::new();
                    while let Some(&d) = chars.peek() {
                        if d.is_ascii_digit() {
                            frac.push(d);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if chars.next() != Some('S') || frac.is_empty() {
                        return None;
                    }
                    let n: i128 = digits.parse().ok()?;
                    *secs = secs.checked_add(n)?;
                    let mut padded = frac[..frac.len().min(9)].to_string();
                    while padded.len() < 9 {
                        padded.push('0');
                    }
                    *nanos = padded.parse::<u32>().ok()? as i128;
                    *any = true;
                    digits.clear();
                    continue;
                }
                if digits.is_empty() {
                    return None;
                }
                let n: i128 = digits.parse().ok()?;
                digits.clear();
                let valid = if date_side {
                    matches!(c, 'Y' | 'M' | 'D')
                } else {
                    matches!(c, 'H' | 'M' | 'S')
                };
                if !valid {
                    return None;
                }
                match (c, date_side) {
                    ('Y', _) => *months = months.checked_add(n.checked_mul(12)?)?,
                    ('M', true) => *months = months.checked_add(n)?,
                    ('D', _) => *secs = secs.checked_add(n.checked_mul(86_400)?)?,
                    ('H', _) => *secs = secs.checked_add(n.checked_mul(3600)?)?,
                    ('M', _) => *secs = secs.checked_add(n.checked_mul(60)?)?,
                    ('S', _) => *secs = secs.checked_add(n)?,
                    _ => return None,
                }
                *any = true;
            }
            if !digits.is_empty() {
                return None; // trailing digits without a unit
            }
            Some(())
        }

        let (sign, body) = match lexical.strip_prefix('-') {
            Some(rest) => (-1i128, rest),
            None => (1i128, lexical),
        };
        let body = body.strip_prefix('P')?;
        let (date_part, time_part) = match body.split_once('T') {
            Some((d, t)) => (d, Some(t)),
            None => (body, None),
        };
        let mut months: i128 = 0;
        let mut secs: i128 = 0;
        let mut nanos: i128 = 0;
        let mut any = false;
        scan_segment(
            date_part,
            true,
            &mut months,
            &mut secs,
            &mut nanos,
            &mut any,
        )?;
        if let Some(t) = time_part {
            scan_segment(t, false, &mut months, &mut secs, &mut nanos, &mut any)?;
        }
        if !any {
            return None;
        }
        out.dur_months = months.checked_mul(sign)?;
        out.dur_secs = secs.checked_mul(sign)?;
        out.dur_nanos = i32::try_from(nanos.checked_mul(sign)?).ok()?;
        Some(out)
    }

    /// Total nanoseconds since the epoch, normalising a timezone offset to UTC.
    fn instant_nanos(&self, tz: i32) -> i128 {
        let days = days_from_civil(self.year, self.month, self.day) as i128;
        let local = days * 86_400
            + i128::from(self.hour) * 3600
            + i128::from(self.minute) * 60
            + i128::from(self.sec);
        (local - i128::from(tz)) * 1_000_000_000 + i128::from(self.nanos)
    }

    /// Seconds-of-day normalised to UTC (time values live on one day).
    fn time_nanos(&self, tz: i32) -> i128 {
        (i128::from(self.hour) * 3600 + i128::from(self.minute) * 60 + i128::from(self.sec)
            - i128::from(tz))
            * 1_000_000_000
            + i128::from(self.nanos)
    }

    /// Calendar key `(year, month, day)` for the `g*` families (unused
    /// components are `0`, which never collides with real months/days).
    fn calendar_key(&self) -> (i64, u32, u32) {
        (self.year, self.month, self.day)
    }

    /// XSD ordering of two temporal values of the same kind.
    ///
    /// Returns `None` when the values are indeterminate under XSD 1.1 §3.2.x —
    /// concretely, a `dateTime`/`time` with a timezone versus one without
    /// (a facet check against an indeterminate value must fail, not pass).
    #[must_use]
    pub(crate) fn cmp(&self, other: &Temporal) -> Option<std::cmp::Ordering> {
        if self.kind != other.kind {
            return None;
        }
        Some(match self.kind {
            TemporalKind::Duration => {
                // XSD's own duration order is partial (P1M vs P30D are
                // incomparable); facet evaluation needs a total order, so
                // months are compared first and seconds second.
                (self.dur_months, self.dur_secs, self.dur_nanos).cmp(&(
                    other.dur_months,
                    other.dur_secs,
                    other.dur_nanos,
                ))
            }
            TemporalKind::DateTime => match (self.tz, other.tz) {
                (Some(a), Some(b)) => self.instant_nanos(a).cmp(&other.instant_nanos(b)),
                (None, None) => self.instant_nanos(0).cmp(&other.instant_nanos(0)),
                _ => return None,
            },
            TemporalKind::Time => match (self.tz, other.tz) {
                (Some(a), Some(b)) => self.time_nanos(a).cmp(&other.time_nanos(b)),
                (None, None) => (self.hour, self.minute, self.sec, self.nanos).cmp(&(
                    other.hour,
                    other.minute,
                    other.sec,
                    other.nanos,
                )),
                _ => return None,
            },
            // `date` and the `g*` families compare as calendar/day numbers:
            // the remembered timezone does not shift the comparison.
            TemporalKind::Date => days_from_civil(self.year, self.month, self.day)
                .cmp(&days_from_civil(other.year, other.month, other.day)),
            TemporalKind::GYear
            | TemporalKind::GYearMonth
            | TemporalKind::GMonth
            | TemporalKind::GMonthDay
            | TemporalKind::GDay => self.calendar_key().cmp(&other.calendar_key()),
        })
    }
}

// ── OWLFacet ─────────────────────────────────────────────────────────────────

/// Constraining facets as defined in OWL 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OWLFacet {
    XsdLength,
    XsdMinLength,
    XsdMaxLength,
    XsdPattern,
    XsdMinInclusive,
    XsdMaxInclusive,
    XsdMinExclusive,
    XsdMaxExclusive,
    XsdTotalDigits,
    XsdFractionDigits,
    RdfLangRange,
}

impl OWLFacet {
    #[must_use]
    pub fn iri(&self) -> crate::ontology::IRI {
        let xsd = "http://www.w3.org/2001/XMLSchema#";
        crate::ontology::IRI::new(
            match self {
                OWLFacet::XsdLength => format!("{xsd}length"),
                OWLFacet::XsdMinLength => format!("{xsd}minLength"),
                OWLFacet::XsdMaxLength => format!("{xsd}maxLength"),
                OWLFacet::XsdPattern => format!("{xsd}pattern"),
                OWLFacet::XsdMinInclusive => format!("{xsd}minInclusive"),
                OWLFacet::XsdMaxInclusive => format!("{xsd}maxInclusive"),
                OWLFacet::XsdMinExclusive => format!("{xsd}minExclusive"),
                OWLFacet::XsdMaxExclusive => format!("{xsd}maxExclusive"),
                OWLFacet::XsdTotalDigits => format!("{xsd}totalDigits"),
                OWLFacet::XsdFractionDigits => format!("{xsd}fractionDigits"),
                OWLFacet::RdfLangRange => {
                    "http://www.w3.org/1999/02/22-rdf-syntax-ns#langRange".to_string()
                }
            }
            .as_str(),
        )
    }

    #[must_use]
    pub fn short_name(&self) -> &'static str {
        match self {
            OWLFacet::XsdLength => "length",
            OWLFacet::XsdMinLength => "minLength",
            OWLFacet::XsdMaxLength => "maxLength",
            OWLFacet::XsdPattern => "pattern",
            OWLFacet::XsdMinInclusive => "minInclusive",
            OWLFacet::XsdMaxInclusive => "maxInclusive",
            OWLFacet::XsdMinExclusive => "minExclusive",
            OWLFacet::XsdMaxExclusive => "maxExclusive",
            OWLFacet::XsdTotalDigits => "totalDigits",
            OWLFacet::XsdFractionDigits => "fractionDigits",
            OWLFacet::RdfLangRange => "langRange",
        }
    }
}

// ── Extended OWL2Datatype Methods ────────────────────────────────────────────

impl OWL2Datatype {
    /// Human-readable short name.
    #[must_use]
    pub fn short_name(&self) -> &'static str {
        match self {
            OWL2Datatype::String => "string",
            OWL2Datatype::Boolean => "boolean",
            OWL2Datatype::Decimal => "decimal",
            OWL2Datatype::Float => "float",
            OWL2Datatype::Double => "double",
            OWL2Datatype::DateTime => "dateTime",
            OWL2Datatype::Time => "time",
            OWL2Datatype::Date => "date",
            OWL2Datatype::GYearMonth => "gYearMonth",
            OWL2Datatype::GYear => "gYear",
            OWL2Datatype::GMonthDay => "gMonthDay",
            OWL2Datatype::GDay => "gDay",
            OWL2Datatype::GMonth => "gMonth",
            OWL2Datatype::Duration => "duration",
            OWL2Datatype::DateTimeStamp => "dateTimeStamp",
            OWL2Datatype::Base64Binary => "base64Binary",
            OWL2Datatype::HexBinary => "hexBinary",
            OWL2Datatype::AnyURI => "anyURI",
            OWL2Datatype::Integer => "integer",
            OWL2Datatype::NonNegativeInteger => "nonNegativeInteger",
            OWL2Datatype::NonPositiveInteger => "nonPositiveInteger",
            OWL2Datatype::PositiveInteger => "positiveInteger",
            OWL2Datatype::NegativeInteger => "negativeInteger",
            OWL2Datatype::Long => "long",
            OWL2Datatype::Int => "int",
            OWL2Datatype::Short => "short",
            OWL2Datatype::Byte => "byte",
            OWL2Datatype::UnsignedLong => "unsignedLong",
            OWL2Datatype::UnsignedInt => "unsignedInt",
            OWL2Datatype::UnsignedShort => "unsignedShort",
            OWL2Datatype::UnsignedByte => "unsignedByte",
            OWL2Datatype::XMLLiteral => "XMLLiteral",
            OWL2Datatype::Literal => "Literal",
            OWL2Datatype::PlainLiteral => "PlainLiteral",
            OWL2Datatype::Real => "real",
            OWL2Datatype::Rational => "rational",
            OWL2Datatype::NormalizedString => "normalizedString",
            OWL2Datatype::Token => "token",
            OWL2Datatype::Language => "language",
            OWL2Datatype::Name => "Name",
            OWL2Datatype::NCName => "NCName",
            OWL2Datatype::NMTOKEN => "NMTOKEN",
            OWL2Datatype::NMTOKENS => "NMTOKENS",
            OWL2Datatype::DayTimeDuration => "dayTimeDuration",
            OWL2Datatype::YearMonthDuration => "yearMonthDuration",
            OWL2Datatype::LangString => "langString",
            OWL2Datatype::RdfText => "rdf:HTML",
            OWL2Datatype::RdfPlainLiteral => "rdf:PlainLiteral",
            OWL2Datatype::RdfXMLLiteral => "rdf:XMLLiteral",
        }
    }

    /// Category for reasoning purposes.
    #[must_use]
    pub fn category(&self) -> DatatypeCategory {
        if self.is_numeric() {
            DatatypeCategory::Numeric
        } else if self.is_datetime()
            || matches!(
                self,
                OWL2Datatype::Duration
                    | OWL2Datatype::DayTimeDuration
                    | OWL2Datatype::YearMonthDuration
            )
        {
            DatatypeCategory::Time
        } else if matches!(self, OWL2Datatype::Boolean) {
            DatatypeCategory::Boolean
        } else if matches!(self, OWL2Datatype::Base64Binary | OWL2Datatype::HexBinary) {
            DatatypeCategory::Binary
        } else if matches!(self, OWL2Datatype::AnyURI) {
            DatatypeCategory::URI
        } else if matches!(self, OWL2Datatype::Real | OWL2Datatype::Rational) {
            DatatypeCategory::OwlSpecial
        } else if matches!(
            self,
            OWL2Datatype::XMLLiteral
                | OWL2Datatype::PlainLiteral
                | OWL2Datatype::RdfXMLLiteral
                | OWL2Datatype::RdfPlainLiteral
                | OWL2Datatype::LangString
                | OWL2Datatype::RdfText
                | OWL2Datatype::Literal
        ) {
            DatatypeCategory::RdfSpecial
        } else {
            DatatypeCategory::String
        }
    }

    /// Whether this is a built-in OWL 2 datatype.
    #[must_use]
    pub fn is_built_in(&self) -> bool {
        true
    }

    /// Get allowed constraining facets.
    #[must_use]
    pub fn facets(&self) -> Vec<OWLFacet> {
        match self.category() {
            DatatypeCategory::Numeric => vec![
                OWLFacet::XsdMinInclusive,
                OWLFacet::XsdMaxInclusive,
                OWLFacet::XsdMinExclusive,
                OWLFacet::XsdMaxExclusive,
                OWLFacet::XsdTotalDigits,
                OWLFacet::XsdFractionDigits,
            ],
            DatatypeCategory::String => vec![
                OWLFacet::XsdLength,
                OWLFacet::XsdMinLength,
                OWLFacet::XsdMaxLength,
                OWLFacet::XsdPattern,
                OWLFacet::RdfLangRange,
            ],
            DatatypeCategory::Time => vec![
                OWLFacet::XsdMinInclusive,
                OWLFacet::XsdMaxInclusive,
                OWLFacet::XsdMinExclusive,
                OWLFacet::XsdMaxExclusive,
            ],
            DatatypeCategory::Binary => vec![
                OWLFacet::XsdLength,
                OWLFacet::XsdMinLength,
                OWLFacet::XsdMaxLength,
            ],
            _ => vec![],
        }
    }

    /// Check if this datatype is a subtype of another.
    #[must_use]
    pub fn is_subtype_of(&self, other: &OWL2Datatype) -> bool {
        if self == other {
            return true;
        }
        let mut current = self.parent_datatype();
        while let Some(parent) = current {
            if &parent == other {
                return true;
            }
            current = parent.parent_datatype();
        }
        false
    }

    /// Validate a lexical form for this datatype (exact — an `xsd:integer`
    /// lexical form is an integer, not merely something `f64` can parse).
    pub fn validate_lexical_form(&self, form: &str) -> crate::Result<()> {
        use OWL2Datatype as D;
        let ok = match self {
            D::Boolean => matches!(form, "true" | "false" | "1" | "0"),
            D::Integer
            | D::NonNegativeInteger
            | D::PositiveInteger
            | D::NonPositiveInteger
            | D::NegativeInteger
            | D::Long
            | D::Int
            | D::Short
            | D::Byte
            | D::UnsignedLong
            | D::UnsignedInt
            | D::UnsignedShort
            | D::UnsignedByte => Numeric::is_integer_lexical(form),
            D::Decimal => Numeric::is_decimal_lexical(form),
            D::Float => form.trim().parse::<f32>().is_ok(),
            D::Double => form.trim().parse::<f64>().is_ok(),
            D::Real | D::Rational => Numeric::is_exact_numeric_lexical(form),
            D::HexBinary => {
                form.chars().all(|c| c.is_ascii_hexdigit()) && form.len().is_multiple_of(2)
            }
            D::DateTime
            | D::DateTimeStamp
            | D::Date
            | D::Time
            | D::GYear
            | D::GYearMonth
            | D::GMonth
            | D::GMonthDay
            | D::GDay
            | D::Duration
            | D::DayTimeDuration
            | D::YearMonthDuration => TemporalKind::of_datatype(self)
                .is_some_and(|kind| Temporal::parse(form, kind).is_some()),
            _ => true,
        };
        if ok {
            Ok(())
        } else {
            Err(crate::Error::InvalidLiteral(format!(
                "Not a valid {} lexical form: {form}",
                self.short_name()
            )))
        }
    }

    /// Parse a lexical form into a literal.
    #[must_use]
    pub fn parse_literal(&self, form: &str) -> crate::ontology::Literal {
        crate::ontology::Literal::with_datatype(form.to_string(), self.iri())
    }

    /// Lookup from IRI string.
    #[must_use]
    pub fn from_iri(iri: &crate::ontology::IRI) -> Option<Self> {
        iri.as_str().parse().ok()
    }
}

/// Datatype definition axiom implementation (OWL 2 Section 9.4)
///
/// The definition uses native oxidowl types exclusively: the datatype being
/// defined is a plain `IRI`, the data range is the native [`crate::ontology::DataRange`],
/// and annotations are native [`crate::ontology::Annotation`]s.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DatatypeDefinitionAxiom {
    pub id: AxiomId,
    pub datatype: crate::ontology::IRI,
    pub data_range: crate::ontology::DataRange,
    pub annotations: Vec<crate::ontology::Annotation>,
}

impl DatatypeDefinitionAxiom {
    #[must_use]
    pub fn new(
        id: AxiomId,
        datatype: crate::ontology::IRI,
        data_range: crate::ontology::DataRange,
        annotations: Vec<crate::ontology::Annotation>,
    ) -> Self {
        Self {
            id,
            datatype,
            data_range,
            annotations,
        }
    }
}

/// OWL 2 constraining facets (Section 4.3)
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConstrainingFacet {
    Length,
    MinLength,
    MaxLength,
    Pattern,
    Enumeration,
    WhiteSpace,
    MaxInclusive,
    MaxExclusive,
    MinInclusive,
    MinExclusive,
    TotalDigits,
    FractionDigits,
}

impl ConstrainingFacet {
    /// Get the IRI for this facet
    #[must_use]
    pub fn iri(&self) -> crate::ontology::IRI {
        let iri_string = match self {
            ConstrainingFacet::Length => "http://www.w3.org/2001/XMLSchema#length",
            ConstrainingFacet::MinLength => "http://www.w3.org/2001/XMLSchema#minLength",
            ConstrainingFacet::MaxLength => "http://www.w3.org/2001/XMLSchema#maxLength",
            ConstrainingFacet::Pattern => "http://www.w3.org/2001/XMLSchema#pattern",
            ConstrainingFacet::Enumeration => "http://www.w3.org/2001/XMLSchema#enumeration",
            ConstrainingFacet::WhiteSpace => "http://www.w3.org/2001/XMLSchema#whiteSpace",
            ConstrainingFacet::MaxInclusive => "http://www.w3.org/2001/XMLSchema#maxInclusive",
            ConstrainingFacet::MaxExclusive => "http://www.w3.org/2001/XMLSchema#maxExclusive",
            ConstrainingFacet::MinInclusive => "http://www.w3.org/2001/XMLSchema#minInclusive",
            ConstrainingFacet::MinExclusive => "http://www.w3.org/2001/XMLSchema#minExclusive",
            ConstrainingFacet::TotalDigits => "http://www.w3.org/2001/XMLSchema#totalDigits",
            ConstrainingFacet::FractionDigits => "http://www.w3.org/2001/XMLSchema#fractionDigits",
        };

        crate::ontology::IRI::new(iri_string)
    }

    /// Check if this facet is applicable to the given datatype
    #[must_use]
    pub fn is_applicable_to(&self, datatype: &OWL2Datatype) -> bool {
        match self {
            ConstrainingFacet::Length
            | ConstrainingFacet::MinLength
            | ConstrainingFacet::MaxLength => {
                matches!(
                    datatype,
                    OWL2Datatype::String | OWL2Datatype::Base64Binary | OWL2Datatype::HexBinary
                )
            }
            ConstrainingFacet::Pattern => {
                matches!(datatype, OWL2Datatype::String)
            }
            ConstrainingFacet::Enumeration => true, // Applicable to all datatypes
            ConstrainingFacet::WhiteSpace => {
                matches!(datatype, OWL2Datatype::String)
            }
            ConstrainingFacet::MaxInclusive
            | ConstrainingFacet::MaxExclusive
            | ConstrainingFacet::MinInclusive
            | ConstrainingFacet::MinExclusive => datatype.is_ordered(),
            ConstrainingFacet::TotalDigits | ConstrainingFacet::FractionDigits => {
                datatype.is_numeric()
            }
        }
    }

    /// Look up a constraining facet from its IRI.
    ///
    /// This bridges the native [`crate::ontology::FacetRestriction`] (which stores
    /// the facet as an `IRI`) to the typed [`ConstrainingFacet`] used for
    /// applicability/conflict validation.
    #[must_use]
    pub fn from_iri(iri: &crate::ontology::IRI) -> Option<Self> {
        match iri.as_str() {
            "http://www.w3.org/2001/XMLSchema#length" => Some(ConstrainingFacet::Length),
            "http://www.w3.org/2001/XMLSchema#minLength" => Some(ConstrainingFacet::MinLength),
            "http://www.w3.org/2001/XMLSchema#maxLength" => Some(ConstrainingFacet::MaxLength),
            "http://www.w3.org/2001/XMLSchema#pattern" => Some(ConstrainingFacet::Pattern),
            "http://www.w3.org/2001/XMLSchema#enumeration" => Some(ConstrainingFacet::Enumeration),
            "http://www.w3.org/2001/XMLSchema#whiteSpace" => Some(ConstrainingFacet::WhiteSpace),
            "http://www.w3.org/2001/XMLSchema#maxInclusive" => {
                Some(ConstrainingFacet::MaxInclusive)
            }
            "http://www.w3.org/2001/XMLSchema#maxExclusive" => {
                Some(ConstrainingFacet::MaxExclusive)
            }
            "http://www.w3.org/2001/XMLSchema#minInclusive" => {
                Some(ConstrainingFacet::MinInclusive)
            }
            "http://www.w3.org/2001/XMLSchema#minExclusive" => {
                Some(ConstrainingFacet::MinExclusive)
            }
            "http://www.w3.org/2001/XMLSchema#totalDigits" => Some(ConstrainingFacet::TotalDigits),
            "http://www.w3.org/2001/XMLSchema#fractionDigits" => {
                Some(ConstrainingFacet::FractionDigits)
            }
            _ => None,
        }
    }
}

/// Datatype manager for handling OWL 2 datatypes
#[derive(Debug)]
pub struct DatatypeManager {
    datatype_definitions: HashMap<url::Url, DatatypeDefinitionAxiom>,
    #[allow(dead_code)]
    facet_restrictions: HashMap<url::Url, Vec<crate::ontology::FacetRestriction>>,
    datatype_hierarchy: HashMap<OWL2Datatype, HashSet<OWL2Datatype>>,
}

impl DatatypeManager {
    #[must_use]
    pub fn new() -> Self {
        let mut manager = Self {
            datatype_definitions: HashMap::new(),
            facet_restrictions: HashMap::new(),
            datatype_hierarchy: HashMap::new(),
        };

        manager.initialize_datatype_hierarchy();
        manager
    }

    /// Initialize the built-in datatype hierarchy
    fn initialize_datatype_hierarchy(&mut self) {
        // Build the datatype hierarchy based on parent relationships
        for datatype in self.all_owl2_datatypes() {
            if let Some(parent) = datatype.parent_datatype() {
                self.datatype_hierarchy
                    .entry(parent)
                    .or_default()
                    .insert(datatype);
            }
        }
    }

    /// Get all OWL 2 datatypes
    fn all_owl2_datatypes(&self) -> Vec<OWL2Datatype> {
        vec![
            OWL2Datatype::String,
            OWL2Datatype::Boolean,
            OWL2Datatype::Decimal,
            OWL2Datatype::Float,
            OWL2Datatype::Double,
            OWL2Datatype::DateTime,
            OWL2Datatype::Time,
            OWL2Datatype::Date,
            OWL2Datatype::GYearMonth,
            OWL2Datatype::GYear,
            OWL2Datatype::GMonthDay,
            OWL2Datatype::GDay,
            OWL2Datatype::GMonth,
            OWL2Datatype::Duration,
            OWL2Datatype::DateTimeStamp,
            OWL2Datatype::Base64Binary,
            OWL2Datatype::HexBinary,
            OWL2Datatype::AnyURI,
            OWL2Datatype::Integer,
            OWL2Datatype::NonNegativeInteger,
            OWL2Datatype::NonPositiveInteger,
            OWL2Datatype::PositiveInteger,
            OWL2Datatype::NegativeInteger,
            OWL2Datatype::Long,
            OWL2Datatype::Int,
            OWL2Datatype::Short,
            OWL2Datatype::Byte,
            OWL2Datatype::UnsignedLong,
            OWL2Datatype::UnsignedInt,
            OWL2Datatype::UnsignedShort,
            OWL2Datatype::UnsignedByte,
            OWL2Datatype::XMLLiteral,
            OWL2Datatype::Literal,
            OWL2Datatype::PlainLiteral,
            OWL2Datatype::Real,
            OWL2Datatype::Rational,
        ]
    }

    /// Add a datatype definition
    pub fn add_datatype_definition(&mut self, definition: DatatypeDefinitionAxiom) {
        if let Ok(url) = url::Url::parse(definition.datatype.as_str()) {
            self.datatype_definitions.insert(url, definition);
        }
    }

    /// Register all `DatatypeDefinition` axioms from an ontology.
    ///
    /// The value-space checkers (`crate::core::reasoner::datatype_validation`) consult this
    /// table so that literals of a user-defined datatype are validated against its defining
    /// `DataRange` (e.g. `AdultAge` defined as `xsd:int [minInclusive 18]`).
    pub fn register_definitions_from_ontology(&mut self, ontology: &crate::ontology::Ontology) {
        for axiom in ontology.axioms() {
            if let crate::ontology::Axiom::DatatypeDefinition(def) = axiom {
                self.add_datatype_definition(def.clone());
            }
        }
    }

    /// Check if a datatype is recognized (built-in or defined)
    #[must_use]
    pub fn is_recognized_datatype(&self, datatype_iri: &crate::ontology::IRI) -> bool {
        // Check if it's a built-in OWL 2 datatype
        if OWL2Datatype::from_str(&datatype_iri.to_string()).is_ok() {
            return true;
        }

        // Check if it's a user-defined datatype
        if let Ok(url) = datatype_iri.to_url() {
            self.datatype_definitions.contains_key(&url)
        } else {
            false
        }
    }

    /// Look up the defining data range for a user-defined datatype IRI, if any.
    #[must_use]
    pub fn get_datatype_definition(
        &self,
        datatype_iri: &crate::ontology::IRI,
    ) -> Option<&DatatypeDefinitionAxiom> {
        datatype_iri
            .to_url()
            .ok()
            .and_then(|url| self.datatype_definitions.get(&url))
    }

    /// Validate a literal value against its datatype
    pub fn validate_literal(&self, literal: &crate::ontology::Literal) -> Result<(), OxidowlError> {
        if let Some(datatype_url) = &literal.datatype {
            if let Ok(owl2_datatype) = OWL2Datatype::from_str(datatype_url.as_ref()) {
                return self.validate_against_builtin_datatype(&literal.value, &owl2_datatype);
            }

            if let Some(definition) = self.datatype_definitions.get(datatype_url) {
                return self.validate_against_defined_datatype(literal, definition);
            }

            return Err(OxidowlError::InvalidDatatype(format!(
                "Unrecognized datatype: {datatype_url}"
            )));
        }

        // Plain literal (no datatype)
        Ok(())
    }

    /// Validate a literal value against a built-in OWL 2 datatype
    fn validate_against_builtin_datatype(
        &self,
        value: &str,
        datatype: &OWL2Datatype,
    ) -> Result<(), OxidowlError> {
        match datatype {
            OWL2Datatype::Boolean => {
                if !matches!(value, "true" | "false" | "1" | "0") {
                    return Err(OxidowlError::InvalidLiteral(format!(
                        "Invalid boolean value: {value}"
                    )));
                }
            }
            OWL2Datatype::Integer => {
                if !Numeric::is_integer_lexical(value) {
                    return Err(OxidowlError::InvalidLiteral(format!(
                        "Invalid integer value: {value}"
                    )));
                }
            }
            OWL2Datatype::Decimal => {
                if !Numeric::is_decimal_lexical(value) {
                    return Err(OxidowlError::InvalidLiteral(format!(
                        "Invalid decimal value: {value}"
                    )));
                }
            }
            OWL2Datatype::Float | OWL2Datatype::Double => {
                if value.parse::<f64>().is_err() && !matches!(value, "INF" | "-INF" | "NaN") {
                    return Err(OxidowlError::InvalidLiteral(format!(
                        "Invalid float/double value: {value}"
                    )));
                }
            }
            // Add validation for other datatypes as needed
            _ => {
                // Basic validation - just check that it's not empty for most types
                if value.is_empty() && !matches!(datatype, OWL2Datatype::String) {
                    return Err(OxidowlError::InvalidLiteral(format!(
                        "Empty value for datatype: {datatype:?}"
                    )));
                }
            }
        }

        Ok(())
    }

    /// Validate a literal against a user-defined datatype
    fn validate_against_defined_datatype(
        &self,
        _literal: &crate::ontology::Literal,
        _definition: &DatatypeDefinitionAxiom,
    ) -> Result<(), OxidowlError> {
        // This would implement validation against the data range constraints
        // For now, just accept it
        Ok(())
    }

    /// Check if one datatype is a subtype of another
    #[must_use]
    pub fn is_subtype_of(&self, subtype: &OWL2Datatype, supertype: &OWL2Datatype) -> bool {
        if subtype == supertype {
            return true;
        }

        if let Some(parent) = subtype.parent_datatype() {
            return self.is_subtype_of(&parent, supertype);
        }

        false
    }

    /// Get all subtypes of a datatype
    #[must_use]
    pub fn get_subtypes(&self, datatype: &OWL2Datatype) -> HashSet<OWL2Datatype> {
        self.datatype_hierarchy
            .get(datatype)
            .cloned()
            .unwrap_or_default()
    }
}

impl Default for DatatypeManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_datatype_iri_mapping() {
        assert_eq!(
            OWL2Datatype::String.iri().to_string(),
            "http://www.w3.org/2001/XMLSchema#string"
        );
        assert_eq!(
            OWL2Datatype::Integer.iri().to_string(),
            "http://www.w3.org/2001/XMLSchema#integer"
        );
    }

    #[test]
    fn test_datatype_hierarchy() {
        assert_eq!(
            OWL2Datatype::Integer.parent_datatype(),
            Some(OWL2Datatype::Decimal)
        );
        assert_eq!(
            OWL2Datatype::Int.parent_datatype(),
            Some(OWL2Datatype::Long)
        );
        assert_eq!(OWL2Datatype::String.parent_datatype(), None);
    }

    #[test]
    fn test_datatype_properties() {
        assert!(OWL2Datatype::Integer.is_numeric());
        assert!(OWL2Datatype::DateTime.is_datetime());
        assert!(OWL2Datatype::String.is_ordered());
        assert!(!OWL2Datatype::Boolean.is_numeric());
    }

    #[test]
    fn test_facet_applicability() {
        assert!(ConstrainingFacet::Length.is_applicable_to(&OWL2Datatype::String));
        assert!(ConstrainingFacet::MaxInclusive.is_applicable_to(&OWL2Datatype::Integer));
        assert!(!ConstrainingFacet::Length.is_applicable_to(&OWL2Datatype::Integer));
        assert!(!ConstrainingFacet::MaxInclusive.is_applicable_to(&OWL2Datatype::Boolean));
    }

    #[test]
    fn test_datatype_manager() {
        let manager = DatatypeManager::new();

        assert!(manager.is_recognized_datatype(&OWL2Datatype::String.iri()));
        assert!(manager.is_recognized_datatype(&OWL2Datatype::Integer.iri()));

        assert!(manager.is_subtype_of(&OWL2Datatype::Integer, &OWL2Datatype::Decimal));
        assert!(manager.is_subtype_of(&OWL2Datatype::Int, &OWL2Datatype::Integer));
        assert!(!manager.is_subtype_of(&OWL2Datatype::String, &OWL2Datatype::Integer));
    }

    #[test]
    fn test_literal_validation() {
        let manager = DatatypeManager::new();

        // Test boolean validation
        assert!(
            manager
                .validate_against_builtin_datatype("true", &OWL2Datatype::Boolean)
                .is_ok()
        );
        assert!(
            manager
                .validate_against_builtin_datatype("false", &OWL2Datatype::Boolean)
                .is_ok()
        );
        assert!(
            manager
                .validate_against_builtin_datatype("invalid", &OWL2Datatype::Boolean)
                .is_err()
        );

        // Test integer validation
        assert!(
            manager
                .validate_against_builtin_datatype("42", &OWL2Datatype::Integer)
                .is_ok()
        );
        assert!(
            manager
                .validate_against_builtin_datatype("-123", &OWL2Datatype::Integer)
                .is_ok()
        );
        assert!(
            manager
                .validate_against_builtin_datatype("not_a_number", &OWL2Datatype::Integer)
                .is_err()
        );
    }
}
