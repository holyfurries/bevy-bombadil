use bevy::input::keyboard::Key;
use bevy::{input::InputPlugin, prelude::*, window::WindowPlugin};
use bevy_bombadil::{Action, Explorer};

// A headless consumer. No renderer, UI nodes, asset server, or game-specific types.
fn main() -> Result<(), String> {
    let explorer =
        Explorer::new(42)
            .with_steps(64)
            .with_invariant("selection stays in range", |world| {
                let index = world.resource::<Selection>().0;
                if index < ITEM_COUNT {
                    Ok(())
                } else {
                    Err(format!("invalid selection: {index}"))
                }
            });
    let failure = explorer.run_with(build_app, |_, actions| {
        actions.extend(
            [(KeyCode::Tab, Key::Tab), (KeyCode::Escape, Key::Escape)].map(
                |(key_code, logical_key)| Action::KeyPress {
                    key_code,
                    logical_key,
                },
            ),
        );
        Ok(())
    })?;
    if let Some(failure) = failure {
        return Err(failure.to_string());
    }
    println!("selection stayed in range for 64 steps (seed 42)");
    Ok(())
}

const ITEM_COUNT: u32 = 3;

#[derive(Default, Resource)]
struct Selection(u32);

fn build_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, InputPlugin, WindowPlugin::default()))
        .init_resource::<Selection>()
        .add_systems(
            Update,
            |keys: Res<ButtonInput<KeyCode>>, mut selected: ResMut<Selection>| {
                if keys.just_pressed(KeyCode::Tab) {
                    selected.0 = (selected.0 + 1) % ITEM_COUNT;
                }
                if keys.just_pressed(KeyCode::Escape) {
                    selected.0 = 0;
                }
            },
        );
    app
}
