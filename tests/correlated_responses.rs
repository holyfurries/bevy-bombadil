use bevy::{
    input::{InputPlugin, keyboard::Key},
    prelude::*,
    window::WindowPlugin,
};
use bevy_bombadil::{
    Action, Counterexample, Explorer, Observation, PendingResponse, Phase, Reproduction,
    ResponseWithin, Verdict,
};

#[derive(Default, Resource)]
struct Requests {
    submitted: Option<char>,
    acknowledged: Option<char>,
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, InputPlugin, WindowPlugin::default()))
        .init_resource::<Requests>()
        .add_systems(
            Update,
            |keys: Res<ButtonInput<KeyCode>>, mut requests: ResMut<Requests>| {
                requests.submitted = if keys.just_pressed(KeyCode::KeyA) {
                    Some('A')
                } else if keys.just_pressed(KeyCode::KeyB) {
                    Some('B')
                } else {
                    None
                };
                requests.acknowledged = if keys.just_pressed(KeyCode::Digit1) {
                    Some('A')
                } else if keys.just_pressed(KeyCode::Digit2) {
                    Some('B')
                } else {
                    None
                };
            },
        );
    app
}

#[test]
fn an_acknowledgment_only_discharges_its_own_request() {
    let properties = [ResponseWithin::keyed(
        "acknowledge request",
        6,
        |w| w.resource::<Requests>().submitted,
        |w, key| w.resource::<Requests>().acknowledged.as_ref() == Some(key),
    )];
    let explorer = Explorer::new(42);
    let checked = explorer.checking(&properties);
    let press = |key_code, character: &str| Action::KeyPress {
        key_code,
        logical_key: Key::Character(character.into()),
    };
    let mut trace = vec![
        press(KeyCode::KeyA, "a"),
        press(KeyCode::KeyB, "b"),
        press(KeyCode::Digit2, "2"),
    ];
    let pending = |id: &str, updates_remaining| PendingResponse {
        property: "acknowledge request".into(),
        key: Some(id.into()),
        updates_remaining: Some(updates_remaining),
    };
    assert!(
        matches!(checked.replay(app, &trace[..2]).unwrap(), Verdict::Pending(p) if p == [pending("A", 3), pending("B", 5)])
    );
    assert!(
        matches!(checked.replay(app, &trace).unwrap(), Verdict::Pending(p) if p == [pending("A", 1)])
    );
    trace.push(Action::Tick);
    let Verdict::Violated(failure) = checked.replay(app, &trace).unwrap() else {
        panic!("A must time out")
    };
    assert_eq!(failure.phase, Phase::Tick);
    assert_eq!(
        failure.message,
        "response for \"A\" not observed within 6 updates"
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("request.ron");
    failure.save(&path).unwrap();
    let saved = Counterexample::load(path).unwrap();
    assert!(matches!(
        checked.reproduce(app, &saved).unwrap(),
        Reproduction::Reproduced
    ));
    let inspected = checked.inspect(
        app,
        &saved.trace,
        &[Observation::new("acknowledged", |w| {
            w.resource::<Requests>().acknowledged.unwrap_or('-')
        })],
    );
    assert!(inspected.timeline.contains("Press | acknowledged: - -> B"));
    assert!(
        matches!(inspected.outcome, Ok(Verdict::Violated(actual)) if actual.message == saved.message)
    );
    // B was acknowledged first. A can still succeed on its last eligible update.
    *trace.last_mut().unwrap() = press(KeyCode::Digit1, "1");
    assert!(matches!(
        checked.replay(app, &trace).unwrap(),
        Verdict::Passed
    ));
}
