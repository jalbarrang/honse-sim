//! Full-sim proximity dynamic conditions.
//!
//! Port of `full-sim/proximity-conditions.ts`. These count or detect nearby
//! runners (ahead, behind, in adjacent lanes) using the snapshots exposed by
//! [`RunnerView`].

use crate::race_support::in_vision_cone;
use crate::skills::condition::dynamic::{
    bool_num, compare, held_for, register_dynamic_condition, DynamicCondition, RunnerSnapshot,
    RunnerView,
};
use crate::skills::condition::timers::TimedState;

const NEAR_DISTANCE_METERS: f64 = 3.0;
const BASHIN_METERS: f64 = 2.5;
const NEAR_COUNT_LANE_MULTIPLIER: f64 = 3.0;
const SURROUNDED_LANE_MULTIPLIER: f64 = 1.0;

fn lane_threshold(runner: &dyn RunnerView, multiplier: f64) -> f64 {
    runner.horse_lane() * multiplier
}

fn within_distance(runner: &dyn RunnerView, other: &RunnerSnapshot, max_distance: f64) -> bool {
    (other.position - runner.position()).abs() <= max_distance
}

fn within_lane(runner: &dyn RunnerView, other: &RunnerSnapshot, lane_threshold: f64) -> bool {
    (other.current_lane - runner.current_lane()).abs() <= lane_threshold
}

fn is_ahead_of(runner: &dyn RunnerView, other: &RunnerSnapshot) -> bool {
    other.position > runner.position()
}

fn is_behind_of(runner: &dyn RunnerView, other: &RunnerSnapshot) -> bool {
    other.position < runner.position()
}

fn nearest_runner_behind(runner: &dyn RunnerView) -> Option<RunnerSnapshot> {
    let mut nearest: Option<RunnerSnapshot> = None;
    let mut nearest_distance = f64::INFINITY;
    for snapshot in runner.other_snapshots() {
        if !is_behind_of(runner, snapshot) {
            continue;
        }
        let distance = runner.position() - snapshot.position;
        if distance < nearest_distance {
            nearest_distance = distance;
            nearest = Some(*snapshot);
        }
    }
    nearest
}

fn nearest_runner_infront(runner: &dyn RunnerView) -> Option<RunnerSnapshot> {
    let mut nearest: Option<RunnerSnapshot> = None;
    let mut nearest_distance = f64::INFINITY;
    for snapshot in runner.other_snapshots() {
        if !is_ahead_of(runner, snapshot) {
            continue;
        }
        let distance = snapshot.position - runner.position();
        if distance < nearest_distance {
            nearest_distance = distance;
            nearest = Some(*snapshot);
        }
    }
    nearest
}

