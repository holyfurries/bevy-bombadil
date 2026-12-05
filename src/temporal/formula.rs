use super::{Monitor, PendingResponse, Rule, TemporalProperty};
use bevy::prelude::World;

/// A finite-horizon formula over completed Bevy updates. Predicates should be pure.
pub struct Formula(Node);

enum Node {
    Now(Box<dyn Fn(&World) -> bool>),
    Next(Box<Formula>),
    Binary(Operator, Box<Formula>, Box<Formula>),
}

#[derive(Clone, Copy)]
enum Operator {
    And,
    Or,
}

impl Formula {
    pub fn now(predicate: impl Fn(&World) -> bool + 'static) -> Self {
        Self(Node::Now(Box::new(predicate)))
    }
    /// Evaluate this formula starting exactly one update later, never on this update.
    pub fn next(self) -> Self {
        Self(Node::Next(Box::new(self)))
    }
    pub fn and(self, other: Self) -> Self {
        Self(Node::Binary(Operator::And, Box::new(self), Box::new(other)))
    }
    pub fn or(self, other: Self) -> Self {
        Self(Node::Binary(Operator::Or, Box::new(self), Box::new(other)))
    }

    /// Start a separate check on every update, including startup.
    pub fn always(self, name: impl Into<String>) -> TemporalProperty {
        self.always_when(name, |_| true)
    }

    /// Start a check on each update for which the guard is true. A later false guard
    /// does not cancel earlier checks. For transition semantics supply an edge predicate.
    pub fn always_when(
        self,
        name: impl Into<String>,
        guard: impl Fn(&World) -> bool + 'static,
    ) -> TemporalProperty {
        TemporalProperty {
            name: name.into(),
            rule: Box::new(Guarded {
                formula: self,
                guard,
            }),
        }
    }

    fn evaluate(&self, world: &World) -> Evaluation<'_> {
        match &self.0 {
            Node::Now(predicate) => Evaluation::Known(predicate(world)),
            Node::Next(formula) => Evaluation::Later(formula),
            Node::Binary(op, left, right) => {
                op.combine(left.evaluate(world), || right.evaluate(world))
            }
        }
    }

    fn horizon(&self) -> u32 {
        match &self.0 {
            Node::Now(_) => 0,
            Node::Next(f) => 1 + f.horizon(),
            Node::Binary(_, a, b) => a.horizon().max(b.horizon()),
        }
    }
}

// Keep only undecided branches, not past Worlds. Obligations cannot outlive
// the maximum number of nested Next nodes on any path through the formula.
enum Evaluation<'a> {
    Known(bool),
    Later(&'a Formula),
    Binary(Operator, Box<(Self, Self)>),
}

impl Operator {
    fn combine<'a>(
        self,
        left: Evaluation<'a>,
        right: impl FnOnce() -> Evaluation<'a>,
    ) -> Evaluation<'a> {
        let decisive = matches!(self, Self::Or);
        if let Evaluation::Known(value) = left {
            return if value == decisive { left } else { right() };
        }
        match right() {
            Evaluation::Known(value) if value == decisive => Evaluation::Known(value),
            Evaluation::Known(_) => left,
            right => Evaluation::Binary(self, Box::new((left, right))),
        }
    }
}

impl<'a> Evaluation<'a> {
    fn advance(self, world: &World) -> Self {
        match self {
            Self::Known(_) => self,
            Self::Later(f) => f.evaluate(world),
            Self::Binary(op, pair) => {
                let (a, b) = *pair;
                op.combine(a.advance(world), || b.advance(world))
            }
        }
    }
    fn remaining(&self) -> u32 {
        match self {
            Self::Known(_) => 0,
            Self::Later(f) => 1 + f.horizon(),
            Self::Binary(_, pair) => pair.0.remaining().max(pair.1.remaining()),
        }
    }
}

struct Guarded<G> {
    formula: Formula,
    guard: G,
}
impl<G: Fn(&World) -> bool> Rule for Guarded<G> {
    fn start(&self) -> Box<dyn Monitor + '_> {
        Box::new(FormulaMonitor {
            spec: self,
            pending: Vec::new(),
        })
    }
}
struct FormulaMonitor<'a, G> {
    spec: &'a Guarded<G>,
    pending: Vec<Evaluation<'a>>,
}
impl<G: Fn(&World) -> bool> Monitor for FormulaMonitor<'_, G> {
    fn observe(&mut self, world: &World) -> Result<(), String> {
        let mut failed = false;
        self.pending.retain_mut(|old| {
            let next = std::mem::replace(old, Evaluation::Known(true)).advance(world);
            failed |= matches!(next, Evaluation::Known(false));
            *old = next;
            !matches!(old, Evaluation::Known(_))
        });
        if !failed && (self.spec.guard)(world) {
            match self.spec.formula.evaluate(world) {
                Evaluation::Known(passed) => failed = !passed,
                obligation => self.pending.push(obligation),
            }
        }
        if failed {
            Err("temporal formula is false".into())
        } else {
            Ok(())
        }
    }
    fn pending(&self, property: &str, out: &mut Vec<PendingResponse>) {
        out.extend(self.pending.iter().map(|p| PendingResponse {
            property: property.to_owned(),
            key: None,
            updates_remaining: p.remaining(),
        }));
    }
}
