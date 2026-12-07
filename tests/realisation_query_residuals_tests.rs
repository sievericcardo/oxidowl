//! Red-before probes for the **realisation/query residuals** wave:
//!
//! 1. **Anonymous/complex-headed complex GCIs** (`∃R.C ⊑ D`, `A ⊓ B ⊑ D`,
//!    `SubClassOf(E, anonymous_complex)`) must reach `get_types` /
//!    `get_instances` / `realize` — or a precise, documented sound fallback.
//! 2. **`getTypes` bounded defined-candidate policy**: the bound must be
//!    explicit, configurable and *signalled* when it truncates.
//! 3. **F32**: data-min-cardinality membership that follows from asserted
//!    data values must be answered.
//! 4. The two general-engine gaps surfaced by the QL wave:
//!    `ObjectPropertyDomain(inverse(P), …)` membership and `P ⊑ inverse(Q)`
//!    entailment in property-assertion probes.
//!
//! Each test is red-before/green-after for its own item; the negative controls
//! are green in both states (they pin soundness).

mod helpers;

use helpers::df::DF;
use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::{Reasoner, statistics::ReasoningStatistics};
use oxidowl::ontology::{Axiom, ClassExpression, Ontology};

const EX: &str = "http://ex.org/";

fn mk(ontology: Ontology) -> Reasoner {
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load ontology");
    reasoner
}

/// Rendered class identity for assertions (`IRI` for named classes, `Debug`
/// for complex expressions).
fn render(class: &ClassExpression) -> String {
    match class {
        ClassExpression::Class(c) => c.iri.to_string(),
        other => format!("{other:?}"),
    }
}

fn type_keys(types: &[ClassExpression]) -> Vec<String> {
    types.iter().map(render).collect()
}

fn individual_keys(instances: &[oxidowl::ontology::Individual]) -> Vec<String> {
    instances
        .iter()
        .map(|i| i.to_string())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

// ════════════════════════════════════════════════════════════════════════════
// 1 — complex / anonymous-headed GCIs on the realisation & type paths
// ════════════════════════════════════════════════════════════════════════════

/// `∃R.C ⊑ D`, `C(y)`, `R(x,y)` — `D(x)` is entailed with **no asserted named
/// type on `x`**. Every surface must report it.
#[test]
fn gci_existential_lhs_reaches_types_instances_and_realisation() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.sub_class_of(
            df.some_values_from(df.obj_prop(format!("{EX}R")), df.class_ce(format!("{EX}C"))),
            df.class_ce(format!("{EX}D")),
        ),
        df.class_assertion(df.class_ce(format!("{EX}C")), df.named(format!("{EX}y"))),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}R")),
            df.named(format!("{EX}x")),
            df.named(format!("{EX}y")),
        ),
    ]);
    let mut reasoner = mk(ontology);

    // (a) get_types: `D` is entailed and must be listed.
    let types = type_keys(&reasoner.get_types(&df.named(format!("{EX}x")), false)?);
    assert!(
        types.contains(&format!("{EX}D")),
        "get_types(x) must contain D (∃R.C ⊑ D, R(x,y), C(y)); got {types:?}"
    );

    // (b) get_instances: `x` must be retrieved for `D`.
    let instances =
        individual_keys(&reasoner.get_instances(&df.class_ce(format!("{EX}D")), false)?);
    assert!(
        instances.contains(&format!("{EX}x")),
        "get_instances(D) must contain x; got {instances:?}"
    );

    // (c) is_instance_of must agree.
    assert!(
        reasoner.is_instance_of(&df.named(format!("{EX}x")), &df.class_ce(format!("{EX}D")))?,
        "is_instance_of(x, D) must be true"
    );

    // (d) realize: `x` realises with `D`.
    let realisation = reasoner.realize()?;
    let x_types: Vec<String> = realisation
        .types
        .get(&df.named(format!("{EX}x")))
        .map(|set| set.iter().map(render).collect())
        .unwrap_or_default();
    assert!(
        x_types.contains(&format!("{EX}D")),
        "realize(x) must contain D; got {x_types:?}"
    );

    // Negative control: `y` is not in `D`.
    assert!(
        !reasoner.is_instance_of(&df.named(format!("{EX}y")), &df.class_ce(format!("{EX}D")))?,
        "negative control: y ∉ D"
    );
    Ok(())
}

