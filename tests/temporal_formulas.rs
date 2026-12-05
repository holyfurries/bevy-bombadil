use bevy::prelude::*;
use bevy_bombadil::{Action, Explorer, Formula, Phase, Reproduction, Verdict};

#[derive(Resource, Default)]
struct Frame(u32);
fn app() -> App {
    let mut app = App::new();
    app.init_resource::<Frame>()
        .add_systems(Update, |mut frame: ResMut<Frame>| frame.0 += 1);
    app
}
fn frame(n: u32) -> Formula {
    Formula::now(move |w| w.resource::<Frame>().0 == n)
}

#[test]
fn eventually_matches_a_complete_acceptance_receipt_pair() {
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    let step = Duration::from_millis(100);
    let build = || {
        let mut app = app();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(step));
        app
    };
    let ticks = vec![Action::Tick; 5];
    for (receipt_frame, passes) in [(5, true), (2, false), (6, false)] {
        let accepted = Formula::now(|w| matches!(w.resource::<Frame>().0, 2 | 3 | 4));
        let properties = [accepted
            .and(frame(receipt_frame).next())
            .eventually_holds()
            .within(step * 4)
            .always_when("receipt follows acceptance", |w| {
                w.resource::<Frame>().0 == 1
            })];
        let explorer = Explorer::new(42);
        let checked = explorer.checking(&properties);
        // No receipt followed the first acceptance. A later attempt is still live.
        assert!(matches!(
            checked.replay(build, &ticks[..3]).unwrap(),
            Verdict::Pending(_)
        ));
        match checked.replay(build, &ticks).unwrap() {
            Verdict::Passed if passes => (),
            Verdict::Violated(f) if !passes => {
                assert_eq!(f.trace.len(), 4);
                assert!(matches!(
                    checked.reproduce(build, &f).unwrap(),
                    Reproduction::Reproduced
                ));
            }
            other => panic!("unexpected receipt verdict: {other:?}"),
        }
    }
}

#[test]
fn confirmations_use_each_submitted_name_not_the_current_draft() {
    use bevy::time::TimeUpdateStrategy;
    use bevy_bombadil::TemporalProperty;
    use std::time::Duration;
    #[derive(Default, Resource)]
    struct Form {
        frame: u32,
        submitted: bool,
        draft: String,
        confirmation: Option<String>,
    }
    let build = |broken| {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                100,
            )))
            .init_resource::<Form>()
            .add_systems(Update, move |mut form: ResMut<Form>| {
                form.frame += 1;
                form.submitted = matches!(form.frame, 1 | 2);
                match form.frame {
                    1 => form.draft = "Ada".into(),
                    2 => form.draft = "Lin".into(),
                    3 => form.confirmation = Some("Lin".into()),
                    4 => {
                        form.confirmation = Some(if broken {
                            form.draft.clone()
                        } else {
                            "Ada".into()
                        })
                    }
                    _ => (),
                }
            });
        app
    };
    let properties = [TemporalProperty::capture(
        "confirm submitted name",
        |w| {
            let form = w.resource::<Form>();
            form.submitted.then(|| form.draft.clone())
        },
        |submitted| {
            Formula::eventually(move |w| {
                w.resource::<Form>().confirmation.as_ref() == Some(&submitted)
            })
            .within(Duration::from_millis(400))
        },
    )];
    let explorer = Explorer::new(42);
    let checked = explorer.checking(&properties);
    let ticks = vec![Action::Tick; 4];
    for (steps, count) in [(1, 2), (2, 1)] {
        assert!(
            matches!(checked.replay(|| build(false), &ticks[..steps]).unwrap(), Verdict::Pending(p) if p.len() == count)
        );
    }
    assert!(matches!(
        checked.replay(|| build(false), &ticks).unwrap(),
        Verdict::Passed
    ));
    let Verdict::Violated(failure) = checked.replay(|| build(true), &ticks).unwrap() else {
        panic!("confirming only the latest draft must fail")
    };
    assert_eq!(failure.trace, ticks);
    assert!(matches!(
        checked.reproduce(|| build(true), &failure).unwrap(),
        Reproduction::Reproduced
    ));
}

