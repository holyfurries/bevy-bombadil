//! Read-only observations for inspecting a concrete replay, not checking properties.

use crate::{Action, CheckedExplorer, Phase, Verdict};
use bevy::prelude::{App, World};
#[cfg(feature = "ui")]
use bevy::{
    input::{ButtonState, keyboard::KeyboardInput},
    input_focus::{FocusedInput, InputFocus},
    picking::pointer::PointerId,
    prelude::{Entity, EntityEvent, Has, Name, On, PointerClick, Query, ResMut, Resource, Window},
};
use std::fmt::Display;
#[cfg(feature = "ui")]
use std::fmt::Write;

/// Changes are compared by displayed value. Supply a small, deterministic projection.
pub struct Observation<'a> {
    name: &'a str,
    read: Box<dyn Fn(&World) -> String + 'a>,
}

impl<'a> Observation<'a> {
    pub fn new<T: Display>(name: &'a str, read: impl Fn(&World) -> T + 'a) -> Self {
        Self {
            name,
            read: Box::new(move |world| read(world).to_string()),
        }
    }
}

#[derive(Debug)]
pub struct Inspection {
    /// One line per completed update, including the failing update, if any.
    pub timeline: String,
    /// Identical to replay. If an input diverges, the completed prefix is still available.
    pub outcome: Result<Verdict, String>,
}

impl CheckedExplorer<'_> {
    /// Replay without a generator. Sample after each update, before properties are
    /// checked. Startup shows every value. Later lines show only changes, in the
    /// order observations were supplied. Action steps are numbered starting at one.
    pub fn inspect(
        &self,
        build_app: impl Fn() -> App,
        trace: &[Action],
        observations: &[Observation<'_>],
    ) -> Inspection {
        let mut timeline = String::new();
        let recorder = Recorder::new(observations, &mut timeline);
        let outcome = self.replay_recording(build_app, trace, Some(recorder));
        Inspection { timeline, outcome }
    }

    /// Inspect original focused keyboard event targets and focus after each update.
    /// Does not install focus dispatch: apps that poll key state still work as usual.
    #[cfg(feature = "ui")]
    pub fn inspect_keys(
        &self,
        build_app: impl Fn() -> App,
        trace: &[Action],
        observations: &[Observation<'_>],
    ) -> Inspection {
        self.inspect(
            || {
                let mut app = build_app();
                app.init_resource::<KeyDeliveries>()
                    .add_observer(record_key);
                app
            },
            trace,
            observations,
        )
    }

    /// Inspect mouse `PointerClick` delivery as well as named observations. Capture
    /// the original target at dispatch, before deferred despawns. A click target
    /// is not evidence that the app handled the click.
    #[cfg(feature = "ui")]
    pub fn inspect_clicks(
        &self,
        build_app: impl Fn() -> App,
        trace: &[Action],
        observations: &[Observation<'_>],
    ) -> Inspection {
        self.inspect(
            || {
                let mut app = build_app();
                app.init_resource::<ClickDeliveries>()
                    .add_observer(record_click);
                app
            },
            trace,
            observations,
        )
    }
}

#[cfg(feature = "ui")]
#[derive(Resource, Default)]
struct ClickDeliveries(String);

#[cfg(feature = "ui")]
fn record_click(
    event: On<PointerClick>,
    targets: Query<(Option<&Name>, Has<Window>)>,
    mut deliveries: ResMut<ClickDeliveries>,
) {
    let target = event.original_event_target();
    if event.pointer.id != PointerId::Mouse || event.event_target() != target {
        return;
    }
    write!(deliveries.0, " | click({:?}) -> ", event.button).expect("writing to String");
    write_target(
        &mut deliveries.0,
        target,
        targets.get(target).unwrap_or_default(),
    );
}

#[cfg(feature = "ui")]
#[derive(Default, Resource)]
struct KeyDeliveries(String);

#[cfg(feature = "ui")]
fn record_key(
    event: On<FocusedInput<KeyboardInput>>,
    targets: Query<(Option<&Name>, Has<Window>)>,
    mut deliveries: ResMut<KeyDeliveries>,
) {
    let target = event.original_event_target();
    if event.event_target() != target {
        return;
    }
    write!(
        deliveries.0,
        " | focused key({:?}, {:?}) -> ",
        event.input.key_code, event.input.state
    )
    .expect("writing to String");
    write_target(
        &mut deliveries.0,
        target,
        targets.get(target).unwrap_or_default(),
    );
}

#[cfg(feature = "ui")]
fn write_target(line: &mut String, entity: Entity, (name, window): (Option<&Name>, bool)) {
    if let Some(name) = name {
        write!(line, "{:?} ", name.as_str()).expect("writing to String");
    } else if window {
        line.push_str("window ");
    }
    write!(line, "[{entity:?}]").expect("writing to String");
}

enum Destination<'a> {
    Timeline(&'a mut String),
    Discovery {
        seed: u64,
        states: &'a mut Vec<crate::evidence::State>,
    },
}

pub(crate) struct Recorder<'a> {
    observations: &'a [Observation<'a>],
    previous: Vec<String>,
    destination: Destination<'a>,
}

