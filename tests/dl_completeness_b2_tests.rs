//! B2 — reasoning completeness (OWL2-DL-FIX-PLAN §B2).
//!
//! Red-before/green-after tests for the five B2 fixes:
//!
//! * **F-06** `DisjointUnion` coverage: `C ≡ C1 ⊔ … ⊔ Cn` must make every
//!   `C(x)` member of at least one disjunct (disjunctive expansion with
//!   backtracking), not only seed pairwise disjointness.
//! * **F-07** `DisjointClasses` / `DisjointUnion` semantic entailment arms
//!   (n-ary pairwise disjointness + membership/coverage subsumption).
//! * **F-08** `Declaration` / `AnnotationAssertion` / `Rule` presence answered
//!   by `Axiom::content_key` (parser-minted ids differ across files), at both
//!   the `check_entailment` fast path and the semantic path.
//! * **F-09** OWL 2 §11 global restrictions enforced at tableau load:
//!   non-simple roles in cardinality/`HasSelf`/characteristic axioms and an
//!   irregular property-chain hierarchy make reasoning return a clear `Err`
//!   instead of silently answering; regular chains and legal ontologies are
//!   unaffected. The `HasKey`/`DisjointUnion` operand holes are closed in the
//!   profile validator.
//! * **F-10** `HasKey`: data keys compare *literal values* (not label strings)
//!   and the key class guard is matched semantically (complex class
//!   expressions), so object/data/complex guards all merge.
//! * **F-11** `DatatypeDefinition`: entailment of an identical definition by
//!   content, and an ill-typed literal of a defined datatype stays a clash.
//!
//! §11 expectations are grounded in HermiT 1.4.6.519 probes (2026-12-01): the
//! irregular-chain fixture is rejected by HermiT ("property hierarchy is not
//! regular"), the regular one accepted; `≥2`/`≤1`/`=1` cardinality and
//! `HasSelf`/`Functional` on a transitive role are rejected, `≥1` (≡ `∃`) and
//! cardinality on a *sub*-property of a transitive role are accepted.

mod helpers;

use helpers::df::DF;
use oxidowl::{
    OWLReasoner, OWLReasonerConfiguration, ReasonerFactory, TableauReasonerFactory,
    cache::CacheManager,
    config::{ReasonerConfig, ReasoningConfig},
    core::reasoner::{
        Reasoner, statistics::ReasoningStatistics, tableau::TableauFactory,
        tasks::ReasoningTaskService,
    },
    ontology::{
        Axiom, IRI, Ontology,
        axioms::{AxiomTrait, Entity},
        datatypes::DatatypeDefinitionAxiom,
    },
    profiles::{OWL2Profile, validator::OWL2ProfileValidator},
};
use std::sync::{Arc, RwLock};
use std::time::Duration;

const EX: &str = "http://ex.org/";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

// ──────────────────────────────────────────────────────────────────────────────
// Helpers
// ──────────────────────────────────────────────────────────────────────────────

fn timeout_config() -> ReasonerConfig {
    ReasonerConfig {
        reasoning: ReasoningConfig {
            timeout: Some(Duration::from_millis(10_000)),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Core tableau-backed `Reasoner` with the ontology loaded.
fn reasoner_for(onto: Ontology) -> oxidowl::Result<Reasoner> {
    let mut r = Reasoner::new(timeout_config())?;
    r.load_ontology(onto)?;
    Ok(r)
}

/// OWLReasoner-trait reasoner for `is_entailed` / `is_same_individual`.
fn api_reasoner(onto: Ontology) -> Box<dyn OWLReasoner> {
    let df = DF::new();
    let mut onto = onto;
    df.auto_declare(&mut onto);
    let onto_ref = df.onto_ref(onto);
    TableauReasonerFactory
        .create_reasoner(&onto_ref, &OWLReasonerConfiguration::default())
        .expect("create reasoner")
}

fn onto_ref(o: Ontology) -> Arc<RwLock<Ontology>> {
    Arc::new(RwLock::new(o))
}

/// Assert that reasoning over `onto` *refuses* with the §11 message rather
/// than answering a boolean (F-09).
fn assert_dl_global_restriction_error(onto: Ontology, what: &str) {
    let mut r = Reasoner::new(timeout_config()).expect("reasoner");
    r.load_ontology(onto).expect("install must succeed");
    match r.is_consistent() {
        Err(e) => {
            let msg = e.to_string();
            assert!(
                msg.contains("OWL 2 DL"),
                "{what}: the refusal must name the OWL 2 DL restriction, got: {msg}"
            );
        }
        Ok(v) => panic!(
            "{what}: an ontology violating the OWL 2 DL global restrictions must be \
             refused with Err, not answered {v}"
        ),
    }
}

// ══════════════════════════════════════════════════════════════════════════════
// F-06 — DisjointUnion coverage (C(x) ⇒ C1(x) ⊔ … ⊔ Cn)
// ══════════════════════════════════════════════════════════════════════════════

/// Coverage at subsumption level on the **traditional tableau**: with
/// `C ≡ C1 ⊔ C2` and both members below `D`, the probe `C ⊓ ¬D` must clash
/// (the minimal oracle probe from FIX-PLAN §0.2 — oxidowl's classification
/// used to report `C → []`).
///
/// The probe is built directly through `TableauBuilder` because
/// `Reasoner::is_subclass_of` answers named-class pairs from a *syntactic*
/// BFS over the axiom index (it never runs a tableau), and the default
/// (hyper) engine already discharges this shape from its multi-head coverage
/// clause — the traditional engine is the one F-06 fixes.
#[test]
fn disjoint_union_coverage_subclass_probe() -> oxidowl::Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let c1 = df.class_ce(format!("{EX}C1"));
    let c2 = df.class_ce(format!("{EX}C2"));
    let d = df.class_ce(format!("{EX}D"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c.clone(), vec![c1.clone(), c2.clone()]),
        df.sub_class_of(c1.clone(), d.clone()),
        df.sub_class_of(c2.clone(), d.clone()),
    ]);
    df.auto_declare(&mut ont);

    let factory = TableauFactory::new(timeout_config())?;
    let mut tableau = factory
        .tableau_builder()
        .build_for_subsumption_typed(&ont, &c, &d)?;
    let state = tableau.run()?;
    assert!(
        state == oxidowl::core::tableau::TableauState::Unsatisfiable,
        "DisjointUnion(C,[C1,C2]) with C1⊑D, C2⊑D must make C ⊓ ¬D unsatisfiable \
         (F-06 coverage), got {state:?}"
    );
    Ok(())
}

/// Coverage at instance level: `C(i)` must land the individual in some
/// disjunct, so the shared superclass `D` is derived for `i`.
#[test]
fn disjoint_union_coverage_instance_entails_member_superclass() -> oxidowl::Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let d = df.class_ce(format!("{EX}D"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c.clone(), vec![a.clone(), b.clone()]),
        df.sub_class_of(a.clone(), d.clone()),
        df.sub_class_of(b.clone(), d.clone()),
        df.class_assertion(c, i.clone()),
    ]);
    df.auto_declare(&mut ont);

    let r = reasoner_for(ont)?;
    assert!(
        r.is_consistent()?,
        "coverage over a consistent TBox is fine"
    );
    assert!(
        r.is_instance_of(&i, &d)?,
        "C(i) must reach D(i): coverage forces i into A or B, and both are ⊑ D"
    );
    Ok(())
}

/// Coverage makes an all-`⊥` union inconsistent: every disjunct clashes, so
/// `C(i)` has no model.
#[test]
fn disjoint_union_coverage_members_unsatisfiable_is_inconsistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c.clone(), vec![a.clone(), b.clone()]),
        df.sub_class_of(a, df.owl_nothing()),
        df.sub_class_of(b, df.owl_nothing()),
        df.class_assertion(c, i),
    ]);
    df.auto_declare(&mut ont);

    let r = reasoner_for(ont)?;
    assert!(
        !r.is_consistent()?,
        "C(i) with C ≡ A⊔B and A,B ⊑ ⊥ must be inconsistent (F-06 coverage)"
    );
    Ok(())
}

/// Control: coverage alone must not push `C` to `⊥` — `C(i)` with an
/// unconstrained union stays consistent (`C ⊑ ⊥` is absent).
#[test]
fn disjoint_union_coverage_control_stays_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c.clone(), vec![a.clone(), b.clone()]),
        df.class_assertion(c, i),
    ]);
    df.auto_declare(&mut ont);

    let r = reasoner_for(ont)?;
    assert!(
        r.is_consistent()?,
        "DisjointUnion alone must not make C unsatisfiable (control)"
    );
    Ok(())
}

/// The disjunctive choice must **backtrack**: the first disjunct clashes
/// (`A ⊑ ⊥`), so the trail retries the second and the ontology stays
/// consistent with `i ∈ B`.
#[test]
fn disjoint_union_coverage_backtracks_to_second_disjunct() -> oxidowl::Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c.clone(), vec![a.clone(), b.clone()]),
        df.sub_class_of(a, df.owl_nothing()),
        df.class_assertion(c, i.clone()),
    ]);
    df.auto_declare(&mut ont);

    let r = reasoner_for(ont)?;
    assert!(
        r.is_consistent()?,
        "the coverage choice must backtrack over the clashing disjunct"
    );
    assert!(
        r.is_instance_of(&i, &b)?,
        "after backtracking i must be in the surviving disjunct B"
    );
    Ok(())
}

/// Traditional-engine twin of the `⊥`-members pin: without F-06 the
/// traditional tableau never expands `C` into its members, so the `⊥`
/// disjuncts cannot clash and the ontology wrongly stays consistent.
#[test]
fn disjoint_union_coverage_members_unsatisfiable_traditional() -> oxidowl::Result<()> {
    use oxidowl::core::tableau::TableauState;

    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c.clone(), vec![a.clone(), b.clone()]),
        df.sub_class_of(a, df.owl_nothing()),
        df.sub_class_of(b, df.owl_nothing()),
        df.class_assertion(c, i),
    ]);
    df.auto_declare(&mut ont);

    let factory = TableauFactory::new(timeout_config())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(&ont)?;
    let state = tableau.run()?;
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "traditional engine: C(i) with C ≡ A⊔B and A,B ⊑ ⊥ must clash through \
         the coverage choice (F-06)"
    );
    Ok(())
}

