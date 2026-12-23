//! How long each timed field state has held without a break.
//!
//! The game's `*_time` / `*_continuetime` conditions ask for an unbroken run
//! ("blocked for 2 seconds"), which a single tick cannot answer. The contested
//! engine folds one reading per state per tick into [`ConditionTimers`]; the
//! conditions read the result through
//! [`RunnerView::seconds_held`](super::dynamic::RunnerView::seconds_held).

/// A field state some condition measures the unbroken duration of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimedState {
    /// Another runner blocks this one in front.
    BlockedFront,
    /// Another runner blocks this one on either side.
    BlockedSide,
    /// Blocked in front and on at least one side.
    BlockedAll,
    /// This runner is an overtake target of another runner.
    IsOvertakeTarget,
    /// This runner has an overtake target and has not gained a place.
    HasOvertakeTarget,
    /// The runner one place ahead is close.
    NearInfront,
    /// The runner one place behind is close.
    NearBehind,
    /// The runner one place behind is inside the wider `_set1` window.
    NearBehindSet1,
}

impl TimedState {
    const COUNT: usize = Self::NearBehindSet1 as usize + 1;
}

/// Seconds each [`TimedState`] has held; `None` while it does not.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ConditionTimers([Option<f64>; TimedState::COUNT]);

impl ConditionTimers {
    /// Fold one tick: the run grows by `dt` while `held`, and starts from zero
    /// on the tick the state is first seen.
    pub fn observe(&mut self, state: TimedState, held: bool, dt: f64) {
        let slot = &mut self.0[state as usize];
        *slot = held.then(|| slot.map_or(0.0, |seconds| seconds + dt));
    }

    /// Break the run, so a state that still holds counts from zero again.
    pub fn restart(&mut self, state: TimedState) {
        self.0[state as usize] = None;
    }

    /// Seconds `state` has held without a break; zero while it does not hold.
    pub fn seconds_held(&self, state: TimedState) -> f64 {
        self.0[state as usize].unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_break_starts_the_run_over() {
        let mut timers = ConditionTimers::default();
        for _ in 0..5 {
            timers.observe(TimedState::BlockedSide, true, 0.5);
        }
        assert_eq!(timers.seconds_held(TimedState::BlockedSide), 2.0);
        assert_eq!(timers.seconds_held(TimedState::BlockedFront), 0.0);

        timers.observe(TimedState::BlockedSide, false, 0.5);
        assert_eq!(timers.seconds_held(TimedState::BlockedSide), 0.0);
        timers.observe(TimedState::BlockedSide, true, 0.5);
        timers.observe(TimedState::BlockedSide, true, 0.5);
        assert_eq!(timers.seconds_held(TimedState::BlockedSide), 0.5);
    }
}
