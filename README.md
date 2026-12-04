# bevy-bombadil

Bombadil-inspired property-based UI explorer and invariant checker for Bevy
(`0.19`).

## What it checks

- **Universal Bevy UI invariants (`invariants::check_all`):**
  - `button_descendants_pass_focus_and_picking`: every `Node` descendant of a
    `Button` has `FocusPolicy::Pass` and `Pickable::IGNORE`, preventing
    click-swallowing text/icon bugs.
  - `fullscreen_overlays_block_focus`: fullscreen `GlobalZIndex` modal backdrops
    use `FocusPolicy::Block` so clicks cannot leak through to the world.
- **Autonomous Explorer + Trace Shrinking (`Explorer`):**
  - Discovers all visible, clickable `Button`s each step, executes seeded random
    clicks (via `Interaction::Pressed`), ticks `app.update()`, and checks all
    registered invariants.
  - When a violation is found, delta-debugs the click sequence to a minimal
    reproducible trace.

## Usage

```rust
use bevy::prelude::*;
use bevy_bombadil::{Explorer, invariants};

let mut explorer = Explorer::new(42)
    .with_invariant("button_descendants", invariants::button_descendants_pass_focus_and_picking)
    .with_steps(30);

explorer.run(|| {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    // register your UI setup & update systems
    app
}).unwrap();
```

## Run a seed campaign

Use `campaign` with your app factory and action generator to explore consecutive
seeds. This example tries seeds 42 through 73, with at most 100 exploration
steps per seed. `build_menu_app` is your Bevy app with keyboard input and focus
handling configured.

```rust
use bevy_bombadil::{Action, Explorer, MenuKey};

let explorer = Explorer::new(42).with_steps(100)
    .with_invariant("menu activation", check_menu_activation);
let report = explorer.checking(&[]).campaign(
    32, "target/menu-traces", build_menu_app, |_, actions| {
        actions.extend([MenuKey::Tab, MenuKey::Enter].map(|key| Action::KeyPress { key }));
        Ok(())
    },
)?;
assert!(report.violations.is_empty(), "saved failures: {:?}", report.violations);
```

Pass bounded response properties to `checking` to track pending deadlines in
`report.pending` rather than counting them as passes. Each failing seed writes
its shortened trace to `seed-<seed>.ron`. Use a fresh output directory for each
CI run: existing traces are not overwritten. Load a saved `Counterexample` and
call `reproduce` with the same app and properties to check it without a generator.