/// Traditional-engine backtracking pin: the first coverage disjunct (`A`)
/// clashes with `A ⊑ ⊥`; the trail must retry `B`, so `{i} ⊓ ¬B` is
/// unsatisfiable (i.e. `i ∈ B` is derivable).
#[test]
fn disjoint_union_coverage_backtracks_traditional() -> oxidowl::Result<()> {
    use oxidowl::core::tableau::TableauState;

    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c.clone(), vec![a.clone(), b.clone()]),
        df.sub_class_of(a, df.owl_nothing()),
        df.class_assertion(c, i.clone()),
    ]);
    df.auto_declare(&mut ont);

    let factory = TableauFactory::new(timeout_config())?;
    let mut tableau = factory
        .tableau_builder()
        .build_for_instance_check_typed(&ont, &i, &b)?;
    let state = tableau.run()?;
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "traditional engine: the coverage choice must backtrack over the \
         clashing disjunct so i ∈ B (F-06)"
    );
    Ok(())
}

/// The backwards half `Ci ⊑ C` is entailed (plan F-06 red test: the axiom is
/// *not* present in the premise, so the semantic path must derive it).
#[test]
fn disjoint_union_member_subclass_entailed() -> oxidowl::Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let c1 = df.class_ce(format!("{EX}C1"));
    let c2 = df.class_ce(format!("{EX}C2"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c.clone(), vec![c1.clone(), c2.clone()]),
    ]);
    df.auto_declare(&mut ont);

    let reasoner = api_reasoner(ont);
    let result = reasoner
        .is_entailed(&df.sub_class_of(c1.clone(), c.clone()))
        .expect("is_entailed");
    assert!(
        result,
        "DisjointUnion(C,[C1,C2]) must entail C1 ⊑ C (backwards coverage)"
    );
    Ok(())
}

// ══════════════════════════════════════════════════════════════════════════════
// F-07 — DisjointClasses / DisjointUnion entailment arms
// ══════════════════════════════════════════════════════════════════════════════

/// `A ⊑ ¬B` entails `DisjointClasses(A,B)`; the n-ary form follows from the
/// pairwise complements. None of the conclusion axioms is *present* in the
/// premise, so only the semantic arm can answer.
#[test]
fn disjoint_classes_entailment_from_complements() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.complement_of(b.clone())),
        df.sub_class_of(a.clone(), df.complement_of(c.clone())),
        df.sub_class_of(b.clone(), df.complement_of(c.clone())),
    ]);
    df.auto_declare(&mut ont);

    let reasoner = api_reasoner(ont);
    assert!(
        reasoner
            .is_entailed(&df.disjoint_classes(vec![a.clone(), b.clone()]))
            .expect("is_entailed"),
        "A ⊑ ¬B must entail DisjointClasses(A,B)"
    );
    assert!(
        reasoner
            .is_entailed(&df.disjoint_classes(vec![a, b, c]))
            .expect("is_entailed"),
        "the pairwise complements must entail the n-ary DisjointClasses(A,B,C)"
    );
    Ok(())
}

/// Negative control: overlapping classes must not be reported disjoint.
#[test]
fn disjoint_classes_not_entailed_when_overlap_possible() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let mut ont = df.build_ontology(vec![df.sub_class_of(a.clone(), b.clone())]);
    df.auto_declare(&mut ont);

    let reasoner = api_reasoner(ont);
    assert!(
        !reasoner
            .is_entailed(&df.disjoint_classes(vec![a, b]))
            .expect("is_entailed"),
        "A ⊑ B must not entail DisjointClasses(A,B)"
    );
    Ok(())
}

/// `DisjointUnion(C,[A,B])` is entailed iff the premise asserts the full
/// equivalence (both subsumptions) plus pairwise disjointness — and must NOT
/// be entailed when the coverage half `C ⊑ A⊔B` is missing.
#[test]
fn disjoint_union_entailment_positive_and_negative() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let union_ab = df.union_of(vec![a.clone(), b.clone()]);

    // Positive: pairwise disjoint + A ⊑ C + B ⊑ C + C ⊑ A⊔B.
    let mut positive = df.build_ontology(vec![
        df.disjoint_classes(vec![a.clone(), b.clone()]),
        df.sub_class_of(a.clone(), c.clone()),
        df.sub_class_of(b.clone(), c.clone()),
        df.sub_class_of(c.clone(), union_ab.clone()),
    ]);
    df.auto_declare(&mut positive);
    let reasoner = api_reasoner(positive);
    assert!(
        reasoner
            .is_entailed(&df.disjoint_union(c.clone(), vec![a.clone(), b.clone()]))
            .expect("is_entailed"),
        "the decomposed premises must entail DisjointUnion(C,[A,B])"
    );

    // Negative: drop the coverage half `C ⊑ A⊔B` — C may be strictly larger,
    // so the DisjointUnion axiom is not entailed.
    let mut negative = df.build_ontology(vec![
        df.disjoint_classes(vec![a.clone(), b.clone()]),
        df.sub_class_of(a.clone(), c.clone()),
        df.sub_class_of(b.clone(), c.clone()),
    ]);
    df.auto_declare(&mut negative);
    let reasoner = api_reasoner(negative);
    assert!(
        !reasoner
            .is_entailed(&df.disjoint_union(c, vec![a, b]))
            .expect("is_entailed"),
        "without C ⊑ A⊔B the DisjointUnion axiom must NOT be entailed"
    );
    Ok(())
}

// ══════════════════════════════════════════════════════════════════════════════
// F-08 — presence axioms answered by content_key (cross-file re-parse)
// ══════════════════════════════════════════════════════════════════════════════

fn write_ofn(
    dir: &std::path::Path,
    name: &str,
    ontology_iri: &str,
    body: &str,
) -> std::path::PathBuf {
    let path = dir.join(name);
    let content = format!("Ontology(<{ontology_iri}>\n{body})\n");
    std::fs::write(&path, content).expect("fixture write");
    path
}

/// Cross-file presence: the premise *file* carries the Declaration /
/// AnnotationAssertion / Rule; the conclusion is the same content re-parsed
/// from its own file (its own parser-minted axiom ids). Content equality, not
/// identity, must answer `true` — at the `check_entailment` fast path *and*
/// on the semantic path (`check_entailment_semantic`), which used to fall
/// through to `_ => Ok(false)` for every presence axiom.
#[test]
fn presence_axioms_entailed_by_content_across_reparse() -> oxidowl::Result<()> {
    use oxidowl::ontology::axioms::{
        SWRLAtom, SWRLIArgument, SWRLRule, SWRLRuleAxiom, SWRLVariable,
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let body = r#"  Declaration(Class(<http://ex.org/A>))
  AnnotationAssertion(<http://ex.org/note> <http://ex.org/A> "hello")
"#;
    let premise = write_ofn(dir.path(), "premise.ofn", "http://ex.org/premise", body);
    let conclusion = write_ofn(
        dir.path(),
        "conclusion.ofn",
        "http://ex.org/conclusion",
        body,
    );

    let premise_onto = Ontology::from_file(&premise, None)?;
    let conclusion_onto = Ontology::from_file(&conclusion, None)?;
    assert!(!premise_onto.axioms().is_empty());
    // The two parses must disagree on ids (that is the whole point) but agree
    // on content.
    let premise_ids: Vec<_> = premise_onto.axioms().iter().map(|a| a.axiom_id()).collect();
    let conclusion_ids: Vec<_> = conclusion_onto
        .axioms()
        .iter()
        .map(|a| a.axiom_id())
        .collect();
    assert_ne!(
        premise_ids, conclusion_ids,
        "fixture bug: the two parses produced identical axiom ids"
    );

    let ref_onto = onto_ref(premise_onto);
    let mut stats = ReasoningStatistics::new();
    let mut cache = CacheManager::default();

    // 1. Public fast path.
    for axiom in conclusion_onto.axioms() {
        assert!(
            reasoner_check_entailment(&ref_onto, axiom, &mut stats, &mut cache)?,
            "content-equal presence axiom must be entailed across a re-parse: {axiom:?}"
        );
    }

    // 2. Semantic path directly — the `_ => Ok(false)` arms must answer by
    //    content too (this is the path the fast path used to mask).
    let tasks = ReasoningTaskService::new(TableauFactory::new(timeout_config())?);
    for axiom in conclusion_onto.axioms() {
        assert!(
            tasks.check_entailment_semantic(axiom, &ref_onto, &mut stats, &mut cache)?,
            "check_entailment_semantic must answer presence axioms by content: {axiom:?}"
        );
    }

    // 3. Absent content ⇒ not entailed (no false positive).
    let df = DF::new();
    let absent = df.declaration_axiom(Entity::Class(IRI::new(&format!("{EX}absent"))));
    assert!(
        !reasoner_check_entailment(&ref_onto, &absent, &mut stats, &mut cache)?,
        "an absent Declaration must not be entailed"
    );

    // 4. A Rule with equal content (different id) is entailed too.
    let var_x = SWRLVariable::new(IRI::new("urn:var#x"));
    let rule = SWRLRule::new(
        vec![SWRLAtom::ClassAtom {
            predicate: df.class_ce(format!("{EX}A")),
            argument: SWRLIArgument::Variable(var_x.clone()),
        }],
        vec![SWRLAtom::ClassAtom {
            predicate: df.class_ce(format!("{EX}B")),
            argument: SWRLIArgument::Variable(var_x),
        }],
    );

    let mut with_rule = Ontology::from_file(&premise, None)?;
    with_rule.add_axiom(Axiom::Rule(SWRLRuleAxiom::new(99_001, rule.clone())));
    let with_rule_ref = onto_ref(with_rule);
    let rebuilt = Axiom::Rule(SWRLRuleAxiom::new(99_002, rule));
    assert!(
        reasoner_check_entailment(&with_rule_ref, &rebuilt, &mut stats, &mut cache)?,
        "a content-equal Rule must be entailed (id differs)"
    );
    Ok(())
}

/// `Reasoner::check_entailment` without owning a whole Reasoner: build a
/// minimal service-level call through the public API.
fn reasoner_check_entailment(
    onto: &Arc<RwLock<Ontology>>,
    axiom: &Axiom,
    stats: &mut ReasoningStatistics,
    cache: &mut CacheManager,
) -> oxidowl::Result<bool> {
    let tasks = ReasoningTaskService::new(TableauFactory::new(timeout_config())?);
    tasks.check_entailment(axiom, onto, stats, cache)
}

// ══════════════════════════════════════════════════════════════════════════════
// F-09 — OWL 2 §11 global restrictions at load (HermiT-parity refusal)
// ══════════════════════════════════════════════════════════════════════════════

/// Non-simple (transitive) role in a `≥2` cardinality restriction: HermiT
/// rejects (probe `p5d`), so reasoning must refuse with `Err`.
#[test]
fn non_simple_role_in_cardinality_rejected_at_load() {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let mut ont = df.build_ontology(vec![
        df.transitive_object_property(r.clone()),
        df.sub_class_of(c, df.min_cardinality(2, r, a)),
    ]);
    df.auto_declare(&mut ont);
    assert_dl_global_restriction_error(ont, "cardinality on a transitive role");
}

/// `ObjectHasSelf` on a non-simple role (HermiT probe `p6`).
#[test]
fn non_simple_role_in_has_self_rejected_at_load() {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let c = df.class_ce(format!("{EX}C"));
    let mut ont = df.build_ontology(vec![
        df.transitive_object_property(r.clone()),
        df.sub_class_of(c, df.has_self(r)),
    ]);
    df.auto_declare(&mut ont);
    assert_dl_global_restriction_error(ont, "HasSelf on a transitive role");
}

/// The five §11.2 characteristic axioms all require simple roles (HermiT
/// probe `p7` for Functional). Each axiom is rejected on its own.
#[test]
fn non_simple_role_in_characteristic_axioms_rejected_at_load() {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));

    let characteristics: Vec<fn(&DF, oxidowl::ontology::ObjectPropertyExpression) -> Axiom> = vec![
        |df, p| df.functional_object_property(p),
        |df, p| df.inverse_functional_object_property(p),
        |df, p| df.irreflexive_object_property(p),
        |df, p| df.asymmetric_object_property(p),
        |df, p| df.disjoint_object_properties(vec![p, df.obj_prop(format!("{EX}S"))]),
    ];
    for (index, build) in characteristics.into_iter().enumerate() {
        let mut ont = df.build_ontology(vec![
            df.transitive_object_property(r.clone()),
            build(&df, r.clone()),
        ]);
        df.auto_declare(&mut ont);
        let mut reasoner = Reasoner::new(timeout_config()).expect("reasoner");
        reasoner.load_ontology(ont).expect("install must succeed");
        match reasoner.is_consistent() {
            Err(e) => assert!(
                e.to_string().contains("OWL 2 DL"),
                "case {index}: refusal must name the OWL 2 DL restriction, got: {e}"
            ),
            Ok(v) => panic!(
                "case {index}: non-simple role in a characteristic axiom must be refused, \
                 got {v}"
            ),
        }
    }
}

