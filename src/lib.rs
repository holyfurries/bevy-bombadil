pub mod explorer;
pub mod invariants;

pub use explorer::{Action, Counterexample, Explorer};

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ui_widgets::Button;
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

    fn handle_counter(
        mut counter: ResMut<Counter>,
        q: Query<(), (With<bevy::ui::Pressed>, With<DangerButton>)>,
    ) {
        for &i in &q {
            if i == Interaction::Pressed {
                counter.0 += 1;
            }
        }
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

        let err = explorer
            .run(|| {
                let mut app = App::new();
                app.add_plugins(MinimalPlugins);
                app.init_resource::<Counter>();
                app.add_systems(Startup, setup_counter_ui);
                app.add_systems(Update, handle_counter);
                app
            })
            .expect_err("explorer must catch counter >= 3");

        assert_eq!(err.invariant, "counter_below_3");
        assert_eq!(
            err.trace.len(),
            3,
            "shrunk trace should be exactly 3 clicks: {err}"
        );
    }
}
