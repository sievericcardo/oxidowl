mod helpers;
use helpers::*;

use oxidowl::ontology::axioms::*;
use oxidowl::ontology::*;
use oxidowl::profiles::validator::OWL2ProfileValidator;
use oxidowl::profiles::*;
use oxidowl::validation::owl2_dl::{OWL2DLValidator, ValidationErrorType};

/// Error types the **core** DL validator (`validation::owl2_dl`) reports for
/// the ontology — used to assert that each documented gap is rejected for the
/// *right reason*, not for an incidental one.
fn dl_error_types(ont: &Ontology) -> Vec<ValidationErrorType> {
    let mut validator = OWL2DLValidator::new(ont.clone());
    let report = validator.validate().expect("DL validation must run");
    report.errors.into_iter().map(|e| e.error_type).collect()
}

/// The ontology must be rejected by the core validator with `expected` among
/// its error types.
fn assert_dl_rejects_with(ont: &Ontology, expected: ValidationErrorType) {
    let types = dl_error_types(ont);
    assert!(
        types.contains(&expected),
        "expected DL error {expected:?}, got {types:?}"
    );
}

/// The ontology must be **accepted** by the core validator (zero errors).
fn assert_dl_accepts(ont: &Ontology) {
    let types = dl_error_types(ont);
    assert!(types.is_empty(), "expected no DL errors, got {types:?}");
}

