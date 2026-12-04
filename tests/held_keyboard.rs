use bevy::{
    input::{ButtonState, InputPlugin, keyboard::Key},
    prelude::*,
    window::WindowPlugin,
};
use bevy_bombadil::{Action, Counterexample, Explorer, Observation, Reproduction, Verdict};

#[derive(Resource, Default)]
struct Distance(u32);

fn build() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, InputPlugin, WindowPlugin::default()))
        .init_resource::<Distance>()
        .add_systems(
            Update,
            |keys: Res<ButtonInput<KeyCode>>, mut distance: ResMut<Distance>| {
                if keys.pressed(KeyCode::ArrowRight) {
                    distance.0 += 1;
                }
            },
        );
    app
}

#[test]
fn held_movement_stops_on_release_and_replays_from_disk() {
    let explorer = Explorer::new(0).with_invariant("submit within bounds", |w| {
        if w.resource::<ButtonInput<KeyCode>>()
            .just_pressed(KeyCode::Enter)
            && w.resource::<Distance>().0 > 2
        {
            Err(format!("submitted distance {}", w.resource::<Distance>().0))
        } else {
            Ok(())
        }
    });
    let checked = explorer.checking(&[]);
    let right = |state| Action::KeyEdge {
        key_code: KeyCode::ArrowRight,
        logical_key: Key::ArrowRight,
        state,
    };
    let up = right(ButtonState::Released);
    let down = right(ButtonState::Pressed);
    assert!(
        checked
            .replay(build, std::slice::from_ref(&up))
            .unwrap_err()
            .contains("not held")
    );
    assert!(
        checked
            .replay(build, &[down.clone(), down.clone()])
            .unwrap_err()
            .contains("already held")
    );
    let trace = [
        down,
        Action::Tick,
        Action::Tick,
        up,
        Action::Tick,
        Action::Tick,
        Action::KeyPress {
            key_code: KeyCode::Enter,
            logical_key: Key::Enter,
        },
    ];
    let report = checked.inspect(
        build,
        &trace,
        &[Observation::new("distance", |w| w.resource::<Distance>().0)],
    );
    let changes: Vec<_> = report
        .timeline
        .lines()
        .filter_map(|line| line.split_once(" | ").map(|(_, changes)| changes))
        .collect();
    assert_eq!(
        changes,
        [
            "distance: 0",
            "distance: 0 -> 1",
            "distance: 1 -> 2",
            "distance: 2 -> 3"
        ]
    );
    let Ok(Verdict::Violated(failure)) = report.outcome else {
        panic!("expected a bounds violation")
    };
    assert_eq!(failure.trace, trace);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("movement.ron");
    failure.save(&path).unwrap();
    assert!(matches!(
        checked
            .reproduce(build, &Counterexample::load(path).unwrap())
            .unwrap(),
        Reproduction::Reproduced
    ));
}
