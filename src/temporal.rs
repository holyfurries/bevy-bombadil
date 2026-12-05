mod formula;
mod window;
use bevy::prelude::{Time, Virtual, World};
pub use formula::Formula;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    time::Duration,
};

fn virtual_now(world: &World) -> Result<Duration, String> {
    world
        .get_resource::<Time<Virtual>>()
        .map(Time::elapsed)
        .ok_or_else(|| "time-bounded formula requires Bevy Time<Virtual>".into())
}

/// A named temporal property. Monitor state belongs to one trial, not the spec.
pub struct TemporalProperty {
    pub(crate) name: String,
    rule: Box<dyn Rule>,
}

/// A bounded-response specification constructed with `new` or `keyed`.
pub type ResponseWithin = TemporalProperty;

impl TemporalProperty {
    /// After a false-to-true trigger (including true at startup), expect a response
    /// on that update or one of the next `updates` updates. Overlapping requests
    /// share the earliest deadline and one response satisfies them all.
    pub fn new(
        name: impl Into<String>,
        updates: u32,
        trigger: impl Fn(&World) -> bool + 'static,
        response: impl Fn(&World) -> bool + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            rule: Box::new(KeyedRule {
                updates,
                capture: move |w: &World| trigger(w).then_some(()),
                response: move |w: &World, _: &()| response(w),
                label: |_| None,
            }),
        }
    }

    /// Each key newly present in `requests` starts its own inclusive deadline.
    /// Removing a key from the trigger set doesn't cancel it. A sustained key
    /// doesn't rearm, and reissuing a pending key doesn't extend its deadline.
    /// Use distinct keys for requests that need independent acknowledgments.
    pub fn keyed<K, I>(
        name: impl Into<String>,
        updates: u32,
        requests: impl Fn(&World) -> I + 'static,
        response: impl Fn(&World, &K) -> bool + 'static,
    ) -> Self
    where
        K: Ord + Clone + Display + 'static,
        I: IntoIterator<Item = K> + 'static,
    {
        Self {
            name: name.into(),
            rule: Box::new(KeyedRule {
                updates,
                capture: requests,
                response,
                label: |key: &K| Some(key.to_string()),
            }),
        }
    }

    pub(crate) fn monitor(&self) -> Box<dyn Monitor + '_> {
        self.rule.start()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PendingResponse {
    pub property: String,
    pub key: Option<String>,
    /// Maximum further updates needed, or `None` if there is no update-count bound (including a virtual-time-only deadline).
    pub updates_remaining: Option<u32>,
}

trait Rule {
    fn start(&self) -> Box<dyn Monitor + '_>;
}

pub(crate) trait Monitor {
    fn observe(&mut self, world: &World) -> Result<(), String>;
    fn pending(&self, property: &str, out: &mut Vec<PendingResponse>);
}

struct KeyedRule<K, C, R> {
    updates: u32,
    capture: C,
    response: R,
    label: fn(&K) -> Option<String>,
}

impl<K, I, C, R> Rule for KeyedRule<K, C, R>
where
    K: Ord + Clone,
    I: IntoIterator<Item = K>,
    C: Fn(&World) -> I,
    R: Fn(&World, &K) -> bool,
{
    fn start(&self) -> Box<dyn Monitor + '_> {
        Box::new(KeyedMonitor {
            rule: self,
            previous: BTreeSet::new(),
            remaining: BTreeMap::new(),
        })
    }
}

struct KeyedMonitor<'a, K, C, R> {
    rule: &'a KeyedRule<K, C, R>,
    previous: BTreeSet<K>,
    remaining: BTreeMap<K, u32>,
}

impl<K, I, C, R> Monitor for KeyedMonitor<'_, K, C, R>
where
    K: Ord + Clone,
    I: IntoIterator<Item = K>,
    C: Fn(&World) -> I,
    R: Fn(&World, &K) -> bool,
{
    fn observe(&mut self, world: &World) -> Result<(), String> {
        for remaining in self.remaining.values_mut() {
            *remaining -= 1;
        }
        let current: BTreeSet<_> = (self.rule.capture)(world).into_iter().collect();
        for key in current.difference(&self.previous) {
            self.remaining
                .entry(key.clone())
                .or_insert(self.rule.updates);
        }
        self.previous = current;
        self.remaining
            .retain(|key, _| !(self.rule.response)(world, key));
        if let Some((key, _)) = self
            .remaining
            .iter()
            .find(|(_, remaining)| **remaining == 0)
        {
            let request =
                (self.rule.label)(key).map_or_else(String::new, |label| format!(" for {label:?}"));
            return Err(format!(
                "response{request} not observed within {} updates",
                self.rule.updates
            ));
        }
        Ok(())
    }

    fn pending(&self, property: &str, out: &mut Vec<PendingResponse>) {
        out.extend(
            self.remaining
                .iter()
                .map(|(key, &updates_remaining)| PendingResponse {
                    property: property.to_owned(),
                    key: (self.rule.label)(key),
                    updates_remaining: Some(updates_remaining),
                }),
        );
    }
}