/// The spec's canonical **regular** chain hierarchy (§11.1 example: uncle and
/// aunt-in-law chains) must load and reason — HermiT probe `p4` accepts.
#[test]
fn regular_chain_hierarchy_accepted_at_load() -> oxidowl::Result<()> {
    let df = DF::new();
    let father = df.obj_prop(format!("{EX}hasFather"));
    let brother = df.obj_prop(format!("{EX}hasBrother"));
    let uncle = df.obj_prop(format!("{EX}hasUncle"));
    let wife = df.obj_prop(format!("{EX}hasWife"));
    let aunt = df.obj_prop(format!("{EX}hasAuntInLaw"));
    let mut ont = df.build_ontology(vec![
        df.sub_object_property_of(
            oxidowl::ontology::ObjectPropertyExpression::PropertyChain(vec![
                father.clone(),
                brother.clone(),
            ]),
            uncle.clone(),
        ),
        df.sub_object_property_of(
            oxidowl::ontology::ObjectPropertyExpression::PropertyChain(vec![uncle, wife]),
            aunt,
        ),
    ]);
    df.auto_declare(&mut ont);

    let r = reasoner_for(ont)?;
    assert!(
        r.is_consistent()?,
        "the spec's regular chain hierarchy must load and reason (HermiT accepts it)"
    );
    Ok(())
}

/// The spec's **irregular** chain hierarchy (brother and uncle defined in
/// terms of each other) must be refused: HermiT probe `p3` throws
/// "The given property hierarchy is not regular".
#[test]
fn irregular_chain_hierarchy_rejected_at_load() {
    let df = DF::new();
    let father = df.obj_prop(format!("{EX}hasFather"));
    let brother = df.obj_prop(format!("{EX}hasBrother"));
    let child = df.obj_prop(format!("{EX}hasChild"));
    let uncle = df.obj_prop(format!("{EX}hasUncle"));
    let mut ont = df.build_ontology(vec![
        df.sub_object_property_of(
            oxidowl::ontology::ObjectPropertyExpression::PropertyChain(vec![
                father,
                brother.clone(),
            ]),
            uncle.clone(),
        ),
        df.sub_object_property_of(
            oxidowl::ontology::ObjectPropertyExpression::PropertyChain(vec![child, uncle]),
            brother,
        ),
    ]);
    df.auto_declare(&mut ont);
    assert_dl_global_restriction_error(ont, "irregular chain hierarchy");
}

