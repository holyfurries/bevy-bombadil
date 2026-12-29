use super::{CheckedExplorer, Counterexample};
use crate::Reproduction;
use bevy::prelude::App;
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::{fmt, path::Path};

/// Counts fresh replays only, not the discovery run or shrink search attempts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCounts {
    pub matched: u8,
    pub different_violation: u8,
    pub no_violation: u8,
    pub execution_error: u8,
}

impl ReplayCounts {
    fn record(&mut self, result: &Result<Reproduction, String>) {
        match result {
            Ok(Reproduction::Reproduced) => self.matched += 1,
            Ok(Reproduction::DifferentViolation(_)) => self.different_violation += 1,
            Ok(Reproduction::NoViolation { .. }) => self.no_violation += 1,
            Err(_) => self.execution_error += 1,
        }
    }
}

/// Evidence for a candidate that matched during search and completed confirmation.
/// Search hits do not count towards the required fresh confirmation hits.
#[derive(Clone, Copy, Debug)]
pub struct ShrinkDecision {
    pub steps: usize,
    pub baseline: ReplayCounts,
    pub search_runs: u8,
    pub confirmation: ReplayCounts,
    pub required_hits: u8,
}

#[derive(Clone, Copy)]
pub(super) struct ShrinkPolicy {
    tries: u8,
    confirmations: u8,
    hits: u8,
}

impl ShrinkPolicy {
    fn calibrated(strict: u8, matched: u8, runs: u8) -> Self {
        if strict > 0 {
            return Self {
                tries: 1,
                confirmations: strict,
                hits: strict,
            };
        }
        let rate = f64::from(matched) / f64::from(runs);
        // Upstream's 10% miss target, five-try cap, and 25%-of-baseline confirmation floor.
        let tries = if matched == runs {
            1
        } else {
            (0.1_f64.ln() / (-rate).ln_1p()).ceil().clamp(1., 5.) as u8
        };
        Self {
            tries,
            confirmations: 5,
            hits: (0.25 * rate * 5.).ceil() as u8,
        }
    }
}

impl fmt::Display for ReplayCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total: u16 = [
            self.matched,
            self.different_violation,
            self.no_violation,
            self.execution_error,
        ]
        .into_iter()
        .map(u16::from)
        .sum();
        write!(f, "same violation on {} of {total} replays", self.matched)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayChecks {
    pub original: ReplayCounts,
    /// Present only when shrinking found a shorter candidate and it was checked.
    pub shortened: Option<ReplayCounts>,
}

impl fmt::Display for ReplayChecks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Original: {}", self.original)?;
        if let Some(shortened) = self.shortened {
            write!(f, "\nShortened candidate: {shortened}")?;
        }
        Ok(())
    }
}

/// Standalone shrink result. After calibration, the output holds the best confirmed trace.
#[derive(Debug)]
pub enum ShrinkOutcome {
    Shortened {
        original_steps: usize,
        failure: Counterexample,
    },
    /// The search finished without a confirmed reduction. The output holds the baseline.
    Unchanged(Counterexample),
    /// The deadline ended the search. The output already contains this trace.
    TimeLimit {
        original_steps: usize,
        failure: Counterexample,
    },
    DifferentViolation(Counterexample),
    NoViolation {
        pending: Vec<crate::PendingResponse>,
    },
}

