use super::{Monitor, PendingResponse, Rule, TemporalProperty, virtual_now};
use bevy::prelude::World;
use std::{rc::Rc, time::Duration};

/// A temporal formula over completed Bevy updates. Predicates should be pure.
#[derive(Clone)]
pub struct Formula(Rc<Node>);

enum Node {
    Now(Box<dyn Fn(&World) -> bool>),
    Bind(Box<dyn Fn(&World) -> Formula>),
    Eventually(Formula),
    Next(Formula),
    Not(Formula),
    Within(Duration, Formula),
    Binary(Operator, Formula, Formula),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operator {
    And,
    Or,
}

impl std::ops::Not for Formula {
    type Output = Self;

    /// Negate a verdict without resolving a pending obligation early.
    fn not(self) -> Self {
        match self.0.as_ref() {
            Node::Not(inner) => inner.clone(),
            _ => Self(Rc::new(Node::Not(self))),
        }
    }
}

impl Formula {
    pub fn now(predicate: impl Fn(&World) -> bool + 'static) -> Self {
        Self(Rc::new(Node::Now(Box::new(predicate))))
    }
    /// Bind an owned value when this operand starts (not when the spec is built).
    /// Its resulting formula begins on that same update and can outlive it.
    pub fn capture<T: 'static>(
        read: impl Fn(&World) -> T + 'static,
        check: impl Fn(T) -> Self + 'static,
    ) -> Self {
        Self(Rc::new(Node::Bind(Box::new(move |world| {
            check(read(world))
        }))))
    }
    /// True if the predicate holds now or on any later update. An unfinished
    /// search is pending, not a violation, even at the end of a fuzz run.
    pub fn eventually(predicate: impl Fn(&World) -> bool + 'static) -> Self {
        Self::now(predicate).eventually_holds()
    }
    /// Search for a starting update on which this entire formula holds. Attempts
    /// may overlap. One failed attempt does not rule out a later witness.
    pub fn eventually_holds(self) -> Self {
        if matches!(self.0.as_ref(), Node::Eventually(_)) {
            self
        } else {
            Self(Rc::new(Node::Eventually(self)))
        }
    }
    /// Evaluate this formula starting exactly one update later, never on this update.
    pub fn next(self) -> Self {
        Self(Rc::new(Node::Next(self)))
    }
    /// Require this formula to resolve by an inclusive Bevy virtual-time deadline.
    /// Use `eventually(predicate).within(limit)` to wait for a predicate to become true.
    pub fn within(self, limit: Duration) -> Self {
        Self(Rc::new(Node::Within(limit, self)))
    }
    pub fn and(self, other: Self) -> Self {
        Self(Rc::new(Node::Binary(Operator::And, self, other)))
    }
    pub fn or(self, other: Self) -> Self {
        Self(Rc::new(Node::Binary(Operator::Or, self, other)))
    }

    /// Both operands start on the same update. A false antecedent or true
    /// consequent satisfies the implication, even if the other is still pending.
    pub fn implies(self, consequent: Self) -> Self {
        (!self).or(consequent)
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
            rule: Box::new(FormulaRule {
                start_check: move |w: &World| guard(w).then(|| self.clone()),
                coalesce: true,
            }),
        }
    }

    fn evaluate(&self, world: &World) -> Result<Evaluation, String> {
        Ok(match self.0.as_ref() {
            Node::Now(predicate) => Evaluation::Known(predicate(world)),
            Node::Bind(bind) => bind(world).evaluate(world)?,
            Node::Eventually(body) => {
                Evaluation::search(body, std::iter::once_with(|| body.evaluate(world)))?
            }
            Node::Next(formula) => Evaluation::Later(formula.clone()),
            Node::Not(formula) => formula.evaluate(world)?.negated(),
            Node::Within(limit, formula) => {
                let now = virtual_now(world)?;
                formula
                    .evaluate(world)?
                    .bounded(now.saturating_add(*limit), now)
            }
            Node::Binary(op, left, right) => {
                op.combine(left.evaluate(world)?, || right.evaluate(world))?
            }
        })
    }

    fn horizon(&self) -> Option<u32> {
        match self.0.as_ref() {
            Node::Now(_) => Some(0),
            Node::Eventually(_) | Node::Bind(_) => None,
            Node::Next(f) => f.horizon()?.checked_add(1),
            Node::Within(_, f) | Node::Not(f) => f.horizon(),
            Node::Binary(_, a, b) => Some(a.horizon()?.max(b.horizon()?)),
        }
    }
}

// Residuals own their shared formula nodes, including any captured values.
enum Evaluation {
    Known(bool),
    Later(Formula),
    Not(Box<Self>),
    Deadline(Duration, Box<Self>),
    Search { body: Formula, attempts: Vec<Self> },
    Binary(Operator, Box<(Self, Self)>),
}

impl Operator {
    fn combine(
        self,
        left: Evaluation,
        right: impl FnOnce() -> Result<Evaluation, String>,
    ) -> Result<Evaluation, String> {
        let decisive = matches!(self, Self::Or);
        if let Evaluation::Known(value) = left {
            return if value == decisive { Ok(left) } else { right() };
        }
        Ok(match right()? {
            Evaluation::Known(value) if value == decisive => Evaluation::Known(value),
            Evaluation::Known(_) => left,
            right => Evaluation::Binary(self, Box::new((left, right))),
        })
    }
}

impl Evaluation {
    fn search(
        body: &Formula,
        results: impl Iterator<Item = Result<Self, String>>,
    ) -> Result<Self, String> {
        let mut attempts = Vec::new();
        for result in results {
            match result? {
                Self::Known(true) => return Ok(Self::Known(true)),
                Self::Known(false) => (),
                attempt if !attempts.iter().any(|old: &Self| old.same_future(&attempt)) => {
                    attempts.push(attempt)
                }
                _ => (),
            }
        }
        Ok(Self::Search {
            body: body.clone(),
            attempts,
        })
    }

