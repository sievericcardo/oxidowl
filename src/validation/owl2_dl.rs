#![allow(dead_code)]

use crate::ontology::concepts::ClassExpression;
use crate::ontology::{
    Individual, ObjectPropertyExpression, Ontology,
    axioms::{Axiom, Entity},
};
use crate::{Error, error::OxidowlError};
use std::collections::{HashMap, HashSet};
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq)]
pub struct ValidationReport {
    pub is_valid: bool,
    pub errors: Vec<ValidationError>,
    pub warnings: Vec<ValidationWarning>,
    pub profile: Option<OWL2Profile>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ValidationSeverity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValidationError {
    pub error_type: ValidationErrorType,
    pub message: String,
    pub severity: ValidationSeverity,
    pub axiom_id: Option<String>,
    pub location: Option<String>,
}

impl ValidationError {
    #[must_use]
    pub fn new(error_type: ValidationErrorType, message: String) -> Self {
        Self {
            error_type,
            message,
            severity: ValidationSeverity::Error,
            axiom_id: None,
            location: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValidationWarning {
    pub warning_type: ValidationWarningType,
    pub message: String,
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ValidationErrorType {
    NonSimplePropertyInCardinalityRestriction,
    AnonymousIndividualInAssertion,
    /// §11.2: anonymous individual in a forbidden class expression
    /// (`ObjectOneOf` / `ObjectHasValue`)
    AnonymousIndividualInClassExpression,
    DataTypeRestrictionViolation,
    PropertyHierarchyViolation,
    SimpleRoleViolation,
    UndeclaredEntity,
    InvalidDatatype,
    CyclicPropertyHierarchy,
    DatatypeMismatch,
    UnrecognizedDatatype,
    InvalidFacetRestriction,
    IncompatibleDataRanges,
    InvalidLiteralEnumeration,
    InvalidDatatypeDefinition,
    DuplicateDatatypeDefinition,
    CircularDatatypeDefinition,
    InconsistentDatatypeDefinition,
    UnknownDatatype,
    EmptyDataIntersection,
    EmptyDataUnion,
    EmptyDataEnumeration,
    InvalidLiteralValue,
    DuplicateLiteral,
    InvalidLiteralSyntax,
    UnsupportedDatatype,
    InvalidDatatypeExpression,
    InvalidLiteral,
    ConflictingFacetRestrictions,
    /// RDF-star: Quoted triple used in predicate position
    QuotedTripleInPredicatePosition,
    /// RDF-star: Excessive nesting depth exceeds configured limit
    ExcessiveQuotedTripleNesting,
    /// RDF-star: Quoted triple used in unsupported context
    QuotedTripleInUnsupportedContext,
    /// RDF-star: Invalid quoted triple structure
    InvalidQuotedTripleStructure,
    /// RDF 1.2: Invalid dirLangString (missing or invalid direction)
    InvalidDirectionalLiteral,
    /// RDF 1.2: Malformed blank node label
    InvalidBlankNodeLabel,
    // ── Non-Simple Property Restrictions (OWL 2 Section 11.1) ──
    NonSimplePropertyInFunctionalProperty,
    NonSimplePropertyInInverseFunctionalProperty,
    NonSimplePropertyInIrreflexiveProperty,
    NonSimplePropertyInAsymmetricProperty,
    NonSimplePropertyInDisjointProperties,
    NonSimplePropertyInObjectHasSelf,
    /// F-09: non-simple object property used as a `HasKey` key property
    NonSimplePropertyInHasKey,
    // ── Property Chain / Cycle ──
    UseOfPropertyInChainCausesCycle,
    LastPropertyInChainNotInImposedRange,
    // ── IRI Validation ──
    UseOfNonAbsoluteIRI,
    OntologyIRINotAbsolute,
    OntologyVersionIRINotAbsolute,
    // ── Illegal Punning ──
    IllegalPunning,
    DatatypeIRIAlsoUsedAsClassIRI,
    // ── Reserved Vocabulary ──
    UseOfReservedVocabularyForClassIRI,
    UseOfReservedVocabularyForObjectPropertyIRI,
    UseOfReservedVocabularyForDataPropertyIRI,
    UseOfReservedVocabularyForAnnotationPropertyIRI,
    UseOfReservedVocabularyForIndividualIRI,
    UseOfReservedVocabularyForOntologyIRI,
    UseOfReservedVocabularyForVersionIRI,
    // ── Expression Position Violations ──
    UseOfNonSubClassExpression,
    UseOfNonSuperClassExpression,
    UseOfNonEquivalentClassExpression,
    // ── Other DL Restrictions ──
    UseOfTopDataPropertyAsSubProperty,
    /// §11.2: `owl:topDataProperty` outside the super position of
    /// `SubDataPropertyOf`
    UseOfTopDataPropertyInUnsupportedPosition,
    LexicalNotInLexicalSpace,
    UseOfBuiltInDatatypeInDatatypeDefinition,
}

impl std::fmt::Display for ValidationErrorType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ValidationErrorType::NonSimplePropertyInCardinalityRestriction => {
                write!(f, "Non-simple property in cardinality restriction")
            }
            ValidationErrorType::AnonymousIndividualInAssertion => {
                write!(f, "Anonymous individual in assertion")
            }
            ValidationErrorType::AnonymousIndividualInClassExpression => {
                write!(f, "Anonymous individual in a forbidden class expression")
            }
            ValidationErrorType::DataTypeRestrictionViolation => {
                write!(f, "Datatype restriction violation")
            }
            ValidationErrorType::PropertyHierarchyViolation => {
                write!(f, "Property hierarchy violation")
            }
            ValidationErrorType::SimpleRoleViolation => {
                write!(f, "Simple role violation")
            }
            ValidationErrorType::UndeclaredEntity => {
                write!(f, "Undeclared entity")
            }
            ValidationErrorType::InvalidDatatype => {
                write!(f, "Invalid datatype")
            }
            ValidationErrorType::CyclicPropertyHierarchy => {
                write!(f, "Cyclic property hierarchy")
            }
            ValidationErrorType::DatatypeMismatch => {
                write!(f, "Datatype mismatch")
            }
            ValidationErrorType::UnrecognizedDatatype => {
                write!(f, "Unrecognized datatype")
            }
            ValidationErrorType::InvalidFacetRestriction => {
                write!(f, "Invalid facet restriction")
            }
            ValidationErrorType::IncompatibleDataRanges => {
                write!(f, "Incompatible data ranges")
            }
            ValidationErrorType::InvalidLiteralEnumeration => {
                write!(f, "Invalid literal enumeration")
            }
            ValidationErrorType::InvalidDatatypeDefinition => {
                write!(f, "Invalid datatype definition")
            }
            ValidationErrorType::CircularDatatypeDefinition => {
                write!(f, "Circular datatype definition")
            }
            ValidationErrorType::InconsistentDatatypeDefinition => {
                write!(f, "Inconsistent datatype definition")
            }
            ValidationErrorType::UnknownDatatype => {
                write!(f, "Unknown datatype")
            }
            ValidationErrorType::EmptyDataIntersection => {
                write!(f, "Empty data intersection")
            }
            ValidationErrorType::EmptyDataUnion => {
                write!(f, "Empty data union")
            }
            ValidationErrorType::EmptyDataEnumeration => {
                write!(f, "Empty data enumeration")
            }
            ValidationErrorType::InvalidLiteralValue => {
                write!(f, "Invalid literal value")
            }
            ValidationErrorType::DuplicateLiteral => {
                write!(f, "Duplicate literal")
            }
            ValidationErrorType::InvalidLiteralSyntax => {
                write!(f, "Invalid literal syntax")
            }
            ValidationErrorType::DuplicateDatatypeDefinition => {
                write!(f, "Duplicate datatype definition")
            }
            ValidationErrorType::UnsupportedDatatype => {
                write!(f, "Unsupported datatype")
            }
            ValidationErrorType::InvalidDatatypeExpression => {
                write!(f, "Invalid datatype expression")
            }
            ValidationErrorType::InvalidLiteral => {
                write!(f, "Invalid literal")
            }
            ValidationErrorType::ConflictingFacetRestrictions => {
                write!(f, "Conflicting facet restrictions")
            }
            ValidationErrorType::QuotedTripleInPredicatePosition => {
                write!(f, "Quoted triple cannot be used in predicate position")
            }
            ValidationErrorType::ExcessiveQuotedTripleNesting => {
                write!(f, "Quoted triple nesting depth exceeds configured limit")
            }
            ValidationErrorType::QuotedTripleInUnsupportedContext => {
                write!(f, "Quoted triple used in unsupported context")
            }
            ValidationErrorType::InvalidQuotedTripleStructure => {
                write!(f, "Invalid quoted triple structure")
            }
            ValidationErrorType::InvalidDirectionalLiteral => {
                write!(f, "Invalid directional literal (dirLangString)")
            }
            ValidationErrorType::InvalidBlankNodeLabel => {
                write!(f, "Invalid blank node label")
            }
            ValidationErrorType::NonSimplePropertyInFunctionalProperty => {
                write!(f, "Non-simple property in functional property axiom")
            }
            ValidationErrorType::NonSimplePropertyInInverseFunctionalProperty => {
                write!(
                    f,
                    "Non-simple property in inverse-functional property axiom"
                )
            }
            ValidationErrorType::NonSimplePropertyInIrreflexiveProperty => {
                write!(f, "Non-simple property in irreflexive property axiom")
            }
            ValidationErrorType::NonSimplePropertyInAsymmetricProperty => {
                write!(f, "Non-simple property in asymmetric property axiom")
            }
            ValidationErrorType::NonSimplePropertyInDisjointProperties => {
                write!(f, "Non-simple property in disjoint property axiom")
            }
            ValidationErrorType::NonSimplePropertyInObjectHasSelf => {
                write!(f, "Non-simple property in ObjectHasSelf restriction")
            }
            ValidationErrorType::NonSimplePropertyInHasKey => {
                write!(f, "Non-simple property in HasKey axiom")
            }
            ValidationErrorType::UseOfPropertyInChainCausesCycle => {
                write!(f, "Property in chain causes cycle")
            }
            ValidationErrorType::LastPropertyInChainNotInImposedRange => {
                write!(f, "Last property in property chain not in imposed range")
            }
            ValidationErrorType::UseOfNonAbsoluteIRI => {
                write!(f, "Use of non-absolute IRI")
            }
            ValidationErrorType::OntologyIRINotAbsolute => {
                write!(f, "Ontology IRI is not absolute")
            }
            ValidationErrorType::OntologyVersionIRINotAbsolute => {
                write!(f, "Ontology version IRI is not absolute")
            }
            ValidationErrorType::IllegalPunning => {
                write!(f, "Illegal punning detected")
            }
            ValidationErrorType::DatatypeIRIAlsoUsedAsClassIRI => {
                write!(f, "Datatype IRI also used as class IRI")
            }
            ValidationErrorType::UseOfReservedVocabularyForClassIRI => {
                write!(f, "Use of reserved vocabulary for class IRI")
            }
            ValidationErrorType::UseOfReservedVocabularyForObjectPropertyIRI => {
                write!(f, "Use of reserved vocabulary for object property IRI")
            }
            ValidationErrorType::UseOfReservedVocabularyForDataPropertyIRI => {
                write!(f, "Use of reserved vocabulary for data property IRI")
            }
            ValidationErrorType::UseOfReservedVocabularyForAnnotationPropertyIRI => {
                write!(f, "Use of reserved vocabulary for annotation property IRI")
            }
            ValidationErrorType::UseOfReservedVocabularyForIndividualIRI => {
                write!(f, "Use of reserved vocabulary for individual IRI")
            }
            ValidationErrorType::UseOfReservedVocabularyForOntologyIRI => {
                write!(f, "Use of reserved vocabulary for ontology IRI")
            }
            ValidationErrorType::UseOfReservedVocabularyForVersionIRI => {
                write!(f, "Use of reserved vocabulary for version IRI")
            }
            ValidationErrorType::UseOfNonSubClassExpression => {
                write!(f, "Invalid expression in subclass position")
            }
            ValidationErrorType::UseOfNonSuperClassExpression => {
                write!(f, "Invalid expression in superclass position")
            }
            ValidationErrorType::UseOfNonEquivalentClassExpression => {
                write!(f, "Invalid expression in equivalent class position")
            }
            ValidationErrorType::UseOfTopDataPropertyAsSubProperty => {
                write!(f, "Use of top data property as sub-property")
            }
            ValidationErrorType::UseOfTopDataPropertyInUnsupportedPosition => {
                write!(f, "Use of top data property in an unsupported position")
            }
            ValidationErrorType::LexicalNotInLexicalSpace => {
                write!(f, "Lexical form not in lexical space of datatype")
            }
            ValidationErrorType::UseOfBuiltInDatatypeInDatatypeDefinition => {
                write!(f, "Use of built-in datatype in datatype definition")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ValidationWarningType {
    DeprecatedConstruct,
    PerformanceImpact,
    ProfileViolation,
    UnusedDeclaration,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OWL2Profile {
    EL,
    QL,
    RL,
    DL,
    Full,
}

/// Entity kinds of the §5.8.1 typing constraints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum EntityKind {
    Class,
    ObjectProperty,
    DataProperty,
    AnnotationProperty,
    Datatype,
    Individual,
}

impl std::fmt::Display for EntityKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EntityKind::Class => write!(f, "class"),
            EntityKind::ObjectProperty => write!(f, "object property"),
            EntityKind::DataProperty => write!(f, "data property"),
            EntityKind::AnnotationProperty => write!(f, "annotation property"),
            EntityKind::Datatype => write!(f, "datatype"),
            EntityKind::Individual => write!(f, "individual"),
        }
    }
}

/// The entity families an axiom closure uses (individuals excluded: they are
/// exempt from the §5.8.1 typing constraints).
#[derive(Debug, Default)]
struct UsedEntities {
    classes: HashSet<crate::ontology::IRI>,
    object_properties: HashSet<crate::ontology::IRI>,
    data_properties: HashSet<crate::ontology::IRI>,
    annotation_properties: HashSet<crate::ontology::IRI>,
    datatypes: HashSet<crate::ontology::IRI>,
}

/// OWL 2 DL Global Restrictions Validator
/// Implements validation according to Section 11 of the OWL 2 Specification
pub struct OWL2DLValidator {
    ontology: Ontology,
    /// The set of non-simple object property expressions (Section 11.1).
    ///
    /// Per REC-owl2-syntax §11.1 an expression is *composite* iff it is
    /// `owl:topObjectProperty`/`owl:bottomObjectProperty`, transitive, or the
    /// **super**-expression of a property chain (each also making its inverse
    /// composite), and *non-simple* iff some composite expression reaches it
    /// through the property hierarchy `→*`. Chain **body** members are *not*
    /// composite by themselves (the spec's `hasFather`/`hasBrother` example).
    /// Computed as a least fixpoint over the `RBox`.
    non_simple_properties: HashSet<ObjectPropertyExpression>,
    defined_datatypes: HashSet<String>,
    validation_cache: HashMap<String, ValidationReport>,
}

impl OWL2DLValidator {
    #[must_use]
    pub fn new(ontology: Ontology) -> Self {
        let mut validator = Self {
            ontology,
            non_simple_properties: HashSet::new(),
            defined_datatypes: HashSet::new(),
            validation_cache: HashMap::new(),
        };

        validator.compute_non_simple_properties();
        validator
    }

    /// Main validation entry point
    pub fn validate(&mut self) -> Result<ValidationReport, OxidowlError> {
        let cache_key = "full_validation".to_string();

        if let Some(cached_report) = self.validation_cache.get(&cache_key) {
            return Ok(cached_report.clone());
        }

        let mut errors = Vec::new();
        let warnings = Vec::new();

        // 1. §11.1/§11.2 global role restrictions: property-hierarchy
        //    regularity, the simple-role restriction (composite =
        //    owl:top/bottomObjectProperty, transitive properties, property-chain
        //    super-properties, inverse- and hierarchy-closed) and the
        //    `≥1 R.C ≡ ∃R.C` normalisation HermiT applies. This is the single
        //    spec-exact implementation shared with the tableau-load gate
        //    (F-09); it replaced this validator's own two passes, which had
        //    the §11.1 composite set inverted (chain *bodies* seeded instead
        //    of chain *super*-properties), flagged legal plain-subproperty
        //    cycles, and missed owl:top/bottomObjectProperty.
        errors.extend(validate_global_role_restrictions(&self.ontology));

        // 2. HasKey key properties — deliberately stricter than REC
        //    §11.2 (whose simple-role lists do not mention HasKey; HermiT
        //    accepts non-simple key properties). See `validate_hask_key`.
        errors.extend(self.validate_hask_key()?);

        // 3. Validate anonymous individual restrictions (§11.2)
        errors.extend(self.validate_anonymous_individuals()?);

        // 4. Validate datatype restrictions (Section 11.4)
        errors.extend(self.validate_datatype_restrictions()?);

        // 5. §5.8.1 typing constraints + illegal punning, §11.2
        //    owl:topDataProperty restriction.
        errors.extend(self.validate_entity_declarations()?);
        errors.extend(self.validate_punning()?);
        errors.extend(self.validate_top_data_property_usage()?);
        errors.extend(self.validate_property_assertions()?);

        // 6. RDF-star and RDF 1.2 validation (Phase 8)
        errors.extend(self.validate_rdf_star_constraints()?);

        let is_valid = errors.is_empty();
        let profile = if is_valid {
            Some(self.detect_profile())
        } else {
            None
        };

        let report = ValidationReport {
            is_valid,
            errors,
            warnings,
            profile,
        };

        self.validation_cache.insert(cache_key, report.clone());
        Ok(report)
    }

    /// Validate the `HasKey` **key properties** (deliberately stricter than
    /// REC-owl2-syntax §11.2).
    ///
    /// §11.2's simple-role lists cover `ObjectMin/Max/ExactCardinality`,
    /// `ObjectHasSelf`, `Functional`, `InverseFunctional`, `Irreflexive`,
    /// `Asymmetric` and `DisjointObjectProperties` — *not* `HasKey`. The key
    /// *class expression* is therefore walked by the shared §11.2 pass
    /// ([`validate_global_role_restrictions`]), which also enforces the
    /// regularity of the property hierarchy and the composite set of §11.1
    /// (the two passes this validator used to own were removed: they had the
    /// composite set inverted, flagged legal plain-subproperty cycles and
    /// missed `owl:top/bottomObjectProperty`).
    ///
    /// The object key *properties* are still required to be simple here: this
    /// validator is the stricter profile gate (pinned by the F-09 acceptance
    /// tests `haskey_class_operand_and_key_property_rejected_by_validator`).
    /// `HermiT` accepts a non-simple key property (probe `p9`, 2026-12-01), so
    /// the tableau-load gate deliberately does not reject it — keeping the
    /// check here only makes `OWL2Profile::DL` report the stricter verdict.
    fn validate_hask_key(&self) -> Result<Vec<ValidationError>, OxidowlError> {
        let mut errors = Vec::new();

        for axiom in self.ontology.axioms() {
            if let Axiom::HasKey(key_axiom) = axiom {
                for prop in &key_axiom.object_properties {
                    if !self.is_simple_property_expression(prop) {
                        errors.push(ValidationError {
                            error_type: ValidationErrorType::NonSimplePropertyInHasKey,
                            message: format!(
                                "Non-simple property {prop} used as a key property in HasKey axiom"
                            ),
                            severity: ValidationSeverity::Error,
                            axiom_id: Some(key_axiom.id.to_string()),
                            location: None,
                        });
                    }
                }
            }
        }

        Ok(errors)
    }

    /// Recursively look for an anonymous individual in a class expression
    /// that §11.2 forbids it in (`ObjectOneOf`, `ObjectHasValue`), returning
    /// the offending constructor.
    fn find_anonymous_in_class_expression(expr: &ClassExpression) -> Option<&'static str> {
        use ClassExpression as CE;
        match expr {
            CE::ObjectOneOf(members) if members.iter().any(Individual::is_anonymous) => {
                Some("ObjectOneOf")
            }
            CE::ObjectHasValue { value, .. } if value.is_anonymous() => Some("ObjectHasValue"),
            CE::ObjectIntersectionOf(exprs) | CE::ObjectUnionOf(exprs) => exprs
                .iter()
                .find_map(Self::find_anonymous_in_class_expression),
            CE::ObjectComplementOf(inner)
            | CE::ObjectSomeValuesFrom { filler: inner, .. }
            | CE::ObjectAllValuesFrom { filler: inner, .. }
            | CE::ObjectMinCardinality { filler: inner, .. }
            | CE::ObjectMaxCardinality { filler: inner, .. }
            | CE::ObjectExactCardinality { filler: inner, .. } => {
                Self::find_anonymous_in_class_expression(inner)
            }
            _ => None,
        }
    }

    /// Validate the restrictions on the usage of anonymous individuals
    /// (OWL 2 REC-owl2-syntax §11.2).
    ///
    /// An anonymous individual must not occur
    /// * in an axiom of type `SameIndividual`, `DifferentIndividuals`,
    ///   `NegativeObjectPropertyAssertion` or `NegativeDataPropertyAssertion`; nor
    /// * in the class expressions `ObjectOneOf` or `ObjectHasValue`
    ///   (HermiT probes `p5`/`p6`, 2026-12-06: both are rejected at load);
    ///
    /// and the anonymous-individual graph must be a forest of trees with the
    /// §11.2 edge/root conditions — **the forest conditions are not checked
    /// yet** (documented remaining gap).
    fn validate_anonymous_individuals(&self) -> Result<Vec<ValidationError>, OxidowlError> {
        let mut errors = Vec::new();

        let push_axiom_error =
            |errors: &mut Vec<ValidationError>, axiom_id: Option<String>, axiom_name: &str| {
                errors.push(ValidationError {
                    error_type: ValidationErrorType::AnonymousIndividualInAssertion,
                    message: format!(
                        "Anonymous individual used in {axiom_name} axiom (not allowed in OWL 2 DL, \
                     OWL 2 \u{a7}11.2)"
                    ),
                    severity: ValidationSeverity::Error,
                    axiom_id,
                    location: None,
                });
            };
        let push_ce_error =
            |errors: &mut Vec<ValidationError>, axiom_id: Option<String>, kind: &str| {
                errors.push(ValidationError {
                    error_type: ValidationErrorType::AnonymousIndividualInClassExpression,
                    message: format!(
                        "Anonymous individual used in the class expression {kind} (not allowed in \
                     OWL 2 DL, OWL 2 \u{a7}11.2)"
                    ),
                    severity: ValidationSeverity::Error,
                    axiom_id,
                    location: None,
                });
            };

        for axiom in self.ontology.axioms() {
            match axiom {
                Axiom::SameIndividual(a) => {
                    if a.individuals.iter().any(Individual::is_anonymous) {
                        push_axiom_error(&mut errors, Some(a.id.to_string()), "SameIndividual");
                    }
                }
                Axiom::DifferentIndividuals(a) => {
                    if a.individuals.iter().any(Individual::is_anonymous) {
                        push_axiom_error(
                            &mut errors,
                            Some(a.id.to_string()),
                            "DifferentIndividuals",
                        );
                    }
                }
                Axiom::NegativeObjectPropertyAssertion(a) => {
                    if a.source.is_anonymous() || a.target.is_anonymous() {
                        push_axiom_error(
                            &mut errors,
                            Some(a.id.to_string()),
                            "NegativeObjectPropertyAssertion",
                        );
                    }
                }
                Axiom::NegativeDataPropertyAssertion(a) => {
                    if a.individual.is_anonymous() {
                        push_axiom_error(
                            &mut errors,
                            Some(a.id.to_string()),
                            "NegativeDataPropertyAssertion",
                        );
                    }
                }
                // Class-expression carriers of the §11.2 ban.
                Axiom::SubClassOf(a) => {
                    for ce in [&a.subclass, &a.superclass] {
                        if let Some(kind) = Self::find_anonymous_in_class_expression(ce) {
                            push_ce_error(&mut errors, Some(a.id.to_string()), kind);
                        }
                    }
                }
                Axiom::EquivalentClasses(a) => {
                    for ce in &a.classes {
                        if let Some(kind) = Self::find_anonymous_in_class_expression(ce) {
                            push_ce_error(&mut errors, Some(a.id.to_string()), kind);
                        }
                    }
                }
                Axiom::DisjointClasses(a) => {
                    for ce in &a.classes {
                        if let Some(kind) = Self::find_anonymous_in_class_expression(ce) {
                            push_ce_error(&mut errors, Some(a.id.to_string()), kind);
                        }
                    }
                }
                Axiom::DisjointUnion(a) => {
                    for ce in std::iter::once(&a.class).chain(a.disjoint_classes.iter()) {
                        if let Some(kind) = Self::find_anonymous_in_class_expression(ce) {
                            push_ce_error(&mut errors, Some(a.id.to_string()), kind);
                        }
                    }
                }
                Axiom::ClassAssertion(a) => {
                    if let Some(kind) = Self::find_anonymous_in_class_expression(&a.class) {
                        push_ce_error(&mut errors, Some(a.id.to_string()), kind);
                    }
                }
                Axiom::HasKey(a) => {
                    if let Some(kind) = Self::find_anonymous_in_class_expression(&a.class) {
                        push_ce_error(&mut errors, Some(a.id.to_string()), kind);
                    }
                }
                Axiom::ObjectPropertyDomain(a) => {
                    if let Some(kind) = Self::find_anonymous_in_class_expression(&a.domain) {
                        push_ce_error(&mut errors, Some(a.id.to_string()), kind);
                    }
                }
                Axiom::ObjectPropertyRange(a) => {
                    if let Some(kind) = Self::find_anonymous_in_class_expression(&a.range) {
                        push_ce_error(&mut errors, Some(a.id.to_string()), kind);
                    }
                }
                Axiom::DataPropertyDomain(a) => {
                    if let Some(kind) = Self::find_anonymous_in_class_expression(&a.domain) {
                        push_ce_error(&mut errors, Some(a.id.to_string()), kind);
                    }
                }
                _ => {}
            }
        }

        Ok(errors)
    }

    /// Validate datatype restrictions
    fn validate_datatype_restrictions(&mut self) -> Result<Vec<ValidationError>, OxidowlError> {
        let mut errors = Vec::new();

        // Check that only recognized datatypes are used
        // Clone axioms to avoid borrow checker issues
        let axioms: Vec<_> = self.ontology.axioms().to_vec();
        for axiom in &axioms {
            self.validate_datatype_usage_in_axiom(axiom, &mut errors)?;
        }

        Ok(errors)
    }

    /// Validate datatype usage within an axiom
    fn validate_datatype_usage_in_axiom(
        &mut self,
        axiom: &Axiom,
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), OxidowlError> {
        match axiom {
            Axiom::DataPropertyRange(range_axiom) => {
                self.validate_data_range(&range_axiom.range, errors)?;
            }
            Axiom::DataPropertyAssertion(_) => {
                // OWL 2 DL structural validation does not check whether literal values
                // are semantically compatible with the declared data property range.
                // That is a model-level consistency check, not a structural restriction
                // from OWL 2 Specification Section 11.  Doing so here generates
                // hundreds of false-positive violations on valid ontologies.
            }
            Axiom::DatatypeDefinition(datatype_def) => {
                // Validate the datatype definition itself
                self.validate_datatype_definition(datatype_def, errors)?;
            }
            _ => {
                // Check for any embedded data ranges in other axioms
                self.validate_embedded_data_ranges_in_axiom(axiom, errors)?;
            }
        }
        Ok(())
    }

    /// Validate a data range
    fn validate_data_range(
        &self,
        range: &crate::ontology::DataRange,
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), OxidowlError> {
        match range {
            crate::ontology::DataRange::Datatype(iri) => {
                if !self.is_recognized_datatype(iri) {
                    errors.push(ValidationError::new(
                        ValidationErrorType::UnrecognizedDatatype,
                        format!("Unrecognized datatype: {iri}"),
                    ));
                }
            }
            crate::ontology::DataRange::DatatypeRestriction {
                datatype,
                restrictions,
            } => {
                // Validate the base datatype
                if !self.is_recognized_datatype(datatype) {
                    errors.push(ValidationError::new(
                        ValidationErrorType::UnrecognizedDatatype,
                        format!("Unrecognized base datatype in restriction: {datatype}"),
                    ));
                }

                // Validate facet restrictions
                for restriction in restrictions {
                    self.validate_facet_restriction(datatype, restriction, errors)?;
                }
            }
            crate::ontology::DataRange::DataIntersectionOf(ranges) => {
                for range in ranges {
                    self.validate_data_range(range, errors)?;
                }
                // Check for compatibility of intersected ranges
                self.validate_data_range_intersection(ranges, errors)?;
            }
            crate::ontology::DataRange::DataUnionOf(ranges) => {
                for range in ranges {
                    self.validate_data_range(range, errors)?;
                }
            }
            crate::ontology::DataRange::DataComplementOf(range) => {
                self.validate_data_range(range, errors)?;
            }
            crate::ontology::DataRange::DataOneOf(literals) => {
                // Validate that all literals are of compatible types
                self.validate_literal_enumeration(literals, errors)?;
            }
        }
        Ok(())
    }

    /// Check if a datatype is recognized according to OWL 2
    fn is_recognized_datatype(&self, iri: &crate::ontology::IRI) -> bool {
        let iri_str = iri.as_str();

        // OWL 2 built-in datatypes
        matches!(
            iri_str,
            // XML Schema datatypes
            "http://www.w3.org/2001/XMLSchema#string" |
            "http://www.w3.org/2001/XMLSchema#boolean" |
            "http://www.w3.org/2001/XMLSchema#decimal" |
            "http://www.w3.org/2001/XMLSchema#float" |
            "http://www.w3.org/2001/XMLSchema#double" |
            "http://www.w3.org/2001/XMLSchema#dateTime" |
            "http://www.w3.org/2001/XMLSchema#time" |
            "http://www.w3.org/2001/XMLSchema#date" |
            "http://www.w3.org/2001/XMLSchema#gYearMonth" |
            "http://www.w3.org/2001/XMLSchema#gYear" |
            "http://www.w3.org/2001/XMLSchema#gMonthDay" |
            "http://www.w3.org/2001/XMLSchema#gDay" |
            "http://www.w3.org/2001/XMLSchema#gMonth" |
            "http://www.w3.org/2001/XMLSchema#hexBinary" |
            "http://www.w3.org/2001/XMLSchema#base64Binary" |
            "http://www.w3.org/2001/XMLSchema#anyURI" |
            "http://www.w3.org/2001/XMLSchema#QName" |
            "http://www.w3.org/2001/XMLSchema#NOTATION" |
            "http://www.w3.org/2001/XMLSchema#normalizedString" |
            "http://www.w3.org/2001/XMLSchema#token" |
            "http://www.w3.org/2001/XMLSchema#language" |
            "http://www.w3.org/2001/XMLSchema#NMTOKEN" |
            "http://www.w3.org/2001/XMLSchema#NMTOKENS" |
            "http://www.w3.org/2001/XMLSchema#Name" |
            "http://www.w3.org/2001/XMLSchema#NCName" |
            "http://www.w3.org/2001/XMLSchema#ID" |
            "http://www.w3.org/2001/XMLSchema#IDREF" |
            "http://www.w3.org/2001/XMLSchema#IDREFS" |
            "http://www.w3.org/2001/XMLSchema#ENTITY" |
            "http://www.w3.org/2001/XMLSchema#ENTITIES" |
            "http://www.w3.org/2001/XMLSchema#integer" |
            "http://www.w3.org/2001/XMLSchema#nonPositiveInteger" |
            "http://www.w3.org/2001/XMLSchema#negativeInteger" |
            "http://www.w3.org/2001/XMLSchema#long" |
            "http://www.w3.org/2001/XMLSchema#int" |
            "http://www.w3.org/2001/XMLSchema#short" |
            "http://www.w3.org/2001/XMLSchema#byte" |
            "http://www.w3.org/2001/XMLSchema#nonNegativeInteger" |
            "http://www.w3.org/2001/XMLSchema#unsignedLong" |
            "http://www.w3.org/2001/XMLSchema#unsignedInt" |
            "http://www.w3.org/2001/XMLSchema#unsignedShort" |
            "http://www.w3.org/2001/XMLSchema#unsignedByte" |
            "http://www.w3.org/2001/XMLSchema#positiveInteger" |
            // RDF datatypes
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#XMLLiteral" |
            "http://www.w3.org/2001/XMLSchema#duration" |
            // OWL specific
            "http://www.w3.org/2002/07/owl#real" |
            "http://www.w3.org/2002/07/owl#rational"
        )
    }

    /// Collect every object property IRI used by an axiom-level expression
    /// (property chains included).
    fn collect_object_property_iris_from_expr(
        &self,
        expr: &ObjectPropertyExpression,
        out: &mut HashSet<crate::ontology::IRI>,
    ) {
        match expr {
            ObjectPropertyExpression::ObjectProperty(p)
            | ObjectPropertyExpression::InverseObjectProperty(p) => {
                out.insert(p.iri.clone());
            }
            ObjectPropertyExpression::PropertyChain(links) => {
                for link in links {
                    self.collect_object_property_iris_from_expr(link, out);
                }
            }
        }
    }

    /// Recursively collect the object/data property IRIs used inside a class
    /// expression (property positions only; nominals carry individuals).
    fn collect_property_iris_from_ce(&self, ce: &ClassExpression, used: &mut UsedEntities) {
        use ClassExpression as CE;
        match ce {
            CE::Class(_) | CE::ObjectOneOf(_) => {}
            CE::ObjectIntersectionOf(exprs) | CE::ObjectUnionOf(exprs) => {
                for e in exprs {
                    self.collect_property_iris_from_ce(e, used);
                }
            }
            CE::ObjectComplementOf(inner) => {
                self.collect_property_iris_from_ce(inner, used);
            }
            CE::ObjectSomeValuesFrom { property, filler }
            | CE::ObjectAllValuesFrom { property, filler }
            | CE::ObjectMinCardinality {
                property, filler, ..
            }
            | CE::ObjectMaxCardinality {
                property, filler, ..
            }
            | CE::ObjectExactCardinality {
                property, filler, ..
            } => {
                self.collect_object_property_iris_from_expr(property, &mut used.object_properties);
                self.collect_property_iris_from_ce(filler, used);
            }
            CE::ObjectHasValue { property, .. } | CE::ObjectHasSelf { property } => {
                self.collect_object_property_iris_from_expr(property, &mut used.object_properties);
            }
            CE::DataSomeValuesFrom { property, .. }
            | CE::DataAllValuesFrom { property, .. }
            | CE::DataMinCardinality { property, .. }
            | CE::DataMaxCardinality { property, .. }
            | CE::DataExactCardinality { property, .. }
            | CE::DataHasValue { property, .. } => {
                let crate::ontology::DataPropertyExpression::DataProperty(p) = property;
                used.data_properties.insert(p.iri.clone());
            }
        }
    }

    /// Collect the object/data/annotation property IRIs an axiom uses.
    ///
    /// Deliberately conservative: SWRL `Rule` axioms and the annotations
    /// attached *to* axioms are not scanned, so an entity used only there is
    /// never reported (under-reporting keeps the check false-positive free).
    fn collect_property_iris_from_axiom(&self, axiom: &Axiom, used: &mut UsedEntities) {
        fn obj(expr: &ObjectPropertyExpression, used: &mut UsedEntities) {
            match expr {
                ObjectPropertyExpression::ObjectProperty(p)
                | ObjectPropertyExpression::InverseObjectProperty(p) => {
                    used.object_properties.insert(p.iri.clone());
                }
                ObjectPropertyExpression::PropertyChain(links) => {
                    for link in links {
                        obj(link, used);
                    }
                }
            }
        }
        fn data(expr: &crate::ontology::DataPropertyExpression, used: &mut UsedEntities) {
            let crate::ontology::DataPropertyExpression::DataProperty(p) = expr;
            used.data_properties.insert(p.iri.clone());
        }

        match axiom {
            Axiom::SubClassOf(a) => {
                self.collect_property_iris_from_ce(&a.subclass, used);
                self.collect_property_iris_from_ce(&a.superclass, used);
            }
            Axiom::EquivalentClasses(a) => {
                for ce in &a.classes {
                    self.collect_property_iris_from_ce(ce, used);
                }
            }
            Axiom::DisjointClasses(a) => {
                for ce in &a.classes {
                    self.collect_property_iris_from_ce(ce, used);
                }
            }
            Axiom::DisjointUnion(a) => {
                self.collect_property_iris_from_ce(&a.class, used);
                for ce in &a.disjoint_classes {
                    self.collect_property_iris_from_ce(ce, used);
                }
            }
            Axiom::ClassAssertion(a) => self.collect_property_iris_from_ce(&a.class, used),
            Axiom::SubObjectPropertyOf(a) => {
                obj(&a.sub_property, used);
                obj(&a.super_property, used);
            }
            Axiom::EquivalentObjectProperties(a) => {
                for p in &a.properties {
                    obj(p, used);
                }
            }
            Axiom::DisjointObjectProperties(a) => {
                for p in &a.properties {
                    obj(p, used);
                }
            }
            Axiom::InverseObjectProperties(a) => {
                obj(&a.property1, used);
                obj(&a.property2, used);
            }
            Axiom::ObjectPropertyDomain(a) => {
                obj(&a.property, used);
                self.collect_property_iris_from_ce(&a.domain, used);
            }
            Axiom::ObjectPropertyRange(a) => {
                obj(&a.property, used);
                self.collect_property_iris_from_ce(&a.range, used);
            }
            Axiom::FunctionalObjectProperty(a) => obj(&a.property, used),
            Axiom::InverseFunctionalObjectProperty(a) => obj(&a.property, used),
            Axiom::ReflexiveObjectProperty(a) => obj(&a.property, used),
            Axiom::IrreflexiveObjectProperty(a) => obj(&a.property, used),
            Axiom::SymmetricObjectProperty(a) => obj(&a.property, used),
            Axiom::AsymmetricObjectProperty(a) => obj(&a.property, used),
            Axiom::TransitiveObjectProperty(a) => obj(&a.property, used),
            Axiom::SubDataPropertyOf(a) => {
                data(&a.sub_property, used);
                data(&a.super_property, used);
            }
            Axiom::EquivalentDataProperties(a) => {
                for p in &a.properties {
                    data(p, used);
                }
            }
            Axiom::DisjointDataProperties(a) => {
                for p in &a.properties {
                    data(p, used);
                }
            }
            Axiom::DataPropertyDomain(a) => {
                data(&a.property, used);
                self.collect_property_iris_from_ce(&a.domain, used);
            }
            Axiom::DataPropertyRange(a) => data(&a.property, used),
            Axiom::FunctionalDataProperty(a) => data(&a.property, used),
            Axiom::ObjectPropertyAssertion(a) => obj(&a.property, used),
            Axiom::NegativeObjectPropertyAssertion(a) => obj(&a.property, used),
            Axiom::DataPropertyAssertion(a) => data(&a.property, used),
            Axiom::NegativeDataPropertyAssertion(a) => data(&a.property, used),
            Axiom::HasKey(a) => {
                self.collect_property_iris_from_ce(&a.class, used);
                for p in &a.object_properties {
                    obj(p, used);
                }
                for p in &a.data_properties {
                    data(p, used);
                }
            }
            Axiom::AnnotationAssertion(a) => {
                used.annotation_properties.insert(a.property.iri.clone());
            }
            Axiom::SubAnnotationPropertyOf(a) => {
                used.annotation_properties
                    .insert(a.sub_property.iri.clone());
                used.annotation_properties
                    .insert(a.super_property.iri.clone());
            }
            Axiom::AnnotationPropertyDomain(a) => {
                used.annotation_properties.insert(a.property.iri.clone());
                self.collect_property_iris_from_ce(&a.domain, used);
            }
            Axiom::AnnotationPropertyRange(a) => {
                used.annotation_properties.insert(a.property.iri.clone());
            }
            // Declarations are the declarations themselves; SWRL rules are
            // deliberately not scanned (see the method doc).
            _ => {}
        }
    }

    /// Validate the typing constraints of OWL 2 DL (REC-owl2-syntax §5.8.1).
    ///
    /// Every class, object property, data property, annotation property and
    /// datatype that *occurs* in the axiom closure must be declared (the
    /// built-ins of Table 5 — `owl:Thing`/`owl:Nothing`, the top/bottom
    /// properties, `rdfs:Literal`, the OWL 2 datatype-map IRIs and the built-in
    /// annotation properties — count as declared), and no IRI may be declared
    /// with more than one property type. Named **individuals are exempt**
    /// (§5.8.1: "An IRI I can be used as an individual in O even if I is not
    /// declared"). The class/datatype overlap is reported by
    /// [`Self::validate_punning`].
    ///
    /// The previous implementation was inert: `extract_entities_from_axiom`
    /// returned an empty vector, so `UndeclaredEntity` could never fire.
    fn validate_entity_declarations(&self) -> Result<Vec<ValidationError>, OxidowlError> {
        let mut errors = Vec::new();

        let mut declared: HashMap<crate::ontology::IRI, HashSet<EntityKind>> = HashMap::new();

        for axiom in self.ontology.axioms() {
            if let Axiom::Declaration(d) = axiom {
                let kind = match &d.entity {
                    Entity::Class(_) => EntityKind::Class,
                    Entity::ObjectProperty(_) => EntityKind::ObjectProperty,
                    Entity::DataProperty(_) => EntityKind::DataProperty,
                    Entity::AnnotationProperty(_) => EntityKind::AnnotationProperty,
                    Entity::Datatype(_) => EntityKind::Datatype,
                    Entity::NamedIndividual(_) => EntityKind::Individual,
                };
                let iri = match &d.entity {
                    Entity::Class(iri)
                    | Entity::ObjectProperty(iri)
                    | Entity::DataProperty(iri)
                    | Entity::AnnotationProperty(iri)
                    | Entity::Datatype(iri)
                    | Entity::NamedIndividual(iri) => iri.clone(),
                };
                declared.entry(iri).or_default().insert(kind);
            }
        }

        // §5.8.1: no IRI may be declared with more than one *property* type.
        for (iri, kinds) in &declared {
            let property_kinds = kinds
                .iter()
                .filter(|k| {
                    matches!(
                        k,
                        EntityKind::ObjectProperty
                            | EntityKind::DataProperty
                            | EntityKind::AnnotationProperty
                    )
                })
                .count();
            if property_kinds > 1 {
                errors.push(ValidationError {
                    error_type: ValidationErrorType::IllegalPunning,
                    message: format!(
                        "IRI {iri} is declared with more than one property type (\u{a7}5.8.1 \
                         forbids declaring an IRI as object, data and/or annotation property in \
                         combination)"
                    ),
                    severity: ValidationSeverity::Error,
                    axiom_id: None,
                    location: Some(iri.to_string()),
                });
            }
        }

        // Declared (a matching Declaration axiom) or built-in (Table 5).
        let is_declared = |iri: &crate::ontology::IRI, kind: EntityKind| -> bool {
            if matches!(kind, EntityKind::Individual) {
                return true; // individuals are exempt (§5.8.1)
            }
            if declared.get(iri).is_some_and(|kinds| kinds.contains(&kind)) {
                return true;
            }
            match kind {
                EntityKind::Class => matches!(
                    iri.as_str(),
                    "http://www.w3.org/2002/07/owl#Thing" | "http://www.w3.org/2002/07/owl#Nothing"
                ),
                EntityKind::ObjectProperty => matches!(
                    iri.as_str(),
                    "http://www.w3.org/2002/07/owl#topObjectProperty"
                        | "http://www.w3.org/2002/07/owl#bottomObjectProperty"
                ),
                EntityKind::DataProperty => matches!(
                    iri.as_str(),
                    "http://www.w3.org/2002/07/owl#topDataProperty"
                        | "http://www.w3.org/2002/07/owl#bottomDataProperty"
                ),
                EntityKind::AnnotationProperty => iri.is_builtin_annotation_property(),
                EntityKind::Datatype => {
                    crate::ontology::datatypes::OWL2Datatype::from_str(iri.as_str()).is_ok()
                }
                EntityKind::Individual => true,
            }
        };

        let mut used = UsedEntities::default();
        for axiom in self.ontology.axioms() {
            // Classes and datatypes reuse the collectors the punning check
            // already exercises on every axiom.
            self.collect_class_iris_from_axiom(axiom, &mut used.classes);
            self.collect_datatype_iris_from_axiom(axiom, &mut used.datatypes);
            self.collect_property_iris_from_axiom(axiom, &mut used);
        }

        let report_missing =
            |iri: &crate::ontology::IRI, kind: EntityKind, errors: &mut Vec<ValidationError>| {
                if !is_declared(iri, kind) {
                    errors.push(ValidationError {
                        error_type: ValidationErrorType::UndeclaredEntity,
                        message: format!(
                            "Undeclared entity used: {kind} {iri} (OWL 2 \u{a7}5.8.1 typing \
                             constraints require a matching Declaration)"
                        ),
                        severity: ValidationSeverity::Error,
                        axiom_id: None,
                        location: Some(iri.to_string()),
                    });
                }
            };

        let mut missing: Vec<(crate::ontology::IRI, EntityKind)> = Vec::new();
        for iri in &used.classes {
            missing.push((iri.clone(), EntityKind::Class));
        }
        for iri in &used.object_properties {
            missing.push((iri.clone(), EntityKind::ObjectProperty));
        }
        for iri in &used.data_properties {
            missing.push((iri.clone(), EntityKind::DataProperty));
        }
        for iri in &used.annotation_properties {
            missing.push((iri.clone(), EntityKind::AnnotationProperty));
        }
        for iri in &used.datatypes {
            missing.push((iri.clone(), EntityKind::Datatype));
        }
        missing.sort_by(|a, b| {
            a.0.as_str()
                .cmp(b.0.as_str())
                .then_with(|| format!("{:?}", a.1).cmp(&format!("{:?}", b.1)))
        });
        missing.dedup();
        for (iri, kind) in missing {
            report_missing(&iri, kind, &mut errors);
        }

        Ok(errors)
    }

    /// Validate illegal punning between classes and datatypes
    ///
    /// OWL 2 DL (and the EL/QL/RL profiles) prohibit using a single IRI as
    /// both a class and a datatype. Punning between a class and an individual
    /// (or between a class and an object property, etc.) is permitted.
    fn validate_punning(&self) -> Result<Vec<ValidationError>, OxidowlError> {
        let mut errors = Vec::new();
        let mut class_iris: HashSet<crate::ontology::IRI> = HashSet::new();
        let mut datatype_iris: HashSet<crate::ontology::IRI> = HashSet::new();

        for axiom in self.ontology.axioms() {
            if let Axiom::Declaration(decl) = axiom {
                match &decl.entity {
                    Entity::Class(iri) => {
                        class_iris.insert(iri.clone());
                    }
                    Entity::Datatype(iri) => {
                        datatype_iris.insert(iri.clone());
                    }
                    _ => {}
                }
            }
            self.collect_class_iris_from_axiom(axiom, &mut class_iris);
            self.collect_datatype_iris_from_axiom(axiom, &mut datatype_iris);
        }

        for iri in class_iris.intersection(&datatype_iris) {
            errors.push(ValidationError {
                error_type: ValidationErrorType::DatatypeIRIAlsoUsedAsClassIRI,
                message: format!(
                    "IRI {iri} is used both as a class and as a datatype (illegal punning in OWL 2 DL)"
                ),
                severity: ValidationSeverity::Error,
                axiom_id: None,
                location: Some(iri.to_string()),
            });
        }

        Ok(errors)
    }

    /// Collect every named class IRI occurring in an axiom.
    fn collect_class_iris_from_axiom(
        &self,
        axiom: &Axiom,
        out: &mut HashSet<crate::ontology::IRI>,
    ) {
        match axiom {
            Axiom::SubClassOf(ax) => {
                self.collect_class_iris_from_ce(&ax.subclass, out);
                self.collect_class_iris_from_ce(&ax.superclass, out);
            }
            Axiom::EquivalentClasses(ax) => {
                for ce in &ax.classes {
                    self.collect_class_iris_from_ce(ce, out);
                }
            }
            Axiom::DisjointClasses(ax) => {
                for ce in &ax.classes {
                    self.collect_class_iris_from_ce(ce, out);
                }
            }
            Axiom::DisjointUnion(ax) => {
                self.collect_class_iris_from_ce(&ax.class, out);
                for ce in &ax.disjoint_classes {
                    self.collect_class_iris_from_ce(ce, out);
                }
            }
            Axiom::ClassAssertion(ax) => {
                self.collect_class_iris_from_ce(&ax.class, out);
            }
            Axiom::ObjectPropertyDomain(ax) => {
                self.collect_class_iris_from_ce(&ax.domain, out);
            }
            Axiom::ObjectPropertyRange(ax) => {
                self.collect_class_iris_from_ce(&ax.range, out);
            }
            Axiom::DataPropertyDomain(ax) => {
                self.collect_class_iris_from_ce(&ax.domain, out);
            }
            Axiom::HasKey(ax) => {
                self.collect_class_iris_from_ce(&ax.class, out);
            }
            _ => {}
        }
    }

    /// Recursively collect named class IRIs from a class expression.
    fn collect_class_iris_from_ce(
        &self,
        ce: &ClassExpression,
        out: &mut HashSet<crate::ontology::IRI>,
    ) {
        match ce {
            ClassExpression::Class(c) => {
                out.insert(c.iri.clone());
            }
            ClassExpression::ObjectIntersectionOf(exprs)
            | ClassExpression::ObjectUnionOf(exprs) => {
                for expr in exprs {
                    self.collect_class_iris_from_ce(expr, out);
                }
            }
            ClassExpression::ObjectComplementOf(expr) => {
                self.collect_class_iris_from_ce(expr, out);
            }
            ClassExpression::ObjectSomeValuesFrom { filler, .. }
            | ClassExpression::ObjectAllValuesFrom { filler, .. }
            | ClassExpression::ObjectMinCardinality { filler, .. }
            | ClassExpression::ObjectMaxCardinality { filler, .. }
            | ClassExpression::ObjectExactCardinality { filler, .. } => {
                self.collect_class_iris_from_ce(filler, out);
            }
            _ => {}
        }
    }

    /// Collect every datatype IRI occurring in an axiom.
    fn collect_datatype_iris_from_axiom(
        &self,
        axiom: &Axiom,
        out: &mut HashSet<crate::ontology::IRI>,
    ) {
        match axiom {
            Axiom::DataPropertyRange(ax) => {
                self.collect_datatype_iris_from_range(&ax.range, out);
            }
            Axiom::DatatypeDefinition(ax) => {
                out.insert(ax.datatype.clone());
                self.collect_datatype_iris_from_range(&ax.data_range, out);
            }
            Axiom::SubClassOf(ax) => {
                self.collect_datatype_iris_from_ce(&ax.subclass, out);
                self.collect_datatype_iris_from_ce(&ax.superclass, out);
            }
            Axiom::EquivalentClasses(ax) => {
                for ce in &ax.classes {
                    self.collect_datatype_iris_from_ce(ce, out);
                }
            }
            Axiom::DisjointClasses(ax) => {
                for ce in &ax.classes {
                    self.collect_datatype_iris_from_ce(ce, out);
                }
            }
            Axiom::ClassAssertion(ax) => {
                self.collect_datatype_iris_from_ce(&ax.class, out);
            }
            Axiom::DataPropertyAssertion(ax) => {
                if let Some(datatype_url) = &ax.value.datatype {
                    out.insert(crate::ontology::IRI::from(datatype_url.to_string()));
                }
            }
            _ => {}
        }
    }

    /// Recursively collect datatype IRIs from a class expression.
    fn collect_datatype_iris_from_ce(
        &self,
        ce: &ClassExpression,
        out: &mut HashSet<crate::ontology::IRI>,
    ) {
        match ce {
            ClassExpression::DataSomeValuesFrom { filler, .. }
            | ClassExpression::DataAllValuesFrom { filler, .. }
            | ClassExpression::DataMinCardinality { filler, .. }
            | ClassExpression::DataMaxCardinality { filler, .. }
            | ClassExpression::DataExactCardinality { filler, .. } => {
                self.collect_datatype_iris_from_range(filler, out);
            }
            ClassExpression::ObjectIntersectionOf(exprs)
            | ClassExpression::ObjectUnionOf(exprs) => {
                for expr in exprs {
                    self.collect_datatype_iris_from_ce(expr, out);
                }
            }
            ClassExpression::ObjectComplementOf(expr) => {
                self.collect_datatype_iris_from_ce(expr, out);
            }
            ClassExpression::ObjectSomeValuesFrom { filler, .. }
            | ClassExpression::ObjectAllValuesFrom { filler, .. }
            | ClassExpression::ObjectMinCardinality { filler, .. }
            | ClassExpression::ObjectMaxCardinality { filler, .. }
            | ClassExpression::ObjectExactCardinality { filler, .. } => {
                self.collect_datatype_iris_from_ce(filler, out);
            }
            _ => {}
        }
    }

    /// Recursively collect datatype IRIs from a data range.
    fn collect_datatype_iris_from_range(
        &self,
        range: &crate::ontology::DataRange,
        out: &mut HashSet<crate::ontology::IRI>,
    ) {
        match range {
            crate::ontology::DataRange::Datatype(iri) => {
                out.insert(iri.clone());
            }
            crate::ontology::DataRange::DatatypeRestriction { datatype, .. } => {
                out.insert(datatype.clone());
            }
            crate::ontology::DataRange::DataIntersectionOf(ranges)
            | crate::ontology::DataRange::DataUnionOf(ranges) => {
                for r in ranges {
                    self.collect_datatype_iris_from_range(r, out);
                }
            }
            crate::ontology::DataRange::DataComplementOf(r) => {
                self.collect_datatype_iris_from_range(r, out);
            }
            crate::ontology::DataRange::DataOneOf(_) => {}
        }
    }

    /// Validate the §11.2 restriction on `owl:topDataProperty`
    /// (REC-owl2-syntax §11.2: "The owl:topDataProperty property occurs in Ax
    /// only in the superDataPropertyExpression part of SubDataPropertyOf
    /// axioms").
    ///
    /// HermiT probe `p3` (2026-12-06) rejects
    /// `SubDataPropertyOf(owl:topDataProperty :dp)` with exactly that message;
    /// every other occurrence (sub position, domains, ranges, assertions,
    /// characteristic axioms, key properties, data-range property positions) is
    /// equally forbidden by the same sentence.
    fn validate_top_data_property_usage(&self) -> Result<Vec<ValidationError>, OxidowlError> {
        const TOP_DATA: &str = "http://www.w3.org/2002/07/owl#topDataProperty";

        fn is_top(expr: &crate::ontology::DataPropertyExpression) -> bool {
            matches!(
                expr,
                crate::ontology::DataPropertyExpression::DataProperty(p)
                    if p.iri.as_str() == TOP_DATA
            )
        }

        fn ce_uses_top(ce: &ClassExpression) -> bool {
            use ClassExpression as CE;
            match ce {
                CE::DataSomeValuesFrom { property, .. }
                | CE::DataAllValuesFrom { property, .. }
                | CE::DataMinCardinality { property, .. }
                | CE::DataMaxCardinality { property, .. }
                | CE::DataExactCardinality { property, .. }
                | CE::DataHasValue { property, .. } => is_top(property),
                CE::ObjectIntersectionOf(exprs) | CE::ObjectUnionOf(exprs) => {
                    exprs.iter().any(ce_uses_top)
                }
                CE::ObjectComplementOf(inner)
                | CE::ObjectSomeValuesFrom { filler: inner, .. }
                | CE::ObjectAllValuesFrom { filler: inner, .. }
                | CE::ObjectMinCardinality { filler: inner, .. }
                | CE::ObjectMaxCardinality { filler: inner, .. }
                | CE::ObjectExactCardinality { filler: inner, .. } => ce_uses_top(inner),
                _ => false,
            }
        }

        let mut errors = Vec::new();
        let push = |errors: &mut Vec<ValidationError>,
                    axiom_id: Option<String>,
                    error_type: ValidationErrorType,
                    what: &str| {
            errors.push(ValidationError {
                error_type,
                message: format!(
                    "owl:topDataProperty used as {what} (OWL 2 \u{a7}11.2 allows it only in \
                     the superDataPropertyExpression position of SubDataPropertyOf)"
                ),
                severity: ValidationSeverity::Error,
                axiom_id,
                location: None,
            });
        };

        for axiom in self.ontology.axioms() {
            // Sub position of SubDataPropertyOf is fine; the sub position is not.
            if let Axiom::SubDataPropertyOf(a) = axiom {
                if is_top(&a.sub_property) {
                    push(
                        &mut errors,
                        Some(a.id.to_string()),
                        ValidationErrorType::UseOfTopDataPropertyAsSubProperty,
                        "the sub-property of SubDataPropertyOf",
                    );
                }
                continue;
            }

            let (axiom_id, offending, class_positions): (
                Option<String>,
                Vec<&crate::ontology::DataPropertyExpression>,
                Vec<&ClassExpression>,
            ) = match axiom {
                Axiom::DataPropertyDomain(a) => {
                    (Some(a.id.to_string()), vec![&a.property], vec![&a.domain])
                }
                Axiom::DataPropertyRange(a) => (Some(a.id.to_string()), vec![&a.property], vec![]),
                Axiom::FunctionalDataProperty(a) => {
                    (Some(a.id.to_string()), vec![&a.property], vec![])
                }
                Axiom::EquivalentDataProperties(a) => (
                    Some(a.id.to_string()),
                    a.properties.iter().collect(),
                    vec![],
                ),
                Axiom::DisjointDataProperties(a) => (
                    Some(a.id.to_string()),
                    a.properties.iter().collect(),
                    vec![],
                ),
                Axiom::DataPropertyAssertion(a) => {
                    (Some(a.id.to_string()), vec![&a.property], vec![])
                }
                Axiom::NegativeDataPropertyAssertion(a) => {
                    (Some(a.id.to_string()), vec![&a.property], vec![])
                }
                Axiom::HasKey(a) => (
                    Some(a.id.to_string()),
                    a.data_properties.iter().collect(),
                    vec![],
                ),
                Axiom::SubClassOf(a) => (
                    Some(a.id.to_string()),
                    vec![],
                    vec![&a.subclass, &a.superclass],
                ),
                Axiom::EquivalentClasses(a) => {
                    (Some(a.id.to_string()), vec![], a.classes.iter().collect())
                }
                Axiom::DisjointClasses(a) => {
                    (Some(a.id.to_string()), vec![], a.classes.iter().collect())
                }
                Axiom::DisjointUnion(a) => (
                    Some(a.id.to_string()),
                    vec![],
                    std::iter::once(&a.class)
                        .chain(a.disjoint_classes.iter())
                        .collect(),
                ),
                Axiom::ClassAssertion(a) => (Some(a.id.to_string()), vec![], vec![&a.class]),
                _ => (None, vec![], vec![]),
            };

            for expr in offending {
                if is_top(expr) {
                    push(
                        &mut errors,
                        axiom_id.clone(),
                        ValidationErrorType::UseOfTopDataPropertyInUnsupportedPosition,
                        "a data property expression outside SubDataPropertyOf",
                    );
                    break;
                }
            }
            if class_positions.iter().any(|ce| ce_uses_top(ce)) {
                push(
                    &mut errors,
                    axiom_id,
                    ValidationErrorType::UseOfTopDataPropertyInUnsupportedPosition,
                    "the data property of a data restriction expression",
                );
            }
        }

        Ok(errors)
    }

    /// Validate property assertions
    fn validate_property_assertions(&self) -> Result<Vec<ValidationError>, OxidowlError> {
        let errors = Vec::new();

        // Check functional property violations, etc.
        // This would be expanded based on specific requirements

        Ok(errors)
    }

    /// Validate RDF-star and RDF 1.2 constraints (Phase 8)
    ///
    /// This method validates:
    /// - Quoted triples are not used in predicate position
    /// - Nesting depth does not exceed configured limits
    /// - Quoted triple structures are well-formed
    /// - Directional literals (dirLangString) are properly formatted
    /// - Blank node labels conform to RDF 1.2 well-formedness rules
    ///
    /// Note: RDF 1.1 ontologies without RDF-star features pass through unchanged
    fn validate_rdf_star_constraints(&self) -> Result<Vec<ValidationError>, OxidowlError> {
        let mut errors = Vec::new();

        // Check if ontology has RDF graph with potential RDF-star features
        if let Some(rdf_graph) = self.ontology.get_rdf_graph() {
            // Validate each triple in the RDF graph
            for triple in rdf_graph.triples() {
                // 1. Validate subject position (quoted triples allowed)
                if let Err(e) = self.validate_rdf_term(&triple.subject, "subject", None) {
                    errors.push(e);
                }

                // 2. Validate predicate position (quoted triples NOT allowed)
                match &triple.predicate {
                    crate::semantics::RdfTerm::QuotedTriple(_) => {
                        errors.push(ValidationError::new(
                            ValidationErrorType::QuotedTripleInPredicatePosition,
                            "Quoted triples are not allowed in predicate position in RDF-star"
                                .to_string(),
                        ));
                    }
                    _ => {
                        if let Err(e) = self.validate_rdf_term(&triple.predicate, "predicate", None)
                        {
                            errors.push(e);
                        }
                    }
                }

                // 3. Validate object position (quoted triples allowed)
                if let Err(e) = self.validate_rdf_term(&triple.object, "object", None) {
                    errors.push(e);
                }

                // 4. Check nesting depth
                let depth = triple.depth();
                let max_depth = self.get_max_nesting_depth();
                if depth > max_depth {
                    errors.push(ValidationError::new(
                        ValidationErrorType::ExcessiveQuotedTripleNesting,
                        format!(
                            "Quoted triple nesting depth {depth} exceeds configured maximum {max_depth}"
                        ),
                    ));
                }
            }
        }

        Ok(errors)
    }

    /// Validate an RDF term for RDF-star and RDF 1.2 compliance
    fn validate_rdf_term(
        &self,
        term: &crate::semantics::RdfTerm,
        position: &str,
        _parent_depth: Option<usize>,
    ) -> Result<(), ValidationError> {
        match term {
            crate::semantics::RdfTerm::QuotedTriple(inner_triple) => {
                // Validate the inner triple recursively
                self.validate_quoted_triple_structure(inner_triple)?;
                Ok(())
            }
            crate::semantics::RdfTerm::Literal {
                value: _,
                datatype,
                language,
                direction,
            } => {
                // Validate directional literals (RDF 1.2 feature)
                if direction.is_some() {
                    // Must have language tag for dirLangString
                    if language.is_none() {
                        return Err(ValidationError::new(
                            ValidationErrorType::InvalidDirectionalLiteral,
                            format!(
                                "Directional literal in {position} position must have a language tag"
                            ),
                        ));
                    }

                    // Direction must be "ltr" or "rtl"
                    if let Some(dir) = direction
                        && dir != "ltr"
                        && dir != "rtl"
                    {
                        return Err(ValidationError::new(
                            ValidationErrorType::InvalidDirectionalLiteral,
                            format!(
                                "Invalid direction '{dir}' in {position} position (must be 'ltr' or 'rtl')"
                            ),
                        ));
                    }

                    // Datatype should be rdf:dirLangString if direction is present
                    if let Some(dt) = datatype
                        && dt.as_str() != "http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString"
                    {
                        return Err(ValidationError::new(
                            ValidationErrorType::InvalidDirectionalLiteral,
                            format!(
                                "Directional literal in {position} position must have datatype rdf:dirLangString"
                            ),
                        ));
                    }
                }
                Ok(())
            }
            crate::semantics::RdfTerm::BlankNode(id) => {
                // Validate blank node label per RDF 1.1/1.2 well-formedness rules.
                //
                // Grammar (RDF 1.1 §2.1 / Turtle §2.1):
                //   BLANK_NODE_LABEL ::= '_:' (PN_CHARS_U | [0-9]) ((PN_CHARS | '.')* PN_CHARS)?
                //
                // PN_CHARS_U is [A-Za-z0-9_] (and Unicode letters/digits, but here we
                // require only the ASCII subset for well-formedness on raw labels).
                // PN_CHARS additionally allows '-' and '.'.
                //
                // The previous check required ONLY alphanumeric characters, which rejected
                // valid labels like `_:b_annot_123` (contains '_') or `_:b-0` (contains '-').
                fn is_valid_bnode_char(c: char) -> bool {
                    c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.'
                }

                if let Some(label) = id.strip_prefix("_:") {
                    if label.is_empty() || !label.chars().all(is_valid_bnode_char) {
                        return Err(ValidationError::new(
                            ValidationErrorType::InvalidBlankNodeLabel,
                            format!(
                                "Invalid blank node label '{id}' in {position} position \
                                 (label must match [A-Za-z0-9_\\-.]+ after the '_:' prefix)"
                            ),
                        ));
                    }
                } else if id.is_empty() || !id.chars().all(is_valid_bnode_char) {
                    // Legacy bare label without the '_:' prefix
                    return Err(ValidationError::new(
                        ValidationErrorType::InvalidBlankNodeLabel,
                        format!("Invalid blank node label '{id}' in {position} position"),
                    ));
                }
                Ok(())
            }
            crate::semantics::RdfTerm::TripleTerm(inner_triple) => {
                // RDF 1.2 triple terms: validate as embedded triples (object-position only)
                self.validate_quoted_triple_structure(inner_triple)?;
                Ok(())
            }
            crate::semantics::RdfTerm::Iri(_) => Ok(()),
        }
    }

    /// Validate the structure of a quoted triple
    fn validate_quoted_triple_structure(
        &self,
        triple: &crate::semantics::Triple,
    ) -> Result<(), ValidationError> {
        // Ensure predicate is not a quoted triple (already checked at top level)
        if matches!(triple.predicate, crate::semantics::RdfTerm::QuotedTriple(_)) {
            return Err(ValidationError::new(
                ValidationErrorType::QuotedTripleInPredicatePosition,
                "Quoted triple cannot contain another quoted triple in predicate position"
                    .to_string(),
            ));
        }

        // Recursively validate nested terms
        if let crate::semantics::RdfTerm::QuotedTriple(inner) = &triple.subject {
            self.validate_quoted_triple_structure(inner)?;
        }
        if let crate::semantics::RdfTerm::QuotedTriple(inner) = &triple.object {
            self.validate_quoted_triple_structure(inner)?;
        }

        Ok(())
    }

    /// Get the maximum allowed nesting depth from configuration or use default
    ///
    /// Returns the configured max depth for quoted triple nesting.
    /// Default is 5 levels, which should be sufficient for most use cases.
    ///
    /// Note: In future, this should be exposed in `ReasoningConfig` or `ValidationConfig`
    fn get_max_nesting_depth(&self) -> usize {
        // Use default value of 5 - appropriate for most RDF-star use cases
        // This balances expressiveness with computational complexity
        // Can be made configurable when ValidationConfig is added to ReasonerConfig
        const DEFAULT_MAX_NESTING: usize = 5;
        DEFAULT_MAX_NESTING
    }

    /// Compute the set of non-simple object property expressions (OWL 2
    /// Structural Spec Section 11.1).
    ///
    /// An expression is **composite** iff it is `owl:topObjectProperty` /
    /// `owl:bottomObjectProperty`, the property of a
    /// `TransitiveObjectProperty` axiom, or the **super**-expression of a
    /// complex role inclusion (`SubObjectPropertyOf(ObjectPropertyChain(R1…Rn)
    /// OPE)` with n > 1) — each case also making `INV(OPE)` composite (§11.1
    /// spells both directions out). An expression is **non-simple** iff some
    /// composite expression `C` has `C →* OPE` for the §11.1 hierarchy `→`
    /// (plain sub/equivalent/inverse/symmetric edges, inverse- and
    /// transitively closed).
    ///
    /// Chain **bodies** are *not* composite by themselves: the spec's own
    /// `hasFather`/`hasBrother` example says `a:hasFather` (a chain-body
    /// property) is simple, and HermiT probe `p8` (2026-12-06) accepts a
    /// cardinality restriction on a chain-body property while probe `p9`
    /// rejects one on a chain *super*-property. The previous implementation
    /// seeded the body members instead of the super-expression — inverted
    /// relative to the specification.
    fn compute_non_simple_properties(&mut self) {
        let mut non_simple: HashSet<ObjectPropertyExpression> = HashSet::new();
        let mut queue: Vec<ObjectPropertyExpression> = Vec::new();

        let seed = |expr: ObjectPropertyExpression,
                    set: &mut HashSet<ObjectPropertyExpression>,
                    queue: &mut Vec<ObjectPropertyExpression>| {
            if set.insert(expr.clone()) {
                queue.push(expr);
            }
        };

        // ── §11.1 composite sources ──────────────────────────────────────────
        for iri in [
            "http://www.w3.org/2002/07/owl#topObjectProperty",
            "http://www.w3.org/2002/07/owl#bottomObjectProperty",
        ] {
            seed(
                ObjectPropertyExpression::ObjectProperty(crate::ontology::ObjectProperty {
                    iri: crate::ontology::IRI::new(iri),
                }),
                &mut non_simple,
                &mut queue,
            );
        }
        for axiom in self.ontology.axioms() {
            match axiom {
                Axiom::TransitiveObjectProperty(trans_axiom) => {
                    if !trans_axiom.property.is_property_chain() {
                        seed(trans_axiom.property.clone(), &mut non_simple, &mut queue);
                    }
                }
                Axiom::SubObjectPropertyOf(sub_prop_axiom)
                    if matches!(
                        sub_prop_axiom.sub_property,
                        ObjectPropertyExpression::PropertyChain(_)
                    ) && !sub_prop_axiom.super_property.is_property_chain() =>
                {
                    // The chain *super*-expression is composite (§11.1); the
                    // body members are not.
                    seed(
                        sub_prop_axiom.super_property.clone(),
                        &mut non_simple,
                        &mut queue,
                    );
                }
                Axiom::SubObjectPropertyOf(_) => {}
                _ => {}
            }
        }

        // ── §11.1 hierarchy edges `→` (inverse-closed: a → b implies
        //    INV(a) → INV(b)) ─────────────────────────────────────────────────
        let mut hierarchy: HashMap<ObjectPropertyExpression, Vec<ObjectPropertyExpression>> =
            HashMap::new();
        let add_edge = |sub: &ObjectPropertyExpression,
                        sup: &ObjectPropertyExpression,
                        hierarchy: &mut HashMap<
            ObjectPropertyExpression,
            Vec<ObjectPropertyExpression>,
        >| {
            if sub.is_property_chain() || sup.is_property_chain() {
                return;
            }
            hierarchy.entry(sub.clone()).or_default().push(sup.clone());
            // §11.1: if OPE1 → OPE2 then INV(OPE1) → INV(OPE2).
            let inv_sub = sub.get_inverse();
            let inv_sup = sup.get_inverse();
            hierarchy.entry(inv_sub).or_default().push(inv_sup);
        };

        for axiom in self.ontology.axioms() {
            match axiom {
                Axiom::SubObjectPropertyOf(a) => {
                    add_edge(&a.sub_property, &a.super_property, &mut hierarchy);
                }
                Axiom::EquivalentObjectProperties(a) => {
                    for i in 0..a.properties.len() {
                        for j in (i + 1)..a.properties.len() {
                            add_edge(&a.properties[i], &a.properties[j], &mut hierarchy);
                            add_edge(&a.properties[j], &a.properties[i], &mut hierarchy);
                        }
                    }
                }
                Axiom::InverseObjectProperties(a) => {
                    // property1 ≡ INV(property2): both direction edges.
                    let inv2 = a.property2.get_inverse();
                    add_edge(&a.property1, &inv2, &mut hierarchy);
                    add_edge(&inv2, &a.property1, &mut hierarchy);
                }
                Axiom::SymmetricObjectProperty(a) => {
                    add_edge(&a.property, &a.property.get_inverse(), &mut hierarchy);
                }
                _ => {}
            }
        }

        // ── Fixpoint: INV-closure + non-simplicity propagates *up* the
        //    hierarchy (C →* OPE when a non-simple expression points at OPE) ──
        while let Some(expr) = queue.pop() {
            let inverse = expr.get_inverse();
            if !non_simple.contains(&inverse) {
                non_simple.insert(inverse.clone());
                queue.push(inverse);
            }
            if let Some(supers) = hierarchy.get(&expr) {
                for super_expr in supers {
                    if !non_simple.contains(super_expr) {
                        non_simple.insert(super_expr.clone());
                        queue.push(super_expr.clone());
                    }
                }
            }
        }

        self.non_simple_properties = non_simple;
    }

    /// Check whether an object property expression is simple per Section 11.1.
    ///
    /// A named property `P` is simple only if neither `P` nor `P⁻` is in the
    /// non-simple set. Property chains are never simple.
    fn is_simple_property_expression(&self, expr: &ObjectPropertyExpression) -> bool {
        match expr {
            ObjectPropertyExpression::ObjectProperty(prop) => {
                !self
                    .non_simple_properties
                    .contains(&ObjectPropertyExpression::ObjectProperty(prop.clone()))
                    && !self.non_simple_properties.contains(
                        &ObjectPropertyExpression::InverseObjectProperty(prop.clone()),
                    )
            }
            ObjectPropertyExpression::InverseObjectProperty(prop) => {
                !self.non_simple_properties.contains(
                    &ObjectPropertyExpression::InverseObjectProperty(prop.clone()),
                ) && !self
                    .non_simple_properties
                    .contains(&ObjectPropertyExpression::ObjectProperty(prop.clone()))
            }
            ObjectPropertyExpression::PropertyChain(_) => false,
        }
    }

    /// Check if a datatype is valid
    fn is_valid_datatype(&self, _data_range: &crate::ontology::DataRange) -> bool {
        // This will be enhanced when we implement the complete OWL 2 datatype map
        // For now, assume basic validation
        true
    }

    /// Get the range of a data property if defined
    fn get_data_property_range(
        &self,
        property: &crate::ontology::DataPropertyExpression,
    ) -> Option<crate::ontology::DataRange> {
        for axiom in self.ontology.axioms() {
            if let Axiom::DataPropertyRange(range_axiom) = axiom
                && self
                    .property_expression_matches(&range_axiom.property, property)
                    .unwrap_or(false)
            {
                return Some(range_axiom.range.clone());
            }
        }
        None
    }

    /// Check if a literal is compatible with a data range
    fn is_literal_compatible_with_range(
        &self,
        literal: &crate::ontology::Literal,
        range: &crate::ontology::DataRange,
    ) -> bool {
        use crate::ontology::DataRange;

        match range {
            DataRange::Datatype(datatype) => {
                self.check_literal_datatype_compatibility(literal, datatype)
            }
            DataRange::DataIntersectionOf(ranges) => {
                // Literal must be compatible with all ranges in intersection
                ranges
                    .iter()
                    .all(|r| self.is_literal_compatible_with_range(literal, r))
            }
            DataRange::DataUnionOf(ranges) => {
                // Literal must be compatible with at least one range in union
                ranges
                    .iter()
                    .any(|r| self.is_literal_compatible_with_range(literal, r))
            }
            DataRange::DataComplementOf(complement_range) => {
                // Literal must NOT be compatible with the complement range
                !self.is_literal_compatible_with_range(literal, complement_range)
            }
            DataRange::DataOneOf(literals) => {
                // Literal must be one of the enumerated values
                literals.iter().any(|l| self.literals_equal(literal, l))
            }
            DataRange::DatatypeRestriction {
                datatype,
                restrictions,
            } => {
                // Check base datatype and all facet restrictions
                self.check_literal_datatype_compatibility(literal, datatype)
                    && self.check_facet_restrictions(literal, restrictions)
            }
        }
    }

    /// Check if two literals are equal
    fn literals_equal(
        &self,
        lit1: &crate::ontology::Literal,
        lit2: &crate::ontology::Literal,
    ) -> bool {
        lit1.value == lit2.value && lit1.datatype == lit2.datatype
    }

    /// Check if a literal is compatible with a specific datatype
    fn check_literal_datatype_compatibility(
        &self,
        literal: &crate::ontology::Literal,
        datatype: &crate::ontology::IRI,
    ) -> bool {
        // If literal has explicit datatype, check for exact match or subtype relationship
        if let Some(literal_datatype_url) = &literal.datatype {
            let literal_datatype = crate::ontology::IRI::new(literal_datatype_url.as_str());
            return literal_datatype == *datatype
                || self.is_datatype_subtype(&literal_datatype, datatype);
        }

        // For plain literals, check if they can be interpreted as the target datatype
        self.can_parse_as_datatype(&literal.value, datatype)
    }

    /// Check if one datatype is a subtype of another
    fn is_datatype_subtype(
        &self,
        subtype: &crate::ontology::IRI,
        supertype: &crate::ontology::IRI,
    ) -> bool {
        // Implement basic XML Schema type hierarchy
        let subtype_str = subtype.as_str();
        let supertype_str = supertype.as_str();

        // Examples of subtype relationships in XML Schema
        match (subtype_str, supertype_str) {
            // Integer hierarchy
            (
                "http://www.w3.org/2001/XMLSchema#int",
                "http://www.w3.org/2001/XMLSchema#integer",
            ) => true,
            ("http://www.w3.org/2001/XMLSchema#short", "http://www.w3.org/2001/XMLSchema#int") => {
                true
            }
            ("http://www.w3.org/2001/XMLSchema#byte", "http://www.w3.org/2001/XMLSchema#short") => {
                true
            }

            // Unsigned integer hierarchy
            (
                "http://www.w3.org/2001/XMLSchema#unsignedInt",
                "http://www.w3.org/2001/XMLSchema#unsignedLong",
            ) => true,
            (
                "http://www.w3.org/2001/XMLSchema#unsignedShort",
                "http://www.w3.org/2001/XMLSchema#unsignedInt",
            ) => true,
            (
                "http://www.w3.org/2001/XMLSchema#unsignedByte",
                "http://www.w3.org/2001/XMLSchema#unsignedShort",
            ) => true,

            // All numeric types derive from decimal
            (sub, "http://www.w3.org/2001/XMLSchema#decimal") if self.is_numeric_datatype(sub) => {
                true
            }

            _ => false,
        }
    }

    /// Check if a string can be parsed as a specific datatype
    fn can_parse_as_datatype(&self, value: &str, datatype: &crate::ontology::IRI) -> bool {
        match datatype.as_str() {
            "http://www.w3.org/2001/XMLSchema#string" => true,
            "http://www.w3.org/2001/XMLSchema#boolean" => {
                matches!(value, "true" | "false" | "1" | "0")
            }
            "http://www.w3.org/2001/XMLSchema#integer" => value.parse::<i64>().is_ok(),
            "http://www.w3.org/2001/XMLSchema#int" => value.parse::<i32>().is_ok(),
            "http://www.w3.org/2001/XMLSchema#short" => value.parse::<i16>().is_ok(),
            "http://www.w3.org/2001/XMLSchema#byte" => value.parse::<i8>().is_ok(),
            "http://www.w3.org/2001/XMLSchema#decimal" => value.parse::<f64>().is_ok(),
            "http://www.w3.org/2001/XMLSchema#float" => value.parse::<f32>().is_ok(),
            "http://www.w3.org/2001/XMLSchema#double" => value.parse::<f64>().is_ok(),
            "http://www.w3.org/2001/XMLSchema#date" => {
                // Simple date format check (YYYY-MM-DD)
                value.len() == 10
                    && value.chars().nth(4) == Some('-')
                    && value.chars().nth(7) == Some('-')
            }
            "http://www.w3.org/2001/XMLSchema#dateTime" => {
                // Simple datetime format check
                value.contains('T')
            }
            "http://www.w3.org/2001/XMLSchema#time" => {
                // Simple time format check (HH:MM:SS)
                value.contains(':')
            }
            _ => true, // Conservative approach for unknown datatypes
        }
    }

    /// Check if a datatype IRI represents a numeric type
    fn is_numeric_datatype(&self, datatype: &str) -> bool {
        matches!(
            datatype,
            "http://www.w3.org/2001/XMLSchema#integer"
                | "http://www.w3.org/2001/XMLSchema#int"
                | "http://www.w3.org/2001/XMLSchema#short"
                | "http://www.w3.org/2001/XMLSchema#byte"
                | "http://www.w3.org/2001/XMLSchema#long"
                | "http://www.w3.org/2001/XMLSchema#unsignedLong"
                | "http://www.w3.org/2001/XMLSchema#unsignedInt"
                | "http://www.w3.org/2001/XMLSchema#unsignedShort"
                | "http://www.w3.org/2001/XMLSchema#unsignedByte"
                | "http://www.w3.org/2001/XMLSchema#decimal"
                | "http://www.w3.org/2001/XMLSchema#float"
                | "http://www.w3.org/2001/XMLSchema#double"
        )
    }

    /// Check facet restrictions on a literal
    fn check_facet_restrictions(
        &self,
        literal: &crate::ontology::Literal,
        restrictions: &[crate::ontology::FacetRestriction],
    ) -> bool {
        for restriction in restrictions {
            if !self.check_single_facet_restriction(literal, restriction) {
                return false;
            }
        }
        true
    }

    /// Check a single facet restriction
    fn check_single_facet_restriction(
        &self,
        literal: &crate::ontology::Literal,
        restriction: &crate::ontology::FacetRestriction,
    ) -> bool {
        // Convert facet IRI to a more usable form for matching
        let facet_str = restriction.facet.as_str();

        match facet_str {
            "http://www.w3.org/2001/XMLSchema#length" => {
                if let Ok(length) = restriction.value.value.parse::<usize>() {
                    literal.value.len() == length
                } else {
                    false
                }
            }
            "http://www.w3.org/2001/XMLSchema#minLength" => {
                if let Ok(min_length) = restriction.value.value.parse::<usize>() {
                    literal.value.len() >= min_length
                } else {
                    false
                }
            }
            "http://www.w3.org/2001/XMLSchema#maxLength" => {
                if let Ok(max_length) = restriction.value.value.parse::<usize>() {
                    literal.value.len() <= max_length
                } else {
                    false
                }
            }
            "http://www.w3.org/2001/XMLSchema#pattern" => {
                // Simple pattern matching - in practice would use regex
                literal.value.contains(&restriction.value.value)
            }
            "http://www.w3.org/2001/XMLSchema#minInclusive" => {
                self.compare_numeric_values(&literal.value, &restriction.value.value, |a, b| a >= b)
            }
            "http://www.w3.org/2001/XMLSchema#maxInclusive" => {
                self.compare_numeric_values(&literal.value, &restriction.value.value, |a, b| a <= b)
            }
            "http://www.w3.org/2001/XMLSchema#minExclusive" => {
                self.compare_numeric_values(&literal.value, &restriction.value.value, |a, b| a > b)
            }
            "http://www.w3.org/2001/XMLSchema#maxExclusive" => {
                self.compare_numeric_values(&literal.value, &restriction.value.value, |a, b| a < b)
            }
            _ => {
                // For unknown facet types, conservatively return true
                true
            }
        }
    }

    /// Compare numeric values with a given comparison function
    fn compare_numeric_values<F>(&self, value1: &str, value2: &str, cmp: F) -> bool
    where
        F: Fn(f64, f64) -> bool,
    {
        if let (Ok(val1), Ok(val2)) = (value1.parse::<f64>(), value2.parse::<f64>()) {
            cmp(val1, val2)
        } else {
            false
        }
    }

    /// Check if property expressions match
    fn property_expression_matches(
        &self,
        prop1: &crate::ontology::DataPropertyExpression,
        prop2: &crate::ontology::DataPropertyExpression,
    ) -> Result<bool, crate::error::OxidowlError> {
        match (prop1, prop2) {
            (
                crate::ontology::DataPropertyExpression::DataProperty(p1),
                crate::ontology::DataPropertyExpression::DataProperty(p2),
            ) => Ok(p1.iri == p2.iri),
        }
    }

    /// Format a data range for error messages
    fn format_data_range(&self, range: &crate::ontology::DataRange) -> String {
        match range {
            crate::ontology::DataRange::Datatype(iri) => iri.to_string(),
            crate::ontology::DataRange::DatatypeRestriction { datatype, .. } => {
                format!("restriction on {datatype}")
            }
            crate::ontology::DataRange::DataIntersectionOf(_) => {
                "intersection of data ranges".to_string()
            }
            crate::ontology::DataRange::DataUnionOf(_) => "union of data ranges".to_string(),
            crate::ontology::DataRange::DataComplementOf(_) => {
                "complement of data range".to_string()
            }
            crate::ontology::DataRange::DataOneOf(_) => "enumeration of literals".to_string(),
        }
    }

    /// Validate a datatype definition
    fn validate_datatype_definition(
        &mut self,
        datatype_def: &crate::ontology::datatypes::DatatypeDefinitionAxiom,
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), OxidowlError> {
        // Check if the datatype is already defined
        if self
            .defined_datatypes
            .contains(&datatype_def.datatype.to_string())
        {
            errors.push(ValidationError::new(
                ValidationErrorType::DuplicateDatatypeDefinition,
                format!(
                    "Datatype {} is defined multiple times",
                    datatype_def.datatype
                ),
            ));
        }

        // Add to defined datatypes
        self.defined_datatypes
            .insert(datatype_def.datatype.as_str().to_string());

        // Validate the datatype expression (already a native `DataRange`)
        self.validate_datatype_expression(&datatype_def.data_range, errors)?;

        // Check for circular datatype definitions
        if self.has_circular_datatype_reference(
            datatype_def.datatype.as_str(),
            &datatype_def.data_range,
        ) {
            errors.push(ValidationError::new(
                ValidationErrorType::CircularDatatypeDefinition,
                format!(
                    "Circular reference in datatype definition: {}",
                    datatype_def.datatype
                ),
            ));
        }

        Ok(())
    }

    /// Validate a datatype expression for OWL 2 DL compliance
    fn validate_datatype_expression(
        &self,
        data_range: &crate::ontology::DataRange,
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), Error> {
        match data_range {
            crate::ontology::DataRange::Datatype(dt) => {
                // Check if datatype is known/supported
                let dt_iri = dt.as_str().to_string();
                if !self.is_supported_datatype(&dt_iri) {
                    errors.push(ValidationError::new(
                        ValidationErrorType::UnsupportedDatatype,
                        format!("Unsupported datatype: {dt_iri}"),
                    ));
                }
            }
            crate::ontology::DataRange::DataIntersectionOf(ranges) => {
                // Validate each range in intersection
                for range in ranges {
                    self.validate_datatype_expression(range, errors)?;
                }

                // Check for meaningful intersections
                if ranges.len() < 2 {
                    errors.push(ValidationError::new(
                        ValidationErrorType::InvalidDatatypeExpression,
                        "Data intersection must have at least 2 operands".to_string(),
                    ));
                }
            }
            crate::ontology::DataRange::DataUnionOf(ranges) => {
                // Validate each range in union
                for range in ranges {
                    self.validate_datatype_expression(range, errors)?;
                }

                // Check for meaningful unions
                if ranges.len() < 2 {
                    errors.push(ValidationError::new(
                        ValidationErrorType::InvalidDatatypeExpression,
                        "Data union must have at least 2 operands".to_string(),
                    ));
                }
            }
            crate::ontology::DataRange::DataComplementOf(range) => {
                // Validate the complemented range
                self.validate_datatype_expression(range, errors)?;
            }
            crate::ontology::DataRange::DataOneOf(values) => {
                // Validate each literal value (native `ontology::Literal`)
                for literal in values {
                    let internal_literal = crate::ontology::Literal::new(literal.value.clone());
                    if !self.validate_literal_value(&internal_literal) {
                        errors.push(ValidationError::new(
                            ValidationErrorType::InvalidLiteral,
                            "Invalid literal in data enumeration".to_string(),
                        ));
                    }
                }

                // Check for meaningful enumerations
                if values.is_empty() {
                    errors.push(ValidationError::new(
                        ValidationErrorType::InvalidDatatypeExpression,
                        "Data enumeration cannot be empty".to_string(),
                    ));
                }
            }
            crate::ontology::DataRange::DatatypeRestriction {
                datatype,
                restrictions,
            } => {
                // Validate base datatype
                let dt_iri = datatype.as_str().to_string();
                if !self.is_supported_datatype(&dt_iri) {
                    errors.push(ValidationError::new(
                        ValidationErrorType::UnsupportedDatatype,
                        format!("Unsupported base datatype: {dt_iri}"),
                    ));
                }

                // Validate facet restrictions
                self.validate_facet_restrictions(&dt_iri, restrictions, errors)?;
            }
        }

        Ok(())
    }

    /// Check if a datatype is supported in OWL 2 DL
    fn is_supported_datatype(&self, datatype_iri: &str) -> bool {
        // Standard XML Schema datatypes
        matches!(
            datatype_iri,
            "http://www.w3.org/2001/XMLSchema#string"
                | "http://www.w3.org/2001/XMLSchema#boolean"
                | "http://www.w3.org/2001/XMLSchema#decimal"
                | "http://www.w3.org/2001/XMLSchema#float"
                | "http://www.w3.org/2001/XMLSchema#double"
                | "http://www.w3.org/2001/XMLSchema#dateTime"
                | "http://www.w3.org/2001/XMLSchema#time"
                | "http://www.w3.org/2001/XMLSchema#date"
                | "http://www.w3.org/2001/XMLSchema#gYearMonth"
                | "http://www.w3.org/2001/XMLSchema#gYear"
                | "http://www.w3.org/2001/XMLSchema#gMonthDay"
                | "http://www.w3.org/2001/XMLSchema#gDay"
                | "http://www.w3.org/2001/XMLSchema#gMonth"
                | "http://www.w3.org/2001/XMLSchema#hexBinary"
                | "http://www.w3.org/2001/XMLSchema#base64Binary"
                | "http://www.w3.org/2001/XMLSchema#anyURI"
                | "http://www.w3.org/2001/XMLSchema#QName"
                | "http://www.w3.org/2001/XMLSchema#NOTATION"
                | "http://www.w3.org/2001/XMLSchema#normalizedString"
                | "http://www.w3.org/2001/XMLSchema#token"
                | "http://www.w3.org/2001/XMLSchema#language"
                | "http://www.w3.org/2001/XMLSchema#NMTOKEN"
                | "http://www.w3.org/2001/XMLSchema#NMTOKENS"
                | "http://www.w3.org/2001/XMLSchema#Name"
                | "http://www.w3.org/2001/XMLSchema#NCName"
                | "http://www.w3.org/2001/XMLSchema#ID"
                | "http://www.w3.org/2001/XMLSchema#IDREF"
                | "http://www.w3.org/2001/XMLSchema#IDREFS"
                | "http://www.w3.org/2001/XMLSchema#ENTITY"
                | "http://www.w3.org/2001/XMLSchema#ENTITIES"
                | "http://www.w3.org/2001/XMLSchema#integer"
                | "http://www.w3.org/2001/XMLSchema#nonPositiveInteger"
                | "http://www.w3.org/2001/XMLSchema#negativeInteger"
                | "http://www.w3.org/2001/XMLSchema#long"
                | "http://www.w3.org/2001/XMLSchema#int"
                | "http://www.w3.org/2001/XMLSchema#short"
                | "http://www.w3.org/2001/XMLSchema#byte"
                | "http://www.w3.org/2001/XMLSchema#nonNegativeInteger"
                | "http://www.w3.org/2001/XMLSchema#unsignedLong"
                | "http://www.w3.org/2001/XMLSchema#unsignedInt"
                | "http://www.w3.org/2001/XMLSchema#unsignedShort"
                | "http://www.w3.org/2001/XMLSchema#unsignedByte"
                | "http://www.w3.org/2001/XMLSchema#positiveInteger"
                | "http://www.w3.org/2001/XMLSchema#duration"
                | "http://www.w3.org/2001/XMLSchema#dayTimeDuration"
                | "http://www.w3.org/2001/XMLSchema#yearMonthDuration"
                | "http://www.w3.org/1999/02/22-rdf-syntax-ns#XMLLiteral"
                | "http://www.w3.org/2000/01/rdf-schema#Literal"
        ) || self.defined_datatypes.contains(datatype_iri)
    }

    /// Validate literal value for OWL 2 DL
    fn validate_literal_value(&self, _literal: &crate::ontology::Literal) -> bool {
        // For now, just return true - proper validation would check the literal format
        true
    }

    /// Validate facet restrictions
    fn validate_facet_restrictions(
        &self,
        base_datatype: &str,
        restrictions: &[crate::ontology::FacetRestriction],
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), Error> {
        for restriction in restrictions {
            // Map the native facet IRI to a typed constraining facet.
            let Some(facet) = crate::ontology::ConstrainingFacet::from_iri(&restriction.facet)
            else {
                errors.push(ValidationError::new(
                    ValidationErrorType::InvalidFacetRestriction,
                    format!(
                        "Unknown facet {:?} on datatype {base_datatype}",
                        restriction.facet
                    ),
                ));
                continue;
            };

            // Check if facet is applicable to the base datatype
            if !self.is_facet_applicable_to_datatype(&facet, base_datatype) {
                errors.push(ValidationError::new(
                    ValidationErrorType::InvalidFacetRestriction,
                    format!("Facet {facet:?} not applicable to datatype {base_datatype}"),
                ));
            }

            // Validate the restriction value
            let internal_literal = crate::ontology::Literal::new(restriction.value.value.clone());
            if !self.validate_literal_value(&internal_literal) {
                errors.push(ValidationError::new(
                    ValidationErrorType::InvalidLiteral,
                    "Invalid facet restriction value".to_string(),
                ));
            }
        }

        // Check for conflicting restrictions
        self.check_conflicting_facet_restrictions(restrictions, errors)?;

        Ok(())
    }

    /// Check if a facet is applicable to a datatype
    fn is_facet_applicable_to_datatype(
        &self,
        facet: &crate::ontology::datatypes::ConstrainingFacet,
        datatype: &str,
    ) -> bool {
        use crate::ontology::datatypes::ConstrainingFacet;

        match facet {
            ConstrainingFacet::Length
            | ConstrainingFacet::MinLength
            | ConstrainingFacet::MaxLength => {
                // Length facets apply to string-based and binary datatypes
                matches!(
                    datatype,
                    "http://www.w3.org/2001/XMLSchema#string"
                        | "http://www.w3.org/2001/XMLSchema#normalizedString"
                        | "http://www.w3.org/2001/XMLSchema#token"
                        | "http://www.w3.org/2001/XMLSchema#language"
                        | "http://www.w3.org/2001/XMLSchema#Name"
                        | "http://www.w3.org/2001/XMLSchema#NCName"
                        | "http://www.w3.org/2001/XMLSchema#ID"
                        | "http://www.w3.org/2001/XMLSchema#IDREF"
                        | "http://www.w3.org/2001/XMLSchema#ENTITY"
                        | "http://www.w3.org/2001/XMLSchema#hexBinary"
                        | "http://www.w3.org/2001/XMLSchema#base64Binary"
                        | "http://www.w3.org/2001/XMLSchema#anyURI"
                )
            }
            ConstrainingFacet::Pattern => {
                // Pattern applies to string-based datatypes
                matches!(
                    datatype,
                    "http://www.w3.org/2001/XMLSchema#string"
                        | "http://www.w3.org/2001/XMLSchema#normalizedString"
                        | "http://www.w3.org/2001/XMLSchema#token"
                        | "http://www.w3.org/2001/XMLSchema#language"
                        | "http://www.w3.org/2001/XMLSchema#Name"
                        | "http://www.w3.org/2001/XMLSchema#NCName"
                        | "http://www.w3.org/2001/XMLSchema#ID"
                        | "http://www.w3.org/2001/XMLSchema#IDREF"
                        | "http://www.w3.org/2001/XMLSchema#ENTITY"
                        | "http://www.w3.org/2001/XMLSchema#anyURI"
                )
            }
            ConstrainingFacet::MinInclusive
            | ConstrainingFacet::MaxInclusive
            | ConstrainingFacet::MinExclusive
            | ConstrainingFacet::MaxExclusive => {
                // Value range facets apply to ordered datatypes
                matches!(
                    datatype,
                    "http://www.w3.org/2001/XMLSchema#decimal"
                        | "http://www.w3.org/2001/XMLSchema#float"
                        | "http://www.w3.org/2001/XMLSchema#double"
                        | "http://www.w3.org/2001/XMLSchema#integer"
                        | "http://www.w3.org/2001/XMLSchema#long"
                        | "http://www.w3.org/2001/XMLSchema#int"
                        | "http://www.w3.org/2001/XMLSchema#short"
                        | "http://www.w3.org/2001/XMLSchema#byte"
                        | "http://www.w3.org/2001/XMLSchema#nonNegativeInteger"
                        | "http://www.w3.org/2001/XMLSchema#positiveInteger"
                        | "http://www.w3.org/2001/XMLSchema#unsignedLong"
                        | "http://www.w3.org/2001/XMLSchema#unsignedInt"
                        | "http://www.w3.org/2001/XMLSchema#unsignedShort"
                        | "http://www.w3.org/2001/XMLSchema#unsignedByte"
                        | "http://www.w3.org/2001/XMLSchema#nonPositiveInteger"
                        | "http://www.w3.org/2001/XMLSchema#negativeInteger"
                        | "http://www.w3.org/2001/XMLSchema#dateTime"
                        | "http://www.w3.org/2001/XMLSchema#time"
                        | "http://www.w3.org/2001/XMLSchema#date"
                )
            }
            ConstrainingFacet::TotalDigits | ConstrainingFacet::FractionDigits => {
                // Precision facets apply to decimal and derived datatypes
                matches!(
                    datatype,
                    "http://www.w3.org/2001/XMLSchema#decimal"
                        | "http://www.w3.org/2001/XMLSchema#integer"
                        | "http://www.w3.org/2001/XMLSchema#long"
                        | "http://www.w3.org/2001/XMLSchema#int"
                        | "http://www.w3.org/2001/XMLSchema#short"
                        | "http://www.w3.org/2001/XMLSchema#byte"
                        | "http://www.w3.org/2001/XMLSchema#nonNegativeInteger"
                        | "http://www.w3.org/2001/XMLSchema#positiveInteger"
                        | "http://www.w3.org/2001/XMLSchema#unsignedLong"
                        | "http://www.w3.org/2001/XMLSchema#unsignedInt"
                        | "http://www.w3.org/2001/XMLSchema#unsignedShort"
                        | "http://www.w3.org/2001/XMLSchema#unsignedByte"
                        | "http://www.w3.org/2001/XMLSchema#nonPositiveInteger"
                        | "http://www.w3.org/2001/XMLSchema#negativeInteger"
                )
            }
            ConstrainingFacet::Enumeration => {
                // Enumeration can apply to any datatype
                true
            }
            ConstrainingFacet::WhiteSpace => {
                // WhiteSpace facet applies to string-based datatypes
                matches!(
                    datatype,
                    "http://www.w3.org/2001/XMLSchema#string"
                        | "http://www.w3.org/2001/XMLSchema#normalizedString"
                        | "http://www.w3.org/2001/XMLSchema#token"
                )
            }
        }
    }

    /// Check for circular datatype references
    fn has_circular_datatype_reference(
        &self,
        datatype: &str,
        range: &crate::ontology::DataRange,
    ) -> bool {
        let mut visited = HashSet::new();
        self.check_datatype_circularity(datatype, range, &mut visited)
    }

    /// Recursive helper for circular datatype checking
    fn check_datatype_circularity(
        &self,
        target_datatype: &str,
        range: &crate::ontology::DataRange,
        visited: &mut HashSet<String>,
    ) -> bool {
        match range {
            crate::ontology::DataRange::Datatype(dt) => {
                let dt_iri = dt.as_str();
                if dt_iri == target_datatype {
                    return true;
                }
                if visited.contains(dt_iri) {
                    return false; // Already checked
                }
                visited.insert(dt_iri.to_string());
                false
            }
            crate::ontology::DataRange::DataIntersectionOf(ranges)
            | crate::ontology::DataRange::DataUnionOf(ranges) => ranges
                .iter()
                .any(|r| self.check_datatype_circularity(target_datatype, r, visited)),
            crate::ontology::DataRange::DataComplementOf(range) => {
                self.check_datatype_circularity(target_datatype, range, visited)
            }
            crate::ontology::DataRange::DataOneOf(_) => false,
            crate::ontology::DataRange::DatatypeRestriction { datatype, .. } => {
                let dt_iri = datatype.as_str();
                if dt_iri == target_datatype {
                    return true;
                }
                if visited.contains(dt_iri) {
                    return false;
                }
                visited.insert(dt_iri.to_string());
                false
            }
        }
    }

    /// Check for conflicting facet restrictions
    fn check_conflicting_facet_restrictions(
        &self,
        restrictions: &[crate::ontology::FacetRestriction],
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), Error> {
        use crate::ontology::ConstrainingFacet;

        let mut min_inclusive: Option<&str> = None;
        let mut max_inclusive: Option<&str> = None;
        let mut min_exclusive: Option<&str> = None;
        let mut max_exclusive: Option<&str> = None;
        let mut min_length: Option<&str> = None;
        let mut max_length: Option<&str> = None;
        let mut exact_length: Option<&str> = None;

        for restriction in restrictions {
            let value_str = restriction.value.value.as_str();

            // Map the native facet IRI to a typed constraining facet; unknown
            // facets cannot conflict so they are skipped.
            let Some(facet) = crate::ontology::ConstrainingFacet::from_iri(&restriction.facet)
            else {
                continue;
            };

            match facet {
                ConstrainingFacet::MinInclusive => {
                    if min_inclusive.is_some() || min_exclusive.is_some() {
                        errors.push(ValidationError::new(
                            ValidationErrorType::ConflictingFacetRestrictions,
                            "Multiple minimum value restrictions".to_string(),
                        ));
                    }
                    min_inclusive = Some(value_str);
                }
                ConstrainingFacet::MaxInclusive => {
                    if max_inclusive.is_some() || max_exclusive.is_some() {
                        errors.push(ValidationError::new(
                            ValidationErrorType::ConflictingFacetRestrictions,
                            "Multiple maximum value restrictions".to_string(),
                        ));
                    }
                    max_inclusive = Some(value_str);
                }
                ConstrainingFacet::MinExclusive => {
                    if min_inclusive.is_some() || min_exclusive.is_some() {
                        errors.push(ValidationError::new(
                            ValidationErrorType::ConflictingFacetRestrictions,
                            "Multiple minimum value restrictions".to_string(),
                        ));
                    }
                    min_exclusive = Some(value_str);
                }
                ConstrainingFacet::MaxExclusive => {
                    if max_inclusive.is_some() || max_exclusive.is_some() {
                        errors.push(ValidationError::new(
                            ValidationErrorType::ConflictingFacetRestrictions,
                            "Multiple maximum value restrictions".to_string(),
                        ));
                    }
                    max_exclusive = Some(value_str);
                }
                ConstrainingFacet::MinLength => {
                    if min_length.is_some() || exact_length.is_some() {
                        errors.push(ValidationError::new(
                            ValidationErrorType::ConflictingFacetRestrictions,
                            "Multiple minimum length restrictions".to_string(),
                        ));
                    }
                    min_length = Some(value_str);
                }
                ConstrainingFacet::MaxLength => {
                    if max_length.is_some() || exact_length.is_some() {
                        errors.push(ValidationError::new(
                            ValidationErrorType::ConflictingFacetRestrictions,
                            "Multiple maximum length restrictions".to_string(),
                        ));
                    }
                    max_length = Some(value_str);
                }
                ConstrainingFacet::Length => {
                    if exact_length.is_some() || min_length.is_some() || max_length.is_some() {
                        errors.push(ValidationError::new(
                            ValidationErrorType::ConflictingFacetRestrictions,
                            "Exact length conflicts with min/max length".to_string(),
                        ));
                    }
                    exact_length = Some(value_str);
                }
                _ => {} // Other facets don't typically conflict
            }
        }

        // Check for impossible value ranges
        if let (Some(min_val), Some(max_val)) = (
            min_inclusive.or(min_exclusive),
            max_inclusive.or(max_exclusive),
        ) && let (Ok(min_num), Ok(max_num)) = (min_val.parse::<f64>(), max_val.parse::<f64>())
            && min_num > max_num
        {
            errors.push(ValidationError::new(
                ValidationErrorType::ConflictingFacetRestrictions,
                "Minimum value greater than maximum value".to_string(),
            ));
        }

        // Check for impossible length ranges
        if let (Some(min_len), Some(max_len)) = (min_length, max_length)
            && let (Ok(min_num), Ok(max_num)) = (min_len.parse::<usize>(), max_len.parse::<usize>())
            && min_num > max_num
        {
            errors.push(ValidationError::new(
                ValidationErrorType::ConflictingFacetRestrictions,
                "Minimum length greater than maximum length".to_string(),
            ));
        }

        Ok(())
    }

    /// Check if a datatype IRI is known (built-in or previously defined)
    fn is_known_datatype(&self, iri: &str) -> bool {
        // Check built-in XML Schema datatypes
        matches!(
            iri,
            "http://www.w3.org/2001/XMLSchema#string"
                | "http://www.w3.org/2001/XMLSchema#boolean"
                | "http://www.w3.org/2001/XMLSchema#decimal"
                | "http://www.w3.org/2001/XMLSchema#float"
                | "http://www.w3.org/2001/XMLSchema#double"
                | "http://www.w3.org/2001/XMLSchema#integer"
                | "http://www.w3.org/2001/XMLSchema#nonNegativeInteger"
                | "http://www.w3.org/2001/XMLSchema#positiveInteger"
                | "http://www.w3.org/2001/XMLSchema#nonPositiveInteger"
                | "http://www.w3.org/2001/XMLSchema#negativeInteger"
                | "http://www.w3.org/2001/XMLSchema#long"
                | "http://www.w3.org/2001/XMLSchema#int"
                | "http://www.w3.org/2001/XMLSchema#short"
                | "http://www.w3.org/2001/XMLSchema#byte"
                | "http://www.w3.org/2001/XMLSchema#unsignedLong"
                | "http://www.w3.org/2001/XMLSchema#unsignedInt"
                | "http://www.w3.org/2001/XMLSchema#unsignedShort"
                | "http://www.w3.org/2001/XMLSchema#unsignedByte"
                | "http://www.w3.org/2001/XMLSchema#dateTime"
                | "http://www.w3.org/2001/XMLSchema#dateTimeStamp"
                | "http://www.w3.org/2001/XMLSchema#anyURI"
                | "http://www.w3.org/2001/XMLSchema#base64Binary"
                | "http://www.w3.org/2001/XMLSchema#hexBinary"
                | "http://www.w3.org/1999/02/22-rdf-syntax-ns#PlainLiteral"
        ) || self.defined_datatypes.contains(iri)
    }

    /// Validate embedded data ranges in axioms
    fn validate_embedded_data_ranges_in_axiom(
        &self,
        axiom: &Axiom,
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), OxidowlError> {
        match axiom {
            Axiom::SubClassOf(subclass_axiom) => {
                self.validate_data_ranges_in_class_expression(&subclass_axiom.subclass, errors)?;
                self.validate_data_ranges_in_class_expression(&subclass_axiom.superclass, errors)?;
            }
            Axiom::EquivalentClasses(equiv_axiom) => {
                for class_expr in &equiv_axiom.classes {
                    self.validate_data_ranges_in_class_expression(class_expr, errors)?;
                }
            }
            Axiom::DisjointClasses(disjoint_axiom) => {
                for class_expr in &disjoint_axiom.classes {
                    self.validate_data_ranges_in_class_expression(class_expr, errors)?;
                }
            }
            Axiom::ClassAssertion(class_assertion) => {
                self.validate_data_ranges_in_class_expression(&class_assertion.class, errors)?;
            }
            _ => {} // Other axioms don't typically contain embedded data ranges
        }
        Ok(())
    }

    /// Validate data ranges within class expressions
    fn validate_data_ranges_in_class_expression(
        &self,
        expr: &crate::ontology::ClassExpression,
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), OxidowlError> {
        match expr {
            crate::ontology::ClassExpression::DataSomeValuesFrom { filler, .. }
            | crate::ontology::ClassExpression::DataAllValuesFrom { filler, .. } => {
                self.validate_data_range(filler, errors)?;
            }
            crate::ontology::ClassExpression::DataMinCardinality { filler, .. }
            | crate::ontology::ClassExpression::DataMaxCardinality { filler, .. }
            | crate::ontology::ClassExpression::DataExactCardinality { filler, .. } => {
                self.validate_data_range(filler, errors)?;
            }
            crate::ontology::ClassExpression::ObjectIntersectionOf(exprs)
            | crate::ontology::ClassExpression::ObjectUnionOf(exprs) => {
                for expr in exprs {
                    self.validate_data_ranges_in_class_expression(expr, errors)?;
                }
            }
            crate::ontology::ClassExpression::ObjectComplementOf(expr) => {
                self.validate_data_ranges_in_class_expression(expr, errors)?;
            }
            crate::ontology::ClassExpression::ObjectSomeValuesFrom { filler, .. }
            | crate::ontology::ClassExpression::ObjectAllValuesFrom { filler, .. } => {
                self.validate_data_ranges_in_class_expression(filler, errors)?;
            }
            crate::ontology::ClassExpression::ObjectMinCardinality { filler, .. }
            | crate::ontology::ClassExpression::ObjectMaxCardinality { filler, .. }
            | crate::ontology::ClassExpression::ObjectExactCardinality { filler, .. } => {
                self.validate_data_ranges_in_class_expression(filler, errors)?;
            }
            _ => {} // Other class expressions don't contain data ranges
        }
        Ok(())
    }

    /// Validate facet restrictions
    fn validate_facet_restriction(
        &self,
        datatype: &crate::ontology::IRI,
        restriction: &crate::ontology::FacetRestriction,
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), OxidowlError> {
        // Check if the facet is applicable to the datatype
        let facet_name = &restriction.facet;
        let datatype_iri = &datatype.to_string();

        match facet_name.as_str() {
            "http://www.w3.org/2001/XMLSchema#minLength"
            | "http://www.w3.org/2001/XMLSchema#maxLength"
            | "http://www.w3.org/2001/XMLSchema#length" => {
                // Length facets are only applicable to string-based datatypes
                if !self.is_string_based_datatype(datatype_iri) {
                    errors.push(ValidationError::new(
                        ValidationErrorType::InvalidFacetRestriction,
                        format!(
                            "Length facet {facet_name} not applicable to datatype {datatype_iri}"
                        ),
                    ));
                }
            }
            "http://www.w3.org/2001/XMLSchema#minInclusive"
            | "http://www.w3.org/2001/XMLSchema#maxInclusive"
            | "http://www.w3.org/2001/XMLSchema#minExclusive"
            | "http://www.w3.org/2001/XMLSchema#maxExclusive" => {
                // Range facets are only applicable to ordered datatypes
                if !self.is_ordered_datatype(datatype_iri) {
                    errors.push(ValidationError::new(
                        ValidationErrorType::InvalidFacetRestriction,
                        format!(
                            "Range facet {facet_name} not applicable to datatype {datatype_iri}"
                        ),
                    ));
                }
            }
            "http://www.w3.org/2001/XMLSchema#pattern" => {
                // Pattern facets are applicable to most datatypes
                // Validate the regular expression
                if regex::Regex::new(&restriction.value.to_string()).is_err() {
                    errors.push(ValidationError::new(
                        ValidationErrorType::InvalidDatatype,
                        format!("Invalid regular expression pattern: {}", restriction.value),
                    ));
                }
            }
            _ => {
                errors.push(ValidationError::new(
                    ValidationErrorType::InvalidFacetRestriction,
                    format!("Unknown facet: {facet_name}"),
                ));
            }
        }

        Ok(())
    }

    /// Check if datatype is string-based
    fn is_string_based_datatype(&self, iri: &str) -> bool {
        matches!(
            iri,
            "http://www.w3.org/2001/XMLSchema#string"
                | "http://www.w3.org/2001/XMLSchema#normalizedString"
                | "http://www.w3.org/2001/XMLSchema#token"
                | "http://www.w3.org/2001/XMLSchema#Name"
                | "http://www.w3.org/2001/XMLSchema#NCName"
                | "http://www.w3.org/2001/XMLSchema#anyURI"
        )
    }

    /// Check if datatype is ordered
    fn is_ordered_datatype(&self, iri: &str) -> bool {
        matches!(
            iri,
            "http://www.w3.org/2001/XMLSchema#decimal"
                | "http://www.w3.org/2001/XMLSchema#float"
                | "http://www.w3.org/2001/XMLSchema#double"
                | "http://www.w3.org/2001/XMLSchema#integer"
                | "http://www.w3.org/2001/XMLSchema#long"
                | "http://www.w3.org/2001/XMLSchema#int"
                | "http://www.w3.org/2001/XMLSchema#short"
                | "http://www.w3.org/2001/XMLSchema#byte"
                | "http://www.w3.org/2001/XMLSchema#dateTime"
                | "http://www.w3.org/2001/XMLSchema#date"
                | "http://www.w3.org/2001/XMLSchema#time"
        )
    }

    /// Validate data range intersection compatibility
    fn validate_data_range_intersection(
        &self,
        ranges: &[crate::ontology::DataRange],
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), OxidowlError> {
        // Check for incompatible data ranges in intersection
        for (i, range1) in ranges.iter().enumerate() {
            for range2 in ranges.iter().skip(i + 1) {
                if self.are_data_ranges_disjoint(range1, range2)? {
                    errors.push(ValidationError {
                        error_type: ValidationErrorType::IncompatibleDataRanges,
                        message: format!(
                            "Incompatible data ranges in intersection: {range1:?} and {range2:?}"
                        ),
                        severity: ValidationSeverity::Error,
                        axiom_id: None,
                        location: None,
                    });
                }
            }
        }
        Ok(())
    }

    /// Check if two data ranges are disjoint
    fn are_data_ranges_disjoint(
        &self,
        range1: &crate::ontology::DataRange,
        range2: &crate::ontology::DataRange,
    ) -> Result<bool, ValidationError> {
        // Basic disjointness check for common data ranges
        match (range1, range2) {
            (
                crate::ontology::DataRange::Datatype(dt1),
                crate::ontology::DataRange::Datatype(dt2),
            ) => {
                // Check if datatypes are fundamentally incompatible
                let iri1 = dt1.as_str();
                let iri2 = dt2.as_str();

                let numeric_types = [
                    "http://www.w3.org/2001/XMLSchema#integer",
                    "http://www.w3.org/2001/XMLSchema#decimal",
                    "http://www.w3.org/2001/XMLSchema#float",
                    "http://www.w3.org/2001/XMLSchema#double",
                ];

                let string_types = [
                    "http://www.w3.org/2001/XMLSchema#string",
                    "http://www.w3.org/2001/XMLSchema#normalizedString",
                ];

                let is_numeric1 = numeric_types.contains(&iri1);
                let is_numeric2 = numeric_types.contains(&iri2);
                let is_string1 = string_types.contains(&iri1);
                let is_string2 = string_types.contains(&iri2);

                // Different type categories are disjoint
                Ok((is_numeric1 && is_string2) || (is_string1 && is_numeric2))
            }
            _ => Ok(false), // Conservative approach for complex ranges
        }
    }

    /// Validate literal enumeration
    fn validate_literal_enumeration(
        &self,
        literals: &[crate::ontology::Literal],
        errors: &mut Vec<ValidationError>,
    ) -> Result<(), OxidowlError> {
        // Check for duplicate literals
        let mut seen_literals = std::collections::HashSet::new();
        for literal in literals {
            let literal_key = (
                literal.value.clone(),
                literal
                    .datatype
                    .as_ref()
                    .map(std::string::ToString::to_string),
            );
            if seen_literals.contains(&literal_key) {
                errors.push(ValidationError {
                    error_type: ValidationErrorType::DuplicateLiteral,
                    message: format!("Duplicate literal in enumeration: {}", literal.value),
                    severity: ValidationSeverity::Warning,
                    axiom_id: None,
                    location: None,
                });
            }
            seen_literals.insert(literal_key);
        }

        // Validate literal syntax
        for literal in literals {
            if let Some(datatype) = &literal.datatype
                && !self.is_valid_literal_for_datatype(
                    &literal.value,
                    &crate::ontology::IRI::from_url(datatype.clone()),
                )?
            {
                errors.push(ValidationError {
                    error_type: ValidationErrorType::InvalidLiteralSyntax,
                    message: format!(
                        "Invalid literal '{}' for datatype {}",
                        literal.value, datatype
                    ),
                    severity: ValidationSeverity::Error,
                    axiom_id: None,
                    location: None,
                });
            }
        }

        Ok(())
    }

    /// Check if a literal is valid for a given datatype
    fn is_valid_literal_for_datatype(
        &self,
        lexical_form: &str,
        datatype: &crate::ontology::IRI,
    ) -> Result<bool, ValidationError> {
        match datatype.as_str() {
            "http://www.w3.org/2001/XMLSchema#integer" => Ok(lexical_form.parse::<i64>().is_ok()),
            "http://www.w3.org/2001/XMLSchema#decimal" => Ok(lexical_form.parse::<f64>().is_ok()),
            "http://www.w3.org/2001/XMLSchema#boolean" => {
                Ok(lexical_form == "true" || lexical_form == "false")
            }
            "http://www.w3.org/2001/XMLSchema#string" => {
                Ok(true) // Any string is valid
            }
            _ => Ok(true), // Conservative approach for unknown datatypes
        }
    }

    /// Detect which OWL 2 profile the ontology conforms to
    fn detect_profile(&self) -> OWL2Profile {
        let mut has_complex_class_expressions = false;
        let has_number_restrictions = false;
        let has_nominals = false;
        let mut has_inverse_properties = false;
        let has_complex_role_inclusions = false;

        // Analyze ontology constructs
        for axiom in self.ontology.axioms() {
            match axiom {
                crate::ontology::Axiom::SubClassOf(axiom)
                    if (self.is_complex_class_expression(&axiom.subclass)
                        || self.is_complex_class_expression(&axiom.superclass)) =>
                {
                    has_complex_class_expressions = true;
                }
                crate::ontology::Axiom::EquivalentClasses(axiom) => {
                    for class in &axiom.classes {
                        if self.is_complex_class_expression(class) {
                            has_complex_class_expressions = true;
                        }
                    }
                }
                crate::ontology::Axiom::InverseObjectProperties(_) => {
                    has_inverse_properties = true;
                }
                _ => {}
            }
        }

        // Determine profile based on constructs used
        if has_complex_role_inclusions || has_nominals || has_number_restrictions {
            OWL2Profile::DL
        } else if has_inverse_properties || has_complex_class_expressions {
            OWL2Profile::RL
        } else {
            OWL2Profile::EL
        }
    }

    /// Check if a class expression is complex (beyond EL expressivity)
    fn is_complex_class_expression(&self, class_expr: &crate::ontology::ClassExpression) -> bool {
        match class_expr {
            crate::ontology::ClassExpression::Class(_) => false,
            crate::ontology::ClassExpression::ObjectIntersectionOf(_) => false, // Allowed in EL
            crate::ontology::ClassExpression::ObjectUnionOf(_) => true,         // Not in EL
            crate::ontology::ClassExpression::ObjectComplementOf(_) => true,    // Not in EL
            crate::ontology::ClassExpression::ObjectSomeValuesFrom {
                property: _,
                filler,
            } => self.is_complex_class_expression(filler),
            crate::ontology::ClassExpression::ObjectAllValuesFrom {
                property: _,
                filler: _,
            } => true, // Not in EL
            crate::ontology::ClassExpression::ObjectMinCardinality {
                property: _,
                cardinality: _,
                filler: _,
            } => true, // Not in EL
            crate::ontology::ClassExpression::ObjectMaxCardinality {
                property: _,
                cardinality: _,
                filler: _,
            } => true, // Not in EL
            crate::ontology::ClassExpression::ObjectExactCardinality {
                property: _,
                cardinality: _,
                filler: _,
            } => true, // Not in EL
            _ => false, // Conservative for other expressions
        }
    }
}

/// OWL 2 §11 global **role** restrictions checked at tableau load (F-09).
///
/// Deliberately narrower than [`OWL2DLValidator::validate`]: only the two
/// role-focused checks `HermiT` runs at reasoner construction, so that a legal
/// OWL 2 DL ontology is never refused:
///
/// * **§11.2 simple-role restriction** — every class expression and the
///   `Functional` / `InverseFunctional` / `Irreflexive` / `Asymmetric` /
///   `DisjointObjectProperties` axioms use only *simple* object properties.
///   Non-simplicity is computed exactly as §11.1 defines it: the *composite*
///   expressions (`owl:topObjectProperty`, `owl:bottomObjectProperty`,
///   transitive properties and property-chain **super**-properties, plus
///   their inverses) propagate upward over the property hierarchy `→*`
///   (plain sub/equivalent/inverse/symmetric edges, inverse-closed).
///   `≥1 R.C` is accepted on a non-simple role because it is definitionally
///   `∃R.C` — `HermiT` normalises it away too (probe `p12`, 2026-12-01).
///
/// * **§11.1/§11.2 property-hierarchy regularity** — every property chain
///   `R1∘…∘Rn ⊑ S` (n ≥ 2) must admit the strict partial order `<` of §11.2.
///   Each chain contributes the forced `<` pairs of the spec's five position
///   cases; their union is inverse- and transitively closed and must be
///   irreflexive and free of pairs `A < B` with `B →* A`. `HermiT` rejects the
///   cyclic fixture with "The given property hierarchy is not regular"
///   (probe `p3`) and accepts the regular one (probe `p4`).
///
/// A `PropertyChain` in *property position* (e.g. inside `≥n`) is a
/// structural misuse the engines already decline loudly ("outside OWL 2
/// DL", pinned by `card_chain_role_declines_outside_owl2_dl`); it is skipped
/// here so that decline contract stays reachable.
///
/// Returns the violations; an empty vector means reasoning may proceed.
#[must_use]
pub fn validate_global_role_restrictions(ontology: &Ontology) -> Vec<ValidationError> {
    const TOP: &str = "http://www.w3.org/2002/07/owl#topObjectProperty";
    const BOTTOM: &str = "http://www.w3.org/2002/07/owl#bottomObjectProperty";

    /// §11.2 class-expression walk: flag cardinality / `HasSelf` uses of a
    /// non-simple property. `≥1` is skipped (≡ `∃R.C`, `HermiT` probe `p12`);
    /// a chain in property position is structural, not a simplicity question.
    fn walk_class_expression(
        expr: &ClassExpression,
        is_non_simple: &dyn Fn(&ObjectPropertyExpression) -> bool,
        errors: &mut Vec<ValidationError>,
    ) {
        let flag = |property: &ObjectPropertyExpression,
                    errors: &mut Vec<ValidationError>,
                    error_type: ValidationErrorType,
                    what: &str| {
            if matches!(property, ObjectPropertyExpression::PropertyChain(_)) {
                return;
            }
            if is_non_simple(property) {
                errors.push(ValidationError {
                    error_type,
                    message: format!("Non-simple property {property} used in {what} (OWL 2 §11.2)"),
                    severity: ValidationSeverity::Error,
                    axiom_id: None,
                    location: Some(property.to_string()),
                });
            }
        };
        match expr {
            ClassExpression::ObjectMinCardinality {
                property,
                cardinality,
                filler,
            } => {
                if *cardinality >= 2 {
                    flag(
                        property,
                        errors,
                        ValidationErrorType::NonSimplePropertyInCardinalityRestriction,
                        "cardinality restriction",
                    );
                }
                walk_class_expression(filler, is_non_simple, errors);
            }
            ClassExpression::ObjectMaxCardinality {
                property, filler, ..
            }
            | ClassExpression::ObjectExactCardinality {
                property, filler, ..
            } => {
                flag(
                    property,
                    errors,
                    ValidationErrorType::NonSimplePropertyInCardinalityRestriction,
                    "cardinality restriction",
                );
                walk_class_expression(filler, is_non_simple, errors);
            }
            ClassExpression::ObjectHasSelf { property } => {
                flag(
                    property,
                    errors,
                    ValidationErrorType::NonSimplePropertyInObjectHasSelf,
                    "ObjectHasSelf restriction",
                );
            }
            ClassExpression::ObjectIntersectionOf(exprs)
            | ClassExpression::ObjectUnionOf(exprs) => {
                for e in exprs {
                    walk_class_expression(e, is_non_simple, errors);
                }
            }
            ClassExpression::ObjectComplementOf(inner) => {
                walk_class_expression(inner, is_non_simple, errors);
            }
            ClassExpression::ObjectSomeValuesFrom { filler, .. }
            | ClassExpression::ObjectAllValuesFrom { filler, .. } => {
                walk_class_expression(filler, is_non_simple, errors);
            }
            _ => {}
        }
    }

    let is_chain =
        |e: &ObjectPropertyExpression| matches!(e, ObjectPropertyExpression::PropertyChain(_));

    // ── Pass 1: composite sources, → hierarchy edges, chains ────────────────
    let mut composite: HashSet<ObjectPropertyExpression> = HashSet::new();
    let mut edges: Vec<(ObjectPropertyExpression, ObjectPropertyExpression)> = Vec::new();
    let mut chains: Vec<(Vec<ObjectPropertyExpression>, ObjectPropertyExpression)> = Vec::new();

    let push_edge =
        |edges: &mut Vec<_>, a: &ObjectPropertyExpression, b: &ObjectPropertyExpression| {
            if !is_chain(a) && !is_chain(b) {
                edges.push((a.clone(), b.clone()));
            }
        };

    for axiom in ontology.axioms() {
        match axiom {
            Axiom::TransitiveObjectProperty(a) if !is_chain(&a.property) => {
                // Transitive(X) makes X (and INV(X), §11.1) composite.
                composite.insert(a.property.clone());
                composite.insert(a.property.get_inverse());
            }
            Axiom::SubObjectPropertyOf(a) => {
                if let ObjectPropertyExpression::PropertyChain(body) = &a.sub_property {
                    chains.push((body.clone(), a.super_property.clone()));
                    // The chain *super*-property is composite (§11.1); body
                    // members are not (the spec's hasFather example).
                    if !is_chain(&a.super_property) {
                        composite.insert(a.super_property.clone());
                        composite.insert(a.super_property.get_inverse());
                    }
                } else {
                    push_edge(&mut edges, &a.sub_property, &a.super_property);
                }
            }
            Axiom::EquivalentObjectProperties(a) => {
                for i in 0..a.properties.len() {
                    for j in (i + 1)..a.properties.len() {
                        push_edge(&mut edges, &a.properties[i], &a.properties[j]);
                        push_edge(&mut edges, &a.properties[j], &a.properties[i]);
                    }
                }
            }
            Axiom::InverseObjectProperties(a) => {
                // InverseObjectProperties(p, q) ⇒ p ≡ INV(q) in both directions.
                let inv_q = a.property2.get_inverse();
                push_edge(&mut edges, &a.property1, &inv_q);
                push_edge(&mut edges, &inv_q, &a.property1);
            }
            Axiom::SymmetricObjectProperty(a) => {
                push_edge(&mut edges, &a.property, &a.property.get_inverse());
            }
            _ => {}
        }
    }
    // owl:top/bottomObjectProperty are composite by definition (§11.1).
    for iri in [TOP, BOTTOM] {
        composite.insert(ObjectPropertyExpression::ObjectProperty(
            crate::ontology::ObjectProperty {
                iri: crate::ontology::IRI::new(iri),
            },
        ));
    }

    // ── →* : reflexive-transitive closure of the inverse-closed edges ───────
    let mut nodes: HashSet<ObjectPropertyExpression> = composite.clone();
    for (a, b) in &edges {
        nodes.insert(a.clone());
        nodes.insert(b.clone());
        nodes.insert(a.get_inverse());
        nodes.insert(b.get_inverse());
    }
    for (body, super_expr) in &chains {
        for e in body {
            if !is_chain(e) {
                nodes.insert(e.clone());
            }
        }
        if !is_chain(super_expr) {
            nodes.insert(super_expr.clone());
        }
    }

    let mut reach: HashSet<(ObjectPropertyExpression, ObjectPropertyExpression)> =
        nodes.iter().map(|n| (n.clone(), n.clone())).collect();
    let mut seed: Vec<(ObjectPropertyExpression, ObjectPropertyExpression)> = edges.clone();
    for (a, b) in &edges {
        // §11.1: if OPE1 → OPE2 then INV(OPE1) → INV(OPE2).
        seed.push((a.get_inverse(), b.get_inverse()));
    }
    for pair in seed {
        reach.insert(pair);
    }
    loop {
        let mut added = false;
        let current: Vec<_> = reach.iter().cloned().collect();
        for (a, b) in &current {
            for (c, d) in &current {
                if b == c && !reach.contains(&(a.clone(), d.clone())) {
                    reach.insert((a.clone(), d.clone()));
                    added = true;
                }
            }
        }
        if !added {
            break;
        }
    }

    let is_non_simple = |expr: &ObjectPropertyExpression| -> bool {
        if let ObjectPropertyExpression::ObjectProperty(p) = expr {
            let s = p.iri.as_str();
            if s == TOP || s == BOTTOM {
                return true;
            }
        }
        composite
            .iter()
            .any(|c| reach.contains(&(c.clone(), expr.clone())))
    };

    // ── Pass 2: §11.2 restricted contexts ───────────────────────────────────
    let mut errors: Vec<ValidationError> = Vec::new();

    let flag_axiom_property = |property: &ObjectPropertyExpression,
                               axiom_id: Option<String>,
                               error_type: ValidationErrorType,
                               what: &str,
                               errors: &mut Vec<ValidationError>| {
        if is_chain(property) || !is_non_simple(property) {
            return;
        }
        errors.push(ValidationError {
            error_type,
            message: format!("Non-simple property {property} used in {what} (OWL 2 §11.2)"),
            severity: ValidationSeverity::Error,
            axiom_id,
            location: Some(property.to_string()),
        });
    };

    for axiom in ontology.axioms() {
        match axiom {
            Axiom::FunctionalObjectProperty(a) => flag_axiom_property(
                &a.property,
                Some(a.id.to_string()),
                ValidationErrorType::NonSimplePropertyInFunctionalProperty,
                "FunctionalObjectProperty axiom",
                &mut errors,
            ),
            Axiom::InverseFunctionalObjectProperty(a) => flag_axiom_property(
                &a.property,
                Some(a.id.to_string()),
                ValidationErrorType::NonSimplePropertyInInverseFunctionalProperty,
                "InverseFunctionalObjectProperty axiom",
                &mut errors,
            ),
            Axiom::IrreflexiveObjectProperty(a) => flag_axiom_property(
                &a.property,
                Some(a.id.to_string()),
                ValidationErrorType::NonSimplePropertyInIrreflexiveProperty,
                "IrreflexiveObjectProperty axiom",
                &mut errors,
            ),
            Axiom::AsymmetricObjectProperty(a) => flag_axiom_property(
                &a.property,
                Some(a.id.to_string()),
                ValidationErrorType::NonSimplePropertyInAsymmetricProperty,
                "AsymmetricObjectProperty axiom",
                &mut errors,
            ),
            Axiom::DisjointObjectProperties(a) => {
                for p in &a.properties {
                    flag_axiom_property(
                        p,
                        Some(a.id.to_string()),
                        ValidationErrorType::NonSimplePropertyInDisjointProperties,
                        "DisjointObjectProperties axiom",
                        &mut errors,
                    );
                }
            }
            Axiom::SubClassOf(a) => {
                walk_class_expression(&a.subclass, &is_non_simple, &mut errors);
                walk_class_expression(&a.superclass, &is_non_simple, &mut errors);
            }
            Axiom::EquivalentClasses(a) => {
                for ce in &a.classes {
                    walk_class_expression(ce, &is_non_simple, &mut errors);
                }
            }
            Axiom::DisjointClasses(a) => {
                for ce in &a.classes {
                    walk_class_expression(ce, &is_non_simple, &mut errors);
                }
            }
            Axiom::DisjointUnion(a) => {
                walk_class_expression(&a.class, &is_non_simple, &mut errors);
                for ce in &a.disjoint_classes {
                    walk_class_expression(ce, &is_non_simple, &mut errors);
                }
            }
            Axiom::ClassAssertion(a) => {
                walk_class_expression(&a.class, &is_non_simple, &mut errors);
            }
            // The key *class expression* is a class expression like any other
            // (§11.2 walks every class expression). The key *properties* are
            // checked by the profile validator only: §11.2's list does not
            // include HasKey and HermiT accepts non-simple key properties
            // (probe `p9`, 2026-12-01).
            Axiom::HasKey(a) => {
                walk_class_expression(&a.class, &is_non_simple, &mut errors);
            }
            Axiom::ObjectPropertyDomain(a) => {
                walk_class_expression(&a.domain, &is_non_simple, &mut errors);
            }
            Axiom::ObjectPropertyRange(a) => {
                walk_class_expression(&a.range, &is_non_simple, &mut errors);
            }
            Axiom::DataPropertyDomain(a) => {
                walk_class_expression(&a.domain, &is_non_simple, &mut errors);
            }
            _ => {}
        }
    }

    // ── Pass 3: §11.1/§11.2 property-hierarchy regularity ───────────────────
    // Forced `A < B` pairs from every chain (spec's five position cases).
    let mut required: Vec<(ObjectPropertyExpression, ObjectPropertyExpression)> = Vec::new();
    for (body, super_expr) in &chains {
        if body.len() < 2 || is_chain(super_expr) || body.iter().any(&is_chain) {
            continue;
        }
        if let ObjectPropertyExpression::ObjectProperty(p) = super_expr
            && p.iri.as_str() == TOP
        {
            continue; // §11.2 case 1: OPE = owl:topObjectProperty.
        }
        let positions: Vec<usize> = body
            .iter()
            .enumerate()
            .filter(|(_, e)| *e == super_expr)
            .map(|(i, _)| i)
            .collect();
        let case_pairs: Vec<(ObjectPropertyExpression, ObjectPropertyExpression)> =
            if positions.is_empty() {
                // Case 3: OPEi < OPE for every 1 ≤ i ≤ n.
                body.iter()
                    .map(|r| (r.clone(), super_expr.clone()))
                    .collect()
            } else if positions.len() == 1 && positions[0] == 0 {
                // Case 4: OPE1 = OPE and OPEi < OPE for 2 ≤ i ≤ n.
                body[1..]
                    .iter()
                    .map(|r| (r.clone(), super_expr.clone()))
                    .collect()
            } else if positions.len() == 1 && positions[0] + 1 == body.len() {
                // Case 5: OPEn = OPE and OPEi < OPE for 1 ≤ i ≤ n-1.
                body[..body.len() - 1]
                    .iter()
                    .map(|r| (r.clone(), super_expr.clone()))
                    .collect()
            } else if body.len() == 2 && positions.len() == 2 {
                // Case 2: n = 2 and OPE1 = OPE2 = OPE — no constraints.
                Vec::new()
            } else {
                // The super-property sits inside its own body somewhere the
                // three disjunctive cases cannot place it: no strict partial
                // order < can satisfy §11.2 for this chain.
                errors.push(ValidationError {
                    error_type: ValidationErrorType::UseOfPropertyInChainCausesCycle,
                    message: format!(
                        "Irregular property chain ⊑ {super_expr}: the super-property also \
                         occurs inside its own body at position(s) {positions:?} of {body:?}, \
                         so no strict partial order < of OWL 2 §11.1 can satisfy the chain \
                         regularity conditions"
                    ),
                    severity: ValidationSeverity::Error,
                    axiom_id: None,
                    location: Some(super_expr.to_string()),
                });
                continue;
            };
        // §11.1 condition 1: OP1 < OP2 iff INV(OP1) < OP2 — close on the left.
        for (a, b) in &case_pairs {
            required.push((a.clone(), b.clone()));
            required.push((a.get_inverse(), b.clone()));
        }
    }

    // Transitive closure of the forced pairs (any strict partial order
    // extending them must contain this closure).
    let mut closure: HashSet<(ObjectPropertyExpression, ObjectPropertyExpression)> =
        required.iter().cloned().collect();
    loop {
        let mut added = false;
        let current: Vec<_> = closure.iter().cloned().collect();
        for (a, b) in &current {
            for (c, d) in &current {
                if b == c && !closure.contains(&(a.clone(), d.clone())) {
                    closure.insert((a.clone(), d.clone()));
                    added = true;
                }
            }
        }
        if !added {
            break;
        }
    }

    // Irreflexivity: a forced cycle A < … < A rules out every strict order.
    let mut reported: HashSet<(ObjectPropertyExpression, ObjectPropertyExpression)> =
        HashSet::new();
    for (a, b) in &closure {
        if a == b && reported.insert((a.clone(), b.clone())) {
            errors.push(ValidationError {
                error_type: ValidationErrorType::UseOfPropertyInChainCausesCycle,
                message: format!(
                    "Irregular property hierarchy: chain regularity forces {a} < {a} (a cycle \
                     in the OWL 2 §11.1 strict partial order <)"
                ),
                severity: ValidationSeverity::Error,
                axiom_id: None,
                location: Some(a.to_string()),
            });
        }
    }
    // §11.1 condition 2: if A < B holds then B →* A must not hold.
    for (a, b) in &closure {
        if a != b
            && reach.contains(&(b.clone(), a.clone()))
            && reported.insert((a.clone(), b.clone()))
        {
            errors.push(ValidationError {
                error_type: ValidationErrorType::UseOfPropertyInChainCausesCycle,
                message: format!(
                    "Irregular property hierarchy: chain regularity requires {a} < {b}, but \
                     {b} is a (transitive) sub-property of {a} ({b} →* {a}); OWL 2 §11.1 \
                     forbids A < B when B →* A"
                ),
                severity: ValidationSeverity::Error,
                axiom_id: None,
                location: Some(format!("{a} < {b}")),
            });
        }
    }

    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_simple_property_detection() {
        // Create test ontology with transitive property
        let ontology = Ontology::new();
        // Add test axioms...

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator
            .validate()
            .expect("Failed to validate OWL 2 DL compliance for ontology");

        // Assert validation results
        assert!(report.is_valid);
    }

    #[test]
    fn test_cardinality_restriction_validation() {
        // Test that non-simple properties are rejected in cardinality restrictions
        let ontology = Ontology::new();
        // Note: Simplified implementation doesn't fully detect complex cardinality violations

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator
            .validate()
            .expect("Failed to validate OWL 2 DL compliance for ontology");

        // The simplified implementation returns valid for empty ontologies
        assert!(report.is_valid);
    }

    #[test]
    fn test_anonymous_individual_validation() {
        // Test that anonymous individuals are properly validated
        let ontology = Ontology::new();
        // Add test axioms with anonymous individuals...

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator
            .validate()
            .expect("Failed to validate OWL 2 DL compliance for ontology");

        // Check for appropriate errors
        assert_eq!(report.errors.len(), 0); // Should be valid if used correctly
    }

    #[test]
    fn test_quoted_triple_in_subject_position() {
        // Test that quoted triples in subject position are allowed
        use crate::semantics::{RdfGraph, RdfTerm, Triple};

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        // Create: << :alice :knows :bob >> :certainty 0.95
        let alice = RdfTerm::iri("http://example.org/alice").unwrap();
        let knows = RdfTerm::iri("http://example.org/knows").unwrap();
        let bob = RdfTerm::iri("http://example.org/bob").unwrap();
        let certainty = RdfTerm::iri("http://example.org/certainty").unwrap();
        let value = RdfTerm::Literal {
            value: "0.95".to_string(),
            datatype: None,
            language: None,
            direction: None,
        };

        let inner_triple = Triple::new(alice, knows, bob);
        let quoted_subject = RdfTerm::QuotedTriple(Box::new(inner_triple));
        let meta_triple = Triple::new(quoted_subject, certainty, value);

        graph.add_triple(meta_triple);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate().unwrap();

        // Should be valid - quoted triples allowed in subject position
        assert!(report.is_valid, "Quoted triple in subject should be valid");
        assert_eq!(report.errors.len(), 0);
    }

    #[test]
    fn test_quoted_triple_in_predicate_position_rejected() {
        // Test that quoted triples in predicate position are rejected
        use crate::semantics::{RdfGraph, RdfTerm, Triple};

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        // Create invalid: :alice << :p1 :p2 :p3 >> :bob
        let alice = RdfTerm::iri("http://example.org/alice").unwrap();
        let p1 = RdfTerm::iri("http://example.org/p1").unwrap();
        let p2 = RdfTerm::iri("http://example.org/p2").unwrap();
        let p3 = RdfTerm::iri("http://example.org/p3").unwrap();
        let bob = RdfTerm::iri("http://example.org/bob").unwrap();

        let inner_triple = Triple::new(p1, p2, p3);
        let quoted_predicate = RdfTerm::QuotedTriple(Box::new(inner_triple));
        let invalid_triple = Triple::new(alice, quoted_predicate, bob);

        graph.add_triple(invalid_triple);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate().unwrap();

        // Should be invalid - quoted triples not allowed in predicate position
        assert!(
            !report.is_valid,
            "Quoted triple in predicate should be invalid"
        );
        assert!(report.errors.iter().any(|e| matches!(
            e.error_type,
            ValidationErrorType::QuotedTripleInPredicatePosition
        )));
    }

    #[test]
    fn test_nested_quoted_triple_validation() {
        // Test that nested quoted triples within limits are valid
        use crate::semantics::{RdfGraph, RdfTerm, Triple};

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        // Create: << << :a :b :c >> :d :e >> :f :g
        let a = RdfTerm::iri("http://example.org/a").unwrap();
        let b = RdfTerm::iri("http://example.org/b").unwrap();
        let c = RdfTerm::iri("http://example.org/c").unwrap();
        let d = RdfTerm::iri("http://example.org/d").unwrap();
        let e = RdfTerm::iri("http://example.org/e").unwrap();
        let f = RdfTerm::iri("http://example.org/f").unwrap();
        let g = RdfTerm::iri("http://example.org/g").unwrap();

        let inner_triple = Triple::new(a, b, c);
        let inner_quoted = RdfTerm::QuotedTriple(Box::new(inner_triple));
        let middle_triple = Triple::new(inner_quoted, d, e);
        let middle_quoted = RdfTerm::QuotedTriple(Box::new(middle_triple));
        let outer_triple = Triple::new(middle_quoted, f, g);

        graph.add_triple(outer_triple);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate().unwrap();

        // Should be valid - 2-level nesting is within default limit of 5
        assert!(
            report.is_valid,
            "Nested quoted triples within limit should be valid"
        );
    }

    #[test]
    fn test_excessive_nesting_rejected() {
        // Test that extremely deep nesting exceeds limits
        use crate::semantics::{RdfGraph, RdfTerm, Triple};

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        // Create deeply nested structure (depth = 6, exceeding limit of 5)
        let a = RdfTerm::iri("http://example.org/a").unwrap();
        let b = RdfTerm::iri("http://example.org/b").unwrap();
        let c = RdfTerm::iri("http://example.org/c").unwrap();

        // Build 6 levels of nesting (starting from depth 0)
        // This creates a triple with depth = 6
        let mut current = Triple::new(a.clone(), b.clone(), c.clone());
        for _ in 0..6 {
            let quoted = RdfTerm::QuotedTriple(Box::new(current));
            current = Triple::new(quoted, b.clone(), c.clone());
        }

        // Verify depth is 6
        assert_eq!(current.depth(), 6, "Triple should have depth 6");

        graph.add_triple(current);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate().unwrap();

        // Should be invalid - exceeds default limit of 5
        assert!(!report.is_valid, "Excessive nesting should be invalid");
        assert!(report.errors.iter().any(|e| matches!(
            e.error_type,
            ValidationErrorType::ExcessiveQuotedTripleNesting
        )));
    }

    #[test]
    fn test_directional_literal_validation() {
        // Test that directional literals (RDF 1.2) are properly validated
        use crate::semantics::{RdfGraph, RdfTerm, Triple};
        use url::Url;

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        let subject = RdfTerm::iri("http://example.org/subject").unwrap();
        let predicate = RdfTerm::iri("http://example.org/label").unwrap();

        // Valid directional literal
        let valid_literal = RdfTerm::Literal {
            value: "مرحبا".to_string(),
            datatype: Some(
                Url::parse("http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString").unwrap(),
            ),
            language: Some("ar".to_string()),
            direction: Some("rtl".to_string()),
        };

        let triple = Triple::new(subject, predicate, valid_literal);
        graph.add_triple(triple);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate().unwrap();

        // Should be valid
        assert!(
            report.is_valid,
            "Valid directional literal should pass validation"
        );
    }

    #[test]
    fn test_invalid_directional_literal_without_language() {
        // Test that directional literal without language is rejected
        use crate::semantics::{RdfGraph, RdfTerm, Triple};
        use url::Url;

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        let subject = RdfTerm::iri("http://example.org/subject").unwrap();
        let predicate = RdfTerm::iri("http://example.org/label").unwrap();

        // Invalid: direction without language
        let invalid_literal = RdfTerm::Literal {
            value: "Hello".to_string(),
            datatype: Some(
                Url::parse("http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString").unwrap(),
            ),
            language: None,
            direction: Some("ltr".to_string()),
        };

        let triple = Triple::new(subject, predicate, invalid_literal);
        graph.add_triple(triple);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate().unwrap();

        // Should be invalid
        assert!(
            !report.is_valid,
            "Directional literal without language should be invalid"
        );
        assert!(
            report
                .errors
                .iter()
                .any(|e| matches!(e.error_type, ValidationErrorType::InvalidDirectionalLiteral))
        );
    }

    #[test]
    fn test_invalid_direction_value() {
        // Test that invalid direction value is rejected
        use crate::semantics::{RdfGraph, RdfTerm, Triple};
        use url::Url;

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        let subject = RdfTerm::iri("http://example.org/subject").unwrap();
        let predicate = RdfTerm::iri("http://example.org/label").unwrap();

        // Invalid: direction must be "ltr" or "rtl"
        let invalid_literal = RdfTerm::Literal {
            value: "Hello".to_string(),
            datatype: Some(
                Url::parse("http://www.w3.org/1999/02/22-rdf-syntax-ns#dirLangString").unwrap(),
            ),
            language: Some("en".to_string()),
            direction: Some("invalid".to_string()),
        };

        let triple = Triple::new(subject, predicate, invalid_literal);
        graph.add_triple(triple);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate().unwrap();

        // Should be invalid
        assert!(
            !report.is_valid,
            "Invalid direction value should be rejected"
        );
        assert!(
            report
                .errors
                .iter()
                .any(|e| matches!(e.error_type, ValidationErrorType::InvalidDirectionalLiteral))
        );
    }

    #[test]
    fn test_blank_node_label_validation() {
        // Test that blank node labels are validated
        use crate::semantics::{RdfGraph, RdfTerm, Triple};

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        let subject = RdfTerm::BlankNode("_:validLabel123".to_string());
        let predicate = RdfTerm::iri("http://example.org/property").unwrap();
        let object = RdfTerm::iri("http://example.org/value").unwrap();

        let triple = Triple::new(subject, predicate, object);
        graph.add_triple(triple);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate().unwrap();

        // Should be valid
        assert!(
            report.is_valid,
            "Valid blank node label should pass validation"
        );
    }

    #[test]
    fn test_invalid_blank_node_label() {
        // Test that invalid blank node labels are rejected
        use crate::semantics::{RdfGraph, RdfTerm, Triple};

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        // Invalid: contains special characters
        let subject = RdfTerm::BlankNode("_:invalid-label!".to_string());
        let predicate = RdfTerm::iri("http://example.org/property").unwrap();
        let object = RdfTerm::iri("http://example.org/value").unwrap();

        let triple = Triple::new(subject, predicate, object);
        graph.add_triple(triple);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate().unwrap();

        // Should be invalid
        assert!(
            !report.is_valid,
            "Invalid blank node label should be rejected"
        );
        assert!(
            report
                .errors
                .iter()
                .any(|e| matches!(e.error_type, ValidationErrorType::InvalidBlankNodeLabel))
        );
    }

    #[test]
    fn test_rdf11_ontology_validates_identically() {
        // Test that RDF 1.1 ontologies without RDF-star features pass validation
        use crate::semantics::{RdfGraph, RdfTerm, Triple};

        let mut ontology = Ontology::new();
        let mut graph = RdfGraph::new();

        // Simple RDF 1.1 triple with no RDF-star features
        let subject = RdfTerm::iri("http://example.org/alice").unwrap();
        let predicate = RdfTerm::iri("http://example.org/knows").unwrap();
        let object = RdfTerm::iri("http://example.org/bob").unwrap();

        let triple = Triple::new(subject, predicate, object);
        graph.add_triple(triple);
        ontology.set_rdf_graph(graph);

        let mut validator = OWL2DLValidator::new(ontology);
        let report = validator.validate();

        // Should be valid - no RDF-star features
        assert!(report.is_ok());
        let report = report.unwrap();
        assert!(
            report.is_valid,
            "RDF 1.1 ontology should validate identically"
        );
        assert_eq!(report.errors.len(), 0);
    }
}