impl CheckedExplorer<'_> {
    /// Replay a V1 artifact against this app and its properties, then try deleting
    /// actions. Publish the baseline to a new output path and replace it only with
    /// confirmed improvements. The output parent must already exist.
    pub fn shrink(
        &self,
        build_app: impl Fn() -> App,
        input: impl AsRef<Path>,
        output: impl AsRef<Path>,
    ) -> Result<ShrinkOutcome, String> {
        self.shrink_until(build_app, input.as_ref(), output.as_ref(), || false)
    }

    /// As `shrink`, with a cooperative budget covering calibration, search and confirmation.
    /// App code is never preempted. A timeout before calibration completes creates no output.
    pub fn shrink_with_time_limit(
        &self,
        build_app: impl Fn() -> App,
        input: impl AsRef<Path>,
        output: impl AsRef<Path>,
        time_limit: std::time::Duration,
    ) -> Result<ShrinkOutcome, String> {
        let start = std::time::Instant::now();
        self.shrink_until(build_app, input.as_ref(), output.as_ref(), || {
            start.elapsed() >= time_limit
        })
    }

    fn shrink_until(
        &self,
        build_app: impl Fn() -> App,
        input: &Path,
        output: &Path,
        expired: impl Fn() -> bool,
    ) -> Result<ShrinkOutcome, String> {
        let search = |best: &mut Counterexample, policy| {
            for deletion in super::deletion_ranges(best.trace.len()) {
                if expired() {
                    break;
                }
                if let Some(actual) =
                    self.confirm_deletion(&build_app, best, deletion, policy, &expired)
                {
                    return promote(best, actual, output);
                }
            }
            Ok(false)
        };
        self.shrink_using(&build_app, input, output, &expired, search)
    }

    pub(super) fn confirm_deletion(
        &self,
        build: &impl Fn() -> App,
        best: &Counterexample,
        deletion: Range<usize>,
        policy: ShrinkPolicy,
        expired: &impl Fn() -> bool,
    ) -> Option<Counterexample> {
        let run = Self {
            seed: best.seed,
            ..*self
        };
        let mut candidate = best.trace.clone();
        candidate.drain(deletion);
        let mut checks = best.replay_checks.expect("baseline was calibrated");
        for search_runs in 1..=policy.tries {
            if expired() {
                return None;
            }
            let Ok(Some(super::Verdict::Violated(mut actual))) =
                run.replay_until(build, &candidate, None, expired)
            else {
                continue;
            };
            if !actual.same_violation(best) {
                continue;
            }
            let mut counts = ReplayCounts::default();
            for attempt in 1..=policy.confirmations {
                let result = run
                    .replay_until(build, &actual.trace, None, expired)
                    .transpose()?
                    .map(|v| Reproduction::from_verdict(v, &actual));
                counts.record(&result);
                if counts.matched >= policy.hits
                    || policy.hits - counts.matched > policy.confirmations - attempt
                {
                    break;
                }
            }
            if let Some(observe) = self.shrink_observer {
                observe(ShrinkDecision {
                    steps: actual.trace.len(),
                    baseline: checks.original,
                    search_runs,
                    confirmation: counts,
                    required_hits: policy.hits,
                });
            }
            if counts.matched < policy.hits {
                return None;
            }
            checks.shortened = Some(counts);
            actual.replay_checks = Some(checks);
            return Some(actual);
        }
        None
    }

    pub(super) fn shrink_using(
        &self,
        build_app: &impl Fn() -> App,
        input: &Path,
        output: &Path,
        expired: &impl Fn() -> bool,
        mut search: impl FnMut(&mut Counterexample, ShrinkPolicy) -> Result<bool, String>,
    ) -> Result<ShrinkOutcome, String> {
        let mut best =
            Counterexample::load(input).map_err(|e| format!("load {}: {e}", input.display()))?;
        let run = Self {
            seed: best.seed,
            ..*self
        };
        let original_steps = best.trace.len();
        let runs = if self.replay_checks == 0 {
            3
        } else {
            self.replay_checks
        };
        let mut matched = ReplayCounts::default();
        let mut last_miss = None;
        let mut select_baseline = run.target_property.is_some();
        for _ in 0..runs {
            let result = run
                .replay_until(build_app, &best.trace, None, expired)
                .transpose()
                .ok_or("shrinking timed out before calibration finished")?
                .map(|verdict| match verdict {
                    // When targeting a different property, establish its diagnostic,
                    // phase and failing prefix from the first actual target hit.
                    super::Verdict::Violated(actual) if select_baseline => {
                        select_baseline = false;
                        best = actual;
                        Reproduction::Reproduced
                    }
                    other => Reproduction::from_verdict(other, &best),
                });
            matched.record(&result);
            let miss = match result {
                Ok(Reproduction::Reproduced) => continue,
                Ok(Reproduction::DifferentViolation(actual)) => {
                    Ok(ShrinkOutcome::DifferentViolation(actual))
                }
                Ok(Reproduction::NoViolation { pending }) => {
                    Ok(ShrinkOutcome::NoViolation { pending })
                }
                Err(e) => Err(e),
            };
            if self.replay_checks != 0 {
                return miss;
            }
            // Do not hide an execution error behind a subsequent passing replay.
            if !matches!(last_miss, Some(Err(_))) {
                last_miss = Some(miss);
            }
        }
        if matched.matched == 0 {
            return last_miss.expect("calibration had no hits");
        }
        let policy = ShrinkPolicy::calibrated(self.replay_checks, matched.matched, runs);
        best.replay_checks = Some(ReplayChecks {
            original: matched,
            shortened: None,
        });
        best.save(output)
            .map_err(|e| format!("publish baseline {}: {e}", output.display()))?;

        loop {
            if !expired() && search(&mut best, policy)? {
                continue;
            }
            return Ok(if expired() {
                ShrinkOutcome::TimeLimit {
                    original_steps,
                    failure: best,
                }
            } else if best.trace.len() == original_steps {
                ShrinkOutcome::Unchanged(best)
            } else {
                ShrinkOutcome::Shortened {
                    original_steps,
                    failure: best,
                }
            });
        }
    }

    pub(super) fn finalize_failure(
        &self,
        build_app: &impl Fn() -> App,
        original: Counterexample,
    ) -> Counterexample {
        if self.replay_checks == 0 {
            return self.shrink_trace(build_app, original);
        }
        let baseline = self.count_replays(build_app, &original, self.replay_checks);
        self.shrink_confirmed(build_app, original, baseline, self.replay_checks)
    }

    fn shrink_confirmed(
        &self,
        build_app: &impl Fn() -> App,
        mut original: Counterexample,
        baseline: ReplayCounts,
        attempts: u8,
    ) -> Counterexample {
        let mut checks = ReplayChecks {
            original: baseline,
            shortened: None,
        };
        if baseline.matched == attempts && !original.trace.is_empty() {
            let mut candidate = self.shrink_trace(build_app, original.clone());
            if candidate.trace.len() < original.trace.len() {
                let confirmation = self.count_replays(build_app, &candidate, attempts);
                checks.shortened = Some(confirmation);
                if confirmation.matched == attempts {
                    candidate.replay_checks = Some(checks);
                    return candidate;
                }
            }
        }
        original.replay_checks = Some(checks);
        original
    }

    fn count_replays(
        &self,
        build_app: &impl Fn() -> App,
        expected: &Counterexample,
        attempts: u8,
    ) -> ReplayCounts {
        let mut counts = ReplayCounts::default();
        for _ in 0..attempts {
            counts.record(&self.reproduce(build_app, expected));
        }
        counts
    }
}