/// `A ⊓ B ⊑ D`, `A(x)`, `B(x)` — `D(x)` is entailed from an intersection
/// GCI whose subclass is anonymous.
#[test]
fn gci_intersection_lhs_reaches_types_instances_and_realisation() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.sub_class_of(
            df.intersection_of(vec![
                df.class_ce(format!("{EX}A")),
                df.class_ce(format!("{EX}B")),
            ]),
            df.class_ce(format!("{EX}D")),
        ),
        df.class_assertion(df.class_ce(format!("{EX}A")), df.named(format!("{EX}x"))),
        df.class_assertion(df.class_ce(format!("{EX}B")), df.named(format!("{EX}x"))),
    ]);
    let mut reasoner = mk(ontology);

    let types = type_keys(&reasoner.get_types(&df.named(format!("{EX}x")), false)?);
    assert!(
        types.contains(&format!("{EX}D")),
        "get_types(x) must contain D (A ⊓ B ⊑ D); got {types:?}"
    );

    let instances =
        individual_keys(&reasoner.get_instances(&df.class_ce(format!("{EX}D")), false)?);
    assert!(
        instances.contains(&format!("{EX}x")),
        "get_instances(D) must contain x; got {instances:?}"
    );

    assert!(
        reasoner.is_instance_of(&df.named(format!("{EX}x")), &df.class_ce(format!("{EX}D")))?,
        "is_instance_of(x, D) must be true"
    );

    let realisation = reasoner.realize()?;
    let x_types: Vec<String> = realisation
        .types
        .get(&df.named(format!("{EX}x")))
        .map(|set| set.iter().map(render).collect())
        .unwrap_or_default();
    assert!(
        x_types.contains(&format!("{EX}D")),
        "realize(x) must contain D; got {x_types:?}"
    );

    // Negative control: the intersection GCI fires only with both conjuncts.
    let ontology2 = df.build_ontology(vec![
        df.sub_class_of(
            df.intersection_of(vec![
                df.class_ce(format!("{EX}A")),
                df.class_ce(format!("{EX}B")),
            ]),
            df.class_ce(format!("{EX}D")),
        ),
        df.class_assertion(df.class_ce(format!("{EX}A")), df.named(format!("{EX}z"))),
    ]);
    let reasoner2 = mk(ontology2);
    assert!(
        !reasoner2.is_instance_of(&df.named(format!("{EX}z")), &df.class_ce(format!("{EX}D")))?,
        "negative control: A(z) alone does not entail D(z)"
    );
    Ok(())
}

