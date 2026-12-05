use super::{CheckedExplorer, FuzzActions, Rng, Verdict};
use bevy::prelude::{App, World};
use std::{
    path::Path,
    time::{Duration, Instant},
};

/// Wall-clock budgets for in-process fuzzing. Defaults match upstream's single-worker mode.
#[derive(Debug, Clone, Copy)]
pub struct FuzzOptions {
    pub swarm: bool,
    pub time_limit_fuzz: Duration,
    pub time_limit_run: Duration,
}

impl Default for FuzzOptions {
    fn default() -> Self {
        Self {
            swarm: false,
            time_limit_fuzz: Duration::from_secs(300),
            time_limit_run: Duration::from_secs(30),
        }
    }
}

/// Counts rather than all run histories, so report memory does not grow with session length.
#[derive(Default, Debug)]
pub struct FuzzReport {
    pub passed: u64,
    pub pending: u64,
    pub violations: u64,
}

/// Run independent headless workers. Construct the explorer and its properties on
/// each worker so Bevy apps and property closures never have to cross threads.
/// Each worker has its own seed stream and artifact directory.
pub fn fuzz_parallel(
    seed: u64,
    parallelism: std::num::NonZeroUsize,
    options: FuzzOptions,
    directory: impl AsRef<Path>,
    configure: impl Fn(super::Explorer) -> (super::Explorer, Vec<crate::ResponseWithin>) + Sync,
    build_app: impl Fn() -> App + Sync,
    generate: impl Fn(&mut World, &mut FuzzActions) -> Result<(), String> + Sync,
) -> Result<FuzzReport, String> {
    let directory = directory.as_ref();
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        let mut seeds = Rng::new(seed);
        let (configure, build_app, generate) = (&configure, &build_app, &generate);
        for index in 0..parallelism.get() {
            let seed = if index == 0 { seed } else { seeds.next_u64() };
            let path = directory.join(format!("worker-{index}"));
            workers.push(
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let (explorer, properties) = configure(super::Explorer::new(seed));
                        explorer
                            .checking(&properties)
                            .fuzz(options, path, build_app, generate)
                    })
                    .map_err(|error| format!("spawn worker {index}: {error}"))?,
            );
        }
        let mut total = FuzzReport::default();
        for worker in workers {
            let report = worker.join().map_err(|_| "fuzz worker panicked")??;
            total.passed += report.passed;
            total.pending += report.pending;
            total.violations += report.violations;
        }
        Ok(total)
    })
}

impl CheckedExplorer<'_> {
    /// Start fresh apps with seeds drawn from the explorer's seed until the fuzz budget expires.
    /// Unlike a fixed-step campaign this uses wall time, not `with_steps`. Deadlines are
    /// cooperative between actions. App updates, shrinking and artifact writes are not interrupted.
    pub fn fuzz(
        &self,
        options: FuzzOptions,
        directory: impl AsRef<Path>,
        build_app: impl Fn() -> App,
        generate: impl Fn(&mut World, &mut FuzzActions) -> Result<(), String>,
    ) -> Result<FuzzReport, String> {
        if options.time_limit_run.is_zero() {
            return Err("time_limit_run must be positive".into());
        }
        let directory = directory.as_ref();
        std::fs::create_dir_all(directory)
            .map_err(|e| format!("create {}: {e}", directory.display()))?;
        let session = Instant::now();
        let mut seeds = Rng::new(self.seed);
        let mut report = FuzzReport::default();
        while session.elapsed() < options.time_limit_fuzz {
            let seed = seeds.next_u64();
            let run = Self { seed, ..*self };
            let start = Instant::now();
            let mut groups = if options.swarm {
                FuzzActions::new(seed)
            } else {
                FuzzActions::unrestricted()
            };
            let steps = std::iter::from_fn(|| {
                (start.elapsed() < options.time_limit_run
                    && session.elapsed() < options.time_limit_fuzz)
                    .then_some(())
            });
            match run
                .run_selecting_until(&build_app, steps, |world, rng| {
                    groups.clear();
                    generate(world, &mut groups)?;
                    groups.choose(rng)
                })
                .map_err(|e| format!("seed {seed}: {e}"))?
            {
                Verdict::Passed => report.passed += 1,
                Verdict::Pending(_) => report.pending += 1,
                Verdict::Violated(failure) => {
                    let path = directory.join(format!("seed-{seed}.ron"));
                    failure
                        .save(&path)
                        .map_err(|e| format!("save {}: {e}", path.display()))?;
                    report.violations += 1;
                }
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Counterexample, Explorer, Reproduction};
    use bevy::prelude::*;
    use std::cell::Cell;

    #[test]
    fn parallel_workers_keep_separate_replayable_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let options = FuzzOptions {
            swarm: true,
            time_limit_fuzz: Duration::from_millis(50),
            ..Default::default()
        };
        let report = fuzz_parallel(
            42,
            2.try_into().unwrap(),
            options,
            dir.path(),
            |explorer| {
                (
                    explorer.with_invariant("startup", |_| Err("broken".into())),
                    vec![],
                )
            },
            || {
                std::thread::sleep(options.time_limit_fuzz);
                App::new()
            },
            |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(report.violations, 2);
        let mut seeds = Vec::new();
        for worker in 0..2 {
            let path = std::fs::read_dir(dir.path().join(format!("worker-{worker}")))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let saved = Counterexample::load(path).unwrap();
            assert_eq!(saved.message, "broken");
            seeds.push(saved.seed);
        }
        assert_ne!(seeds[0], seeds[1]);
    }

    #[test]
    fn timed_fuzz_saves_replayable_runs_without_a_step_budget() {
        #[derive(Resource, Default)]
        struct Age(u32);
        let build = || {
            let mut app = App::new();
            app.init_resource::<Age>()
                .add_systems(Update, |mut age: ResMut<Age>| age.0 += 1);
            app
        };
        let explorer = Explorer::new(11)
            .with_steps(0)
            .with_invariant("before update two", |w| {
                if w.resource::<Age>().0 == 2 {
                    Err("second update".into())
                } else {
                    Ok(())
                }
            });
        let checked = explorer.checking(&[]);
        let directory = tempfile::tempdir().unwrap();
        let calls = Cell::new(0);
        let report = checked
            .fuzz(
                FuzzOptions {
                    time_limit_fuzz: Duration::from_millis(250),
                    ..Default::default()
                },
                directory.path(),
                build,
                |_, actions| {
                    assert!(actions.includes("wait") && actions.includes("click"));
                    calls.set(calls.get() + 1);
                    actions.offer("wait", 1, [Action::Tick]);
                    Ok(())
                },
            )
            .unwrap();
        assert!(report.violations > 0);
        assert_eq!(report.violations, calls.get());
        let first = Rng::new(11).next_u64();
        let saved =
            Counterexample::load(directory.path().join(format!("seed-{first}.ron"))).unwrap();
        assert_eq!(saved.trace, [Action::Tick]);
        assert!(matches!(
            checked.reproduce(build, &saved).unwrap(),
            Reproduction::Reproduced
        ));
    }
}
