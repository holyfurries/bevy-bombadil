# Test a Bevy app

Use the same Bevy version as the library (0.20.1) so the `App` and `World` types match. For a local checkout, add this to your app’s `Cargo.toml`, adjusting the path as needed:

```toml
[dev-dependencies]
bevy-bombadil = { path = "../bevy-bombadil" }
```

The [headless example](../examples/check_app.rs) drives a keyboard system and checks that the selected index stays in range. To adapt it, supply three things:

- **An app factory** that registers the plugins, systems, and resources under test. Return the `App` without calling `app.run()`. Shrinking and replay need the same initial state each time.
- **A property** that inspects the world after each update. Register it with `with_invariant` and return an error describing the state that violated the rule. The built-in UI checks are optional.
- **An action generator** that offers inputs available in the current state. Inspect the world without changing it: replay executes the recorded inputs without calling the generator.

## Choose how to deliver input

Use `run_with` for keyboard or mixed inputs. A key press records the physical `KeyCode` and logical `Key`, then sends a press and release to the primary window. Include `InputPlugin` and a primary `Window`. If the app routes input by focus, include its focus plugins too. Use separate key transitions for chords. The driver does not synthesize repeats or text composition.

To test what receives a click, use `run_pointer` with positions in logical primary-window pixels, or `run_pointer_with(build_app, button_centers)` to discover laid-out `bevy::ui_widgets::Button`s. Custom clickable nodes can supply their own probes. Both paths use Bevy layout, a camera, and picking.

If a system only reads `Pressed`, `run` can set that marker directly without layout. It does not test hit delivery or fire `PointerClick`.

### Hold a key or drag the mouse

`KeyEdge` and `MouseEdge` accept Bevy's `ButtonState::Pressed` or `Released`. Each edge advances one update. A pressed key or button stays held through waits and other inputs until released. For three movement updates, press Right, wait twice, then release. For Shift+Tab, press Shift, tap Tab with `KeyPress`, then release Shift.

For a drag, move to the starting point, press a button, move while held, then release:

```rust
use bevy::{input::ButtonState, prelude::{MouseButton, UVec2}};
use bevy_bombadil::Action;

let drag = [
    Action::MouseMove { position: UVec2::new(10, 10) },
    Action::MouseEdge { button: MouseButton::Left, state: ButtonState::Pressed },
    Action::MouseMove { position: UVec2::new(65, 10) },
    Action::MouseEdge { button: MouseButton::Left, state: ButtonState::Released },
];
```

`MouseMove` updates the primary window cursor in logical pixels. Mouse edges reach `ButtonInput<MouseButton>` and, when enabled, Bevy picking. Cursor movement does not synthesize raw relative `MouseMotion`. Generators should consult `ButtonInput::pressed` before offering an edge: pressing an already held input or releasing one that is up is an execution error, including during replay.

## Replay app-defined commands

Use a custom action when the spec is about an app command rather than keyboard focus or pointer delivery. Declare the payload type once and register its handler on each explorer used for discovery or replay:

```rust
use bevy_bombadil::{CustomAction, Explorer};

const SET_VALUE: CustomAction<i32> = CustomAction::new("set_value");
let mut explorer = Explorer::new(42);
explorer.register_action(&SET_VALUE, |world, value| {
    world.resource_mut::<Settings>().set_value(value);
    Ok(())
})?;
let failure = explorer.run_with(build_app, |_, actions| {
    actions.push(SET_VALUE.action(11)?);
    Ok(())
})?;
```

A custom action stores its stable name and concrete Serde payload in the V1 trace. Replay decodes the payload, calls the handler on the fresh app's world, then performs one update and checks properties (`Phase::Custom`). Shrinking removes whole actions, not fields inside the payload. Keep the handler deterministic and validate before mutating. An unknown action, incompatible payload, or handler error is an execution error, not a violation. Only register commands you trust the replay to invoke. Keep using device actions for tests of picking, focus, or key handling.

## Weight action groups

Use `run_weighted` when the number of available targets shouldn't determine how often a kind of action is tried. Each `offer` defines one group for this step:

