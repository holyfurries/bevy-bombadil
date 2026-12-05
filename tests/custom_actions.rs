use bevy::prelude::*;
use bevy_bombadil::{Action, Counterexample, CustomAction, Explorer, Phase, Reproduction};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
enum Command {
    Set(i32),
}
const SET_VALUE: CustomAction<Command> = CustomAction::new("set_value");

#[derive(Default, Resource)]
struct Model {
    updates: u32,
    requested: i32,
    applied: i32,
}
fn app() -> App {
    let mut app = App::new();
    app.init_resource::<Model>()
        .add_systems(Update, |mut m: ResMut<Model>| {
            m.updates += 1;
            m.applied = m.requested;
        });
    app
}
fn explorer() -> Explorer {
    let mut explorer = Explorer::new(42)
        .with_steps(16)
        .with_invariant("valid value", |world| {
            let applied = world.resource::<Model>().applied;
            if applied > 10 {
                Err(format!("applied {applied}"))
            } else {
                Ok(())
            }
        });
    explorer
        .register_action(&SET_VALUE, |world, Command::Set(n)| {
            if n < 0 {
                return Err("negative request".into());
            }
            world.resource_mut::<Model>().requested = n;
            Ok(())
        })
        .unwrap();
    explorer
}

#[test]
fn discovers_shrinks_and_reproduces_a_serialized_command() {
    let failure = explorer()
        .run_weighted(app, |world, groups| {
            let updates = world.resource::<Model>().updates;
            if updates < 4 {
                groups.offer(1, [Action::Tick]);
            } else {
                groups.offer(1, [SET_VALUE.action(Command::Set(updates as i32 + 10))?]);
            }
            Ok(())
        })
        .unwrap()
        .unwrap();
    assert_eq!(failure.trace, [SET_VALUE.action(Command::Set(14)).unwrap()]);
    assert_eq!(failure.phase, Phase::Custom);
    assert_eq!(failure.message, "applied 14");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("command.ron");
    failure.save(&file).unwrap();
    let loaded = Counterexample::load(file).unwrap();
    assert!(matches!(
        explorer().checking(&[]).reproduce(app, &loaded).unwrap(),
        Reproduction::Reproduced
    ));
}

#[test]
fn invalid_commands_are_execution_errors_not_violations() {
    let mut explorer = explorer();
    assert!(
        explorer
            .register_action(&CustomAction::<String>::new("set_value"), |_, _| Ok(()))
            .is_err()
    );
    for (command, expected) in [
        (
            CustomAction::new("unknown").action(1).unwrap(),
            "unknown custom action",
        ),
        (
            CustomAction::new("set_value").action(true).unwrap(),
            "invalid payload",
        ),
        (
            SET_VALUE.action(Command::Set(-1)).unwrap(),
            "negative request",
        ),
    ] {
        let error = explorer.replay(app, &[Action::Tick, command]).unwrap_err();
        assert!(
            error.contains("step 2") && error.contains(expected),
            "{error}"
        );
    }
}
