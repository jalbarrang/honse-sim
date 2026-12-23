//! Duration scaling (`skill_data.ability_time_usage_*`): how long a skill's
//! effects last, derived from race state at activation.
//!
//! A sibling of [`crate::skills::value_scaling`] and deliberately separate from
//! it (ADR-0008): value usage decides *how much* an effect does, duration usage
//! decides *for how long*. Every alternative has exactly one duration policy, so
//! unlike value scaling it is resolved once per activation rather than once per
//! effect.
//!
//! Mechanics: `docs/race-mechanics/GLOBAL.md` § "Duration scaling". The base
//! duration itself already scales with course distance
//! (`BaseDuration * CourseDistance / 1000`), applied at activation in
//! [`crate::runner`]; this module supplies only the state-dependent multiplier
//! that sits on top of it.

/// HP bands for [`DurationScalingPolicy::MultiplyRemainHp`]. The two tables are
/// the same mechanic with different thresholds, so they are one policy with a
/// band set rather than two policies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HpBands {
    /// Usage 3: Mejiro Bright / Mejiro McQueen.
    Short,
    /// Usage 7: Matikane Tannhauser.
    Long,
}

/// How an alternative's effect duration is scaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationScalingPolicy {
    /// Usage 1: no scaling.
    Direct,
    /// Usage 2: `min(0.8 + DistanceFromTop / 62.5m, 1.6)`.
    MultiplyDistanceDiffTop,
    /// Usage 3 and 7: a tier by remaining HP at activation.
    MultiplyRemainHp(HpBands),
    /// Usage 4: the duration is fixed at activation and each overtake while the
    /// skill is active adds `1s * CourseDistance / 1000`, up to 3 times
    /// ([`OVERTAKE_EXTENSION_CAP`]).
    IncrementOrderUp,
}

/// A raw duration usage the simulator cannot evaluate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsupportedDurationUsage(pub i32);

impl std::fmt::Display for UnsupportedDurationUsage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unsupported skill duration usage {}", self.0)
    }
}

impl std::error::Error for UnsupportedDurationUsage {}

/// Seconds added per overtake, before the course-distance scaling every skill
/// duration gets.
pub const OVERTAKE_EXTENSION_SECONDS: f64 = 1.0;

/// Overtakes that can extend an [`DurationScalingPolicy::IncrementOrderUp`]
/// skill.
pub const OVERTAKE_EXTENSION_CAP: u8 = 3;

impl DurationScalingPolicy {
    /// Map a raw `ability_time_usage` code onto a policy.
    ///
    /// Usages 5, 6 (blocked-side time) are documented but need a per-runner
    /// blocked-side tracker the engine does not keep, so they are rejected
    /// here; no skill in the current data carries one.
    pub fn from_usage(duration_usage: Option<i32>) -> Result<Self, UnsupportedDurationUsage> {
        match duration_usage {
            None | Some(1) => Ok(Self::Direct),
            Some(2) => Ok(Self::MultiplyDistanceDiffTop),
            Some(3) => Ok(Self::MultiplyRemainHp(HpBands::Short)),
            Some(7) => Ok(Self::MultiplyRemainHp(HpBands::Long)),
            Some(4) => Ok(Self::IncrementOrderUp),
            Some(value) => Err(UnsupportedDurationUsage(value)),
        }
    }

    /// Whether an overtake while the effect is active extends its timer.
    pub fn extends_per_overtake(self) -> bool {
        matches!(self, Self::IncrementOrderUp)
    }
}

/// Multiplier for [`DurationScalingPolicy::MultiplyDistanceDiffTop`].
///
/// `DistanceFromTop` is in meters; the formula is uncapped at the bottom by
/// construction (it can never go below 0.8 at a zero gap).
pub fn distance_diff_top_multiplier(distance_from_top: f64) -> f64 {
    (0.8 + distance_from_top / 62.5).min(1.6)
}

/// Multiplier for [`DurationScalingPolicy::MultiplyRemainHp`], given the
/// runner's absolute HP remaining at activation.
pub fn remain_hp_multiplier(bands: HpBands, health: f64) -> f64 {
    match bands {
        HpBands::Short => match health {
            h if h < 2000.0 => 1.0,
            h if h < 2400.0 => 1.5,
            h if h < 2600.0 => 2.0,
            h if h < 2800.0 => 2.2,
            h if h < 3000.0 => 2.5,
            h if h < 3200.0 => 3.0,
            h if h < 3500.0 => 3.5,
            _ => 4.0,
        },
        HpBands::Long => match health {
            h if h < 1500.0 => 1.0,
            h if h < 1800.0 => 1.5,
            h if h < 2000.0 => 2.0,
            h if h < 2100.0 => 2.5,
            _ => 3.0,
        },
    }
}

