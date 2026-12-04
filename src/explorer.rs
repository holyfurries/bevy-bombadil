mod calibration;
pub use calibration::{ReplayChecks, ReplayCounts};
mod campaign;
pub use campaign::{CampaignReport, SavedViolation};

use crate::temporal::{Monitor, PendingResponse, ResponseWithin};
use bevy::{
    camera::RenderTarget,
    picking::pointer::{Location, PointerAction, PointerId, PointerInput, PointerLocation},
    prelude::*,
    window::PrimaryWindow,
};
use bevy::{ui::Pressed, ui_widgets::Button};
use bevy_input::{
    ButtonState,
    keyboard::{Key, KeyboardInput},
};
use serde::{Deserialize, Serialize};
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Action {
    /// Click the button identified by `label`. The discovery index is diagnostic only.
    ClickButton { index: usize, label: String },
    /// Move, press, then release the primary mouse button at logical primary-window pixels.
    PointerClick { position: UVec2 },
    /// Primary-window key press and release, each followed by one update.
    KeyPress { key_code: KeyCode, logical_key: Key },
    /// Advance one frame without clicking.
    Tick,
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClickButton { index, label } => write!(f, "Click(#{index} {label:?})"),
            Self::PointerClick { position } => {
                write!(f, "PointerClick({}, {})", position.x, position.y)
            }
            Self::KeyPress {
                key_code,
                logical_key,
            } => write!(f, "KeyPress({key_code:?}, {logical_key:?})"),
            Self::Tick => write!(f, "Tick"),
        }
    }
}

/// Update after which a failure was observed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Phase {
    Startup,
    Move,
    Press,
    Release,
    Tick,
}

/// Observed failure, shortened when replay confirms the same diagnostic.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counterexample {
    pub seed: u64,
    pub phase: Phase,
    pub invariant: String,
    pub message: String,
    pub trace: Vec<Action>,
    /// Fresh-app replay evidence, if requested during exploration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_checks: Option<ReplayChecks>,
}

impl fmt::Display for Counterexample {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Invariant {:?} failed (seed {}): {}",
            self.invariant, self.seed, self.message
        )?;
        if let Some(checks) = &self.replay_checks {
            writeln!(f, "{checks}")?;
        }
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
    replay_checks: u8,
}

impl Explorer {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            steps: 25,
            invariants: Vec::new(),
            replay_checks: 0,
        }
    }

    pub fn with_steps(mut self, steps: usize) -> Self {
        self.steps = steps;
        self
    }

    /// Require all `attempts` fresh replays to match before shortening a failure
    /// and again before returning a shortened trace. Zero disables these checks.
    pub fn with_replay_checks(mut self, attempts: u8) -> Self {
        self.replay_checks = attempts;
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

    /// Add bounded response properties without changing the snapshot-only API.
    pub fn checking<'a>(&'a self, properties: &'a [ResponseWithin]) -> CheckedExplorer<'a> {
        CheckedExplorer {
            seed: self.seed,
            steps: self.steps,
            invariants: &self.invariants,
            replay_checks: self.replay_checks,
            properties,
        }
    }

    pub fn run(&self, build_app: impl Fn() -> App) -> Result<(), Counterexample> {
        match self.checking(&[]).run(build_app) {
            Verdict::Violated(failure) => Err(failure),
            _ => Ok(()),
        }
    }

    pub fn run_pointer(
        &self,
        build_app: impl Fn() -> App,
        positions: &[UVec2],
    ) -> Result<Option<Counterexample>, String> {
        self.checking(&[])
            .run_pointer(build_app, positions)
            .map(Verdict::violation)
    }

    pub fn run_pointer_with(
        &self,
        build_app: impl Fn() -> App,
        generate: impl FnMut(&mut World, &mut Vec<UVec2>) -> Result<(), String>,
    ) -> Result<Option<Counterexample>, String> {
        self.checking(&[])
            .run_pointer_with(build_app, generate)
            .map(Verdict::violation)
    }

    /// Generate executable actions from the current world. Waiting is always eligible.
    pub fn run_with(
        &self,
        build_app: impl Fn() -> App,
        generate: impl FnMut(&mut World, &mut Vec<Action>) -> Result<(), String>,
    ) -> Result<Option<Counterexample>, String> {
        self.checking(&[])
            .run_with(build_app, generate)
            .map(Verdict::violation)
    }

    pub fn replay(
        &self,
        build_app: impl Fn() -> App,
        trace: &[Action],
    ) -> Result<Option<Counterexample>, String> {
        self.checking(&[])
            .replay(build_app, trace)
            .map(Verdict::violation)
    }
}

