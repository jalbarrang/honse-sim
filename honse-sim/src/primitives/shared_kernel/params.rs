//! Race-wide input **value objects** shared across contexts: [`StatLine`] and
//! [`RaceParameters`].
//!
//! These are immutable configuration the simulation reads but never mutates.
//! They live in the shared kernel because the skills condition sub-domain (an
//! anti-corruption seam) needs them without depending on the `racing` context.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::shared_kernel::ids::SkillId;
use crate::shared_kernel::language::{
    Grade, GroundCondition, Season, Strategy, TimeOfDay, Weather,
};
use crate::shared_kernel::rng::{Prng, Xoshiro256StarStar};

/// Inclusive order-rate band assumed for each race phase, in **percent** of the
/// field (0..=100), indexed by `Phase::index()`. Vacuum-mode only: a synthetic
/// stand-in for real positions, not a game mechanic.
///
/// The band is where the runner is assumed to be **by the end** of that phase.
/// Once the anchors are drawn the runner moves between them, which is what lets a
/// closing style pass through a position instead of sitting in it
/// (`docs/adr/0005` in the app, `OrderTrajectory` here).
pub type PhaseOrderRateRanges = [(u32, u32); 4];

/// The order the runner enters each phase in, plus the order it finishes in.
///
/// Five anchors for four phases: early, mid, late, last spurt, finish. Between
/// consecutive anchors the order moves linearly, so the runner climbs or falls
/// through the race instead of being frozen inside one phase's band. Anchors at
/// the phase boundaries keep the trajectory continuous, and each band describes
/// the order held **by the end of its phase** (the finish for the last one).
pub type OrderTrajectory = [u32; 5];

/// The fraction of the race distance at each trajectory anchor: the four phase
/// boundaries in `[0, 1]`.
pub const ORDER_ANCHOR_FRACTIONS: [f64; 5] = [0.0, 1.0 / 6.0, 2.0 / 3.0, 5.0 / 6.0, 1.0];

/// The order the trajectory holds at `distance`, as the integer position a runner
/// would be graded at.
///
/// Anchors sit on the phase boundaries, so this is a linear interpolation inside
/// the phase the distance falls in. A point band (equal anchors) stays put, which
/// keeps a caller that wants a guarantee working.
pub fn order_at_distance(trajectory: OrderTrajectory, distance: f64, course_distance: f64) -> u32 {
    let total = course_distance.max(1.0);
    let fraction = (distance / total).clamp(0.0, 1.0);
    let last = ORDER_ANCHOR_FRACTIONS.len() - 1;

    for index in 0..last {
        let (from, to) = (
            ORDER_ANCHOR_FRACTIONS[index],
            ORDER_ANCHOR_FRACTIONS[index + 1],
        );
        if fraction > to && index + 1 < last {
            continue;
        }

        let span = to - from;
        let t = if span > 0.0 {
            (fraction - from) / span
        } else {
            0.0
        };
        let start = f64::from(trajectory[index]);
        let end = f64::from(trajectory[index + 1]);

        return (start + (end - start) * t).round().max(1.0) as u32;
    }

    trajectory[last]
}

/// The position the game grades an `order_rate` as: `round(num * rate / 100)`,
/// clamped into the field. Rounding, not flooring, because that is how the game
/// resolves `order_rate` conditions, and clamping so 0% is the leader and 100% is
/// last rather than outside the field.
pub fn rate_to_position(rate: u32, num_umas: u32) -> u32 {
    let num = num_umas.max(1);
    let position = (f64::from(num) * (f64::from(rate) / 100.0)).round() as u32;

    position.clamp(1, num)
}

