use super::{Action, Explorer};
use bevy::prelude::World;
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    marker::PhantomData,
};

/// Names an app-defined command and binds its payload type for generation and registration.
/// Keep both the name and its serialized payload schema stable for saved traces.
pub struct CustomAction<T> {
    name: &'static str,
    payload: PhantomData<fn(T)>,
}

impl<T> CustomAction<T> {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            payload: PhantomData,
        }
    }

    /// Capture the concrete payload now, not when the trace is executed.
    pub fn action(&self, payload: T) -> Result<Action, String>
    where
        T: Serialize,
    {
        let payload = ron::to_string(&payload)
            .map_err(|e| format!("encode custom action {:?}: {e}", self.name))?;
        Ok(Action::Custom {
            name: self.name.to_owned(),
            payload,
        })
    }
}

type Handler = Box<dyn Fn(&mut World, &str) -> Result<(), String>>;
pub(super) type Handlers = BTreeMap<&'static str, Handler>;

impl Explorer {
    /// Register once during explorer setup. The handler receives the current trial's
    /// World and decoded payload before one update. Return Err if the command cannot execute.
    pub fn register_action<T: DeserializeOwned>(
        &mut self,
        action: &CustomAction<T>,
        handler: impl Fn(&mut World, T) -> Result<(), String> + 'static,
    ) -> Result<(), String> {
        if action.name.trim().is_empty() {
            return Err("custom action name must not be blank".into());
        }
        match self.handlers.entry(action.name) {
            Entry::Occupied(_) => Err(format!("duplicate custom action {:?}", action.name)),
            Entry::Vacant(entry) => {
                entry.insert(Box::new(move |world, payload| {
                    let value =
                        ron::from_str(payload).map_err(|e| format!("invalid payload: {e}"))?;
                    handler(world, value)
                }));
                Ok(())
            }
        }
    }
}
