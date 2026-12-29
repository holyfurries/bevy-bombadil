use super::{
    Action, ActionGroups, CheckedExplorer, PendingResponse, ReplayChecks, SwarmGroups, Verdict,
};
use bevy::prelude::{App, World};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Each completed seed appears in exactly one of the three lists, in run order.
#[derive(Debug, Default)]
pub struct CampaignReport {
    pub passed: Vec<u64>,
    pub pending: Vec<(u64, Vec<PendingResponse>)>,
    pub violations: Vec<SavedViolation>,
}

#[derive(Debug)]
pub struct SavedViolation {
    pub seed: u64,
    pub property: String,
    pub replay_checks: Option<ReplayChecks>,
    pub path: PathBuf,
}

impl CheckedExplorer<'_> {
    /// Run consecutive seeds starting at the explorer seed, each with the configured
    /// step budget. Every run and shrinking attempt gets a fresh app and monitors.
    /// Keep per-run generator state in the app, not in captured mutable state.
    /// Violations do not stop the campaign. Execution and filesystem errors do:
    /// earlier artifacts remain available, and existing files are never replaced.
    pub fn campaign(
        &self,
        runs: u32,
        directory: impl AsRef<Path>,
        build_app: impl Fn() -> App,
        generate: impl Fn(&mut World, &mut Vec<Action>) -> Result<(), String>,
    ) -> Result<CampaignReport, String> {
        self.campaign_using(runs, directory.as_ref(), |run| {
            run.run_with(&build_app, &generate)
        })
    }

    /// Run the same seed campaign and artifact workflow with weighted action groups.
    pub fn campaign_weighted(
        &self,
        runs: u32,
        directory: impl AsRef<Path>,
        build_app: impl Fn() -> App,
        generate: impl Fn(&mut World, &mut ActionGroups) -> Result<(), String>,
    ) -> Result<CampaignReport, String> {
        self.campaign_using(runs, directory.as_ref(), |run| {
            run.run_weighted(&build_app, &generate)
        })
    }

    /// Explore independent seed-derived swarm profiles. Saved traces contain concrete inputs only.
    pub fn campaign_swarm(
        &self,
        runs: u32,
        directory: impl AsRef<Path>,
        build_app: impl Fn() -> App,
        generate: impl Fn(&mut World, &mut SwarmGroups) -> Result<(), String>,
    ) -> Result<CampaignReport, String> {
        self.campaign_using(runs, directory.as_ref(), |run| {
            run.run_swarm(&build_app, &generate)
        })
    }

    fn campaign_using(
        &self,
        runs: u32,
        directory: &Path,
        explore: impl Fn(&CheckedExplorer<'_>) -> Result<Verdict, String>,
    ) -> Result<CampaignReport, String> {
        let last = runs
            .checked_sub(1)
            .ok_or("campaign needs at least one seed")?;
        let last_seed = self
            .seed
            .checked_add(u64::from(last))
            .ok_or("campaign seed range overflows u64")?;
        fs::create_dir_all(directory)
            .map_err(|e| format!("create campaign directory {}: {e}", directory.display()))?;
        let mut report = CampaignReport::default();
        for seed in self.seed..=last_seed {
            let run = self.artifact_run(seed, directory);
            match explore(&run).map_err(|e| format!("seed {seed}: {e}"))? {
                Verdict::Passed => report.passed.push(seed),
                Verdict::Pending(obligations) => report.pending.push((seed, obligations)),
                Verdict::Violated(failure) => {
                    let path = directory.join(format!("seed-{seed}.ron"));
                    failure
                        .save(&path)
                        .map_err(|e| format!("save seed {seed} to {}: {e}", path.display()))?;
                    report.violations.push(SavedViolation {
                        seed,
                        property: failure.invariant,
                        replay_checks: failure.replay_checks,
                        path,
                    });
                }
            }
        }
        Ok(report)
    }
}

