//! TEMPORARY scratch probe (delete before delivery).
#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use oxidowl::config::{OWLProfile, ReasonerConfig, ReasoningConfig};
use oxidowl::core::reasoner::{ClassificationResult, Reasoner};
use oxidowl::error::Result;
use oxidowl::ontology::axioms::Axiom;
use oxidowl::ontology::{ClassExpression, Ontology};
use oxidowl::profiles::ProfileValidator;
use oxidowl::profiles::el_reasoner::ELReasoner;
use oxidowl::profiles::rl_reasoner::RLReasoner;

fn trad(ont: &Ontology) -> Result<ClassificationResult> {
    let mut r = Reasoner::new(ReasonerConfig {
        reasoning: ReasoningConfig {
            target_profile: OWLProfile::DL,
            ..Default::default()
        },
        ..Default::default()
    })?;
    r.load_ontology(ont.clone())?;
    r.classify()
}

fn el_raw(ont: &Ontology) -> Result<ClassificationResult> {
    let mut r = ELReasoner::new(ReasonerConfig::default());
    r.initialize(ont)?;
    r.classify()
}

fn rl_raw(ont: &Ontology) -> Result<ClassificationResult> {
    let mut r = RLReasoner::new(ReasonerConfig::default());
    r.initialize(ont)?;
    r.classify()
}

fn dump(label: &str, res: &ClassificationResult) {
    let mut lines: Vec<String> = Vec::new();
    for (k, v) in &res.hierarchy {
        let mut sups: Vec<String> = v.iter().map(|x| format!("{x:?}")).collect();
        sups.sort();
        lines.push(format!("  {k:?} -> {sups:?}"));
    }
    lines.sort();
    let mut unsat: Vec<String> = res.unsat.iter().map(|u| format!("{u:?}")).collect();
    unsat.sort();
    println!(
        "--- {label} ({} keys, unsat={unsat:?})",
        res.hierarchy.len()
    );
    for l in lines {
        println!("{l}");
    }
}

fn build(axioms: Vec<Axiom>) -> Ontology {
    let df = DF::new();
    let mut onto = df.new_ontology();
    for ax in axioms {
        onto.add_axiom(ax);
    }
    df.auto_declare(&mut onto);
    onto
}

fn chain() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        ),
        df.sub_class_of(
            df.class_ce("http://ex.org/B"),
            df.class_ce("http://ex.org/C"),
        ),
        df.class_assertion(df.class_ce("http://ex.org/A"), df.named("http://ex.org/x")),
    ])
}

fn equiv() -> Ontology {
    let df = DF::new();
    build(vec![
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        ]),
        df.sub_class_of(
            df.class_ce("http://ex.org/B"),
            df.class_ce("http://ex.org/C"),
        ),
    ])
}

fn domain() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.some_values_from(df.obj_prop("http://ex.org/R"), df.owl_thing()),
        ),
        df.object_property_domain(
            df.obj_prop("http://ex.org/R"),
            df.class_ce("http://ex.org/D"),
        ),
    ])
}

fn role_incl() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/B"),
            ),
        ),
        df.sub_object_property_of(
            df.obj_prop("http://ex.org/R"),
            df.obj_prop("http://ex.org/S"),
        ),
    ])
}

fn disjoint() -> Ontology {
    let df = DF::new();
    build(vec![
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/C"),
            df.intersection_of(vec![
                df.class_ce("http://ex.org/A"),
                df.class_ce("http://ex.org/B"),
            ]),
        ]),
        df.disjoint_classes(vec![
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        ]),
        df.class_assertion(df.class_ce("http://ex.org/C"), df.named("http://ex.org/x")),
    ])
}

fn rl_complex_lhs() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        ),
        // ∃R.B ⊑ C  (complex LHS)
        df.sub_class_of(
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/B"),
            ),
            df.class_ce("http://ex.org/C"),
        ),
        df.object_property_assertion(
            df.obj_prop("http://ex.org/R"),
            df.named("http://ex.org/x"),
            df.named("http://ex.org/y"),
        ),
        df.class_assertion(df.class_ce("http://ex.org/B"), df.named("http://ex.org/y")),
    ])
}

fn rl_complement() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.complement_of(df.class_ce("http://ex.org/B")),
        ),
        df.class_assertion(df.class_ce("http://ex.org/B"), df.named("http://ex.org/x")),
        df.class_assertion(df.class_ce("http://ex.org/A"), df.named("http://ex.org/x")),
    ])
}

