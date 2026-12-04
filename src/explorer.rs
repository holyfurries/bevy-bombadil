use bevy::prelude::*;
use std::fmt;

/// Deterministic splitmix64 PRNG so every exploration run and shrunk counterexample is 100%
/// reproducible from its seed.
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
    /// Click the `index`-th visible button (labelled `label` for readable failure traces).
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

/// Minimal counterexample returned when an invariant fails.
#[derive(Clone, Debug)]
pub struct Counterexample {
    pub seed: u64,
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
        writeln!(f, "Minimal trace ({} steps):", self.trace.len())?;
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

    /// Run autonomous exploration starting from `build_app()`. If any invariant fails,
    /// automatically shrinks the action trace to a minimal reproducible counterexample.
    pub fn run(&self, build_app: impl Fn() -> App) -> Result<(), Counterexample> {
        let mut app = build_app();
        app.update();
        if let Err((inv, msg)) = self.check_invariants(app.world_mut()) {
            return Err(Counterexample {
                seed: self.seed,
                invariant: inv,
                message: msg,
                trace: Vec::new(),
            });
        }

        let mut rng = Rng::new(self.seed);
        let mut trace = Vec::with_capacity(self.steps);

        for _ in 0..self.steps {
            let visible = visible_buttons(app.world_mut());
            let action = if visible.is_empty() {
                Action::Tick
            } else {
                let idx = rng.below(visible.len());
                let (entity, label) = &visible[idx];
                press_button(app.world_mut(), *entity);
                Action::ClickButton {
                    index: idx,
                    label: label.clone(),
                }
            };
            trace.push(action);
            app.update();
            // Release all buttons on the next frame so presses behave like real clicks.
            release_buttons(app.world_mut());
            app.update();

            if let Err((inv, msg)) = self.check_invariants(app.world_mut()) {
                let shrunk = self.shrink(&build_app, &trace, &inv);
                return Err(Counterexample {
                    seed: self.seed,
                    invariant: inv,
                    message: msg,
                    trace: shrunk,
                });
            }
        }

        Ok(())
    }

    fn check_invariants(&self, world: &mut World) -> Result<(), (String, String)> {
        for (name, check) in &self.invariants {
            if let Err(msg) = check(world) {
                return Err((name.clone(), msg));
            }
        }
        Ok(())
    }

    fn replay(&self, build_app: &impl Fn() -> App, trace: &[Action], target_inv: &str) -> bool {
        let mut app = build_app();
        app.update();
        if self
            .check_invariants(app.world_mut())
            .is_err_and(|(inv, _)| inv == target_inv)
        {
            return true;
        }
        for action in trace {
            match action {
                Action::ClickButton { index, .. } => {
                    let visible = visible_buttons(app.world_mut());
                    if let Some((entity, _)) = visible.get(*index) {
                        press_button(app.world_mut(), *entity);
                    }
                }
                Action::Tick => {}
            }
            app.update();
            release_buttons(app.world_mut());
            app.update();
            if self
                .check_invariants(app.world_mut())
                .is_err_and(|(inv, _)| inv == target_inv)
            {
                return true;
            }
        }
        false
    }

    /// Greedy delta-debugging shrinker: drops redundant actions while preserving the failure.
    fn shrink(
        &self,
        build_app: &impl Fn() -> App,
        trace: &[Action],
        target_inv: &str,
    ) -> Vec<Action> {
        let mut current = trace.to_vec();
        let mut i = 0;
        while i < current.len() {
            let mut candidate = current.clone();
            candidate.remove(i);
            if self.replay(build_app, &candidate, target_inv) {
                current = candidate;
            } else {
                i += 1;
            }
        }
        current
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

fn release_buttons(world: &mut World) {
    let mut q = world.query::<&mut Interaction>();
    for mut interaction in q.iter_mut(world) {
        if *interaction == Interaction::Pressed {
            *interaction = Interaction::None;
        }
    }
}