/// Result for the observed prefix. Passed does not predict future behavior.
#[derive(Debug)]
pub enum Verdict {
    Passed,
    Pending(Vec<PendingResponse>),
    Violated(Counterexample),
}

impl Verdict {
    fn violation(self) -> Option<Counterexample> {
        if let Self::Violated(failure) = self {
            Some(failure)
        } else {
            None
        }
    }
}

pub struct CheckedExplorer<'a> {
    seed: u64,
    steps: usize,
    invariants: &'a [(String, InvariantFn)],
    replay_checks: u8,
    properties: &'a [ResponseWithin],
}

struct Trial<'a> {
    recorder: Option<crate::inspect::Recorder<'a>>,
    app: App,
    monitors: Vec<Monitor>,
}

impl CheckedExplorer<'_> {
    fn trial<'a>(&self, app: App, recorder: Option<crate::inspect::Recorder<'a>>) -> Trial<'a> {
        Trial {
            recorder,
            app,
            monitors: vec![Monitor::default(); self.properties.len()],
        }
    }

    fn finish(&self, trial: &Trial) -> Verdict {
        let pending: Vec<_> = self
            .properties
            .iter()
            .zip(&trial.monitors)
            .filter_map(|(property, monitor)| {
                Some(PendingResponse {
                    property: property.name.clone(),
                    updates_remaining: monitor.remaining?,
                })
            })
            .collect();
        if pending.is_empty() {
            Verdict::Passed
        } else {
            Verdict::Pending(pending)
        }
    }

    /// Explore ECS interactions, checking the initial update and every following update.
    pub fn run(&self, build_app: impl Fn() -> App) -> Verdict {
        let mut trial = self.trial(build_app(), None);
        let mut trace = Vec::new();
        if let Err(failure) = self.update(&mut trial, Phase::Startup, &trace) {
            return Verdict::Violated(self.finalize_failure(&build_app, failure));
        }
        let mut rng = Rng::new(self.seed);
        for _ in 0..self.steps {
            let buttons = visible_buttons(trial.app.world_mut());
            let index = rng.below(buttons.len() + 1);
            let target = buttons.get(index);
            trace.push(match target {
                Some((_, label)) => Action::ClickButton {
                    index,
                    label: label.clone(),
                },
                None => Action::Tick,
            });
            if let Err(failure) = self.step(&mut trial, target.map(|b| b.0), &trace) {
                return Verdict::Violated(self.finalize_failure(&build_app, failure));
            }
        }
        self.finish(&trial)
    }

    /// Explore fixed logical-pixel probes and waits using Bevy's picking pipeline.
    /// Requires the normal mouse pointer, UI picking plugin and one primary window.
    /// A configuration error is distinct from a property violation.
    pub fn run_pointer(
        &self,
        build_app: impl Fn() -> App,
        positions: &[UVec2],
    ) -> Result<Verdict, String> {
        if positions.is_empty() {
            return Err("pointer exploration needs at least one probe".into());
        }
        self.run_pointer_with(build_app, |_, candidates| {
            candidates.extend_from_slice(positions);
            Ok(())
        })
    }

    /// Generate logical primary-window click positions from the current layout before each
    /// step. An empty list means wait. Generators should inspect, not mutate, the app:
    /// replay and shrinking consume the recorded inputs without calling the generator.
    /// Pass [`button_centers`] for automatic discovery, or append game-specific probes.
    pub fn run_pointer_with(
        &self,
        build_app: impl Fn() -> App,
        mut generate: impl FnMut(&mut World, &mut Vec<UVec2>) -> Result<(), String>,
    ) -> Result<Verdict, String> {
        let mut positions = Vec::new();
        self.run_with(build_app, |world, actions| {
            positions.clear();
            generate(world, &mut positions)?;
            actions.extend(
                positions
                    .iter()
                    .map(|&position| Action::PointerClick { position }),
            );
            Ok(())
        })
    }

    /// Choose a generated action or wait. Replay executes the selected concrete input,
    /// never the generator. Generators should inspect, not change, the world.
    pub fn run_with(
        &self,
        build_app: impl Fn() -> App,
        mut generate: impl FnMut(&mut World, &mut Vec<Action>) -> Result<(), String>,
    ) -> Result<Verdict, String> {
        let mut trial = self.trial(build_app(), None);
        let mut trace = Vec::new();
        let mut candidates = Vec::new();
        if let Err(failure) = self.update(&mut trial, Phase::Startup, &trace) {
            return Ok(Verdict::Violated(
                self.finalize_failure(&build_app, failure),
            ));
        }
        let mut rng = Rng::new(self.seed);
        for _ in 0..self.steps {
            candidates.clear();
            generate(trial.app.world_mut(), &mut candidates)?;
            candidates.push(Action::Tick);
            let index = rng.below(candidates.len());
            trace.push(candidates.swap_remove(index));
            if let Some(failure) = self.execute(&mut trial, &trace)? {
                return Ok(Verdict::Violated(
                    self.finalize_failure(&build_app, failure),
                ));
            }
        }
        Ok(self.finish(&trial))
    }

    fn pointer_click(
        &self,
        trial: &mut Trial,
        position: UVec2,
        trace: &[Action],
    ) -> Result<Option<Counterexample>, String> {
        if !trial
            .app
            .is_plugin_added::<bevy::ui::picking_backend::UiPickingPlugin>()
            || !trial
                .app
                .world()
                .contains_resource::<Messages<PointerInput>>()
        {
            return Err("pointer driver requires Bevy UI picking".into());
        }
        let world = trial.app.world_mut();
        let window = world
            .query_filtered::<Entity, (With<Window>, With<PrimaryWindow>)>()
            .single(world)
            .map_err(|_| "expected one primary window")?;
        let target = RenderTarget::default()
            .normalize(Some(window))
            .ok_or("cannot resolve primary window")?;
        let location = Location {
            target,
            position: position.as_vec2(),
        };
        let previous = world
            .query::<(&PointerId, &PointerLocation)>()
            .iter(world)
            .find(|(id, _)| **id == PointerId::Mouse)
            .ok_or("missing Bevy mouse pointer")?
            .1
            .location();
        let delta = previous
            .filter(|p| p.target == location.target)
            .map_or(Vec2::ZERO, |p| location.position - p.position);
        for (phase, action) in [
            (Phase::Move, PointerAction::Move { delta }),
            (Phase::Press, PointerAction::Press(PointerButton::Primary)),
            (
                Phase::Release,
                PointerAction::Release(PointerButton::Primary),
            ),
        ] {
            trial.app.world_mut().write_message(PointerInput::new(
                PointerId::Mouse,
                location.clone(),
                action,
            ));
            if let Err(failure) = self.update(trial, phase, trace) {
                return Ok(Some(failure));
            }
        }
        Ok(None)
    }

    fn update(
        &self,
        trial: &mut Trial,
        phase: Phase,
        trace: &[Action],
    ) -> Result<(), Counterexample> {
        trial.app.update();
        if let Some(recorder) = &mut trial.recorder {
            recorder.sample(trial.app.world(), phase, trace);
        }
        for (name, check) in self.invariants {
            if let Err(message) = check(trial.app.world_mut()) {
                return Err(Counterexample {
                    seed: self.seed,
                    phase,
                    invariant: name.clone(),
                    replay_checks: None,
                    message,
                    trace: trace.to_vec(),
                });
            }
        }
        for (property, monitor) in self.properties.iter().zip(&mut trial.monitors) {
            if let Err(message) = monitor.observe(property, trial.app.world()) {
                return Err(Counterexample {
                    seed: self.seed,
                    phase,
                    invariant: property.name.clone(),
                    replay_checks: None,
                    message,
                    trace: trace.to_vec(),
                });
            }
        }
        Ok(())
    }

    fn step(
        &self,
        trial: &mut Trial,
        target: Option<Entity>,
        trace: &[Action],
    ) -> Result<(), Counterexample> {
        let Some(entity) = target else {
            return self.update(trial, Phase::Tick, trace);
        };
        trial.app.world_mut().entity_mut(entity).insert(Pressed);
        self.update(trial, Phase::Press, trace)?;
        if let Ok(mut target) = trial.app.world_mut().get_entity_mut(entity) {
            target.remove::<Pressed>();
        }
        self.update(trial, Phase::Release, trace)
    }

    /// Report the first violation or the verdict at the end of the trace. Missing and ambiguous
    /// labels are divergence errors. Give repeated buttons distinct Bevy Names.
    pub fn replay(&self, build_app: impl Fn() -> App, trace: &[Action]) -> Result<Verdict, String> {
        self.replay_recording(build_app, trace, None)
    }

    pub(crate) fn replay_recording(
        &self,
        build_app: impl Fn() -> App,
        trace: &[Action],
        recorder: Option<crate::inspect::Recorder<'_>>,
    ) -> Result<Verdict, String> {
        let mut trial = self.trial(build_app(), recorder);
        if let Err(failure) = self.update(&mut trial, Phase::Startup, &[]) {
            return Ok(Verdict::Violated(failure));
        }
        for i in 0..trace.len() {
            if let Some(failure) = self.execute(&mut trial, &trace[..=i])? {
                return Ok(Verdict::Violated(failure));
            }
        }
        Ok(self.finish(&trial))
    }

    fn execute(
        &self,
        trial: &mut Trial,
        trace: &[Action],
    ) -> Result<Option<Counterexample>, String> {
        match trace.last().expect("execute requires a current action") {
            Action::PointerClick { position } => self.pointer_click(trial, *position, trace),
            Action::KeyPress {
                key_code,
                logical_key,
            } => self.key_press(trial, *key_code, logical_key, trace),
            Action::Tick => Ok(self.update(trial, Phase::Tick, trace).err()),
            Action::ClickButton { label, .. } => {
                let buttons = visible_buttons(trial.app.world_mut());
                let mut matches = buttons.iter().filter(|b| &b.1 == label);
                let first = matches
                    .next()
                    .ok_or_else(|| format!("step {}: missing button {label:?}", trace.len()))?;
                if matches.next().is_some() {
                    return Err(format!("step {}: ambiguous button {label:?}", trace.len()));
                }
                Ok(self.step(trial, Some(first.0), trace).err())
            }
        }
    }

    fn key_press(
        &self,
        trial: &mut Trial,
        key_code: KeyCode,
        logical_key: &Key,
        trace: &[Action],
    ) -> Result<Option<Counterexample>, String> {
        let world = trial.app.world_mut();
        if !world.contains_resource::<Messages<KeyboardInput>>() {
            return Err("keyboard driver requires KeyboardInput messages".into());
        }
        let window = world
            .query_filtered::<Entity, (With<Window>, With<PrimaryWindow>)>()
            .single(world)
            .map_err(|_| "expected one primary window")?;
        for (phase, state) in [
            (Phase::Press, ButtonState::Pressed),
            (Phase::Release, ButtonState::Released),
        ] {
            trial.app.world_mut().write_message(KeyboardInput {
                key_code,
                logical_key: logical_key.clone(),
                state,
                repeat: false,
                text: None,
                window,
            });
            if let Err(failure) = self.update(trial, phase, trace) {
                return Ok(Some(failure));
            }
        }
        Ok(None)
    }

    fn shrink(&self, build_app: &impl Fn() -> App, mut failure: Counterexample) -> Counterexample {
        // A full focus cycle can be redundant even when removing one Tab isn't.
        'shorten: loop {
            let mut width = failure.trace.len().next_power_of_two();
            while width > 0 {
                for start in (0..failure.trace.len()).step_by(width) {
                    let end = (start + width).min(failure.trace.len());
                    let mut candidate = failure.trace.clone();
                    candidate.drain(start..end);
                    if let Ok(Verdict::Violated(observed)) = self.replay(build_app, &candidate)
                        && observed.same_violation(&failure)
                    {
                        failure = observed;
                        continue 'shorten;
                    }
                }
                width /= 2;
            }
            return failure;
        }
    }
}