#[test]
fn probe() -> Result<()> {
    for (name, ont) in [
        ("chain", chain()),
        ("equiv", equiv()),
        ("domain", domain()),
        ("role_incl", role_incl()),
        ("disjoint", disjoint()),
        ("rl_complex_lhs", rl_complex_lhs()),
        ("rl_complement", rl_complement()),
    ] {
        println!("========== {name} ==========");
        let t = trad(&ont)?;
        dump("traditional", &t);
        match el_raw(&ont) {
            Ok(r) => dump("el-raw", &r),
            Err(e) => println!("--- el-raw ERROR: {e}"),
        }
        match rl_raw(&ont) {
            Ok(r) => dump("rl-raw", &r),
            Err(e) => println!("--- rl-raw ERROR: {e}"),
        }
        // consistency ground truth
        let mut r = Reasoner::new(ReasonerConfig::default())?;
        r.load_ontology(ont.clone())?;
        println!("--- traditional is_consistent = {:?}", r.is_consistent());
    }
    Ok(())
}

// ── Profile-optimised probing ───────────────────────────────────────────────

fn profile_reasoner(target: OWLProfile) -> Reasoner {
    Reasoner::new(ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: oxidowl::TableauAlgorithm::ProfileOptimised,
            target_profile: target,
            ..Default::default()
        },
        ..Default::default()
    })
    .expect("reasoner")
}

/// Canonical named projection: strict named-class subsumptions + unsat + keys.
fn canonical(res: &ClassificationResult) -> (Vec<String>, Vec<String>, Vec<String>) {
    let named = |e: &ClassExpression| matches!(e, ClassExpression::Class(_));
    let mut subs = Vec::new();
    let mut keys = Vec::new();
    for (k, vs) in &res.hierarchy {
        if !named(k) {
            continue;
        }
        keys.push(format!("{k:?}"));
        for v in vs {
            if named(v) && v != k {
                subs.push(format!("{k:?} <= {v:?}"));
            }
        }
    }
    let mut unsat: Vec<String> = res.unsat.iter().map(|u| format!("{u:?}")).collect();
    subs.sort();
    keys.sort();
    unsat.sort();
    (subs, keys, unsat)
}

fn el_domain_role() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.some_values_from(df.obj_prop("http://ex.org/R"), df.owl_thing()),
        ),
        df.sub_object_property_of(
            df.obj_prop("http://ex.org/R"),
            df.obj_prop("http://ex.org/S"),
        ),
        df.object_property_domain(
            df.obj_prop("http://ex.org/S"),
            df.class_ce("http://ex.org/D"),
        ),
    ])
}

fn rl_equiv_exists() -> Ontology {
    // A ≡ ∃R.B, B ⊑ D, ∃R.D ⊑ E  ⇒  A ⊑ E
    let df = DF::new();
    build(vec![
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/A"),
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/B"),
            ),
        ]),
        df.sub_class_of(
            df.class_ce("http://ex.org/B"),
            df.class_ce("http://ex.org/D"),
        ),
        df.sub_class_of(
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/D"),
            ),
            df.class_ce("http://ex.org/E"),
        ),
    ])
}

fn rl_domain() -> Ontology {
    // A ≡ ∃R.B + Domain(R, D) ⇒ A ⊑ D
    let df = DF::new();
    build(vec![
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/A"),
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/B"),
            ),
        ]),
        df.object_property_domain(
            df.obj_prop("http://ex.org/R"),
            df.class_ce("http://ex.org/D"),
        ),
    ])
}

fn rl_subprop_domain() -> Ontology {
    // A ≡ ∃R.B, R ⊑ S, Domain(S, D) ⇒ A ⊑ D
    let df = DF::new();
    build(vec![
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/A"),
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/B"),
            ),
        ]),
        df.sub_object_property_of(
            df.obj_prop("http://ex.org/R"),
            df.obj_prop("http://ex.org/S"),
        ),
        df.object_property_domain(
            df.obj_prop("http://ex.org/S"),
            df.class_ce("http://ex.org/D"),
        ),
    ])
}