```rust
use bevy::{input::keyboard::Key, prelude::KeyCode};
use bevy_bombadil::{button_centers, Action};

let failure = explorer.run_weighted(build_app, |world, groups| {
    let mut centers = Vec::new();
    button_centers(world, &mut centers)?;
    groups.offer(4, centers.into_iter().map(|position| Action::PointerClick { position }));
    groups.offer(4, [Action::KeyPress { key_code: KeyCode::Tab, logical_key: Key::Tab }]);
    groups.offer(1, [Action::Tick]);
    Ok(())
})?;
```

With any clickable centers offered, the pointer and keyboard groups each receive 4/9 of the probability. Within the pointer group every center is equally likely. Empty groups and zero weights are ignored. Waiting is explicit unless no group is eligible, in which case the explorer waits one update. For multiple seeds, pass the same generator to `checked.campaign_weighted`. Traces contain inputs, not group definitions.

## Explore a subset of action families

Use `run_swarm` instead of `run_weighted` when you want some families left out for an entire run. Name families by intent, not by their current coordinates or position in the offer list:

```rust
let result = explorer.run_swarm(build_app, |world, groups| {
    let mut targets = Vec::new();
    button_centers(world, &mut targets)?;
    groups.offer("click button", 4, targets.into_iter().map(|position| Action::PointerClick { position }));
    groups.offer("wait", 1, [Action::Tick]);
    Ok(())
})?;
```

Each seed sets one inclusion probability from 30% up to (but not including) 80%. A family’s name and the seed determine its membership, even if its targets disappear and return. Offer all **currently valid** actions: `groups.includes(name)` reports the profile for diagnostics, not a reason to skip an offer. If none of the included families has an eligible action at a step, the explorer uses all eligible offers for that step. If there are none, it waits. Ordinary weights still apply within either selection pool.

Use `checked.campaign_swarm(runs, directory, build_app, generate)` to explore multiple profiles. Shrinking and replay use the concrete trace, never the profile or generator.

## Fuzz for a time budget

`checked.fuzz` is the in-process counterpart of upstream's single-worker `fuzz` mode. It repeatedly builds a fresh app, draws a run seed from the session seed, and requests actions until the run deadline. Each offer names an action family and assigns a weight. All eligible families participate unless you set `swarm: true`.

```rust
use bevy_bombadil::FuzzOptions;
use std::time::Duration;

let options = FuzzOptions {
    time_limit_fuzz: Duration::from_secs(60),
    ..Default::default()
};
let report = checked.fuzz(options, "failures", build_app, |world, actions| {
    let mut positions = Vec::new();
    button_centers(world, &mut positions)?;
    actions.offer("click", 4, positions.into_iter().map(|position| Action::PointerClick { position }));
    actions.offer("wait", 1, [Action::Tick]);
    Ok(())
})?;
assert_eq!(report.violations, 0);
```

By default fuzzing continues after a violation. Set `exit_on_violation: true` to stop the entire session at the first observed failure, including parallel workers. The failing worker still shrinks and saves its trace. A worker already handling another failure can save its trace too. An interrupted run is not counted as passing.

The defaults are five minutes total, thirty seconds per run, and swarm off. `with_steps` applies to step-based exploration, not timed fuzzing. Deadlines are checked between actions, so they cannot interrupt a stuck Bevy update. Wall time can change how many actions fit in a run. Replay the saved `seed-*.ron` file rather than relying on the seed alone. Use a fresh output directory for a new session: existing traces are never overwritten.

For parallel headless runs, call `fuzz_parallel(seed, parallelism, options, directory, configure, build_app, generate)` with a nonzero worker count. `configure` receives a seeded `Explorer` and returns it with its `Vec<TemporalProperty>`. Each worker constructs its own apps and properties, runs its own time budget, and writes traces under `worker-N/`. Use the single-worker method if your app requires the process main thread.

## Run a fixed-seed campaign

