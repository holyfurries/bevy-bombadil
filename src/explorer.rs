mod calibration;
mod custom;
pub use calibration::{ReplayChecks, ReplayCounts, ShrinkDecision, ShrinkOutcome};
pub use custom::CustomAction;
mod campaign;
mod fuzz;
pub use fuzz::{FuzzOptions, FuzzReport, fuzz_parallel};
mod groups;
pub use groups::{ActionGroups, FuzzActions, SwarmGroups};
mod input;
mod parallel_shrink;
pub use campaign::{CampaignReport, SavedViolation};
use input::Input;
pub use parallel_shrink::{shrink_parallel, shrink_parallel_for_property};

use crate::temporal::{Monitor, PendingResponse, TemporalProperty};
use bevy::prelude::*;
#[cfg(feature = "ui")]
use bevy::{
    camera::RenderTarget,
    picking::pointer::{PointerId, PointerInput},
    ui::Pressed,
    ui_widgets::Button,
    window::PrimaryWindow,
};
use bevy_input::{ButtonState, keyboard::Key};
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
        self.uniform(bound as u64) as usize
    }

    fn uniform(&mut self, bound: u64) -> u64 {
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let value = self.next_u64();
            if value >= threshold {
                return value % bound;
            }
        }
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
    /// One physical/logical key transition. State persists across subsequent updates.
    KeyEdge {
        key_code: KeyCode,
        logical_key: Key,
        state: ButtonState,
    },
    /// Move the cursor to logical primary-window pixels, without changing held buttons.
    MouseMove { position: UVec2 },
    /// One button transition at the current cursor position.
    MouseEdge {
        button: MouseButton,
        state: ButtonState,
    },
    /// App-defined command. The payload is RON encoded by [`CustomAction::action`].
    Custom { name: String, payload: String },
    /// Advance one frame without changing device state.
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
            Self::KeyEdge {
                key_code,
                logical_key,
                state,
            } => write!(f, "KeyEdge({key_code:?}, {logical_key:?}, {state:?})"),
            Self::MouseMove { position } => write!(f, "MouseMove({}, {})", position.x, position.y),
            Self::MouseEdge { button, state } => write!(f, "MouseEdge({button:?}, {state:?})"),
            Self::Custom { name, payload } => {
                write!(f, "Custom({name:?}, {})", payload.escape_debug())
            }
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
    Custom,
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
    handlers: custom::Handlers,
    pub(crate) samplers: Vec<crate::extractor::Sampler>,
    failure_observations: Option<Vec<crate::Observation<'static>>>,
    shrink_observer: Option<Box<dyn Fn(ShrinkDecision)>>,
    replay_checks: u8,
}

impl Explorer {
    pub fn new(seed: u64) -> Self {
        Self {
            seed,
            steps: 25,
            invariants: Vec::new(),
            handlers: custom::Handlers::new(),
            samplers: Vec::new(),
            failure_observations: None,
            shrink_observer: None,
            replay_checks: 0,
        }
    }

    pub fn with_steps(mut self, steps: usize) -> Self {
        self.steps = steps;
        self
    }

    /// In campaigns and timed fuzz sessions, publish an original discovery timeline
    /// next to each failing seed's RON file. An empty list still records inputs and phases.
    pub fn with_failure_reports(
        mut self,
        observations: impl IntoIterator<Item = crate::Observation<'static>>,
    ) -> Self {
        self.failure_observations = Some(observations.into_iter().collect());
        self
    }

    /// Observe standalone shrink confirmation decisions, including rejected candidates.
    pub fn with_shrink_observer(mut self, observe: impl Fn(ShrinkDecision) + 'static) -> Self {
        self.shrink_observer = Some(Box::new(observe));
        self
    }

    /// Require all `attempts` fresh replays to match before shortening a failure
    /// and again before returning a shortened trace. Zero disables discovery-time checks
    /// and selects adaptive calibration for standalone shrinking.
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
    pub fn checking<'a>(&'a self, properties: &'a [TemporalProperty]) -> CheckedExplorer<'a> {
        CheckedExplorer {
            seed: self.seed,
            steps: self.steps,
            invariants: &self.invariants,
            handlers: &self.handlers,
            samplers: &self.samplers,
            target_property: None,
            failure_observations: self.failure_observations.as_deref(),
            artifact_directory: None,
            replay_checks: self.replay_checks,
            shrink_observer: self.shrink_observer.as_deref(),
            properties,
        }
    }

    #[cfg(feature = "ui")]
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

    /// Explore app-defined weighted groups. See [`CheckedExplorer::run_weighted`].
    pub fn run_weighted(
        &self,
        build_app: impl Fn() -> App,
        generate: impl FnMut(&mut World, &mut ActionGroups) -> Result<(), String>,
    ) -> Result<Option<Counterexample>, String> {
        self.checking(&[])
            .run_weighted(build_app, generate)
            .map(Verdict::violation)
    }

