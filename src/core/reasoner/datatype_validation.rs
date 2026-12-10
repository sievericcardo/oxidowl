//! XSD Datatype Validation
//!
//! This module implements validation for XML Schema Datatypes (XSD) as specified
//! in the OWL 2 specification. It handles datatype checking, facet restrictions,
//! concrete-literal generation, and value equality. The value-space helpers here
//! are shared by both the classification service (`classification.rs`) and the
//! tableau executor (`executor.rs`).

use crate::ontology::axioms::Axiom;
use crate::ontology::datatypes::{DatatypeManager, Numeric, NumericFamily, Temporal, TemporalKind};
use crate::ontology::{
    DataRange, DatatypeCategory, FacetRestriction, IRI, Literal, OWL2Datatype, Ontology,
};
use crate::walk::{OWLObjectVisitor, OntologyWalker};
use crate::{Error, Result};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Mutex;

/// XSD namespace
const XSD_NS: &str = "http://www.w3.org/2001/XMLSchema#";
/// OWL namespace
const OWL_NS: &str = "http://www.w3.org/2002/07/owl#";
/// `rdfs:Literal` — the top datatype whose value space is the union of all value spaces.
const RDFS_LITERAL: &str = "http://www.w3.org/2000/01/rdf-schema#Literal";
/// `rdf:langString` — the datatype of every language-tagged literal (RDF 1.1).
const RDF_LANG_STRING: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";
/// `rdf:langRange` facet IRI
const RDF_LANG_RANGE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langRange";
/// `owl:real`
const OWL_REAL: &str = "http://www.w3.org/2002/07/owl#real";
/// `owl:rational`
const OWL_RATIONAL: &str = "http://www.w3.org/2002/07/owl#rational";

/// Outcome of attempting to mint a concrete literal whose value lies in a data range.
///
/// This is the tableau concrete-domain result of `generate_literal_for_range`:
/// - [`RangeValue::Value`] — a concrete literal is known to satisfy the range.
/// - [`RangeValue::Empty`] — the range is provably empty (e.g. contradictory facets,
///   or an intersection of disjoint datatypes); the tableau must record a clash.
/// - [`RangeValue::Witness`] — no concrete literal was minted; the tableau falls back
///   to a syntactic range-witness marker (untyped placeholder node).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeValue {
    /// A concrete literal whose value lies in the range's value space.
    Value(Literal),
    /// The range is provably empty — a clash.
    Empty,
    /// No concrete literal minted; callers keep a syntactic witness.
    Witness,
}

/// Outcome of a data-range membership check in "ignore unsupported datatypes"
/// mode.
///
/// This is deliberately a three-way outcome: a two-way `bool` would force the
/// caller to treat an unsupported range as either a member (a false
/// entailment) or a non-member (a false clash). HermiT's factory treats the
/// datatype as **arbitrary**: membership is undecided, so the caller must
/// abstain — neither assert membership nor raise a clash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataRangeMembership {
    /// The value is definitely in the range.
    Member,
    /// The value is definitely outside the range.
    NonMember,
    /// The range uses a datatype IRI or a constraining facet this
    /// implementation does not know, and `ignore_unsupported_datatypes` is on.
    /// Membership is arbitrary; callers MUST NOT assert it and MUST NOT raise
    /// a clash from it.
    Arbitrary,
}

/// Maximum number of distinct unsupported datatype/facet IRIs that get a
/// warning. Bounded so a hostile ontology with thousands of unknown IRIs
/// cannot turn the ignore path into a log-flooding DoS.
const MAX_WARNED_UNSUPPORTED: usize = 64;

/// Validator for XSD datatypes.
///
/// `strict` controls *lexical* leniency for datatypes that are known to the
/// implementation. `ignore_unsupported` controls unknown datatype IRIs and
/// unsupported constraining facets:
///
/// * `false` (the `Reasoner`/CLI default, matching HermiT `new Configuration()`):
///   an unknown IRI or facet is an `Err` (OWL 2 conformance §2.2.1).
/// * `true` (the `TableauReasonerFactory` default, matching HermiT's OWLAPI
///   factory configuration): warn once per distinct IRI and treat membership
///   as arbitrary — [`DataRangeMembership::Arbitrary`] — so no positive
///   membership is asserted and no clash is raised from the unknown range.
#[derive(Debug, Default)]
pub struct DatatypeValidator {
    /// Enable strict validation
    strict: bool,
    /// Ignore unknown datatype IRIs / unsupported facets (see struct docs).
    ignore_unsupported: bool,
    /// Bounded set of IRIs already warned about (one `warn!` per distinct IRI).
    warned_unsupported: Mutex<HashSet<String>>,
    /// Datatype manager holding `DatatypeDefinition` axioms for user-defined datatypes.
    manager: DatatypeManager,
}

/// Which value space a literal participates in for *ordering* purposes.
enum CmpSide {
    /// Numeric value space; the inner datatype is the declared one
    /// (`None` = untyped, inferred from the lexical form).
    Numeric(Option<OWL2Datatype>),
    /// Temporal value space of the given kind.
    Temporal(TemporalKind),
    /// String-like value space (compared by codepoint).
    Str,
    /// Not ordered by XSD at all (boolean, binary, …) or an unknown
    /// datatype IRI: incomparable.
    Incomparable,
}

/// Walker visitor that collects the first unsupported data-range construct.
struct DataRangePolicy<'a> {
    validator: &'a DatatypeValidator,
    first_error: Option<Error>,
}

impl DataRangePolicy<'_> {
    fn inspect(&mut self, range: &DataRange) {
        if self.first_error.is_some() {
            return;
        }
        self.first_error = self.validator.check_range_supported(range).err();
    }
}

impl OWLObjectVisitor for DataRangePolicy<'_> {
    fn visit_data_range(&mut self, range: &DataRange) {
        self.inspect(range);
    }

    fn visit_literal(&mut self, literal: &Literal) {
        // An ABox literal whose datatype is unknown is an unsupported datatype
        // use even when its property's range is a known datatype: strict
        // rejects it instead of silently answering "out of range".
        let Some(url) = &literal.datatype else {
            return;
        };
        let iri_str = url.as_str();
        let iri = IRI::new(iri_str);
        if self.first_error.is_none()
            && OWL2Datatype::from_iri(&iri).is_none()
            && self
                .validator
                .manager
                .get_datatype_definition(&iri)
                .is_none()
            && let Err(error) = self.validator.note_unsupported_iri(
                format!("Unknown datatype IRI in data range: {iri_str}"),
                iri_str,
            )
        {
            self.first_error = Some(error);
        }
    }
}

impl DatatypeValidator {
    /// Create a new datatype validator
    #[must_use]
    pub fn new() -> Self {
        Self {
            strict: true,
            ignore_unsupported: false,
            warned_unsupported: Mutex::new(HashSet::new()),
            manager: DatatypeManager::new(),
        }
    }

    /// Create a validator with custom strictness.
    ///
    /// Unknown datatype IRIs / facets are still errors here: use
    /// [`Self::with_datatype_policy`] to opt into HermiT-factory parity.
    #[must_use]
    pub fn with_strict(strict: bool) -> Self {
        Self {
            strict,
            ignore_unsupported: false,
            warned_unsupported: Mutex::new(HashSet::new()),
            manager: DatatypeManager::new(),
        }
    }

    /// Create a validator with explicit lexical-strictness and
    /// unsupported-datatype policies.
    ///
    /// `ignore_unsupported = true` mirrors HermiT's OWLAPI factory
    /// configuration; `false` (the core/CLI default) mirrors HermiT
    /// `new Configuration()`.
    #[must_use]
    pub fn with_datatype_policy(strict: bool, ignore_unsupported: bool) -> Self {
        Self {
            strict,
            ignore_unsupported,
            warned_unsupported: Mutex::new(HashSet::new()),
            manager: DatatypeManager::new(),
        }
    }

    /// Set the unsupported-datatype policy on a built validator.
    #[must_use]
    pub fn with_ignore_unsupported_datatypes(mut self, ignore: bool) -> Self {
        self.ignore_unsupported = ignore;
        self
    }

    /// Whether this validator ignores unsupported datatypes.
    #[must_use]
    pub fn ignores_unsupported_datatypes(&self) -> bool {
        self.ignore_unsupported
    }

    /// Set the unsupported-datatype policy in place (for services that build
    /// their validator before the reasoner configuration is applied).
    pub fn set_ignore_unsupported_datatypes(&mut self, ignore: bool) {
        self.ignore_unsupported = ignore;
    }

