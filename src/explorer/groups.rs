use super::{Action, Rng};
use std::ops::Range;

/// Candidate groups for one exploration step. Each call to `offer` defines a
/// group. Weights apply to groups, not individual actions. Nothing here is saved.
#[derive(Default)]
pub struct ActionGroups {
    actions: Vec<Action>,
    groups: Vec<(u32, Range<usize>)>,
}

impl ActionGroups {
    /// A zero weight disables the group. An empty group contributes no weight.
    pub fn offer(&mut self, weight: u32, actions: impl IntoIterator<Item = Action>) {
        if weight == 0 {
            return;
        }
        let start = self.actions.len();
        self.actions.extend(actions);
        if start < self.actions.len() {
            self.groups.push((weight, start..self.actions.len()));
        }
    }

    pub(super) fn clear(&mut self) {
        self.actions.clear();
        self.groups.clear();
    }

    pub(super) fn choose(&mut self, rng: &mut Rng) -> Result<Action, String> {
        if self.groups.is_empty() {
            return Ok(Action::Tick);
        }
        let total = self
            .groups
            .iter()
            .try_fold(0u64, |sum, (weight, _)| sum.checked_add(u64::from(*weight)))
            .ok_or("sum of group weights exceeds u64")?;
        // A step-local stream keeps later group draws independent of the number
        // of random values consumed when choosing a member (rejection sampling).
        let mut step = Rng::new(rng.next_u64());
        let mut ticket = step.uniform(total);
        for (weight, range) in &self.groups {
            let weight = u64::from(*weight);
            if ticket < weight {
                let index = range.start + step.uniform(range.len() as u64) as usize;
                return Ok(self.actions.swap_remove(index));
            }
            ticket -= weight;
        }
        unreachable!("ticket belongs to one of the nonempty groups")
    }
}
