use super::*;
use bevy::ui_widgets::Button;
use bevy::{
    camera::{ComputedCameraValues, RenderTargetInfo},
    prelude::*,
};

#[derive(Resource, Default)]
struct Clicks {
    backdrop: u32,
    button: u32,
}

fn ui_app() -> App {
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
    app
}

fn modal_app(leaky: bool) -> App {
    let mut app = ui_app();
    let node = Node {
        position_type: PositionType::Absolute,
        width: px(100),
        height: px(100),
        ..default()
    };
    let panel = app
        .world_mut()
        .spawn((Name::new("Panel"), node.clone(), Pickable::IGNORE))
        .id();
    app.world_mut()
        .spawn((ChildOf(panel), Name::new("Resume"), Button, node.clone()))
        .observe(|_: On<PointerClick>, mut clicks: ResMut<Clicks>| clicks.button += 1);
    let pickable = if leaky {
        Pickable::IGNORE
    } else {
        Pickable::default()
    };
    app.world_mut()
        .spawn((
            ChildOf(panel),
            Name::new("Backdrop"),
            node,
            GlobalZIndex(1),
            pickable,
        ))
        .observe(
            |event: On<PointerClick>, mut clicks: ResMut<Clicks>, mut commands: Commands| {
                clicks.backdrop += 1;
                commands.entity(event.event_target()).despawn();
            },
        );
    app
}

fn settings_app() -> App {
    let mut app = ui_app();
    let world = app.world_mut();
    let mut camera = world.query::<&mut Camera>().single_mut(world).unwrap();
    camera.computed.target_info.as_mut().unwrap().scale_factor = 2.;
    camera.viewport = Some(bevy::camera::Viewport {
        physical_position: UVec2::new(8, 4),
        physical_size: UVec2::splat(112),
        ..default()
    });
    let button = Node {
        position_type: PositionType::Absolute,
        width: px(16),
        height: px(16),
        ..default()
    };
    world
        .spawn((Button, Name::new("Open settings"), button.clone()))
        .observe(move |click: On<PointerClick>, mut commands: Commands| {
            commands.entity(click.event_target()).despawn();
            commands
                .spawn((
                    Button,
                    Name::new("Apply"),
                    Node {
                        left: px(32),
                        ..button.clone()
                    },
                ))
                .observe(
                    |click: On<PointerClick>,
                     mut clicks: ResMut<Clicks>,
                     mut commands: Commands| {
                        commands.entity(click.event_target()).despawn();
                        clicks.button += 1
                    },
                );
        });
    app
}

#[test]
fn weighted_campaign_keeps_keyboard_choices_independent_of_pointer_count() {
    use bevy::input::keyboard::Key;
    let campaign = |pointer_count: u32, pointer_weight: u32| {
        let collected = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Vec<bool>>::new()));
        let observed = collected.clone();
        let explorer =
            Explorer::new(10)
                .with_steps(16)
                .with_invariant("record inputs", move |world| {
                    let mut runs = observed.borrow_mut();
                    let inputs = runs.last_mut().unwrap();
                    if world
                        .resource::<ButtonInput<MouseButton>>()
                        .just_pressed(MouseButton::Left)
                    {
                        inputs.push(false);
                    }
                    if world
                        .resource::<ButtonInput<KeyCode>>()
                        .just_pressed(KeyCode::Enter)
                    {
                        inputs.push(true);
                    }
                    Ok(())
                });
        let dir = tempfile::tempdir().unwrap();
        let report = explorer
            .checking(&[])
            .campaign_weighted(
                4,
                dir.path(),
                || {
                    collected.borrow_mut().push(Vec::new());
                    ui_app()
                },
                |_, groups| {
                    groups.offer(
                        pointer_weight,
                        (0..pointer_count).map(|x| Action::PointerClick {
                            position: UVec2::new(x, 10),
                        }),
                    );
                    groups.offer(
                        1,
                        [Action::KeyPress {
                            key_code: KeyCode::Enter,
                            logical_key: Key::Enter,
                        }],
                    );
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(report.passed, [10, 11, 12, 13]);
        collected.take()
    };
    let one = campaign(1, 1);
    assert_eq!(one, campaign(100, 1));
    assert!(
        one.iter()
            .all(|seed| seed.len() == 16 && seed.contains(&true) && seed.contains(&false))
    );
    assert!(
        campaign(1, u32::MAX)
            .iter()
            .flatten()
            .all(|keyboard| !keyboard)
    );
}