#[test]
fn virtual_time_deadlines_pause_and_include_only_on_time_witnesses() {
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    let build = || {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                100,
            )))
            .init_resource::<Frame>()
            .add_systems(
                Update,
                |mut frame: ResMut<Frame>, mut clock: ResMut<Time<Virtual>>| {
                    frame.0 += 1;
                    match frame.0 {
                        1 => clock.pause(),
                        5 => clock.unpause(),
                        _ => (),
                    }
                },
            );
        app
    };
    let explorer = Explorer::new(1);
    let ticks = vec![Action::Tick; 6];
    for (limit_ms, witness_frame, passes) in [(200, 7, true), (200, 8, false), (150, 7, false)] {
        let properties = [
            Formula::eventually(move |w| w.resource::<Frame>().0 == witness_frame)
                .or(Formula::eventually(|_| false))
                .within(Duration::from_millis(limit_ms))
                .always_when("resolved in time", |w| w.resource::<Frame>().0 == 1),
        ];
        let checked = explorer.checking(&properties);
        assert!(
            matches!(checked.replay(build, &ticks[..5]).unwrap(), Verdict::Pending(p) if p.len() == 1 && p[0].updates_remaining.is_none())
        );
        match checked.replay(build, &ticks).unwrap() {
            Verdict::Passed if passes => (),
            Verdict::Violated(failure) if !passes => {
                assert_eq!(failure.trace, ticks);
                assert!(matches!(
                    checked.reproduce(build, &failure).unwrap(),
                    Reproduction::Reproduced
                ));
            }
            other => panic!("unexpected deadline verdict: {other:?}"),
        }
    }
}

#[test]
fn nested_next_checks_overlap_and_replay_on_fresh_monitors() {
    let properties = [frame(3)
        .next()
        .next()
        .always_when("third frame", |w| w.resource::<Frame>().0 <= 2)];
    let explorer = Explorer::new(2);
    let checked = explorer.checking(&properties);
    let ticks = vec![Action::Tick; 3];
    for (length, expected) in [(0, vec![2]), (1, vec![1, 2]), (2, vec![1])] {
        let Verdict::Pending(obligations) = checked.replay(app, &ticks[..length]).unwrap() else {
            panic!("expected pending at {length}")
        };
        assert_eq!(
            obligations
                .iter()
                .map(|p| p.updates_remaining.unwrap())
                .collect::<Vec<_>>(),
            expected
        );
    }
    let Verdict::Violated(failure) = checked.replay(app, &ticks).unwrap() else {
        panic!("the second obligation must fail")
    };
    assert_eq!(failure.phase, Phase::Tick);
    assert_eq!(failure.trace, ticks);
    assert!(matches!(
        checked.reproduce(app, &failure).unwrap(),
        Reproduction::Reproduced
    ));
}

#[test]
fn eventual_obligations_wait_share_a_witness_and_rearm() {
    let explorer = Explorer::new(42);
    let properties = [Formula::eventually(|w| w.resource::<Frame>().0 == 65).always("ready")];
    let checked = explorer.checking(&properties);
    let ticks = vec![Action::Tick; 65];
    for length in [0, 63, 65] {
        assert!(
            matches!(checked.replay(app, &ticks[..length]).unwrap(), Verdict::Pending(p) if p.len() == 1 && p[0].updates_remaining.is_none())
        );
    }
    assert!(matches!(
        checked.replay(app, &ticks[..64]).unwrap(),
        Verdict::Passed
    ));
}

#[test]
fn eventual_witness_cannot_satisfy_next_early_or_hide_a_false_conjunct() {
    let start = |w: &World| w.resource::<Frame>().0 == 1;
    let properties = [Formula::eventually(start)
        .next()
        .and(frame(3).next().next())
        .always_when("later witness", start)];
    let explorer = Explorer::new(1);
    assert!(
        matches!(explorer.checking(&properties).replay(app, &[Action::Tick, Action::Tick]).unwrap(), Verdict::Pending(p) if p.len() == 1 && p[0].updates_remaining == None)
    );
    let properties = [Formula::eventually(|_| false)
        .and(frame(9).next())
        .always_when("must advance", start)];
    assert!(
        matches!(explorer.checking(&properties).replay(app, &[Action::Tick]).unwrap(), Verdict::Violated(f) if f.phase == Phase::Tick)
    );
}

#[test]
fn implication_starts_the_indicator_deadline_at_the_edit() {
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;
    let step = Duration::from_millis(100);
    let build = || {
        let mut app = app();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(step));
        app
    };
    let explorer = Explorer::new(42);
    let ticks = [Action::Tick, Action::Tick, Action::Tick];
    for (dirty, indicator_frame, should_pass) in [
        (false, 9, true),
        (true, 1, true),
        (true, 3, true),
        (true, 4, false),
    ] {
        let properties = [Formula::now(move |_| dirty)
            .next()
            .implies(
                Formula::eventually(move |w| w.resource::<Frame>().0 == indicator_frame)
                    .within(step * 2),
            )
            .always_when("persistent edit shows save indicator", |w| {
                w.resource::<Frame>().0 == 1
            })];
        let checked = explorer.checking(&properties);
        let startup = checked.replay(build, &[]).unwrap();
        if indicator_frame == 1 {
            assert!(matches!(startup, Verdict::Passed));
        } else {
            assert!(matches!(startup, Verdict::Pending(_)));
        }
        if !dirty {
            assert!(matches!(
                checked.replay(build, &ticks[..1]).unwrap(),
                Verdict::Passed
            ));
        }
        match checked.replay(build, &ticks).unwrap() {
            Verdict::Passed if should_pass => (),
            Verdict::Violated(f) if !should_pass => {
                assert_eq!(f.trace.len(), 2);
                assert!(matches!(
                    checked.reproduce(build, &f).unwrap(),
                    Reproduction::Reproduced
                ));
            }
            other => panic!("unexpected implication verdict: {other:?}"),
        }
    }
}