// Only the coordinator may replace a checkpoint. A result can be valid but stale.
pub(super) fn promote(
    best: &mut Counterexample,
    candidate: Counterexample,
    output: &Path,
) -> Result<bool, String> {
    if candidate.trace.len() >= best.trace.len() {
        return Ok(false);
    }
    candidate
        .stage(output)
        .and_then(|file| file.persist(output).map_err(Into::into))
        .map_err(|e| format!("replace {}: {e}", output.display()))?;
    *best = candidate;
    Ok(true)
}

#[cfg(all(test, feature = "ui"))]
mod tests {
    use super::*;
    use crate::{Action, Explorer, Phase};
    use bevy::{prelude::*, ui::Pressed, ui_widgets::Button};
    use std::cell::Cell;

    #[derive(Resource, Default)]
    struct Updates(u32);

    fn app() -> App {
        let mut app = App::new();
        app.world_mut().spawn((Button, Name::new("Fire")));
        app.init_resource::<Updates>()
            .add_systems(Update, |mut n: ResMut<Updates>| n.0 += 1);
        app
    }

    #[test]
    fn standalone_shrink_publishes_baseline_then_confirmed_reductions() {
        let directory = tempfile::tempdir().unwrap();
        let input = directory.path().join("input.ron");
        let output = directory.path().join("short.ron");
        let explorer = Explorer::new(99).with_invariant("fire", |w| {
            if w.query::<&Pressed>().iter(w).next().is_some() {
                Err("fired".into())
            } else {
                Ok(())
            }
        });
        let checked = explorer.checking(&[]);
        let click = Action::ClickButton {
            index: 0,
            label: "Fire".into(),
        };
        let mut trace = vec![Action::Tick; 7];
        trace.push(click.clone());
        let mut original = explorer.replay(app, &trace).unwrap().unwrap();
        original.seed = 123;
        original.save(&input).unwrap();
        let bytes = std::fs::read(&input).unwrap();
        assert!(matches!(
            Explorer::new(0)
                .checking(&[])
                .shrink(app, &input, &output)
                .unwrap(),
            ShrinkOutcome::NoViolation { .. }
        ));
        assert!(!output.exists());
        assert!(matches!(
            checked.shrink(app, &input, &output).unwrap(),
            ShrinkOutcome::Shortened {
                original_steps: 8,
                ..
            }
        ));
        let saved = Counterexample::load(&output).unwrap();
        assert_eq!(saved.seed, 123);
        assert_eq!(saved.trace, [click]);
        assert_eq!(saved.replay_checks.unwrap().shortened.unwrap().matched, 2);
        assert!(matches!(
            checked.reproduce(app, &saved).unwrap(),
            Reproduction::Reproduced
        ));
        assert!(checked.shrink(app, &input, &input).is_err());
        assert_eq!(std::fs::read(input).unwrap(), bytes);
        let timed = directory.path().join("timed.ron");
        assert!(
            checked
                .shrink_with_time_limit(app, &output, &timed, std::time::Duration::ZERO)
                .unwrap_err()
                .contains("before calibration")
        );
        assert!(!timed.exists());
        // Expire during confirmation of the second reduction. The first one
        // must already be readable on disk while the search is still running.
        let reduced_builds = Cell::new(0);
        let build = || {
            if Counterexample::load(&timed).is_ok_and(|f| f.trace.len() == 4) {
                reduced_builds.set(reduced_builds.get() + 1);
            }
            app()
        };
        let outcome = checked
            .shrink_until(build, &directory.path().join("input.ron"), &timed, || {
                reduced_builds.get() == 3
            })
            .unwrap();
        assert!(
            matches!(outcome, ShrinkOutcome::TimeLimit { original_steps: 8, failure } if failure.trace.len() == 4)
        );
        let checkpoint = Counterexample::load(&timed).unwrap();
        assert_eq!(checkpoint.trace.len(), 4);
        assert!(matches!(
            checked.reproduce(app, &checkpoint).unwrap(),
            Reproduction::Reproduced
        ));
        let third = directory.path().join("third.ron");
        assert!(matches!(
            checked.shrink(app, output, &third).unwrap(),
            ShrinkOutcome::Unchanged(_)
        ));
        assert_eq!(Counterexample::load(third).unwrap().trace, saved.trace);
    }