/// A legal ontology mixing transitivity, a chain and ordinary assertions must
/// be completely unaffected by the §11 gate (HermiT probes `p1`/`role_chain`
/// accept these shapes).
#[test]
fn legal_ontology_with_transitive_and_chains_unaffected() -> oxidowl::Result<()> {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}P"));
    let q = df.obj_prop(format!("{EX}Q"));
    let s = df.obj_prop(format!("{EX}S"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let j = df.named(format!("{EX}j"));
    let mut ont = df.build_ontology(vec![
        df.transitive_object_property(r.clone()),
        df.sub_object_property_of(
            oxidowl::ontology::ObjectPropertyExpression::PropertyChain(vec![p.clone(), q]),
            s.clone(),
        ),
        df.sub_object_property_of(p.clone(), r.clone()),
        df.class_assertion(a.clone(), i.clone()),
        df.object_property_assertion(p, i, j),
    ]);
    df.auto_declare(&mut ont);

    let r = reasoner_for(ont)?;
    assert!(
        r.is_consistent()?,
        "a legal transitive+chain ontology must reason normally (unaffected by F-09)"
    );
    Ok(())
}

/// Validator holes around `HasKey` (F-09):
/// 1. a `HasKey` whose *class operand* carries a non-simple cardinality must
///    be reported (§11.2 walks every class expression);
/// 2. a `HasKey` whose **object key property** is non-simple must be reported
///    (fix-plan red test `haskey_non_simple_key_rejected` — there was no
///    `Axiom::HasKey` arm in `validate_simple_roles` at all).
#[test]
fn haskey_class_operand_and_key_property_rejected_by_validator() {
    let df = DF::new();

    // Case 1: non-simple cardinality inside the key class expression.
    let r = df.obj_prop(format!("{EX}R"));
    let guard = df.min_cardinality(2, r.clone(), df.owl_thing());
    let mut operand_ont = df.build_ontology(vec![
        df.transitive_object_property(r.clone()),
        df.has_key(guard, vec![], vec![]),
    ]);
    df.auto_declare(&mut operand_ont);
    let validator = OWL2ProfileValidator::new();
    let report = validator
        .validate_profile(&operand_ont, OWL2Profile::DL)
        .unwrap();
    assert!(
        !report.is_valid(),
        "a HasKey class operand with a non-simple cardinality must be rejected: {:?}",
        report.violations
    );

    // Case 2: simple key class, non-simple (transitive) object key property.
    let key_prop = df.obj_prop(format!("{EX}keyProp"));
    let mut key_ont = df.build_ontology(vec![
        df.transitive_object_property(key_prop.clone()),
        df.has_key(df.owl_thing(), vec![key_prop], vec![]),
    ]);
    df.auto_declare(&mut key_ont);
    let validator = OWL2ProfileValidator::new();
    let report = validator
        .validate_profile(&key_ont, OWL2Profile::DL)
        .unwrap();
    assert!(
        !report.is_valid(),
        "a non-simple object key property in HasKey must be rejected: {:?}",
        report.violations
    );
}

/// Validator hole 2: `DisjointUnion` operands are class expressions and must
/// be walked exactly like `DisjointClasses` operands (§11.2).
#[test]
fn disjoint_union_operands_simple_role_rejected_by_validator() {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let c = df.class_ce(format!("{EX}C"));
    let bad_operand = df.min_cardinality(2, r.clone(), df.owl_thing());
    let mut ont = df.build_ontology(vec![
        df.transitive_object_property(r.clone()),
        df.disjoint_union(c, vec![bad_operand, df.class_ce(format!("{EX}B"))]),
    ]);
    df.auto_declare(&mut ont);

    let validator = OWL2ProfileValidator::new();
    let report = validator.validate_profile(&ont, OWL2Profile::DL).unwrap();
    assert!(
        !report.is_valid(),
        "a DisjointUnion operand with a non-simple cardinality must be rejected: {:?}",
        report.violations
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// F-10 — HasKey: object keys, data keys (value equality), complex guards
// ══════════════════════════════════════════════════════════════════════════════

/// Two `Person`s sharing the object key value must merge (`spouse(x,v) ∧
/// spouse(y,v) ⇒ x = y`).
#[test]
fn haskey_object_key_merges_individuals_sharing_value() -> oxidowl::Result<()> {
    let df = DF::new();
    let person = df.class_ce(format!("{EX}Person"));
    let spouse = df.obj_prop(format!("{EX}spouse"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let v = df.named(format!("{EX}v"));
    let mut ont = df.build_ontology(vec![
        df.has_key(person.clone(), vec![spouse.clone()], vec![]),
        df.class_assertion(person.clone(), x.clone()),
        df.class_assertion(person, y.clone()),
        df.object_property_assertion(spouse.clone(), x.clone(), v.clone()),
        df.object_property_assertion(spouse, y.clone(), v),
    ]);
    df.auto_declare(&mut ont);

    let reasoner = api_reasoner(ont);
    assert!(
        reasoner.is_consistent().expect("is_consistent"),
        "the key fixture must stay consistent"
    );
    assert!(
        reasoner
            .is_same_individual(&x, &y)
            .expect("is_same_individual"),
        "two Person individuals sharing the object key value must be the same individual"
    );
    Ok(())
}

/// Two `Person`s sharing a **data** key value must merge — the values are
/// compared as *literals* (`"123"^^xsd:string` vs `"123"`), not by label
/// string identity.
#[test]
fn haskey_data_key_merges_individuals_sharing_value() -> oxidowl::Result<()> {
    let df = DF::new();
    let person = df.class_ce(format!("{EX}Person"));
    let ssn = df.data_prop(format!("{EX}ssn"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.has_key(person.clone(), vec![], vec![ssn.clone()]),
        df.class_assertion(person.clone(), x.clone()),
        df.class_assertion(person, y.clone()),
        df.data_property_assertion(ssn.clone(), x.clone(), df.literal("123-45-6789")),
        df.data_property_assertion(ssn, y.clone(), df.literal("123-45-6789")),
    ]);
    df.auto_declare(&mut ont);

    let reasoner = api_reasoner(ont);
    assert!(
        reasoner.is_consistent().expect("is_consistent"),
        "the data-key fixture must stay consistent"
    );
    assert!(
        reasoner
            .is_same_individual(&x, &y)
            .expect("is_same_individual"),
        "two Person individuals sharing the data key value must be the same individual"
    );
    Ok(())
}

/// Distinct data key values must NOT merge (the fixture stays consistent and
/// the individuals stay different) — the over-eager-merge control.
#[test]
fn haskey_data_key_distinct_values_do_not_merge() -> oxidowl::Result<()> {
    let df = DF::new();
    let person = df.class_ce(format!("{EX}Person"));
    let ssn = df.data_prop(format!("{EX}ssn"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.has_key(person.clone(), vec![], vec![ssn.clone()]),
        df.class_assertion(person.clone(), x.clone()),
        df.class_assertion(person, y.clone()),
        df.data_property_assertion(ssn.clone(), x.clone(), df.literal("123-45-6789")),
        df.data_property_assertion(ssn, y.clone(), df.literal("999-99-9999")),
        df.different_individuals(vec![x.clone(), y.clone()]),
    ]);
    df.auto_declare(&mut ont);

    let reasoner = api_reasoner(ont);
    assert!(
        reasoner.is_consistent().expect("is_consistent"),
        "distinct key values must not force a merge (must stay consistent)"
    );
    assert!(
        !reasoner
            .is_same_individual(&x, &y)
            .expect("is_same_individual"),
        "distinct data key values must not merge the individuals"
    );
    Ok(())
}

/// The key *class guard* may be a complex class expression: membership is
/// semantic (`node_satisfies_expression`), so two individuals asserted into
/// the conjuncts separately still count as key members.
#[test]
fn haskey_complex_class_guard_merges_members() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let guard = df.intersection_of(vec![a.clone(), b.clone()]);
    let p = df.obj_prop(format!("{EX}p"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let v = df.named(format!("{EX}v"));
    let mut ont = df.build_ontology(vec![
        df.has_key(guard, vec![p.clone()], vec![]),
        df.class_assertion(a.clone(), x.clone()),
        df.class_assertion(b.clone(), x.clone()),
        df.class_assertion(a, y.clone()),
        df.class_assertion(b, y.clone()),
        df.object_property_assertion(p.clone(), x.clone(), v.clone()),
        df.object_property_assertion(p, y.clone(), v),
    ]);
    df.auto_declare(&mut ont);

    let reasoner = api_reasoner(ont);
    assert!(
        reasoner.is_consistent().expect("is_consistent"),
        "the complex-guard key fixture must stay consistent"
    );
    assert!(
        reasoner
            .is_same_individual(&x, &y)
            .expect("is_same_individual"),
        "HasKey(A ⊓ B, p) must merge two members of A ⊓ B sharing the key value"
    );
    Ok(())
}

/// Traditional-engine twin of the data-key pin: the executor's HasKey rule
/// must compare data successors by *literal **value*** — the key values here
/// are the same decimal (`1.0` ≡ `1.00`) under different lexical spellings,
/// so neither the label scan (the old `Nominal`-only code always came back
/// empty) nor the DL clause (its terms are the raw lexical strings) can
/// detect the match; only `DatatypeValidator::literal_values_equal` can. The
/// value is reached through a sub-property of the key (`ssn`), which the RBox
/// data-inclusion pass propagates. The fixture asserts `x ≠ y`, so a correct
/// merge is a clash ⇒ unsatisfiable.
#[test]
fn haskey_data_key_merges_traditional() -> oxidowl::Result<()> {
    use oxidowl::core::tableau::TableauState;

    let df = DF::new();
    let person = df.class_ce(format!("{EX}Person"));
    let ssn = df.data_prop(format!("{EX}ssn"));
    let sub_ssn = df.data_prop(format!("{EX}subSsn"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.has_key(person.clone(), vec![], vec![ssn.clone()]),
        df.sub_data_property_of(sub_ssn.clone(), ssn.clone()),
        df.class_assertion(person.clone(), x.clone()),
        df.class_assertion(person, y.clone()),
        df.data_property_assertion(
            sub_ssn.clone(),
            x.clone(),
            df.typed_literal("1.0", &format!("{XSD}decimal")),
        ),
        df.data_property_assertion(
            sub_ssn,
            y.clone(),
            df.typed_literal("1.00", &format!("{XSD}decimal")),
        ),
        df.different_individuals(vec![x, y]),
    ]);
    df.auto_declare(&mut ont);

    let factory = TableauFactory::new(timeout_config())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(&ont)?;
    let state = tableau.run()?;
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "traditional engine: value-equal data key values (1.0 ≡ 1.00, through a \
         sub-property) must clash with DifferentIndividuals (F-10 data-key value equality)"
    );
    Ok(())
}

/// Traditional-engine twin of the complex-guard pin: the executor's HasKey
/// member scan must match the guard *semantically* (`A ⊓ B` satisfied by two
/// separate conjunct labels), not by one literal `Complex(A ⊓ B)` label that
/// never exists.
#[test]
fn haskey_complex_class_guard_merges_traditional() -> oxidowl::Result<()> {
    use oxidowl::core::tableau::TableauState;

    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let guard = df.intersection_of(vec![a.clone(), b.clone()]);
    let p = df.obj_prop(format!("{EX}p"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let v = df.named(format!("{EX}v"));
    let mut ont = df.build_ontology(vec![
        df.has_key(guard, vec![p.clone()], vec![]),
        df.class_assertion(a.clone(), x.clone()),
        df.class_assertion(b.clone(), x.clone()),
        df.class_assertion(a, y.clone()),
        df.class_assertion(b, y.clone()),
        df.object_property_assertion(p.clone(), x.clone(), v.clone()),
        df.object_property_assertion(p, y.clone(), v),
        df.different_individuals(vec![x, y]),
    ]);
    df.auto_declare(&mut ont);

    let factory = TableauFactory::new(timeout_config())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(&ont)?;
    let state = tableau.run()?;
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "traditional engine: HasKey(A ⊓ B, p) must merge members satisfying \
         the guard semantically (F-10 complex guard)"
    );
    Ok(())
}

/// Traditional-engine distinct-**object**-values pin: two key members with
/// *different* key successors and `x ≠ y` must stay distinct — the key
/// precondition (shared values) has to be checked *before* the inequality
/// clash, otherwise every two known-distinct members collide (a false
/// inconsistency).
#[test]
fn haskey_object_key_distinct_values_traditional() -> oxidowl::Result<()> {
    use oxidowl::core::tableau::TableauState;

    let df = DF::new();
    let person = df.class_ce(format!("{EX}Person"));
    let spouse = df.obj_prop(format!("{EX}spouse"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let v1 = df.named(format!("{EX}v1"));
    let v2 = df.named(format!("{EX}v2"));
    let mut ont = df.build_ontology(vec![
        df.has_key(person.clone(), vec![spouse.clone()], vec![]),
        df.class_assertion(person.clone(), x.clone()),
        df.class_assertion(person, y.clone()),
        df.object_property_assertion(spouse.clone(), x.clone(), v1.clone()),
        df.object_property_assertion(spouse, y.clone(), v2.clone()),
        df.different_individuals(vec![x, y]),
        df.different_individuals(vec![v1, v2]),
    ]);
    df.auto_declare(&mut ont);

    let factory = TableauFactory::new(timeout_config())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(&ont)?;
    let state = tableau.run()?;
    assert_eq!(
        state,
        TableauState::Satisfiable,
        "traditional engine: distinct object key values must NOT merge or clash \
         (F-10 key precondition before the inequality)"
    );
    Ok(())
}

/// Traditional-engine distinct-**data**-values twin of the object pin above.
#[test]
fn haskey_data_key_distinct_values_traditional() -> oxidowl::Result<()> {
    use oxidowl::core::tableau::TableauState;

    let df = DF::new();
    let person = df.class_ce(format!("{EX}Person"));
    let ssn = df.data_prop(format!("{EX}ssn"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.has_key(person.clone(), vec![], vec![ssn.clone()]),
        df.class_assertion(person.clone(), x.clone()),
        df.class_assertion(person, y.clone()),
        df.data_property_assertion(ssn.clone(), x.clone(), df.literal("111-11-1111")),
        df.data_property_assertion(ssn, y.clone(), df.literal("999-99-9999")),
        df.different_individuals(vec![x, y]),
    ]);
    df.auto_declare(&mut ont);

    let factory = TableauFactory::new(timeout_config())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(&ont)?;
    let state = tableau.run()?;
    assert_eq!(
        state,
        TableauState::Satisfiable,
        "traditional engine: distinct data key values must NOT merge or clash \
         (F-10 key precondition before the inequality)"
    );
    Ok(())
}

// ══════════════════════════════════════════════════════════════════════════════
// F-11 — DatatypeDefinition entailment + contradiction
// ══════════════════════════════════════════════════════════════════════════════

/// An identical `DatatypeDefinition` (rebuilt with a different parser id) is
/// entailed; a *different* definition of the same datatype is not.
#[test]
fn datatype_definition_entailed_by_content() -> oxidowl::Result<()> {
    let df = DF::new();
    let definition = |min: i64| {
        Axiom::DatatypeDefinition(DatatypeDefinitionAxiom {
            id: df.next_id(),
            datatype: df.iri(&format!("{EX}MyInt")),
            data_range: df.data_range_restriction(
                &df.iri(&format!("{XSD}integer")),
                vec![(df.iri(&format!("{XSD}minInclusive")), df.int_literal(min))],
            ),
            annotations: vec![],
        })
    };

    let mut onto = df.build_ontology(vec![definition(0)]);
    df.auto_declare(&mut onto);
    let ref_onto = onto_ref(onto);

    let mut stats = ReasoningStatistics::new();
    let mut cache = CacheManager::default();

    // Content-equal, different id ⇒ entailed.
    assert!(
        reasoner_check_entailment(&ref_onto, &definition(0), &mut stats, &mut cache)?,
        "an identical DatatypeDefinition must be entailed by content"
    );
    // Different defining range ⇒ NOT entailed.
    assert!(
        !reasoner_check_entailment(&ref_onto, &definition(42), &mut stats, &mut cache)?,
        "a DatatypeDefinition with a different defining range must not be entailed"
    );
    Ok(())
}

/// A literal outside the defining range of a user-defined datatype is a
/// datatype clash: the ontology must be inconsistent (path (a) — the
/// `DatatypeValidator` registration in `load_ontology`).
#[test]
fn datatype_definition_contradiction_detected() -> oxidowl::Result<()> {
    let df = DF::new();
    let dt = df.iri(&format!("{EX}MyInt"));
    let definition = Axiom::DatatypeDefinition(DatatypeDefinitionAxiom {
        id: df.next_id(),
        datatype: dt.clone(),
        data_range: df.data_range_restriction(
            &df.iri(&format!("{XSD}integer")),
            vec![(df.iri(&format!("{XSD}minInclusive")), df.int_literal(0))],
        ),
        annotations: vec![],
    });
    let p = df.data_prop(format!("{EX}p"));
    let a = df.named(format!("{EX}a"));
    // "-1"^^MyInt is outside minInclusive 0 ⇒ ill-typed ⇒ clash.
    let ill_typed = df.data_property_assertion(
        p,
        a,
        oxidowl::ontology::Literal {
            value: "-1".to_string(),
            datatype: url::Url::parse(&format!("{EX}MyInt")).ok(),
            language: None,
        },
    );
    let mut onto = df.build_ontology(vec![definition, ill_typed]);
    df.auto_declare(&mut onto);

    let r = reasoner_for(onto)?;
    assert!(
        !r.is_consistent()?,
        "an ill-typed literal of a defined datatype must make the ontology inconsistent"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// ⊤-GCI application — `SubClassOf(owl:Thing, φ)` must reach ABox nodes
// (W3C WebOnt-description-logic-617/626/630)
// ════════════════════════════════════════════════════════════════════════════
//
// No individual node used to carry `owl:Thing`, so the registered forward
// rule `owl:Thing → φ` never fired and every `⊤ ⊑ φ` GCI was invisible to
// the traditional tableau (fixtures built on `⊤ ⊑ ≤1 R.⊤` stayed wrongly
// "consistent"). `Tableau::thing_label` now stamps nominals and existential
// witnesses at creation; root stays exempt (TBox encoding) and data-value
// nodes are literals, not individuals.

/// Consistency on the **traditional** tableau, pinned past the factory's
/// `OXIDOWL_HYPER` dispatch: `TableauBuilder::build_for_consistency` is
/// exactly the builder the factory's traditional branch runs, so the verdict
/// cannot flip with the ambient engine env (F30 ruling: default traditional).
fn traditional_consistent(onto: &Ontology) -> oxidowl::Result<bool> {
    let factory = TableauFactory::new(timeout_config())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(onto)?;
    Ok(tableau.run()? != oxidowl::core::tableau::TableauState::Unsatisfiable)
}

/// `⊤ ⊑ ≤1 R.⊤` must reach a **nominal**: two R-successors known distinct
/// (`DifferentIndividuals`) cannot merge, so the bound is violated and the
/// ontology is inconsistent. Without the `owl:Thing` stamp the GCI's forward
/// rule never fires here and this stayed "consistent".
#[test]
fn top_gci_max_cardinality_reaches_nominal_is_inconsistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.owl_thing(),
            df.max_cardinality(1, r.clone(), df.owl_thing()),
        ),
        df.object_property_assertion(r.clone(), i.clone(), x.clone()),
        df.object_property_assertion(r, i, y.clone()),
        df.different_individuals(vec![x, y]),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "⊤ ⊑ ≤1 R.⊤ must reach the nominal: two distinct R-successors violate the bound \
         (W3C WebOnt-description-logic-617/630 shape)"
    );
    Ok(())
}

/// Control: the same GCI with a *single* successor is satisfied — the bound
/// alone must not make the ontology inconsistent.
#[test]
fn top_gci_max_cardinality_single_successor_stays_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.owl_thing(),
            df.max_cardinality(1, r.clone(), df.owl_thing()),
        ),
        df.object_property_assertion(r, i, x),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "⊤ ⊑ ≤1 R.⊤ with a single R-successor is satisfied (control)"
    );
    Ok(())
}

/// Control: two known-distinct successors *without* the GCI carry no bound
/// to violate — proves the verdict above is driven by the GCI, not by the
/// successor set alone.
#[test]
fn distinct_successors_without_top_gci_stay_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.object_property_assertion(r.clone(), i.clone(), x.clone()),
        df.object_property_assertion(r, i, y.clone()),
        df.different_individuals(vec![x, y]),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "distinct successors without ⊤ ⊑ ≤1 R.⊤ must stay consistent (control)"
    );
    Ok(())
}

/// The GCI must reach **existential witnesses** too: `A ≡ ∃R.B` puts the
/// witness `w1` on the tableau through the SOME rule, `B ≡ ∃R.C ⊓ ∃R.D`
/// with `C, D` disjoint gives `w1` two non-mergeable R-successors, and only
/// if `w1` carries `owl:Thing` does `⊤ ⊑ ≤1 R.⊤` apply *at `w1`* and clash.
#[test]
fn top_gci_max_cardinality_reaches_witness_is_inconsistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.owl_thing(),
            df.max_cardinality(1, r.clone(), df.owl_thing()),
        ),
        df.equivalent_classes(vec![a.clone(), df.some_values_from(r.clone(), b.clone())]),
        df.equivalent_classes(vec![
            b,
            df.intersection_of(vec![
                df.some_values_from(r.clone(), c.clone()),
                df.some_values_from(r, d.clone()),
            ]),
        ]),
        df.disjoint_classes(vec![c, d]),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "⊤ ⊑ ≤1 R.⊤ must reach the SOME-created witness, whose two fillers \
         cannot merge (disjoint C/D) — the bound is violated at the witness"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// Equivalence operands must not be seeded on the Root node (W3C WebOnt-I5.2-003/005)
// ════════════════════════════════════════════════════════════════════════════
//
// Root labels are clash- and clause-exempt TBox encodings; seeding `C1 ≡ C2`
// operands there queued the operands' rules *at the root*, so SOME created
// real successors of the root and the inline ALL-propagation copied the root's
// `∀R.C` fillers onto them — a genuine witness then carried constraints no
// individual asserted. With an empty ABox that turned a HermiT-consistent
// ontology inconsistent. Equivalence consequences must flow only through the
// global forward rules at nodes that actually carry an operand.

/// The I5.2-003 shape: an unsatisfiable *local* class `N` (`≥1p ⊓ ≤0p`),
/// `A ≡ ∃q.⊤`, `notA ≡ ∀q.N` — **no ABox**, so nothing forces any q-successor
/// into `N`: the ontology must stay consistent.
#[test]
fn equivalence_root_seeding_empty_abox_stays_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let not_a = df.class_ce(format!("{EX}notA"));
    let n = df.class_ce(format!("{EX}N"));
    let q = df.obj_prop(format!("{EX}Q"));
    let p = df.obj_prop(format!("{EX}P"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(n.clone(), df.min_cardinality(1, p.clone(), df.owl_thing())),
        df.sub_class_of(n.clone(), df.max_cardinality(0, p, df.owl_thing())),
        df.equivalent_classes(vec![a, df.some_values_from(q.clone(), df.owl_thing())]),
        df.equivalent_classes(vec![not_a, df.all_values_from(q, n)]),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "an empty-ABox ontology must not become inconsistent through root-seeded \
         equivalence rules (W3C WebOnt-I5.2-003/005 shape)"
    );
    Ok(())
}

/// The same TBox with an individual asserted in **both** operands: the real
/// node's q-successor must land in `N` through the *global* forward rules and
/// clash — proving the root-seeding removal did not weaken equivalence
/// reasoning where it belongs.
#[test]
fn equivalence_consequences_still_reach_real_nodes() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let not_a = df.class_ce(format!("{EX}notA"));
    let n = df.class_ce(format!("{EX}N"));
    let q = df.obj_prop(format!("{EX}Q"));
    let p = df.obj_prop(format!("{EX}P"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(n.clone(), df.min_cardinality(1, p.clone(), df.owl_thing())),
        df.sub_class_of(n.clone(), df.max_cardinality(0, p, df.owl_thing())),
        df.equivalent_classes(vec![
            a.clone(),
            df.some_values_from(q.clone(), df.owl_thing()),
        ]),
        df.equivalent_classes(vec![not_a.clone(), df.all_values_from(q, n)]),
        df.class_assertion(a, i.clone()),
        df.class_assertion(not_a, i),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "an individual in A and notA must put its q-successor into the \
         unsatisfiable class N through the global forward rules"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// Handoff A/B/C — data-rule gaps (W3C fixtures, B4a repros)
// ════════════════════════════════════════════════════════════════════════════
//
// A: a ∀-rule that completed while the predecessor had *zero* data
//    successors must be re-queued when a successor is later minted, and the
//    mint itself must respect the node's ∀ labels (`Consistent owl:real
//    range with DataOneOf` must mint `-0`, not `-INF`).
// B: for a top `≥n` filler the mint source is the node's own ∀-range, so
//    `≥2` against a one-distinct-value range clashes instead of minting
//    value-less placeholders no ∀-check can see.
// C: `DataHasValue(P, v)` must build a label-match forward rule.

const BYTE: &str = "http://www.w3.org/2001/XMLSchema#byte";

/// Handoff A — `Inconsistent Byte Filler`: the ∃ mints `6542145`, which is
/// outside `xsd:byte`; the ∀-rule must be re-checked against the fresh
/// successor (it completed earlier with zero successors).
#[test]
fn data_forall_rechecked_after_some_mint_out_of_range() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let dp = df.data_prop(format!("{EX}dp"));
    let big = df.typed_literal("6542145", "http://www.w3.org/2001/XMLSchema#integer");
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.data_all_values_from(dp.clone(), df.data_range_dt(BYTE)),
        ),
        df.class_assertion(a.clone(), i.clone()),
        df.class_assertion(
            df.data_some_values_from(dp, df.data_range_one_of(vec![big])),
            i,
        ),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "an ∃-minted value outside the node's completed ∀range must clash \
         (W3C Inconsistent Byte Filler)"
    );
    Ok(())
}