impl<'a> Recorder<'a> {
    pub(crate) fn new(observations: &'a [Observation<'a>], timeline: &'a mut String) -> Self {
        Self {
            observations,
            previous: Vec::new(),
            destination: Destination::Timeline(timeline),
        }
    }
    pub(crate) fn discovery(
        observations: &'a [Observation<'a>],
        seed: u64,
        states: &'a mut Vec<crate::evidence::State>,
    ) -> Self {
        Self {
            observations,
            previous: Vec::new(),
            destination: Destination::Discovery { seed, states },
        }
    }

    pub(crate) fn flush(
        &mut self,
        report: &mut crate::evidence::DiscoveryReport<'_>,
        failure: Option<&crate::Counterexample>,
    ) -> std::io::Result<()> {
        let Destination::Discovery { states, .. } = &mut self.destination else {
            unreachable!("discovery recorder required")
        };
        report.flush(states, failure)
    }

    pub(crate) fn sample(&mut self, world: &mut World, phase: Phase, trace: &[Action]) {
        let mut changes = Vec::new();
        for (index, observation) in self.observations.iter().enumerate() {
            let value = (observation.read)(world);
            let previous = match self.previous.get_mut(index) {
                Some(old) if *old == value => continue,
                Some(old) => Some(std::mem::replace(old, value.clone())),
                None => {
                    self.previous.push(value.clone());
                    None
                }
            };
            changes.push(crate::evidence::Change {
                name: observation.name.to_owned(),
                previous,
                value,
            });
        }
        let seed = match self.destination {
            Destination::Discovery { seed, .. } => seed,
            Destination::Timeline(_) => 0,
        };
        let state = crate::evidence::State {
            seed,
            step: trace.len(),
            phase,
            action: trace.last().cloned(),
            changes,
            violation: None,
        };
        let timeline = match &mut self.destination {
            Destination::Discovery { states, .. } => {
                states.push(state);
                return;
            }
            Destination::Timeline(timeline) => &mut **timeline,
        };
        state.line(timeline);
        #[cfg(feature = "ui")]
        if let Some(mut deliveries) = world.get_resource_mut::<ClickDeliveries>() {
            if deliveries.0.is_empty()
                && phase == Phase::Release
                && matches!(
                    trace.last(),
                    Some(
                        Action::PointerClick { .. }
                            | Action::MouseEdge {
                                state: ButtonState::Released,
                                ..
                            }
                    )
                )
            {
                timeline.push_str(" | click: none");
            } else {
                timeline.push_str(&deliveries.0);
            }
            deliveries.0.clear();
        }
        #[cfg(feature = "ui")]
        if let Some(mut deliveries) = world.get_resource_mut::<KeyDeliveries>() {
            if deliveries.0.is_empty()
                && matches!(
                    trace.last(),
                    Some(Action::KeyPress { .. } | Action::KeyEdge { .. })
                )
            {
                timeline.push_str(" | focused key: none observed");
            } else {
                timeline.push_str(&deliveries.0);
            }
            deliveries.0.clear();
            timeline.push_str(" | focus after: ");
            match world.get_resource::<InputFocus>().map(InputFocus::get) {
                None => timeline.push_str("unavailable"),
                Some(None) => timeline.push_str("none"),
                Some(Some(entity)) => write_target(
                    timeline,
                    entity,
                    (
                        world.get::<Name>(entity),
                        world.get::<Window>(entity).is_some(),
                    ),
                ),
            }
        }
        timeline.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Explorer;
    use bevy::prelude::*;

    #[cfg(feature = "ui")]
    #[test]
    fn polling_a_key_does_not_require_a_focused_event() {
        use bevy::input::{InputPlugin, keyboard::Key};
        use bevy::window::WindowPlugin;
        let trace = [Action::KeyPress {
            key_code: KeyCode::Enter,
            logical_key: Key::Enter,
        }];
        let report = Explorer::new(0).checking(&[]).inspect_keys(
            || {
                let mut app = App::new();
                app.add_plugins((MinimalPlugins, InputPlugin, WindowPlugin::default()));
                app
            },
            &trace,
            &[Observation::new("held", |world| {
                world
                    .resource::<ButtonInput<KeyCode>>()
                    .pressed(KeyCode::Enter)
            })],
        );
        assert!(matches!(report.outcome, Ok(Verdict::Passed)));
        assert!(report.timeline.contains(
            "Press | held: false -> true | focused key: none observed | focus after: unavailable"
        ));
        assert!(report.timeline.contains(
            "Release | held: true -> false | focused key: none observed | focus after: unavailable"
        ));
    }

    #[test]
    fn timeline_keeps_the_failing_update_and_the_prefix_before_divergence() {
        #[derive(Resource, Default)]
        struct Count(u32);
        let build = || {
            let mut app = App::new();
            app.init_resource::<Count>()
                .add_systems(Update, |mut count: ResMut<Count>| count.0 += 1);
            app
        };
        let explorer = Explorer::new(1).with_invariant("below three", |w| {
            if w.resource::<Count>().0 >= 3 {
                Err("limit reached".into())
            } else {
                Ok(())
            }
        });
        let checked = explorer.checking(&[]);
        let observations = [
            Observation::new("count", |w| w.resource::<Count>().0),
            Observation::new("status", |_| "running"),
        ];
        let report = checked.inspect(
            build,
            &[Action::Tick, Action::Tick, Action::Tick],
            &observations,
        );
        assert_eq!(
            report.timeline,
            "Startup | count: 1 | status: running\n1 Tick Tick | count: 1 -> 2\n2 Tick Tick | count: 2 -> 3\n"
        );
        assert!(
            matches!(report.outcome, Ok(Verdict::Violated(failure)) if failure.invariant == "below three" && failure.trace.len() == 2)
        );
        let missing = Action::ClickButton {
            index: 0,
            label: "missing".into(),
        };
        let report = checked.inspect(build, &[missing], &observations);
        assert_eq!(report.timeline, "Startup | count: 1 | status: running\n");
        let err = report.outcome.unwrap_err();
        #[cfg(feature = "ui")]
        assert!(err.contains("missing button"));
        #[cfg(not(feature = "ui"))]
        assert!(err.contains("requires the `ui` feature"));
    }
}