/// One trajectory drawn from `ranges`: the order entering each phase, plus the
/// order at the finish, which comes from the last spurt's band.
///
/// A band says where a runner *may* be entering a phase. The vacuum engine reads
/// conditions as static filters, so a band read existentially makes an
/// order-gated skill fire in every sample, which states what the band allows
/// rather than what the race does; freezing one drawn position per phase fixes
/// that but cannot express a runner *moving* through a position, which is exactly
/// what a closing skill waits for.
///
/// Drawing anchors instead and interpolating between them keeps both halves: the
/// band is the assumption, the draw is the realization, and the runner climbs
/// between anchors. The draw is triangular with its peak at the band's midpoint —
/// the middle of a band is its median by construction — and a band that renders
/// to one position stays a point mass, so a caller that wants a guarantee still
/// gets one.
///
/// Determinism: the draw depends only on `master_seed` and `round_index`, never on
/// hidden state, so `Race::prepare_round_at` reproduces a round on its own and a
/// chunked batch stitches back into one run.
pub fn sample_order_trajectory(
    ranges: PhaseOrderRateRanges,
    num_umas: u32,
    master_seed: u64,
    round_index: usize,
) -> OrderTrajectory {
    // Fold the round in with the golden-ratio odd constant so consecutive rounds
    // land on unrelated streams rather than adjacent seeds of one sequence.
    let seed = master_seed ^ (round_index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut rng = Xoshiro256StarStar::from_u64_seed(seed);
    let mut draw = |(lo, hi): (u32, u32)| {
        sample_order(
            rate_to_position(lo, num_umas),
            rate_to_position(hi, num_umas),
            num_umas,
            &mut rng,
        )
    };

    // Four phase ends, and one more draw from the early band for the start: the
    // order at the gate is a scrum, so a runner is assumed to settle into early
    // rather than to enter it at a measured position.
    [
        draw(ranges[0]),
        draw(ranges[0]),
        draw(ranges[1]),
        draw(ranges[2]),
        draw(ranges[3]),
    ]
}

/// The median trajectory a band set stands for: one anchor per phase boundary,
/// at the middle of that band.
///
/// A preview has no race and no seed, so it cannot draw. The middle of a band is
/// its median by construction, which is the position the band itself says is most
/// likely, so that is what a preview reads: the median runner rather than one
/// arbitrary realization. A band that renders to a single position stays a point
/// mass, which is how a caller's "what if the runner sat exactly here" probe
/// works.
pub fn median_order_trajectory(ranges: PhaseOrderRateRanges, num_umas: u32) -> OrderTrajectory {
    let at = |(lo, hi): (u32, u32)| {
        let middle = ((f64::from(lo) + f64::from(hi)) / 2.0).round() as u32;
        rate_to_position(middle, num_umas)
    };

    [
        at(ranges[0]),
        at(ranges[0]),
        at(ranges[1]),
        at(ranges[2]),
        at(ranges[3]),
    ]
}

/// One triangular draw over `[lo, hi]`, clamped into the field.
fn sample_order(lo: u32, hi: u32, num_umas: u32, rng: &mut impl Prng) -> u32 {
    let hi = hi.clamp(1, num_umas.max(1));
    let lo = lo.clamp(1, hi);
    if lo == hi {
        return lo;
    }

    let span = u64::from(hi - lo + 1);
    // The mean of two uniforms is triangular on [0, 1), peaked at 1/2.
    let t = (rng.random() + rng.random()) / 2.0;
    let offset = ((t * span as f64) as u64).min(span - 1);

    lo + offset as u32
}

/// A runner's five core stats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatLine {
    /// Speed stat.
    pub speed: i32,
    /// Stamina stat.
    pub stamina: i32,
    /// Power stat.
    pub power: i32,
    /// Guts stat.
    pub guts: i32,
    /// Wit (wisdom) stat.
    pub wit: i32,
}