`explorer.checking(&properties).campaign(32, directory, build_app, generate)` tries 32 consecutive seeds starting at the explorer’s seed. Pass `&[]` if you only need the registered invariants. Each failing seed writes its shortened trace to `seed-<seed>.ron`. Choose a fresh directory for each CI run: traces are never overwritten.

For a rule like “acknowledge the request within 30 updates,” include a `ResponseWithin` property. Deadlines count updates, not actions: a wait advances one update, a key press two, and a pointer click three. If the run ends before a deadline, the campaign reports the obligation as pending rather than passed or failed.

### Match each response to its request

Use `ResponseWithin::keyed` when requests can overlap. The first closure returns the request IDs observed on this update. The second checks for a response to one particular ID:

```rust
let property = ResponseWithin::keyed(
    "acknowledge request", 6,
    |world| world.resource::<Requests>().submitted,
    |world, id| world.resource::<Requests>().acknowledged.as_ref() == Some(id),
);
```

Here `submitted` and `acknowledged` are `Option<char>` fields on the `Requests` resource. The trigger can also return several IDs in one update. Each newly present ID starts a deadline. Disappearing from the trigger set does not cancel the request, and repeating an outstanding ID does not extend its deadline. A response on the deadline counts. Use distinct IDs with distinct display strings so a timeout identifies the request in the saved diagnostic.

The [two-request test](../tests/correlated_responses.rs) submits A and B, acknowledges B first, and inspects the saved trace when A times out.

### Check the next update

Use `Formula::now(predicate).next()` when a condition must hold on **exactly the following update**. A bounded response with a one-update deadline is different: it can already be satisfied on the triggering update.

```rust
use bevy_bombadil::Formula;

let ready = Formula::now(|w| w.resource::<Connection>().ready);
let offline = Formula::now(|w| w.resource::<Connection>().offline);
let property = ready.or(offline).next().always_when("connect resolves", |w| {
    w.resource::<Connection>().requested_this_update
});
let properties = [property];
let checked = explorer.checking(&properties);
```

`always_when` starts an independent check on **each** update where its guard is true, including startup. Earlier checks still run if the guard becomes false. Use `always(name)` without a guard. Compose formulas with `and`, `or`, and nested `next`. A known false conjunct or true disjunct decides the result immediately. Otherwise, if the trace ends too soon, `Verdict::Pending` reports each outstanding check and how many more updates it can need. Formulas can be registered alongside `ResponseWithin` rules.

### Implication with a temporal condition

`a.implies(b)` starts both formulas on the same update. For example, an edit that is still dirty on the **next** update must show a save indicator within two game seconds of the **edit**:

```rust
let property = Formula::now(dirty).next()
    .implies(Formula::eventually(save_indicator).within(Duration::from_secs(2)))
    .always_when("persistent edit shows save indicator", edited);
```

If the edit is clean on the next update, no indicator is required. An indicator on the edit update already satisfies the rule. Otherwise the implication fails only when the condition is known true and the consequent is known false. Use `!formula` for negation: it flips pass and failure but leaves a pending check pending.

### Wait for a condition without a deadline

`Formula::eventually(predicate)` accepts a witness on the current update or any later update. For example, `Formula::eventually(saved).always_when("save completes", requested)` starts waiting when `requested` holds. Use `.next()` on the eventual formula if the request update itself must not count. Compose it with `and` or `or` as usual.

Use `.eventually_holds()` to search for a whole formula rather than a single predicate. For example, this requires an acceptance followed by a receipt on the very next update, with the **pair** completed within five game seconds of submission:

```rust
let property = Formula::now(accepted)
    .and(Formula::now(receipt_visible).next())
    .eventually_holds()
    .within(Duration::from_secs(5))
    .always_when("receipt follows acceptance", submitted);
```

The search starts an attempt each update, including the submission update. An acceptance without its receipt does not end the search: a later pair can still satisfy it. `Formula::eventually(predicate)` remains shorthand for `Formula::now(predicate).eventually_holds()`.