/// ISSUE wording: `SubClassOf(E, anonymous_complex)` — a complex *superclass*
/// must still deliver its **named** consequences to `get_types`.
#[test]
fn complex_super_gci_delivers_named_conjuncts_to_get_types() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.sub_class_of(
            df.class_ce(format!("{EX}E")),
            df.intersection_of(vec![
                df.class_ce(format!("{EX}D")),
                df.class_ce(format!("{EX}F")),
            ]),
        ),
        df.class_assertion(df.class_ce(format!("{EX}E")), df.named(format!("{EX}x"))),
    ]);
    let reasoner = mk(ontology);

    let types = type_keys(&reasoner.get_types(&df.named(format!("{EX}x")), false)?);
    assert!(
        types.contains(&format!("{EX}D")) && types.contains(&format!("{EX}F")),
        "get_types(x) must contain D and F (E ⊑ D ⊓ F); got {types:?}"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// 3 — F32: data-min membership from asserted data values
// ════════════════════════════════════════════════════════════════════════════

/// F32 headline shape: membership that follows **only** from asserted data
/// values, asked through a *defined* class (`C ≡ ≥2 p.xsd:string`) as well as
/// through the bare restriction.
#[test]
fn f32_data_min_membership_from_told_values() -> Result<()> {
    let df = DF::new();
    let min2 = ClassExpression::DataMinCardinality {
        property: df.data_prop(format!("{EX}p")),
        cardinality: 2,
        filler: df.data_range_dt("http://www.w3.org/2001/XMLSchema#string"),
    };
    let ontology = df.build_ontology(vec![
        df.equivalent_classes(vec![df.class_ce(format!("{EX}C")), min2.clone()]),
        df.data_property_assertion(
            df.data_prop(format!("{EX}p")),
            df.named(format!("{EX}x")),
            df.literal("Alice"),
        ),
        df.data_property_assertion(
            df.data_prop(format!("{EX}p")),
            df.named(format!("{EX}x")),
            df.literal("Bob"),
        ),
    ]);
    let mut reasoner = mk(ontology);

    // (a) the bare restriction over told values
    assert!(
        reasoner.is_instance_of(&df.named(format!("{EX}x")), &min2)?,
        "F32: x ∈ ≥2 p.xsd:string must follow from two told, distinct values"
    );

    // (b) through the defined class
    assert!(
        reasoner.is_instance_of(&df.named(format!("{EX}x")), &df.class_ce(format!("{EX}C")))?,
        "F32: x ∈ C (C ≡ ≥2 p.xsd:string) must follow from two told values"
    );

    // (c) instance retrieval agrees
    let instances = individual_keys(&reasoner.get_instances(&min2, false)?);
    assert!(
        instances.contains(&format!("{EX}x")),
        "F32: get_instances(≥2 p.xsd:string) must contain x; got {instances:?}"
    );
    let instances_c =
        individual_keys(&reasoner.get_instances(&df.class_ce(format!("{EX}C")), false)?);
    assert!(
        instances_c.contains(&format!("{EX}x")),
        "F32: get_instances(C) must contain x; got {instances_c:?}"
    );

    // (d) the type surfaces agree: `C` is a type of `x`
    let types = type_keys(&reasoner.get_types(&df.named(format!("{EX}x")), false)?);
    assert!(
        types.contains(&format!("{EX}C")),
        "F32: get_types(x) must contain C (C ≡ ≥2 p.xsd:string); got {types:?}"
    );
    let realisation = reasoner.realize()?;
    let x_types: Vec<String> = realisation
        .types
        .get(&df.named(format!("{EX}x")))
        .map(|set| set.iter().map(render).collect())
        .unwrap_or_default();
    assert!(
        x_types.contains(&format!("{EX}C")),
        "F32: realize(x) must contain C; got {x_types:?}"
    );

    // Negative control: one told value does not witness `≥2`.
    let single = df.build_ontology(vec![df.data_property_assertion(
        df.data_prop(format!("{EX}p")),
        df.named(format!("{EX}x")),
        df.literal("Alice"),
    )]);
    let reasoner_single = mk(single);
    assert!(
        !reasoner_single.is_instance_of(&df.named(format!("{EX}x")), &min2)?,
        "negative control: one told value does not witness ≥2"
    );

    // Negative control: two lexically different but *value-equal* literals
    // ("5" and "05"^^xsd:integer) are ONE value — never two.
    let equal_values = df.build_ontology(vec![
        df.data_property_assertion(
            df.data_prop(format!("{EX}p")),
            df.named(format!("{EX}x")),
            df.typed_literal("5", "http://www.w3.org/2001/XMLSchema#integer"),
        ),
        df.data_property_assertion(
            df.data_prop(format!("{EX}p")),
            df.named(format!("{EX}x")),
            df.typed_literal("05", "http://www.w3.org/2001/XMLSchema#integer"),
        ),
    ]);
    let reasoner_equal = mk(equal_values);
    let min2_int = ClassExpression::DataMinCardinality {
        property: df.data_prop(format!("{EX}p")),
        cardinality: 2,
        filler: df.data_range_integer(),
    };
    assert!(
        !reasoner_equal.is_instance_of(&df.named(format!("{EX}x")), &min2_int)?,
        "soundness: value-equal literals must not count as two distinct values"
    );
    Ok(())
}

/// F32 through the *sub-property* and *filler* dimensions: values asserted on
/// a sub-property count for the super-property's cardinality, and a value
/// outside the filler never counts.
#[test]
fn f32_data_min_subproperty_and_filler_boundaries() -> Result<()> {
    let df = DF::new();
    let xsd_string = "http://www.w3.org/2001/XMLSchema#string".to_string();
    let min1_string = ClassExpression::DataMinCardinality {
        property: df.data_prop(format!("{EX}p")),
        cardinality: 1,
        filler: df.data_range_dt(xsd_string.clone()),
    };
    let min2_string = ClassExpression::DataMinCardinality {
        property: df.data_prop(format!("{EX}p")),
        cardinality: 2,
        filler: df.data_range_dt(xsd_string.clone()),
    };

    // Sub-property: told `q`-values witness a `p`-cardinality when `q ⊑ p`.
    let sub_property = df.build_ontology(vec![
        df.sub_data_property_of(
            df.data_prop(format!("{EX}q")),
            df.data_prop(format!("{EX}p")),
        ),
        df.data_property_assertion(
            df.data_prop(format!("{EX}q")),
            df.named(format!("{EX}x")),
            df.literal("Alice"),
        ),
        df.data_property_assertion(
            df.data_prop(format!("{EX}q")),
            df.named(format!("{EX}x")),
            df.literal("Bob"),
        ),
    ]);
    let reasoner_sub = mk(sub_property);
    assert!(
        reasoner_sub.is_instance_of(&df.named(format!("{EX}x")), &min2_string)?,
        "F32: two told q-values must witness ≥2 p.xsd:string when q ⊑ p"
    );

    // Filler boundary: an integer value never satisfies an xsd:string filler.
    let int_value = df.build_ontology(vec![df.data_property_assertion(
        df.data_prop(format!("{EX}p")),
        df.named(format!("{EX}x")),
        df.int_literal(42),
    )]);
    let reasoner_int = mk(int_value);
    assert!(
        !reasoner_int.is_instance_of(&df.named(format!("{EX}x")), &min1_string)?,
        "soundness: an xsd:integer value does not satisfy an xsd:string filler"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// 4a — `ObjectPropertyDomain(inverse(P), …)` membership
// ════════════════════════════════════════════════════════════════════════════

/// `ObjectPropertyDomain(inverse(P), C)` + told `P(b,a)` ⇒ `C(a)`:
/// `inverse(P)(a,b)` holds, and its domain is `a`.
#[test]
fn domain_of_inverse_property_membership_from_told_assertion() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.object_property_domain(
            df.inv_obj_prop(format!("{EX}P")),
            df.class_ce(format!("{EX}C")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}P")),
            df.named(format!("{EX}b")),
            df.named(format!("{EX}a")),
        ),
    ]);
    let mut reasoner = mk(ontology);

    assert!(
        reasoner.is_instance_of(&df.named(format!("{EX}a")), &df.class_ce(format!("{EX}C")))?,
        "domain(inverse(P)) membership: P(b,a) with Domain(inv(P), C) ⇒ C(a)"
    );

    let types = type_keys(&reasoner.get_types(&df.named(format!("{EX}a")), false)?);
    assert!(
        types.contains(&format!("{EX}C")),
        "get_types(a) must contain C; got {types:?}"
    );

    let instances =
        individual_keys(&reasoner.get_instances(&df.class_ce(format!("{EX}C")), false)?);
    assert!(
        instances.contains(&format!("{EX}a")),
        "get_instances(C) must contain a; got {instances:?}"
    );

    // Negative control: the *source* `b` carries no domain type here
    // (`inverse(P)(b,a)` does not hold; `P(b,a)` has no plain domain axiom).
    assert!(
        !reasoner.is_instance_of(&df.named(format!("{EX}b")), &df.class_ce(format!("{EX}C")))?,
        "negative control: C(b) is not entailed"
    );
    Ok(())
}