    fn negated(self) -> Self {
        match self {
            Self::Known(value) => Self::Known(!value),
            Self::Not(inner) => *inner,
            pending => Self::Not(Box::new(pending)),
        }
    }

    fn bounded(self, deadline: Duration, now: Duration) -> Self {
        match self {
            Self::Known(_) => self,
            _ if now >= deadline => Self::Known(false),
            Self::Deadline(inner, rest) => Self::Deadline(inner.min(deadline), rest),
            other => Self::Deadline(deadline, Box::new(other)),
        }
    }
    fn advance(self, world: &World) -> Result<Self, String> {
        match self {
            Self::Known(_) => Ok(self),
            Self::Later(f) => f.evaluate(world),
            Self::Not(inner) => Ok(inner.advance(world)?.negated()),
            Self::Search { body, attempts } => {
                let existing = attempts.into_iter().map(|a| a.advance(world));
                Self::search(
                    &body,
                    existing.chain(std::iter::once_with(|| body.evaluate(world))),
                )
            }
            Self::Deadline(deadline, rest) => {
                let now = virtual_now(world)?;
                if now > deadline {
                    Ok(Self::Known(false))
                } else {
                    Ok(rest.advance(world)?.bounded(deadline, now))
                }
            }
            Self::Binary(op, pair) => {
                let (a, b) = *pair;
                op.combine(a.advance(world)?, || b.advance(world))
            }
        }
    }
    fn same_future(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Deadline(a, left), Self::Deadline(b, right)) => {
                a == b && left.same_future(right)
            }
            (
                Self::Search {
                    body: a,
                    attempts: left,
                },
                Self::Search {
                    body: b,
                    attempts: right,
                },
            ) => {
                Rc::ptr_eq(&a.0, &b.0)
                    && left.len() == right.len()
                    && left.iter().zip(right).all(|(a, b)| a.same_future(b))
            }
            (Self::Not(left), Self::Not(right)) => left.same_future(right),
            (Self::Later(left), Self::Later(right)) => Rc::ptr_eq(&left.0, &right.0),
            (Self::Binary(a, left), Self::Binary(b, right)) => {
                a == b && left.0.same_future(&right.0) && left.1.same_future(&right.1)
            }
            _ => false,
        }
    }
    fn remaining(&self) -> Option<u32> {
        match self {
            Self::Known(_) => Some(0),
            Self::Search { .. } => None,
            Self::Later(f) => f.horizon()?.checked_add(1),
            Self::Deadline(_, rest) | Self::Not(rest) => rest.remaining(),
            Self::Binary(_, pair) => Some(pair.0.remaining()?.max(pair.1.remaining()?)),
        }
    }
}

impl TemporalProperty {
    /// After the startup update of each fresh trial, construct a formula from
    /// that world's initial state. Start the bound formula on every update,
    /// including startup. Only unresolved inner checks are reported as pending.
    pub fn always_from_start(
        name: impl Into<String>,
        bind: impl Fn(&World) -> Formula + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            rule: Box::new(StartupRule(bind)),
        }
    }

    /// Bind each owned snapshot returned by capture into a new formula. None
    /// starts no obligation. Earlier checks continue against their own snapshots.
    pub fn capture<T: 'static>(
        name: impl Into<String>,
        capture: impl Fn(&World) -> Option<T> + 'static,
        check: impl Fn(T) -> Formula + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            rule: Box::new(FormulaRule {
                start_check: move |world: &World| capture(world).map(&check),
                coalesce: false,
            }),
        }
    }
}

struct StartupRule<F>(F);
impl<F: Fn(&World) -> Formula> Rule for StartupRule<F> {
    fn start(&self) -> Box<dyn Monitor + '_> {
        let mut bound: Option<Formula> = None;
        Box::new(FormulaMonitor::new(
            move |world: &World| Some(bound.get_or_insert_with(|| (self.0)(world)).clone()),
            true,
        ))
    }
}

struct FormulaRule<F> {
    start_check: F,
    coalesce: bool,
}
impl<F: Fn(&World) -> Option<Formula>> Rule for FormulaRule<F> {
    fn start(&self) -> Box<dyn Monitor + '_> {
        Box::new(FormulaMonitor::new(&self.start_check, self.coalesce))
    }
}
struct FormulaMonitor<F> {
    start_check: F,
    coalesce: bool,
    pending: Vec<Evaluation>,
    previous: Vec<Evaluation>,
}
impl<F> FormulaMonitor<F> {
    fn new(start_check: F, coalesce: bool) -> Self {
        Self {
            start_check,
            coalesce,
            pending: Vec::new(),
            previous: Vec::new(),
        }
    }
}
impl<F: FnMut(&World) -> Option<Formula>> Monitor for FormulaMonitor<F> {
    fn observe(&mut self, world: &World) -> Result<(), String> {
        std::mem::swap(&mut self.previous, &mut self.pending);
        let existing = self.previous.drain(..).map(|old| old.advance(world));
        let fresh =
            std::iter::once_with(|| (self.start_check)(world).map(|f| f.evaluate(world))).flatten();
        for result in existing.chain(fresh) {
            match result? {
                Evaluation::Known(false) => return Err("temporal formula is false".into()),
                Evaluation::Known(true) => (),
                // Identical residual checks need the same future witness. Coalesce even
                // when older, previously distinct branches have just converged.
                obligation
                    if !self.coalesce
                        || !self.pending.iter().any(|p| p.same_future(&obligation)) =>
                {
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