/// Register every proximity dynamic condition.
pub fn register_proximity_conditions() {
    register_dynamic_condition("near_count", |arg, cmp| {
        DynamicCondition::new(move |r| {
            let threshold = lane_threshold(r, NEAR_COUNT_LANE_MULTIPLIER);
            let count = r
                .other_snapshots()
                .iter()
                .filter(|s| {
                    within_distance(r, s, NEAR_DISTANCE_METERS) && within_lane(r, s, threshold)
                })
                .count();
            compare(count as f64, arg as f64, cmp)
        })
    });

    // Runners close in front of the observer (near_count filtered to ahead).
    register_dynamic_condition("near_infront_count", |arg, cmp| {
        DynamicCondition::new(move |r| {
            let threshold = lane_threshold(r, NEAR_COUNT_LANE_MULTIPLIER);
            let position = r.position();
            let count = r
                .other_snapshots()
                .iter()
                .filter(|s| {
                    s.position > position
                        && within_distance(r, s, NEAR_DISTANCE_METERS)
                        && within_lane(r, s, threshold)
                })
                .count();
            compare(count as f64, arg as f64, cmp)
        })
    });

    register_dynamic_condition("is_surrounded", |arg, cmp| {
        DynamicCondition::new(move |r| {
            let threshold = lane_threshold(r, SURROUNDED_LANE_MULTIPLIER);
            let mut ahead = false;
            let mut behind = false;
            for snapshot in r.other_snapshots() {
                if !within_distance(r, snapshot, NEAR_DISTANCE_METERS)
                    || !within_lane(r, snapshot, threshold)
                {
                    continue;
                }
                if is_ahead_of(r, snapshot) {
                    ahead = true;
                } else if is_behind_of(r, snapshot) {
                    behind = true;
                }
            }
            compare(bool_num(ahead && behind), arg as f64, cmp)
        })
    });

    register_dynamic_condition("bashin_diff_behind", |arg, cmp| {
        DynamicCondition::new(move |r| match nearest_runner_behind(r) {
            Some(nearest) => {
                let bashin_diff = (r.position() - nearest.position) / BASHIN_METERS;
                compare(bashin_diff, arg as f64, cmp)
            }
            None => false,
        })
    });

    register_dynamic_condition("bashin_diff_infront", |arg, cmp| {
        DynamicCondition::new(move |r| match nearest_runner_infront(r) {
            Some(nearest) => {
                let bashin_diff = (nearest.position - r.position()) / BASHIN_METERS;
                compare(bashin_diff, arg as f64, cmp)
            }
            None => false,
        })
    });

    // Whether the next runner behind sits closer to the inner fence.
    register_dynamic_condition("is_behind_in", |arg, cmp| {
        DynamicCondition::new(move |r| {
            let behind_is_inside = nearest_runner_behind(r)
                .is_some_and(|behind| behind.current_lane < r.current_lane());
            compare(bool_num(behind_is_inside), arg as f64, cmp)
        })
    });

    register_dynamic_condition("behind_near_lane_time", |arg, cmp| {
        held_for(TimedState::NearBehind, arg, cmp)
    });
    register_dynamic_condition("behind_near_lane_time_set1", |arg, cmp| {
        held_for(TimedState::NearBehindSet1, arg, cmp)
    });
    register_dynamic_condition("infront_near_lane_time", |arg, cmp| {
        held_for(TimedState::NearInfront, arg, cmp)
    });

    register_dynamic_condition("visiblehorse", |arg, cmp| {
        DynamicCondition::new(move |r| {
            // The same cone the gaze debuffs target through — docs/
            // race-mechanics/chapters/07-lane.md § Vision. It was a constant
            // 11.5 HL window before vision skills were modeled; reading the
            // runner's live visible distance is what makes Clairvoyance and
            // Illusionist move this count.
            let count = r
                .other_snapshots()
                .iter()
                .filter(|s| {
                    in_vision_cone(
                        s.position - r.position(),
                        s.current_lane - r.current_lane(),
                        r.horse_lane(),
                        r.visible_distance(),
                    )
                })
                .count();
            compare(count as f64, arg as f64, cmp)
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::condition::dynamic::get_dynamic_condition;
    use crate::skills::condition::operator::CmpKind;

    #[derive(Default)]
    struct TestRunner {
        position: f64,
        current_lane: f64,
        snapshots: Vec<RunnerSnapshot>,
    }

    impl RunnerView for TestRunner {
        fn position(&self) -> f64 {
            self.position
        }
        fn current_lane(&self) -> f64 {
            self.current_lane
        }
        fn horse_lane(&self) -> f64 {
            1.0
        }
        fn other_snapshots(&self) -> &[RunnerSnapshot] {
            &self.snapshots
        }
    }

    fn snap(position: f64, lane: f64) -> RunnerSnapshot {
        RunnerSnapshot {
            position,
            current_lane: lane,
            current_speed: 0.0,
        }
    }

    #[test]
    fn near_count_counts_runners_within_window() {
        register_proximity_conditions();
        let factory = get_dynamic_condition("near_count").expect("registered");
        let cond = factory(2, CmpKind::Gte);

        let crowded = TestRunner {
            position: 100.0,
            snapshots: vec![snap(101.0, 0.0), snap(99.0, 1.0), snap(120.0, 0.0)],
            ..Default::default()
        };
        assert!(cond.eval(&crowded)); // two within 3m & lane window

        let sparse = TestRunner {
            position: 100.0,
            snapshots: vec![snap(101.0, 0.0)],
            ..Default::default()
        };
        assert!(!cond.eval(&sparse));
    }

    #[test]
    fn is_surrounded_requires_both_sides() {
        register_proximity_conditions();
        let factory = get_dynamic_condition("is_surrounded").expect("registered");
        let cond = factory(1, CmpKind::Eq);

        let surrounded = TestRunner {
            position: 100.0,
            snapshots: vec![snap(102.0, 0.0), snap(98.0, 0.0)],
            ..Default::default()
        };
        assert!(cond.eval(&surrounded));

        let only_ahead = TestRunner {
            position: 100.0,
            snapshots: vec![snap(102.0, 0.0)],
            ..Default::default()
        };
        assert!(!cond.eval(&only_ahead));
    }

    #[test]
    fn bashin_diff_infront_uses_nearest_runner() {
        register_proximity_conditions();
        let factory = get_dynamic_condition("bashin_diff_infront").expect("registered");
        let cond = factory(1, CmpKind::Lte);

        // nearest infront is 2m ahead -> 2/2.5 = 0.8 <= 1
        let runner = TestRunner {
            position: 100.0,
            snapshots: vec![snap(102.0, 0.0), snap(110.0, 0.0)],
            ..Default::default()
        };
        assert!(cond.eval(&runner));

        let none_infront = TestRunner {
            position: 100.0,
            snapshots: vec![snap(98.0, 0.0)],
            ..Default::default()
        };
        assert!(!cond.eval(&none_infront));
    }

    #[test]
    fn is_behind_in_reads_the_lane_of_the_next_runner_behind() {
        register_proximity_conditions();
        let cond = get_dynamic_condition("is_behind_in").expect("registered")(1, CmpKind::Eq);
        let with = |snapshots| TestRunner {
            position: 100.0,
            current_lane: 2.0,
            snapshots,
        };
        assert!(cond.eval(&with(vec![snap(98.0, 1.0), snap(90.0, 5.0)])));
        assert!(!cond.eval(&with(vec![snap(98.0, 5.0), snap(90.0, 1.0)])));
        // Runners ahead never count, and nobody behind means no.
        assert!(!cond.eval(&with(vec![snap(102.0, 1.0)])));
    }
}
