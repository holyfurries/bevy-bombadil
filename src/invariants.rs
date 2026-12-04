use bevy::{prelude::*, ui::FocusPolicy};

/// Every `Node` descendant of a `Button` must have `FocusPolicy::Pass` and `Pickable::IGNORE`
/// so clicking on a button's label, icon, or inner frame never swallows `Interaction` or
/// `Pointer<Click>` events.
pub fn button_descendants_pass_focus_and_picking(world: &mut World) -> Result<(), String> {
    let buttons: Vec<Entity> = world
        .query_filtered::<Entity, With<Button>>()
        .iter(world)
        .collect();

    let mut violations = Vec::new();
    for btn in buttons {
        let mut stack: Vec<Entity> = world
            .get::<Children>(btn)
            .map(|c| c.iter().collect())
            .unwrap_or_default();
        while let Some(child) = stack.pop() {
            if let Some(grand) = world.get::<Children>(child) {
                stack.extend(grand.iter());
            }
            if world.get::<Node>(child).is_some() {
                let focus_ok = matches!(world.get::<FocusPolicy>(child), Some(FocusPolicy::Pass));
                let pick_ok = matches!(
                    world.get::<Pickable>(child),
                    Some(p) if !p.should_block_lower
                );
                if !focus_ok || !pick_ok {
                    let label = world
                        .get::<Text>(child)
                        .map(|t| t.0.as_str())
                        .unwrap_or("<non-text node>");
                    violations.push(format!(
                        "Button {btn:?} child {child:?} ({label:?}): focus_pass={focus_ok}, pickable_ignore={pick_ok}"
                    ));
                }
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Found UI click-swallowing button descendants:\n{}",
            violations.join("\n")
        ))
    }
}

/// Any visible fullscreen modal backdrop (`width == 100%`, `height == 100%`, `GlobalZIndex > 0`,
/// with a `BackgroundColor`) must use `FocusPolicy::Block` so clicks cannot leak through to the
/// world or hand behind the modal.
pub fn fullscreen_overlays_block_focus(world: &mut World) -> Result<(), String> {
    let mut violations = Vec::new();
    let mut q = world.query_filtered::<(
        Entity,
        &Node,
        &GlobalZIndex,
        Option<&Visibility>,
        Option<&FocusPolicy>,
    ), With<BackgroundColor>>();
    for (entity, node, z, vis, focus) in q.iter(world) {
        if z.0 <= 0 {
            continue;
        }
        if matches!(vis, Some(Visibility::Hidden)) {
            continue;
        }
        let fullscreen = node.width == Val::Percent(100.0) && node.height == Val::Percent(100.0);
        if fullscreen && !matches!(focus, Some(FocusPolicy::Block)) {
            violations.push(format!(
                "Fullscreen overlay {entity:?} (GlobalZIndex({})) is missing FocusPolicy::Block",
                z.0
            ));
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations.join("\n"))
    }
}

/// Run all built-in universal Bevy UI invariants.
pub fn check_all(world: &mut World) -> Result<(), String> {
    button_descendants_pass_focus_and_picking(world)?;
    fullscreen_overlays_block_focus(world)?;
    Ok(())
}