fn el_unsat_bottom() -> Ontology {
    // A ⊑ Nothing (told bottom): profile engines are denied Nothing → fallback
    let df = DF::new();
    build(vec![
        df.sub_class_of(df.class_ce("http://ex.org/A"), df.owl_nothing()),
        df.sub_class_of(
            df.class_ce("http://ex.org/B"),
            df.class_ce("http://ex.org/A"),
        ),
    ])
}

#[test]
fn probe_profile() -> Result<()> {
    for (name, ont, target) in [
        ("chain", chain(), OWLProfile::Auto),
        ("equiv", equiv(), OWLProfile::Auto),
        ("domain", domain(), OWLProfile::Auto),
        ("role_incl", role_incl(), OWLProfile::Auto),
        ("disjoint", disjoint(), OWLProfile::Auto),
        ("rl_complex_lhs", rl_complex_lhs(), OWLProfile::Auto),
        ("rl_complement", rl_complement(), OWLProfile::Auto),
        ("el_domain_role", el_domain_role(), OWLProfile::Auto),
        ("rl_equiv_exists", rl_equiv_exists(), OWLProfile::Auto),
        ("rl_equiv_exists[RL]", rl_equiv_exists(), OWLProfile::RL),
        ("rl_domain[RL]", rl_domain(), OWLProfile::RL),
        ("rl_subprop_domain[RL]", rl_subprop_domain(), OWLProfile::RL),
        ("el_unsat_bottom", el_unsat_bottom(), OWLProfile::Auto),
    ] {
        println!("========== {name} (target {target:?}) ==========");
        let t = trad(&ont)?;
        let mut p = profile_reasoner(target);
        p.load_ontology(ont.clone())?;
        let pres = p.classify()?;
        println!(
            "profile engine = {:?}, consistent = {:?}",
            p.get_statistics().last_engine,
            p.is_consistent()
        );
        let tc = canonical(&t);
        let pc = canonical(&pres);
        println!("subsumptions equal: {}", tc.0 == pc.0);
        if tc.0 != pc.0 {
            println!(
                "  trad-only: {:?}",
                tc.0.iter()
                    .filter(|x| !pc.0.contains(x))
                    .collect::<Vec<_>>()
            );
            println!(
                "  prof-only: {:?}",
                pc.0.iter()
                    .filter(|x| !tc.0.contains(x))
                    .collect::<Vec<_>>()
            );
        }
        println!(
            "keys equal: {} (trad {} vs prof {})",
            tc.1 == pc.1,
            tc.1.len(),
            pc.1.len()
        );
        if tc.1 != pc.1 {
            println!(
                "  trad-only keys: {:?}",
                tc.1.iter()
                    .filter(|x| !pc.1.contains(x))
                    .collect::<Vec<_>>()
            );
            println!(
                "  prof-only keys: {:?}",
                pc.1.iter()
                    .filter(|x| !tc.1.contains(x))
                    .collect::<Vec<_>>()
            );
        }
        println!(
            "unsat equal: {} (trad {:?} vs prof {:?})",
            tc.2 == pc.2,
            tc.2,
            pc.2
        );
    }
    Ok(())
}

// ── File fixtures: parity + timings ─────────────────────────────────────────

fn load(profile: OWLProfile, path: &str) -> Result<Reasoner> {
    let mut r = profile_reasoner_with(profile, oxidowl::TableauAlgorithm::Traditional);
    r.load_ontology_from_file(path, oxidowl::OntologyFormat::Auto)?;
    Ok(r)
}

fn profile_reasoner_with(profile: OWLProfile, algo: oxidowl::TableauAlgorithm) -> Reasoner {
    Reasoner::new(ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: algo,
            target_profile: profile,
            ..Default::default()
        },
        ..Default::default()
    })
    .expect("reasoner")
}

