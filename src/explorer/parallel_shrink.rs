use super::{Explorer, ShrinkOutcome, calibration::promote, deletion_ranges};
use crate::TemporalProperty;
use bevy::prelude::App;
use std::{
    num::NonZeroUsize,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// Shrink a saved failure using independent headless apps. `configure` must return
/// the same explorer properties and handlers on every call. Its explorer seed is
/// ignored: all replays use the artifact seed. Only the coordinator writes output.
pub fn shrink_parallel(
    parallelism: NonZeroUsize,
    time_limit: Option<Duration>,
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    configure: impl Fn() -> (Explorer, Vec<TemporalProperty>) + Sync,
    build_app: impl Fn() -> App + Sync,
) -> Result<ShrinkOutcome, String> {
    shrink_parallel_selected(
        parallelism,
        time_limit,
        input.as_ref(),
        output.as_ref(),
        None,
        configure,
        build_app,
    )
}

/// Parallel shrinking restricted to a unique property present in every worker's spec.
pub fn shrink_parallel_for_property(
    parallelism: NonZeroUsize,
    time_limit: Option<Duration>,
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    name: &str,
    configure: impl Fn() -> (Explorer, Vec<TemporalProperty>) + Sync,
    build_app: impl Fn() -> App + Sync,
) -> Result<ShrinkOutcome, String> {
    shrink_parallel_selected(
        parallelism,
        time_limit,
        input.as_ref(),
        output.as_ref(),
        Some(name),
        configure,
        build_app,
    )
}

fn shrink_parallel_selected(
    parallelism: NonZeroUsize,
    time_limit: Option<Duration>,
    input: &Path,
    output: &Path,
    target: Option<&str>,
    configure: impl Fn() -> (Explorer, Vec<TemporalProperty>) + Sync,
    build_app: impl Fn() -> App + Sync,
) -> Result<ShrinkOutcome, String> {
    let start = Instant::now();
    let expired = || time_limit.is_some_and(|limit| start.elapsed() >= limit);
    let (explorer, properties) = configure();
    let checked = explorer.checking(&properties);
    let checked = match target {
        Some(name) => checked.for_property(name)?,
        None => checked,
    };
    checked.shrink_using(&build_app, input, output, &expired, |best, policy| {
        let snapshot = best.clone();
        let jobs = Mutex::new(deletion_ranges(snapshot.trace.len()));
        let improved = AtomicBool::new(false);
        thread::scope(|scope| -> Result<(), String> {
            let (send, receive) = mpsc::sync_channel(0);
            let (jobs, improved, snapshot, configure, build, expired) = (
                &jobs, &improved, &snapshot, &configure, &build_app, &expired,
            );
            for _ in 0..parallelism.get().min(snapshot.trace.len()) {
                let send = send.clone();
                thread::Builder::new()
                    .spawn_scoped(scope, move || {
                        let (explorer, properties) = configure();
                        let run = explorer.checking(&properties);
                        let run = match target {
                            Some(name) => match run.for_property(name) {
                                Ok(selected) => selected,
                                Err(e) => {
                                    let _ = send.send(Err(e));
                                    return;
                                }
                            },
                            None => run,
                        };
                        while !expired() && !improved.load(Ordering::Relaxed) {
                            let Some(range) =
                                jobs.lock().expect("deletion iterator poisoned").next()
                            else {
                                break;
                            };
                            if let Some(candidate) =
                                run.confirm_deletion(build, snapshot, range, policy, expired)
                                && send.send(Ok(candidate)).is_err()
                            {
                                break;
                            }
                        }
                    })
                    .map_err(|e| format!("spawn shrink worker: {e}"))?;
            }
            drop(send);
            for candidate in receive {
                let candidate = candidate?;
                if !expired() && promote(best, candidate, output)? {
                    improved.store(true, Ordering::Relaxed);
                }
            }
            Ok(())
        })?;
        Ok(improved.into_inner())
    })
}

#[cfg(all(test, feature = "ui"))]
mod tests {
    use super::*;
    use crate::{Action, Counterexample, Reproduction};
    use bevy::{prelude::*, ui::Pressed, ui_widgets::Button};

    #[derive(Default, Resource)]
    struct Count(u32);
    fn app() -> App {
        let mut app = App::new();
        app.world_mut().spawn((Button, Name::new("Add")));
        app.init_resource::<Count>().add_systems(
            Update,
            |q: Query<(), With<Pressed>>, mut count: ResMut<Count>| {
                if !q.is_empty() {
                    count.0 += 1;
                }
            },
        );
        app
    }
    fn click() -> Action {
        Action::ClickButton {
            index: 0,
            label: "Add".into(),
        }
    }
    fn explorer() -> Explorer {
        Explorer::new(7).with_invariant("limit", |world| {
            if world.resource::<Count>().0 == 2 {
                Err("two".into())
            } else {
                Ok(())
            }
        })
    }

    #[test]
    fn stale_confirmed_result_cannot_replace_shorter_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checkpoint.ron");
        let explorer = explorer();
        let mut best = explorer
            .replay(
                app,
                &[Action::Tick, Action::Tick, Action::Tick, click(), click()],
            )
            .unwrap()
            .unwrap();
        best.save(&path).unwrap();
        thread::scope(|scope| {
            let (release, held) = mpsc::sync_channel(0);
            let (ready, confirmed) = mpsc::sync_channel(0);
            let slow = scope.spawn(move || {
                let longer = self::explorer()
                    .replay(app, &[Action::Tick, Action::Tick, click(), click()])
                    .unwrap()
                    .unwrap();
                assert!(matches!(
                    self::explorer()
                        .checking(&[])
                        .reproduce(app, &longer)
                        .unwrap(),
                    Reproduction::Reproduced
                ));
                ready.send(()).unwrap();
                held.recv().unwrap();
                longer
            });
            confirmed.recv().unwrap();
            let shorter = explorer.replay(app, &[click(), click()]).unwrap().unwrap();
            assert!(promote(&mut best, shorter, &path).unwrap());
            assert_eq!(Counterexample::load(&path).unwrap().trace.len(), 2);
            release.send(()).unwrap();
            assert!(!promote(&mut best, slow.join().unwrap(), &path).unwrap());
        });
        let saved = Counterexample::load(path).unwrap();
        assert_eq!(saved.trace.len(), 2);
        assert!(matches!(
            explorer.checking(&[]).reproduce(app, &saved).unwrap(),
            Reproduction::Reproduced
        ));
    }

    #[test]
    fn parallel_search_shrinks_the_same_slow_fixture_as_serial() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.ron");
        let trace = [Action::Tick, click(), Action::Tick, click()];
        explorer()
            .replay(app, &trace)
            .unwrap()
            .unwrap()
            .save(&input)
            .unwrap();
        let build = || {
            thread::sleep(Duration::from_millis(15));
            app()
        };
        let serial = dir.path().join("serial.ron");
        let start = Instant::now();
        explorer()
            .checking(&[])
            .shrink(build, &input, &serial)
            .unwrap();
        let serial_time = start.elapsed();
        let parallel = dir.path().join("parallel.ron");
        let start = Instant::now();
        shrink_parallel(
            4.try_into().unwrap(),
            None,
            input,
            &parallel,
            || (explorer(), vec![]),
            build,
        )
        .unwrap();
        eprintln!(
            "slow-build fixture: serial {serial_time:?}, four workers {:?}",
            start.elapsed()
        );
        for path in [serial, parallel] {
            let saved = Counterexample::load(path).unwrap();
            assert_eq!(saved.trace, [click(), click()]);
            assert!(matches!(
                explorer().checking(&[]).reproduce(app, &saved).unwrap(),
                Reproduction::Reproduced
            ));
        }
    }
}