#[test]
fn weighted_empty_step_waits_and_failure_replays_without_groups() {
    use bevy::input::keyboard::Key;
    let explorer = Explorer::new(42)
        .with_steps(2)
        .with_invariant("no activation", |world| {
            if world
                .resource::<ButtonInput<KeyCode>>()
                .just_pressed(KeyCode::Enter)
            {
                Err("activated".into())
            } else {
                Ok(())
            }
        });
    let checked = explorer.checking(&[]);
    let directory = tempfile::tempdir().unwrap();
    let key = Action::KeyPress {
        key_code: KeyCode::Enter,
        logical_key: Key::Enter,
    };
    let report = checked
        .campaign_weighted(1, directory.path(), ui_app, |world, groups| {
            groups.offer(u32::MAX, []);
            groups.offer(
                0,
                [Action::ClickButton {
                    index: 0,
                    label: "missing".into(),
                }],
            );
            if world.resource::<bevy::diagnostic::FrameCount>().0 >= 2 {
                groups.offer(1, [key.clone()]);
            }
            Ok(())
        })
        .unwrap();
    let [failure] = report.violations.as_slice() else {
        panic!("expected a failure after the mandatory wait")
    };
    let saved = Counterexample::load(&failure.path).unwrap();
    assert_eq!(saved.trace, [key]);
    assert!(matches!(
        checked.reproduce(ui_app, &saved).unwrap(),
        Reproduction::Reproduced
    ));
}

#[test]
fn secondary_mouse_drag_replays_through_window_input_and_picking() {
    use bevy::input::ButtonState;
    #[derive(Resource, Default)]
    struct Drag {
        moved: Vec2,
        ended: Option<Vec2>,
    }
    let build = || {
        let mut app = ui_app();
        app.init_resource::<Drag>();
        app.world_mut()
            .spawn(Node {
                width: px(40),
                height: px(40),
                ..default()
            })
            .observe(|e: On<PointerDrag>, mut drag: ResMut<Drag>| {
                assert_eq!(e.button, PointerButton::Secondary);
                drag.moved += e.delta;
            })
            .observe(|e: On<PointerDragEnd>, mut drag: ResMut<Drag>| {
                drag.ended = Some(e.distance);
            });
        app
    };
    let explorer = Explorer::new(0).with_invariant("drag distance", |world| {
        let drag = world.resource::<Drag>();
        if let Some(distance) = drag.ended {
            assert_eq!(drag.moved, distance);
            return Err(format!("ended at {distance}"));
        }
        Ok(())
    });
    let edge = |state| Action::MouseEdge {
        button: MouseButton::Right,
        state,
    };
    let at = |x| Action::MouseMove {
        position: UVec2::new(x, 10),
    };
    let trace = [
        at(10),
        edge(ButtonState::Pressed),
        Action::Tick,
        at(25),
        at(65),
        edge(ButtonState::Released),
    ];
    let checked = explorer.checking(&[]);
    let report = checked.inspect(
        build,
        &trace,
        &[Observation::new("held", |w| {
            w.resource::<ButtonInput<MouseButton>>()
                .pressed(MouseButton::Right)
        })],
    );
    let changes: Vec<_> = report
        .timeline
        .lines()
        .filter_map(|s| s.split_once(" | ").map(|(_, v)| v))
        .collect();
    assert_eq!(
        changes,
        ["held: false", "held: false -> true", "held: true -> false"]
    );
    let Ok(Verdict::Violated(failure)) = report.outcome else {
        panic!("missing drag end")
    };
    assert_eq!(failure.phase, Phase::Release);
    assert_eq!(failure.message, format!("ended at {}", Vec2::new(55., 0.)));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("drag.ron");
    failure.save(&path).unwrap();
    assert!(matches!(
        checked
            .reproduce(build, &Counterexample::load(path).unwrap())
            .unwrap(),
        Reproduction::Reproduced
    ));
}