    /// Explore a seed-selected subset of named action families.
    pub fn run_swarm(
        &self,
        build_app: impl Fn() -> App,
        generate: impl FnMut(&mut World, &mut SwarmGroups) -> Result<(), String>,
    ) -> Result<Option<Counterexample>, String> {
        self.checking(&[])
            .run_swarm(build_app, generate)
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
    handlers: &'a custom::Handlers,
    samplers: &'a [crate::extractor::Sampler],
    target_property: Option<&'a str>,
    failure_observations: Option<&'a [crate::Observation<'a>]>,
    artifact_directory: Option<&'a std::path::Path>,
    shrink_observer: Option<&'a dyn Fn(ShrinkDecision)>,
    replay_checks: u8,
    properties: &'a [TemporalProperty],
}

struct Trial<'a> {
    recorder: Option<crate::inspect::Recorder<'a>>,
    app: App,
    monitors: Vec<(&'a str, Box<dyn Monitor + 'a>)>,
}

impl CheckedExplorer<'_> {
    /// Evaluate only this registered property, including during shrinking and replay.
    /// Reject unknown or ambiguous names rather than silently running no checks.
    pub fn for_property(&self, name: &str) -> Result<Self, String> {
        let mut names = self
            .invariants
            .iter()
            .map(|(n, _)| n.as_str())
            .chain(self.properties.iter().map(|p| p.name.as_str()))
            .filter(|n| *n == name);
        let target = names
            .next()
            .ok_or_else(|| format!("unknown property {name:?}"))?;
        if names.next().is_some() {
            return Err(format!("ambiguous property {name:?}"));
        }
        Ok(CheckedExplorer {
            target_property: Some(target),
            ..*self
        })
    }

    fn selected(&self, name: &str) -> bool {
        self.target_property.is_none_or(|target| target == name)
    }

    fn artifact_run<'a>(
        &'a self,
        seed: u64,
        directory: &'a std::path::Path,
    ) -> CheckedExplorer<'a> {
        CheckedExplorer {
            seed,
            artifact_directory: Some(directory),
            ..*self
        }
    }

    fn trial<'a>(&'a self, app: App, recorder: Option<crate::inspect::Recorder<'a>>) -> Trial<'a> {
        Trial {
            recorder,
            app,
            monitors: self
                .properties
                .iter()
                .filter(|property| self.selected(&property.name))
                .map(|property| (property.name.as_str(), property.monitor()))
                .collect(),
        }
    }

    fn finish(&self, trial: &Trial) -> Verdict {
        let mut pending = Vec::new();
        for (name, monitor) in &trial.monitors {
            monitor.pending(name, &mut pending);
        }
        if pending.is_empty() {
            Verdict::Passed
        } else {
            Verdict::Pending(pending)
        }
    }

    /// Explore ECS interactions, checking the initial update and every following update.
    #[cfg(feature = "ui")]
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
        generate: impl FnMut(&mut World, &mut Vec<Action>) -> Result<(), String>,
    ) -> Result<Verdict, String> {
        self.run_selecting(build_app, generated_actions(generate))
    }

    /// Like `run_with`, but publish a binary discovery trace from the original discovery
    /// before shrinking. The parent directory must exist. No report is published
    /// for a passing or pending run, and an existing file is never overwritten.
    pub fn run_with_report(
        &self,
        build_app: impl Fn() -> App,
        generate: impl FnMut(&mut World, &mut Vec<Action>) -> Result<(), String>,
        observations: &[crate::Observation<'_>],
        path: impl AsRef<std::path::Path>,
    ) -> Result<Verdict, String> {
        self.run_selecting_until(
            build_app,
            (0..self.steps).map(|_| ()),
            generated_actions(generate),
            || {},
            Some((path.as_ref(), observations)),
        )
    }

    /// Select a nonempty group by weight, then an action uniformly within it.
    /// Offer `Action::Tick` explicitly to weight waits. With no eligible group,
    /// the step is a wait. Replay and shrinking never call the generator.
    pub fn run_weighted(
        &self,
        build_app: impl Fn() -> App,
        mut generate: impl FnMut(&mut World, &mut ActionGroups) -> Result<(), String>,
    ) -> Result<Verdict, String> {
        let mut groups = ActionGroups::default();
        self.run_selecting(build_app, |world, rng| {
            groups.clear();
            generate(world, &mut groups)?;
            groups.choose(rng)
        })
    }

    /// Draw a single swarm profile for this seed and apply it to each step's live offers.
    pub fn run_swarm(
        &self,
        build_app: impl Fn() -> App,
        mut generate: impl FnMut(&mut World, &mut SwarmGroups) -> Result<(), String>,
    ) -> Result<Verdict, String> {
        let mut groups = SwarmGroups::new(self.seed);
        self.run_selecting(build_app, |world, rng| {
            groups.clear();
            generate(world, &mut groups)?;
            groups.choose(rng)
        })
    }

    fn run_selecting(
        &self,
        build_app: impl Fn() -> App,
        select: impl FnMut(&mut World, &mut Rng) -> Result<Action, String>,
    ) -> Result<Verdict, String> {
        self.run_selecting_until(build_app, (0..self.steps).map(|_| ()), select, || {}, None)
    }

    fn run_selecting_until(
        &self,
        build_app: impl Fn() -> App,
        steps: impl Iterator<Item = ()>,
        mut select: impl FnMut(&mut World, &mut Rng) -> Result<Action, String>,
        on_violation: impl FnOnce(),
        capture: Option<(&std::path::Path, &[crate::Observation<'_>])>,
    ) -> Result<Verdict, String> {
        let automatic =
            self.artifact_directory
                .zip(self.failure_observations)
                .map(|(dir, observations)| {
                    (
                        dir.join(format!("seed-{}.trace.bin", self.seed)),
                        observations,
                    )
                });
        let capture = capture.or_else(|| {
            automatic
                .as_ref()
                .map(|(path, observations)| (path.as_path(), *observations))
        });
        let mut states = Vec::new();
        let mut report = capture
            .map(|(path, _)| {
                crate::evidence::DiscoveryReport::new(path)
                    .map_err(|e| format!("create report {}: {e}", path.display()))
            })
            .transpose()?;
        let recorder = capture.map(|(_, observations)| {
            crate::inspect::Recorder::discovery(observations, self.seed, &mut states)
        });
        let mut trial = self.trial(build_app(), recorder);
        let mut trace = Vec::new();
        let mut rng = Rng::new(self.seed);
        let mut steps = steps;
        let mut failure = self.update(&mut trial, Phase::Startup, &trace).err();
        loop {
            if let (Some(report), Some(recorder)) = (&mut report, &mut trial.recorder) {
                recorder
                    .flush(report, failure.as_ref())
                    .map_err(|e| format!("write discovery report: {e}"))?;
            }
            if let Some(failure) = failure {
                on_violation();
                if let Some(report) = report {
                    // Do not pair a new timeline with an older standalone reproducer.
                    if let Some(dir) = self.artifact_directory {
                        let trace = dir.join(format!("seed-{}.ron", self.seed));
                        if trace
                            .try_exists()
                            .map_err(|e| format!("check {}: {e}", trace.display()))?
                        {
                            return Err(format!("trace already exists: {}", trace.display()));
                        }
                    }
                    report
                        .publish()
                        .map_err(|e| format!("publish discovery report: {e}"))?;
                }
                return Ok(Verdict::Violated(
                    self.finalize_failure(&build_app, failure),
                ));
            }
            if steps.next().is_none() {
                return Ok(self.finish(&trial));
            }
            trace.push(select(trial.app.world_mut(), &mut rng)?);
            failure = self.execute(&mut trial, &trace)?;
        }
    }

    fn pointer_click(
        &self,
        trial: &mut Trial,
        position: UVec2,
        trace: &[Action],
    ) -> Result<Option<Counterexample>, String> {
        #[cfg(feature = "ui")]
        {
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
            if !trial
                .app
                .world_mut()
                .query::<&PointerId>()
                .iter(trial.app.world())
                .any(|id| *id == PointerId::Mouse)
            {
                return Err("missing Bevy mouse pointer".into());
            }
        }
        self.inputs(
            trial,
            trace,
            [
                Input::Move(position),
                Input::Button(MouseButton::Left, ButtonState::Pressed),
                Input::Button(MouseButton::Left, ButtonState::Released),
            ],
        )
    }

    fn update(
        &self,
        trial: &mut Trial,
        phase: Phase,
        trace: &[Action],
    ) -> Result<(), Counterexample> {
        trial.app.update();
        for sample in self.samplers {
            sample(trial.app.world_mut());
        }
        if let Some(recorder) = &mut trial.recorder {
            recorder.sample(trial.app.world_mut(), phase, trace);
        }
        for (name, check) in self.invariants {
            if !self.selected(name) {
                continue;
            }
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
        for (name, monitor) in &mut trial.monitors {
            if let Err(message) = monitor.observe(trial.app.world()) {
                return Err(Counterexample {
                    seed: self.seed,
                    phase,
                    invariant: (*name).to_owned(),
                    replay_checks: None,
                    message,
                    trace: trace.to_vec(),
                });
            }
        }
        Ok(())
    }

    #[cfg(feature = "ui")]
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
        Ok(self
            .replay_until(build_app, trace, recorder, &|| false)?
            .expect("unlimited replay cannot time out"))
    }

    fn replay_until(
        &self,
        build_app: impl Fn() -> App,
        trace: &[Action],
        recorder: Option<crate::inspect::Recorder<'_>>,
        expired: &impl Fn() -> bool,
    ) -> Result<Option<Verdict>, String> {
        if expired() {
            return Ok(None);
        }
        let mut trial = self.trial(build_app(), recorder);
        let mut failure = self.update(&mut trial, Phase::Startup, &[]).err();
        for i in 0..trace.len() {
            if expired() {
                return Ok(None);
            }
            if failure.is_some() {
                break;
            }
            failure = self.execute(&mut trial, &trace[..=i])?;
        }
        Ok((!expired()).then(|| failure.map_or_else(|| self.finish(&trial), Verdict::Violated)))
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
            } => self.inputs(
                trial,
                trace,
                [
                    Input::Key(*key_code, logical_key, ButtonState::Pressed),
                    Input::Key(*key_code, logical_key, ButtonState::Released),
                ],
            ),
            Action::KeyEdge {
                key_code,
                logical_key,
                state,
            } => self.inputs(trial, trace, [Input::Key(*key_code, logical_key, *state)]),
            Action::MouseMove { position } => self.inputs(trial, trace, [Input::Move(*position)]),
            Action::MouseEdge { button, state } => {
                self.inputs(trial, trace, [Input::Button(*button, *state)])
            }
            Action::Custom { name, payload } => {
                let step = trace.len();
                let handle = self
                    .handlers
                    .get(name.as_str())
                    .ok_or_else(|| format!("step {step}: unknown custom action {name:?}"))?;
                handle(trial.app.world_mut(), payload)
                    .map_err(|e| format!("step {step}: custom action {name:?}: {e}"))?;
                Ok(self.update(trial, Phase::Custom, trace).err())
            }
            Action::Tick => Ok(self.update(trial, Phase::Tick, trace).err()),
            Action::ClickButton { label, .. } => {
                #[cfg(feature = "ui")]
                {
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
                #[cfg(not(feature = "ui"))]
                Err(format!(
                    "step {}: ClickButton({label:?}) requires the `ui` feature",
                    trace.len()
                ))
            }
        }
    }

    fn inputs<const N: usize>(
        &self,
        trial: &mut Trial,
        trace: &[Action],
        inputs: [Input<'_>; N],
    ) -> Result<Option<Counterexample>, String> {
        for input in inputs {
            let phase = input
                .send(trial.app.world_mut())
                .map_err(|error| format!("step {}: {error}", trace.len()))?;
            if let Err(failure) = self.update(trial, phase, trace) {
                return Ok(Some(failure));
            }
        }
        Ok(None)
    }

    fn shrink_trace(
        &self,
        build_app: &impl Fn() -> App,
        mut failure: Counterexample,
    ) -> Counterexample {
        // A full focus cycle can be redundant even when removing one Tab isn't.
        'shorten: loop {
            for deletion in deletion_ranges(failure.trace.len()) {
                let mut candidate = failure.trace.clone();
                candidate.drain(deletion);
                if let Ok(Verdict::Violated(observed)) = self.replay(build_app, &candidate)
                    && observed.same_violation(&failure)
                {
                    failure = observed;
                    continue 'shorten;
                }
            }
            return failure;
        }
    }
}

fn deletion_ranges(len: usize) -> impl Iterator<Item = std::ops::Range<usize>> {
    std::iter::successors(Some(len.next_power_of_two()), |width| {
        (*width > 1).then(|| width / 2)
    })
    .flat_map(move |width| {
        (0..len)
            .step_by(width)
            .map(move |start| start..(start + width).min(len))
    })
}

fn generated_actions(
    mut generate: impl FnMut(&mut World, &mut Vec<Action>) -> Result<(), String>,
) -> impl FnMut(&mut World, &mut Rng) -> Result<Action, String> {
    let mut candidates = Vec::new();
    move |world, rng| {
        candidates.clear();
        generate(world, &mut candidates)?;
        candidates.push(Action::Tick);
        Ok(candidates.swap_remove(rng.below(candidates.len())))
    }
}

/// Offer integer logical-pixel centers of laid-out buttons on the primary window.
/// Overlays may intercept these probes: only Bevy picking determines the recipient.
/// Stable coordinate order keeps selection independent of ECS query order.
#[cfg(feature = "ui")]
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

#[cfg(feature = "ui")]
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

#[cfg(feature = "ui")]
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

#[cfg(feature = "ui")]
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