A finite trace that ends before a witness is **pending**, not a failure. `PendingResponse::updates_remaining` is `Some(n)` when there is a finite update-count bound and `None` otherwise. Identical outstanding formula checks share one pending entry: one future observation would satisfy them all. For a hard deadline or separate acknowledgments per request ID, use `ResponseWithin::new` or `ResponseWithin::keyed` instead.

### Bound a formula by gameplay time

Use `.within(Duration)` on a formula to set an inclusive deadline starting when that formula begins evaluation. For example:

```rust
let property = Formula::eventually(success)
    .or(Formula::eventually(error))
    .within(std::time::Duration::from_secs(5))
    .always_when("request resolves in five game seconds", requested);
```

This reads Bevy’s `Time<Virtual>` after each app update. Pausing the clock suspends the deadline, not predicate sampling. A witness exactly at the deadline passes. A witness first seen after it is too late. A trace that ends earlier is pending. `within` bounds how long a formula can remain undecided: it does not retry an already false `now(predicate)`. A timed property requires `Time<Virtual>` (normally installed by `TimePlugin`). For reproducible headless replays, use `TimeUpdateStrategy::ManualDuration` to advance time deterministically. Fuzz and shrink time budgets still use wall time.

### Limit occurrences in a rolling window

`TemporalProperty::count_within("retry rate", Duration::from_secs(5), 3, |w| w.resource::<Retries>().attempts_this_update)` allows at most three retries in **any** five seconds of Bevy virtual time. Return a `u32` count of new attempts, including multiple attempts on the same update. Do not return a cumulative total or a flag that stays set between attempts.

The window is `(now − 5s, now]`: an attempt exactly five seconds old no longer counts. Startup counts, and paused updates can add attempts but do not age old ones out. The first update over the limit violates the property. A passing prefix has no pending obligation. Replay starts with an empty window.

### Share an extractor and capture values inside a formula

Register an extractor when multiple checks or observations need the same projection. It samples the trial’s `World` once after each completed update, including startup, **before** inspection or property checks. Its handle reads the stored value without recomputing it. Register derived extractors with `map` on the same explorer; sampling follows registration order.

```rust
let mut explorer = Explorer::new(42);
let value = explorer.extract(|w| w.resource::<Counter>().0);
let label = value.map(&mut explorer, |n| format!("counter={n}"));
let observations = [Observation::new("counter", move |w| label.current(w).clone())];
let change = |delta: i32| Formula::capture(
    move |w| *value.current(w),
    move |before: i32| Formula::now(move |w| before.checked_add(delta) == Some(*value.current(w))).next(),
);
let properties = [change(0).or(change(1)).or(change(-1)).always("unit transitions")];
let checked = explorer.checking(&properties);
```

`Formula::capture` binds when that **operand** starts, even inside `next` or an eventual search. It evaluates the formula returned by the builder on that same update. Here `next` compares the following count with the captured count. A jump from 4 to 7 violates the property. Ending at 4 leaves the next transition pending. Samples are not global and are not serialized: each fresh app computes its own. Read handles only after sampling in a world driven by their registering explorer.

### Compare against the trial’s initial state

`TemporalProperty::always_from_start` calls its builder exactly once per trial, after the first completed app update. The resulting formula is checked starting on that update and every subsequent update:

```rust
let property = TemporalProperty::always_from_start("notification count stays constant", |w| {
    let initial = w.resource::<Notifications>().count;
    Formula::now(move |w| w.resource::<Notifications>().count == initial)
});
```

A matching prefix passes without claiming the count will stay constant forever. A one-update mismatch fails immediately, even if the count would recover on the next update. If the bound formula starts an unresolved temporal check instead, the prefix is pending. Each fresh app binds its own baseline, including during replay and shrinking.

### Bind a value when a rule triggers

Use `TemporalProperty::capture` when a later observation must match an earlier value, not whatever the app contains now. This spec checks the name at submission even if the user edits the draft before the confirmation arrives:

```rust
let property = TemporalProperty::capture(
    "confirm submitted name",
    |w| {
        let form = w.resource::<Form>();
        form.submitted_this_update.then(|| form.draft.clone())
    },
    |submitted| Formula::eventually(move |w| {
        w.resource::<Form>().confirmation.as_ref() == Some(&submitted)
    }).within(Duration::from_secs(5)),
);
```