#[test]
fn probe_files() -> Result<()> {
    let files = [
        "ontologies-test/greenhouse.ofn",
        "ontologies-test/ore_ont_10004.owl",
        "ontologies-test/ore_ont_10009.owl",
        "ontologies-test/simple_test.owl",
    ];
    for path in files {
        println!("========== {path} ==========");
        // Traditional (DL target: no EL fast path → pure general engine).
        let t0 = std::time::Instant::now();
        let mut trad_r =
            profile_reasoner_with(OWLProfile::DL, oxidowl::TableauAlgorithm::Traditional);
        trad_r.load_ontology_from_file(path, oxidowl::OntologyFormat::Auto)?;
        let t_res = trad_r.classify()?;
        let t_classify = t0.elapsed();
        let t1 = std::time::Instant::now();
        let t_cons = trad_r.is_consistent()?;
        let t_cons_time = t1.elapsed();

        // Profile-optimised (Auto).
        let p0 = std::time::Instant::now();
        let mut prof_r = profile_reasoner_with(
            OWLProfile::Auto,
            oxidowl::TableauAlgorithm::ProfileOptimised,
        );
        prof_r.load_ontology_from_file(path, oxidowl::OntologyFormat::Auto)?;
        let p_res = prof_r.classify()?;
        let p_classify = p0.elapsed();
        let p1 = std::time::Instant::now();
        let p_cons = prof_r.is_consistent()?;
        let p_cons_time = p1.elapsed();

        let tc = canonical(&t_res);
        let pc = canonical(&p_res);
        let trad_only: Vec<_> = tc.0.iter().filter(|x| !pc.0.contains(x)).collect();
        let prof_only: Vec<_> = pc.0.iter().filter(|x| !tc.0.contains(x)).collect();
        println!(
            "engine = {:?} | classify trad {:?} vs profile {:?} | consistent trad {:?} ({:?}) vs profile {:?} ({:?})",
            prof_r.get_statistics().last_engine,
            t_classify,
            p_classify,
            t_cons,
            t_cons_time,
            p_cons,
            p_cons_time
        );
        println!(
            "parity: subsumptions equal {} (trad-only {} / prof-only {}), keys equal {} ({} vs {}), unsat equal {}",
            tc.0 == pc.0,
            trad_only.len(),
            prof_only.len(),
            tc.1 == pc.1,
            tc.1.len(),
            pc.1.len(),
            tc.2 == pc.2
        );
        if !trad_only.is_empty() {
            println!(
                "  trad-only (first 5): {:?}",
                &trad_only[..trad_only.len().min(5)]
            );
        }
        if !prof_only.is_empty() {
            println!(
                "  prof-only (first 5): {:?}",
                &prof_only[..prof_only.len().min(5)]
            );
        }
        if tc.2 != pc.2 {
            println!("  unsat trad {:?} vs prof {:?}", tc.2, pc.2);
        }
    }
    Ok(())
}

#[test]
fn probe_selection_reasons() -> Result<()> {
    let files = [
        "ontologies-test/greenhouse.ofn",
        "ontologies-test/ore_ont_10004.owl",
        "ontologies-test/ore_ont_10009.owl",
        "ontologies-test/simple_test.owl",
    ];
    for path in files {
        let mut r = profile_reasoner_with(
            OWLProfile::Auto,
            oxidowl::TableauAlgorithm::ProfileOptimised,
        );
        r.load_ontology_from_file(path, oxidowl::OntologyFormat::Auto)?;
        let onto = r.get_ontology().expect("ontology").clone();
        let guard = onto.read().unwrap();
        let mut cfg = ReasonerConfig::default();
        cfg.reasoning.tableau_algorithm = oxidowl::TableauAlgorithm::ProfileOptimised;
        cfg.reasoning.target_profile = OWLProfile::Auto;
        let selection = oxidowl::profiles::selection::select(&cfg.reasoning, &guard);
        // Also break down which validator/guard refuses it.
        let el = oxidowl::profiles::el::ELValidator::new().validate(&guard);
        let rl = oxidowl::profiles::rl::RLValidator::new().validate(&guard);
        println!(
            "{path}\n  select = {selection:?}\n  EL conforms = {:?}, el_classifiable = {}\n  RL conforms = {:?}, rl_classifiable = {}",
            el.map(|r| r.conforms),
            oxidowl::profiles::selection::el_classifiable(&guard),
            rl.map(|r| r.conforms),
            oxidowl::profiles::selection::rl_classifiable(&guard),
        );
        drop(guard);
    }
    Ok(())
}

#[test]
fn probe_axiom_kinds() -> Result<()> {
    for path in [
        "ontologies-test/ore_ont_10004.owl",
        "ontologies-test/simple_test.owl",
        "ontologies-test/greenhouse.ofn",
        "ontologies-test/ore_ont_10009.owl",
    ] {
        let mut r = profile_reasoner_with(
            OWLProfile::Auto,
            oxidowl::TableauAlgorithm::ProfileOptimised,
        );
        r.load_ontology_from_file(path, oxidowl::OntologyFormat::Auto)?;
        let onto = r.get_ontology().expect("ontology").clone();
        let guard = onto.read().unwrap();
        use oxidowl::ontology::axioms::AxiomTrait;
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        for ax in guard.axioms() {
            *counts.entry(format!("{:?}", ax.axiom_type())).or_default() += 1;
        }
        println!("{path}: {counts:?}");
        drop(guard);
    }
    Ok(())
}

