# bevy-bombadil

Property-based testing for Bevy apps. Give the explorer a function that builds a fresh `App`, the actions a user can take, and a property that must hold after each update. It explores seeded sequences, then shortens failing sequences by replaying them against fresh apps. Properties can inspect any ECS state, not just UI components.

## Use it in your app

Use **Bevy 0.20.1** in the application and this library so both use the same `App` and `World` types. With a local checkout, add a development dependency to the app's `Cargo.toml` (adjust the path for your workspace):

```toml
[dev-dependencies]
bevy-bombadil = { path = "../bevy-bombadil" }
```

In a Rust test, build the plugins and resources you want to exercise. Return the `App` **without calling `app.run()`**. The explorer drives `app.update()` itself and needs to rebuild the same initial state during shrinking. For example, given your own `build_app` and `check_selection` functions:

```rust
use bevy::{prelude::KeyCode, input::keyboard::Key};
use bevy_bombadil::{Action, Explorer};

let explorer = Explorer::new(42).with_steps(64)
    .with_invariant("selection stays in range", check_selection);
let failure = explorer.run_with(build_app, |_, actions| {
    actions.extend([(KeyCode::Tab, Key::Tab), (KeyCode::Escape, Key::Escape)]
        .map(|(key_code, logical_key)| Action::KeyPress { key_code, logical_key }));
    Ok(())
}).expect("inputs can be delivered");
if let Some(failure) = failure { panic!("{failure}"); }
```

[`examples/check_app.rs`](examples/check_app.rs) is the complete, runnable version: `cargo run --example check_app`. It drives an app's keyboard system and checks a resource with no renderer or UI nodes. Replace the example's setup with your own plugins and its property with a rule about your app.

## Choose the input path

| App behavior under test | API and requirements |
| --- | --- |
| Systems that read keyboard messages or `ButtonInput<KeyCode>` | `run_with` sends any physical `KeyCode` with the logical `Key` supplied by the app to the primary window through Bevy keyboard input. Include `InputPlugin` and a primary `Window`. Each action presses and releases a single key. It does not synthesize text, repeats, or chords. Add focus dispatch/navigation plugins if your app relies on them. |
| Pointer hit testing, overlays, and click observers | `run_pointer` tries supplied logical primary-window pixels. `run_pointer_with(build_app, button_centers)` discovers centers of laid-out `bevy::ui_widgets::Button`s. For custom clickable `Node`s, supply your own positions. This path needs UI layout, a camera, and Bevy picking. |
| Systems that only consume a widget's pressed state | `run` directly sets the `Pressed` marker for one update. This fast headless path does **not** test hit delivery or fire `PointerClick`. |

A generator sees the current world before each step. It should inspect, not mutate, the app: replay executes concrete inputs and never calls the generator. A wait advances one update, a key press two, and a coordinate click three. The checks in `invariants` are optional structural UI policies, not prerequisites for testing other Bevy systems.

## Campaigns and reproduction

For a bounded response such as “a request is acknowledged within 30 updates,” register a `ResponseWithin` via `explorer.checking(&properties)`. Deadlines count actual updates. A run that ends before the deadline is **pending**, not a timeout or a verified response.

`checked.campaign(32, directory, build_app, generate)` runs 32 consecutive seeds starting at the explorer seed. The report separates passed seeds, pending obligations, and violations. Each failing seed writes a shortened `seed-<seed>.ron`. Choose a fresh directory for each CI run because traces are never overwritten.

### Inspect state changes during replay

Use `checked.inspect` with a saved trace and small, read-only observations. For example, to see which update paused virtual time:

```rust
use bevy::prelude::{Time, Virtual};
use bevy_bombadil::Observation;

let report = checked.inspect(build_app, &saved.trace, &[
    Observation::new("paused", |world| world.resource::<Time<Virtual>>().is_paused()),
]);
print!("{}", report.timeline);
let verdict = report.outcome?;
```

Startup lists all observed values. Each subsequent line identifies the input and phase, and shows only values that changed. Sampling includes the failing update. If an input cannot be executed, the timeline still contains the completed prefix. Observations do not run during exploration or shrinking and do not change the saved trace format.

Keyboard traces use V3 and store the physical and logical key separately. Older V2 menu-key traces must be regenerated. V1 traces without keyboard input still load.

To reproduce a single failure, call `failure.save(path)`, then `Counterexample::load(path)` in another process. Use `checked.reproduce(build_app, &saved)` with the same properties and deterministic initial state. It distinguishes a matching violation, a different violation, and a trace with no violation. An error means an input could not be executed.