/// Control: an in-range mint satisfies both constraints.
#[test]
fn data_forall_satisfied_by_in_range_mint() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let dp = df.data_prop(format!("{EX}dp"));
    let small = df.typed_literal("7", BYTE);
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.data_all_values_from(dp.clone(), df.data_range_dt(BYTE)),
        ),
        df.class_assertion(a.clone(), i.clone()),
        df.class_assertion(
            df.data_some_values_from(dp, df.data_range_one_of(vec![small])),
            i,
        ),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "an in-range ∃-mint under a ∀byte constraint must stay consistent (control)"
    );
    Ok(())
}

/// Handoff A (mint filter) — the passing twin of `Minus Infinity`: of the
/// two ∃-candidates `-INF` violates `∀owl:real` and `-0` satisfies it, so
/// the mint must pick `-0` and the ontology stays consistent.
#[test]
fn data_some_mint_skips_candidates_violating_universals() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let dp = df.data_prop(format!("{EX}dp"));
    let minus_inf = df.typed_literal("-INF", "http://www.w3.org/2001/XMLSchema#float");
    let minus_zero = df.typed_literal("-0", "http://www.w3.org/2001/XMLSchema#integer");
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.data_all_values_from(
                dp.clone(),
                df.data_range_dt("http://www.w3.org/2002/07/owl#real"),
            ),
        ),
        df.sub_class_of(
            a.clone(),
            df.data_some_values_from(
                dp.clone(),
                df.data_range_one_of(vec![minus_inf, minus_zero]),
            ),
        ),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "the ∃-mint must skip -INF (violates ∀owl:real) and pick -0 \
         (W3C Consistent owl:real range with DataOneOf)"
    );
    Ok(())
}