// ── Representative latency fixtures ──────────────────────────────────────────

/// EL: `Aᵢ ⊑ ∃R.Bᵢ`, `∃R.Bᵢ ⊑ Cᵢ` for i in 0..n — derivations the general
/// engine has to probe for, closure work the EL completion does directly.
fn gen_el(n: usize) -> Ontology {
    let df = DF::new();
    let mut axioms = Vec::new();
    for i in 0..n {
        let a = df.class_ce(format!("http://ex.org/A{i}"));
        let b = df.class_ce(format!("http://ex.org/B{i}"));
        let c = df.class_ce(format!("http://ex.org/C{i}"));
        let r = df.obj_prop("http://ex.org/R");
        axioms.push(df.sub_class_of(a.clone(), df.some_values_from(r.clone(), b.clone())));
        axioms.push(df.sub_class_of(df.some_values_from(r, b), c));
    }
    build(axioms)
}

/// RL: named-class equivalences over conjunctions — the general engine probes
/// each class, the RL closure derives them from told inclusions.
fn gen_rl(n: usize) -> Ontology {
    let df = DF::new();
    let mut axioms = Vec::new();
    for i in 0..n {
        let a = df.class_ce(format!("http://ex.org/A{i}"));
        let b = df.class_ce(format!("http://ex.org/B{i}"));
        let c = df.class_ce(format!("http://ex.org/C{i}"));
        let d = df.class_ce(format!("http://ex.org/D{i}"));
        axioms.push(df.sub_class_of(a.clone(), b.clone()));
        axioms.push(df.sub_class_of(b.clone(), c.clone()));
        axioms.push(df.equivalent_classes(vec![
            d.clone(),
            df.intersection_of(vec![a.clone(), c.clone()]),
        ]));
        axioms.push(df.sub_class_of(
            df.intersection_of(vec![a, c]),
            df.class_ce(format!("http://ex.org/E{i}")),
        ));
    }
    build(axioms)
}

#[test]
fn probe_latency() -> Result<()> {
    for (label, ontology, target) in [
        ("EL n=300", gen_el(300), OWLProfile::Auto),
        ("RL n=300", gen_rl(300), OWLProfile::RL),
    ] {
        // General engine (DL target, no EL fast path).
        let mut t = profile_reasoner_with(OWLProfile::DL, oxidowl::TableauAlgorithm::Traditional);
        t.load_ontology(ontology.clone())?;
        let t0 = std::time::Instant::now();
        let t_res = t.classify()?;
        let t_classify = t0.elapsed();
        let t1 = std::time::Instant::now();
        let t_cons = t.is_consistent()?;
        let t_cons_time = t1.elapsed();

        // Profile-optimised.
        let mut p = profile_reasoner_with(target, oxidowl::TableauAlgorithm::ProfileOptimised);
        p.load_ontology(ontology.clone())?;
        let p0 = std::time::Instant::now();
        let p_res = p.classify()?;
        let p_classify = p0.elapsed();
        let p1 = std::time::Instant::now();
        let p_cons = p.is_consistent()?;
        let p_cons_time = p1.elapsed();

        let tc = canonical(&t_res);
        let pc = canonical(&p_res);
        println!(
            "{label}: engine = {:?} | classify trad {:?} vs profile {:?} ({:.1}x) | consistent trad {:?} ({:?}) vs profile {:?} ({:?}) | parity {}",
            p.get_statistics().last_engine,
            t_classify,
            p_classify,
            t_classify.as_secs_f64() / p_classify.as_secs_f64().max(1e-9),
            t_cons,
            t_cons_time,
            p_cons,
            p_cons_time,
            tc == pc
        );
        if tc != pc {
            let trad_only: Vec<_> = tc.0.iter().filter(|x| !pc.0.contains(x)).take(3).collect();
            let prof_only: Vec<_> = pc.0.iter().filter(|x| !tc.0.contains(x)).take(3).collect();
            println!("  trad-only {trad_only:?} / prof-only {prof_only:?}");
        }
    }
    Ok(())
}
