//! Read-only observations for inspecting a concrete replay, not checking properties.

use crate::{Action, CheckedExplorer, Phase, Verdict};
use bevy::prelude::{App, World};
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
}

pub(crate) struct Recorder<'a> {
    observations: &'a [Observation<'a>],
    previous: Vec<String>,
    timeline: &'a mut String,
}

impl Recorder<'_> {
    pub(crate) fn sample(&mut self, world: &World, phase: Phase, trace: &[Action]) {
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