/// Handoff B — `New-Feature-Rational-002`: `≥2 dp.⊤` against
/// `∀dp.{0.5^^decimal, 1/2^^rational}` — the two literals are value-equal,
/// so the range holds ONE distinct value and ≥2 must clash (the old code
/// minted value-less placeholders that the ∀-rule treats as wildcards).
#[test]
fn data_at_least_two_clashes_against_one_distinct_universal_value() -> oxidowl::Result<()> {
    let df = DF::new();
    let i = df.named(format!("{EX}i"));
    let dp = df.data_prop(format!("{EX}dp"));
    let half = df.typed_literal("0.5", "http://www.w3.org/2001/XMLSchema#decimal");
    let rational_half = df.typed_literal("1/2", "http://www.w3.org/2002/07/owl#rational");
    let at_least_two = oxidowl::ontology::ClassExpression::DataMinCardinality {
        property: dp.clone(),
        cardinality: 2,
        filler: df.data_range_dt("http://www.w3.org/2000/01/rdf-schema#Literal"),
    };
    let mut ont = df.build_ontology(vec![
        df.class_assertion(at_least_two, i.clone()),
        df.class_assertion(
            df.data_all_values_from(dp, df.data_range_one_of(vec![half, rational_half])),
            i,
        ),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "≥2 against a one-distinct-value ∀range must clash \
         (W3C New-Feature-Rational-002)"
    );
    Ok(())
}

/// Control for B: a ∀-range with two genuinely distinct values satisfies ≥2.
#[test]
fn data_at_least_two_ok_with_two_distinct_universal_values() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let dp = df.data_prop(format!("{EX}dp"));
    let seven = df.int_literal(7);
    let eight = df.int_literal(8);
    let at_least_two = oxidowl::ontology::ClassExpression::DataMinCardinality {
        property: dp.clone(),
        cardinality: 2,
        filler: df.data_range_dt("http://www.w3.org/2000/01/rdf-schema#Literal"),
    };
    let mut ont = df.build_ontology(vec![
        df.class_assertion(at_least_two, i.clone()),
        df.class_assertion(
            df.data_all_values_from(dp, df.data_range_one_of(vec![seven, eight])),
            i,
        ),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "≥2 with two distinct values in the ∀range must stay consistent (control)"
    );
    Ok(())
}

/// Handoff C — `inconsistent-integer-filler`: the `DataHasValue` antecedent
/// must build a forward rule so `Eighteen(a)` is derived against the
/// asserted `¬Eighteen(a)`.
#[test]
fn data_has_value_antecedent_builds_forward_rule() -> oxidowl::Result<()> {
    let df = DF::new();
    let eighteen = df.class_ce(format!("{EX}Eighteen"));
    let has_age = df.data_prop(format!("{EX}hasAge"));
    let i = df.named(format!("{EX}i"));
    let eighteen_literal = df.typed_literal("18", "http://www.w3.org/2001/XMLSchema#integer");
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.data_has_value(has_age.clone(), eighteen_literal.clone()),
            eighteen.clone(),
        ),
        df.class_assertion(df.data_has_value(has_age, eighteen_literal), i.clone()),
        df.class_assertion(df.complement_of(eighteen), i),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "DataHasValue(hasAge, 18) must derive Eighteen against ¬Eighteen \
         (W3C inconsistent-integer-filler)"
    );
    Ok(())
}

/// Control for C: without the `SubClassOf` the two assertions do not clash.
#[test]
fn data_has_value_without_subclass_antecedent_stays_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let eighteen = df.class_ce(format!("{EX}Eighteen"));
    let has_age = df.data_prop(format!("{EX}hasAge"));
    let i = df.named(format!("{EX}i"));
    let eighteen_literal = df.typed_literal("18", "http://www.w3.org/2001/XMLSchema#integer");
    let mut ont = df.build_ontology(vec![
        df.class_assertion(df.data_has_value(has_age, eighteen_literal), i.clone()),
        df.class_assertion(df.complement_of(eighteen), i),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "DataHasValue without the SubClassOf derives nothing (control)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// OWL 2 special-vocabulary properties (W3C New-Feature-Bottom/Top-*-001)
// ════════════════════════════════════════════════════════════════════════════
//
// `owl:bottom{Object,Data}Property` relates no pair, so an existential over it
// can never be witnessed; `¬∃owl:topObjectProperty.⊤` demands an empty
// domain (top relates every pair, the domain is non-empty).

const BOTTOM_OBJ: &str = "http://www.w3.org/2002/07/owl#bottomObjectProperty";
const BOTTOM_DATA: &str = "http://www.w3.org/2002/07/owl#bottomDataProperty";
const TOP_OBJ: &str = "http://www.w3.org/2002/07/owl#topObjectProperty";

/// `i : ∃owl:bottomObjectProperty.⊤` — no triple can witness it.
#[test]
fn bottom_object_property_existential_is_inconsistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![df.class_assertion(
        df.some_values_from(df.obj_prop(BOTTOM_OBJ), df.owl_thing()),
        i,
    )]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "an existential over owl:bottomObjectProperty must clash \
         (W3C New-Feature-BottomObjectProperty-001)"
    );
    Ok(())
}

/// `i : ∃owl:bottomDataProperty.rdfs:Literal` — the data twin.
#[test]
fn bottom_data_property_existential_is_inconsistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![df.class_assertion(
        df.data_some_values_from(
            df.data_prop(BOTTOM_DATA),
            df.data_range_dt("http://www.w3.org/2000/01/rdf-schema#Literal"),
        ),
        i,
    )]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "a data existential over owl:bottomDataProperty must clash \
         (W3C New-Feature-BottomDataProperty-001)"
    );
    Ok(())
}

/// `i : ¬∃owl:topObjectProperty.⊤` — top relates every pair in the
/// non-empty domain, so the negation is unsatisfiable.
#[test]
fn negated_top_object_property_existential_is_inconsistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![df.class_assertion(
        df.complement_of(df.some_values_from(df.obj_prop(TOP_OBJ), df.owl_thing())),
        i,
    )]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "¬∃owl:topObjectProperty.⊤ must clash \
         (W3C New-Feature-TopObjectProperty-001)"
    );
    Ok(())
}

/// Control: the *negation* of a bottom-property existential is satisfiable
/// (bottom relates nothing, so the negation holds everywhere).
#[test]
fn negated_bottom_object_property_existential_stays_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![df.class_assertion(
        df.complement_of(df.some_values_from(df.obj_prop(BOTTOM_OBJ), df.owl_thing())),
        i,
    )]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "¬∃owl:bottomObjectProperty.⊤ holds in every model (control)"
    );
    Ok(())
}

/// Control: an ordinary role's existential and its negation are both
/// satisfiable — the special-vocabulary clash must not over-fire.
#[test]
fn ordinary_role_existential_and_negation_stay_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.class_assertion(df.some_values_from(r.clone(), df.owl_thing()), i.clone()),
        df.class_assertion(df.complement_of(df.some_values_from(r, df.owl_thing())), x),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "∃R.⊤ on one individual and ¬∃R.⊤ on another must stay consistent (control)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// `⊤ ≡ ⊥` through the equivalence closure (W3C WebOnt-Thing-003)
// ════════════════════════════════════════════════════════════════════════════

/// Direct `EquivalentClasses(owl:Thing, owl:Nothing)`: the domain would be
/// empty, which OWL 2 forbids. No node ever carries both operands (empty
/// ABox), so the check lives on the closure in `load_ontology`.
#[test]
fn top_bottom_equivalence_is_inconsistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![df.owl_thing(), df.owl_nothing()]),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "EquivalentClasses(owl:Thing, owl:Nothing) must be inconsistent \
         (W3C WebOnt-Thing-003)"
    );
    Ok(())
}

/// The *chained* form: `A ≡ ⊤` and `A ≡ ⊥` put Thing and Nothing in one
/// closure class — the closure, not the axiom operands, is what the check
/// must see.
#[test]
fn chained_top_bottom_equivalence_is_inconsistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![a.clone(), df.owl_thing()]),
        df.equivalent_classes(vec![a, df.owl_nothing()]),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "an equivalence chain joining owl:Thing to owl:Nothing must be inconsistent"
    );
    Ok(())
}