#[test]
fn negated_future_stays_pending_until_its_witness() {
    let properties =
        [(!Formula::eventually(|w| w.resource::<Frame>().0 == 4)).always("no witness")];
    let explorer = Explorer::new(7);
    let checked = explorer.checking(&properties);
    let ticks = [Action::Tick, Action::Tick, Action::Tick];
    assert!(
        matches!(checked.replay(app, &ticks[..2]).unwrap(), Verdict::Pending(p) if p.len() == 1 && p[0].updates_remaining.is_none())
    );
    assert!(
        matches!(checked.replay(app, &ticks).unwrap(), Verdict::Violated(f) if f.trace == ticks)
    );
}

#[test]
fn startup_baseline_belongs_to_each_trial_and_catches_a_transient_change() {
    use bevy_bombadil::TemporalProperty;
    use std::cell::Cell;
    let bindings = std::rc::Rc::new(Cell::new(0));
    let seen = bindings.clone();
    #[derive(Resource)]
    struct Notifications(u32);
    let build = |initial: u32, drift: bool| {
        let mut app = App::new();
        app.insert_resource(Notifications(0))
            .init_resource::<Frame>()
            .add_systems(Startup, move |mut n: ResMut<Notifications>| n.0 = initial)
            .add_systems(
                Update,
                move |mut n: ResMut<Notifications>, mut frame: ResMut<Frame>| {
                    frame.0 += 1;
                    n.0 = initial + u32::from(drift && frame.0 == 3);
                },
            );
        app
    };
    let stable =
        TemporalProperty::always_from_start("notification count stays constant", move |world| {
            seen.set(seen.get() + 1);
            let initial = world.resource::<Notifications>().0;
            Formula::now(move |w| w.resource::<Notifications>().0 == initial)
        });
    let properties = [stable];
    let explorer = Explorer::new(17);
    let checked = explorer.checking(&properties);
    let ticks = vec![Action::Tick; 4];
    for initial in [2, 7] {
        assert!(matches!(
            checked.replay(|| build(initial, false), &ticks).unwrap(),
            Verdict::Passed
        ));
    }
    let Verdict::Violated(failure) = checked.replay(|| build(7, true), &ticks).unwrap() else {
        panic!("missed transient drift")
    };
    assert_eq!(failure.trace, ticks[..2]);
    assert!(matches!(
        checked.reproduce(|| build(7, true), &failure).unwrap(),
        Reproduction::Reproduced
    ));
    assert_eq!(bindings.get(), 4);

    let future = [TemporalProperty::always_from_start(
        "exceeds baseline",
        |world| {
            let initial = world.resource::<Notifications>().0;
            Formula::eventually(move |w| w.resource::<Notifications>().0 > initial)
        },
    )];
    assert!(
        matches!(explorer.checking(&future).replay(|| build(2, true), &[]).unwrap(), Verdict::Pending(p) if p.len() == 1)
    );
    assert!(matches!(
        explorer
            .checking(&future)
            .replay(|| build(2, true), &ticks[..2])
            .unwrap(),
        Verdict::Passed
    ));
}

#[test]
fn boolean_composition_resolves_as_soon_as_the_result_is_known() {
    let explorer = Explorer::new(0);
    let start = |w: &World| w.resource::<Frame>().0 == 1;
    let properties = [frame(9).next().or(frame(1)).always_when("or", start)];
    assert!(matches!(
        explorer.checking(&properties).replay(app, &[]).unwrap(),
        Verdict::Passed
    ));
    let properties = [frame(2).next().and(frame(9)).always("and")];
    assert!(
        matches!(explorer.checking(&properties).replay(app, &[]).unwrap(), Verdict::Violated(f) if f.phase == Phase::Startup)
    );
    let properties = [frame(2)
        .next()
        .and(frame(3).next().next())
        .or(frame(9))
        .always_when("sequence", start)];
    let checked = explorer.checking(&properties);
    assert!(
        matches!(checked.replay(app, &[Action::Tick]).unwrap(), Verdict::Pending(p) if p[0].updates_remaining == Some(1))
    );
    assert!(matches!(
        checked.replay(app, &[Action::Tick, Action::Tick]).unwrap(),
        Verdict::Passed
    ));
}
