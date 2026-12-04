//! Read-only observations for inspecting a concrete replay, not checking properties.

use crate::{Action, CheckedExplorer, Phase, Verdict};
use bevy::{
    input::ButtonState,
    picking::pointer::PointerId,
    prelude::{
        App, EntityEvent, Has, Name, On, PointerClick, Query, ResMut, Resource, Window, World,
    },
};
use std::fmt::{Display, Write};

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
        let recorder = Recorder {
            observations,
            previous: Vec::with_capacity(observations.len()),
            timeline: &mut timeline,
        };
        let outcome = self.replay_recording(build_app, trace, Some(recorder));
        Inspection { timeline, outcome }
    }

    /// Inspect mouse `PointerClick` delivery as well as named observations. Capture
    /// the original target at dispatch, before deferred despawns. A click target
    /// is not evidence that the app handled the click.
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

#[derive(Resource, Default)]
struct ClickDeliveries(String);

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
    match targets.get(target) {
        Ok((Some(name), _)) => {
            write!(deliveries.0, "{:?} ", name.as_str()).expect("writing to String")
        }
        Ok((None, true)) => deliveries.0.push_str("window "),
        _ => (),
    }
    write!(deliveries.0, "[{target:?}]").expect("writing to String");
}

pub(crate) struct Recorder<'a> {
    observations: &'a [Observation<'a>],
    previous: Vec<String>,
    timeline: &'a mut String,
}

impl Recorder<'_> {
    pub(crate) fn sample(&mut self, world: &mut World, phase: Phase, trace: &[Action]) {
        if let Some(action) = trace.last() {
            write!(self.timeline, "{} {action} {phase:?}", trace.len()).expect("writing to String");
        } else {
            self.timeline.push_str("Startup");
        }
        for (index, observation) in self.observations.iter().enumerate() {
            let value = (observation.read)(world);
            let name = observation.name.escape_debug();
            match self.previous.get_mut(index) {
                Some(old) if *old == value => (),
                Some(old) => {
                    write!(
                        self.timeline,
                        " | {name}: {} -> {}",
                        old.escape_debug(),
                        value.escape_debug()
                    )
                    .expect("writing to String");
                    *old = value;
                }
                None => {
                    write!(self.timeline, " | {name}: {}", value.escape_debug())
                        .expect("writing to String");
                    self.previous.push(value);
                }
            }
        }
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
                self.timeline.push_str(" | click: none");
            } else {
                self.timeline.push_str(&deliveries.0);
            }
            deliveries.0.clear();
        }
        self.timeline.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Explorer;
    use bevy::prelude::*;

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
        assert!(report.outcome.unwrap_err().contains("missing button"));
    }
}