`Some(value)` starts one formula on that update, including startup. `None` starts none and does not cancel older checks. Overlapping submissions keep independent values and deadlines, so acknowledgments may arrive out of order. Use an event or edge as the trigger rather than returning `Some` on every frame unless you need a check per frame. Each outstanding check retains its snapshot until resolved or the trial ends. Capture a request ID too if equal values must be distinguished. Replay captures again from the fresh app; no extra fields are written to the input trace.

## Check for flaky failures

Set `Explorer::new(seed).with_replay_checks(3)` to replay each discovered failure three times on fresh apps before shrinking. All three must reproduce the first violation at the same step and phase, with the same property name and diagnostic. If any replay disagrees or cannot execute the inputs, the explorer keeps the original trace. If shrinking finds a shorter candidate, the explorer checks it three times too. A failed confirmation also leaves the original trace intact.

`failure.replay_checks` records how many runs matched, produced another violation, had no violation, or could not execute. Campaign reports and saved failures include these counts. They describe the observed trials, not a guarantee about future runs. Extra replays are off by default.

## Shrink a saved failure

Use `checked.shrink(build_app, "failure.ron", "short.ron")?` to minimize an existing trace without running discovery. Register the same properties as for reproduction. The original must first fail at the recorded step with the same property, diagnostic, and phase. A changed failure returns `ShrinkOutcome::DifferentViolation`; a passing or pending replay returns `NoViolation`. An input that can no longer execute is an error.

Once calibration succeeds, the shrinker publishes the verified baseline, even if no reduction is possible. Each shorter candidate must reproduce on a fresh app before atomically replacing that checkpoint. By default, standalone shrinking calibrates with three fresh replays. If none matches, it publishes nothing. Otherwise it uses the observed hit rate to retry candidate deletions (up to five search attempts, targeting at most a 10% miss probability). The first matching search replay never counts as confirmation. A shorter trace needs `ceil(0.25 × baseline_hit_rate × 5)` additional hits in at most five fresh confirmation replays. These thresholds follow upstream’s defaults and do not guarantee the same future failure rate. Set `with_replay_checks(n)` with `n > 0` to use strict mode instead: all `n` calibration and confirmation runs must match, and each deletion gets one search attempt. Discovery-time shrinking is unchanged. Use a new output path in an existing directory: the shrinker never overwrites a pre-existing artifact or the input.

To inspect confirmation decisions, configure `with_shrink_observer(|d| { /* record d */ })`. Each decision reports the baseline counts, candidate length, search attempts, confirmation counts, and required hits. A confirmed candidate in a parallel run may still lose to a shorter checkpoint. The artifact itself keeps the calibrated baseline and the accepted candidate’s confirmation counts.

For a budget, call `checked.shrink_with_time_limit(build_app, input, output, Duration::from_secs(60))`. A timeout before calibration completes is an error. After calibration, `ShrinkOutcome::TimeLimit` returns the best confirmed trace already on disk. `Shortened` and `Unchanged` mean the search finished. The deadline is cooperative: BB checks between actions and after replay, but cannot interrupt a running Bevy system or filesystem operation.

For expensive headless replays, use `shrink_parallel(parallelism, time_limit, input, output, configure, build_app)`. Supply a nonzero worker count and an optional total `Duration`. The `configure` factory returns `(Explorer, Vec<TemporalProperty>)` with the same properties, replay checks, and custom action handlers on every call. Each worker builds its own apps. Only the coordinator publishes confirmed improvements, and a slower worker cannot replace a shorter checkpoint with a longer one. Equally short traces may differ depending on worker completion order. Use `checked.shrink` for serial or main-thread-only apps.

### Shrink a different named property

Use `let selected = checked.for_property("unit transitions")?;` and call `selected.shrink(build_app, input, output)` (or `shrink_with_time_limit`). Only the selected invariant or temporal property runs, so a different check cannot mask it. The first observed target hit establishes its diagnostic, phase, and failing prefix for confirmation. The saved output identifies the target itself. Use `selected.reproduce` when checking it later. Missing and duplicate property names are errors. For parallel workers use `shrink_parallel_for_property(parallelism, time_limit, input, output, name, configure, build_app)`.

