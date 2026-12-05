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
fn offline_report_survives_shrinking_and_a_changed_app() {
    use bevy_bombadil::{Observation, Verdict};
    let dir = tempfile::tempdir().unwrap();
    let report = dir.path().join("trace.bin");
    let trace = dir.path().join("short.ron");
    let explorer = explorer();
    let checked = explorer.checking(&[]);
    let generate = |world: &mut World, actions: &mut Vec<Action>| {
        if world.resource::<Model>().updates >= 4 {
            actions.push(SET_VALUE.action(Command::Set(14))?);
        }
        Ok(())
    };
    let observations = [Observation::new("applied", |w| {
        format!("{}\nunits", w.resource::<Model>().applied)
    })];
    let Verdict::Violated(failure) = checked
        .run_with_report(app, generate, &observations, &report)
        .unwrap()
    else {
        panic!("expected a failing command")
    };
    assert_eq!(failure.trace.len(), 1);
    failure.save(&trace).unwrap();
    let fixed = || {
        let mut app = app();
        app.add_systems(PostUpdate, |mut m: ResMut<Model>| {
            m.applied = m.applied.min(10)
        });
        app
    };
    assert!(matches!(
        checked
            .reproduce(fixed, &Counterexample::load(trace).unwrap())
            .unwrap(),
        Reproduction::NoViolation { .. }
    ));
    let original = std::fs::read(&report).unwrap();
    assert!(original.starts_with(b"BMBDTRC\0"));
    let export = |flags: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_bevy-bombadil"))
            .arg("trace")
            .args(flags)
            .arg(&report)
            .output()
            .unwrap()
    };
    let json = export(&["--json"]);
    assert!(json.status.success(), "{:?}", json.stderr);
    let states: Vec<serde_json::Value> = json
        .stdout
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
        .map(|s| serde_json::from_slice(s).unwrap())
        .collect();
    let last = states.last().unwrap();
    assert_eq!(last["step"], states.len() - 1);
    assert!(states.len() >= 5);
    assert_eq!(last["phase"], "Custom");
    assert_eq!(last["action"]["Custom"]["name"], "set_value");
    assert_eq!(last["changes"][0]["value"], "14\nunits");
    assert_eq!(last["violation"]["message"], "applied 14");
    let text = export(&[]);
    assert!(text.status.success());
    let evidence = String::from_utf8(text.stdout).unwrap();
    assert!(evidence.starts_with("Original discovery (seed 42)\nStartup | applied: 0\\nunits\n1 Tick Tick\n2 Tick Tick\n3 Tick Tick\n"), "{evidence}");
    assert!(
        evidence.contains("Custom | applied: 0\\nunits -> 14\\nunits\nViolation at step "),
        "{evidence}"
    );
    assert!(evidence.ends_with("(Custom): \"valid value\": applied 14\n"));
    assert!(
        checked
            .run_with_report(app, generate, &[], &report)
            .is_err()
    );
    assert_eq!(std::fs::read(&report).unwrap(), original);
    std::fs::write(&report, &original[..original.len() - 1]).unwrap();
    assert!(!export(&["--json"]).status.success());
    let unused = dir.path().join("passing.bin");
    assert!(matches!(
        checked
            .run_with_report(fixed, generate, &[], &unused)
            .unwrap(),
        Verdict::Passed
    ));
    assert!(!unused.exists());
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