#[test]
fn held_shift_reverses_tab_navigation() {
    use bevy::{
        input::{ButtonState, keyboard::Key},
        input_focus::{
            InputDispatchPlugin,
            tab_navigation::{TabGroup, TabIndex, TabNavigationPlugin},
        },
    };
    let build = || {
        let mut app = ui_app();
        app.add_plugins((InputDispatchPlugin, TabNavigationPlugin));
        let group = app.world_mut().spawn(TabGroup::new(0)).id();
        for (i, name) in ["first", "second", "third"].into_iter().enumerate() {
            app.world_mut()
                .spawn((Button, Name::new(name), TabIndex(i as i32), ChildOf(group)));
        }
        app
    };
    let tab = Action::KeyPress {
        key_code: KeyCode::Tab,
        logical_key: Key::Tab,
    };
    let shift = |state| Action::KeyEdge {
        key_code: KeyCode::ShiftLeft,
        logical_key: Key::Shift,
        state,
    };
    let report = Explorer::new(1).checking(&[]).inspect_keys(
        build,
        &[
            tab.clone(),
            tab.clone(),
            shift(ButtonState::Pressed),
            tab.clone(),
            shift(ButtonState::Released),
            tab,
        ],
        &[],
    );
    assert!(matches!(report.outcome, Ok(Verdict::Passed)));
    for (step, from, to) in [(4, "second", "first"), (6, "first", "second")] {
        let line = report
            .timeline
            .lines()
            .find(|line| line.starts_with(&format!("{step} KeyPress(Tab, Tab) Press ")))
            .unwrap();
        assert!(
            line.contains(&format!("focused key(Tab, Pressed) -> {from:?}")),
            "{line}"
        );
        assert!(line.contains(&format!("focus after: {to:?}")), "{line}");
        assert_eq!(line.matches("focused key(").count(), 1, "{line}");
    }
}