Selection can expose a second violation on the same recorded update, but cannot recover inputs beyond where discovery stopped. If the property never fails on the supplied trace, no checkpoint is published. To explore further, use the selected checker for discovery.

## Keep the original discovery timeline for offline inspection

For campaigns or timed fuzzing, configure the explorer with `with_failure_reports([Observation::new("selection", |w| w.resource::<Selection>().0)])`. Each failing seed produces two sibling files: `seed-N.trace.bin` (the original discovery states) and `seed-N.ron` (the reproducer). Passing, pending, and interrupted runs publish neither. For `fuzz_parallel`, configure observations inside the worker factory; each worker writes to its own directory. Reports are off by default. Use `with_failure_reports([])` to record actions and phases without named values.

For a fixed-step generated run, replace `checked.run_with(build_app, generate)` with `checked.run_with_report(build_app, generate, &observations, "trace.bin")`. The report records the seed, startup, every completed update through the first violation, the actions and phases, changes to your named observations, and the original failure diagnostic. Observations run immediately after an update, before properties are checked. Only include values you intend to share in CI artifacts.

The parent directory must exist. A report is published only for a violation and never overwrites an existing file. On `Verdict::Violated(failure)`, save `failure.save("short.ron")` as usual. Upload both artifacts. To inspect **what discovery observed** without launching the app, render the same binary file as text or export one JSON object per completed update:

```sh
bevy-bombadil trace trace.bin
bevy-bombadil trace --json trace.bin | jq 'select(.violation != null)'
```

From this checkout, use `cargo run --bin bevy-bombadil -- trace --json trace.bin`. JSON strings preserve the original observation values, including newlines. The failing state includes the violation. BB uses upstream Bombadil’s binary trace envelope, checksummed state records, and end marker, with a Bevy-specific driver code and metadata. Use the Bevy reader rather than a browser or terminal reader. The export command rejects incomplete or corrupt traces. Replay `short.ron` separately to see **what the minimized inputs do now**. The two sequences need not have the same length.

## Reproduce and inspect a failure

A campaign saves failures automatically. For a single run, call `failure.save(path)`. Load the trace with `Counterexample::load(path)` and call `checked.reproduce(build_app, &saved)` with the same properties. The result distinguishes the expected violation, a different violation, and no violation. An error means an input could not be executed.

To see what changed, give `checked.inspect` named observations. For example, to find the update when virtual time paused:

```rust
use bevy::prelude::{Time, Virtual};
use bevy_bombadil::Observation;

let report = checked.inspect(build_app, &saved.trace, &[
    Observation::new("paused", |world| world.resource::<Time<Virtual>>().is_paused()),
]);
print!("{}", report.timeline);
let verdict = report.outcome?;
```

The timeline shows the initial values, then the input, phase, and any changed values after each update. It includes the failing update. If an input cannot be executed, the completed prefix is still available.

To find out where a mouse click went, use `checked.inspect_clicks(build_app, &saved.trace, &[])`. Pass observations instead of `&[]` to see state changes on the same lines. Each `PointerClick` shows its button and original target entity, with its `Name` if available. The inspector captures the name during dispatch, even if the handler despawns the target. It does not list ancestors just because the event bubbled through them. A mouse release with no click reads `click: none`. Delivery tells you what Bevy targeted, not whether a handler acted on it.

For keyboard input, use `checked.inspect_keys(build_app, &saved.trace, &observations)`. The `focused key` field names the original target of a `FocusedInput<KeyboardInput>` event at dispatch. The separate `focus after` field shows focus at the end of that update. For example, Tab can be delivered to Settings and leave focus on Quit. `focused key: none observed` does not mean the key was ignored: systems can poll `ButtonInput<KeyCode>` without dispatching a focused event. Use a named observation alongside delivery to see which command the app actually ran.
