use bevy::prelude::*;
use std::fmt;

/// SplitMix64 makes action selection deterministic for a given candidate order.
#[derive(Clone, Copy, Debug)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

/// A single UI action recorded in an exploration trace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Click the button identified by `label`. The discovery index is diagnostic only.
    ClickButton { index: usize, label: String },
    /// Advance one frame without clicking.
    Tick,
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClickButton { index, label } => write!(f, "Click(#{index} {label:?})"),
            Self::Tick => write!(f, "Tick"),
        }
    }
}

/// Update after which a failure was observed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Startup,
    Press,
    Release,
    Tick,
}

/// Observed failure, shortened when replay confirms the same diagnostic.
#[derive(Clone, Debug)]
pub struct Counterexample {
    pub seed: u64,
    pub phase: Phase,
    pub invariant: String,
    pub message: String,
    pub trace: Vec<Action>,
}

impl fmt::Display for Counterexample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Invariant {:?} failed (seed {}): {}",
            self.invariant, self.seed, self.message
        )?;
        writeln!(f, "Trace ({} steps, {:?}):", self.trace.len(), self.phase)?;
        for (i, action) in self.trace.iter().enumerate() {
            writeln!(f, "  {}. {action}", i + 1)?;
        }
        Ok(())
    }
}

type InvariantFn = Box<dyn Fn(&mut World) -> Result<(), String>>;

/// Bombadil-style autonomous UI explorer with automatic trace shrinking.
pub struct Explorer {
    seed: u64,
    steps: usize,
    invariants: Vec<(String, InvariantFn)>,
}

impl Explorer {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            steps: 25,
            invariants: Vec::new(),
        }
    }

    pub fn with_steps(mut self, steps: usize) -> Self {
        self.steps = steps;
        self
    }

    pub fn with_invariant(
        mut self,
        name: impl Into<String>,
        check: impl Fn(&mut World) -> Result<(), String> + 'static,
    ) -> Self {
        self.invariants.push((name.into(), Box::new(check)));
        self
    }

    /// Explore ECS interactions, checking the initial update and every following update.
    pub fn run(&self, build_app: impl Fn() -> App) -> Result<(), Counterexample> {
        let mut app = build_app();
        let mut trace = Vec::new();
        self.update(&mut app, Phase::Startup, &trace)?;
        let mut rng = Rng::new(self.seed);
        for _ in 0..self.steps {
            let buttons = visible_buttons(app.world_mut());
            let index = rng.below(buttons.len() + 1);
            let target = buttons.get(index);
            trace.push(match target {
                Some((_, label)) => Action::ClickButton {
                    index,
                    label: label.clone(),
                },
                None => Action::Tick,
            });
            if let Err(failure) = self.step(&mut app, target.map(|b| b.0), &trace) {
                return Err(self.shrink(&build_app, failure));
            }
        }
        Ok(())
    }

    fn update(&self, app: &mut App, phase: Phase, trace: &[Action]) -> Result<(), Counterexample> {
        app.update();
        for (name, check) in &self.invariants {
            if let Err(message) = check(app.world_mut()) {
                return Err(Counterexample {
                    seed: self.seed,
                    phase,
                    invariant: name.clone(),
                    message,
                    trace: trace.to_vec(),
                });
            }
        }
        Ok(())
    }

    fn step(
        &self,
        app: &mut App,
        target: Option<Entity>,
        trace: &[Action],
    ) -> Result<(), Counterexample> {
        let Some(entity) = target else {
            return self.update(app, Phase::Tick, trace);
        };
        press_button(app.world_mut(), entity);
        self.update(app, Phase::Press, trace)?;
        if let Some(mut interaction) = app.world_mut().get_mut::<Interaction>(entity)
            && *interaction == Interaction::Pressed
        {
            *interaction = Interaction::None;
        }
        self.update(app, Phase::Release, trace)
    }

    /// Return the first violation, or None if the trace passes. Missing and ambiguous
    /// labels are divergence errors. Give repeated buttons distinct Bevy Names.
    pub fn replay(
        &self,
        build_app: impl Fn() -> App,
        trace: &[Action],
    ) -> Result<Option<Counterexample>, String> {
        let mut app = build_app();
        if let Err(failure) = self.update(&mut app, Phase::Startup, &[]) {
            return Ok(Some(failure));
        }
        for (i, action) in trace.iter().enumerate() {
            let target = match action {
                Action::Tick => None,
                Action::ClickButton { label, .. } => {
                    let buttons = visible_buttons(app.world_mut());
                    let mut matches = buttons.iter().filter(|b| &b.1 == label);
                    let first = matches
                        .next()
                        .ok_or_else(|| format!("step {}: missing button {label:?}", i + 1))?;
                    if matches.next().is_some() {
                        return Err(format!("step {}: ambiguous button {label:?}", i + 1));
                    }
                    Some(first.0)
                }
            };
            if let Err(failure) = self.step(&mut app, target, &trace[..=i]) {
                return Ok(Some(failure));
            }
        }
        Ok(None)
    }

    fn shrink(&self, build_app: &impl Fn() -> App, mut failure: Counterexample) -> Counterexample {
        let mut i = 0;
        while i < failure.trace.len() {
            let mut candidate = failure.trace.clone();
            candidate.remove(i);
            if let Ok(Some(observed)) = self.replay(build_app, &candidate)
                && observed.invariant == failure.invariant
                && observed.message == failure.message
                && observed.phase == failure.phase
            {
                failure = observed;
                i = 0;
            } else {
                i += 1;
            }
        }
        failure
    }
}

fn visible_buttons(world: &mut World) -> Vec<(Entity, String)> {
    let mut out = Vec::new();
    let entities: Vec<Entity> = world
        .query_filtered::<Entity, With<Button>>()
        .iter(world)
        .collect();
    for entity in entities {
        if is_hidden(world, entity) {
            continue;
        }
        let label = button_label(world, entity);
        out.push((entity, label));
    }
    out
}

fn is_hidden(world: &World, mut entity: Entity) -> bool {
    loop {
        if matches!(world.get::<Visibility>(entity), Some(Visibility::Hidden)) {
            return true;
        }
        if matches!(world.get::<Node>(entity), Some(n) if n.display == Display::None) {
            return true;
        }
        if let Some(parent) = world.get::<ChildOf>(entity) {
            entity = parent.parent();
        } else {
            return false;
        }
    }
}

fn button_label(world: &World, root: Entity) -> String {
    if let Some(name) = world.get::<Name>(root) {
        return name.as_str().to_owned();
    }
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if let Some(text) = world.get::<Text>(e)
            && !text.0.trim().is_empty()
        {
            return text.0.clone();
        }
        if let Some(children) = world.get::<Children>(e) {
            for child in children.iter().rev() {
                stack.push(child);
            }
        }
    }
    format!("{root:?}")
}

fn press_button(world: &mut World, entity: Entity) {
    if let Some(mut interaction) = world.get_mut::<Interaction>(entity) {
        *interaction = Interaction::Pressed;
    }
}