/// Control: a run-of-the-mill equivalence stays consistent.
#[test]
fn ordinary_equivalence_stays_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let mut ont = df.build_ontology(vec![df.equivalent_classes(vec![a, b])]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "EquivalentClasses(A, B) alone must stay consistent (control)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// Functional *data* property with distinct literals (W3C WebOnt-miscellaneous-203/204)
// ════════════════════════════════════════════════════════════════════════════
//
// The corpus declares `<owl:FunctionalProperty/>` *before* the property's
// `DatatypeProperty` typing, so the parser mints the object-typed axiom. The
// RBox cache must route that functionality to the *data* side only — leaving
// it in the object list as well lets the object merge collapse the two data
// value nodes before the distinct-literals clash can fire.

/// Properly-typed `FunctionalDataProperty` + two distinct literals.
#[test]
fn functional_data_property_two_distinct_literals_is_inconsistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let dp = df.data_prop(format!("{EX}fp"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(dp.clone()),
        df.data_property_assertion(dp.clone(), i.clone(), df.int_literal(1)),
        df.data_property_assertion(dp, i, df.int_literal(2)),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "a functional data property with two distinct literals must clash"
    );
    Ok(())
}

/// The corpus shape: the functionality axiom is object-typed (minted before
/// the data typing was known) but the property is used with literals —
/// functionality must still be enforced on the data side, and the object
/// merge must NOT collapse the value nodes first.
#[test]
fn object_typed_functionality_on_data_used_property_still_clashes() -> oxidowl::Result<()> {
    let df = DF::new();
    let dp_iri = format!("{EX}fp2");
    let dp = df.data_prop(dp_iri.clone());
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        // What the parser mints for `<owl:FunctionalProperty/>` preceding
        // `<owl:DatatypeProperty/>`:
        oxidowl::ontology::Axiom::FunctionalObjectProperty(
            oxidowl::ontology::axioms::FunctionalObjectPropertyAxiom {
                id: df.next_id(),
                property: df.obj_prop(&dp_iri),
                annotations: vec![],
            },
        ),
        // The data typing that the parser learns afterwards:
        oxidowl::ontology::Axiom::Declaration(oxidowl::ontology::axioms::DeclarationAxiom {
            id: df.next_id(),
            entity: oxidowl::ontology::axioms::Entity::DataProperty(oxidowl::ontology::IRI::new(
                &dp_iri,
            )),
        }),
        df.data_property_assertion(dp.clone(), i.clone(), df.int_literal(1)),
        df.data_property_assertion(dp, i, df.int_literal(2)),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "object-typed functionality on a data-used IRI must clash on the data side \
         (W3C WebOnt-miscellaneous-203/204)"
    );
    Ok(())
}

/// Control: the same value asserted twice dedups — no clash.
#[test]
fn functional_data_property_repeated_value_stays_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let dp = df.data_prop(format!("{EX}fp3"));
    let i = df.named(format!("{EX}i"));
    let one = df.int_literal(7);
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(dp.clone()),
        df.data_property_assertion(dp.clone(), i.clone(), one.clone()),
        df.data_property_assertion(dp, i, one),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "a repeated identical literal must not clash (control)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// Merge successor inheritance (W3C DisjointDataProperties-002, fp-differentFrom)
// ════════════════════════════════════════════════════════════════════════════
//
// `merge_nodes_inner` redirects the edge list but the successor-index swap
// only covers *incoming* edges — the survivor must inherit the merged-away
// node's *outgoing* successors, or the §8b/§8c value sweeps and the
// `multi_successor_roles` gate (rebuilt from the index) never see them.

