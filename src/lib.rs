//! Seeded, in-process tests for Bevy UI. Properties run after every update.
//!
//! [`Explorer::run`] sets Bevy's `Pressed` marker directly to test button handlers without
//! layout. To test which node receives a real picking event, use
//! `explorer.run_pointer(build_app, &[UVec2::new(32, 32)])` instead. It explores
//! waits and clicks at the supplied primary-window positions (logical pixels).
//! For state-dependent discovery use `explorer.run_pointer_with(build_app, button_centers)`.
//! A custom generator can call `button_centers(world, positions)?` and then append
//! positions for non-button controls that are available in the current game state.
//! Each coordinate click sends a mouse move, primary press and primary release
//! through Bevy picking on separate updates. Replay uses the recorded coordinates,
//! not entity names or the current center of a button. This exercises picking
//! observers and Bevy's `ButtonInput<MouseButton>` state without driving OS input.
//!
//! For keyboard or mixed inputs use [`Explorer::run_with`]. For example, a menu
//! generator can append `Action::KeyPress { key_code: KeyCode::Tab, logical_key: Key::Tab }`.
//! Each sends a Bevy `KeyboardInput`
//! press and release on consecutive updates. For overlapping holds or drags, use
//! `KeyEdge`, `MouseMove`, and `MouseEdge`: each advances one update. The app
//! owns focus and activation.
//!
//! To reproduce a failure, call `explorer.replay(build_app, &failure.trace)`
//! with the same initial world and deterministic systems. Give buttons stable,
//! unique `Name`s. Otherwise replay uses their text, or an entity identifier
//! for unlabeled buttons, which depends on deterministic entity allocation.
//! Replay returns the first failure, `None` for a passing trace, or an error if
//! a target is missing or ambiguous. Shrinking accepts a shorter trace only
//! when the invariant name, diagnostic, and update phase still match.
//!
//! To move a failure between processes, call `failure.save("settings.ron")`.
//! Load it with `Counterexample::load("settings.ron")`, register the same properties
//! and call `explorer.checking(&properties).reproduce(build_app, &failure)`.
//! [`Reproduction`] distinguishes matching and different violations from a replay
//! with no violation. A replay error means an input could not be executed.
//!
//! For bounded responses, use [`Explorer::checking`]. The checked drivers report
//! [`Verdict::Pending`] if the trace ends before an outstanding deadline:
//!
//! ```
//! use bevy::prelude::*;
//! use bevy_bombadil::{Explorer, ResponseWithin, Verdict};
//!
//! #[derive(Resource, Default)]
//! struct Save { requested: bool, acknowledged: bool }
//!
//! let properties = [ResponseWithin::new("acknowledge save", 30,
//!     |world| world.resource::<Save>().requested,
//!     |world| world.resource::<Save>().acknowledged,
//! )];
//! let verdict = Explorer::new(1).with_steps(29).checking(&properties).run_with(|| {
//!     let mut app = App::new();
//!     app.insert_resource(Save { requested: true, acknowledged: false });
//!     app
//! }, |_, _| Ok(())).unwrap();
//! assert!(matches!(verdict, Verdict::Pending(p) if p[0].updates_remaining == Some(1)));
//! ```

pub mod evidence;
pub mod explorer;
mod extractor;
pub use extractor::Extractor;
pub mod inspect;
pub use inspect::{Inspection, Observation};
#[cfg(feature = "ui")]
pub mod invariants;
pub mod temporal;
pub mod trace;
pub use temporal::{Formula, PendingResponse, ResponseWithin, TemporalProperty};
pub use trace::Reproduction;

#[cfg(feature = "ui")]
pub use explorer::button_centers;
pub use explorer::{
    Action, ActionGroups, CheckedExplorer, Counterexample, CustomAction, Explorer, FuzzActions,
    FuzzOptions, FuzzReport, Phase, ReplayChecks, ReplayCounts, ShrinkDecision, ShrinkOutcome,
    SwarmGroups, Verdict, fuzz_parallel, shrink_parallel, shrink_parallel_for_property,
};

#[cfg(all(test, feature = "ui"))]
mod pointer_tests;

#[cfg(all(test, feature = "ui"))]
mod tests {
    use super::*;
    use bevy::{
        prelude::*,
        ui::{FocusPolicy, Pressed},
        ui_widgets::Button,
    };

    #[derive(Component)]
    struct DangerButton;

    #[derive(Resource, Default)]
    struct Counter(u32);

    fn setup_counter_ui(mut commands: Commands) {
        commands.spawn((
            Button,
            DangerButton,
            Node::default(),
            children![(Pickable::IGNORE, FocusPolicy::Pass, Text::new("Increment"),)],
        ));
    }

    fn handle_counter(
        mut counter: ResMut<Counter>,
        q: Query<(), (With<Pressed>, With<DangerButton>)>,
    ) {
        counter.0 += q.iter().count() as u32;
    }

