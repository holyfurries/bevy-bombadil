use bevy::prelude::*;
use bevy_bombadil::{
    Action, Counterexample, CustomAction, Explorer, Formula, Observation, Phase, Reproduction,
    ShrinkOutcome, TemporalProperty, Verdict, shrink_parallel_for_property,
};
use std::{cell::Cell, rc::Rc};

#[derive(Resource)]
struct Counter(i32);
const SET: CustomAction<i32> = CustomAction::new("set");
const TRANSITION: &str = "unit transitions";
fn app() -> App {
    let mut app = App::new();
    app.insert_resource(Counter(4));
    app
}
fn spec(reads: Rc<Cell<u32>>) -> (Explorer, Vec<TemporalProperty>, Observation<'static>) {
    let mut explorer = Explorer::new(1);
    let value = explorer.extract(move |w| {
        reads.set(reads.get() + 1);
        w.resource::<Counter>().0
    });
    let display = value.map(&mut explorer, |n| format!("value={n}"));
    explorer
        .register_action(&SET, |w, n| {
            w.resource_mut::<Counter>().0 = n;
            Ok(())
        })
        .unwrap();
    let explorer = explorer.with_invariant("limit", move |w| {
        if *value.current(w) > 6 {
            Err("above six".into())
        } else {
            Ok(())
        }
    });
    let change = |delta| {
        Formula::capture(
            move |w| *value.current(w),
            move |before| Formula::now(move |w| *value.current(w) == before + delta).next(),
        )
    };
    let rule = change(0).or(change(1)).or(change(-1)).always(TRANSITION);
    (
        explorer,
        vec![rule],
        Observation::new("counter", move |w| display.current(w).clone()),
    )
}

#[test]
fn composed_transitions_and_observations_share_one_sample_per_update() {
    let reads = Rc::new(Cell::new(0));
    let (explorer, rules, observation) = spec(reads.clone());
    let checked = explorer.checking(&rules);
    let selected = checked.for_property(TRANSITION).unwrap();
    for end in [4, 5, 3, 7] {
        let report = selected.inspect(
            app,
            &[SET.action(end).unwrap()],
            std::slice::from_ref(&observation),
        );
        assert!(report.timeline.contains("Startup | counter: value=4"));
        if end == 7 {
            assert!(
                matches!(report.outcome.unwrap(), Verdict::Violated(f) if f.invariant == TRANSITION && f.phase == Phase::Custom)
            );
        } else {
            assert!(matches!(report.outcome.unwrap(), Verdict::Pending(_)));
        }
    }
    assert_eq!(reads.get(), 8);
    assert!(matches!(
        selected.replay(app, &[]).unwrap(),
        Verdict::Pending(_)
    ));
}

#[test]
fn named_shrink_reveals_a_masked_violation_and_reproduces_it() {
    let (explorer, rules, _) = spec(Rc::default());
    let checked = explorer.checking(&rules);
    let selected = checked.for_property(TRANSITION).unwrap();
    assert!(checked.for_property("typo").is_err());
    let ambiguous = [Formula::now(|_| true).always("limit")];
    assert!(explorer.checking(&ambiguous).for_property("limit").is_err());
    let Verdict::Violated(first) = checked
        .replay(app, &[Action::Tick, SET.action(7).unwrap()])
        .unwrap()
    else {
        panic!("missing violation")
    };
    assert_eq!(first.invariant, "limit");
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("first.ron");
    first.save(&input).unwrap();
    let absent_rules = [Formula::now(|_| true).always("absent")];
    let unused = dir.path().join("unused.ron");
    assert!(matches!(
        explorer
            .checking(&absent_rules)
            .for_property("absent")
            .unwrap()
            .shrink(app, &input, &unused)
            .unwrap(),
        ShrinkOutcome::NoViolation { .. }
    ));
    assert!(!unused.exists());
    let serial = dir.path().join("serial.ron");
    let parallel = dir.path().join("parallel.ron");
    assert!(matches!(
        selected.shrink(app, &input, &serial).unwrap(),
        ShrinkOutcome::Shortened { .. }
    ));
    shrink_parallel_for_property(
        2.try_into().unwrap(),
        None,
        &input,
        &parallel,
        TRANSITION,
        || {
            let (explorer, rules, _) = spec(Rc::default());
            (explorer, rules)
        },
        app,
    )
    .unwrap();
    for output in [serial, parallel] {
        let saved = Counterexample::load(output).unwrap();
        assert_eq!(saved.trace, [SET.action(7).unwrap()]);
        assert_eq!(saved.invariant, TRANSITION);
        assert!(matches!(
            selected.reproduce(app, &saved).unwrap(),
            Reproduction::Reproduced
        ));
        assert!(matches!(
            checked.reproduce(app, &saved).unwrap(),
            Reproduction::DifferentViolation(_)
        ));
    }
    assert_eq!(Counterexample::load(input).unwrap().invariant, "limit");
}