// ══════════════════════════════════════════════════════════════════════════════
// Non-Simple Property in Cardinality Restriction
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_non_simple_property_in_cardinality() {
    let df = df::DF::new();
    let a = df.class_ce("http://ex.org/A");
    let r = df.obj_prop("http://ex.org/R");

    let trans = df.transitive_object_property(r.clone());
    let min_card = df.min_cardinality(2, r.clone(), a.clone());
    let c = df.class_ce("http://ex.org/C");
    let ax = df.sub_class_of(c, min_card);

    let mut ont = df.build_ontology(vec![trans, ax]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    assert!(
        !report.is_valid(),
        "DL validator should reject cardinality on non-simple (transitive) property: {:?}",
        report.violations
    );
    assert!(!report.violations.is_empty(), "Should have violations");
    assert_dl_rejects_with(
        &ont,
        ValidationErrorType::NonSimplePropertyInCardinalityRestriction,
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// HasSelf on Non-Simple Property
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_non_simple_property_in_self() {
    let df = df::DF::new();
    let r = df.obj_prop("http://ex.org/R");

    let trans = df.transitive_object_property(r.clone());
    let self_restriction = df.has_self(r);
    let c = df.class_ce("http://ex.org/C");
    let ax = df.sub_class_of(c, self_restriction);

    let mut ont = df.build_ontology(vec![trans, ax]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    // HasSelf on a non-simple property is rejected by the DL validator
    // (OWL 2 Section 11.1: ObjectHasSelf requires a simple property).
    assert!(
        !report.is_valid(),
        "DL validator should reject HasSelf on non-simple (transitive) property: {:?}",
        report.violations
    );
    assert!(!report.violations.is_empty(), "Should have violations");
    assert_dl_rejects_with(&ont, ValidationErrorType::NonSimplePropertyInObjectHasSelf);
}

// ══════════════════════════════════════════════════════════════════════════════
// DisjointObjectProperties with Non-Simple Property
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_non_simple_property_in_disjoint() {
    let df = df::DF::new();
    let r = df.obj_prop("http://ex.org/R");
    let s = df.obj_prop("http://ex.org/S");

    let trans = df.transitive_object_property(r.clone());
    let disj = df.disjoint_object_properties(vec![r, s]);

    let mut ont = df.build_ontology(vec![trans, disj]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    // DisjointObjectProperties with a non-simple property is rejected by the DL
    // validator (OWL 2 Section 11.1: disjoint properties must be simple).
    assert!(
        !report.is_valid(),
        "DL validator should reject DisjointObjectProperties with non-simple property: {:?}",
        report.violations
    );
    assert!(!report.violations.is_empty(), "Should have violations");
    assert_dl_rejects_with(
        &ont,
        ValidationErrorType::NonSimplePropertyInDisjointProperties,
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// Illegal Punning: Same IRI as Class and Datatype
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_illegal_punning_class_datatype() {
    let _df = df::DF::new();
    let shared_iri = IRI::new("http://ex.org/SharedIRI");

    let class_entity = Entity::Class(shared_iri.clone());
    let dtype_entity = Entity::Datatype(shared_iri);

    let decl_class = Axiom::Declaration(DeclarationAxiom {
        id: 1,
        entity: class_entity,
    });
    let decl_datatype = Axiom::Declaration(DeclarationAxiom {
        id: 2,
        entity: dtype_entity,
    });

    let mut ont = Ontology::new();
    ont.set_iri(IRI::new("http://ex.org/punning"));
    ont.add_axiom(decl_class);
    ont.add_axiom(decl_datatype);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    // Illegal punning (same IRI as both class and datatype) is rejected by the
    // DL validator (OWL 2 Section 11.1: class/datatype punning is disallowed).
    assert!(
        !report.is_valid(),
        "DL validator should reject illegal punning (class + datatype same IRI): {:?}",
        report.violations
    );
    assert!(!report.violations.is_empty(), "Should have violations");
    assert_dl_rejects_with(&ont, ValidationErrorType::DatatypeIRIAlsoUsedAsClassIRI);
}

// ══════════════════════════════════════════════════════════════════════════════
// Non-Simple Property in Property Chain (SubObjectPropertyOf)
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_non_simple_property_in_chain() {
    let df = df::DF::new();
    let p_top = df.obj_prop("http://ex.org/P_top");
    let p1 = df.obj_prop("http://ex.org/P1");
    let p2 = df.obj_prop("http://ex.org/P2");

    let trans = df.transitive_object_property(p_top.clone());
    let chain = ObjectPropertyExpression::PropertyChain(vec![p1.clone(), p2.clone()]);
    let chain_ax = df.sub_object_property_of(chain, p_top);

    let mut ont = df.build_ontology(vec![trans, chain_ax]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    // LEGAL (corrected 2026-12-06): REC-owl2-syntax §11.2's chain subconditions
    // impose **no simplicity requirement** on the chain super-property — case 3
    // admits this very ontology (`P1 < P_top`, `P2 < P_top` is a strict partial
    // order with no `B →* A` pair). HermiT 1.4.6.519 probe `p1` (2026-12-06)
    // loads and answers it. The check that used to reject it here (a
    // "chain super-property must be simple" rule) was invented; the real chain
    // restriction is the *regularity* condition, which the shared §11.2 pass
    // enforces (see `test_dl_irregular_chain_rejected`).
    assert!(
        report.is_valid(),
        "A chain whose super-property is transitive is legal OWL 2 DL: {:?}",
        report.violations
    );
    assert_dl_accepts(&ont);
}

// ══════════════════════════════════════════════════════════════════════════════
// AsymmetricObjectProperty on Non-Simple Property
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_asymmetric_on_non_simple() {
    let df = df::DF::new();
    let r = df.obj_prop("http://ex.org/R");

    let trans = df.transitive_object_property(r.clone());
    let asym = df.asymmetric_object_property(r);

    let mut ont = df.build_ontology(vec![trans, asym]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    // AsymmetricObjectProperty on a non-simple property is rejected by the DL
    // validator (OWL 2 Section 11.1: asymmetric properties must be simple).
    assert!(
        !report.is_valid(),
        "DL validator should reject asymmetric on non-simple property: {:?}",
        report.violations
    );
    assert!(!report.violations.is_empty(), "Should have violations");
    assert_dl_rejects_with(
        &ont,
        ValidationErrorType::NonSimplePropertyInAsymmetricProperty,
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// Property Simplicity Rules: Transitively-Derived Non-Simple
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_property_simplicity_rules() {
    let df = df::DF::new();

    let r = df.obj_prop("http://ex.org/R");
    let t = df.obj_prop("http://ex.org/T");

    // R is transitive; T is a super-property of R, so T has a transitive
    // sub-property and is therefore non-simple (OWL 2 Section 11.1).
    let trans_r = df.transitive_object_property(r.clone());
    let sub_r_t = df.sub_object_property_of(r.clone(), t.clone());

    let a = df.class_ce("http://ex.org/A");
    let card_on_t = df.min_cardinality(2, t, a.clone());
    let c = df.class_ce("http://ex.org/C");
    let ax = df.sub_class_of(c, card_on_t);

    let mut ont = df.build_ontology(vec![trans_r, sub_r_t, ax]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    // Transitively-derived non-simple property (T has transitive sub-property R)
    // used in a cardinality restriction must be detected.
    assert!(
        !report.is_valid(),
        "DL validator should detect transitively-derived non-simple property in cardinality: {:?}",
        report.violations
    );
    assert!(!report.violations.is_empty(), "Should have violations");
    assert_dl_rejects_with(
        &ont,
        ValidationErrorType::NonSimplePropertyInCardinalityRestriction,
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// Valid: Sub-Property of Transitive is Simple
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_sub_property_of_transitive_is_simple() {
    let df = df::DF::new();

    let r = df.obj_prop("http://ex.org/R");
    let s = df.obj_prop("http://ex.org/S");

    let trans_r = df.transitive_object_property(r.clone());
    let sub_s_r = df.sub_object_property_of(s.clone(), r.clone());

    let a = df.class_ce("http://ex.org/A");
    let card_on_s = df.min_cardinality(2, s, a.clone());
    let c = df.class_ce("http://ex.org/C");
    let ax = df.sub_class_of(c, card_on_s);

    let mut ont = df.build_ontology(vec![trans_r, sub_s_r, ax]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    // Non-simplicity propagates UP the hierarchy: a sub-property of a
    // transitive property is itself simple, so the cardinality is legal.
    assert!(
        report.is_valid(),
        "S ⊑ transitive R does not make S non-simple; cardinality on S should be valid: {:?}",
        report.violations
    );

    assert_dl_accepts(&ont);
}

// ══════════════════════════════════════════════════════════════════════════════
// Valid: Cardinality on Simple Property
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_valid_simple_property_cardinality() {
    let df = df::DF::new();
    let r = df.obj_prop("http://ex.org/R");
    let a = df.class_ce("http://ex.org/A");

    let func_r = df.functional_object_property(r.clone());
    let exact_card = df.exact_cardinality(2, r, a.clone());
    let c = df.class_ce("http://ex.org/C");
    let ax = df.sub_class_of(c, exact_card);

    let mut ont = df.build_ontology(vec![func_r, ax]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    assert!(
        report.is_valid(),
        "DL validator should accept cardinality on simple property: {:?}",
        report.violations
    );

    assert_dl_accepts(&ont);
}

// ══════════════════════════════════════════════════════════════════════════════
// Valid: Simple DL-Compliant Ontology Passes
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_valid_ontology_passes() {
    let df = df::DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let ax = df.sub_class_of(a, b);

    let mut ont = df.build_ontology(vec![ax]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    assert!(
        report.is_valid(),
        "Simple DL-compliant ontology should pass: {:?}",
        report.violations
    );
    assert!(report.violations.is_empty(), "Should have no violations");

    assert_dl_accepts(&ont);
}

// ══════════════════════════════════════════════════════════════════════════════
// Non-Simple Property from Chain: Property in Chain Becomes Non-Simple
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_non_simple_property_from_chain() {
    let df = df::DF::new();
    let p1 = df.obj_prop("http://ex.org/P1");
    let p2 = df.obj_prop("http://ex.org/P2");
    let p_super = df.obj_prop("http://ex.org/P_super");

    let chain = ObjectPropertyExpression::PropertyChain(vec![p1.clone(), p2.clone()]);
    let chain_ax = df.sub_object_property_of(chain, p_super.clone());

    let a = df.class_ce("http://ex.org/A");
    let card_on_p1 = df.min_cardinality(2, p1, a.clone());
    let c = df.class_ce("http://ex.org/C");
    let card_ax = df.sub_class_of(c, card_on_p1);

    let mut ont = df.build_ontology(vec![chain_ax, card_ax]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    // LEGAL (corrected 2026-12-06): under REC-owl2-syntax §11.1 only the
    // *super*-expression of a chain is composite — chain **bodies** stay simple.
    // The spec's own worked example states "the object property a:hasFather is
    // simple" and `a:hasFather` is a member of the chain
    // `a:hasFather ∘ a:hasBrother ⊑ a:hasUncle`. HermiT probe `p8` (2026-12-06)
    // accepts `≥2 p1.⊤` with `p1 ∘ p2 ⊑ psuper`; probe `p9` rejects the same
    // cardinality on the *super* property (see
    // `test_dl_cardinality_on_chain_super_property_is_rejected`).
    assert!(
        report.is_valid(),
        "a cardinality restriction on a chain-body property is legal OWL 2 DL: {:?}",
        report.violations
    );
    assert_dl_accepts(&ont);
}

// ══════════════════════════════════════════════════════════════════════════════
// Validator Report Structure
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dl_validator_report_structure() {
    let df = df::DF::new();

    let r = df.obj_prop("http://ex.org/R");
    let trans = df.transitive_object_property(r.clone());
    let a = df.class_ce("http://ex.org/A");
    let exact_card = df.exact_cardinality(2, r, a.clone());
    let c = df.class_ce("http://ex.org/C");
    let ax = df.sub_class_of(c, exact_card);

    let mut ont = df.build_ontology(vec![trans, ax]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();

    assert!(
        !report.violations.is_empty(),
        "Report should have violations"
    );
    assert!(!report.is_valid(), "is_valid should be false");
    assert_eq!(report.profile, OWL2Profile::DL, "Profile should be DL");

    let violation_count = report.violations.len();
    assert!(
        violation_count >= 1,
        "Should have at least 1 violation, got {violation_count}"
    );

    let first_violation = &report.violations[0];
    assert!(
        !first_violation.context.is_empty(),
        "Violation should have context"
    );
    assert_dl_rejects_with(
        &ont,
        ValidationErrorType::NonSimplePropertyInCardinalityRestriction,
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// §11.1 / §11.2 / §5.8.1 correctness (spec-grounded; HermiT probes p1–p10,
// 2026-12-06: REC-owl2-syntax §11 "Global Restrictions on Axioms in OWL 2 DL"
// and §5.8.1 "Typing Constraints of OWL 2 DL")
// ══════════════════════════════════════════════════════════════════════════════

/// §11.1: the **super**-expression of a chain *is* composite, so a cardinality
/// restriction on it is forbidden (HermiT probe `p9` rejects with exactly
/// "Non-simple property … appears in the cardinality restriction").
#[test]
fn test_dl_cardinality_on_chain_super_property_is_rejected() {
    let df = df::DF::new();
    let p1 = df.obj_prop("http://ex.org/P1");
    let p2 = df.obj_prop("http://ex.org/P2");
    let p_super = df.obj_prop("http://ex.org/Psuper");
    let c = df.class_ce("http://ex.org/C");

    let chain = ObjectPropertyExpression::PropertyChain(vec![p1, p2]);
    let mut ont = df.build_ontology(vec![
        df.sub_object_property_of(chain, p_super.clone()),
        df.sub_class_of(c, df.min_cardinality(2, p_super, df.owl_thing())),
    ]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        !report.is_valid(),
        "a cardinality restriction on a chain super-property must be rejected: {:?}",
        report.violations
    );
    assert_dl_rejects_with(
        &ont,
        ValidationErrorType::NonSimplePropertyInCardinalityRestriction,
    );
}

/// §11.1: `owl:topObjectProperty` / `owl:bottomObjectProperty` are composite by
/// definition, so they are never simple (HermiT probe `p7` rejects a cardinality
/// restriction on `owl:topObjectProperty`).
#[test]
fn test_dl_top_bottom_object_property_are_composite() {
    let df = df::DF::new();
    let c = df.class_ce("http://ex.org/C");
    let top = df.obj_prop("http://www.w3.org/2002/07/owl#topObjectProperty");
    let bottom = df.obj_prop("http://www.w3.org/2002/07/owl#bottomObjectProperty");

    for bad in [top, bottom] {
        let mut ont = df.build_ontology(vec![df.sub_class_of(
            c.clone(),
            df.min_cardinality(2, bad.clone(), df.owl_thing()),
        )]);
        df.auto_declare(&mut ont);

        let validator = OWL2ProfileValidator::new();
        let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
        assert!(
            !report.is_valid(),
            "cardinality on {bad} must be rejected (composite by definition): {:?}",
            report.violations
        );
        assert_dl_rejects_with(
            &ont,
            ValidationErrorType::NonSimplePropertyInCardinalityRestriction,
        );
    }
}

/// §11.2 regularity: cycles through plain `SubObjectPropertyOf` axioms are
/// **legal** OWL 2 DL (`P ⊑ Q`, `Q ⊑ P` is just `P ≡ Q`; RDF Semantics: "Cycles
/// are permitted in subPropertyOf"; HermiT probe `p2` accepts). Only chain
/// regularity is restricted — see `test_dl_irregular_chain_rejected`.
#[test]
fn test_dl_plain_subproperty_cycle_is_accepted() {
    let df = df::DF::new();
    let p = df.obj_prop("http://ex.org/P");
    let q = df.obj_prop("http://ex.org/Q");

    let mut ont = df.build_ontology(vec![
        df.sub_object_property_of(p.clone(), q.clone()),
        df.sub_object_property_of(q.clone(), p.clone()),
        df.sub_object_property_of(p.clone(), p),
    ]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        report.is_valid(),
        "a plain sub-property cycle (equivalent properties) is legal OWL 2 DL: {:?}",
        report.violations
    );
    assert_dl_accepts(&ont);
}

/// §11.2 chain regularity: two mutually dependent property chains make the
/// strict partial order `<` unsatisfiable (REC-owl2-syntax §11.2's worked
/// example; HermiT rejects such ontologies with "property hierarchy is not
/// regular").
#[test]
fn test_dl_irregular_chain_rejected() {
    let df = df::DF::new();
    let p1 = df.obj_prop("http://ex.org/P1");
    let p2 = df.obj_prop("http://ex.org/P2");
    let p3 = df.obj_prop("http://ex.org/P3");
    let p4 = df.obj_prop("http://ex.org/P4");

    // P1 ∘ P2 ⊑ P3 forces P1 < P3, P2 < P3;
    // P3 ∘ P4 ⊑ P1 forces P3 < P1, P4 < P1  ⇒  P1 < P3 < P1: no strict order.
    let mut ont = df.build_ontology(vec![
        df.sub_object_property_of(
            ObjectPropertyExpression::PropertyChain(vec![p1.clone(), p2]),
            p3.clone(),
        ),
        df.sub_object_property_of(ObjectPropertyExpression::PropertyChain(vec![p3, p4]), p1),
    ]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        !report.is_valid(),
        "mutually dependent property chains violate §11.2 regularity: {:?}",
        report.violations
    );
    assert_dl_rejects_with(&ont, ValidationErrorType::UseOfPropertyInChainCausesCycle);
}

/// §11.2 (and HermiT probe `p10`): `≥1 R.C` is definitionally `∃R.C`, so it is
/// accepted on a non-simple role — exactly like the reasoner-side gate (probe
/// `p12` of the F-09 wave).
#[test]
fn test_dl_min_one_on_transitive_property_is_accepted() {
    let df = df::DF::new();
    let r = df.obj_prop("http://ex.org/R");
    let c = df.class_ce("http://ex.org/C");

    let mut ont = df.build_ontology(vec![
        df.transitive_object_property(r.clone()),
        df.sub_class_of(c, df.min_cardinality(1, r, df.owl_thing())),
    ]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        report.is_valid(),
        "≥1 R.C is ∃R.C and is legal on a non-simple role: {:?}",
        report.violations
    );
    assert_dl_accepts(&ont);
}

/// §11.2: `owl:topDataProperty` may occur **only** in the super position of
/// `SubDataPropertyOf` (HermiT probe `p3` rejects the sub position with exactly
/// that rule).
#[test]
fn test_dl_top_data_property_as_sub_property_rejected() {
    let df = df::DF::new();
    let top = df.data_prop("http://www.w3.org/2002/07/owl#topDataProperty");
    let dp = df.data_prop("http://ex.org/dp");

    let mut ont = df.build_ontology(vec![df.sub_data_property_of(top, dp)]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        !report.is_valid(),
        "owl:topDataProperty as sub-property must be rejected: {:?}",
        report.violations
    );
    assert_dl_rejects_with(&ont, ValidationErrorType::UseOfTopDataPropertyAsSubProperty);
}

/// §11.2: the *super* position of `SubDataPropertyOf` is the one legal use.
#[test]
fn test_dl_top_data_property_super_position_is_accepted() {
    let df = df::DF::new();
    let top = df.data_prop("http://www.w3.org/2002/07/owl#topDataProperty");
    let dp = df.data_prop("http://ex.org/dp");

    let mut ont = df.build_ontology(vec![df.sub_data_property_of(dp, top)]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        report.is_valid(),
        "`dp ⊑ owl:topDataProperty` is the allowed super position: {:?}",
        report.violations
    );
    assert_dl_accepts(&ont);
}

/// §11.2: every other occurrence of `owl:topDataProperty` is forbidden.
#[test]
fn test_dl_top_data_property_in_assertion_rejected() {
    let df = df::DF::new();
    let top = df.data_prop("http://www.w3.org/2002/07/owl#topDataProperty");
    let i = df.named("http://ex.org/i");

    let mut ont = df.build_ontology(vec![df.data_property_assertion(top, i, df.int_literal(1))]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        !report.is_valid(),
        "owl:topDataProperty in an assertion must be rejected: {:?}",
        report.violations
    );
    assert_dl_rejects_with(
        &ont,
        ValidationErrorType::UseOfTopDataPropertyInUnsupportedPosition,
    );
}

/// §5.8.1 typing constraints: an undeclared class used in an axiom makes the
/// ontology fail OWL 2 DL (the check was inert before — `extract_entities_from_axiom`
/// returned an empty vector).
#[test]
fn test_dl_undeclared_class_rejected() {
    let df = df::DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");

    // Deliberately *no* declarations.
    let ont = df.build_ontology(vec![df.sub_class_of(a, b)]);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        !report.is_valid(),
        "undeclared classes must be reported by the DL validator: {:?}",
        report.violations
    );
    assert_dl_rejects_with(&ont, ValidationErrorType::UndeclaredEntity);

    // The twin with declarations is accepted (the declared-ness is the only
    // difference).
    let mut declared = df.build_ontology(vec![df.sub_class_of(
        df.class_ce("http://ex.org/A"),
        df.class_ce("http://ex.org/B"),
    )]);
    df.auto_declare(&mut declared);
    assert_dl_accepts(&declared);

    // §5.8.1 exempts named individuals: using `:x` without a Declaration is fine.
    let mut ind_ok =
        df.build_ontology(vec![df.class_assertion(
            df.class_ce("http://ex.org/A"),
            df.named("http://ex.org/x"),
        )]);
    df.auto_declare(&mut ind_ok);
    assert_dl_accepts(&ind_ok);
}

/// §5.8.1: an IRI may not be declared as more than one property type.
#[test]
fn test_dl_mixed_property_type_declarations_rejected() {
    let shared = IRI::new("http://ex.org/sharedProp");
    let mut ont = Ontology::new();
    ont.set_iri(IRI::new("http://ex.org/mixed"));
    ont.add_axiom(Axiom::Declaration(DeclarationAxiom {
        id: 1,
        entity: Entity::ObjectProperty(shared.clone()),
    }));
    ont.add_axiom(Axiom::Declaration(DeclarationAxiom {
        id: 2,
        entity: Entity::DataProperty(shared),
    }));

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        !report.is_valid(),
        "an IRI declared as both an object and a data property must be rejected: {:?}",
        report.violations
    );
    assert_dl_rejects_with(&ont, ValidationErrorType::IllegalPunning);
}

/// §11.2: an anonymous individual must not occur in a
/// `NegativeObjectPropertyAssertion` (HermiT probe `p6` rejects it at load).
#[test]
fn test_dl_anonymous_individual_in_negative_assertion_rejected() {
    let df = df::DF::new();
    let p = df.obj_prop("http://ex.org/p");
    let i = df.named("http://ex.org/i");
    let anon = df.anon();

    let mut ont = df.build_ontology(vec![df.negative_object_property_assertion(p, anon, i)]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        !report.is_valid(),
        "anonymous individuals are forbidden in negative assertions: {:?}",
        report.violations
    );
    assert_dl_rejects_with(&ont, ValidationErrorType::AnonymousIndividualInAssertion);
}

/// §11.2: an anonymous individual must not occur in `ObjectOneOf` /
/// `ObjectHasValue` (HermiT probe `p5` rejects it at load).
#[test]
fn test_dl_anonymous_individual_in_object_one_of_rejected() {
    let df = df::DF::new();
    let a = df.class_ce("http://ex.org/A");
    let one_of_anon = df.one_of(vec![df.anon()]);

    let mut ont = df.build_ontology(vec![df.sub_class_of(a, one_of_anon)]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        !report.is_valid(),
        "anonymous individuals are forbidden in ObjectOneOf: {:?}",
        report.violations
    );
    assert_dl_rejects_with(
        &ont,
        ValidationErrorType::AnonymousIndividualInClassExpression,
    );
}

/// Control: an anonymous individual in an ABox assertion (the legal position)
/// stays accepted — the forest conditions of §11.2 are **not** checked yet
/// (documented remaining gap).
#[test]
fn test_dl_anonymous_individual_in_class_assertion_is_accepted() {
    let df = df::DF::new();
    let a = df.class_ce("http://ex.org/A");
    let anon = df.anon();

    let mut ont = df.build_ontology(vec![df.class_assertion(a, anon)]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        report.is_valid(),
        "anonymous individuals are legal in ABox assertions: {:?}",
        report.violations
    );
    assert_dl_accepts(&ont);
}

// ══════════════════════════════════════════════════════════════════════════════
// R3: inverse-form data-property typing edge (invalid OWL 2 shape)
// ══════════════════════════════════════════════════════════════════════════════

/// Chosen semantics: **validation error**. `InverseFunctionalObjectProperty(
/// inverse(p))` uses `p` in an *object*-property position (§5.8.1), so a `p`
/// declared only as a data property is an undeclared object property. The
/// validator rejects it with the exact `UndeclaredEntity` type — not
/// `IllegalPunning` (that predicate only inspects Declaration axioms).
#[test]
fn test_dl_inverse_functional_inverse_form_with_data_property_rejected() {
    use oxidowl::core::tableau::executor::RBoxCache;

    let iri = IRI::new("http://ex.org/p");
    let inv = ObjectPropertyExpression::InverseObjectProperty(ObjectProperty { iri: iri.clone() });
    let mut ont = Ontology::new();
    ont.add_axiom(Axiom::Declaration(DeclarationAxiom {
        id: 1,
        entity: Entity::DataProperty(iri),
    }));
    ont.add_axiom(Axiom::InverseFunctionalObjectProperty(
        InverseFunctionalObjectPropertyAxiom {
            id: 2,
            annotations: vec![],
            property: inv,
        },
    ));

    assert_dl_rejects_with(&ont, ValidationErrorType::UndeclaredEntity);

    // "No wrong enforcement": the E38 normalisation must not leave an
    // `inv(<iri>)` string in either object-index (which would be silently
    // unenforced), and must not register the plain IRI as object-functional.
    // It lands in the data index — the same data-typing decision as a named
    // `FunctionalObjectProperty(p)` — and neither the cache nor the reasoner
    // panics on the invalid shape.
    let cache = RBoxCache::build(&ont);
    assert!(
        cache.functional.is_empty(),
        "unexpected object-functional entry"
    );
    assert!(
        cache.inverse_functional.is_empty(),
        "unexpected object-inverse-functional entry"
    );
    assert!(
        cache.functional_data.iter().any(|p| p == "http://ex.org/p"),
        "E38 data-typing decision must route the inverse form into functional_data"
    );

    let mut reasoner =
        oxidowl::Reasoner::new(oxidowl::ReasonerConfig::default()).expect("reasoner");
    for axiom in ont.axioms() {
        reasoner.add_axiom(axiom.clone()).expect("add axiom");
    }
    let _ = reasoner.is_consistent().expect("no panic on invalid shape");
}

/// Valid control for the same IRI: a normal `InverseFunctionalObjectProperty(
/// inverse(p))` with `p` declared as an *object* property is accepted by the
/// validator and normalised by the RBox cache into `functional(p)` (its equivalent
/// form). Guards the rejection test from being vacuous.
#[test]
fn test_dl_inverse_functional_inverse_form_with_object_property_is_accepted() {
    use oxidowl::core::tableau::executor::RBoxCache;

    let iri = IRI::new("http://ex.org/q");
    let inv = ObjectPropertyExpression::InverseObjectProperty(ObjectProperty { iri: iri.clone() });
    let mut ont = Ontology::new();
    ont.add_axiom(Axiom::Declaration(DeclarationAxiom {
        id: 1,
        entity: Entity::ObjectProperty(iri),
    }));
    ont.add_axiom(Axiom::InverseFunctionalObjectProperty(
        InverseFunctionalObjectPropertyAxiom {
            id: 2,
            annotations: vec![],
            property: inv,
        },
    ));

    assert_dl_accepts(&ont);
    let cache = RBoxCache::build(&ont);
    // `InverseFunctional(inverse(q))` ≡ `Functional(q)`, so E38 normalises it
    // into the *functional* index, not `inverse_functional`.
    assert!(
        cache.functional.iter().any(|p| p == "http://ex.org/q"),
        "valid inverse form must normalise to functional(q)"
    );
    assert!(cache.inverse_functional.is_empty());
    assert!(cache.functional_data.is_empty());
}
