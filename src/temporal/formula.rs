use super::{Monitor, PendingResponse, Rule, TemporalProperty};
use bevy::prelude::{Time, Virtual, World};
use std::time::Duration;

/// A temporal formula over completed Bevy updates. Predicates should be pure.
pub struct Formula(Node);

enum Node {
    Now(Box<dyn Fn(&World) -> bool>),
    Eventually(Box<dyn Fn(&World) -> bool>),
    Next(Box<Formula>),
    Within(Duration, Box<Formula>),
    Binary(Operator, Box<Formula>, Box<Formula>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operator {
    And,
    Or,
}

impl Formula {
    pub fn now(predicate: impl Fn(&World) -> bool + 'static) -> Self {
        Self(Node::Now(Box::new(predicate)))
    }
    /// True if the predicate holds now or on any later update. An unfinished
    /// search is pending, not a violation, even at the end of a fuzz run.
    pub fn eventually(predicate: impl Fn(&World) -> bool + 'static) -> Self {
        Self(Node::Eventually(Box::new(predicate)))
    }
    /// Evaluate this formula starting exactly one update later, never on this update.
    pub fn next(self) -> Self {
        Self(Node::Next(Box::new(self)))
    }
    /// Require this formula to resolve by an inclusive Bevy virtual-time deadline.
    /// Use `eventually(predicate).within(limit)` to wait for a predicate to become true.
    pub fn within(self, limit: Duration) -> Self {
        Self(Node::Within(limit, Box::new(self)))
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

    fn uses_virtual_time(&self) -> bool {
        match &self.0 {
            Node::Within(_, _) => true,
            Node::Next(f) => f.uses_virtual_time(),
            Node::Binary(_, a, b) => a.uses_virtual_time() || b.uses_virtual_time(),
            Node::Now(_) | Node::Eventually(_) => false,
        }
    }

    fn evaluate(&self, world: &World, now: Duration) -> Evaluation<'_> {
        match &self.0 {
            Node::Now(predicate) => Evaluation::Known(predicate(world)),
            Node::Eventually(predicate) => {
                if predicate(world) {
                    Evaluation::Known(true)
                } else {
                    Evaluation::Later(self)
                }
            }
            Node::Next(formula) => Evaluation::Later(formula),
            Node::Within(limit, formula) => formula
                .evaluate(world, now)
                .bounded(now.saturating_add(*limit), now),
            Node::Binary(op, left, right) => {
                op.combine(left.evaluate(world, now), || right.evaluate(world, now))
            }
        }
    }

    fn horizon(&self) -> Option<u32> {
        match &self.0 {
            Node::Now(_) => Some(0),
            Node::Eventually(_) => None,
            Node::Next(f) => f.horizon()?.checked_add(1),
            Node::Within(_, f) => f.horizon(),
            Node::Binary(_, a, b) => Some(a.horizon()?.max(b.horizon()?)),
        }
    }
}

// Keep undecided branches, not past Worlds. Later points into the immutable spec.
enum Evaluation<'a> {
    Known(bool),
    Later(&'a Formula),
    Deadline(Duration, Box<Self>),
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
    fn bounded(self, deadline: Duration, now: Duration) -> Self {
        match self {
            Self::Known(_) => self,
            _ if now >= deadline => Self::Known(false),
            Self::Deadline(inner, rest) => Self::Deadline(inner.min(deadline), rest),
            other => Self::Deadline(deadline, Box::new(other)),
        }
    }
    fn advance(self, world: &World, now: Duration) -> Self {
        match self {
            Self::Known(_) => self,
            Self::Later(f) => f.evaluate(world, now),
            Self::Deadline(deadline, _) if now > deadline => Self::Known(false),
            Self::Deadline(deadline, rest) => rest.advance(world, now).bounded(deadline, now),
            Self::Binary(op, pair) => {
                let (a, b) = *pair;
                op.combine(a.advance(world, now), || b.advance(world, now))
            }
        }
    }
    fn same_future(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Deadline(a, left), Self::Deadline(b, right)) => {
                a == b && left.same_future(right)
            }
            (Self::Later(left), Self::Later(right)) => std::ptr::eq(*left, *right),
            (Self::Binary(a, left), Self::Binary(b, right)) => {
                a == b && left.0.same_future(&right.0) && left.1.same_future(&right.1)
            }
            _ => false,
        }
    }
    fn remaining(&self) -> Option<u32> {
        match self {
            Self::Known(_) => Some(0),
            Self::Later(f) => f.horizon()?.checked_add(1),
            Self::Deadline(_, rest) => rest.remaining(),
            Self::Binary(_, pair) => Some(pair.0.remaining()?.max(pair.1.remaining()?)),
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
            uses_virtual_time: self.formula.uses_virtual_time(),
            pending: Vec::new(),
            previous: Vec::new(),
        })
    }
}
struct FormulaMonitor<'a, G> {
    spec: &'a Guarded<G>,
    uses_virtual_time: bool,
    pending: Vec<Evaluation<'a>>,
    previous: Vec<Evaluation<'a>>,
}
impl<G: Fn(&World) -> bool> Monitor for FormulaMonitor<'_, G> {
    fn observe(&mut self, world: &World) -> Result<(), String> {
        let now = if self.uses_virtual_time {
            world
                .get_resource::<Time<Virtual>>()
                .ok_or("time-bounded formula requires Bevy Time<Virtual>")?
                .elapsed()
        } else {
            Duration::ZERO
        };
        std::mem::swap(&mut self.previous, &mut self.pending);
        let existing = self.previous.drain(..).map(|old| old.advance(world, now));
        let fresh = std::iter::once_with(|| {
            (self.spec.guard)(world).then(|| self.spec.formula.evaluate(world, now))
        })
        .flatten();
        for result in existing.chain(fresh) {
            match result {
                Evaluation::Known(false) => return Err("temporal formula is false".into()),
                Evaluation::Known(true) => (),
                // Identical residual checks need the same future witness. Coalesce even
                // when older, previously distinct branches have just converged.
                obligation if !self.pending.iter().any(|p| p.same_future(&obligation)) => {
                    self.pending.push(obligation)
                }
                _ => (),
            }
        }
        Ok(())
    }
    fn pending(&self, property: &str, out: &mut Vec<PendingResponse>) {
        out.extend(self.pending.iter().map(|p| PendingResponse {
            property: property.to_owned(),
            key: None,
            updates_remaining: p.remaining(),
        }));
    }
}
