//! Seeded, in-process tests for Bevy UI. Properties run after every update.
//!
//! [`Explorer::run`] sets `Interaction` directly to test button handlers without
//! layout. To test which node receives a real picking event, use
//! `explorer.run_pointer(build_app, &[UVec2::new(32, 32)])` instead. It explores
//! waits and clicks at the supplied primary-window positions (logical pixels).
//! For state-dependent discovery use `explorer.run_pointer_with(build_app, button_centers)`.
//! A custom generator can call `button_centers(world, positions)?` and then append
//! positions for non-button controls that are available in the current game state.
//! Each coordinate click sends a mouse move, primary press and primary release
//! through Bevy picking on separate updates. Replay uses the recorded coordinates,
//! not entity names or the current center of a button. This exercises picking
//! observers, not OS input or Bevy's separate `ButtonInput<MouseButton>` path.
//!
//! For keyboard or mixed inputs use [`Explorer::run_with`]. For example, a menu
//! generator can append `Action::KeyPress { key: MenuKey::Tab }` and
//! `Action::KeyPress { key: MenuKey::Enter }`. Each sends a Bevy `KeyboardInput`
//! press and release on consecutive updates. The app owns focus and activation.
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
//! let verdict = Explorer::new(1).with_steps(29).checking(&properties).run(|| {
//!     let mut app = App::new();
//!     app.insert_resource(Save { requested: true, acknowledged: false });
//!     app
//! });
//! assert!(matches!(verdict, Verdict::Pending(p) if p[0].updates_remaining == 1));
//! ```

pub mod explorer;
pub mod invariants;
pub mod temporal;
pub mod trace;
pub use temporal::{PendingResponse, ResponseWithin};
pub use trace::Reproduction;

pub use explorer::{
    Action, CheckedExplorer, Counterexample, Explorer, MenuKey, Phase, Verdict, button_centers,
};

#[cfg(test)]
mod pointer_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{prelude::*, ui::FocusPolicy};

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

    fn handle_counter(mut counter: ResMut<Counter>, q: Query<&Interaction, With<DangerButton>>) {
        for &i in &q {
            if i == Interaction::Pressed {
                counter.0 += 1;
            }
        }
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
            for (name, interaction) in world.query::<(&Name, &Interaction)>().iter(world) {
                if name.as_str() == "Save" && *interaction == Interaction::Pressed {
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
        let repeated = explorer.replay(build_app, &err.trace).unwrap().unwrap();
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
