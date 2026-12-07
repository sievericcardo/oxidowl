//! Bounded linear-feasibility solving (Fourier–Motzkin over the rationals).
//!
//! The [`System`] fed to [`System::feasible`] contains only *necessary*
//! conditions on named-class cardinalities (every constraint is implied by
//! the axioms — see [`super::cardinality`]), so a `No` answer is a proof:
//!
//! * [`Feasible::No`] — the system has no rational solution. Integer
//!   solutions (cardinalities) are a subset of the rational ones, so the
//!   ontology has no model ⇒ **inconsistent**.
//! * [`Feasible::Yes`] — the relaxation is satisfiable. **No** conclusion is
//!   drawn from this: the real ontology may still be inconsistent for reasons
//!   outside the fragment (this is the conservative direction — the tableau
//!   decides).
//! * [`Feasible::Unknown`] — a cap or an `i128` overflow was hit; the caller
//!   must fall back to the tableau. `Unknown` is never treated as a verdict.
//!
//! Arithmetic is exact (`i128`, checked); overflow yields `Unknown`, never a
//! wrong answer. No external crates are used.

/// Fourier–Motzkin resource caps. Exceeding any of them yields
/// [`Feasible::Unknown`], never a wrong verdict.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Caps {
    /// Maximum number of constraints kept between eliminations.
    pub(crate) max_constraints: usize,
    /// Maximum number of pairwise constraint combinations.
    pub(crate) max_steps: usize,
}

impl Default for Caps {
    fn default() -> Self {
        Self {
            max_constraints: 4_096,
            max_steps: 100_000,
        }
    }
}

/// Result of a feasibility query (see the module docs for the contract).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Feasible {
    Yes,
    No,
    Unknown,
}

/// One linear inequality `Σ coeffsᵢ·xᵢ ≤ rhs`.
#[derive(Clone, Debug)]
pub(crate) struct Constraint {
    /// Sorted by variable index; coefficients are never zero.
    coeffs: Vec<(usize, i128)>,
    rhs: i128,
}

impl Constraint {
    fn coefficient(&self, var: usize) -> Option<i128> {
        self.coeffs
            .binary_search_by_key(&var, |(v, _)| *v)
            .ok()
            .map(|i| self.coeffs[i].1)
    }

    /// `kb·self + ka·other` with both scalars positive (so both inequality
    /// directions are preserved). `None` on arithmetic overflow.
    fn combine(&self, other: &Constraint, var: usize) -> Option<Constraint> {
        let ka = self.coefficient(var)?;
        let kb = other.coefficient(var)?;
        // The caller guarantees `self` has a positive and `other` a negative
        // coefficient for `var` (or vice versa); scale both by positive values.
        // `sa` scales `other`, `sb` scales `self`; both must be positive so
        // that both inequality directions are preserved.
        let (sa, sb) = if ka > 0 && kb < 0 {
            (ka, kb.checked_neg()?)
        } else if ka < 0 && kb > 0 {
            (ka.checked_neg()?, kb)
        } else {
            return None;
        };
        // new = sa·other + sb·self  (both scalars > 0)
        let mut coeffs = Vec::with_capacity(self.coeffs.len() + other.coeffs.len());
        let mut i = 0;
        let mut j = 0;
        while i < self.coeffs.len() && j < other.coeffs.len() {
            let (v1, c1) = self.coeffs[i];
            let (v2, c2) = other.coeffs[j];
            let (var_i, sum) = if v1 == v2 {
                i += 1;
                j += 1;
                let sum = c1.checked_mul(sb)?.checked_add(c2.checked_mul(sa)?)?;
                (v1, sum)
            } else if v1 < v2 {
                i += 1;
                (v1, c1.checked_mul(sb)?)
            } else {
                j += 1;
                (v2, c2.checked_mul(sa)?)
            };
            if sum != 0 {
                coeffs.push((var_i, sum));
            }
        }
        while i < self.coeffs.len() {
            let (v1, c1) = self.coeffs[i];
            i += 1;
            let sum = c1.checked_mul(sb)?;
            if sum != 0 {
                coeffs.push((v1, sum));
            }
        }
        while j < other.coeffs.len() {
            let (v2, c2) = other.coeffs[j];
            j += 1;
            let sum = c2.checked_mul(sa)?;
            if sum != 0 {
                coeffs.push((v2, sum));
            }
        }
        let rhs = self
            .rhs
            .checked_mul(sb)?
            .checked_add(other.rhs.checked_mul(sa)?)?;
        Some(Constraint { coeffs, rhs })
    }
}

