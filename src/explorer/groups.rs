use super::{Action, Rng};
use std::ops::Range;

/// Candidate groups for one exploration step. Each call to `offer` defines a
/// group. Weights apply to groups, not individual actions. Nothing here is saved.
#[derive(Default)]
pub struct ActionGroups {
    actions: Vec<Action>,
    groups: Vec<(u32, Range<usize>)>,
}

/// Weighted action families offered at the current step of a swarm run.
/// Use the same family name across steps, even when its targets change.
/// Membership depends on the run seed and name, never the order of offers.
pub struct FuzzActions {
    salt: u64,
    probability_bps: u64,
    included: ActionGroups,
    fallback: ActionGroups,
}

/// Named offers for explicit swarm runs.
pub type SwarmGroups = FuzzActions;

impl FuzzActions {
    pub(super) fn unrestricted() -> Self {
        Self {
            salt: 0,
            probability_bps: 10_000,
            included: ActionGroups::default(),
            fallback: ActionGroups::default(),
        }
    }
    pub(super) fn new(seed: u64) -> Self {
        let mut profile = Rng::new(seed ^ 0xe208_83c1_8c6b_44bd);
        Self {
            salt: profile.next_u64(),
            probability_bps: 3000 + profile.uniform(5000),
            included: ActionGroups::default(),
            fallback: ActionGroups::default(),
        }
    }

    /// Whether the run's profile includes this family (before step-local fallback).
    pub fn includes(&self, family: &str) -> bool {
        if self.probability_bps == 10_000 {
            return true;
        }
        // Fixed FNV-1a over the name, then SplitMix with the run salt: no process-random hash state.
        let hash = family.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        Rng::new(hash ^ self.salt).uniform(10_000) < self.probability_bps
    }

    /// Offer concrete actions under a stable family name. If none of the included
    /// families are eligible, select among the excluded offers with their original weights.
    pub fn offer(&mut self, family: &str, weight: u32, actions: impl IntoIterator<Item = Action>) {
        if self.includes(family) {
            &mut self.included
        } else {
            &mut self.fallback
        }
        .offer(weight, actions);
    }

    pub(super) fn clear(&mut self) {
        self.included.clear();
        self.fallback.clear();
    }

    pub(super) fn choose(&mut self, rng: &mut Rng) -> Result<Action, String> {
        if self.included.groups.is_empty() {
            self.fallback.choose(rng)
        } else {
            self.included.choose(rng)
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn swarm_matches_weighted_selection_over_the_live_subset_or_falls_back() {
        let mut profiles = std::collections::BTreeSet::new();
        for seed in 0..64 {
            let mut swarm = SwarmGroups::new(seed);
            let mut actual = Rng::new(seed);
            let mut expected = actual;
            let names = ["navigate", "interact", "wait"];
            let mask = names.map(|name| swarm.includes(name));
            profiles.insert(mask);
            for live in 0..8 {
                swarm.clear();
                let mut reference = ActionGroups::default();
                let use_subset = mask
                    .iter()
                    .enumerate()
                    .any(|(i, enabled)| *enabled && live & (1 << i) != 0);
                for i in (0..3).rev().filter(|i| live & (1 << i) != 0) {
                    let action = Action::ClickButton {
                        index: i,
                        label: names[i].into(),
                    };
                    let weight = 1 + i as u32;
                    swarm.offer(names[i], weight, [action.clone()]);
                    if !use_subset || mask[i] {
                        reference.offer(weight, [action]);
                    }
                }
                assert_eq!(
                    swarm.choose(&mut actual).unwrap(),
                    reference.choose(&mut expected).unwrap()
                );
                assert_eq!(names.map(|name| swarm.includes(name)), mask);
            }
        }
        assert_eq!(profiles.len(), 8);
    }
}
