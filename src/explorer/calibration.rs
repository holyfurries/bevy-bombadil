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
        let search = |best: &mut Counterexample, attempts| {
            for deletion in super::deletion_ranges(best.trace.len()) {
                if expired() {
                    break;
                }
                if let Some(actual) =
                    self.confirm_deletion(&build_app, best, deletion, attempts, &expired)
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
        attempts: u8,
        expired: &impl Fn() -> bool,
    ) -> Option<Counterexample> {
        let run = Self {
            seed: best.seed,
            ..*self
        };
        let mut candidate = best.trace.clone();
        candidate.drain(deletion);
        let super::Verdict::Violated(mut actual) =
            run.replay_until(build, &candidate, None, expired).ok()??
        else {
            return None;
        };
        if !actual.same_violation(best) {
            return None;
        }
        for _ in 0..attempts {
            if !matches!(run.replay_until(build, &actual.trace, None, expired), Ok(Some(super::Verdict::Violated(check))) if check.same_violation(&actual) && check.trace.len() == actual.trace.len())
            {
                return None;
            }
        }
        let mut checks = best.replay_checks.expect("baseline was calibrated");
        checks.shortened = Some(ReplayCounts {
            matched: attempts,
            ..Default::default()
        });
        actual.replay_checks = Some(checks);
        Some(actual)
    }

    pub(super) fn shrink_using(
        &self,
        build_app: &impl Fn() -> App,
        input: &Path,
        output: &Path,
        expired: &impl Fn() -> bool,
        mut search: impl FnMut(&mut Counterexample, u8) -> Result<bool, String>,
    ) -> Result<ShrinkOutcome, String> {
        let mut best =
            Counterexample::load(input).map_err(|e| format!("load {}: {e}", input.display()))?;
        let run = Self {
            seed: best.seed,
            ..*self
        };
        let original_steps = best.trace.len();
        let attempts = self.replay_checks.max(1);
        for _ in 0..attempts {
            match run.replay_until(build_app, &best.trace, None, expired)? {
                None => return Err("shrinking timed out before calibration finished".into()),
                Some(super::Verdict::Violated(actual))
                    if actual.same_violation(&best) && actual.trace.len() == original_steps => {}
                Some(super::Verdict::Violated(actual)) => {
                    return Ok(ShrinkOutcome::DifferentViolation(actual));
                }
                Some(super::Verdict::Passed) => {
                    return Ok(ShrinkOutcome::NoViolation { pending: vec![] });
                }
                Some(super::Verdict::Pending(pending)) => {
                    return Ok(ShrinkOutcome::NoViolation { pending });
                }
            }
        }
        let matched = ReplayCounts {
            matched: attempts,
            ..Default::default()
        };
        best.replay_checks = Some(ReplayChecks {
            original: matched,
            shortened: None,
        });
        best.save(output)
            .map_err(|e| format!("publish baseline {}: {e}", output.display()))?;

        loop {
            if !expired() && search(&mut best, attempts)? {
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
            match self.reproduce(build_app, expected) {
                Ok(Reproduction::Reproduced) => counts.matched += 1,
                Ok(Reproduction::DifferentViolation(_)) => counts.different_violation += 1,
                Ok(Reproduction::NoViolation { .. }) => counts.no_violation += 1,
                Err(_) => counts.execution_error += 1,
            }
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

#[cfg(test)]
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
        assert_eq!(saved.replay_checks.unwrap().shortened.unwrap().matched, 1);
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
