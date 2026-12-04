use super::{CheckedExplorer, Counterexample};
use crate::Reproduction;
use bevy::prelude::App;
use serde::{Deserialize, Serialize};
use std::fmt;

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

impl CheckedExplorer<'_> {
    pub(super) fn finalize_failure(
        &self,
        build_app: &impl Fn() -> App,
        mut original: Counterexample,
    ) -> Counterexample {
        if self.replay_checks == 0 {
            return self.shrink(build_app, original);
        }
        let baseline = self.count_replays(build_app, &original);
        let mut checks = ReplayChecks {
            original: baseline,
            shortened: None,
        };
        if baseline.matched == self.replay_checks && !original.trace.is_empty() {
            let mut candidate = self.shrink(build_app, original.clone());
            if candidate.trace.len() < original.trace.len() {
                let confirmation = self.count_replays(build_app, &candidate);
                checks.shortened = Some(confirmation);
                if confirmation.matched == self.replay_checks {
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
    ) -> ReplayCounts {
        let mut counts = ReplayCounts::default();
        for _ in 0..self.replay_checks {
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