#[test]
fn keyboard_menu_shrinks_to_tab_enter_and_reproduces_from_disk() {
    use bevy::{
        input::{
            ButtonState,
            keyboard::{Key, KeyboardInput},
        },
        input_focus::{
            FocusedInput, InputDispatchPlugin,
            tab_navigation::{TabGroup, TabIndex, TabNavigationPlugin},
        },
    };
    #[derive(Resource, Default)]
    struct Activation {
        settings: bool,
        wrong_command: bool,
    }
    let menu = |broken: bool| {
        let mut app = ui_app();
        app.add_plugins((InputDispatchPlugin, TabNavigationPlugin))
            .init_resource::<Activation>();
        let group = app.world_mut().spawn(TabGroup::new(0)).id();
        for (index, name) in [(0, "Settings"), (1, "Quit")] {
            app.world_mut()
                .spawn((Button, Name::new(name), TabIndex(index), ChildOf(group)))
                .observe(
                    move |event: On<FocusedInput<KeyboardInput>>,
                          mut activation: ResMut<Activation>| {
                        if event.input.key_code == KeyCode::Enter
                            && event.input.state == ButtonState::Pressed
                        {
                            let dispatched = if broken { "Quit" } else { name };
                            activation.settings = dispatched == "Settings";
                            activation.wrong_command = dispatched != name;
                        }
                    },
                );
        }
        app
    };
    let settings_observed = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = settings_observed.clone();
    let explorer =
        Explorer::new(1)
            .with_steps(60)
            .with_invariant("activate focused command", move |world| {
                let activation = world.resource::<Activation>();
                observed.set(activation.settings);
                if activation.wrong_command {
                    Err("Settings dispatched Quit".into())
                } else {
                    Ok(())
                }
            });
    let keys = [
        Action::KeyPress {
            key_code: KeyCode::Tab,
            logical_key: Key::Tab,
        },
        Action::KeyPress {
            key_code: KeyCode::Enter,
            logical_key: Key::Enter,
        },
    ];
    let failure = explorer
        .run_with(
            || menu(true),
            |_, actions| {
                actions.extend_from_slice(&keys);
                Ok(())
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(failure.trace, keys);
    assert_eq!(failure.phase, Phase::Press);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("keyboard.ron");
    failure.save(&path).unwrap();
    assert!(std::fs::read_to_string(&path).unwrap().starts_with("V1("));
    let saved = Counterexample::load(path).unwrap();
    let checked = explorer.checking(&[]);
    assert!(matches!(
        checked.reproduce(|| menu(true), &saved).unwrap(),
        Reproduction::Reproduced
    ));
    assert!(matches!(
        checked.reproduce(|| menu(false), &saved).unwrap(),
        Reproduction::NoViolation { .. }
    ));
    assert!(settings_observed.get());
    for (broken, command) in [(true, "Quit"), (false, "Settings")] {
        let report = checked.inspect_keys(
            || menu(broken),
            &saved.trace,
            &[Observation::new("command", |world| {
                let activation = world.resource::<Activation>();
                if activation.wrong_command {
                    "Quit"
                } else if activation.settings {
                    "Settings"
                } else {
                    "none"
                }
            })],
        );
        let enter = report
            .timeline
            .lines()
            .find(|line| line.starts_with("2 KeyPress(Enter, Enter) Press "))
            .unwrap();
        assert!(
            enter.contains("focused key(Enter, Pressed) -> \"Settings\""),
            "{enter}"
        );
        assert!(
            enter.contains(&format!("command: none -> {command}")),
            "{enter}"
        );
        assert!(matches!(
            (broken, report.outcome),
            (true, Ok(Verdict::Violated(_))) | (false, Ok(Verdict::Passed))
        ));
    }
}

#[test]
fn discovers_settings_then_replays_without_discovery() {
    let explorer = Explorer::new(1).with_invariant("apply succeeds", |world| {
        if world.resource::<Clicks>().button > 0 {
            Err("apply failed".into())
        } else {
            Ok(())
        }
    });
    let failure = explorer
        .run_pointer_with(settings_app, button_centers)
        .unwrap()
        .unwrap();
    assert_eq!(
        failure.trace,
        [
            Action::PointerClick {
                position: UVec2::new(12, 10)
            },
            Action::PointerClick {
                position: UVec2::new(44, 10)
            }
        ]
    );
    let replay = explorer
        .replay(settings_app, &failure.trace)
        .unwrap()
        .unwrap();
    assert_eq!(replay.message, failure.message);
    assert_eq!(replay.phase, Phase::Release);
}

#[test]
fn settings_response_deadline_counts_updates_and_resets_for_replay() {
    #[derive(Default, Resource)]
    struct Save {
        age: Option<u32>,
        confirmed: bool,
    }

    let build = |respond: bool| {
        let mut app = settings_app();
        app.init_resource::<Save>().add_systems(
            Last,
            move |clicks: Res<Clicks>, mut save: ResMut<Save>| {
                if clicks.button != 0 {
                    let age = save.age.map_or(0, |n| n + 1);
                    save.age = Some(age);
                    save.confirmed = respond && age >= 30;
                }
            },
        );
        app
    };
    let properties = [ResponseWithin::new(
        "apply acknowledged",
        30,
        |w| w.resource::<Clicks>().button > 0,
        |w| w.resource::<Save>().confirmed,
    )];
    // Re-enter this fixture in replay-only mode in a fresh test process.
    const TRACE_PATH: &str = "BEVY_BOMBADIL_TEST_SETTINGS_TRACE";
    if let Some(path) = std::env::var_os(TRACE_PATH) {
        let saved = Counterexample::load(path).unwrap();
        assert_eq!(
            (saved.seed, saved.invariant.as_str()),
            (1, "apply acknowledged")
        );
        let explorer = Explorer::new(saved.seed);
        let checked = explorer.checking(&properties);
        assert!(matches!(
            checked.reproduce(|| build(false), &saved).unwrap(),
            Reproduction::Reproduced
        ));
        assert!(
            matches!(checked.reproduce(|| build(true), &saved).unwrap(), Reproduction::NoViolation { pending } if pending.is_empty())
        );
        return;
    }
    let explorer = Explorer::new(1).with_steps(48);
    let checked = explorer.checking(&properties);
    let Verdict::Violated(failure) = checked
        .run_pointer_with(|| build(false), button_centers)
        .unwrap()
    else {
        panic!("stuck save must time out")
    };
    assert_eq!(failure.invariant, "apply acknowledged");
    assert_eq!(failure.trace.len(), 32); // open, apply, thirty waits
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.ron");
    failure.save(&path).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "pointer_tests::settings_response_deadline_counts_updates_and_resets_for_replay",
        ])
        .env(TRACE_PATH, &path)
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && output.contains("1 passed"),
        "{output}\n{}",
        String::from_utf8_lossy(&child.stderr)
    );
    let prefix = &failure.trace[..31];
    assert!(
        matches!(checked.replay(|| build(false), prefix).unwrap(), Verdict::Pending(p) if p == [PendingResponse { property: "apply acknowledged".into(), key: None, updates_remaining: Some(1) }])
    );
    assert!(
        matches!(checked.replay(|| build(false), &failure.trace).unwrap(), Verdict::Violated(replay) if replay.message == failure.message && replay.phase == Phase::Tick)
    );
    // Ten coordinate clicks also advance thirty updates, even with no button there.
    let mut trace = failure.trace[..2].to_vec();
    trace.extend(vec![
        Action::PointerClick {
            position: UVec2::ZERO
        };
        10
    ]);
    assert!(matches!(
        checked.replay(|| build(true), &trace).unwrap(),
        Verdict::Passed
    ));
    assert!(
        matches!(checked.replay(|| build(false), &trace).unwrap(), Verdict::Violated(replay) if replay.phase == Phase::Release)
    );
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
fn inspecting_clicks_names_the_original_target_even_after_despawn() {
    let pixel = Action::PointerClick {
        position: UVec2::splat(32),
    };
    let trace = [pixel.clone(), pixel];
    let explorer = Explorer::new(1);
    let checked = explorer.checking(&[]);
    for (leaky, targets) in [
        (false, ["Backdrop", "Resume"]),
        (true, ["Resume", "Resume"]),
    ] {
        let report = checked.inspect_clicks(|| modal_app(leaky), &trace, &[]);
        assert!(matches!(report.outcome, Ok(Verdict::Passed)));
        assert_eq!(
            report.timeline.matches(" | click(").count(),
            targets.len(),
            "{}",
            report.timeline
        );
        for (index, target) in targets.iter().enumerate() {
            assert!(
                report.timeline.contains(&format!(
                    "{} PointerClick(32, 32) Release | click(Primary) -> {target:?} [",
                    index + 1
                )),
                "{}",
                report.timeline
            );
        }
    }
    assert!(
        !checked
            .inspect(|| modal_app(false), &trace, &[])
            .timeline
            .contains(" | click")
    );
}

#[test]
fn release_away_from_pressed_target_reports_no_click() {
    use bevy::input::ButtonState;
    let edge = |state| Action::MouseEdge {
        button: MouseButton::Left,
        state,
    };
    let trace = [
        Action::MouseMove {
            position: UVec2::splat(32),
        },
        edge(ButtonState::Pressed),
        Action::MouseMove {
            position: UVec2::splat(120),
        },
        edge(ButtonState::Released),
    ];
    let report = Explorer::new(1)
        .checking(&[])
        .inspect_clicks(|| modal_app(false), &trace, &[]);
    assert!(matches!(report.outcome, Ok(Verdict::Passed)));
    assert!(
        report.timeline.ends_with("Release | click: none\n"),
        "{}",
        report.timeline
    );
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
