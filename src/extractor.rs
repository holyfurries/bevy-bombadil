//! Shared, per-update projections of a trial's world.
use crate::Explorer;
use bevy::prelude::{Resource, World};
use std::{
    collections::HashMap,
    marker::PhantomData,
    sync::atomic::{AtomicU64, Ordering},
};

/// Handle to the current sample in the world being checked. Holds no trial state.
pub struct Extractor<T> {
    id: u64,
    marker: PhantomData<fn() -> T>,
}
impl<T> Copy for Extractor<T> {}
impl<T> Clone for Extractor<T> {
    fn clone(&self) -> Self {
        *self
    }
}

#[derive(Resource)]
struct Samples<T: Send + Sync + 'static>(HashMap<u64, T>);
impl<T: Send + Sync + 'static> Default for Samples<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

pub(crate) type Sampler = Box<dyn Fn(&mut World)>;

impl Explorer {
    /// Sample once after each completed update, in registration order, before
    /// observations or properties. New trial worlds never share sampled values.
    pub fn extract<T: Send + Sync + 'static>(
        &mut self,
        read: impl Fn(&World) -> T + 'static,
    ) -> Extractor<T> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("extractor ids exhausted");
        self.samplers.push(Box::new(move |world| {
            let value = read(world);
            world
                .get_resource_or_insert_with(Samples::<T>::default)
                .0
                .insert(id, value);
        }));
        Extractor {
            id,
            marker: PhantomData,
        }
    }
}

impl<T: Send + Sync + 'static> Extractor<T> {
    /// Read after sampling in a world driven by the registering explorer.
    pub fn current(self, world: &World) -> &T {
        world
            .get_resource::<Samples<T>>()
            .and_then(|samples| samples.0.get(&self.id))
            .expect("extractor not sampled in this world")
    }
    /// Register a derived sample on the same explorer, without rereading the source.
    pub fn map<U: Send + Sync + 'static>(
        self,
        explorer: &mut Explorer,
        transform: impl Fn(&T) -> U + 'static,
    ) -> Extractor<U> {
        explorer.extract(move |world| transform(self.current(world)))
    }
}
