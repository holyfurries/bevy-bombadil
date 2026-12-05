use bevy::{prelude::*, time::TimeUpdateStrategy};
use bevy_bombadil::{Action, Explorer, Phase, Reproduction, TemporalProperty, Verdict};
use std::time::Duration;

#[derive(Resource, Default)]
struct Retries {
    update: usize,
    new: u32,
}

fn app(batches: &'static [(usize, u32)], pause_at: Option<usize>) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            200,
        )))
        .init_resource::<Retries>()
        .add_systems(
            Update,
            move |mut retries: ResMut<Retries>, mut clock: ResMut<Time<Virtual>>| {
                retries.new = batches
                    .iter()
                    .find(|(n, _)| *n == retries.update)
                    .map_or(0, |(_, count)| *count);
                if pause_at == Some(retries.update) {
                    clock.pause();
                }
                retries.update += 1;
            },
        );
    app
}

#[test]
fn retry_limit_slides_across_bucket_boundaries_and_excludes_the_left_edge() {
    let properties = [TemporalProperty::count_within(
        "retry rate",
        Duration::from_secs(5),
        3,
        |w| w.resource::<Retries>().new,
    )];
    let explorer = Explorer::new(11);
    let checked = explorer.checking(&properties);
    let ticks = vec![Action::Tick; 30];
    // Two retries at 4.8s, then one at 5.0s and a fourth at 5.2s.
    let build = || app(&[(24, 2), (25, 1), (26, 1)], None);
    assert!(matches!(
        checked.replay(build, &ticks[..25]).unwrap(),
        Verdict::Passed
    ));
    let Verdict::Violated(failure) = checked.replay(build, &ticks).unwrap() else {
        panic!("fixed buckets missed the fourth retry")
    };
    assert_eq!(failure.trace.len(), 26);
    assert_eq!(failure.phase, Phase::Tick);
    assert_eq!(
        failure.message,
        "4 occurrences in 5s of virtual time (maximum 3)"
    );
    assert!(matches!(
        checked.reproduce(build, &failure).unwrap(),
        Reproduction::Reproduced
    ));
    // The startup batch at t=0 is inside the window at 4.8s but not at 5.0s.
    assert!(matches!(
        checked
            .replay(|| app(&[(0, 2), (24, 2)], None), &ticks)
            .unwrap(),
        Verdict::Violated(_)
    ));
    assert!(matches!(
        checked
            .replay(|| app(&[(0, 2), (25, 2)], None), &ticks)
            .unwrap(),
        Verdict::Passed
    ));
    // Updates continue to contribute while the virtual clock stays at t=0.
    assert!(
        matches!(checked.replay(|| app(&[(0, 1), (15, 1), (30, 2)], Some(0)), &ticks).unwrap(), Verdict::Violated(f) if f.trace.len() == 30)
    );
}
