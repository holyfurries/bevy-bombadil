use super::{Monitor, PendingResponse, Rule, TemporalProperty, virtual_now};
use bevy::prelude::World;
use std::{collections::VecDeque, time::Duration};

impl TemporalProperty {
    /// On each completed update (including startup), check that at most `maximum`
    /// occurrences fall in `(now - window, now]` on Bevy's virtual clock. Supply
    /// only the number newly observed on this update, not a cumulative counter.
    /// A zero-length window is empty. This safety property never reports pending.
    pub fn count_within(
        name: impl Into<String>,
        window: Duration,
        maximum: u32,
        count: impl Fn(&World) -> u32 + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            rule: Box::new(CountWithin {
                window,
                maximum,
                count,
            }),
        }
    }
}

struct CountWithin<F> {
    window: Duration,
    maximum: u32,
    count: F,
}
impl<F: Fn(&World) -> u32> Rule for CountWithin<F> {
    fn start(&self) -> Box<dyn Monitor + '_> {
        Box::new(CountMonitor {
            rule: self,
            buckets: VecDeque::new(),
            total: 0,
        })
    }
}
struct CountMonitor<'a, F> {
    rule: &'a CountWithin<F>,
    buckets: VecDeque<(Duration, u32)>,
    total: u32,
}
impl<F: Fn(&World) -> u32> Monitor for CountMonitor<'_, F> {
    fn observe(&mut self, world: &World) -> Result<(), String> {
        let now = virtual_now(world)?;
        while self
            .buckets
            .front()
            .is_some_and(|&(time, _)| now.saturating_sub(time) >= self.rule.window)
        {
            self.total -= self.buckets.pop_front().expect("checked front").1;
        }
        if self.rule.window.is_zero() {
            return Ok(());
        }
        let count = (self.rule.count)(world);
        if count == 0 {
            return Ok(());
        }
        let total = u64::from(self.total) + u64::from(count);
        if total > u64::from(self.rule.maximum) {
            return Err(format!(
                "{total} occurrences in {:?} of virtual time (maximum {})",
                self.rule.window, self.rule.maximum
            ));
        }
        self.total += count;
        // At most one bucket per nonempty timestamp, including while paused.
        match self.buckets.back_mut() {
            Some((time, n)) if *time == now => *n += count,
            _ => self.buckets.push_back((now, count)),
        }
        Ok(())
    }
    fn pending(&self, _: &str, _: &mut Vec<PendingResponse>) {}
}
