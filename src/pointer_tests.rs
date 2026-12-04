use super::*;
use bevy::{
    camera::{ComputedCameraValues, RenderTargetInfo},
    prelude::*,
};

#[derive(Resource, Default)]
struct Clicks {
    backdrop: u32,
    button: u32,
}

fn modal_app(leaky: bool) -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::transform::TransformPlugin,
        bevy::input::InputPlugin,
        bevy::window::WindowPlugin::default(),
        bevy::asset::AssetPlugin::default(),
        bevy::image::ImagePlugin::default(),
        bevy::mesh::MeshPlugin,
        bevy::camera::CameraPlugin,
        bevy::text::TextPlugin,
        bevy::input_focus::InputFocusPlugin,
        bevy::ui::UiPlugin,
        DefaultPickingPlugins,
    ));
    app.init_asset::<TextureAtlasLayout>();
    app.init_resource::<Clicks>();
    app.world_mut().spawn((
        Camera2d,
        Camera {
            computed: ComputedCameraValues {
                target_info: Some(RenderTargetInfo {
                    physical_size: UVec2::splat(128),
                    scale_factor: 1.,
                }),
                ..default()
            },
            ..default()
        },
    ));
    let node = Node {
        position_type: PositionType::Absolute,
        width: px(100),
        height: px(100),
        ..default()
    };
    app.world_mut()
        .spawn((Button, node.clone()))
        .observe(|_: On<Pointer<Click>>, mut clicks: ResMut<Clicks>| clicks.button += 1);
    let pickable = if leaky {
        Pickable::IGNORE
    } else {
        Pickable::default()
    };
    app.world_mut()
        .spawn((node, GlobalZIndex(1), pickable))
        .observe(
            |event: On<Pointer<Click>>, mut clicks: ResMut<Clicks>, mut commands: Commands| {
                clicks.backdrop += 1;
                commands.entity(event.entity).despawn();
            },
        );
    app
}

#[test]
fn modal_intercepts_then_dismisses_at_the_same_pixel() {
    let position = UVec2::splat(32);
    let trace = [
        Action::PointerClick { position },
        Action::PointerClick { position },
    ];
    let observed = std::rc::Rc::new(std::cell::Cell::new((0, 0)));
    let last_update = observed.clone();
    let explorer = Explorer::new(1).with_invariant("observe deliveries", move |world| {
        let clicks = world.resource::<Clicks>();
        last_update.set((clicks.backdrop, clicks.button));
        Ok(())
    });
    for (prefix, expected) in [(&trace[..1], (1, 0)), (&trace[..], (1, 1))] {
        assert!(
            explorer
                .replay(|| modal_app(false), prefix)
                .unwrap()
                .is_none()
        );
        assert_eq!(observed.get(), expected);
    }
}

#[test]
fn pass_through_regression_shrinks_and_replays() {
    let position = UVec2::splat(32);
    let explorer = Explorer::new(1).with_invariant("modal intercepts", |world| {
        let clicks = world.resource::<Clicks>();
        if clicks.backdrop == 0 && clicks.button > 0 {
            Err("clicked through modal".into())
        } else {
            Ok(())
        }
    });
    let failure = explorer
        .run_pointer(|| modal_app(true), &[position])
        .unwrap()
        .unwrap();
    assert_eq!(failure.trace, [Action::PointerClick { position }]);
    let replay = explorer
        .replay(|| modal_app(true), &failure.trace)
        .unwrap()
        .unwrap();
    assert_eq!(replay.message, failure.message);
    assert_eq!(replay.phase, Phase::Release);
    assert!(
        explorer
            .replay(|| modal_app(false), &failure.trace)
            .unwrap()
            .is_none()
    );
}