/// Offer integer logical-pixel centers of laid-out buttons on the primary window.
/// Overlays may intercept these probes: only Bevy picking determines the recipient.
/// Stable coordinate order keeps selection independent of ECS query order.
pub fn button_centers(world: &mut World, positions: &mut Vec<UVec2>) -> Result<(), String> {
    let window = world
        .query_filtered::<Entity, (With<Window>, With<PrimaryWindow>)>()
        .single(world)
        .map_err(|_| "expected one primary window")?;
    let primary = RenderTarget::default().normalize(Some(window));
    let mut buttons = world.query_filtered::<(
        &ComputedNode,
        &UiGlobalTransform,
        &InheritedVisibility,
        &ComputedUiTargetCamera,
        Option<&bevy::ui::CalculatedClip>,
    ), With<Button>>();
    let start = positions.len();
    for (node, transform, visibility, target, clip) in buttons.iter(world) {
        if !visibility.get() || node.is_empty() {
            continue;
        }
        let Some(camera_entity) = target.get() else {
            continue;
        };
        let Some(camera) = world.get::<Camera>(camera_entity) else {
            continue;
        };
        if !camera.is_active
            || world
                .get::<RenderTarget>(camera_entity)
                .and_then(|t| t.normalize(Some(window)))
                != primary
        {
            continue;
        }
        let (Some(viewport), Some(scale)) = (
            camera.physical_viewport_rect(),
            camera.target_scaling_factor(),
        ) else {
            continue;
        };
        let center = transform.affine().translation;
        if !center.is_finite()
            || !center.cmpge(Vec2::ZERO).all()
            || !center.cmplt(viewport.size().as_vec2()).all()
            || clip.is_some_and(|c| !c.contains_point(center))
        {
            continue;
        }
        let logical = ((viewport.min.as_vec2() + center) / scale).round();
        positions.push(logical.as_uvec2());
    }
    positions[start..].sort_unstable_by_key(|p| (p.x, p.y));
    Ok(())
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
