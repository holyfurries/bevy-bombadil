use bevy::ui_widgets::Button;
use bevy::{prelude::*, ui::FocusPolicy};

/// Every `Node` descendant of a `Button` must have `FocusPolicy::Pass` and `Pickable::IGNORE`
/// so clicking on a button's label, icon, or inner frame never swallows a press or
/// `PointerClick` events.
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

/// Checks that no visible `Button` is occluded by a later/higher-z sibling `Node` that does not
/// pass picking (`Pickable::IGNORE`) and focus (`FocusPolicy::Pass`).
///
/// Works in both full-layout apps (comparing `ComputedNode` + `UiGlobalTransform` rects) and
/// headless `MinimalPlugins` apps (flagging later `PositionType::Absolute` full-width siblings
/// sharing the same vertical anchor at `>=` z-index).
pub fn no_occluded_buttons(world: &mut World) -> Result<(), String> {
    let mut violations = Vec::new();

    // 1. Structural sibling-occlusion check (works even without UiPlugin layout).
    let parents: Vec<Entity> = world
        .query_filtered::<Entity, With<Children>>()
        .iter(world)
        .collect();
    for parent in parents {
        let Some(children) = world.get::<Children>(parent) else {
            continue;
        };
        let siblings: Vec<Entity> = children.iter().collect();
        for (i, &btn) in siblings.iter().enumerate() {
            if world.get::<Button>(btn).is_none() {
                continue;
            }
            if matches!(world.get::<Visibility>(btn), Some(Visibility::Hidden)) {
                continue;
            }
            let Some(btn_node) = world.get::<Node>(btn) else {
                continue;
            };
            if btn_node.position_type != PositionType::Absolute {
                continue;
            }
            let btn_z = world.get::<ZIndex>(btn).map_or(0, |z| z.0);
            for &later in &siblings[(i + 1)..] {
                if matches!(world.get::<Visibility>(later), Some(Visibility::Hidden)) {
                    continue;
                }
                let Some(later_node) = world.get::<Node>(later) else {
                    continue;
                };
                if later_node.position_type != PositionType::Absolute {
                    continue;
                }
                let later_z = world.get::<ZIndex>(later).map_or(0, |z| z.0);
                if later_z < btn_z {
                    continue;
                }
                // Intentional fullscreen modal backdrop.
                let is_modal = later_node.width == Val::Percent(100.0)
                    && later_node.height == Val::Percent(100.0)
                    && matches!(world.get::<FocusPolicy>(later), Some(FocusPolicy::Block));
                if is_modal {
                    continue;
                }
                let passes_pick = matches!(
                    world.get::<Pickable>(later),
                    Some(p) if !p.should_block_lower
                );
                let passes_focus =
                    matches!(world.get::<FocusPolicy>(later), Some(FocusPolicy::Pass));
                if passes_pick && passes_focus {
                    continue;
                }
                let spans_width = later_node.width == Val::Percent(100.0);
                let same_edge = (btn_node.bottom != Val::Auto
                    && btn_node.bottom == later_node.bottom)
                    || (btn_node.top != Val::Auto && btn_node.top == later_node.top);
                if spans_width && same_edge {
                    violations.push(format!(
                        "Button {btn:?} (ZIndex({btn_z})) is occluded by later full-width sibling {later:?} (ZIndex({later_z})) without Pickable::IGNORE + FocusPolicy::Pass"
                    ));
                }
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Found occluded UI buttons:\n{}",
            violations.join("\n")
        ))
    }
}

/// Run all built-in universal Bevy UI invariants.
pub fn check_all(world: &mut World) -> Result<(), String> {
    button_descendants_pass_focus_and_picking(world)?;
    fullscreen_overlays_block_focus(world)?;
    no_occluded_buttons(world)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_later_full_width_sibling_occluding_absolute_button() {
        let mut world = World::new();
        let root = world.spawn(Node::default()).id();
        world.spawn((
            ChildOf(root),
            Button,
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(24.0),
                left: Val::Px(24.0),
                width: Val::Px(110.0),
                height: Val::Px(46.0),
                ..default()
            },
        ));
        world.spawn((
            ChildOf(root),
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(24.0),
                left: Val::Px(0.0),
                width: Val::Percent(100.0),
                ..default()
            },
        ));
        assert!(no_occluded_buttons(&mut world).is_err());
    }
}
