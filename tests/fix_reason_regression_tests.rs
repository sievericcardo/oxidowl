//! Regression guards for the two BLOCKING findings of the independent review
//! of the `fix-reason` branch (`wiki/qa/code-review/oxidowl-fix-reason-review.md`):
//!
//! * **F1** — the `realize()` `domain_range_only` fast path must keep the
//!   `DisjointUnion` member → union entailment for a union class that is also
//!   a domain/range head.  Pre-perf-fix, the generic checker answered it via
//!   `is_subclass_of_iri`; the fast path dropped it.
//! * **F2** — a `ToldTypeIndex` built for one ontology must never be reused
//!   after a new ontology is installed on the same `Reasoner`, even when the
//!   two ontologies share `(version, axiom count)`.
//!
//! Two further guards cover the encapsulation of `Ontology::axioms`: every
//! mutation API advances the version, and the same `Reasoner` revalidates its
//! told-ABox index after an in-place `add_axiom` mutation (R7).
//!
//! All tests are deterministic and use the shared `DF` axiom builder.

mod helpers;

use helpers::df::DF;
use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::Reasoner;
use oxidowl::ontology::{ClassExpression, Ontology};

const EX: &str = "http://ex.org/";

fn mk(ontology: Ontology) -> Reasoner {
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load ontology");
    reasoner
}

fn render(class: &ClassExpression) -> String {
    match class {
        ClassExpression::Class(c) => c.iri.to_string(),
        other => format!("{other:?}"),
    }
}

fn type_keys(types: &[ClassExpression]) -> Vec<String> {
    types.iter().map(render).collect()
}

fn realised_types(
    reasoner: &mut Reasoner,
    individual: &oxidowl::ontology::Individual,
) -> Vec<String> {
    let realisation = reasoner.realize().expect("realize");
    realisation
        .types
        .get(individual)
        .map(|set| set.iter().map(render).collect())
        .unwrap_or_default()
}

// ── F1: DisjointUnion union class as a domain/range head ───────────────────

/// `ObjectPropertyDomain(p, A)`, `DisjointUnion(A, [B, C])`, `B(i)` and **no**
/// `p` assertion.  `A` is a domain-head type candidate; with no told property
/// assertion the only membership route is `B ⊑ A` from the DisjointUnion.
/// Both `get_types` and `realize` must therefore include `A` for `i`.
#[test]
fn f1_disjoint_union_domain_head_reaches_realize_and_get_types() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.object_property_domain(df.obj_prop(format!("{EX}p")), df.class_ce(format!("{EX}A"))),
        df.disjoint_union(
            df.class_ce(format!("{EX}A")),
            vec![df.class_ce(format!("{EX}B")), df.class_ce(format!("{EX}C"))],
        ),
        df.class_assertion(df.class_ce(format!("{EX}B")), df.named(format!("{EX}i"))),
    ]);
    let mut reasoner = mk(ontology);

    let get_types = type_keys(&reasoner.get_types(&df.named(format!("{EX}i")), false)?);
    assert!(
        get_types.contains(&format!("{EX}A")),
        "get_types(i) must contain A (B ⊑ A via DisjointUnion); got {get_types:?}"
    );

    let realised = realised_types(&mut reasoner, &df.named(format!("{EX}i")));
    assert!(
        realised.contains(&format!("{EX}B")),
        "realize(i) must contain the asserted B; got {realised:?}"
    );
    assert!(
        realised.contains(&format!("{EX}A")),
        "realize(i) must contain A (B ⊑ A via DisjointUnion, A is a domain head); \
         got {realised:?}"
    );
    // Soundness control: the sibling member C is not entailed for i.
    assert!(
        !realised.contains(&format!("{EX}C")),
        "realize(i) must not contain the unrelated DisjointUnion member C; got {realised:?}"
    );
    Ok(())
}