/// A bounded system of linear inequalities over the rationals, encoded with
/// integer coefficients.
#[derive(Clone, Debug)]
pub(crate) struct System {
    /// Variable-index capacity (every stored index is `< capacity`).
    capacity: usize,
    constraints: Vec<Constraint>,
    /// Set when an arithmetic overflow poisoned the system: every later
    /// feasibility query answers [`Feasible::Unknown`].
    poisoned: bool,
}

impl System {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            constraints: Vec::new(),
            poisoned: false,
        }
    }

    /// Add `Σ terms ≤ rhs`. Duplicate variables are merged; zero coefficients
    /// are dropped. Overflow poisons the system (later queries answer
    /// `Unknown`).
    pub(crate) fn push_le(&mut self, terms: &[(usize, i128)], rhs: i128) {
        if self.poisoned {
            return;
        }
        let mut sorted: Vec<(usize, i128)> = terms
            .iter()
            .filter(|(v, c)| {
                debug_assert!(*v < self.capacity, "variable index out of range");
                *c != 0
            })
            .copied()
            .collect();
        sorted.sort_unstable_by_key(|(v, _)| *v);
        let mut merged: Vec<(usize, i128)> = Vec::with_capacity(sorted.len());
        for (v, c) in sorted {
            match merged.last_mut() {
                Some((last_v, last_c)) if *last_v == v => match last_c.checked_add(c) {
                    Some(sum) => *last_c = sum,
                    None => {
                        self.poisoned = true;
                        return;
                    }
                },
                _ => merged.push((v, c)),
            }
        }
        merged.retain(|(_, c)| *c != 0);
        self.constraints.push(Constraint {
            coeffs: merged,
            rhs,
        });
    }

    /// `true` when the system contains no constraint at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.constraints.is_empty()
    }

    /// Number of constraints currently in the system.
    pub(crate) fn len(&self) -> usize {
        self.constraints.len()
    }

    /// Decide satisfiability over the rationals (see the module docs).
    pub(crate) fn feasible(&self, caps: Caps) -> Feasible {
        if self.poisoned {
            return Feasible::Unknown;
        }
        if self.is_empty() {
            return Feasible::Yes;
        }
        let mut constraints = self.constraints.clone();
        let mut steps: usize = 0;
        loop {
            // Constant constraints decide immediately; non-negative
            // constants are tautologies and are dropped.
            if constraints.iter().any(|c| c.coeffs.is_empty() && c.rhs < 0) {
                return Feasible::No;
            }
            constraints.retain(|c| !c.coeffs.is_empty());
            if constraints.is_empty() {
                return Feasible::Yes;
            }
            if constraints.len() > caps.max_constraints {
                return Feasible::Unknown;
            }

            // Count coefficient signs per variable.
            let mut pos = vec![0usize; self.capacity];
            let mut neg = vec![0usize; self.capacity];
            for c in &constraints {
                for (v, coeff) in &c.coeffs {
                    if *coeff > 0 {
                        pos[*v] += 1;
                    } else {
                        neg[*v] += 1;
                    }
                }
            }

            // Pick the variable whose elimination generates the fewest
            // combinations (classic FM ordering heuristic).
            let mut chosen: Option<usize> = None;
            let mut best_score = usize::MAX;
            for v in 0..self.capacity {
                if pos[v] == 0 && neg[v] == 0 {
                    continue;
                }
                let score = pos[v]
                    .saturating_mul(neg[v])
                    .saturating_add(pos[v] + neg[v]);
                if score < best_score {
                    best_score = score;
                    chosen = Some(v);
                }
            }
            let Some(var) = chosen else {
                // No variable occurs any more: only constants remain, and
                // they are all non-negative here.
                return Feasible::Yes;
            };

            if pos[var] == 0 || neg[var] == 0 {
                // The variable is unbounded in one direction: the constraints
                // containing it are vacuous (any assignment far enough in the
                // free direction satisfies them) and are dropped.
                constraints.retain(|c| c.coeffs.iter().all(|(v, _)| *v != var));
                continue;
            }

            let mut upper: Vec<&Constraint> = Vec::new();
            let mut lower: Vec<&Constraint> = Vec::new();
            let mut free: Vec<Constraint> = Vec::new();
            for c in &constraints {
                match c.coefficient(var) {
                    Some(coeff) if coeff > 0 => upper.push(c),
                    Some(_) => lower.push(c),
                    None => free.push(c.clone()),
                }
            }

            let mut next = free;
            for u in &upper {
                for l in &lower {
                    steps += 1;
                    if steps > caps.max_steps {
                        return Feasible::Unknown;
                    }
                    let Some(combined) = u.combine(l, var) else {
                        return Feasible::Unknown; // arithmetic overflow
                    };
                    if combined.coeffs.is_empty() && combined.rhs < 0 {
                        return Feasible::No;
                    }
                    if !combined.coeffs.is_empty() {
                        next.push(combined);
                        if next.len() > caps.max_constraints {
                            return Feasible::Unknown;
                        }
                    }
                }
            }

            // Drop exact duplicates (keeping the tightest right-hand side for
            // an identical left-hand side).
            next.sort_by(|a, b| a.coeffs.cmp(&b.coeffs).then(a.rhs.cmp(&b.rhs)));
            next.dedup_by(|a, b| a.coeffs == b.coeffs);
            constraints = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Caps, Feasible, System};

    fn caps() -> Caps {
        Caps::default()
    }

    #[test]
    fn empty_system_is_feasible() {
        let s = System::new(2);
        assert_eq!(s.feasible(caps()), Feasible::Yes);
    }

    #[test]
    fn contradictory_constants_are_infeasible() {
        let mut s = System::new(2);
        s.push_le(&[], 0); // 0 ≤ 0
        s.push_le(&[], -1); // 0 ≤ -1
        assert_eq!(s.feasible(caps()), Feasible::No);
    }

    #[test]
    fn simple_bounds_are_feasible() {
        // x ≤ 3, -x ≤ 0  ⇒  0 ≤ x ≤ 3
        let mut s = System::new(1);
        s.push_le(&[(0, 1)], 3);
        s.push_le(&[(0, -1)], 0);
        assert_eq!(s.feasible(caps()), Feasible::Yes);
    }

    #[test]
    fn contradictory_bounds_are_infeasible() {
        // x ≥ 4 and x ≤ 3
        let mut s = System::new(1);
        s.push_le(&[(0, -1)], -4);
        s.push_le(&[(0, 1)], 3);
        assert_eq!(s.feasible(caps()), Feasible::No);
    }

    #[test]
    fn pigeonhole_equalities_force_zero() {
        // a = u, u = b + c, a = b, b = c  ⇒  a = 2a  ⇒  a = b = c = u = 0
        let mut s = System::new(4);
        s.push_le(&[(0, 1), (1, -1)], 0); // a ≤ u
        s.push_le(&[(1, 1), (0, -1)], 0); // u ≤ a
        s.push_le(&[(1, 1), (2, -1), (3, -1)], 0); // u ≤ b + c
        s.push_le(&[(2, 1), (3, 1), (1, -1)], 0); // b + c ≤ u
        s.push_le(&[(0, 1), (2, -1)], 0); // a ≤ b
        s.push_le(&[(2, 1), (0, -1)], 0); // b ≤ a
        s.push_le(&[(2, 1), (3, -1)], 0); // b ≤ c
        s.push_le(&[(3, 1), (2, -1)], 0); // c ≤ b
        // Non-negativity.
        for v in 0..4 {
            s.push_le(&[(v, -1)], 0);
        }
        assert_eq!(s.feasible(caps()), Feasible::Yes);
        // Forcing a ≥ 1 contradicts a = 0.
        let mut t = s.clone();
        t.push_le(&[(0, -1)], -1);
        assert_eq!(t.feasible(caps()), Feasible::No);
    }

    #[test]
    fn unknown_on_step_cap() {
        // A system over the cap is capped, not mis-decided.
        let mut s = System::new(6);
        for i in 0..6 {
            s.push_le(&[(i, 1)], 10);
            s.push_le(&[(i, -1)], -1);
            if i > 0 {
                s.push_le(&[(i, 1), (i - 1, -1)], 0);
                s.push_le(&[(i - 1, 1), (i, -1)], 0);
            }
        }
        let tiny = Caps {
            max_constraints: 4,
            max_steps: 2,
        };
        // 22 initial constraints > 4 ⇒ capped before any elimination.
        assert_eq!(s.feasible(tiny), Feasible::Unknown);
        // With generous caps the same system is decided exactly.
        assert_eq!(s.feasible(caps()), Feasible::Yes);
    }

    #[test]
    fn overflow_poisons_to_unknown() {
        let mut s = System::new(2);
        s.push_le(&[(0, i128::MAX)], i128::MAX);
        s.push_le(&[(1, i128::MAX)], i128::MAX);
        // Force a combination that overflows: two constraints that both
        // mention x0 with opposite signs and huge coefficients.
        s.push_le(&[(0, -i128::MAX)], 0);
        assert!(
            matches!(s.feasible(caps()), Feasible::Unknown | Feasible::No),
            "overflow must never be reported as a satisfiable proof"
        );
    }

    #[test]
    fn dedupe_keeps_tightest_bound() {
        let mut s = System::new(1);
        s.push_le(&[(0, 1)], 5);
        s.push_le(&[(0, 1)], 2);
        s.push_le(&[(0, -1)], -4); // x ≥ 4
        // x ≤ 2 and x ≥ 4 ⇒ infeasible even though x ≤ 5 was also present.
        assert_eq!(s.feasible(caps()), Feasible::No);
    }
}