/// Control: the *plain* domain shape must already work (it pins that the fix
/// did not regress the ordinary `Domain(P, C)` path).
#[test]
fn plain_property_domain_membership_stays_green() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.object_property_domain(df.obj_prop(format!("{EX}P")), df.class_ce(format!("{EX}C"))),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}P")),
            df.named(format!("{EX}b")),
            df.named(format!("{EX}a")),
        ),
    ]);
    let reasoner = mk(ontology);
    assert!(
        reasoner.is_instance_of(&df.named(format!("{EX}b")), &df.class_ce(format!("{EX}C")))?,
        "Domain(P, C) + P(b,a) ⇒ C(b)"
    );
    Ok(())
}

/// Control + gap probe for the *range* of an inverse property:
/// `ObjectPropertyRange(inverse(P), C)` + told `P(b,a)` ⇒ `C(b)`.
#[test]
fn range_of_inverse_property_membership_from_told_assertion() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.object_property_range(
            df.inv_obj_prop(format!("{EX}P")),
            df.class_ce(format!("{EX}C")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}P")),
            df.named(format!("{EX}b")),
            df.named(format!("{EX}a")),
        ),
    ]);
    let reasoner = mk(ontology);
    assert!(
        reasoner.is_instance_of(&df.named(format!("{EX}b")), &df.class_ce(format!("{EX}C")))?,
        "range(inverse(P)) membership: P(b,a) ⇒ inv(P)(a,b) ⇒ C(b)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// 4b — `P ⊑ inverse(Q)` in property-assertion probes
// ════════════════════════════════════════════════════════════════════════════

/// `SubObjectPropertyOf(P, inverse(Q))` + told `P(a,b)` entails `Q(b,a)`:
/// the property-assertion entailment probe must say so, and the conjunctive
/// query path must return the same pair.
#[test]
fn subproperty_into_inverse_entails_flipped_assertion() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.sub_object_property_of(
            df.obj_prop(format!("{EX}P")),
            df.inv_obj_prop(format!("{EX}Q")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}P")),
            df.named(format!("{EX}a")),
            df.named(format!("{EX}b")),
        ),
    ]);
    let mut reasoner = mk(ontology.clone());

    let conclusion =
        Axiom::ObjectPropertyAssertion(oxidowl::ontology::axioms::ObjectPropertyAssertionAxiom {
            id: 0,
            source: df.named(format!("{EX}b")),
            target: df.named(format!("{EX}a")),
            property: df.obj_prop(format!("{EX}Q")),
            annotations: vec![],
        });
    let mut stats = ReasoningStatistics::new();
    let ontology_ref = df.onto_ref(ontology);
    assert!(
        reasoner.check_entailment(&conclusion, &ontology_ref, &mut stats)?,
        "P ⊑ inv(Q) + P(a,b) must entail Q(b,a) (property-assertion probe)"
    );

    // The conjunctive query surface must agree (told shortcut or probe).
    use oxidowl::query::advanced::conjunctive::{ConjunctiveQuery, QueryAtom, QueryVariable};
    let query = ConjunctiveQuery {
        answer_variables: vec![
            QueryVariable::individual("x"),
            QueryVariable::individual("y"),
        ],
        body_atoms: vec![QueryAtom::ObjectPropertyAtom {
            subject: QueryVariable::individual("x"),
            property: df.obj_prop(format!("{EX}Q")),
            object: QueryVariable::individual("y"),
        }],
        constraints: Default::default(),
        metadata: Default::default(),
    };
    let result = reasoner.answer_conjunctive_query(&query)?;
    let pairs: Vec<(String, String)> = result
        .bindings
        .iter()
        .map(|b| {
            (
                b.get_binding(&QueryVariable::individual("x"))
                    .map(|v| format!("{v:?}"))
                    .unwrap_or_default(),
                b.get_binding(&QueryVariable::individual("y"))
                    .map(|v| format!("{v:?}"))
                    .unwrap_or_default(),
            )
        })
        .collect();
    assert!(
        pairs
            .iter()
            .any(|(x, y)| x.contains("b") && y.contains("a")),
        "conjunctive Q(?x,?y) must return (b,a); got {pairs:?}"
    );
    Ok(())
}