    #[test]
    fn adaptive_shrink_rejects_a_one_off_but_keeps_a_repeatable_flaky_reduction() {
        use std::{cell::RefCell, rc::Rc};
        let calls = [Cell::new(0u32), Cell::new(0), Cell::new(0)];
        let decisions = Rc::new(RefCell::new(Vec::new()));
        let log = decisions.clone();
        let explorer = Explorer::new(1)
            .with_shrink_observer(move |d| log.borrow_mut().push(d))
            .with_invariant("fire", move |w| {
                if w.query::<&Pressed>().iter(w).next().is_none() {
                    return Ok(());
                }
                let waits = (w.resource::<Updates>().0 - 2) as usize;
                let n = calls[waits].get() + 1;
                calls[waits].set(n);
                let fails = match waits {
                    0 => n == 1,
                    1 => n.is_multiple_of(2),
                    2 => n.is_multiple_of(3),
                    _ => unreachable!(),
                };
                if fails { Err("fired".into()) } else { Ok(()) }
            });
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.ron");
        let output = dir.path().join("best.ron");
        let click = Action::ClickButton {
            index: 0,
            label: "Fire".into(),
        };
        Counterexample {
            seed: 42,
            invariant: "fire".into(),
            message: "fired".into(),
            phase: Phase::Press,
            trace: vec![Action::Tick, Action::Tick, click.clone()],
            replay_checks: None,
        }
        .save(&input)
        .unwrap();
        assert!(matches!(
            explorer.checking(&[]).shrink(app, input, &output).unwrap(),
            ShrinkOutcome::Shortened {
                original_steps: 3,
                ..
            }
        ));
        let saved = Counterexample::load(output).unwrap();
        assert_eq!(saved.trace, [Action::Tick, click]);
        let checks = saved.replay_checks.unwrap();
        assert_eq!(
            (checks.original.matched, checks.original.no_violation),
            (1, 2)
        );
        let decisions = decisions.borrow();
        let rejected = decisions.iter().find(|d| d.steps == 1).unwrap();
        assert_eq!(
            (
                rejected.required_hits,
                rejected.confirmation.matched,
                rejected.confirmation.no_violation
            ),
            (1, 0, 5)
        );
        let accepted = decisions.iter().find(|d| d.steps == 2).unwrap();
        assert_eq!(accepted.search_runs, 2);
        assert_eq!(
            (
                accepted.confirmation.matched,
                accepted.confirmation.no_violation
            ),
            (1, 1)
        );
        assert_eq!(checks.shortened, Some(accepted.confirmation));
    }