/// Same witness with `ObjectPropertyRange(p, A)` instead of a domain axiom:
/// the union head is a range candidate and must keep the same entailment.
#[test]
fn f1_disjoint_union_range_head_reaches_realize() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.object_property_range(df.obj_prop(format!("{EX}p")), df.class_ce(format!("{EX}A"))),
        df.disjoint_union(
            df.class_ce(format!("{EX}A")),
            vec![df.class_ce(format!("{EX}B")), df.class_ce(format!("{EX}C"))],
        ),
        df.class_assertion(df.class_ce(format!("{EX}B")), df.named(format!("{EX}i"))),
    ]);
    let mut reasoner = mk(ontology);

    let realised = realised_types(&mut reasoner, &df.named(format!("{EX}i")));
    assert!(
        realised.contains(&format!("{EX}A")),
        "realize(i) must contain A (B ⊑ A via DisjointUnion, A is a range head); \
         got {realised:?}"
    );
    assert!(
        !realised.contains(&format!("{EX}C")),
        "soundness: realize(i) must not contain C; got {realised:?}"
    );
    Ok(())
}

// ── F2: stale ToldTypeIndex across ontology reload ────────────────────────

/// Loading two distinct ontologies with the **same** `(version, axiom count)`
/// stamp on one `Reasoner` must not reuse the first ontology's told-ABox index.
///
/// Ontology 1: `domain(p, D1)`, `p(x,y)` ⇒ `D1(x)`.
/// Ontology 2: `domain(q, D2)`, `q(x,z)` ⇒ `D2(x)` and NOT `D1(x)`.
/// Both ontologies have two axioms and the same version, so a stamp-only
/// cache key would reuse ontology 1's tables and miss `D2(x)`.
#[test]
fn f2_reload_same_axiom_count_rebuilds_told_index() -> Result<()> {
    let df = DF::new();
    let onto1 = df.build_ontology(vec![
        df.object_property_domain(
            df.obj_prop(format!("{EX}p")),
            df.class_ce(format!("{EX}D1")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}p")),
            df.named(format!("{EX}x")),
            df.named(format!("{EX}y")),
        ),
    ]);
    let onto2 = df.build_ontology(vec![
        df.object_property_domain(
            df.obj_prop(format!("{EX}q")),
            df.class_ce(format!("{EX}D2")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}q")),
            df.named(format!("{EX}x")),
            df.named(format!("{EX}z")),
        ),
    ]);
    assert_eq!(
        onto1.axioms().len(),
        onto2.axioms().len(),
        "the two ontologies must share the axiom-count part of the index stamp"
    );
    assert_eq!(
        onto1.version(),
        onto2.version(),
        "the two ontologies must share the version part of the index stamp"
    );

    let mut reasoner = mk(onto1);
    let first = realised_types(&mut reasoner, &df.named(format!("{EX}x")));
    assert!(
        first.contains(&format!("{EX}D1")),
        "ontology 1: realize(x) must contain D1; got {first:?}"
    );

    reasoner.load_ontology(onto2)?;
    let second = realised_types(&mut reasoner, &df.named(format!("{EX}x")));
    assert!(
        second.contains(&format!("{EX}D2")),
        "ontology 2: realize(x) must contain D2 after reload; got {second:?}"
    );
    assert!(
        !second.contains(&format!("{EX}D1")),
        "ontology 2: realize(x) must NOT contain D1 after reload; got {second:?}"
    );

    let get_types = type_keys(&reasoner.get_types(&df.named(format!("{EX}x")), false)?);
    assert!(
        get_types.contains(&format!("{EX}D2")) && !get_types.contains(&format!("{EX}D1")),
        "get_types(x) must agree with realize after reload; got {get_types:?}"
    );
    Ok(())
}

// ── F2 mechanism: set_axioms must advance the ontology version ────────────

/// `Ontology::set_axioms` is the bulk-replacement path used by snapshot
/// restore.  It must bump the version even when the axiom count is unchanged,
/// otherwise version-stamped caches cannot detect the replacement.
#[test]
fn set_axioms_advances_ontology_version_even_at_same_axiom_count() {
    let df = DF::new();
    let mut ontology =
        df.build_ontology(vec![df.class_assertion(
            df.class_ce(format!("{EX}A")),
            df.named(format!("{EX}i")),
        )]);
    let before = ontology.version();

    ontology.set_axioms(vec![
        df.class_assertion(df.class_ce(format!("{EX}B")), df.named(format!("{EX}i"))),
    ]);

    assert_eq!(ontology.axioms().len(), 1, "axiom count is unchanged");
    assert!(
        ontology.version() > before,
        "set_axioms must bump the ontology version (before {before}, after {})",
        ontology.version()
    );
}

