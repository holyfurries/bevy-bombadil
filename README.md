# bevy-bombadil

Bombadil-inspired property-based UI explorer and invariant checker for Bevy (`0.19`).

## License

You may use this crate under either the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT), at your option.

## What it checks

- **Universal Bevy UI invariants (`invariants::check_all`):**
  - `button_descendants_pass_focus_and_picking`: every `Node` descendant of a `Button` has `FocusPolicy::Pass` and `Pickable::IGNORE`, preventing click-swallowing text/icon bugs.
  - `fullscreen_overlays_block_focus`: fullscreen `GlobalZIndex` modal backdrops use `FocusPolicy::Block` so clicks cannot leak through to the world.
- **Autonomous Explorer + Trace Shrinking (`Explorer`):**
  - Discovers all visible, clickable `Button`s each step, executes seeded random clicks (via `Interaction::Pressed`), ticks `app.update()`, and checks all registered invariants.
  - When a violation is found, delta-debugs the click sequence to a minimal reproducible trace.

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