#[cfg(all(test, feature = "ui"))]
mod tests {
    use super::*;
    use crate::{Counterexample, Explorer, Reproduction, ResponseWithin};
    use bevy::{prelude::*, ui::Pressed, ui_widgets::Button};

    #[test]
    fn consecutive_seeds_report_distinct_verdicts_and_replay_saved_failures() {
        #[derive(Resource, Default)]
        struct Selection(Option<String>);
        let build = || {
            let mut app = App::new();
            app.init_resource::<Selection>();
            for name in ["Fail", "Wait"] {
                app.world_mut().spawn((Button, Name::new(name)));
            }
            app.add_systems(
                Update,
                |buttons: Query<&Name, With<Pressed>>, mut selection: ResMut<Selection>| {
                    for name in &buttons {
                        selection.0 = Some(name.to_string());
                    }
                },
            );
            app
        };
        let explorer = Explorer::new(0)
            .with_steps(1)
            .with_failure_reports([crate::Observation::new("selected", |w| {
                w.resource::<Selection>().0.clone().unwrap_or_default()
            })])
            .with_invariant("no fail", |w| {
                if w.resource::<Selection>().0.as_deref() == Some("Fail") {
                    Err("Fail pressed".into())
                } else {
                    Ok(())
                }
            });
        let properties = [ResponseWithin::new(
            "wait completes",
            5,
            |w| w.resource::<Selection>().0.as_deref() == Some("Wait"),
            |_| false,
        )];
        let checked = explorer.checking(&properties);
        let directory = tempfile::tempdir().unwrap();
        let generate = |_: &mut World, actions: &mut Vec<Action>| {
            for (index, name) in ["Fail", "Wait"].into_iter().enumerate() {
                actions.push(Action::ClickButton {
                    index,
                    label: name.into(),
                });
            }
            Ok(())
        };
        let report = checked
            .campaign(4, directory.path(), build, generate)
            .unwrap();
        assert_eq!(report.passed, [2]);
        assert_eq!(
            report.pending,
            [(
                1,
                vec![PendingResponse {
                    key: None,
                    property: "wait completes".into(),
                    updates_remaining: Some(4)
                }]
            )]
        );
        assert_eq!(
            report.violations.iter().map(|v| v.seed).collect::<Vec<_>>(),
            [0, 3]
        );
        for seed in [1, 2] {
            assert!(
                !directory
                    .path()
                    .join(format!("seed-{seed}.trace.bin"))
                    .exists()
            );
        }
        let swarm_dir = tempfile::tempdir().unwrap();
        let swarm = checked
            .campaign_swarm(16, swarm_dir.path(), build, |_, groups| {
                for (index, name) in ["Fail", "Wait"].into_iter().enumerate() {
                    groups.offer(
                        name,
                        1,
                        [Action::ClickButton {
                            index,
                            label: name.into(),
                        }],
                    );
                }
                Ok(())
            })
            .unwrap();
        assert!(!swarm.violations.is_empty() && !swarm.pending.is_empty());
        for violation in report.violations.into_iter().chain(swarm.violations) {
            let mut text = Vec::new();
            crate::evidence::render_trace(
                violation.path.with_extension("trace.bin"),
                crate::evidence::TraceFormat::Text,
                &mut text,
            )
            .unwrap();
            let timeline = String::from_utf8(text).unwrap();
            assert!(
                timeline.starts_with(&format!("Original discovery (seed {})\n", violation.seed))
            );
            assert!(
                timeline.contains("Press | selected:  -> Fail"),
                "{timeline}"
            );
            let saved = Counterexample::load(&violation.path).unwrap();
            assert_eq!(saved.seed, violation.seed);
            assert_eq!(saved.invariant, violation.property);
            assert!(matches!(
                checked.reproduce(build, &saved).unwrap(),
                Reproduction::Reproduced
            ));
        }
        assert!(
            checked
                .campaign(4, directory.path(), build, generate)
                .unwrap_err()
                .contains("seed-0.ron")
        );
    }
}