/// The multiplier a policy applies to a duration at activation.
///
/// `distance_from_top` is `None` when the activation has no field context (a
/// random-gold cascade). Those skills then run at their base duration: the
/// formula's floor is 0.8x, so assuming 1.0 here understates rather than
/// inventing an advantage, and no random-gold-summoned skill in the data carries
/// this policy.
pub fn initial_multiplier(
    policy: DurationScalingPolicy,
    health: f64,
    distance_from_top: Option<f64>,
) -> f64 {
    match policy {
        DurationScalingPolicy::Direct | DurationScalingPolicy::IncrementOrderUp => 1.0,
        DurationScalingPolicy::MultiplyRemainHp(bands) => remain_hp_multiplier(bands, health),
        DurationScalingPolicy::MultiplyDistanceDiffTop => {
            distance_from_top.map_or(1.0, distance_diff_top_multiplier)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_diff_top_climbs_and_caps() {
        assert_eq!(distance_diff_top_multiplier(0.0), 0.8);
        assert!((distance_diff_top_multiplier(25.0) - 1.2).abs() < 1e-12);
        // 0.8 + 50/62.5 = 1.6, the cap.
        assert!((distance_diff_top_multiplier(50.0) - 1.6).abs() < 1e-12);
        assert_eq!(distance_diff_top_multiplier(500.0), 1.6);
    }

    #[test]
    fn remain_hp_short_bands() {
        assert_eq!(remain_hp_multiplier(HpBands::Short, 1999.0), 1.0);
        assert_eq!(remain_hp_multiplier(HpBands::Short, 2000.0), 1.5);
        assert_eq!(remain_hp_multiplier(HpBands::Short, 2399.0), 1.5);
        assert_eq!(remain_hp_multiplier(HpBands::Short, 2400.0), 2.0);
        assert_eq!(remain_hp_multiplier(HpBands::Short, 2600.0), 2.2);
        assert_eq!(remain_hp_multiplier(HpBands::Short, 2800.0), 2.5);
        assert_eq!(remain_hp_multiplier(HpBands::Short, 3000.0), 3.0);
        assert_eq!(remain_hp_multiplier(HpBands::Short, 3200.0), 3.5);
        assert_eq!(remain_hp_multiplier(HpBands::Short, 3500.0), 4.0);
        assert_eq!(remain_hp_multiplier(HpBands::Short, 5000.0), 4.0);
    }

    #[test]
    fn remain_hp_long_bands() {
        assert_eq!(remain_hp_multiplier(HpBands::Long, 1499.0), 1.0);
        assert_eq!(remain_hp_multiplier(HpBands::Long, 1500.0), 1.5);
        assert_eq!(remain_hp_multiplier(HpBands::Long, 1800.0), 2.0);
        assert_eq!(remain_hp_multiplier(HpBands::Long, 2000.0), 2.5);
        assert_eq!(remain_hp_multiplier(HpBands::Long, 2100.0), 3.0);
        assert_eq!(remain_hp_multiplier(HpBands::Long, 9000.0), 3.0);
    }

    #[test]
    fn usage_codes_map_to_policies() {
        assert_eq!(
            DurationScalingPolicy::from_usage(None),
            Ok(DurationScalingPolicy::Direct)
        );
        assert_eq!(
            DurationScalingPolicy::from_usage(Some(1)),
            Ok(DurationScalingPolicy::Direct)
        );
        assert_eq!(
            DurationScalingPolicy::from_usage(Some(2)),
            Ok(DurationScalingPolicy::MultiplyDistanceDiffTop)
        );
        assert_eq!(
            DurationScalingPolicy::from_usage(Some(3)),
            Ok(DurationScalingPolicy::MultiplyRemainHp(HpBands::Short))
        );
        assert_eq!(
            DurationScalingPolicy::from_usage(Some(7)),
            Ok(DurationScalingPolicy::MultiplyRemainHp(HpBands::Long))
        );
        assert_eq!(
            DurationScalingPolicy::from_usage(Some(4)),
            Ok(DurationScalingPolicy::IncrementOrderUp)
        );
        assert_eq!(
            DurationScalingPolicy::from_usage(Some(5)),
            Err(UnsupportedDurationUsage(5))
        );
    }

    #[test]
    fn distance_policy_without_a_field_falls_back_to_the_base_duration() {
        assert_eq!(
            initial_multiplier(DurationScalingPolicy::MultiplyDistanceDiffTop, 4000.0, None),
            1.0
        );
        assert_eq!(
            initial_multiplier(
                DurationScalingPolicy::MultiplyDistanceDiffTop,
                4000.0,
                Some(50.0)
            ),
            1.6
        );
    }
}