// ── R7: every axiom mutation API advances the version ───────────────────────

/// The `axioms` field is private, so `add_axiom`, `remove_axiom` and
/// `set_axioms` are the only ways to change the axiom set. Each must advance
/// the version stamp — including the same-axiom-count replacement case that
/// makes a count-only cache key unsafe.
#[test]
fn all_axiom_mutation_apis_advance_version() {
    let df = DF::new();
    let a = df.class_assertion(df.class_ce(format!("{EX}A")), df.named(format!("{EX}i")));
    let b = df.class_assertion(df.class_ce(format!("{EX}B")), df.named(format!("{EX}i")));
    let mut ontology = df.build_ontology(vec![a.clone()]);

    let before_add = ontology.version();
    ontology.add_axiom(b.clone());
    assert!(
        ontology.version() > before_add,
        "add_axiom must bump the version (before {before_add}, after {})",
        ontology.version()
    );
    assert_eq!(ontology.axioms().len(), 2, "add_axiom must add the axiom");

    let before_remove = ontology.version();
    ontology.remove_axiom(&b);
    assert!(
        ontology.version() > before_remove,
        "remove_axiom must bump the version (before {before_remove}, after {})",
        ontology.version()
    );
    assert!(
        !ontology.axioms().contains(&b),
        "remove_axiom must drop the axiom"
    );

    let before_set = ontology.version();
    ontology.set_axioms(vec![b.clone()]);
    assert_eq!(ontology.axioms().len(), 1, "axiom count is unchanged");
    assert!(
        ontology.version() > before_set,
        "set_axioms must bump the version even at unchanged count \
         (before {before_set}, after {})",
        ontology.version()
    );
}

/// A `ToldTypeIndex` cached on a `Reasoner` is stamped with the ontology
/// version and axiom count. Mutating the loaded ontology through `add_axiom`
/// advances the version, so the next `realize()` must rebuild the index and
/// see the new domain/range type instead of returning the stale answer.
#[test]
fn same_reasoner_revalidates_told_index_after_add_axiom() -> Result<()> {
    let df = DF::new();
    let ontology = df.build_ontology(vec![
        df.object_property_domain(
            df.obj_prop(format!("{EX}p")),
            df.class_ce(format!("{EX}D1")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}p")),
            df.named(format!("{EX}x")),
            df.named(format!("{EX}y")),
        ),
    ]);
    let mut reasoner = mk(ontology);

    let first = realised_types(&mut reasoner, &df.named(format!("{EX}x")));
    assert!(
        first.contains(&format!("{EX}D1")) && !first.contains(&format!("{EX}D2")),
        "before mutation: realize(x) must contain D1 only; got {first:?}"
    );

    // The field is private; this is the supported in-place mutation path.
    let ontology_ref = reasoner.get_ontology().expect("loaded ontology").clone();
    {
        let mut guard = ontology_ref.write().expect("ontology write lock");
        guard.add_axiom(df.object_property_domain(
            df.obj_prop(format!("{EX}q")),
            df.class_ce(format!("{EX}D2")),
        ));
        guard.add_axiom(df.object_property_assertion(
            df.obj_prop(format!("{EX}q")),
            df.named(format!("{EX}x")),
            df.named(format!("{EX}z")),
        ));
    }

    let second = realised_types(&mut reasoner, &df.named(format!("{EX}x")));
    assert!(
        second.contains(&format!("{EX}D2")),
        "after add_axiom: realize(x) must contain the new D2; got {second:?}"
    );
    assert!(
        second.contains(&format!("{EX}D1")),
        "after add_axiom: the original D1 must remain; got {second:?}"
    );
    Ok(())
}
