use super::Phase;
use bevy::{
    prelude::*,
    window::{CursorMoved, PrimaryWindow, WindowEvent},
};
use bevy_input::{
    ButtonState,
    keyboard::{Key, KeyboardInput},
    mouse::MouseButtonInput,
};

/// One device transition, followed by exactly one observed update in the caller.
pub(super) enum Input<'a> {
    Key(KeyCode, &'a Key, ButtonState),
    Move(UVec2),
    Button(MouseButton, ButtonState),
}

impl Input<'_> {
    pub(super) fn send(self, world: &mut World) -> Result<Phase, String> {
        let window = world
            .query_filtered::<Entity, (With<Window>, With<PrimaryWindow>)>()
            .single(world)
            .map_err(|_| "expected one primary window")?;
        match self {
            Self::Key(key_code, logical_key, state) => {
                let keys = world
                    .get_resource::<ButtonInput<KeyCode>>()
                    .ok_or("keyboard driver requires InputPlugin")?;
                let phase = edge_phase(keys.pressed(key_code), state)
                    .map_err(|e| format!("{key_code:?}: {e}"))?;
                world
                    .write_message(KeyboardInput {
                        key_code,
                        logical_key: logical_key.clone(),
                        state,
                        window,
                        repeat: false,
                        text: None,
                    })
                    .ok_or("missing KeyboardInput messages")?;
                Ok(phase)
            }
            Self::Move(position) => {
                if !world.contains_resource::<Messages<WindowEvent>>()
                    || !world.contains_resource::<Messages<CursorMoved>>()
                {
                    return Err("cursor movement requires WindowPlugin".into());
                }
                let mut target = world.get_mut::<Window>(window).expect("queried window");
                let position = position.as_vec2();
                let delta = target.cursor_position().map(|old| position - old);
                target.set_cursor_position(Some(position));
                let event = CursorMoved {
                    window,
                    position,
                    delta,
                };
                world.write_message(event.clone());
                world.write_message(WindowEvent::CursorMoved(event));
                Ok(Phase::Move)
            }
            Self::Button(button, state) => {
                let buttons = world
                    .get_resource::<ButtonInput<MouseButton>>()
                    .ok_or("mouse driver requires InputPlugin")?;
                let phase = edge_phase(buttons.pressed(button), state)
                    .map_err(|e| format!("{button:?}: {e}"))?;
                if !world.contains_resource::<Messages<WindowEvent>>() {
                    return Err("mouse driver requires WindowPlugin".into());
                }
                // Like winit, notify both the device systems and the picking input backend.
                let event = MouseButtonInput {
                    window,
                    button,
                    state,
                };
                world
                    .write_message(event.clone())
                    .ok_or("missing MouseButtonInput messages")?;
                world.write_message(WindowEvent::MouseButtonInput(event));
                Ok(phase)
            }
        }
    }
}

fn edge_phase(held: bool, state: ButtonState) -> Result<Phase, &'static str> {
    match (held, state) {
        (false, ButtonState::Pressed) => Ok(Phase::Press),
        (true, ButtonState::Released) => Ok(Phase::Release),
        (true, ButtonState::Pressed) => Err("already held"),
        (false, ButtonState::Released) => Err("not held"),
    }
}
