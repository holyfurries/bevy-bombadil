use bevy::prelude::World;

/// After a false-to-true trigger (including true at startup), expect a response
/// on the same update or one of the next `updates` updates. A sustained trigger
/// does not rearm. Overlapping requests share the earliest deadline: observing
/// the response satisfies all outstanding requests for this property.
pub struct ResponseWithin {
    pub(crate) name: String,
    updates: u32,
    trigger: Box<dyn Fn(&World) -> bool>,
    response: Box<dyn Fn(&World) -> bool>,
}

impl ResponseWithin {
    pub fn new(
        name: impl Into<String>,
        updates: u32,
        trigger: impl Fn(&World) -> bool + 'static,
        response: impl Fn(&World) -> bool + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            updates,
            trigger: Box::new(trigger),
            response: Box::new(response),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PendingResponse {
    pub property: String,
    pub updates_remaining: u32,
}

#[derive(Clone, Default)]
pub(crate) struct Monitor {
    triggered: bool,
    pub(crate) remaining: Option<u32>,
}

impl Monitor {
    pub(crate) fn observe(
        &mut self,
        property: &ResponseWithin,
        world: &World,
    ) -> Result<(), String> {
        let triggered = (property.trigger)(world);
        let rising = triggered && !self.triggered;
        self.triggered = triggered;
        let remaining = match self.remaining {
            Some(remaining) => remaining - 1,
            None if rising => property.updates,
            None => return Ok(()),
        };
        self.remaining = if (property.response)(world) {
            None
        } else if remaining == 0 {
            return Err(format!(
                "response not observed within {} updates",
                property.updates
            ));
        } else {
            Some(remaining)
        };
        Ok(())
    }
}
