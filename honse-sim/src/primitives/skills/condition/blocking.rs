//! Full-sim blocking / overtake dynamic conditions.
//!
//! Port of `full-sim/blocking-conditions.ts`. Each predicate inspects the
//! observing runner plus the snapshots of every other active runner (read
//! through [`RunnerView`]) to decide whether the runner is blocked in front, to
//! the side, or actively overtaking.

use crate::skills::condition::dynamic::{
    bool_num, compare, held_for, register_dynamic_condition, DynamicCondition, RunnerView,
};
use crate::skills::condition::timers::TimedState;

const FRONT_BLOCK_DISTANCE_METERS: f64 = 5.0;
const FRONT_BLOCK_LANE_MULTIPLIER: f64 = 1.0;
const OVERTAKE_DISTANCE_METERS: f64 = 5.0;
const OVERTAKE_LANE_MULTIPLIER: f64 = 2.0;
const MOVING_LANE_EPSILON: f64 = 0.00001;

fn lane_threshold(runner: &dyn RunnerView, multiplier: f64) -> f64 {
    runner.horse_lane() * multiplier
}

fn has_front_blocking_runner(runner: &dyn RunnerView) -> bool {
    let threshold = lane_threshold(runner, FRONT_BLOCK_LANE_MULTIPLIER);
    runner.other_snapshots().iter().any(|snapshot| {
        let distance_ahead = snapshot.position - runner.position();
        let lane_delta = (snapshot.current_lane - runner.current_lane()).abs();
        distance_ahead > 0.0
            && distance_ahead <= FRONT_BLOCK_DISTANCE_METERS
            && lane_delta <= threshold
    })
}

fn is_overtaking_runner(runner: &dyn RunnerView) -> bool {
    let threshold = lane_threshold(runner, OVERTAKE_LANE_MULTIPLIER);
    runner.other_snapshots().iter().any(|snapshot| {
        let is_faster = runner.current_speed() > snapshot.current_speed;
        let distance_gap = (snapshot.position - runner.position()).abs();
        let lane_delta = (snapshot.current_lane - runner.current_lane()).abs();
        is_faster && distance_gap <= OVERTAKE_DISTANCE_METERS && lane_delta <= threshold
    })
}