    /// Number of distinct unsupported IRIs this validator has warned about
    /// (bounded by [`MAX_WARNED_UNSUPPORTED`]). Observable for tests and for
    /// the bounded-set guarantee.
    #[must_use]
    pub fn warned_unsupported_count(&self) -> usize {
        self.warned_unsupported
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Emit one `warn!` per distinct unsupported datatype/facet IRI.
    fn warn_unsupported_once(&self, iri: &str) {
        let mut warned = self
            .warned_unsupported
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if warned.len() >= MAX_WARNED_UNSUPPORTED || !warned.insert(iri.to_owned()) {
            return;
        }
        drop(warned);
        tracing::warn!(
            "unsupported datatype or facet '{iri}' ignored; treating membership as arbitrary \
             (reasoning.ignore_unsupported_datatypes = true)"
        );
    }

    /// Build the outcome for an unknown datatype IRI / facet.
    ///
    /// Strict: a conformance error (unchanged messages, so existing tests and
    /// callers see exactly the old behaviour). Ignore: warn once and return the
    /// distinguished abstain signal; callers that already treat `Err` as
    /// "no decision" (the tableau executor, the snapshot queries, hypertableau)
    /// keep working unchanged and cannot raise a clash or assert membership.
    fn unsupported_error(&self, strict_message: String, iri: &str) -> Error {
        if self.ignore_unsupported {
            self.warn_unsupported_once(iri);
            Error::UnsupportedDatatypeIgnored {
                detail: strict_message,
            }
        } else {
            Error::UnsupportedDatatype {
                detail: strict_message,
            }
        }
    }

    /// Whether an error is the internal "ignored, arbitrary" abstain signal.
    #[must_use]
    pub fn is_ignored_unsupported(error: &Error) -> bool {
        matches!(error, Error::UnsupportedDatatypeIgnored { .. })
    }

    /// Whether an error is a **strict-policy** unsupported datatype/facet.
    ///
    /// Engine sites that otherwise abstain on `Err` use this to propagate the
    /// hard error while still swallowing unrelated validator errors.
    #[must_use]
    pub fn is_strict_unsupported(error: &Error) -> bool {
        matches!(error, Error::UnsupportedDatatype { .. })
    }

    /// Well-typedness for clash-raising callers.
    ///
    /// An ignored unsupported datatype contributes *no* evidence of
    /// ill-typedness, so it maps to `true` (no clash); strict still returns
    /// `Err` and the caller's old handling applies.
    pub fn literal_is_well_typed_for_clash_check(&self, literal: &Literal) -> bool {
        match self.validate_literal(literal) {
            Ok(ok) => ok,
            Err(error) if Self::is_ignored_unsupported(&error) => true,
            Err(_) => false,
        }
    }

    /// Ignore-aware membership check. Unlike [`Self::literal_satisfies_data_range`],
    /// an unsupported datatype/facet in ignore mode is reported as
    /// [`DataRangeMembership::Arbitrary`] rather than as an error.
    ///
    /// Strict errors still propagate; the engine paths keep calling
    /// `literal_satisfies_data_range`, whose `Err` is their existing abstain
    /// signal (see the module docs and F26).
    pub fn literal_range_membership(
        &self,
        literal: &Literal,
        range: &DataRange,
    ) -> Result<DataRangeMembership> {
        match self.literal_satisfies_data_range(literal, range) {
            Ok(true) => Ok(DataRangeMembership::Member),
            Ok(false) => Ok(DataRangeMembership::NonMember),
            Err(error) if Self::is_ignored_unsupported(&error) => {
                Ok(DataRangeMembership::Arbitrary)
            }
            Err(error) => Err(error),
        }
    }

    /// Check every data range used by an ontology against the datatype policy.
    ///
    /// Under the default strict policy an unknown datatype IRI or facet is a
    /// hard reasoning error *about the construct*, not about the data: a range
    /// with no values still fails. In ignore mode the same constructs only
    /// emit the bounded once-per-IRI warning. This is the shared choke point
    /// for the traditional executor and for public `Reasoner` tasks; the
    /// hypertableau engine deliberately does not call it (it declines instead).
    pub fn check_data_ranges(&self, ontology: &Ontology) -> Result<()> {
        let mut walker = OntologyWalker::new(DataRangePolicy {
            validator: self,
            first_error: None,
        });
        walker.walk_ontology(ontology);
        let mut visitor = walker.into_visitor();
        // The walker does not visit DatatypeDefinition ranges or SWRL data-range
        // atoms; check those explicitly so no unsupported construct is missed.
        for axiom in ontology.axioms() {
            match axiom {
                Axiom::DatatypeDefinition(definition) => {
                    visitor.inspect(&definition.data_range);
                }
                Axiom::Rule(rule) => {
                    for atom in rule.rule.head.iter().chain(rule.rule.body.iter()) {
                        if let crate::ontology::axioms::SWRLAtom::DataRangeAtom {
                            predicate, ..
                        } = atom
                        {
                            visitor.inspect(predicate);
                        }
                    }
                }
                _ => {}
            }
        }
        visitor.first_error.map_or(Ok(()), Err)
    }

    fn check_range_supported(&self, range: &DataRange) -> Result<()> {
        match range {
            DataRange::Datatype(iri) => {
                if iri.as_str() == RDFS_LITERAL
                    || OWL2Datatype::from_iri(iri).is_some()
                    || self.manager.get_datatype_definition(iri).is_some()
                {
                    return Ok(());
                }
                self.note_unsupported_iri(
                    format!("Unknown datatype IRI in data range: {}", iri.as_str()),
                    iri.as_str(),
                )
            }
            DataRange::DatatypeRestriction {
                datatype,
                restrictions,
            } => {
                self.check_range_supported(&DataRange::Datatype(datatype.clone()))?;
                for restriction in restrictions {
                    if !Self::is_known_facet(restriction.facet.as_str()) {
                        self.note_unsupported_iri(
                            format!(
                                "Unsupported constraining facet in data range: {}",
                                restriction.facet.as_str()
                            ),
                            restriction.facet.as_str(),
                        )?;
                    }
                }
                Ok(())
            }
            DataRange::DataIntersectionOf(ranges) | DataRange::DataUnionOf(ranges) => {
                for range in ranges {
                    self.check_range_supported(range)?;
                }
                Ok(())
            }
            DataRange::DataComplementOf(range) => self.check_range_supported(range),
            DataRange::DataOneOf(literals) => {
                for literal in literals {
                    if let Some(url) = &literal.datatype {
                        let iri_str = url.as_str();
                        let iri = IRI::new(iri_str);
                        if OWL2Datatype::from_iri(&iri).is_none()
                            && self.manager.get_datatype_definition(&iri).is_none()
                        {
                            self.note_unsupported_iri(
                                format!("Unknown datatype IRI in data range: {iri_str}"),
                                iri_str,
                            )?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    fn note_unsupported_iri(&self, detail: String, iri: &str) -> Result<()> {
        if self.ignore_unsupported {
            self.warn_unsupported_once(iri);
            Ok(())
        } else {
            Err(Error::UnsupportedDatatype { detail })
        }
    }

    /// Register the `DatatypeDefinition` axioms of an ontology so that literals of
    /// user-defined datatypes are validated against their defining data range.
    pub fn register_ontology_datatypes(&mut self, ontology: &Ontology) {
        self.manager.register_definitions_from_ontology(ontology);
    }

    /// Whether `datatype_iri` names a user-defined datatype (`DatatypeDefinition` axiom).
    #[must_use]
    pub fn is_defined_datatype(&self, datatype_iri: &IRI) -> bool {
        self.manager.get_datatype_definition(datatype_iri).is_some()
    }

    /// The defining data range of a user-defined datatype, if any.
    #[must_use]
    pub fn datatype_definition_range(&self, datatype_iri: &IRI) -> Option<DataRange> {
        self.manager
            .get_datatype_definition(datatype_iri)
            .map(|def| def.data_range.clone())
    }

    /// Validate that a literal conforms to its declared datatype.
    ///
    /// Returns `Ok(true)` for a well-formed literal, `Ok(false)` for a
    /// well-known datatype with an ill-formed lexical form, and `Err` for an
    /// **unknown datatype IRI** — OWL 2 conformance §2.2.1 requires an error,
    /// never silent acceptance (`strict` only relaxes the *lexical* check of
    /// datatypes that are known to the implementation).
    ///
    /// # Panics
    ///
    /// Panics if a user-defined datatype definition disappears between the
    /// existence check and its use.
    pub fn validate_literal(&self, literal: &Literal) -> Result<bool> {
        let Some(datatype_url) = &literal.datatype else {
            // No datatype means a plain literal ≡ xsd:string (RDF 1.1). A
            // language tag on such a literal makes it an `rdf:langString`
            // value, which is valid on its own; range membership is decided
            // by `literal_satisfies_data_range`.
            return Ok(true);
        };

        let datatype_iri_str = datatype_url.as_str();
        let value = &literal.value;
        let datatype_iri = IRI::new(datatype_iri_str);

        // A user-defined datatype is validated against its definition's data range.
        if !datatype_iri_str.starts_with(XSD_NS)
            && !datatype_iri_str.starts_with(OWL_NS)
            && let Some(definition) = self.manager.get_datatype_definition(&datatype_iri)
        {
            return self.literal_satisfies_data_range(literal, &definition.data_range);
        }

        // owl:real / owl:rational: exact numeric lexical forms only (integer,
        // decimal, fraction) — `INF`, `NaN` and exponent notation are not in
        // their lexical space.
        if datatype_iri_str == OWL_REAL || datatype_iri_str == OWL_RATIONAL {
            return Ok(Numeric::is_exact_numeric_lexical(value));
        }

        // Built-in datatypes outside the XSD namespace: rdf:langString,
        // rdfs:Literal, rdf:HTML, rdf:XMLLiteral, rdf:PlainLiteral, …
        if !datatype_iri_str.starts_with(XSD_NS) {
            let Some(datatype) = OWL2Datatype::from_iri(&datatype_iri) else {
                if self.ignore_unsupported {
                    // HermiT factory semantics: an arbitrary datatype imposes
                    // no lexical constraint, so the literal is well-formed and
                    // no datatype clash may be raised from it.
                    self.warn_unsupported_once(datatype_iri_str);
                    return Ok(true);
                }
                return Err(Error::invalid_input(format!(
                    "Unknown datatype IRI: {datatype_iri_str}"
                )));
            };
            return match datatype {
                // Every language-tagged string is an rdf:langString value;
                // the reverse requires the tag to be present.
                OWL2Datatype::LangString => Ok(literal.language.is_some()),
                // rdfs:Literal is the top datatype: every literal belongs to it.
                OWL2Datatype::Literal => Ok(true),
                other => {
                    if !self.strict {
                        return Ok(true); // lexical leniency for *known* datatypes only
                    }
                    Ok(Self::lexical_valid_for_builtin(&other, value))
                }
            };
        }

        if !self.strict {
            // Non-strict mode skips the lexical check of known XSD datatypes.
            return Ok(true);
        }

        let datatype_local = &datatype_iri_str[XSD_NS.len()..];

        match datatype_local {
            // String and related types
            "string" => Ok(true), // Any value is valid
            "normalizedString" => Self::validate_normalized_string(value),
            "token" => Self::validate_token(value),
            "language" => Self::validate_language(value),
            "Name" => Self::validate_name(value),
            "NCName" => Self::validate_ncname(value),
            "NMTOKEN" => Self::validate_nmtoken(value),

            // Boolean
            "boolean" => Self::validate_boolean(value),

            // Numeric types - Decimal
            "decimal" => Self::validate_decimal(value),
            "integer" => Self::validate_integer(value),
            "long" => Self::validate_long(value),
            "int" => Self::validate_int(value),
            "short" => Self::validate_short(value),
            "byte" => Self::validate_byte(value),
            "nonNegativeInteger" => Self::validate_non_negative_integer(value),
            "positiveInteger" => Self::validate_positive_integer(value),
            "nonPositiveInteger" => Self::validate_non_positive_integer(value),
            "negativeInteger" => Self::validate_negative_integer(value),
            "unsignedLong" => Self::validate_unsigned_long(value),
            "unsignedInt" => Self::validate_unsigned_int(value),
            "unsignedShort" => Self::validate_unsigned_short(value),
            "unsignedByte" => Self::validate_unsigned_byte(value),

            // Numeric types - Floating point
            "float" => Self::validate_float(value),
            "double" => Self::validate_double(value),

            // Date and time types
            "dateTime" => Self::validate_datetime(value),
            "dateTimeStamp" => Self::validate_datetime_stamp(value),
            "date" => Self::validate_date(value),
            "time" => Self::validate_time(value),
            "gYear" => Self::validate_gyear(value),
            "gYearMonth" => Self::validate_gyear_month(value),
            "gMonth" => Self::validate_gmonth(value),
            "gMonthDay" => Self::validate_gmonth_day(value),
            "gDay" => Self::validate_gday(value),
            "duration" => Self::validate_duration(value),

            // Binary types
            "hexBinary" => Self::validate_hex_binary(value),
            "base64Binary" => Self::validate_base64_binary(value),

            // URI type
            "anyURI" => Self::validate_any_uri(value),

            // Unknown XSD datatype (e.g. `xsd:String` with a capital S):
            // strict → error; ignore → arbitrary datatype, no lexical
            // constraint (HermiT factory), so the literal stays well-formed.
            _ => {
                if self.ignore_unsupported {
                    self.warn_unsupported_once(datatype_iri_str);
                    Ok(true)
                } else {
                    Err(Error::invalid_input(format!(
                        "Unknown XSD datatype: {datatype_local}"
                    )))
                }
            }
        }
    }

    /// Validate a datatype match between two IRIs
    #[must_use]
    pub fn datatypes_compatible(datatype1: &IRI, datatype2: &IRI) -> bool {
        if datatype1 == datatype2 {
            return true;
        }

        let s1 = datatype1.as_str();
        let s2 = datatype2.as_str();

        // owl:real contains every numeric XSD datatype and owl:rational.
        if s1 == OWL_REAL {
            return Self::is_real_member(s2);
        }
        if s2 == OWL_REAL {
            return Self::is_real_member(s1);
        }
        // owl:rational contains decimal and the integer family (but not float/double,
        // whose value spaces include INF/NaN, nor real itself).
        if s1 == OWL_RATIONAL {
            return Self::is_rational_member(s2);
        }
        if s2 == OWL_RATIONAL {
            return Self::is_rational_member(s1);
        }

        // Check for derived types
        Self::is_derived_type(datatype1, datatype2) || Self::is_derived_type(datatype2, datatype1)
    }

    /// Whether the value space of the datatype identified by `iri_str` is a subset of
    /// `owl:real` (all numeric XSD datatypes plus rational).
    fn is_real_member(iri_str: &str) -> bool {
        match OWL2Datatype::from_iri(&IRI::new(iri_str)) {
            Some(dt) => dt.is_numeric() || matches!(dt, OWL2Datatype::Rational),
            None => false,
        }
    }

    /// Whether the value space of the datatype identified by `iri_str` is a subset of
    /// `owl:rational` (decimal and the integer family).
    fn is_rational_member(iri_str: &str) -> bool {
        match OWL2Datatype::from_iri(&IRI::new(iri_str)) {
            Some(dt) => {
                dt.is_numeric()
                    && !matches!(
                        dt,
                        OWL2Datatype::Float
                            | OWL2Datatype::Double
                            | OWL2Datatype::Real
                            | OWL2Datatype::Rational
                    )
            }
            None => false,
        }
    }

    /// Datatype compatibility that also resolves user-defined datatypes
    /// (`DatatypeDefinition` axioms) to their base datatype before comparing.
    #[must_use]
    pub fn datatypes_compatible_with(&self, a: &IRI, b: &IRI) -> bool {
        if a == b {
            return true;
        }
        let resolved_a = self.resolve_to_base(a);
        let resolved_b = self.resolve_to_base(b);
        match (resolved_a, resolved_b) {
            (Some(ra), Some(rb)) => Self::datatypes_compatible(&ra, &rb),
            _ => Self::datatypes_compatible(a, b),
        }
    }

    /// Follow the `DatatypeDefinition` chain of a datatype IRI down to its underlying base
    /// datatype, returning `None` if a definition uses a non-datatype range (union,
    /// complement, one-of, …) — those cannot be summarised by a base datatype.
    fn resolve_to_base(&self, iri: &IRI) -> Option<IRI> {
        let mut current = iri.clone();
        for _ in 0..16 {
            let Some(def) = self.manager.get_datatype_definition(&current) else {
                break;
            };
            match &def.data_range {
                DataRange::Datatype(base) => current = base.clone(),
                DataRange::DatatypeRestriction { datatype: base, .. } => current = base.clone(),
                _ => return None,
            }
        }
        Some(current)
    }

    /// Whether `lexical` is a well-formed literal of the built-in datatype `iri`.
    ///
    /// Called only for built-in (non-user-defined) range datatypes; user-defined ranges are
    /// handled by recursing into their definition before this point.
    fn lexical_matches_builtin_iri(&self, iri: &IRI, lexical: &str) -> Result<bool> {
        if iri.as_str() == OWL_REAL || iri.as_str() == OWL_RATIONAL {
            // Both value spaces consist of the rational/real numbers: only
            // exact numeric lexical forms (integer, decimal, `n/d`) belong —
            // `INF`, `NaN` and exponent notation are excluded.
            return Ok(Numeric::is_exact_numeric_lexical(lexical));
        }
        match OWL2Datatype::from_iri(iri) {
            Some(dt) => Ok(Self::lexical_valid_for_builtin(&dt, lexical)),
            // Unknown (non-built-in, non-defined) datatype: strict → error
            // under OWL 2 conformance §2.2.1; ignore → abstain (the caller's
            // existing `Err` "no decision" signal), never silent membership.
            None => Err(self.unsupported_error(
                format!("Unknown datatype IRI in data range: {}", iri.as_str()),
                iri.as_str(),
            )),
        }
    }

    /// Whether a lexical form is a well-formed literal of the built-in datatype `dt`.
    fn lexical_valid_for_builtin(dt: &OWL2Datatype, lexical: &str) -> bool {
        match dt {
            OWL2Datatype::String
            | OWL2Datatype::NormalizedString
            | OWL2Datatype::Token
            | OWL2Datatype::Language
            | OWL2Datatype::Name
            | OWL2Datatype::NCName
            | OWL2Datatype::NMTOKEN
            | OWL2Datatype::NMTOKENS
            | OWL2Datatype::PlainLiteral
            | OWL2Datatype::RdfPlainLiteral
            | OWL2Datatype::LangString
            | OWL2Datatype::Literal => true,
            // rdf:HTML has no lexical constraint: any string is a value of
            // rdf:HTML (HTML5 well-formedness is *not* required by OWL 2;
            // this is intentional, not a missing check).
            OWL2Datatype::RdfText => true,
            // rdf:XMLLiteral: the lexical form must be well-formed XML.
            OWL2Datatype::XMLLiteral | OWL2Datatype::RdfXMLLiteral => {
                Self::xml_is_well_formed(lexical)
            }
            OWL2Datatype::Boolean => matches!(lexical, "true" | "false" | "1" | "0"),
            OWL2Datatype::Integer => lexical.parse::<i128>().is_ok(),
            OWL2Datatype::Long => lexical.parse::<i64>().is_ok(),
            OWL2Datatype::Int => lexical.parse::<i32>().is_ok(),
            OWL2Datatype::Short => lexical.parse::<i16>().is_ok(),
            OWL2Datatype::Byte => lexical.parse::<i8>().is_ok(),
            OWL2Datatype::NonNegativeInteger => lexical.parse::<i128>().is_ok_and(|v| v >= 0),
            OWL2Datatype::PositiveInteger => lexical.parse::<i128>().is_ok_and(|v| v > 0),
            OWL2Datatype::NonPositiveInteger => lexical.parse::<i128>().is_ok_and(|v| v <= 0),
            OWL2Datatype::NegativeInteger => lexical.parse::<i128>().is_ok_and(|v| v < 0),
            OWL2Datatype::UnsignedLong => lexical.parse::<u64>().is_ok(),
            OWL2Datatype::UnsignedInt => lexical.parse::<u32>().is_ok(),
            OWL2Datatype::UnsignedShort => lexical.parse::<u16>().is_ok(),
            OWL2Datatype::UnsignedByte => lexical.parse::<u8>().is_ok(),
            OWL2Datatype::Decimal => Self::validate_decimal(lexical).unwrap_or(false),
            OWL2Datatype::Float | OWL2Datatype::Double => {
                lexical.parse::<f64>().is_ok() || matches!(lexical, "INF" | "-INF" | "NaN")
            }
            OWL2Datatype::DateTime => Self::validate_datetime(lexical).unwrap_or(false),
            OWL2Datatype::DateTimeStamp => Self::validate_datetime_stamp(lexical).unwrap_or(false),
            OWL2Datatype::Date => Self::validate_date(lexical).unwrap_or(false),
            OWL2Datatype::Time => Self::validate_time(lexical).unwrap_or(false),
            OWL2Datatype::GYear => Self::validate_gyear(lexical).unwrap_or(false),
            OWL2Datatype::GYearMonth => Self::validate_gyear_month(lexical).unwrap_or(false),
            OWL2Datatype::GMonthDay => Self::validate_gmonth_day(lexical).unwrap_or(false),
            OWL2Datatype::GMonth => Self::validate_gmonth(lexical).unwrap_or(false),
            OWL2Datatype::GDay => Self::validate_gday(lexical).unwrap_or(false),
            OWL2Datatype::Duration
            | OWL2Datatype::DayTimeDuration
            | OWL2Datatype::YearMonthDuration => Self::validate_duration(lexical).unwrap_or(false),
            OWL2Datatype::HexBinary => Self::validate_hex_binary(lexical).unwrap_or(false),
            OWL2Datatype::Base64Binary => Self::validate_base64_binary(lexical).unwrap_or(false),
            OWL2Datatype::AnyURI => Self::validate_any_uri(lexical).unwrap_or(false),
            OWL2Datatype::Real | OWL2Datatype::Rational => {
                Numeric::is_exact_numeric_lexical(lexical)
            }
        }
    }

    /// XML well-formedness for `rdf:XMLLiteral`.
    ///
    /// The lexical form is an XML *fragment*, so it is parsed wrapped in a
    /// synthetic root element (the wrapper itself is irrelevant to the
    /// result). Malformed markup ⇒ `false` — the literal is not a member of
    /// the datatype's value space — never an error.
    fn xml_is_well_formed(lexical: &str) -> bool {
        let wrapped = format!("<oxidowl-fragment>{lexical}</oxidowl-fragment>");
        roxmltree::Document::parse(&wrapped).is_ok()
    }

    /// Value equality for `rdf:XMLLiteral` literals.
    ///
    /// Two fragments denote the same value when their canonical XML forms
    /// coincide: element/attribute names (with namespace URIs), attribute
    /// values (already normalised by the XML parser) with the **attributes
    /// sorted**, and text with **whitespace runs collapsed to a single
    /// space** — exactly the granularity that separates the W3C pair
    /// `WebOnt-miscellaneous-202` (attribute order + whitespace placement ⇒
    /// equal) from `WebOnt-miscellaneous-203` (one fragment carries
    /// leading/trailing whitespace *text* nodes the other lacks ⇒ distinct).
    /// Whitespace is deliberately **not** trimmed. Unparsable fragments fall
    /// back to lexical comparison.
    fn xml_literals_equal(a: &str, b: &str) -> bool {
        if a == b {
            return true;
        }
        match (
            Self::canonical_xml_fragment(a),
            Self::canonical_xml_fragment(b),
        ) {
            (Some(x), Some(y)) => x == y,
            _ => a == b,
        }
    }

    /// Canonical serialisation of an XML fragment: sorted attributes,
    /// whitespace-collapsed text, explicit end tags, names rendered with
    /// their namespace URI. `None` when the fragment is not well-formed.
    fn canonical_xml_fragment(lexical: &str) -> Option<String> {
        let wrapped = format!("<oxidowl-fragment>{lexical}</oxidowl-fragment>");
        let doc = roxmltree::Document::parse(&wrapped).ok()?;
        let mut out = String::new();
        Self::write_canonical_xml(doc.root_element(), &mut out);
        Some(out)
    }

    fn write_canonical_xml(node: roxmltree::Node<'_, '_>, out: &mut String) {
        if node.is_text() {
            // Collapse whitespace runs to one space; keep the edges (no trim).
            let mut prev_ws = false;
            for c in node.text().unwrap_or("").chars() {
                if c.is_whitespace() {
                    if !prev_ws {
                        out.push(' ');
                        prev_ws = true;
                    }
                } else {
                    out.push(c);
                    prev_ws = false;
                }
            }
            return;
        }
        if node.is_comment() {
            out.push_str("<!--");
            out.push_str(node.text().unwrap_or(""));
            out.push_str("-->");
            return;
        }
        if !node.is_element() {
            return; // processing instructions and the like: not value-relevant here
        }
        let name = node.tag_name();
        out.push('<');
        if let Some(ns) = name.namespace() {
            out.push_str(&format!("{{{ns}}}"));
        }
        out.push_str(name.name());
        let mut attrs: Vec<roxmltree::Attribute> = node.attributes().collect();
        attrs.sort_by(|x, y| {
            (x.namespace().unwrap_or(""), x.name()).cmp(&(y.namespace().unwrap_or(""), y.name()))
        });
        for attr in attrs {
            out.push(' ');
            if let Some(ns) = attr.namespace() {
                out.push_str(&format!("{{{ns}}}"));
            }
            out.push_str(attr.name());
            out.push_str("=\"");
            out.push_str(attr.value());
            out.push('"');
        }
        out.push('>');
        for child in node.children() {
            Self::write_canonical_xml(child, out);
        }
        out.push_str("</");
        if let Some(ns) = name.namespace() {
            out.push_str(&format!("{{{ns}}}"));
        }
        out.push_str(name.name());
        out.push('>');
    }

    /// Check if type1 is derived from type2
    fn is_derived_type(type1: &IRI, type2: &IRI) -> bool {
        let t1_str = type1.as_str();
        let t2_str = type2.as_str();

        if !t1_str.starts_with(XSD_NS) || !t2_str.starts_with(XSD_NS) {
            return false;
        }

        let local1 = &t1_str[XSD_NS.len()..];
        let local2 = &t2_str[XSD_NS.len()..];

        // Check derivation hierarchy
        match (local1, local2) {
            // dateTimeStamp ⊑ dateTime (the timestamp restriction is the
            // required-timezone facet of dateTime).
            ("dateTimeStamp", "dateTime") => true,
            // The duration subtypes are facet restrictions of duration.
            ("dayTimeDuration" | "yearMonthDuration", "duration") => true,
            // Integer hierarchy
            (_, "decimal") if Self::is_integer_type(local1) => true,
            (_, "integer")
                if matches!(
                    local1,
                    "long"
                        | "int"
                        | "short"
                        | "byte"
                        | "nonNegativeInteger"
                        | "positiveInteger"
                        | "nonPositiveInteger"
                        | "negativeInteger"
                        | "unsignedLong"
                        | "unsignedInt"
                        | "unsignedShort"
                        | "unsignedByte"
                ) =>
            {
                true
            }
            ("int" | "short" | "byte", "long") => true,
            ("short" | "byte", "int") => true,
            ("byte", "short") => true,
            ("positiveInteger", "nonNegativeInteger") => true,
            ("negativeInteger", "nonPositiveInteger") => true,
            ("unsignedInt" | "unsignedShort" | "unsignedByte", "unsignedLong") => true,
            ("unsignedShort" | "unsignedByte", "unsignedInt") => true,
            ("unsignedByte", "unsignedShort") => true,

            // String hierarchy
            (
                "normalizedString" | "token" | "language" | "Name" | "NCName" | "NMTOKEN",
                "string",
            ) => true,
            ("token" | "language" | "Name" | "NCName" | "NMTOKEN", "normalizedString") => true,
            ("Name" | "NCName", "token") => true,
            ("NCName", "Name") => true,

            _ => false,
        }
    }

    fn is_integer_type(local_name: &str) -> bool {
        matches!(
            local_name,
            "integer"
                | "long"
                | "int"
                | "short"
                | "byte"
                | "nonNegativeInteger"
                | "positiveInteger"
                | "nonPositiveInteger"
                | "negativeInteger"
                | "unsignedLong"
                | "unsignedInt"
                | "unsignedShort"
                | "unsignedByte"
        )
    }

    // String type validators
    fn validate_normalized_string(value: &str) -> Result<bool> {
        // No carriage returns, line feeds, or tabs
        Ok(!value.chars().any(|c| c == '\r' || c == '\n' || c == '\t'))
    }

    fn validate_token(value: &str) -> Result<bool> {
        // Normalized, no leading/trailing spaces, no consecutive spaces
        if !Self::validate_normalized_string(value)? {
            return Ok(false);
        }
        Ok(!value.starts_with(' ') && !value.ends_with(' ') && !value.contains("  "))
    }

    fn validate_language(value: &str) -> Result<bool> {
        // RFC 3066 language tag pattern: [a-zA-Z]{1,8}(-[a-zA-Z0-9]{1,8})*
        let parts: Vec<&str> = value.split('-').collect();
        if parts.is_empty() {
            return Ok(false);
        }

        // First part must be letters only, 1-8 characters
        if !parts[0].chars().all(|c| c.is_ascii_alphabetic())
            || parts[0].len() > 8
            || parts[0].is_empty()
        {
            return Ok(false);
        }

        // Subsequent parts must be alphanumeric, 1-8 characters
        for part in &parts[1..] {
            if !part.chars().all(|c| c.is_ascii_alphanumeric()) || part.len() > 8 || part.is_empty()
            {
                return Ok(false);
            }
        }

        Ok(true)
    }

    fn validate_name(value: &str) -> Result<bool> {
        // XML Name: starts with letter/underscore/colon, then NameChar*
        if value.is_empty() {
            return Ok(false);
        }
        let first = value
            .chars()
            .next()
            .ok_or_else(|| Error::internal("Empty string after is_empty check"))?;
        Ok((first.is_alphabetic() || first == '_' || first == ':')
            && value
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == ':' || c == '-' || c == '.'))
    }

    fn validate_ncname(value: &str) -> Result<bool> {
        // Like Name but no colons
        if value.is_empty() {
            return Ok(false);
        }
        let first = value
            .chars()
            .next()
            .ok_or_else(|| Error::internal("Empty string after is_empty check"))?;
        Ok((first.is_alphabetic() || first == '_')
            && value
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '.')
            && !value.contains(':'))
    }

    fn validate_nmtoken(value: &str) -> Result<bool> {
        // NameChar+
        Ok(!value.is_empty()
            && value
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == ':' || c == '-' || c == '.'))
    }

    // Boolean validator
    fn validate_boolean(value: &str) -> Result<bool> {
        Ok(matches!(value, "true" | "false" | "1" | "0"))
    }

    // Numeric validators
    fn validate_decimal(value: &str) -> Result<bool> {
        // Optional sign, digits, optional decimal point and more digits
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }

        let without_sign = trimmed
            .strip_prefix('+')
            .or_else(|| trimmed.strip_prefix('-'))
            .unwrap_or(trimmed);

        // Must have at least one digit
        if !without_sign.chars().any(|c| c.is_ascii_digit()) {
            return Ok(false);
        }

        // Can have at most one decimal point
        let decimal_count = without_sign.matches('.').count();
        if decimal_count > 1 {
            return Ok(false);
        }

        Ok(without_sign.chars().all(|c| c.is_ascii_digit() || c == '.'))
    }

    fn validate_integer(value: &str) -> Result<bool> {
        Ok(i128::from_str(value.trim()).is_ok())
    }

    fn validate_long(value: &str) -> Result<bool> {
        Ok(i64::from_str(value.trim()).is_ok())
    }

    fn validate_int(value: &str) -> Result<bool> {
        Ok(i32::from_str(value.trim()).is_ok())
    }

    fn validate_short(value: &str) -> Result<bool> {
        Ok(i16::from_str(value.trim()).is_ok())
    }

    fn validate_byte(value: &str) -> Result<bool> {
        Ok(i8::from_str(value.trim()).is_ok())
    }

    fn validate_non_negative_integer(value: &str) -> Result<bool> {
        match i128::from_str(value.trim()) {
            Ok(n) => Ok(n >= 0),
            Err(_) => Ok(false),
        }
    }

    fn validate_positive_integer(value: &str) -> Result<bool> {
        match i128::from_str(value.trim()) {
            Ok(n) => Ok(n > 0),
            Err(_) => Ok(false),
        }
    }

    fn validate_non_positive_integer(value: &str) -> Result<bool> {
        match i128::from_str(value.trim()) {
            Ok(n) => Ok(n <= 0),
            Err(_) => Ok(false),
        }
    }

    fn validate_negative_integer(value: &str) -> Result<bool> {
        match i128::from_str(value.trim()) {
            Ok(n) => Ok(n < 0),
            Err(_) => Ok(false),
        }
    }

    fn validate_unsigned_long(value: &str) -> Result<bool> {
        Ok(u64::from_str(value.trim()).is_ok())
    }

    fn validate_unsigned_int(value: &str) -> Result<bool> {
        Ok(u32::from_str(value.trim()).is_ok())
    }

    fn validate_unsigned_short(value: &str) -> Result<bool> {
        Ok(u16::from_str(value.trim()).is_ok())
    }

    fn validate_unsigned_byte(value: &str) -> Result<bool> {
        Ok(u8::from_str(value.trim()).is_ok())
    }

    fn validate_float(value: &str) -> Result<bool> {
        let trimmed = value.trim();
        Ok(f32::from_str(trimmed).is_ok() || matches!(trimmed, "INF" | "-INF" | "NaN"))
    }

    fn validate_double(value: &str) -> Result<bool> {
        let trimmed = value.trim();
        Ok(f64::from_str(trimmed).is_ok() || matches!(trimmed, "INF" | "-INF" | "NaN"))
    }

    // Date/Time validators using XSD dateTime pattern matching.
    // Covers the most common ISO 8601 formats: date with time, timezone,
    // fractional seconds, and date-only forms.
    //
    // The patterns below are compile-once `LazyLock` statics: the tableau's
    // per-iteration datatype sweeps (`apply_role_rules` range checks, clause
    // checking) validate every data literal against every candidate range on
    // every expansion iteration, so compiling these *fixed* patterns per call
    // dominated whole consumer runs (measured: ~19 000 compilations / ~6.6 s
    // per tableau snapshot build on one workload). The patterns are identical
    // to the previous per-call ones — only the compilation is hoisted; user
    // facet patterns (`Regex::new(facet_value)`) stay dynamic.
    fn validate_datetime(value: &str) -> Result<bool> {
        // Basic format: YYYY-MM-DDTHH:MM:SS(.sss)?(Z|[+-]HH:MM)?
        static DATETIME_PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| {
                regex::Regex::new(
                    r"^-?\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:[0-5]\d(\.\d+)?(Z|[+-]\d{2}:\d{2})?$",
                )
                .expect("Valid hardcoded regex pattern for datetime")
            });
        Ok(DATETIME_PATTERN.is_match(value))
    }

    fn validate_datetime_stamp(value: &str) -> Result<bool> {
        // Like dateTime but timezone is required
        static DATETIME_STAMP_PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| {
                regex::Regex::new(
                    r"^-?\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:[0-5]\d(\.\d+)?(Z|[+-]\d{2}:\d{2})$",
                )
                .expect("Valid hardcoded regex pattern for datetime stamp")
            });
        Ok(DATETIME_STAMP_PATTERN.is_match(value))
    }

    fn validate_date(value: &str) -> Result<bool> {
        // Format: YYYY-MM-DD(Z|[+-]HH:MM)?
        static DATE_PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"^-?\d{4}-\d{2}-\d{2}(Z|[+-]\d{2}:\d{2})?$")
                .expect("Valid hardcoded regex pattern for date")
        });
        Ok(DATE_PATTERN.is_match(value))
    }

    fn validate_time(value: &str) -> Result<bool> {
        // Format: HH:MM:SS(.sss)?(Z|[+-]HH:MM)?
        static TIME_PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"^\d{2}:\d{2}:[0-5]\d(\.\d+)?(Z|[+-]\d{2}:\d{2})?$")
                .expect("Valid hardcoded regex pattern for time")
        });
        Ok(TIME_PATTERN.is_match(value))
    }

    fn validate_gyear(value: &str) -> Result<bool> {
        static GYEAR_PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"^-?\d{4}(Z|[+-]\d{2}:\d{2})?$")
                .expect("Valid hardcoded regex pattern for gYear")
        });
        Ok(GYEAR_PATTERN.is_match(value))
    }

    fn validate_gyear_month(value: &str) -> Result<bool> {
        static GYEAR_MONTH_PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| {
                regex::Regex::new(r"^-?\d{4}-\d{2}(Z|[+-]\d{2}:\d{2})?$")
                    .expect("Valid hardcoded regex pattern for gYearMonth")
            });
        Ok(GYEAR_MONTH_PATTERN.is_match(value))
    }

    fn validate_gmonth(value: &str) -> Result<bool> {
        static GMONTH_PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"^--\d{2}(Z|[+-]\d{2}:\d{2})?$")
                .expect("Valid hardcoded regex pattern for gMonth")
        });
        Ok(GMONTH_PATTERN.is_match(value))
    }

    fn validate_gmonth_day(value: &str) -> Result<bool> {
        static GMONTH_DAY_PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| {
                regex::Regex::new(r"^--\d{2}-\d{2}(Z|[+-]\d{2}:\d{2})?$")
                    .expect("Valid hardcoded regex pattern for gMonthDay")
            });
        Ok(GMONTH_DAY_PATTERN.is_match(value))
    }

    fn validate_gday(value: &str) -> Result<bool> {
        static GDAY_PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"^---\d{2}(Z|[+-]\d{2}:\d{2})?$")
                .expect("Valid hardcoded regex pattern for gDay")
        });
        Ok(GDAY_PATTERN.is_match(value))
    }

    fn validate_duration(value: &str) -> Result<bool> {
        // Format: P(nY)?(nM)?(nD)?(T(nH)?(nM)?(nS)?)?
        static DURATION_PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| {
                regex::Regex::new(r"^-?P(\d+Y)?(\d+M)?(\d+D)?(T(\d+H)?(\d+M)?(\d+(\.\d+)?S)?)?$")
                    .expect("Valid hardcoded regex pattern for duration")
            });
        Ok(DURATION_PATTERN.is_match(value))
    }

    // Binary validators
    fn validate_hex_binary(value: &str) -> Result<bool> {
        Ok(value.chars().all(|c| c.is_ascii_hexdigit()) && value.len().is_multiple_of(2))
    }

    fn validate_base64_binary(value: &str) -> Result<bool> {
        // Remove whitespace
        let clean: String = value.chars().filter(|c| !c.is_whitespace()).collect();

        // Must be valid base64 characters
        let valid_chars = clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=');

        // Padding must be correct
        let padding_ok = match clean.matches('=').count() {
            0 => true,
            1 => clean.ends_with('='),
            2 => clean.ends_with("=="),
            _ => false,
        };

        Ok(valid_chars && padding_ok && clean.len().is_multiple_of(4))
    }

    // URI validator
    fn validate_any_uri(_value: &str) -> Result<bool> {
        // The lexical space of `xsd:anyURI` is *any* string: XSD assigns the
        // datatype the `collapse` whiteSpace facet, so whitespace is folded
        // into the value, never rejected — a space-containing lexical form
        // such as "IMG/Organe de Corti.gif" (GitHub issue #40) is a member,
        // and so is the empty (relative) URI. Membership against *other*
        // datatypes is unaffected: `xsd:anyURI` remains a distinct value
        // space from `xsd:string`/`normalizedString`/`token`.
        Ok(true)
    }

    // ─────────────────────────────────────────────────────────────────────────────
    // Value-space reasoning (shared by the classification service and the tableau)
    // ─────────────────────────────────────────────────────────────────────────────

    /// Whether the literal's value lies in the value space of `range`.
    ///
    /// This is the single value-space membership check used by both the ABox/instance
    /// classification path and the tableau datatype rules. It covers:
    /// - datatype compatibility (including derived XSD types and `owl:real`/`owl:rational`)
    /// - user-defined datatypes (`DatatypeDefinition` axioms)
    /// - all constraining facets (`length`, `minLength`, `maxLength`, `pattern`,
    ///   `totalDigits`, `fractionDigits`, `langRange`, and the ordering facets)
    /// - `DataOneOf`, intersections, unions and complements.
    ///
    /// Returns `Err` when the range contains a datatype IRI or a constraining
    /// facet the implementation does not know: OWL 2 conformance §2.2.1 makes
    /// those *errors*, never silent membership.
    pub fn literal_satisfies_data_range(
        &self,
        literal: &Literal,
        range: &DataRange,
    ) -> Result<bool> {
        match range {
            DataRange::Datatype(datatype_iri) => {
                let iri_str = datatype_iri.as_str();
                // Top datatype: every literal belongs to rdfs:Literal.
                if iri_str == RDFS_LITERAL {
                    return Ok(true);
                }

                // User-defined datatype → check against its defining data range. This
                // recurses into a *distinct* range (the definition), so it terminates even
                // for literals whose own datatype is user-defined.
                if let Some(definition) = self.manager.get_datatype_definition(datatype_iri) {
                    return self.literal_satisfies_data_range(literal, &definition.data_range);
                }

                // Unknown datatype IRI in the range: OWL 2 conformance §2.2.1
                // requires an error — a range the implementation cannot interpret
                // must never be treated as "everyone is a member".
                if OWL2Datatype::from_iri(datatype_iri).is_none() {
                    return Err(self.unsupported_error(
                        format!("Unknown datatype IRI in data range: {iri_str}"),
                        iri_str,
                    ));
                }

                // rdf:langString: exactly the language-tagged literals.
                if iri_str == RDF_LANG_STRING {
                    return Ok(literal.language.is_some()
                        || literal
                            .datatype
                            .as_ref()
                            .is_some_and(|d| d.as_str() == RDF_LANG_STRING));
                }

                // The literal's effective datatype: a language tag makes it an
                // `rdf:langString` value (RDF 1.1), an absent datatype means
                // `xsd:string`. A language-tagged literal therefore belongs to
                // `rdf:langString` and to `rdfs:Literal`, but never to
                // `xsd:string` (their value spaces are disjoint).
                let effective = if literal.language.is_some() {
                    IRI::new(RDF_LANG_STRING)
                } else {
                    match &literal.datatype {
                        Some(url) => IRI::new(url.as_str()),
                        None => IRI::new(&format!("{XSD_NS}string")),
                    }
                };
                // An ABox literal tagged with an unsupported datatype has an
                // unknown value space. It must never be read as a *definite*
                // non-member of a known range (that would raise a false
                // inconsistency): strict errors, ignore abstains.
                let effective_str = effective.as_str();
                if OWL2Datatype::from_iri(&effective).is_none()
                    && self.manager.get_datatype_definition(&effective).is_none()
                {
                    return Err(self.unsupported_error(
                        format!("Unknown datatype IRI in data range: {effective_str}"),
                        effective_str,
                    ));
                }
                if !self.datatypes_compatible_with(&effective, datatype_iri) {
                    return Ok(false);
                }
                self.lexical_matches_builtin_iri(datatype_iri, &literal.value)
            }
            DataRange::DatatypeRestriction {
                datatype,
                restrictions,
            } => {
                // Must be a member of the base datatype AND satisfy every facet.
                if !self
                    .literal_satisfies_data_range(literal, &DataRange::Datatype(datatype.clone()))?
                {
                    return Ok(false);
                }
                for restriction in restrictions {
                    if !self.evaluate_facet_restriction_with_policy(literal, restriction)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            DataRange::DataIntersectionOf(ranges) => {
                for range in ranges {
                    if !self.literal_satisfies_data_range(literal, range)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            DataRange::DataUnionOf(ranges) => {
                for range in ranges {
                    if self.literal_satisfies_data_range(literal, range)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            DataRange::DataComplementOf(range) => {
                Ok(!self.literal_satisfies_data_range(literal, range)?)
            }
            DataRange::DataOneOf(literals) => Ok(literals
                .iter()
                .any(|candidate| Self::literal_values_equal(literal, candidate))),
        }
    }

    /// Whether two data ranges are provably disjoint at the datatype level
    /// (no literal value can belong to both).
    ///
    /// Used to detect empty intersections such as `xsd:int ⊓ xsd:string`.
    /// Built-in pairs are decided by the *exact* value-space model:
    ///
    /// * numeric families are disjoint across primitives
    ///   (`xsd:decimal ⊓ xsd:double`, `xsd:float ⊓ xsd:double`,
    ///   `owl:rational ⊓ xsd:double` — `HermiT` agrees) while the exact family
    ///   is analysed down to the integer subranges
    ///   (`xsd:positiveInteger ⊓ xsd:negativeInteger` is empty);
    /// * each temporal datatype kind is disjoint from every other kind
    ///   (`xsd:date ⊓ xsd:dateTime` is empty, `xsd:duration` and its
    ///   subtypes share one value space);
    /// * everything else falls back to category identity.
    #[must_use]
    pub fn datatypes_are_disjoint(a: &IRI, b: &IRI) -> bool {
        if a == b {
            return false;
        }
        if a.as_str() == RDFS_LITERAL || b.as_str() == RDFS_LITERAL {
            return false;
        }
        if Self::datatypes_compatible(a, b) {
            return false;
        }
        match (OWL2Datatype::from_iri(a), OWL2Datatype::from_iri(b)) {
            (Some(x), Some(y)) => Self::builtin_datatypes_disjoint(&x, &y),
            // A user-defined or unknown datatype cannot be proven disjoint
            // from here (its defining range lives in the DatatypeManager).
            _ => false,
        }
    }

    /// The numeric family of a built-in datatype, if it is numeric.
    fn numeric_family(dt: &OWL2Datatype) -> Option<NumericFamily> {
        if dt == &OWL2Datatype::Real {
            // owl:real spans every numeric family — it overlaps all of them.
            return Some(NumericFamily::Exact);
        }
        match dt {
            OWL2Datatype::Float => Some(NumericFamily::Float),
            OWL2Datatype::Double => Some(NumericFamily::Double),
            other if other.is_numeric() => Some(NumericFamily::Exact),
            _ => None,
        }
    }

    /// The integer interval `[lo, hi]` of a bounded integer datatype, or
    /// `None` when the datatype is not part of the integer subfamily
    /// (`xsd:decimal`, `owl:rational`, `owl:real` are unbounded exact
    /// datatypes; everything non-numeric has no interval at all).
    fn integer_bounds(dt: &OWL2Datatype) -> Option<(i128, i128)> {
        use OWL2Datatype as D;
        Some(match dt {
            D::Integer => (i128::MIN, i128::MAX),
            D::Long => (i128::from(i64::MIN), i128::from(i64::MAX)),
            D::Int => (i128::from(i32::MIN), i128::from(i32::MAX)),
            D::Short => (i128::from(i16::MIN), i128::from(i16::MAX)),
            D::Byte => (i128::from(i8::MIN), i128::from(i8::MAX)),
            D::NonNegativeInteger => (0, i128::MAX),
            D::PositiveInteger => (1, i128::MAX),
            D::NonPositiveInteger => (i128::MIN, 0),
            D::NegativeInteger => (i128::MIN, -1),
            D::UnsignedLong => (0, i128::from(u64::MAX)),
            D::UnsignedInt => (0, i128::from(u32::MAX)),
            D::UnsignedShort => (0, i128::from(u16::MAX)),
            D::UnsignedByte => (0, i128::from(u8::MAX)),
            _ => return None,
        })
    }

    /// Whether two built-in datatypes have provably disjoint value spaces.
    fn builtin_datatypes_disjoint(x: &OWL2Datatype, y: &OWL2Datatype) -> bool {
        let fx = Self::numeric_family(x);
        let fy = Self::numeric_family(y);
        match (fx, fy) {
            (Some(_), Some(_)) => {
                if x == &OWL2Datatype::Real || y == &OWL2Datatype::Real {
                    return false; // owl:real contains every numeric value space
                }
                if fx != fy {
                    return true; // different numeric primitives are disjoint
                }
                // Same numeric family: only the bounded integer subranges can
                // be disjoint (`positiveInteger ⊓ negativeInteger = ⊥`).
                match (Self::integer_bounds(x), Self::integer_bounds(y)) {
                    (Some((lo_a, hi_a)), Some((lo_b, hi_b))) => hi_a < lo_b || hi_b < lo_a,
                    _ => false, // decimal/rational are unbounded → overlap
                }
            }
            (Some(_), None) | (None, Some(_)) => true, // numeric vs non-numeric
            (None, None) => {
                if x.category() != y.category() {
                    return true;
                }
                // Within the temporal category each datatype *kind* is its own
                // value space (the duration subtypes share duration's).
                if x.category() == DatatypeCategory::Time {
                    return TemporalKind::of_datatype(x) != TemporalKind::of_datatype(y);
                }
                false
            }
        }
    }

    /// Whether a data range is provably empty (no literal can satisfy it).
    ///
    /// Used as a fast emptiness pre-check before minting fresh data values.
    #[must_use]
    pub fn data_range_is_empty(&self, range: &DataRange) -> bool {
        matches!(self.generate_literal_for_range(range, 0), RangeValue::Empty)
    }

    /// Generate a concrete literal whose value lies in `range`.
    ///
    /// `seed` offsets the canonical value so distinct seeds produce distinct values where
    /// the range's value space is infinite (used by the data ≥-rule to mint pairwise-≠
    /// successors).
    #[must_use]
    pub fn generate_literal_for_range(&self, range: &DataRange, seed: usize) -> RangeValue {
        match range {
            DataRange::Datatype(iri) => {
                let iri_str = iri.as_str();
                if iri_str == RDFS_LITERAL {
                    return RangeValue::Witness;
                }
                // User-defined datatype → generate from its defining range.
                if let Some(definition) = self.manager.get_datatype_definition(iri) {
                    return self.generate_literal_for_range(&definition.data_range, seed);
                }
                match OWL2Datatype::from_iri(iri) {
                    Some(dt) => RangeValue::Value(Self::canonical_literal(&dt, seed)),
                    // Unknown datatype → no concrete value; keep a syntactic
                    // witness (the existing "arbitrary" representation). Warn
                    // once here too: consistency checks reach this path without
                    // ever calling the membership predicate.
                    None => {
                        if self.ignore_unsupported {
                            self.warn_unsupported_once(iri.as_str());
                        }
                        RangeValue::Witness
                    }
                }
            }
            DataRange::DataOneOf(literals) => match literals.get(seed % literals.len().max(1)) {
                // Cycle through the enumerated values with `seed` so that
                // `generate_distinct_literal_for_range` can mint a *second*
                // distinct member (`{0.5, 0.6} ∧ ≥2` must be satisfiable),
                // while a one-value enumeration (`{"0.5"^^xsd:decimal,
                // "1/2"^^owl:rational}` — one value twice) still exhausts and
                // reports the range as unable to provide another value.
                Some(lit) => RangeValue::Value(lit.clone()),
                None => RangeValue::Empty, // DataOneOf() is the empty range.
            },
            DataRange::DatatypeRestriction {
                datatype,
                restrictions,
            } => {
                let base = DataRange::Datatype(datatype.clone());
                match self.generate_literal_for_range(&base, seed) {
                    RangeValue::Value(candidate) => {
                        let satisfies_all = restrictions.iter().all(|fr| {
                            Self::evaluate_facet_restriction(&candidate, fr).unwrap_or(false)
                        });
                        if satisfies_all {
                            RangeValue::Value(candidate)
                        } else {
                            self.synthesize_restriction_value(datatype, restrictions, seed)
                        }
                    }
                    RangeValue::Empty => RangeValue::Empty,
                    RangeValue::Witness => RangeValue::Witness,
                }
            }
            DataRange::DataIntersectionOf(ranges) => {
                if ranges.is_empty() {
                    return RangeValue::Empty;
                }
                // Two provably-disjoint datatype operands → empty intersection.
                for i in 0..ranges.len() {
                    for j in (i + 1)..ranges.len() {
                        if Self::ranges_provably_disjoint(&ranges[i], &ranges[j]) {
                            return RangeValue::Empty;
                        }
                    }
                }
                // Mint a value for one operand and verify it against all the others.
                for (k, sub) in ranges.iter().enumerate() {
                    match self.generate_literal_for_range(sub, seed) {
                        RangeValue::Value(lit) => {
                            let mut ok = true;
                            for (m, other) in ranges.iter().enumerate() {
                                if m == k {
                                    continue;
                                }
                                if !self
                                    .literal_satisfies_data_range(&lit, other)
                                    .unwrap_or(false)
                                {
                                    ok = false;
                                    break;
                                }
                            }
                            if ok {
                                return RangeValue::Value(lit);
                            }
                        }
                        RangeValue::Empty => return RangeValue::Empty,
                        RangeValue::Witness => {}
                    }
                }
                RangeValue::Witness
            }
            DataRange::DataUnionOf(ranges) => {
                for sub in ranges {
                    match self.generate_literal_for_range(sub, seed) {
                        RangeValue::Value(lit) => return RangeValue::Value(lit),
                        // Skip an empty branch; try the next disjunct.
                        RangeValue::Empty => {}
                        RangeValue::Witness => return RangeValue::Witness,
                    }
                }
                RangeValue::Empty // Every branch is empty.
            }
            DataRange::DataComplementOf(inner) => {
                // Mint a *concrete* value that is provably outside `inner`:
                // the tableau can only clash a `∀`-constraint against a
                // successor that carries a value (an untyped witness marker
                // can never be checked). Candidates are tried against the
                // inner range itself, so the complement's semantics decide
                // the witness — including `DataOneOf`, `DataIntersectionOf`
                // and facet-restricted inner ranges. `seed` varies the
                // integer candidate so repeated minting stays distinct.
                let offset = i128::try_from(seed).unwrap_or(0);
                let candidates = [
                    Literal::with_datatype(offset.to_string(), OWL2Datatype::Int.iri()),
                    Literal::with_datatype(format!("v{seed}"), OWL2Datatype::String.iri()),
                ];
                for candidate in candidates {
                    match self.literal_satisfies_data_range(&candidate, inner) {
                        Ok(false) => return RangeValue::Value(candidate),
                        Ok(true) => {}
                        // Membership in the inner range is undecidable
                        // (unknown datatype / facet): do not guess.
                        Err(_) => return RangeValue::Witness,
                    }
                }
                // Every candidate is a member of `inner`; no complement
                // witness is available from the pool (keep a syntactic one).
                RangeValue::Witness
            }
        }
    }

    /// Mint a literal in `range` that is value-distinct from every literal in `used`.
    ///
    /// Returns [`RangeValue::Empty`] when the range cannot provide another distinct value
    /// (e.g. `≥3 P xsd:boolean`, or `≥2` over a single-value facet-restricted range).
    #[must_use]
    pub fn generate_distinct_literal_for_range(
        &self,
        range: &DataRange,
        seed: usize,
        used: &HashSet<Literal>,
    ) -> RangeValue {
        let mut saw_candidate = false;
        for s in seed..=seed.saturating_add(16) {
            match self.generate_literal_for_range(range, s) {
                RangeValue::Value(lit) => {
                    if used.iter().all(|u| !Self::literal_values_equal(u, &lit)) {
                        return RangeValue::Value(lit);
                    }
                    saw_candidate = true;
                }
                RangeValue::Empty => {}
                RangeValue::Witness => return RangeValue::Witness,
            }
        }
        if saw_candidate {
            RangeValue::Empty
        } else {
            RangeValue::Witness
        }
    }

    /// Whether two top-level ranges are provably disjoint (empty intersection).
    fn ranges_provably_disjoint(a: &DataRange, b: &DataRange) -> bool {
        if let (DataRange::Datatype(x), DataRange::Datatype(y)) = (a, b) {
            return Self::datatypes_are_disjoint(x, y);
        }
        false
    }

    /// Try to synthesise a literal satisfying a facet-restricted range when the
    /// canonical base value fails a facet. Also detects contradictory facet sets
    /// (e.g. `minInclusive 10` + `maxInclusive 5`) and reports an empty range.
    ///
    /// All ordering bounds go through the exact numeric model (B4a): the
    /// contradiction tests compare exactly (never via `f64` rounding), the
    /// integer-family bases decide emptiness of the *integer* interval, and
    /// every minted candidate is verified against all facets **and** the base
    /// datatype before it is returned — a dense range that only *looks* empty
    /// (e.g. `(1.5, 2.0]`) yields a syntactic witness, not a false clash.
    fn synthesize_restriction_value(
        &self,
        datatype: &IRI,
        restrictions: &[FacetRestriction],
        seed: usize,
    ) -> RangeValue {
        let base_dt = OWL2Datatype::from_iri(datatype);
        let mut min_inc: Option<Numeric> = None;
        let mut max_inc: Option<Numeric> = None;
        let mut min_exc: Option<Numeric> = None;
        let mut max_exc: Option<Numeric> = None;
        let mut pattern: Option<&str> = None;
        let mut length: Option<usize> = None;
        let mut min_len: Option<usize> = None;
        let mut max_len: Option<usize> = None;
        // Digit facets discretise an otherwise dense value space; a present
        // but malformed value keeps `None`, which simply disables the
        // emptiness claim below (the sound fallback).
        let mut fraction_digits: Option<u32> = None;
        let mut total_digits: Option<u32> = None;

        for r in restrictions {
            let v = r.value.value.as_str();
            // A bound is parsed in the *base* datatype's value space (the
            // lexical form of a facet value must belong to the base type).
            let bound =
                Numeric::parse_for(v, base_dt.as_ref()).or_else(|| Numeric::parse_inferred(v));
            match r.facet.as_str() {
                "http://www.w3.org/2001/XMLSchema#minInclusive" => min_inc = bound,
                "http://www.w3.org/2001/XMLSchema#maxInclusive" => max_inc = bound,
                "http://www.w3.org/2001/XMLSchema#minExclusive" => min_exc = bound,
                "http://www.w3.org/2001/XMLSchema#maxExclusive" => max_exc = bound,
                "http://www.w3.org/2001/XMLSchema#pattern" => pattern = Some(v),
                "http://www.w3.org/2001/XMLSchema#length" => length = v.parse().ok(),
                "http://www.w3.org/2001/XMLSchema#minLength" => min_len = v.parse().ok(),
                "http://www.w3.org/2001/XMLSchema#maxLength" => max_len = v.parse().ok(),
                "http://www.w3.org/2001/XMLSchema#fractionDigits" => {
                    fraction_digits = v.parse().ok()
                }
                "http://www.w3.org/2001/XMLSchema#totalDigits" => total_digits = v.parse().ok(),
                _ => {}
            }
        }

        // ── Numeric bounds (exact) ───────────────────────────────────────────────
        // Contradictory facets → empty range. An indeterminate comparison
        // (overflow/`NaN`) conservatively does *not* report emptiness.
        let not_less = |o: Option<Ordering>| matches!(o, Some(Ordering::Greater | Ordering::Equal));
        if let (Some(lo), Some(hi)) = (&min_inc, &max_inc)
            && lo.cmp(hi) == Some(Ordering::Greater)
        {
            return RangeValue::Empty;
        }
        if let (Some(lo), Some(hi)) = (&min_exc, &max_inc)
            && not_less(lo.cmp(hi))
        {
            return RangeValue::Empty;
        }
        if let (Some(lo), Some(hi)) = (&min_exc, &max_exc)
            && not_less(lo.cmp(hi))
        {
            return RangeValue::Empty;
        }
        if let (Some(lo), Some(hi)) = (&min_inc, &max_exc)
            && not_less(lo.cmp(hi))
        {
            return RangeValue::Empty;
        }

        // ── Digit facets discretise the interval (F25 decimal residual) ─────
        //
        // `fractionDigits f` admits exactly the multiples of `10^-f` and
        // `totalDigits t` bounds every admissible value by `|v| < 10^t`
        // (positive ones by `v ≥ 10^-(t-1)`), so an interval holding no
        // admissible value is *provably* empty — e.g. decimal `(0.1, 0.2)`
        // exclusive with `fractionDigits 0` has no integral value inside and
        // must report `RangeValue::Empty` (an `∃` over it clashes), instead
        // of minting forever or falling through to `RangeValue::Witness`.
        // Every comparison is exact (`i128` ratios); an overflow or an
        // IEEE-family bound abstains, so a range the implementation cannot
        // decide keeps the sound `Witness` fallback — only a *provably*
        // empty interval may become `Empty`.
        if Self::digit_facets_preclude_values(
            base_dt.as_ref(),
            &min_inc,
            &max_inc,
            &min_exc,
            &max_exc,
            fraction_digits,
            total_digits,
        ) {
            return RangeValue::Empty;
        }

        let has_bounds =
            min_inc.is_some() || max_inc.is_some() || min_exc.is_some() || max_exc.is_some();
        if has_bounds {
            let lower_is_present = min_inc.is_some() || min_exc.is_some();
            // Integer-family bases are discrete: their value sets are counted
            // in whole numbers, so the interval itself decides emptiness and
            // the witness is a plain integer (never `1.5` for `xsd:integer`).
            let discrete = base_dt
                .as_ref()
                .is_some_and(|dt| Self::integer_bounds(dt).is_some());
            if discrete {
                let lower_int = {
                    let a = min_inc
                        .as_ref()
                        .and_then(crate::ontology::datatypes::Numeric::ceil_i128);
                    let b = min_exc
                        .as_ref()
                        .and_then(|b| b.floor_i128().and_then(|f| f.checked_add(1)));
                    match (a, b) {
                        (Some(x), Some(y)) => Some(x.max(y)),
                        (x, None) => x,
                        (None, y) => y,
                    }
                };
                let upper_int = {
                    let a = max_inc
                        .as_ref()
                        .and_then(crate::ontology::datatypes::Numeric::floor_i128);
                    let b = max_exc
                        .as_ref()
                        .and_then(|b| b.ceil_i128().and_then(|c| c.checked_sub(1)));
                    match (a, b) {
                        (Some(x), Some(y)) => Some(x.min(y)),
                        (x, None) => x,
                        (None, y) => y,
                    }
                };
                if let (Some(lo), Some(hi)) = (lower_int, upper_int)
                    && lo > hi
                {
                    return RangeValue::Empty;
                }
                if let Some(lo) = lower_int {
                    let offset = i128::try_from(seed).unwrap_or(0);
                    for extra in 0..4 {
                        let value = lo.saturating_add(offset).saturating_add(extra);
                        let candidate = Literal::with_datatype(value.to_string(), datatype.clone());
                        if self.minted_witness_satisfies(&candidate, restrictions, datatype) {
                            return RangeValue::Value(candidate);
                        }
                    }
                    // The lower end of the interval holds no admissible value:
                    // try the *upper* end before giving up.  Digit facets bind
                    // the large end of a negative-to-positive interval
                    // (`[-1000, 5]` with `totalDigits 3` has nothing near
                    // `-1000`, but `5` fits), and so does a bounded base
                    // (`[-5, 3]` over `xsd:unsignedByte` fails below `0`).
                    // Every candidate is re-verified against the bounds, the
                    // facets and the base datatype, so this only ever *adds*
                    // a proven value.
                    if let Some(hi) = upper_int {
                        for extra in 0..4 {
                            let value = hi.saturating_sub(offset).saturating_sub(extra);
                            if value < lo {
                                break;
                            }
                            let candidate =
                                Literal::with_datatype(value.to_string(), datatype.clone());
                            if self.minted_witness_satisfies(&candidate, restrictions, datatype) {
                                return RangeValue::Value(candidate);
                            }
                        }
                    }
                    // Four consecutive integers at each end all fail: with no
                    // *other* facet constraining the range the interval is
                    // empty (e.g. `[1000, …]` over `xsd:unsignedByte`).
                    // Digit facets are *not* proof of emptiness here — the
                    // interval may still hold an admissible value in its
                    // middle (`totalDigits` was already decided exactly by
                    // `digit_facets_preclude_values` above).
                    return if pattern.is_none()
                        && length.is_none()
                        && min_len.is_none()
                        && max_len.is_none()
                        && fraction_digits.is_none()
                        && total_digits.is_none()
                    {
                        RangeValue::Empty
                    } else {
                        RangeValue::Witness
                    };
                }
            } else if lower_is_present
                && matches!(base_dt, Some(OWL2Datatype::Float | OWL2Datatype::Double))
            {
                // IEEE-754 value spaces (`xsd:float`/`xsd:double`) are
                // *discrete*: the smallest representable value satisfying the
                // lower bound decides emptiness against the upper bound
                // exactly — e.g. `(0.0, 1.401298464324817e-45)` over
                // `xsd:float` holds no value at all (the bound is the least
                // positive subnormal) and must report an empty range.
                // Bounds that are not natively in the base's IEEE type fall
                // back to the dense path below (no emptiness claim).
                let f32_base = base_dt == Some(OWL2Datatype::Float);
                let native = |n: Option<&Numeric>| -> Option<Numeric> {
                    match (n?, f32_base) {
                        (Numeric::Float(v), true) => Some(Numeric::Float(*v)),
                        (Numeric::Double(v), false) => Some(Numeric::Double(*v)),
                        _ => None,
                    }
                };
                let native_min_inc = native(min_inc.as_ref());
                let native_min_exc = native(min_exc.as_ref());
                // Smallest representable value satisfying both lower bounds
                // (`minExclusive` advances to the next representable value).
                let mut lo: Numeric = if let (Some(a), Some(b)) = (native_min_inc, native_min_exc) {
                    let b_next = Self::ieee_next_up(b, f32_base);
                    if Self::ieee_cmp(&a, &b_next, f32_base) == Ordering::Greater {
                        a
                    } else {
                        b_next
                    }
                } else if let Some(a) = native_min_inc {
                    a
                } else if let Some(b) = native_min_exc {
                    Self::ieee_next_up(b, f32_base)
                } else {
                    // Non-native lower bounds: dense fallback (no emptiness
                    // claim — an unrepresentable bound proves nothing).
                    let lo = min_inc.as_ref().or(min_exc.as_ref()).expect("present");
                    for extra in 0..4 {
                        let candidate = Literal::with_datatype(
                            lo.advanced(extra).to_lexical(),
                            datatype.clone(),
                        );
                        if self.minted_witness_satisfies(&candidate, restrictions, datatype) {
                            return RangeValue::Value(candidate);
                        }
                    }
                    return RangeValue::Witness;
                };
                let within_upper = |v: &Numeric| -> bool {
                    if let Some(h) = native(max_inc.as_ref())
                        && Self::ieee_cmp(v, &h, f32_base) == Ordering::Greater
                    {
                        return false;
                    }
                    if let Some(h) = native(max_exc.as_ref())
                        && Self::ieee_cmp(v, &h, f32_base) != Ordering::Less
                    {
                        return false;
                    }
                    true
                };
                if !within_upper(&lo) {
                    // `lo` is the *smallest* admissible value and it already
                    // lies above the upper bound → no value fits: the range
                    // is empty (unless an unrelated facet also constrains it,
                    // in which case only a syntactic witness is safe).
                    return if pattern.is_none()
                        && length.is_none()
                        && min_len.is_none()
                        && max_len.is_none()
                    {
                        RangeValue::Empty
                    } else {
                        RangeValue::Witness
                    };
                }
                // Distinct seeds step through the (finite) value space; once
                // the upper bound is passed this seed cannot mint again.
                for _ in 0..seed.min(4096) {
                    lo = Self::ieee_next_up(lo, f32_base);
                }
                if !within_upper(&lo) {
                    return RangeValue::Witness;
                }
                for extra in 0..4 {
                    let mut candidate = lo;
                    for _ in 0..extra {
                        candidate = Self::ieee_next_up(candidate, f32_base);
                    }
                    if !within_upper(&candidate) {
                        break;
                    }
                    let lit = Literal::with_datatype(candidate.to_lexical(), datatype.clone());
                    if self.minted_witness_satisfies(&lit, restrictions, datatype) {
                        return RangeValue::Value(lit);
                    }
                }
                return RangeValue::Witness;
            } else if lower_is_present {
                // Dense bases (decimal, rational, float, double): there is no
                // "next" value, so candidates are minted from the lower bound
                // and *verified* — an overshoot is a witness, never a clash.
                let lo = min_inc.as_ref().or(min_exc.as_ref()).expect("present");
                // A `fractionDigits` grid decides the interval exactly, so
                // mint from it first: the generic candidates below step in
                // the *bound's* scale and would all miss an integral grid
                // (`(0.1, 5.5)` + `fractionDigits 0` needs an integer, not
                // `0.2`).  Every candidate is still verified against the
                // bounds, the facets and the base datatype.
                if let Some(f) = fraction_digits
                    && let Some((k_min, k_max)) =
                        Self::fraction_grid_index_range(f, &min_inc, &min_exc, &max_inc, &max_exc)
                {
                    let offset = i128::try_from(seed).unwrap_or(0);
                    for extra in 0..8i128 {
                        let k = k_min.saturating_add(offset).saturating_add(extra);
                        if k > k_max {
                            break;
                        }
                        let candidate = Literal::with_datatype(
                            Self::grid_value_lexical(k, f),
                            datatype.clone(),
                        );
                        if self.minted_witness_satisfies(&candidate, restrictions, datatype) {
                            return RangeValue::Value(candidate);
                        }
                    }
                }
                for extra in 0..4 {
                    let candidate =
                        Literal::with_datatype(lo.advanced(extra).to_lexical(), datatype.clone());
                    if self.minted_witness_satisfies(&candidate, restrictions, datatype) {
                        return RangeValue::Value(candidate);
                    }
                }
                return RangeValue::Witness;
            }
        }

        // ── Pattern / length bases ───────────────────────────────────────────────
        if let Some(p) = pattern
            && let Some(s) = Self::generate_string_from_pattern(p)
        {
            let candidate = Literal::with_datatype(s, datatype.clone());
            if let Some(len) = length
                && candidate.value.chars().count() != len
            {
                return RangeValue::Empty;
            }
            if let Some(ml) = min_len
                && candidate.value.chars().count() < ml
            {
                return RangeValue::Empty;
            }
            if let Some(mx) = max_len
                && candidate.value.chars().count() > mx
            {
                return RangeValue::Empty;
            }
            if self.minted_witness_satisfies(&candidate, restrictions, datatype) {
                return RangeValue::Value(candidate);
            }
            return RangeValue::Witness;
        }
        if let Some(len) = length {
            let candidate = Literal::with_datatype("a".repeat(len), datatype.clone());
            if self.minted_witness_satisfies(&candidate, restrictions, datatype) {
                return RangeValue::Value(candidate);
            }
            return RangeValue::Witness;
        }
        if let Some(ml) = min_len {
            let len = ml.max(max_len.unwrap_or(ml));
            let candidate = Literal::with_datatype("a".repeat(len), datatype.clone());
            if self.minted_witness_satisfies(&candidate, restrictions, datatype) {
                return RangeValue::Value(candidate);
            }
            return RangeValue::Witness;
        }

        RangeValue::Witness
    }

    /// Whether a minted candidate really lies in the facet-restricted range:
    /// every facet must hold **and** the candidate must belong to the base
    /// datatype's value space (an unverifiable candidate is never returned as
    /// a concrete value — callers fall back to a syntactic witness).
    fn minted_witness_satisfies(
        &self,
        candidate: &Literal,
        restrictions: &[FacetRestriction],
        datatype: &IRI,
    ) -> bool {
        let base_ok = self
            .literal_satisfies_data_range(candidate, &DataRange::Datatype(datatype.clone()))
            .unwrap_or(false);
        base_ok
            && restrictions
                .iter()
                .all(|r| Self::evaluate_facet_restriction(candidate, r).unwrap_or(false))
    }

    /// Whether the digit facets leave **no** admissible value in the interval
    /// the ordering facets describe (the decimal half of F25: the float
    /// analogue already reported `RangeValue::Empty`).
    ///
    /// Only *exact* numeric bases are decided — `xsd:decimal`,
    /// `owl:rational`, `owl:real` and the `xsd:integer` family — because
    /// their spellings are finite decimal expansions:
    ///
    /// * `fractionDigits ≤ f` holds for a value iff some spelling of it has
    ///   at most `f` fraction digits, i.e. iff the value is a multiple of
    ///   `10^-f`.  Inside an interval those form an integer grid, so
    ///   `k_min > k_max` proves emptiness exactly.
    /// * `totalDigits ≤ t` holds iff the value's minimal spelling carries at
    ///   most `t` digits, which bounds it to `|v| < 10^t` — and, when
    ///   positive, to `v ≥ 10^-(t-1)`.
    ///
    /// Every comparison runs on exact `i128` ratios; an overflow, an
    /// IEEE-family bound or a non-numeric base abstains (`false`), so a range
    /// the implementation cannot decide keeps the sound `Witness` fallback.
    /// `Witness` is never widened to `Empty` here — only a *provably* empty
    /// interval may become `Empty`.
    #[must_use]
    fn digit_facets_preclude_values(
        base_dt: Option<&OWL2Datatype>,
        min_inc: &Option<Numeric>,
        max_inc: &Option<Numeric>,
        min_exc: &Option<Numeric>,
        max_exc: &Option<Numeric>,
        fraction_digits: Option<u32>,
        total_digits: Option<u32>,
    ) -> bool {
        // Digit facets reason over *exact* value spaces only: `xsd:float` /
        // `xsd:double` spellings use exponent notation (their facet reading
        // is not this grid), and a string base is no proof either — a
        // string can hold zero digits, so `totalDigits 0` empties nothing.
        let exact_base = base_dt.is_some_and(|dt| {
            Self::integer_bounds(dt).is_some()
                || matches!(
                    dt,
                    OWL2Datatype::Decimal | OWL2Datatype::Rational | OWL2Datatype::Real
                )
        });
        if !exact_base {
            return false;
        }

        // `totalDigits 0`: every exact numeric spelling carries at least one
        // digit, so no value satisfies it — with or without bounds.
        if total_digits == Some(0) {
            return true;
        }

        // `fractionDigits f`: admissible values are the multiples of
        // `10^-f`; both ends of the interval are needed to bound the grid.
        if let Some(f) = fraction_digits
            && let Some((k_min, k_max)) =
                Self::fraction_grid_index_range(f, min_inc, min_exc, max_inc, max_exc)
            && k_min > k_max
        {
            return true;
        }

        let Some(t) = total_digits.filter(|t| *t > 0) else {
            return false;
        };
        // `10^t` must fit the exact model; `t > 38` cannot, so it abstains.
        let Some(ten_pow_t) = 10i128.checked_pow(t) else {
            return false;
        };
        let above = Numeric::Int(ten_pow_t);
        let below = Numeric::Int(-ten_pow_t);
        let at_least = |b: &Numeric, limit: &Numeric| {
            matches!(b.cmp(limit), Some(Ordering::Greater | Ordering::Equal))
        };
        let at_most = |b: &Numeric, limit: &Numeric| {
            matches!(b.cmp(limit), Some(Ordering::Less | Ordering::Equal))
        };

        // Every admissible value is `< 10^t` and `> -10^t`: a lower bound at
        // or above `10^t`, or an upper bound at or below `-10^t`, leaves
        // none — the bound alone decides, the other end may be unbounded.
        if min_inc.as_ref().is_some_and(|b| at_least(b, &above))
            || min_exc.as_ref().is_some_and(|b| at_least(b, &above))
            || max_inc.as_ref().is_some_and(|b| at_most(b, &below))
            || max_exc.as_ref().is_some_and(|b| at_most(b, &below))
        {
            return true;
        }

        // A positive interval lying below the smallest positive admissible
        // value `10^-(t-1)` (`t = 0` already returned above).
        let floor_positive = Numeric::Dec {
            coeff: 1,
            scale: t - 1,
        };
        let lower_forces_positive = (min_inc.is_some() || min_exc.is_some())
            && min_inc
                .as_ref()
                .is_none_or(|b| matches!(b.cmp(&Numeric::Int(0)), Some(Ordering::Greater)))
            && min_exc
                .as_ref()
                .is_none_or(|b| !matches!(b.cmp(&Numeric::Int(0)), Some(Ordering::Less)));
        if !lower_forces_positive {
            return false;
        }
        // Effective upper bound = the stricter of `maxInclusive`/`maxExclusive`;
        // unbounded above proves nothing (large values stay admissible).
        let effective_upper: Option<(Numeric, bool)> = match (max_inc, max_exc) {
            (None, None) => None,
            (Some(a), None) => Some((*a, false)),
            (None, Some(b)) => Some((*b, true)),
            (Some(a), Some(b)) => match b.cmp(a) {
                Some(Ordering::Less) => Some((*b, true)),
                Some(Ordering::Greater) => Some((*a, false)),
                _ => Some((*a, true)), // equal: the exclusive bound is stricter
            },
        };
        effective_upper.is_some_and(|(ub, exclusive)| match ub.cmp(&floor_positive) {
            Some(Ordering::Less) => true,
            Some(Ordering::Equal) => exclusive,
            // Greater or indeterminate: no emptiness claim.
            _ => false,
        })
    }

    /// The `[k_min, k_max]` grid-index range of the multiples of `10^-f` that
    /// satisfy every ordering bound (`value = k × 10^-f`), or `None` when
    /// either end of the interval is absent (an unbounded interval holds
    /// infinitely many grid points) or an exact conversion overflows.
    fn fraction_grid_index_range(
        f: u32,
        min_inc: &Option<Numeric>,
        min_exc: &Option<Numeric>,
        max_inc: &Option<Numeric>,
        max_exc: &Option<Numeric>,
    ) -> Option<(i128, i128)> {
        let step = 10i128.checked_pow(f)?;
        let mut k_min: Option<i128> = None;
        let mut k_max: Option<i128> = None;
        // Lower bounds: `k ≥ x` (inclusive) / `k > x` (exclusive).
        for (bound, exclusive) in [(min_inc, false), (min_exc, true)] {
            let Some(b) = bound else { continue };
            let (num, den) = Self::exact_ratio(b)?;
            let scaled = num.checked_mul(step)?;
            let k = if exclusive {
                Self::floor_div(scaled, den).checked_add(1)?
            } else {
                Self::ceil_div(scaled, den)?
            };
            k_min = Some(match k_min {
                Some(cur) => cur.max(k),
                None => k,
            });
        }
        // Upper bounds: `k ≤ x` (inclusive) / `k < x` (exclusive).
        for (bound, exclusive) in [(max_inc, false), (max_exc, true)] {
            let Some(b) = bound else { continue };
            let (num, den) = Self::exact_ratio(b)?;
            let scaled = num.checked_mul(step)?;
            let k = if exclusive {
                Self::ceil_div(scaled, den)?.checked_sub(1)?
            } else {
                Self::floor_div(scaled, den)
            };
            k_max = Some(match k_max {
                Some(cur) => cur.min(k),
                None => k,
            });
        }
        Some((k_min?, k_max?))
    }

    /// The value as an exact ratio `(numerator, denominator)` with
    /// `denominator > 0`, or `None` for the IEEE families or a
    /// non-positive denominator.
    fn exact_ratio(value: &Numeric) -> Option<(i128, i128)> {
        match *value {
            Numeric::Int(v) => Some((v, 1)),
            Numeric::Dec { coeff, scale } => {
                let den = 10u128
                    .checked_pow(scale)
                    .and_then(|d| i128::try_from(d).ok())?;
                Some((coeff, den))
            }
            Numeric::Rat { num, den } if den > 0 => Some((num, den)),
            _ => None,
        }
    }

    /// `ceil(a / b)` for `b > 0`, `None` on overflow.
    fn ceil_div(a: i128, b: i128) -> Option<i128> {
        debug_assert!(b > 0);
        let q = a.div_euclid(b);
        if a.rem_euclid(b) == 0 {
            Some(q)
        } else {
            q.checked_add(1)
        }
    }

    /// `floor(a / b)` for `b > 0` (`div_euclid` already floors).
    fn floor_div(a: i128, b: i128) -> i128 {
        debug_assert!(b > 0);
        a.div_euclid(b)
    }

    /// The `xsd:decimal`-style spelling of the grid value `k × 10^-f`
    /// (`k = 15`, `f = 2` → `"0.15"`; `k = -15`, `f = 0` → `"-15"`).
    fn grid_value_lexical(k: i128, fraction_digits: u32) -> String {
        if fraction_digits == 0 {
            return k.to_string();
        }
        let scale = fraction_digits as usize;
        let digits = k.unsigned_abs().to_string();
        let padded = format!("{digits:0>width$}", width = scale + 1);
        let split = padded.len() - scale;
        let body = format!("{}.{}", &padded[..split], &padded[split..]);
        if k < 0 { format!("-{body}") } else { body }
    }

    /// The next representable IEEE-754 value above `v` in the base's
    /// precision, saturating at infinity (`xsd:float` steps in `f32`
    /// precision, `xsd:double` in `f64`).
    fn ieee_next_up(v: Numeric, f32_base: bool) -> Numeric {
        if f32_base {
            let f = match v {
                Numeric::Float(x) => x,
                Numeric::Double(x) => x as f32,
                other => return other,
            };
            Numeric::Float(f.next_up())
        } else {
            let f = match v {
                Numeric::Double(x) => x,
                Numeric::Float(x) => f64::from(x),
                other => return other,
            };
            Numeric::Double(f.next_up())
        }
    }

    /// Compare two IEEE-family numerics in the base's precision with a total
    /// order (`NaN` last, `-0.0` before `+0.0`).
    fn ieee_cmp(a: &Numeric, b: &Numeric, f32_base: bool) -> Ordering {
        if f32_base {
            let x = match a {
                Numeric::Float(v) => *v,
                Numeric::Double(v) => *v as f32,
                _ => return Ordering::Equal,
            };
            let y = match b {
                Numeric::Float(v) => *v,
                Numeric::Double(v) => *v as f32,
                _ => return Ordering::Equal,
            };
            x.total_cmp(&y)
        } else {
            let x = match a {
                Numeric::Double(v) => *v,
                Numeric::Float(v) => f64::from(*v),
                _ => return Ordering::Equal,
            };
            let y = match b {
                Numeric::Double(v) => *v,
                Numeric::Float(v) => f64::from(*v),
                _ => return Ordering::Equal,
            };
            x.total_cmp(&y)
        }
    }

    /// Value equality inside one numeric family.
    ///
    /// IEEE values compare by **bit pattern**: `+0.0` and `-0.0` are distinct
    /// values (W3C OWL 2 `Plus-and-Minus-Zero-are-Distinct`; `HermiT` agrees)
    /// and `NaN` equals nothing. Exact values compare mathematically.
    fn numeric_values_equal(x: &Numeric, y: &Numeric) -> bool {
        if x.family() != y.family() {
            return false;
        }
        match (x, y) {
            (Numeric::Float(a), Numeric::Float(b)) => !a.is_nan() && a.to_bits() == b.to_bits(),
            (Numeric::Double(a), Numeric::Double(b)) => !a.is_nan() && a.to_bits() == b.to_bits(),
            _ => x.cmp(y) == Some(Ordering::Equal),
        }
    }

    /// Whether `iri` names one of the 11 OWL 2 constraining facets understood
    /// by [`Self::evaluate_facet_restriction`].
    fn is_known_facet(iri: &str) -> bool {
        matches!(
            iri,
            "http://www.w3.org/2001/XMLSchema#minInclusive"
                | "http://www.w3.org/2001/XMLSchema#maxInclusive"
                | "http://www.w3.org/2001/XMLSchema#minExclusive"
                | "http://www.w3.org/2001/XMLSchema#maxExclusive"
                | "http://www.w3.org/2001/XMLSchema#length"
                | "http://www.w3.org/2001/XMLSchema#minLength"
                | "http://www.w3.org/2001/XMLSchema#maxLength"
                | "http://www.w3.org/2001/XMLSchema#pattern"
                | "http://www.w3.org/2001/XMLSchema#totalDigits"
                | "http://www.w3.org/2001/XMLSchema#fractionDigits"
        ) || iri == RDF_LANG_RANGE
    }

    /// Policy-aware facet evaluation used by
    /// [`Self::literal_satisfies_data_range`].
    ///
    /// Unknown facets keep the strict error by default; in ignore mode they
    /// warn once and return the internal abstain signal so no caller can read
    /// an unknown facet as either "satisfied" or "violated".
    pub fn evaluate_facet_restriction_with_policy(
        &self,
        literal: &Literal,
        restriction: &FacetRestriction,
    ) -> Result<bool> {
        let facet = restriction.facet.as_str();
        if !Self::is_known_facet(facet) {
            return Err(self.unsupported_error(
                format!("Unsupported constraining facet in data range: {facet}"),
                facet,
            ));
        }
        Self::evaluate_facet_restriction(literal, restriction)
    }

    /// Evaluate a single facet restriction against a literal (strict).
    ///
    /// Covers every OWL 2 constraining facet: `length`, `minLength`, `maxLength`,
    /// `pattern`, `minInclusive`, `maxInclusive`, `minExclusive`, `maxExclusive`,
    /// `totalDigits`, `fractionDigits`, and `rdf:langRange`.
    ///
    /// Returns `Err` for a facet the implementation does not know (including
    /// `enumeration`/`whiteSpace`, which OWL 2 §4.11 does not admit in a
    /// `DatatypeRestriction`): OWL 2 conformance §2.2.1 requires an error, not
    /// silent satisfaction.
    pub fn evaluate_facet_restriction(
        literal: &Literal,
        restriction: &FacetRestriction,
    ) -> Result<bool> {
        let facet_iri = restriction.facet.as_str();
        let facet_value = &restriction.value.value;
        match facet_iri {
            "http://www.w3.org/2001/XMLSchema#minInclusive" => {
                Self::check_ordering_facet(literal, restriction, |ord| ord != Ordering::Less)
            }
            "http://www.w3.org/2001/XMLSchema#maxInclusive" => {
                Self::check_ordering_facet(literal, restriction, |ord| ord != Ordering::Greater)
            }
            "http://www.w3.org/2001/XMLSchema#minExclusive" => {
                Self::check_ordering_facet(literal, restriction, |ord| ord == Ordering::Greater)
            }
            "http://www.w3.org/2001/XMLSchema#maxExclusive" => {
                Self::check_ordering_facet(literal, restriction, |ord| ord == Ordering::Less)
            }
            "http://www.w3.org/2001/XMLSchema#length" => {
                let len: usize = facet_value.parse().unwrap_or(usize::MAX);
                Ok(literal.value.chars().count() == len)
            }
            "http://www.w3.org/2001/XMLSchema#minLength" => {
                let min: usize = facet_value.parse().unwrap_or(0);
                Ok(literal.value.chars().count() >= min)
            }
            "http://www.w3.org/2001/XMLSchema#maxLength" => {
                let max: usize = facet_value.parse().unwrap_or(usize::MAX);
                Ok(literal.value.chars().count() <= max)
            }
            "http://www.w3.org/2001/XMLSchema#pattern" => {
                let re = regex::Regex::new(facet_value).map_err(|e| {
                    Error::invalid_input(format!("Invalid pattern facet '{facet_value}': {e}"))
                })?;
                Ok(re.is_match(&literal.value))
            }
            "http://www.w3.org/2001/XMLSchema#totalDigits" => {
                let max: usize = facet_value.parse().unwrap_or(usize::MAX);
                let digit_count = literal.value.chars().filter(char::is_ascii_digit).count();
                Ok(digit_count <= max)
            }
            "http://www.w3.org/2001/XMLSchema#fractionDigits" => {
                let max: usize = facet_value.parse().unwrap_or(usize::MAX);
                let fraction_digits = match literal.value.split_once('.') {
                    Some((_, frac)) => frac.chars().filter(char::is_ascii_digit).count(),
                    None => 0,
                };
                Ok(fraction_digits <= max)
            }
            RDF_LANG_RANGE => {
                let range = facet_value.trim();
                Ok(match &literal.language {
                    None => false,
                    Some(lang) => Self::language_matches_range(lang, range),
                })
            }
            _ => {
                // Unknown / inadmissible facet (`enumeration`, `whiteSpace`,
                // anything outside the OWL 2 facet set): an error, never
                // universal satisfaction.
                Err(Error::invalid_input(format!(
                    "Unsupported constraining facet in data range: {facet_iri}"
                )))
            }
        }
    }

    /// Compare a literal against a facet value using the datatype's ordering.
    ///
    /// `None` from [`Self::value_ordering`] means the comparison is
    /// *indeterminate*: XSD leaves `dateTime`/`time` values with and without a
    /// timezone incomparable, `NaN` orders against nothing, and an exact
    /// comparison may overflow the 128-bit model. An indeterminate bound check
    /// fails (`Ok(false)`) — a facet must never be *satisfied* by a value it
    /// cannot be compared against.
    fn check_ordering_facet(
        literal: &Literal,
        restriction: &FacetRestriction,
        comparator: impl Fn(Ordering) -> bool,
    ) -> Result<bool> {
        match Self::value_ordering(literal, &restriction.value) {
            Some(ord) => Ok(comparator(ord)),
            None => Ok(false),
        }
    }

    /// Classify a literal's value space for ordering.
    fn cmp_side(literal: &Literal) -> CmpSide {
        if let Some(datatype) = &literal.datatype
            && let Some(dt) = OWL2Datatype::from_iri(&IRI::new(datatype.as_str()))
        {
            return if dt.is_numeric() {
                CmpSide::Numeric(Some(dt))
            } else if let Some(kind) = TemporalKind::of_datatype(&dt) {
                CmpSide::Temporal(kind)
            } else if matches!(
                dt.category(),
                DatatypeCategory::String | DatatypeCategory::RdfSpecial
            ) {
                CmpSide::Str
            } else {
                CmpSide::Incomparable
            };
        }
        // No declared datatype (or an unknown/user-defined datatype IRI — its
        // value space is the defining range's business, decided by
        // `literal_satisfies_data_range`, which *errors* on genuinely unknown
        // IRIs): infer from the lexical form, exactly like an untyped literal.
        if Numeric::parse_inferred(&literal.value).is_some() {
            CmpSide::Numeric(None)
        } else if let Some(kind) = TemporalKind::infer(&literal.value) {
            CmpSide::Temporal(kind)
        } else {
            CmpSide::Str
        }
    }

    /// Order two literals in their shared value space, if comparable.
    ///
    /// * numerics compare **exactly** across the integer/decimal/rational
    ///   family and mathematically against `xsd:float`/`xsd:double` (never
    ///   through an `f64` rounding of an exact value);
    /// * date/time values compare per XSD (UTC-normalised instants for
    ///   `dateTime`, day numbers for `date`, seconds-of-day for `time`, …);
    /// * string-family values (including untyped plain literals and
    ///   language-tagged strings) compare by codepoint;
    /// * `None` = indeterminate (different value spaces, `NaN`, mixed
    ///   timezone presence, exact overflow) — the caller must not treat it as
    ///   satisfaction.
    fn value_ordering(a: &Literal, b: &Literal) -> Option<Ordering> {
        match (Self::cmp_side(a), Self::cmp_side(b)) {
            (CmpSide::Numeric(da), CmpSide::Numeric(db)) => {
                let x = Numeric::parse_for(&a.value, da.as_ref())?;
                let y = Numeric::parse_for(&b.value, db.as_ref())?;
                x.cmp(&y)
            }
            (CmpSide::Temporal(ka), CmpSide::Temporal(kb)) => {
                if ka != kb {
                    return None; // different temporal datatypes are disjoint
                }
                let x = Temporal::parse(&a.value, ka)?;
                let y = Temporal::parse(&b.value, kb)?;
                x.cmp(&y)
            }
            (CmpSide::Str, CmpSide::Str) => Some(a.value.cmp(&b.value)),
            _ => None,
        }
    }

    /// RFC 4647 basic language-range matching (e.g. range `en` matches `en`, `en-US`).
    fn language_matches_range(language: &str, range: &str) -> bool {
        if range.is_empty() || range == "*" {
            return true;
        }
        if language.eq_ignore_ascii_case(range) {
            return true;
        }
        language
            .to_ascii_lowercase()
            .starts_with(&format!("{}-", range.to_ascii_lowercase()))
    }

    /// Datatype value equality: two literals denote the same value iff their
    /// lexical forms map to the same value-space element under their datatypes.
    ///
    /// * language-tagged literals (`rdf:langString`) compare by lexical form
    ///   plus language tag, the tag being case-insensitive (BCP 47 tags are);
    /// * numerics compare **exactly**: `"1.0"^^xsd:decimal` equals
    ///   `"1"^^xsd:integer`, `9007199254740993` never rounds to
    ///   `9007199254740992`, and values from *disjoint* numeric primitives
    ///   (`xsd:decimal` vs `xsd:double`, `xsd:float` vs `xsd:double`) are
    ///   unequal even when they spell the same number;
    /// * booleans compare through the normalised value space (`true`/`1`,
    ///   `false`/`0`);
    /// * date/time literals compare through the XSD value space —
    ///   timezone-aware instants for `dateTime`/`dateTimeStamp`/`time`,
    ///   calendar day numbers for `date`/`g*`, months-then-seconds for
    ///   `duration`;
    /// * strings compare by lexical form.
    ///
    /// A literal with a datatype and one without (`(Some, None)`) are never
    /// equal — the untagged literal is a plain `xsd:string` value. An exact
    /// comparison that overflows the 128-bit model falls back to lexical
    /// comparison (same datatype) or to inequality (distinct datatypes); it
    /// never degrades to an `f64` rounding.
    #[must_use]
    pub fn literal_values_equal(a: &Literal, b: &Literal) -> bool {
        if a.language.is_some() || b.language.is_some() {
            return match (&a.language, &b.language) {
                (Some(x), Some(y)) => a.value == b.value && x.eq_ignore_ascii_case(y),
                _ => false,
            };
        }
        match (&a.datatype, &b.datatype) {
            (Some(da), Some(db)) => {
                if da == db {
                    // Same datatype: compare in the datatype's value space.
                    let Some(dt) = OWL2Datatype::from_iri(&IRI::new(da.as_str())) else {
                        // Non-built-in datatype: lexical is all we can do.
                        return a.value == b.value;
                    };
                    return match dt.category() {
                        DatatypeCategory::Numeric => {
                            match (
                                Numeric::parse_for(&a.value, Some(&dt)),
                                Numeric::parse_for(&b.value, Some(&dt)),
                            ) {
                                (Some(x), Some(y)) => Self::numeric_values_equal(&x, &y),
                                // Overflow or an ill-formed numeric spelling:
                                // compare lexically rather than diverge.
                                _ => a.value == b.value,
                            }
                        }
                        DatatypeCategory::Boolean => {
                            fn normalised(v: &str) -> Option<bool> {
                                match v {
                                    "true" | "1" => Some(true),
                                    "false" | "0" => Some(false),
                                    _ => None,
                                }
                            }
                            match (normalised(&a.value), normalised(&b.value)) {
                                (Some(x), Some(y)) => x == y,
                                // Ill-formed boolean (fallback): lexical.
                                _ => a.value == b.value,
                            }
                        }
                        DatatypeCategory::Time => match TemporalKind::of_datatype(&dt) {
                            Some(kind) => match (
                                Temporal::parse(&a.value, kind),
                                Temporal::parse(&b.value, kind),
                            ) {
                                (Some(x), Some(y)) => x.cmp(&y) == Some(Ordering::Equal),
                                // Ill-formed temporal spelling: lexical.
                                _ => a.value == b.value,
                            },
                            None => a.value == b.value,
                        },
                        // `rdf:XMLLiteral` compares through a canonical XML
                        // form (attribute order and whitespace placement are
                        // not part of the value), falling back to lexical
                        // comparison when a fragment is not well-formed XML.
                        DatatypeCategory::RdfSpecial
                            if matches!(
                                dt,
                                OWL2Datatype::XMLLiteral | OWL2Datatype::RdfXMLLiteral
                            ) =>
                        {
                            Self::xml_literals_equal(&a.value, &b.value)
                        }
                        // Strings and everything else: lexical comparison.
                        _ => a.value == b.value,
                    };
                }
                let ia = IRI::new(da.as_str());
                let ib = IRI::new(db.as_str());
                if !Self::datatypes_compatible(&ia, &ib) {
                    // Disjoint value spaces (`xsd:decimal` vs `xsd:double`,
                    // `xsd:integer` vs `xsd:string`, …): never the same value.
                    return false;
                }
                // Distinct but compatible datatypes: compare through the value
                // space they share.
                let ta = OWL2Datatype::from_iri(&ia);
                let tb = OWL2Datatype::from_iri(&ib);
                let numeric = (
                    ta.as_ref()
                        .and_then(|dt| Numeric::parse_for(&a.value, Some(dt))),
                    tb.as_ref()
                        .and_then(|dt| Numeric::parse_for(&b.value, Some(dt))),
                );
                if let (Some(x), Some(y)) = numeric {
                    // Compatible numeric datatypes across *different*
                    // primitives hold disjoint value spaces (`owl:real` with
                    // an exact lexical form never equals `xsd:double`).
                    return Self::numeric_values_equal(&x, &y);
                }
                // Temporal datatypes sharing one value space (dateTimeStamp ⊑
                // dateTime; the duration subtypes ⊑ duration).
                if let (Some(ka), Some(kb)) = (
                    ta.as_ref().and_then(TemporalKind::of_datatype),
                    tb.as_ref().and_then(TemporalKind::of_datatype),
                ) {
                    return ka == kb
                        && matches!(
                            (Temporal::parse(&a.value, ka), Temporal::parse(&b.value, kb)),
                            (Some(x), Some(y)) if x.cmp(&y) == Some(Ordering::Equal)
                        );
                }
                // Distinct, compatible, non-numeric datatypes (string
                // subtypes): the value spaces are shared but the literals are
                // only equal when both spell the same string — keep the
                // conservative inequality of the pre-B4a behaviour.
                false
            }
            (None, None) => a.value == b.value,
            _ => false,
        }
    }

    /// Mint a canonical literal for a built-in OWL 2 datatype.
    ///
    /// `seed` varies the value so repeated calls produce distinct values for
    /// distinct-successor generation.
    fn canonical_literal(dt: &OWL2Datatype, seed: usize) -> Literal {
        let iri = dt.iri();
        match dt {
            OWL2Datatype::Boolean => {
                let v = if seed.is_multiple_of(2) {
                    "false"
                } else {
                    "true"
                };
                Literal::with_datatype(v.to_string(), iri)
            }
            OWL2Datatype::PositiveInteger => Literal::with_datatype((seed + 1).to_string(), iri),
            OWL2Datatype::NegativeInteger => Literal::with_datatype(
                (i64::try_from(seed).unwrap_or(i64::MAX).saturating_neg() - 1).to_string(),
                iri,
            ),
            OWL2Datatype::NonPositiveInteger => Literal::with_datatype(
                i64::try_from(seed)
                    .unwrap_or(i64::MAX)
                    .saturating_neg()
                    .to_string(),
                iri,
            ),
            OWL2Datatype::NonNegativeInteger
            | OWL2Datatype::UnsignedLong
            | OWL2Datatype::UnsignedInt
            | OWL2Datatype::UnsignedShort
            | OWL2Datatype::UnsignedByte
            | OWL2Datatype::Integer
            | OWL2Datatype::Long
            | OWL2Datatype::Int
            | OWL2Datatype::Short
            | OWL2Datatype::Byte
            | OWL2Datatype::Decimal
            | OWL2Datatype::Float
            | OWL2Datatype::Double
            | OWL2Datatype::Real
            | OWL2Datatype::Rational => Literal::with_datatype(seed.to_string(), iri),
            OWL2Datatype::Language => {
                const LANGS: [&str; 8] = ["en", "fr", "de", "es", "it", "pt", "ru", "zh"];
                Literal::with_datatype(LANGS[seed % LANGS.len()].to_string(), iri)
            }
            OWL2Datatype::String
            | OWL2Datatype::NormalizedString
            | OWL2Datatype::Token
            | OWL2Datatype::Name
            | OWL2Datatype::NCName
            | OWL2Datatype::NMTOKEN
            | OWL2Datatype::NMTOKENS
            | OWL2Datatype::PlainLiteral
            | OWL2Datatype::RdfPlainLiteral
            | OWL2Datatype::Literal
            | OWL2Datatype::RdfText => Literal::with_datatype(format!("v{seed}"), iri),
            // rdf:langString values are *language-tagged* strings: minting a
            // typed-but-untagged literal would not even be a member of its own
            // range (`literal_satisfies_data_range` requires the tag).
            OWL2Datatype::LangString => {
                Literal::with_language(format!("v{seed}"), "en".to_string())
            }
            OWL2Datatype::HexBinary => Literal::with_datatype(format!("{seed:02x}"), iri),
            OWL2Datatype::Base64Binary => Literal::with_datatype("AA".to_string(), iri),
            OWL2Datatype::AnyURI => {
                Literal::with_datatype(format!("http://example.org/v{seed}"), iri)
            }
            OWL2Datatype::DateTime | OWL2Datatype::DateTimeStamp => {
                Literal::with_datatype("1970-01-01T00:00:00Z".to_string(), iri)
            }
            OWL2Datatype::Date => Literal::with_datatype("1970-01-01".to_string(), iri),
            OWL2Datatype::Time => Literal::with_datatype("00:00:00".to_string(), iri),
            OWL2Datatype::GYear => Literal::with_datatype("1970".to_string(), iri),
            OWL2Datatype::GYearMonth => Literal::with_datatype("1970-01".to_string(), iri),
            OWL2Datatype::GMonthDay => Literal::with_datatype("--01-01".to_string(), iri),
            OWL2Datatype::GMonth => Literal::with_datatype("--01".to_string(), iri),
            OWL2Datatype::GDay => Literal::with_datatype("---01".to_string(), iri),
            OWL2Datatype::Duration
            | OWL2Datatype::DayTimeDuration
            | OWL2Datatype::YearMonthDuration => Literal::with_datatype("P0D".to_string(), iri),
            OWL2Datatype::XMLLiteral | OWL2Datatype::RdfXMLLiteral => {
                Literal::with_datatype("<x/>".to_string(), iri)
            }
        }
    }

    /// Generate a concrete string matching a (simple) XSD regex `pattern` facet.
    ///
    /// Handles literal characters, `.`, `\d`/`\w`/`\s`, character classes with ranges
    /// (`[0-9]`, `[a-zA-Z]`) and quantifiers (`{n}`, `{n,m}`, `+`, `*`, `?`). Returns
    /// `None` for unsupported constructs; callers fall back to a syntactic witness.
    fn generate_string_from_pattern(pattern: &str) -> Option<String> {
        let chars: Vec<char> = pattern.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            match c {
                '[' => {
                    let mut j = i + 1;
                    let mut class_chars: Vec<char> = Vec::new();
                    while j < chars.len() && chars[j] != ']' {
                        if j + 2 < chars.len() && chars[j + 1] == '-' && chars[j + 2] != ']' {
                            let start = chars[j] as u32;
                            let end = chars[j + 2] as u32;
                            for code in start..=end {
                                class_chars.push(char::from_u32(code)?);
                            }
                            j += 3;
                        } else {
                            class_chars.push(chars[j]);
                            j += 1;
                        }
                    }
                    if j >= chars.len() {
                        return None;
                    }
                    i = j + 1;
                    let (rep, next) = read_quantifier(&chars, i)?;
                    i = next;
                    let first = *class_chars.first()?;
                    out.extend(std::iter::repeat_n(first, rep));
                }
                '\\' => {
                    i += 1;
                    if i >= chars.len() {
                        return None;
                    }
                    let ch = match chars[i] {
                        'd' => '0',
                        'w' => 'a',
                        's' => ' ',
                        'n' => '\n',
                        't' => '\t',
                        other => other,
                    };
                    i += 1;
                    let (rep, next) = read_quantifier(&chars, i)?;
                    i = next;
                    out.extend(std::iter::repeat_n(ch, rep));
                }
                '.' => {
                    i += 1;
                    let (rep, next) = read_quantifier(&chars, i)?;
                    i = next;
                    out.extend(std::iter::repeat_n('a', rep));
                }
                '^' | '$' => {
                    i += 1;
                }
                '(' | ')' | '|' => {
                    // Disjunctions/groups are unsupported for generation; bail out.
                    return None;
                }
                other => {
                    i += 1;
                    let (rep, next) = read_quantifier(&chars, i)?;
                    i = next;
                    out.extend(std::iter::repeat_n(other, rep));
                }
            }
        }
        Some(out)
    }
}

/// Read an XSD regex quantifier following an atom.
///
/// Returns `(repeat_count, next_index)`. Unquantified atoms repeat once.
fn read_quantifier(chars: &[char], i: usize) -> Option<(usize, usize)> {
    if i >= chars.len() {
        return Some((1, i));
    }
    match chars[i] {
        '+' => Some((1, i + 1)),
        '*' | '?' => Some((0, i + 1)),
        '{' => {
            let close = chars[i..].iter().position(|&c| c == '}')? + i;
            let inner: String = chars[i + 1..close].iter().collect();
            let next = close + 1;
            if let Some((lo, _hi)) = inner.split_once(',') {
                let n: usize = lo.trim().parse().ok()?;
                Some((n, next))
            } else {
                let n: usize = inner.trim().parse().ok()?;
                Some((n, next))
            }
        }
        _ => Some((1, i)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_boolean() {
        assert!(
            DatatypeValidator::validate_boolean("true")
                .expect("Failed to validate boolean datatype value")
        );
        assert!(
            DatatypeValidator::validate_boolean("false")
                .expect("Failed to validate boolean datatype value")
        );
        assert!(
            DatatypeValidator::validate_boolean("1")
                .expect("Failed to validate boolean datatype value")
        );
        assert!(
            DatatypeValidator::validate_boolean("0")
                .expect("Failed to validate boolean datatype value")
        );
        assert!(
            !DatatypeValidator::validate_boolean("yes")
                .expect("Failed to validate boolean datatype value")
        );
    }

    #[test]
    fn test_validate_integer() {
        assert!(
            DatatypeValidator::validate_integer("123")
                .expect("Failed to validate integer datatype value")
        );
        assert!(
            DatatypeValidator::validate_integer("-456")
                .expect("Failed to validate integer datatype value")
        );
        assert!(
            DatatypeValidator::validate_integer("0")
                .expect("Failed to validate integer datatype value")
        );
        assert!(
            !DatatypeValidator::validate_integer("12.34")
                .expect("Failed to validate integer datatype value")
        );
        assert!(
            !DatatypeValidator::validate_integer("abc")
                .expect("Failed to validate integer datatype value")
        );
    }

    #[test]
    fn test_validate_decimal() {
        assert!(
            DatatypeValidator::validate_decimal("123.45")
                .expect("Failed to validate decimal datatype value")
        );
        assert!(
            DatatypeValidator::validate_decimal("-67.89")
                .expect("Failed to validate decimal datatype value")
        );
        assert!(
            DatatypeValidator::validate_decimal("100")
                .expect("Failed to validate decimal datatype value")
        );
        assert!(
            DatatypeValidator::validate_decimal(".5")
                .expect("Failed to validate decimal datatype value")
        );
        assert!(
            !DatatypeValidator::validate_decimal("12.34.56")
                .expect("Failed to validate decimal datatype value")
        );
    }

    #[test]
    fn test_datatype_hierarchy() {
        let int_iri = IRI::new("http://www.w3.org/2001/XMLSchema#int");
        let long_iri = IRI::new("http://www.w3.org/2001/XMLSchema#long");
        let integer_iri = IRI::new("http://www.w3.org/2001/XMLSchema#integer");
        let decimal_iri = IRI::new("http://www.w3.org/2001/XMLSchema#decimal");

        assert!(DatatypeValidator::datatypes_compatible(&int_iri, &long_iri));
        assert!(DatatypeValidator::datatypes_compatible(
            &int_iri,
            &integer_iri
        ));
        assert!(DatatypeValidator::datatypes_compatible(
            &int_iri,
            &decimal_iri
        ));
    }

    /// Same-datatype numerics compare in the *value* space:
    /// `"05"^^xsd:int` and `"5"^^xsd:int` denote one value.
    #[test]
    fn literal_values_equal_same_datatype_numeric_uses_value_space() {
        let xsd_int = IRI::new("http://www.w3.org/2001/XMLSchema#int");
        let a = Literal::with_datatype("05".to_string(), xsd_int.clone());
        let b = Literal::with_datatype("5".to_string(), xsd_int);
        assert!(
            DatatypeValidator::literal_values_equal(&a, &b),
            "\"05\"^^xsd:int must equal \"5\"^^xsd:int in the value space"
        );

        let c = Literal::with_datatype(
            "6".to_string(),
            IRI::new("http://www.w3.org/2001/XMLSchema#int"),
        );
        assert!(
            !DatatypeValidator::literal_values_equal(&b, &c),
            "\"5\"^^xsd:int must not equal \"6\"^^xsd:int"
        );
    }

    /// Same-datatype booleans normalise `true`/`1` and `false`/`0`.
    #[test]
    fn literal_values_equal_boolean_normalises_true_and_one() {
        let xsd_bool = IRI::new("http://www.w3.org/2001/XMLSchema#boolean");
        let one = Literal::with_datatype("1".to_string(), xsd_bool.clone());
        let true_lit = Literal::with_datatype("true".to_string(), xsd_bool.clone());
        let zero = Literal::with_datatype("0".to_string(), xsd_bool.clone());
        let false_lit = Literal::with_datatype("false".to_string(), xsd_bool);

        assert!(DatatypeValidator::literal_values_equal(&one, &true_lit));
        assert!(DatatypeValidator::literal_values_equal(&zero, &false_lit));
        assert!(!DatatypeValidator::literal_values_equal(&one, &false_lit));
    }

    /// Strings (and other non-numeric/non-boolean datatypes) stay lexical.
    #[test]
    fn literal_values_equal_strings_compare_lexically() {
        let xsd_string = IRI::new("http://www.w3.org/2001/XMLSchema#string");
        let x = Literal::with_datatype("x".to_string(), xsd_string.clone());
        let y = Literal::with_datatype("y".to_string(), xsd_string);
        assert!(!DatatypeValidator::literal_values_equal(&x, &y));
        assert!(DatatypeValidator::literal_values_equal(&x, &x));
    }
}