/// Negative control: `P ⊑ Q` with a told `P`-edge does **not** entail
/// `Q(a,b)` flipped the other way — `Q(a,b)` holds, `Q(a,b)` reversed does
/// not.  (Pins that the shortcut never fabricates pairs.)
#[test]
fn subproperty_inverse_negative_control() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.sub_object_property_of(
            df.obj_prop(format!("{EX}P")),
            df.inv_obj_prop(format!("{EX}Q")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}P")),
            df.named(format!("{EX}a")),
            df.named(format!("{EX}b")),
        ),
    ]);
    let mut reasoner = mk(ontology.clone());
    let wrong =
        Axiom::ObjectPropertyAssertion(oxidowl::ontology::axioms::ObjectPropertyAssertionAxiom {
            id: 0,
            source: df.named(format!("{EX}a")),
            target: df.named(format!("{EX}b")),
            property: df.obj_prop(format!("{EX}Q")),
            annotations: vec![],
        });
    let mut stats = ReasoningStatistics::new();
    let ontology_ref = df.onto_ref(ontology);
    assert!(
        !reasoner.check_entailment(&wrong, &ontology_ref, &mut stats)?,
        "soundness: P ⊑ inv(Q) does not entail Q(a,b)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// 2 — the bounded type-candidate policy: explicit, configurable, signalled
// ════════════════════════════════════════════════════════════════════════════

/// The `getTypes`/realise candidate bound is an *explicit*, configurable
/// setting with a loud truncation signal:
///
/// * `PerformanceConfig::max_type_candidates` exists with a positive default
///   (the bound is documented, not folklore);
/// * setting it to `1` on an ontology with three derived candidates
///   truncates the list **and** increments
///   `ReasoningStatistics::type_candidate_truncations` (never a silent drop);
/// * `0` (unlimited) returns every entailed type without signalling.
#[test]
fn type_candidate_bound_is_explicit_configurable_and_signalled() -> Result<()> {
    use oxidowl::config::{DEFAULT_MAX_TYPE_CANDIDATES, PerformanceConfig};

    // (a) the bound is explicit: a named constant with a positive default.
    assert_eq!(
        PerformanceConfig::default().max_type_candidates,
        DEFAULT_MAX_TYPE_CANDIDATES,
        "the candidate bound must have an explicit, documented default"
    );

    let df = DF::new();
    let xsd_string = "http://www.w3.org/2001/XMLSchema#string";
    let ontology = || {
        df.build_ontology(vec![
            // candidate 1 — complex-GCI head
            df.sub_class_of(
                df.some_values_from(df.obj_prop(format!("{EX}R")), df.class_ce(format!("{EX}C"))),
                df.class_ce(format!("{EX}D1")),
            ),
            // candidate 2 — complex-GCI head (intersection subclass)
            df.sub_class_of(
                df.intersection_of(vec![
                    df.class_ce(format!("{EX}A")),
                    df.class_ce(format!("{EX}B")),
                ]),
                df.class_ce(format!("{EX}D2")),
            ),
            // candidate 3 — domain head (told inverse domain)
            df.object_property_domain(
                df.inv_obj_prop(format!("{EX}P")),
                df.class_ce(format!("{EX}D3")),
            ),
            // facts that entail D1, D2 and D3 for x
            df.class_assertion(df.class_ce(format!("{EX}C")), df.named(format!("{EX}y"))),
            df.object_property_assertion(
                df.obj_prop(format!("{EX}R")),
                df.named(format!("{EX}x")),
                df.named(format!("{EX}y")),
            ),
            df.class_assertion(df.class_ce(format!("{EX}A")), df.named(format!("{EX}x"))),
            df.class_assertion(df.class_ce(format!("{EX}B")), df.named(format!("{EX}x"))),
            df.object_property_assertion(
                df.obj_prop(format!("{EX}P")),
                df.named(format!("{EX}z")),
                df.named(format!("{EX}x")),
            ),
            // a defined candidate as well (fourth kind)
            df.equivalent_classes(vec![
                df.class_ce(format!("{EX}D4")),
                ClassExpression::DataMinCardinality {
                    property: df.data_prop(format!("{EX}p")),
                    cardinality: 1,
                    filler: df.data_range_dt(xsd_string),
                },
            ]),
            df.data_property_assertion(
                df.data_prop(format!("{EX}p")),
                df.named(format!("{EX}x")),
                df.literal("n"),
            ),
        ])
    };

    // (b) unlimited bound: every entailed type is present, nothing signalled.
    let mut unlimited = Reasoner::new(ReasonerConfig {
        performance: PerformanceConfig {
            max_type_candidates: 0,
            ..PerformanceConfig::default()
        },
        ..ReasonerConfig::default()
    })?;
    unlimited.load_ontology(ontology())?;
    let baseline = unlimited.get_statistics().type_candidate_truncations;
    let all_types = type_keys(&unlimited.get_types(&df.named(format!("{EX}x")), false)?);
    for expected in ["D1", "D2", "D3", "D4"] {
        assert!(
            all_types.contains(&format!("{EX}{expected}")),
            "unlimited bound: get_types(x) must contain {expected}; got {all_types:?}"
        );
    }
    assert_eq!(
        unlimited.get_statistics().type_candidate_truncations,
        baseline,
        "an unlimited bound must never signal a truncation"
    );

    // (c) bound = 1: the truncation is signalled, not silent.
    let mut bounded = Reasoner::new(ReasonerConfig {
        performance: PerformanceConfig {
            max_type_candidates: 1,
            ..PerformanceConfig::default()
        },
        ..ReasonerConfig::default()
    })?;
    bounded.load_ontology(ontology())?;
    let before = bounded.get_statistics().type_candidate_truncations;
    let _ = bounded.get_types(&df.named(format!("{EX}x")), false)?;
    let after = bounded.get_statistics().type_candidate_truncations;
    assert!(
        after > before,
        "a truncated candidate list must signal through \
         ReasoningStatistics::type_candidate_truncations (before {before}, after {after})"
    );

    // (d) realisation honours the same bound + signal.
    let mut bounded_realise = Reasoner::new(ReasonerConfig {
        performance: PerformanceConfig {
            max_type_candidates: 1,
            ..PerformanceConfig::default()
        },
        ..ReasonerConfig::default()
    })?;
    bounded_realise.load_ontology(ontology())?;
    let before = bounded_realise.get_statistics().type_candidate_truncations;
    let _ = bounded_realise.realize()?;
    assert!(
        bounded_realise.get_statistics().type_candidate_truncations > before,
        "realize must signal a truncated candidate list too"
    );

    Ok(())
}