/// Race-wide parameters (track conditions, field composition, …) supplied as
/// input to the simulation and read by skill conditions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RaceParameters {
    /// Ground (track) condition.
    pub ground: GroundCondition,
    /// Weather.
    pub weather: Weather,
    /// Season.
    pub season: Season,
    /// Time of day.
    pub time_of_day: TimeOfDay,
    /// Race grade.
    pub grade: Grade,
    /// Number of runners in the field.
    #[serde(default)]
    pub num_umas: Option<u32>,
    /// Per-phase order-rate bands this runner is assumed to hold, in percent of
    /// the field (used by order conditions). `None` leaves order conditions
    /// unconstrained.
    #[serde(default)]
    pub order_rate_ranges: Option<PhaseOrderRateRanges>,
    /// This round's realization of those anchors: the order entering each phase
    /// and at the finish, written by the vacuum engine before conditions are
    /// resolved. The condition filters read this, never the assumption above.
    #[serde(default)]
    pub sampled_order_trajectory: Option<OrderTrajectory>,
    /// The skill currently being evaluated, when relevant.
    #[serde(default)]
    pub skill_id: Option<SkillId>,
    /// Count of runners per strategy in the field.
    #[serde(default)]
    pub strategy_counts: Option<HashMap<Strategy, u32>>,
    /// Running style of the most popular runner (popularity rank 1), when the
    /// field's popularity is known.
    #[serde(default)]
    pub favorite_strategy: Option<Strategy>,
    /// Count of common (shared) skills across the field, keyed by skill id.
    #[serde(default)]
    pub common_skills: Option<HashMap<String, u32>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_line_round_trips() {
        let stats = StatLine {
            speed: 1200,
            stamina: 900,
            power: 800,
            guts: 600,
            wit: 700,
        };
        let json = serde_json::to_string(&stats).expect("serialize");
        let back: StatLine = serde_json::from_str(&json).expect("parse");
        assert_eq!(back, stats);
    }

    #[test]
    fn race_parameters_round_trips() {
        // Numeric-enum -> domain translation lives in the wasm `dto.rs` boundary
        // layer; core round-trips through its own symmetric serde representation.
        let params = RaceParameters {
            ground: GroundCondition::Firm,
            weather: Weather::Sunny,
            season: Season::Spring,
            time_of_day: TimeOfDay::Midday,
            grade: Grade::G1,
            num_umas: Some(18),
            order_rate_ranges: Some([(0, 0), (0, 17), (17, 28), (0, 50)]),
            sampled_order_trajectory: None,
            skill_id: None,
            strategy_counts: None,
            favorite_strategy: None,
            common_skills: None,
        };
        let json = serde_json::to_string(&params).expect("serialize");
        assert!(json.contains("\"timeOfDay\":"), "json was: {json}");
        assert!(
            json.contains("\"orderRateRanges\":"),
            "percentages must be named as such on the wire: {json}"
        );
        let back: RaceParameters = serde_json::from_str(&json).expect("parse");
        assert_eq!(back, params);
        assert_eq!(
            back.order_rate_ranges,
            Some([(0, 0), (0, 17), (17, 28), (0, 50)])
        );
    }

    /// A preview reads the middle of each band: that is the band's median, and it
    /// is the only seed-free answer a preview can give.
    #[test]
    fn a_preview_reads_the_median_of_each_band() {
        // End Closer late bands: 44-89% has its middle at 67%, which is 6th, and
        // 11-56% has its middle at 34%, which is 3rd.
        let closer = median_order_trajectory([(89, 100), (44, 89), (22, 67), (11, 56)], 9);
        assert_eq!(closer, [9, 9, 6, 4, 3]);

        // A point band is its own median.
        assert_eq!(
            median_order_trajectory([(44, 44), (44, 44), (44, 44), (44, 44)], 9),
            [4, 4, 4, 4, 4]
        );
    }

    /// `order_rate` rounds to a position, so 65% of nine runners is 6th — and the
    /// ends clamp into the field rather than falling outside it.
    #[test]
    fn a_rate_grades_to_the_position_the_game_reads() {
        assert_eq!(rate_to_position(65, 9), 6);
        assert_eq!(rate_to_position(70, 9), 6);
        assert_eq!(rate_to_position(50, 9), 5);
        assert_eq!(rate_to_position(65, 12), 8);
        assert_eq!(rate_to_position(0, 9), 1);
        assert_eq!(rate_to_position(100, 9), 9);
        assert_eq!(rate_to_position(100, 6), 6);
    }

    /// A band that renders to one position is a guarantee: the draw can only be
    /// that position, at every anchor.
    #[test]
    fn a_point_band_draws_itself() {
        // 44% of nine is 4th, 11% is 1st, 78% is 7th, 100% is 9th. The start and
        // the first boundary both come from the early band.
        let trajectory =
            sample_order_trajectory([(44, 44), (11, 11), (78, 78), (100, 100)], 9, 123, 0);
        assert_eq!(trajectory, [4, 4, 1, 7, 9]);
    }

    #[test]
    fn sampling_is_stable_for_a_seed_and_round() {
        let ranges = [(67, 89), (56, 78), (44, 67), (11, 44)];
        assert_eq!(
            sample_order_trajectory(ranges, 9, 4242, 7),
            sample_order_trajectory(ranges, 9, 4242, 7),
        );
    }

    /// Consecutive rounds must not repeat the same draw, or a batch would look
    /// like one round measured many times.
    #[test]
    fn consecutive_rounds_vary() {
        let ranges = [(67, 89), (56, 78), (44, 67), (11, 44)];
        let draws: Vec<_> = (0..16)
            .map(|round| sample_order_trajectory(ranges, 9, 4242, round))
            .collect();
        let distinct: std::collections::HashSet<_> = draws.iter().collect();
        assert!(
            distinct.len() >= 12,
            "expected varied draws, got {} distinct of 16",
            distinct.len()
        );
    }

    /// The band's middle is its median, and the ends are less likely: the share
    /// of drawn opening positions must follow the triangular weights rather than
    /// spread evenly.
    #[test]
    fn draws_follow_the_triangular_weights() {
        let mut counts = [0u32; 9];
        let rounds: u32 = 20_000;
        for round in 0..rounds as usize {
            // 44-67% of nine runners renders to 4th-6th.
            let trajectory =
                sample_order_trajectory([(44, 67), (44, 67), (44, 67), (44, 67)], 9, 99, round);
            counts[trajectory[0] as usize - 1] += 1;
        }

        // [4, 6] has three integers, so the triangular masses are 2/9, 5/9, 2/9.
        for (position, expected) in [(4, 2.0 / 9.0), (5, 5.0 / 9.0), (6, 2.0 / 9.0)] {
            let share = f64::from(counts[position - 1]) / f64::from(rounds);
            assert!(
                (share - expected).abs() < 0.02,
                "position {position}: share {share:.3}, expected {expected:.3}"
            );
        }
        // Nothing outside the band.
        assert_eq!(counts[0] + counts[1] + counts[2], 0);
        assert_eq!(counts[6] + counts[7] + counts[8], 0);
    }

    /// A band wider than the field must not invent positions above it.
    #[test]
    fn draws_stay_inside_the_field() {
        for round in 0..500 {
            let trajectory =
                sample_order_trajectory([(0, 100), (0, 100), (0, 100), (0, 100)], 6, 7, round);
            for order in trajectory {
                assert!(
                    (1..=6).contains(&order),
                    "drew {order} outside a 6-runner field"
                );
            }
        }
    }

    /// The trajectory is what makes a runner *move*: anchors on the phase
    /// boundaries, linear in between, rounded to the position it would be graded
    /// at. A closing style passes through the positions in between.
    #[test]
    fn the_trajectory_interpolates_between_phase_anchors() {
        // Enters early 8th, mid 8th, late 7th, last spurt 1st, finishes 1st.
        let trajectory: OrderTrajectory = [8, 8, 7, 1, 1];
        let distance = 1600.0;

        assert_eq!(order_at_distance(trajectory, 0.0, distance), 8);
        assert_eq!(order_at_distance(trajectory, distance / 6.0, distance), 8);
        assert_eq!(
            order_at_distance(trajectory, distance * 2.0 / 3.0, distance),
            7
        );
        // Half way through the late phase it is between 7th and 1st.
        assert_eq!(order_at_distance(trajectory, distance * 0.75, distance), 4);
        assert_eq!(
            order_at_distance(trajectory, distance * 5.0 / 6.0, distance),
            1
        );
        assert_eq!(order_at_distance(trajectory, distance, distance), 1);
    }

    /// A point band stays put, so a caller that wants a guarantee still gets one.
    #[test]
    fn a_flat_trajectory_holds_its_position() {
        let trajectory: OrderTrajectory = [6, 6, 6, 6, 6];

        for fraction in [0.0, 0.2, 0.5, 0.8, 1.0] {
            assert_eq!(order_at_distance(trajectory, 1600.0 * fraction, 1600.0), 6);
        }
    }
}