/// `SameIndividual(Peter, Peter_Griffin)` merges the two named individuals;
/// the survivor must carry BOTH data values so the disjoint-pair sweep fires.
#[test]
fn disjoint_data_properties_clash_after_same_individual_merge() -> oxidowl::Result<()> {
    let df = DF::new();
    let name = df.data_prop(format!("{EX}hasName"));
    let addr = df.data_prop(format!("{EX}hasAddress"));
    let peter = df.named(format!("{EX}Peter"));
    let griffin = df.named(format!("{EX}Peter_Griffin"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_data_properties(vec![name.clone(), addr.clone()]),
        df.data_property_assertion(name, peter.clone(), df.literal("Peter Griffin")),
        df.data_property_assertion(addr, griffin.clone(), df.literal("Peter Griffin")),
        df.same_individual(vec![peter, griffin]),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "after SameIndividual the survivor holds two disjoint data properties \
         with the same value — must clash (W3C DisjointDataProperties-002)"
    );
    Ok(())
}

/// Functional object property: after `SameIndividual(Y1, Y2)` the survivor
/// has two fp-successors known distinct — functionality must clash.
#[test]
fn functional_object_property_clashes_after_same_individual_merge() -> oxidowl::Result<()> {
    let df = DF::new();
    let fp = df.obj_prop(format!("{EX}fp"));
    let y1 = df.named(format!("{EX}Y1"));
    let y2 = df.named(format!("{EX}Y2"));
    let x1 = df.named(format!("{EX}X1"));
    let x2 = df.named(format!("{EX}X2"));
    let mut ont = df.build_ontology(vec![
        df.functional_object_property(fp.clone()),
        df.object_property_assertion(fp.clone(), y2.clone(), x2.clone()),
        df.object_property_assertion(fp, y1.clone(), x1.clone()),
        df.different_individuals(vec![x1, x2]),
        df.same_individual(vec![y1, y2]),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "after SameIndividual the survivor's two fp-successors are known distinct — \
         functionality must clash (W3C owl2-rl-rules-fp-differentFrom)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// HasKey applies to named individuals only (W3C New-Feature-Keys-007)
// ════════════════════════════════════════════════════════════════════════════

/// The Key-007 shape with a disjointness kicker: the anonymous
/// `marriedTo`-witness shares Peter's SSN (and is a `Person` through
/// `Man ⊑ Person`) but carries `¬C` while Peter carries `C`. If the key rule
/// merged the witness with Peter, the labels would clash — the ontology must
/// stay consistent because HasKey never forces an anonymous filler equal to a
/// named individual.
#[test]
fn has_key_does_not_merge_anonymous_witness() -> oxidowl::Result<()> {
    let df = DF::new();
    let person = df.class_ce(format!("{EX}Person"));
    let man = df.class_ce(format!("{EX}Man"));
    let c = df.class_ce(format!("{EX}C"));
    let ssn = df.data_prop(format!("{EX}hasSSN"));
    let married = df.obj_prop(format!("{EX}marriedTo"));
    let peter = df.named(format!("{EX}Peter"));
    let lois = df.named(format!("{EX}Lois"));
    let key_literal = df.literal("123-45-6789");
    let mut ont = df.build_ontology(vec![
        df.has_key(person.clone(), vec![], vec![ssn.clone()]),
        df.data_property_assertion(ssn.clone(), peter.clone(), key_literal.clone()),
        df.class_assertion(person.clone(), peter.clone()),
        df.class_assertion(c.clone(), peter),
        df.class_assertion(
            df.some_values_from(
                married,
                df.intersection_of(vec![
                    man.clone(),
                    df.data_has_value(ssn.clone(), key_literal),
                    df.complement_of(c),
                ]),
            ),
            lois,
        ),
        df.sub_class_of(man, person),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "HasKey must not merge an anonymous witness with a named individual \
         (W3C New-Feature-Keys-007)"
    );
    Ok(())
}

/// Control: two *named* members with equal key values and contradictory
/// labels must still merge (and clash) — the gate may not disable keys
/// altogether.
#[test]
fn has_key_still_merges_two_named_individuals() -> oxidowl::Result<()> {
    let df = DF::new();
    let person = df.class_ce(format!("{EX}Person"));
    let c = df.class_ce(format!("{EX}C"));
    let ssn = df.data_prop(format!("{EX}hasSSN"));
    let peter = df.named(format!("{EX}Peter"));
    let bob = df.named(format!("{EX}Bob"));
    let key_literal = df.literal("123-45-6789");
    let mut ont = df.build_ontology(vec![
        df.has_key(person.clone(), vec![], vec![ssn.clone()]),
        df.data_property_assertion(ssn.clone(), peter.clone(), key_literal.clone()),
        df.data_property_assertion(ssn, bob.clone(), key_literal),
        df.class_assertion(person.clone(), peter.clone()),
        df.class_assertion(person, bob.clone()),
        df.class_assertion(c.clone(), peter),
        df.class_assertion(df.complement_of(c), bob),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "two named key-mates with contradictory labels must merge and clash (control)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// HasSelf derivation + negative self-assertions (W3C SelfRestriction-002)
// ════════════════════════════════════════════════════════════════════════════

/// A self-loop derives `ObjectHasSelf(R)` on the node, which then meets the
/// asserted `¬HasSelf(R)` — complement clash.
#[test]
fn self_loop_clashes_with_negated_has_self() -> oxidowl::Result<()> {
    let df = DF::new();
    let likes = df.obj_prop(format!("{EX}likes"));
    let peter = df.named(format!("{EX}Peter"));
    let mut ont = df.build_ontology(vec![
        df.object_property_assertion(likes.clone(), peter.clone(), peter.clone()),
        df.class_assertion(
            df.complement_of(oxidowl::ontology::ClassExpression::ObjectHasSelf { property: likes }),
            peter,
        ),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "a self-loop must derive HasSelf, which clashes with ¬HasSelf"
    );
    Ok(())
}

/// `¬likes(Peter, Peter)` alone forbids the self-loop but does not assert
/// one — an empty ontology must stay consistent (the shared-endpoint arm
/// B5 reverted on the core path must not fire here either).
#[test]
fn negative_self_assertion_alone_is_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let likes = df.obj_prop(format!("{EX}likes"));
    let peter = df.named(format!("{EX}Peter"));
    let mut ont = df.build_ontology(vec![df.negative_object_property_assertion(
        likes,
        peter.clone(),
        peter,
    )]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "a lone negative self-assertion must not make the ontology inconsistent"
    );
    Ok(())
}

/// Control: the negative assertion clashes once the edge exists.
#[test]
fn negative_self_assertion_with_edge_clashes() -> oxidowl::Result<()> {
    let df = DF::new();
    let likes = df.obj_prop(format!("{EX}likes"));
    let peter = df.named(format!("{EX}Peter"));
    let mut ont = df.build_ontology(vec![
        df.object_property_assertion(likes.clone(), peter.clone(), peter.clone()),
        df.negative_object_property_assertion(likes, peter.clone(), peter),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "¬likes(P,P) together with likes(P,P) must clash"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// Negated-cardinality decomposition (W3C WebOnt-cardinality-001..004)
// ════════════════════════════════════════════════════════════════════════════

/// The `=1p ⊑ ≤1p` probe witness: `=1 R.⊤ ⊓ ¬≤1 R.⊤` — `¬≤1` must
/// decompose to `≥2`, which clashes with `=1`'s bound.
#[test]
fn negated_max_cardinality_decomposes_to_lower_bound() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let witness = df.intersection_of(vec![
        df.exact_cardinality(1, r.clone(), df.owl_thing()),
        df.complement_of(df.max_cardinality(1, r, df.owl_thing())),
    ]);
    let mut ont = df.build_ontology(vec![df.class_assertion(witness, i)]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "=1 R.⊤ ⊓ ¬≤1 R.⊤ must clash through the ¬≤1 → ≥2 decomposition"
    );
    Ok(())
}

/// `¬=0` is just `≥1`: `=0 R.⊤ ⊓ ¬=0 R.⊤` contradicts itself.
#[test]
fn negated_zero_exact_decomposes_to_min_one() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let witness = df.intersection_of(vec![
        df.exact_cardinality(0, r.clone(), df.owl_thing()),
        df.complement_of(df.exact_cardinality(0, r, df.owl_thing())),
    ]);
    let mut ont = df.build_ontology(vec![df.class_assertion(witness, i)]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "=0 R.⊤ ⊓ ¬=0 R.⊤ must clash through the ¬=0 → ≥1 decomposition"
    );
    Ok(())
}

/// Control: `=1 ⊓ ¬=2` keeps a satisfiable branch (`≤1`), so the disjunctive
/// decomposition must not over-fire.
#[test]
fn negated_exact_keeps_satisfiable_branch() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let witness = df.intersection_of(vec![
        df.exact_cardinality(1, r.clone(), df.owl_thing()),
        df.complement_of(df.exact_cardinality(2, r, df.owl_thing())),
    ]);
    let mut ont = df.build_ontology(vec![df.class_assertion(witness, i)]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "=1 R.⊤ ⊓ ¬=2 R.⊤ is satisfiable via the ≤1 branch (control)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// False-consistent cluster (W3C WebOnt-description-logic-001/004/007/008/
// 019/022/035/613 + one=two): the label-translation families that were missing
// from the traditional tableau. Engine-pinned through `traditional_consistent`.
// ════════════════════════════════════════════════════════════════════════════

/// De Morgan on a negated union: `¬(B ⊔ C)` must yield `¬B ⊓ ¬C`, so a node
/// also in `B` clashes. Without the `label_translations` De Morgan arm the
/// negated union stayed opaque and the node never clashed (W3C dl-001 shape).
#[test]
fn de_morgan_negated_union_clashes_with_member() -> oxidowl::Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.class_assertion(df.complement_of(df.union_of(vec![b.clone(), c])), x.clone()),
        df.class_assertion(b, x),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "x:¬(B⊔C) expands to ¬B⊓¬C, clashing with x:B"
    );
    Ok(())
}

/// Control: `x:¬(B⊔C)` alone is satisfiable (x is in neither) — the De Morgan
/// arm must not over-derive `B`/`C`.
#[test]
fn de_morgan_negated_union_alone_stays_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.class_assertion(df.complement_of(df.union_of(vec![b, c])), x),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "x:¬(B⊔C) with nothing forcing x into B or C is satisfiable (control)"
    );
    Ok(())
}

/// Quantifier duality `¬∃R.C ⇒ ∀R.¬C`: an `R`-successor asserted `C` clashes.
#[test]
fn negated_exists_forall_dual_clashes_with_successor() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let cc = df.class_ce(format!("{EX}C"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.class_assertion(
            df.complement_of(df.some_values_from(r.clone(), cc.clone())),
            x.clone(),
        ),
        df.object_property_assertion(r, x, y.clone()),
        df.class_assertion(cc, y),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "x:¬∃R.C yields ∀R.¬C, so the R-successor y:C clashes"
    );
    Ok(())
}

/// Control: the same `¬∃R.C` with a non-`C` successor is satisfiable — the
/// duality must not over-fire.
#[test]
fn negated_exists_forall_dual_successor_without_c_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let cc = df.class_ce(format!("{EX}C"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.class_assertion(
            df.complement_of(df.some_values_from(r.clone(), cc)),
            x.clone(),
        ),
        df.object_property_assertion(r, x, y),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "x:¬∃R.C with an R-successor not in C is satisfiable (control)"
    );
    Ok(())
}

/// `A ≡ {i,j}` seeds both members *into* `A`, so `A ⊑ B` puts `i` in `B` and
/// `i:¬B` clashes. Without oneOf-membership seeding `i` never receives the `A`
/// label and the GCI chain never fired (W3C `one=two` completed Satisfiable).
#[test]
fn oneof_equivalence_seeds_members_into_class() -> oxidowl::Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let j = df.named(format!("{EX}j"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![a.clone(), df.one_of(vec![i.clone(), j])]),
        df.sub_class_of(a, b.clone()),
        df.class_assertion(df.complement_of(b), i),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "i ∈ {{i,j}} ≡ A must seed i:A, then A ⊑ B puts i in B, clashing with i:¬B"
    );
    Ok(())
}

/// Inverse-edge cardinality re-queue (W3C dl-035/613): with
/// `InverseObjectProperties(P, invP)`, asserting `P(a,x)`/`P(b,x)` materialises
/// `invP(x,a)`/`invP(x,b)`, so `x : ≤1 invP.⊤` must re-run its `≤n` rule, merge
/// them and clash on the `DifferentIndividuals`. Without the declared inverse
/// (and the re-queue of the `≤n` rule after the inverse edge is materialised)
/// the bound stayed stale and the node never clashed.
#[test]
fn inverse_cardinality_requeue_merges_distinct_predecessors() -> oxidowl::Result<()> {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}P"));
    let invp = df.obj_prop(format!("{EX}invP"));
    let x = df.named(format!("{EX}x"));
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let mut ont = df.build_ontology(vec![
        df.inverse_object_properties(p.clone(), invp.clone()),
        df.class_assertion(df.max_cardinality(1, invp, df.owl_thing()), x.clone()),
        df.object_property_assertion(p.clone(), a.clone(), x.clone()),
        df.object_property_assertion(p, b.clone(), x.clone()),
        df.different_individuals(vec![a, b]),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        !traditional_consistent(&ont)?,
        "two distinct P-predecessors of x violate x:≤1 invP.⊤ (must merge → clash)"
    );
    Ok(())
}

/// Control: a single `P`-predecessor satisfies `≤1 invP.⊤`.
#[test]
fn inverse_cardinality_single_predecessor_consistent() -> oxidowl::Result<()> {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}P"));
    let invp = df.obj_prop(format!("{EX}invP"));
    let x = df.named(format!("{EX}x"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.inverse_object_properties(p.clone(), invp.clone()),
        df.class_assertion(df.max_cardinality(1, invp, df.owl_thing()), x.clone()),
        df.object_property_assertion(p, a, x),
    ]);
    df.auto_declare(&mut ont);
    assert!(
        traditional_consistent(&ont)?,
        "a single P-predecessor satisfies ≤1 invP.⊤ (control)"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// F37 discriminator — dl-035 spy point (pending nominal-witness rule must fire)
// ════════════════════════════════════════════════════════════════════════════

/// W3C `WebOnt-description-logic-035`, reproduced minimally.
///
/// `spy` has `≤2 invP.⊤`; `⊤ ⊑ ∃p.{spy}` gives every individual a `p`-edge to
/// the spy point (`p` ⊑ `inv(invP)`), and `Unsatisfiable ⊑ ≥3 r.⊤` forces
/// ≥3 distinct r-successors. Spy ends up with more than 2 invP-predecessors ⇒
/// inconsistent — **but only if each r-witness's pending `∃p.{spy}` rule actually
/// fires**. A witness that is subset-blocked and never discharged loses its
/// `p`-edge, spy stays at ≤2, and the clash is missed (false "consistent").
///
/// This is exactly the F37 cyclic-vs-`dl-035` discriminator: the witness owes a
/// *nominal-targeted* existential and is known-distinct from its sibling blocker,
/// so it must **not** be blocked (its `Some` rule runs), while a cyclic
/// `A ⊑ ∃R.A` witness (class filler, not distinct) stays blocked and terminates.
#[test]
fn dl035_spy_point_pending_witness_rule_fires() -> oxidowl::Result<()> {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}r"));
    let p = df.obj_prop(format!("{EX}p"));
    let invp = df.obj_prop(format!("{EX}invP"));
    let spy = df.named(format!("{EX}spy"));
    let x = df.named(format!("{EX}x"));
    let unsat = df.class_ce(format!("{EX}Unsatisfiable"));

    let mut ont = df.build_ontology(vec![
        // ≥3 distinct r-successors
        df.sub_class_of(unsat.clone(), df.min_cardinality(3, r, df.owl_thing())),
        // p and invP are inverses
        df.inverse_object_properties(p.clone(), invp.clone()),
        // every individual gets a p-edge to the spy point (nominal filler)
        df.sub_class_of(
            df.owl_thing(),
            df.some_values_from(p, df.one_of(vec![spy.clone()])),
        ),
        // spy has at most 2 invP-successors
        df.class_assertion(df.max_cardinality(2, invp, df.owl_thing()), spy),
        // …but x needs ≥3 distinct r-successors, each of which must reach spy
        df.class_assertion(unsat, x),
    ]);
    df.auto_declare(&mut ont);

    assert!(
        !traditional_consistent(&ont)?,
        "dl-035 spy point: each ≥3 r-witness's pending ∃p-to-spy rule must fire so \
         spy exceeds ≤2 invP — blocking a distinct nominal-witness and dropping its \
         rule misses the clash (false 'consistent')"
    );
    Ok(())
}
