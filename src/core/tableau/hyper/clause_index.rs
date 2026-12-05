//! Trigger-predicate clause index with a fairness cursor (design §4.3).
//!
//! Every deterministic clause is assigned a **trigger predicate**: the functor
//! of its first *non-structural* body atom (class atoms before role atoms —
//! the most-selective-first heuristic). Clauses whose trigger functor has no
//! facts in the store are skipped outright; clauses whose body is entirely
//! structural (pseudo-atoms such as `∃R.C`, nominal `{a}`, `owl:Thing`) or
//! empty always get a chance to fire, because their matchability is not
//! decided by a single stored functor.
//!
//! Clauses are grouped into buckets per trigger predicate. The engine sweeps
//! the buckets **round-robin** (the bucket cursor advances one step per
//! sweep), so no predicate's clauses can starve.

use crate::dl_clauses::DLClause;
use std::collections::HashMap;

/// Bucket marker for clauses that must always be attempted.
pub(crate) const ALWAYS_TRIGGER: &str = "\u{0}always";

/// Whether a predicate is *structural*: it is evaluated against the node
/// graph (or is universally applicable) rather than against a single stored
/// functor, so it cannot serve as a trigger pre-check.
#[must_use]
pub fn is_structural_predicate(predicate: &str) -> bool {
    predicate.contains('∃')
        || predicate.contains('∀')
        || predicate.starts_with('(')
        || predicate.starts_with('{')
        || predicate.starts_with('≥')
        || predicate.starts_with('≤')
        || predicate.starts_with('=')
        || predicate.starts_with('[')
        || predicate == "owl:Thing"
        || predicate == "owl:Nothing"
}

/// The trigger predicate of a clause: the first body atom whose predicate is
/// not structural; [`ALWAYS_TRIGGER`] when no such atom exists (empty body or
/// an all-structural body).
#[must_use]
pub fn trigger_predicate(clause: &DLClause) -> String {
    clause
        .body
        .iter()
        .map(|a| a.predicate.as_str())
        .find(|p| !is_structural_predicate(p))
        .map_or_else(|| ALWAYS_TRIGGER.to_string(), str::to_string)
}

/// Per-trigger-predicate buckets of clause positions, in deterministic order.
#[derive(Debug, Default)]
pub struct ClauseIndex {
    /// trigger predicate per clause position
    triggers: Vec<String>,
    /// (trigger, clause positions) in first-seen order
    buckets: Vec<(String, Vec<usize>)>,
    /// trigger → bucket position
    bucket_of: HashMap<String, usize>,
}

impl ClauseIndex {
    /// Build the index over `clauses` (static — the `TBox` does not change
    /// during a run).
    #[must_use]
    pub fn build(clauses: &[DLClause]) -> Self {
        let mut index = ClauseIndex::default();
        for (pos, clause) in clauses.iter().enumerate() {
            let trigger = trigger_predicate(clause);
            index.triggers.push(trigger.clone());
            let bucket = *index.bucket_of.entry(trigger.clone()).or_insert_with(|| {
                index.buckets.push((trigger, Vec::new()));
                index.buckets.len() - 1
            });
            index.buckets[bucket].1.push(pos);
        }
        index
    }

    /// The trigger predicate assigned to clause `pos`.
    #[must_use]
    pub fn trigger(&self, pos: usize) -> &str {
        self.triggers
            .get(pos)
            .map_or(ALWAYS_TRIGGER, String::as_str)
    }

    /// Number of trigger buckets (fairness cursor domain).
    #[must_use]
    pub fn bucket_count(&self) -> usize {
        self.buckets.len()
    }

    /// Bucket `i` as `(trigger, clause positions)`.
    #[must_use]
    pub fn bucket(&self, i: usize) -> (&str, &[usize]) {
        self.buckets
            .get(i)
            .map_or((ALWAYS_TRIGGER, &[]), |(t, ps)| (t.as_str(), ps.as_slice()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dl_clauses::{DLAtom, DLClause};

    fn clause(id: &str, body_preds: &[&str]) -> DLClause {
        let body = body_preds
            .iter()
            .map(|p| DLAtom::concept_assertion(p, "X1"))
            .collect();
        DLClause::new(
            vec![DLAtom::concept_assertion("H", "X1")],
            body,
            id.to_string(),
        )
    }

    #[test]
    fn trigger_is_first_non_structural_body_atom() {
        assert_eq!(trigger_predicate(&clause("c1", &["A", "B"])), "A");
        assert_eq!(
            trigger_predicate(&clause("c2", &["∃R.C", "B"])),
            "B",
            "structural atoms are skipped when choosing a trigger"
        );
        assert_eq!(
            trigger_predicate(&clause("c3", &["∃R.C"])),
            ALWAYS_TRIGGER,
            "all-structural bodies are always attempted"
        );
        assert_eq!(
            trigger_predicate(&clause("c4", &[])),
            ALWAYS_TRIGGER,
            "empty bodies are always attempted"
        );
    }

    #[test]
    fn buckets_group_clauses_by_trigger() {
        let clauses = vec![
            clause("c1", &["A"]),
            clause("c2", &["B"]),
            clause("c3", &["A", "B"]),
        ];
        let index = ClauseIndex::build(&clauses);
        assert_eq!(index.bucket_count(), 2);
        let mut seen_a = 0;
        let mut seen_b = 0;
        for i in 0..index.bucket_count() {
            let (trigger, positions) = index.bucket(i);
            match trigger {
                "A" => seen_a = positions.len(),
                "B" => seen_b = positions.len(),
                _ => panic!("unexpected bucket {trigger}"),
            }
        }
        assert_eq!((seen_a, seen_b), (2, 1));
        assert_eq!(index.trigger(2), "A");
    }
}