    #[test]
    fn arbitrary_physical_and_logical_keys_survive_save_and_delivery() {
        use bevy::input::{
            ButtonState,
            keyboard::{Key, KeyboardInput},
        };
        let action = Action::KeyPress {
            key_code: KeyCode::KeyA,
            logical_key: Key::Character("λ".into()),
        };
        #[derive(Resource, Default)]
        struct Received(Vec<KeyboardInput>);
        let build = || {
            let mut app = App::new();
            app.add_plugins((
                MinimalPlugins,
                bevy::input::InputPlugin,
                bevy::window::WindowPlugin::default(),
            ))
            .init_resource::<Received>()
            .add_systems(
                Update,
                |mut input: MessageReader<KeyboardInput>, mut received: ResMut<Received>| {
                    received.0.extend(input.read().cloned())
                },
            );
            app
        };
        let explorer = Explorer::new(1).with_invariant("key delivered", |world| {
            if let [press, release] = world.resource::<Received>().0.as_slice() {
                assert_eq!(
                    (press.state, release.state),
                    (ButtonState::Pressed, ButtonState::Released)
                );
                for input in [press, release] {
                    assert_eq!(input.key_code, KeyCode::KeyA);
                    assert_eq!(input.logical_key, Key::Character("λ".into()));
                    assert!(!input.repeat && input.text.is_none());
                }
                return Err("observed both edges".into());
            }
            Ok(())
        });
        let failure = explorer
            .run_with(build, |_, actions| {
                actions.push(action.clone());
                Ok(())
            })
            .unwrap()
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("key.ron");
        failure.save(&path).unwrap();
        let saved = Counterexample::load(path).unwrap();
        assert_eq!(saved.trace, [action]);
        assert_eq!(saved.phase, Phase::Release);
        assert!(matches!(
            explorer.checking(&[]).reproduce(build, &saved).unwrap(),
            Reproduction::Reproduced
        ));
    }

    #[test]
    fn replay_targets_by_name_and_observes_the_press_frame() {
        let build = || {
            let mut app = App::new();
            app.world_mut().spawn((Button, Name::new("Cancel")));
            app.world_mut().spawn((Button, Name::new("Save")));
            app
        };
        let explorer = Explorer::new(7).with_invariant("save_pressed", |world| {
            for name in world.query_filtered::<&Name, With<Pressed>>().iter(world) {
                if name.as_str() == "Save" {
                    return Err("save pressed".into());
                }
            }
            Ok(())
        });
        let click = |label: &str| {
            [Action::ClickButton {
                index: 0,
                label: label.into(),
            }]
        };
        assert_eq!(
            explorer
                .replay(build, &click("Save"))
                .unwrap()
                .unwrap()
                .phase,
            Phase::Press
        );
        assert!(explorer.replay(build, &click("Missing")).is_err());
        assert!(
            explorer
                .replay(
                    || {
                        let mut app = build();
                        app.world_mut().spawn((Button, Name::new("Save")));
                        app
                    },
                    &click("Save")
                )
                .is_err()
        );
    }

    #[test]
    fn explorer_finds_and_shrinks_counterexample() {
        let explorer = Explorer::new(1)
            .with_steps(10)
            .with_replay_checks(3)
            .with_invariant("all_ui", invariants::check_all)
            .with_invariant("counter_below_3", |world| {
                let n = world.resource::<Counter>().0;
                if n >= 3 {
                    Err(format!("counter reached {n}"))
                } else {
                    Ok(())
                }
            });

        let build_app = || {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins);
            app.init_resource::<Counter>();
            app.add_systems(Startup, setup_counter_ui);
            app.add_systems(Update, handle_counter);
            app
        };
        // Seed 1 starts with a wait, which shrinking must remove.
        let err = explorer
            .run(build_app)
            .expect_err("explorer must catch counter >= 3");
        assert!(
            err.trace
                .iter()
                .all(|a| matches!(a, Action::ClickButton { .. }))
        );
        let counts = ReplayCounts {
            matched: 3,
            ..Default::default()
        };
        assert_eq!(
            err.replay_checks,
            Some(ReplayChecks {
                original: counts,
                shortened: Some(counts)
            })
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("confirmed.ron");
        err.save(&path).unwrap();
        let saved = Counterexample::load(path).unwrap();
        assert_eq!(saved.replay_checks, err.replay_checks);
        let repeated = explorer.replay(build_app, &saved.trace).unwrap().unwrap();
        assert_eq!(repeated.message, err.message);
        assert_eq!(repeated.phase, Phase::Press);

        assert_eq!(err.invariant, "counter_below_3");
        assert_eq!(
            err.trace.len(),
            3,
            "shrunk trace should be exactly 3 clicks: {err}"
        );
    }
}