    #[test]
    fn alternating_apps_keep_the_discovery_trace_without_attempting_to_shrink() {
        #[derive(Resource)]
        struct Broken(bool);
        let builds = Cell::new(0u32);
        let build = || {
            let mut app = app();
            let index = builds.get();
            builds.set(index + 1);
            app.insert_resource(Broken(index.is_multiple_of(2)));
            app
        };
        let explorer = Explorer::new(1)
            .with_replay_checks(4)
            .with_invariant("fire", |w| {
                if w.resource::<Broken>().0 && w.query::<&Pressed>().iter(w).next().is_some() {
                    Err("fired".into())
                } else {
                    Ok(())
                }
            });
        let failure = explorer.run(build).unwrap_err();
        assert!(matches!(
            &failure.trace[..],
            [Action::Tick, Action::ClickButton { .. }]
        ));
        assert_eq!(builds.get(), 5);
        assert_eq!(
            failure.replay_checks,
            Some(ReplayChecks {
                original: ReplayCounts {
                    matched: 2,
                    no_violation: 2,
                    ..Default::default()
                },
                shortened: None
            })
        );
    }

    #[test]
    fn shortened_candidate_that_only_fails_once_is_not_published() {
        let shortcut_seen = Cell::new(false);
        let explorer = Explorer::new(1)
            .with_replay_checks(3)
            .with_invariant("fire", move |w| {
                // A wait followed by a press always fails. Without the wait, only
                // the first fresh run fails, fooling the shrink search but not confirmation.
                if w.query::<&Pressed>().iter(w).next().is_some()
                    && (w.resource::<Updates>().0 > 2 || !shortcut_seen.replace(true))
                {
                    Err("fired".into())
                } else {
                    Ok(())
                }
            });
        let failure = explorer.run(app).unwrap_err();
        assert!(matches!(
            &failure.trace[..],
            [Action::Tick, Action::ClickButton { .. }]
        ));
        assert_eq!(failure.phase, Phase::Press);
        assert_eq!(
            failure.replay_checks,
            Some(ReplayChecks {
                original: ReplayCounts {
                    matched: 3,
                    ..Default::default()
                },
                shortened: Some(ReplayCounts {
                    no_violation: 3,
                    ..Default::default()
                })
            })
        );
    }
}