/// Register every blocking / overtake dynamic condition.
pub fn register_blocking_conditions() {
    register_dynamic_condition("blocked_front", |arg, cmp| {
        DynamicCondition::new(move |r| {
            compare(bool_num(has_front_blocking_runner(r)), arg as f64, cmp)
        })
    });

    register_dynamic_condition("blocked_front_continuetime", |arg, cmp| {
        held_for(TimedState::BlockedFront, arg, cmp)
    });
    register_dynamic_condition("blocked_all_continuetime", |arg, cmp| {
        held_for(TimedState::BlockedAll, arg, cmp)
    });
    register_dynamic_condition("blocked_side_continuetime", |arg, cmp| {
        held_for(TimedState::BlockedSide, arg, cmp)
    });

    register_dynamic_condition("is_overtake", |arg, cmp| {
        DynamicCondition::new(move |r| compare(bool_num(is_overtaking_runner(r)), arg as f64, cmp))
    });

    register_dynamic_condition("is_move_lane", |arg, cmp| {
        DynamicCondition::new(move |r| {
            let is_moving_lane = r.lane_change_speed().abs() > MOVING_LANE_EPSILON;
            compare(bool_num(is_moving_lane), arg as f64, cmp)
        })
    });

    register_dynamic_condition("overtake_target_time", |arg, cmp| {
        held_for(TimedState::IsOvertakeTarget, arg, cmp)
    });
    register_dynamic_condition("overtake_target_no_order_up_time", |arg, cmp| {
        held_for(TimedState::HasOvertakeTarget, arg, cmp)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::condition::dynamic::{
        get_dynamic_condition, register_all_dynamic_conditions, RunnerSnapshot,
    };
    use crate::skills::condition::operator::CmpKind;
    use crate::skills::condition::timers::ConditionTimers;

    #[derive(Default)]
    struct TestRunner {
        position: f64,
        current_lane: f64,
        current_speed: f64,
        lane_change_speed: f64,
        accumulate_time: f64,
        timers: ConditionTimers,
        snapshots: Vec<RunnerSnapshot>,
    }

    impl RunnerView for TestRunner {
        fn position(&self) -> f64 {
            self.position
        }
        fn current_lane(&self) -> f64 {
            self.current_lane
        }
        fn current_speed(&self) -> f64 {
            self.current_speed
        }
        fn lane_change_speed(&self) -> f64 {
            self.lane_change_speed
        }
        fn horse_lane(&self) -> f64 {
            1.0
        }
        fn accumulate_time(&self) -> f64 {
            self.accumulate_time
        }
        fn seconds_held(&self, state: TimedState) -> f64 {
            self.timers.seconds_held(state)
        }
        fn other_snapshots(&self) -> &[RunnerSnapshot] {
            &self.snapshots
        }
    }

    fn snap(position: f64, lane: f64, speed: f64) -> RunnerSnapshot {
        RunnerSnapshot {
            position,
            current_lane: lane,
            current_speed: speed,
        }
    }

    #[test]
    fn front_block_detects_close_runner_ahead_in_lane() {
        register_blocking_conditions();
        let factory = get_dynamic_condition("blocked_front").expect("registered");
        let cond = factory(1, CmpKind::Eq);

        let blocked = TestRunner {
            position: 100.0,
            snapshots: vec![snap(103.0, 0.0, 0.0)],
            ..Default::default()
        };
        assert!(cond.eval(&blocked));

        let too_far = TestRunner {
            position: 100.0,
            snapshots: vec![snap(110.0, 0.0, 0.0)],
            ..Default::default()
        };
        assert!(!cond.eval(&too_far));

        let off_lane = TestRunner {
            position: 100.0,
            snapshots: vec![snap(103.0, 5.0, 0.0)],
            ..Default::default()
        };
        assert!(!cond.eval(&off_lane));
    }

    #[test]
    fn timed_conditions_read_the_run_not_the_race_clock() {
        register_all_dynamic_conditions();
        for (name, state) in [
            ("blocked_front_continuetime", TimedState::BlockedFront),
            ("blocked_side_continuetime", TimedState::BlockedSide),
            ("blocked_all_continuetime", TimedState::BlockedAll),
            ("overtake_target_time", TimedState::IsOvertakeTarget),
            (
                "overtake_target_no_order_up_time",
                TimedState::HasOvertakeTarget,
            ),
            ("infront_near_lane_time", TimedState::NearInfront),
            ("behind_near_lane_time", TimedState::NearBehind),
            ("behind_near_lane_time_set1", TimedState::NearBehindSet1),
        ] {
            let cond = get_dynamic_condition(name).expect("registered")(2, CmpKind::Gte);
            let mut runner = TestRunner {
                accumulate_time: 60.0,
                ..Default::default()
            };
            runner.timers.observe(state, true, 1.0);
            runner.timers.observe(state, true, 1.0);
            assert!(!cond.eval(&runner), "{name} after 1 s");
            runner.timers.observe(state, true, 1.0);
            assert!(cond.eval(&runner), "{name} after 2 s");
        }
    }

    #[test]
    fn overtake_requires_faster_speed_and_proximity() {
        register_blocking_conditions();
        let factory = get_dynamic_condition("is_overtake").expect("registered");
        let cond = factory(1, CmpKind::Eq);

        let overtaking = TestRunner {
            position: 100.0,
            current_speed: 20.0,
            snapshots: vec![snap(103.0, 0.0, 18.0)],
            ..Default::default()
        };
        assert!(cond.eval(&overtaking));

        let slower = TestRunner {
            position: 100.0,
            current_speed: 15.0,
            snapshots: vec![snap(103.0, 0.0, 18.0)],
            ..Default::default()
        };
        assert!(!cond.eval(&slower));
    }

    #[test]
    fn is_move_lane_tracks_lane_change_speed() {
        register_blocking_conditions();
        let factory = get_dynamic_condition("is_move_lane").expect("registered");
        let cond = factory(1, CmpKind::Eq);

        let moving = TestRunner {
            lane_change_speed: 0.5,
            ..Default::default()
        };
        assert!(cond.eval(&moving));

        let still = TestRunner::default();
        assert!(!cond.eval(&still));
    }

    #[test]
    fn register_all_populates_blocking() {
        register_all_dynamic_conditions();
        assert!(get_dynamic_condition("blocked_front").is_some());
        assert!(get_dynamic_condition("overtake_target_time").is_some());
    }
}
