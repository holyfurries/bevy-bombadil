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
