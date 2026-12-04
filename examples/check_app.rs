use bevy::input::keyboard::Key;
use bevy::{input::InputPlugin, prelude::*, window::WindowPlugin};
use bevy_bombadil::{Action, Explorer};

// The toy app below deliberately forgets to wrap its selection.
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
    let failure = failure.ok_or("expected to discover the out-of-range selection")?;
    println!("{failure}");
    let directory = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = directory.path().join("selection.ron");
    failure.save(&path).map_err(|e| e.to_string())?;
    let saved = bevy_bombadil::Counterexample::load(path).map_err(|e| e.to_string())?;
    if !matches!(
        explorer.checking(&[]).reproduce(build_app, &saved)?,
        bevy_bombadil::Reproduction::Reproduced
    ) {
        return Err("the saved trace did not reproduce the failure".into());
    }
    println!("Reproduced on a fresh app from the saved trace.");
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
                    selected.0 += 1;
                }
                if keys.just_pressed(KeyCode::Escape) {
                    selected.0 = 0;
                }
            },
        );
    app
}
