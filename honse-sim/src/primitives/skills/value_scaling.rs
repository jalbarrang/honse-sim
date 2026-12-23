//! Semantic policies for resolving a skill effect's runtime value.

use crate::shared_kernel::rng::Prng;
use crate::skills::effect::SkillType;
use crate::skills::model::SkillEffectSpec;

/// Multiply-random low factor (30% roll bucket).
pub const MULTIPLY_RANDOM_LOW: f64 = 0.02;
/// Multiply-random high factor (10% roll bucket).
pub const MULTIPLY_RANDOM_HIGH: f64 = 0.04;

/// The value-resolution behavior encoded by `ability_value_usage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueScalingPolicy {
    /// No runtime value scaling.
    Direct,
    /// The effect is multiplied by one random 0×/0.02×/0.04× roll.
    MultiplyRandom,
    /// A tiered multiplier the data extract has **already applied** to the
    /// stored modifier, so this policy resolves to that modifier unchanged.
    ///
    /// Covers every basis whose tiers top out at 1.2×. Usage 12 and 13 then
    /// re-resolve against the runner's own input (see `pre_applied_tier_value`):
    ///
    /// | usage | basis | tier at 1.2× |
    /// |---|---|---|
    /// | 2 | learned-skill count | `min(1 + 0.01 × skills, 1.2)` saturated (20+ skills) |
    /// | 3–7 | Aoharu team stats | ≥3600 combined base stat |
    /// | 10 | climax races won | ≥25 training races won |
    /// | 12 | career fans | ≥160,000 fans |
    /// | 13 | highest raw stat | ≥1100 in the best stat |
    /// | 24 | overseas aptitude | ≥20 summed aptitude |
    ///
    /// Applying a multiplier here as well would double-count what the extract
    /// baked in, so the stored value passes through. A runner below the applied
    /// tier receives a smaller effect in-game than the simulator models — that
    /// optimism is a property of the data, not a default this policy chooses.
    ///
    /// **This policy requires `pre_applied_multiplier`**
    /// ([`crate::skills::model::RawSkillEffect::pre_applied_multiplier`]).
    /// Pre-application is gated per
    /// *skill*, not per usage, so the same usage arrives pre-scaled on one skill
    /// and raw on another — usage 12 does exactly that today. An effect that does
    /// not say which tier was applied is dropped rather than assumed, because
    /// assuming would understate it by up to 1.2× with nothing to notice.
    /// Modeling any of these for real means dividing that multiplier back out
    /// first. See docs/race-mechanics/chapters/06-skills.md § "Value Scaling, Ability Value Usage".
    PreAppliedTier,
    /// Reserved for usage 14, enabled once activated-tag state exists.
    MultiplyActivatedTaggedSkillCount,
    /// Usage 11: multiplied by how many runners the caster passed on a corner
    /// from the late race on (see [`late_corner_overtake_multiplier`]).
    MultiplyLateCornerOvertakeCount,
    /// Usage 19: a flat +0.1 added to the modifier when the caster is at least
    /// [`DISTANCE_DIFF_TOP_THRESHOLD`] behind the leader at activation.
    AddDistanceDiffTop,
}

/// Gap to the leader (meters) at which usage 19 adds its bonus.
pub const DISTANCE_DIFF_TOP_THRESHOLD: f64 = 20.0;
/// Flat modifier usage 19 adds once the gap is reached (+0.1 m/s for Target Speed).
pub const DISTANCE_DIFF_TOP_BONUS: f64 = 0.1;

/// Whether a raw value usage requires *caster* context (read-only activated-skill
/// state) to resolve, and so cannot be resolved for an injected effect that has
/// no caster. Usage 14 counts the caster's activated green skills; usage 19
/// reads the caster's gap to the leader; usage 11 counts the caster's
/// late-race corner overtakes.
pub fn requires_caster_context(value_usage: Option<i32>) -> bool {
    matches!(value_usage, Some(11 | 14 | 19))
}

/// A raw usage the simulator cannot faithfully evaluate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsupportedValueUsage(pub i32);

impl std::fmt::Display for UnsupportedValueUsage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unsupported skill effect value usage {}", self.0)
    }
}

impl std::error::Error for UnsupportedValueUsage {}

impl ValueScalingPolicy {
    /// Convert the source-data usage into a policy supported at this migration step.
    pub fn from_value_usage(value_usage: Option<i32>) -> Result<Self, UnsupportedValueUsage> {
        match value_usage {
            None | Some(1) => Ok(Self::Direct),
            Some(2 | 3..=7 | 10 | 12 | 13 | 24) => Ok(Self::PreAppliedTier),
            Some(8 | 9) => Ok(Self::MultiplyRandom),
            Some(11) => Ok(Self::MultiplyLateCornerOvertakeCount),
            Some(14) => Ok(Self::MultiplyActivatedTaggedSkillCount),
            Some(19) => Ok(Self::AddDistanceDiffTop),
            Some(value) => Err(UnsupportedValueUsage(value)),
        }
    }

    /// Validate effect-type combinations before a skill reaches the runtime.
    pub fn supports_effect_type(self, effect_type: SkillType) -> bool {
        match self {
            Self::Direct => true,
            // Resolves as the direct (pre-applied tier) value; no type
            // restriction (Ignited Spirit scales Acceleration).
            Self::PreAppliedTier => true,
            Self::MultiplyRandom => effect_type == SkillType::Recovery,
            // Usage 14 is a generic count-based value multiplier (Copano Rickey
            // scales Target Speed and Acceleration); not restricted by type.
            Self::MultiplyActivatedTaggedSkillCount => true,
            // Lyrical Journey (100571) adds to Target Speed; the bonus is flat,
            // so nothing about it depends on the effect type.
            Self::AddDistanceDiffTop => true,
            // Firelight (110341) scales Target Speed; a plain multiplier.
            Self::MultiplyLateCornerOvertakeCount => true,
        }
    }
}

/// Read-only activation state plus the skill RNG a value policy may need to
/// resolve one effect's runtime modifier.
///
/// [`ValueScalingPolicy::MultiplyRandom`] needs the RNG;
/// [`ValueScalingPolicy::MultiplyActivatedTaggedSkillCount`] (usage 14) needs the
/// activated green-skill count. The caster resolves each effect once against
/// this context before self/target routing, so an emitted (routed) effect is
/// already data and is never resolved again by the receiver.
pub struct EffectResolutionContext<'a> {
    skill_rng: Option<&'a mut dyn Prng>,
    /// Number of distinct activated skills carrying a green tag (601–615).
    activated_green_count: usize,
    /// The caster's career fan count (usage 12). `None` = unknown, which keeps
    /// the extract's assumption of the top tier.
    career_fans: Option<u32>,
    /// The caster's gap to the leader in meters at activation (usage 19).
    /// `None` = unknown (the vacuum engine has no real leader), which assumes
    /// the bonus tier.
    distance_from_top: Option<f64>,
    /// Runners the caster passed on a corner from the late race on (usage 11).
    /// `None` = unknown (vacuum), which assumes the top tier.
    late_corner_overtakes: Option<i64>,
    /// The caster's highest raw (pre-mood) base stat (usage 13). `None` keeps
    /// the extract's assumption of the top tier.
    highest_raw_stat: Option<i32>,
}

impl<'a> EffectResolutionContext<'a> {
    /// Build a resolution context from an optional skill RNG (green count 0).
    pub fn new(skill_rng: Option<&'a mut dyn Prng>) -> Self {
        Self {
            skill_rng,
            activated_green_count: 0,
            career_fans: None,
            distance_from_top: None,
            late_corner_overtakes: None,
            highest_raw_stat: None,
        }
    }

    /// Set the activated green-skill count used by caster-context scaling.
    pub fn with_activated_green_count(mut self, count: usize) -> Self {
        self.activated_green_count = count;
        self
    }

    /// Set the caster's career fan count, which usage 12 scales from.
    pub fn with_career_fans(mut self, fans: Option<u32>) -> Self {
        self.career_fans = fans;
        self
    }

    /// Set the caster's gap to the leader, which usage 19 reads.
    pub fn with_distance_from_top(mut self, distance: Option<f64>) -> Self {
        self.distance_from_top = distance;
        self
    }

    /// Set the caster's highest raw base stat, which usage 13 scales from.
    pub fn with_highest_raw_stat(mut self, stat: Option<i32>) -> Self {
        self.highest_raw_stat = stat;
        self
    }

    /// Set the caster's late-race corner overtake count, which usage 11 reads.
    pub fn with_late_corner_overtakes(mut self, count: Option<i64>) -> Self {
        self.late_corner_overtakes = count;
        self
    }
}

/// Why an effect's runtime modifier could not be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveError {
    /// A [`ValueScalingPolicy::MultiplyRandom`] effect reached resolution with no
    /// skill RNG to roll against.
    MissingSkillRng,
    /// The policy cannot resolve this effect: either an invalid effect-type
    /// combination (e.g. MultiplyRandom on a non-Recovery effect) or a policy
    /// not yet enabled at this migration step.
    UnsupportedForEffect(ValueScalingPolicy),
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingSkillRng => {
                write!(f, "skillRng is required to resolve MultiplyRandom effects")
            }
            Self::UnsupportedForEffect(policy) => {
                write!(
                    f,
                    "value scaling policy {policy:?} cannot resolve this effect"
                )
            }
        }
    }
}

impl std::error::Error for ResolveError {}

/// Value multiplier for [`ValueScalingPolicy::MultiplyActivatedTaggedSkillCount`]
/// (usage 14): activated green-skill count → multiplier tier.
///
/// `0..=2 → 0×`, `3..=4 → 1×`, `5 → 2×`, `6+ → 3×`.
pub fn activated_tagged_multiplier(activated_green_count: usize) -> f64 {
    match activated_green_count {
        0..=2 => 0.0,
        3..=4 => 1.0,
        5 => 2.0,
        _ => 3.0,
    }
}

/// Late-race corner overtakes → multiplier tier (usage 11).
///
/// `0..=1 → 1.0x`, `2 → 1.1x`, `3 → 1.2x`, `4+ → 1.25x`. From Japanese guide
/// tables for Firelight; the sources stop at 4, so 4 is read as the cap.
/// See docs/triage-ledger.md § "Late-race corner overtakes".
pub fn late_corner_overtake_multiplier(overtakes: i64) -> f64 {
    match overtakes {
        i64::MIN..=1 => 1.0,
        2 => 1.1,
        3 => 1.2,
        _ => 1.25,
    }
}

/// Highest raw base stat → multiplier tier (usage 13).
///
/// `<600 → 0.8x`, `600–799 → 0.9x`, `800–999 → 1.0x`, `1000–1099 → 1.1x`,
/// `1100+ → 1.2x` (GLOBAL.md § Ability-value scaling, MultiplyMaximumRawStatus).
pub fn highest_raw_stat_multiplier(stat: i32) -> f64 {
    match stat {
        i32::MIN..=599 => 0.8,
        600..=799 => 0.9,
        800..=999 => 1.0,
        1000..=1099 => 1.1,
        _ => 1.2,
    }
}

/// Career fan count → multiplier tier (usage 12).
///
/// | fans | multiplier |
/// |---|---|
/// | < 20,000 | 0.8x |
/// | 20,000–49,999 | 0.9x |
/// | 50,000–99,999 | 1.0x |
/// | 100,000–159,999 | 1.1x |
/// | 160,000+ | 1.2x |
///
/// The same table the site shows a reader in `value-scaling/career-fans.ts`.
pub fn career_fans_multiplier(fans: u32) -> f64 {
    match fans {
        0..=19_999 => 0.8,
        20_000..=49_999 => 0.9,
        50_000..=99_999 => 1.0,
        100_000..=159_999 => 1.1,
        _ => 1.2,
    }
}

/// Resolve one effect spec's runtime modifier under its value-scaling policy.
///
/// - [`ValueScalingPolicy::Direct`] returns the base modifier unchanged.
/// - [`ValueScalingPolicy::MultiplyRandom`] (Recovery only) rolls once, consuming
///   exactly one skill-RNG draw: 60% → `0.0`, 30% → `base × 0.02`, 10% →
///   `base × 0.04`. A non-Recovery effect is rejected (the DTO backstop already
///   refuses to build such a skill; this is defense in depth).
/// - [`ValueScalingPolicy::MultiplyActivatedTaggedSkillCount`] (usage 14)
///   multiplies by the activated green-skill tier.
/// - [`ValueScalingPolicy::MultiplyLateCornerOvertakeCount`] (usage 11)
///   multiplies by the late-race corner overtake tier, or the top tier when the
///   count is unknown.
/// - [`ValueScalingPolicy::AddDistanceDiffTop`] (usage 19) adds
///   [`DISTANCE_DIFF_TOP_BONUS`] at a gap of 20 m or more, or when the gap is
///   unknown.
pub fn resolve_modifier(
    effect: &SkillEffectSpec,
    context: &mut EffectResolutionContext<'_>,
) -> Result<f64, ResolveError> {
    match effect.value_scaling {
        ValueScalingPolicy::Direct => Ok(effect.modifier),
        ValueScalingPolicy::PreAppliedTier => Ok(pre_applied_tier_value(effect, context)),
        ValueScalingPolicy::MultiplyRandom => {
            if effect.effect_type != SkillType::Recovery {
                return Err(ResolveError::UnsupportedForEffect(
                    ValueScalingPolicy::MultiplyRandom,
                ));
            }
            let rng = context
                .skill_rng
                .as_deref_mut()
                .ok_or(ResolveError::MissingSkillRng)?;
            let roll = rng.random();
            Ok(if roll < 0.6 {
                0.0
            } else if roll < 0.9 {
                effect.modifier * MULTIPLY_RANDOM_LOW
            } else {
                effect.modifier * MULTIPLY_RANDOM_HIGH
            })
        }
        ValueScalingPolicy::MultiplyActivatedTaggedSkillCount => {
            Ok(effect.modifier * activated_tagged_multiplier(context.activated_green_count))
        }
        ValueScalingPolicy::MultiplyLateCornerOvertakeCount => {
            let multiplier = context.late_corner_overtakes.map_or(
                late_corner_overtake_multiplier(i64::MAX),
                late_corner_overtake_multiplier,
            );
            Ok(effect.modifier * multiplier)
        }
        ValueScalingPolicy::AddDistanceDiffTop => {
            let far_enough = context
                .distance_from_top
                .is_none_or(|gap| gap >= DISTANCE_DIFF_TOP_THRESHOLD);
            Ok(if far_enough {
                effect.modifier + DISTANCE_DIFF_TOP_BONUS
            } else {
                effect.modifier
            })
        }
    }
}

/// The stored modifier with the extract's applied tier undone and the tier the
/// runner actually lands in re-applied.
///
/// Usage 12 (career fans) and 13 (highest raw stat) are resolvable here: their
/// input is on the runner. Every other usage keeps the pass-through described on
/// [`ValueScalingPolicy::PreAppliedTier`]. Usage 2 (learned skills) stays a
/// pass-through on purpose: a simulated runner carries only the skills under
/// test, so counting them would understate the effect.
///
/// A runner with no input for the usage keeps the extract's assumption of the
/// top tier.
fn pre_applied_tier_value(effect: &SkillEffectSpec, context: &EffectResolutionContext<'_>) -> f64 {
    let tier = match effect.value_usage {
        Some(12) => context.career_fans.map(career_fans_multiplier),
        Some(13) => context.highest_raw_stat.map(highest_raw_stat_multiplier),
        _ => None,
    };
    let Some(tier) = tier else {
        return effect.modifier;
    };
    // Without the applied multiplier the modifier's basis is unknown, so the
    // runner's tier cannot be layered on without guessing what is already in
    // there.
    let Some(applied) = effect.pre_applied_multiplier.filter(|value| *value > 0.0) else {
        return effect.modifier;
    };
    effect.modifier / applied * tier
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_only_currently_supported_raw_usages() {
        assert_eq!(
            ValueScalingPolicy::from_value_usage(None),
            Ok(ValueScalingPolicy::Direct)
        );
        assert_eq!(
            ValueScalingPolicy::from_value_usage(Some(1)),
            Ok(ValueScalingPolicy::Direct)
        );
        assert_eq!(
            ValueScalingPolicy::from_value_usage(Some(8)),
            Ok(ValueScalingPolicy::MultiplyRandom)
        );
        assert_eq!(
            ValueScalingPolicy::from_value_usage(Some(9)),
            Ok(ValueScalingPolicy::MultiplyRandom)
        );
        assert_eq!(
            ValueScalingPolicy::from_value_usage(Some(14)),
            Ok(ValueScalingPolicy::MultiplyActivatedTaggedSkillCount)
        );
        // Every tiered basis, all topping out at 1.2×.
        for usage in [2, 3, 4, 5, 6, 7, 10, 12, 13, 24] {
            assert_eq!(
                ValueScalingPolicy::from_value_usage(Some(usage)),
                Ok(ValueScalingPolicy::PreAppliedTier),
                "usage {usage} is pre-applied at extraction"
            );
        }
        assert_eq!(
            ValueScalingPolicy::from_value_usage(Some(11)),
            Ok(ValueScalingPolicy::MultiplyLateCornerOvertakeCount)
        );
        assert_eq!(
            ValueScalingPolicy::from_value_usage(Some(19)),
            Ok(ValueScalingPolicy::AddDistanceDiffTop)
        );
        // Usages with no tier table we can point at stay unsupported.
        assert_eq!(
            ValueScalingPolicy::from_value_usage(Some(22)),
            Err(UnsupportedValueUsage(22))
        );
    }

    #[test]
    fn multiply_random_is_recovery_only() {
        assert!(ValueScalingPolicy::MultiplyRandom.supports_effect_type(SkillType::Recovery));
        assert!(!ValueScalingPolicy::MultiplyRandom.supports_effect_type(SkillType::TargetSpeed));
    }

    use crate::skills::effect::SkillTarget;

    /// RNG stub returning a fixed `random()` value.
    struct FixedRng(f64);
    impl Prng for FixedRng {
        fn int32(&mut self) -> u32 {
            0
        }
        fn random(&mut self) -> f64 {
            self.0
        }
        fn uniform(&mut self, _upper: u32) -> u32 {
            0
        }
    }

    fn spec(
        effect_type: SkillType,
        modifier: f64,
        value_scaling: ValueScalingPolicy,
    ) -> SkillEffectSpec {
        SkillEffectSpec {
            target: SkillTarget::SelfTarget,
            effect_type,
            base_duration: 0.0,
            modifier,
            value_scaling,
            value_usage: None,
            pre_applied_multiplier: None,
            value_level_usage: None,
            target_details: None,
        }
    }

    /// A usage-12 effect: the extract folded `applied` in, so `modifier` already
    /// carries that tier.
    fn career_fans_spec(modifier: f64, applied: f64) -> SkillEffectSpec {
        SkillEffectSpec {
            value_usage: Some(12),
            pre_applied_multiplier: Some(applied),
            ..spec(
                SkillType::TargetSpeed,
                modifier,
                ValueScalingPolicy::PreAppliedTier,
            )
        }
    }

    #[test]
    fn direct_returns_base_modifier_without_rolling() {
        let effect = spec(SkillType::TargetSpeed, 0.25, ValueScalingPolicy::Direct);
        let mut ctx = EffectResolutionContext::new(None);
        assert_eq!(resolve_modifier(&effect, &mut ctx), Ok(0.25));
    }

    #[test]
    fn pre_applied_best_tier_resolves_stored_modifier_as_direct() {
        // Ignited Spirit (210031/210032): Acceleration with usage 5. The tier
        // scaling applies in TT/CM, but the extract already multiplied the
        // stored modifier by the best tier (1.2×), so the engine passes it
        // through unchanged. Multiplying again here would double-count.
        let effect = spec(SkillType::Accel, 0.2, ValueScalingPolicy::PreAppliedTier);
        let mut ctx = EffectResolutionContext::new(None);
        assert_eq!(resolve_modifier(&effect, &mut ctx), Ok(0.2));
        assert!(ValueScalingPolicy::PreAppliedTier.supports_effect_type(SkillType::Accel));
    }

    #[test]
    fn career_fans_tiers_scale_the_base_out_of_the_pre_applied_multiplier() {
        // I Wanna Win with You (210071) ships 0.42 at the 1.2x tier, so its base
        // is 0.35; every tier is that base times the fan table.
        let effect = career_fans_spec(0.42, 1.2);
        for (fans, expected) in [
            (0, 0.28),
            (19_999, 0.28),
            (20_000, 0.315),
            (50_000, 0.35),
            (100_000, 0.385),
            (160_000, 0.42),
            (2_000_000, 0.42),
        ] {
            let mut ctx = EffectResolutionContext::new(None).with_career_fans(Some(fans));
            let resolved = resolve_modifier(&effect, &mut ctx).expect("resolves");
            assert!(
                (resolved - expected).abs() < 1e-9,
                "{fans} fans: expected {expected}, got {resolved}"
            );
        }
    }

    #[test]
    fn highest_raw_stat_tiers_scale_past_my_limits() {
        // Past My Limits (210081) ships 0.42 at the 1.2x tier, so its base is
        // 0.35; every tier is that base times the highest-stat table.
        let mut effect = career_fans_spec(0.42, 1.2);
        effect.value_usage = Some(13);
        for (stat, expected) in [
            (599, 0.28),
            (600, 0.315),
            (800, 0.35),
            (1000, 0.385),
            (1099, 0.385),
            (1100, 0.42),
            (1600, 0.42),
        ] {
            let mut ctx = EffectResolutionContext::new(None).with_highest_raw_stat(Some(stat));
            let resolved = resolve_modifier(&effect, &mut ctx).expect("resolves");
            assert!(
                (resolved - expected).abs() < 1e-9,
                "stat {stat}: expected {expected}, got {resolved}"
            );
        }
    }

    #[test]
    fn learned_skill_count_keeps_the_pre_applied_top_tier() {
        // Usage 2 stays at the extract's 1.2x even with runner inputs present.
        let mut effect = career_fans_spec(0.42, 1.2);
        effect.value_usage = Some(2);
        let mut ctx = EffectResolutionContext::new(None)
            .with_career_fans(Some(0))
            .with_highest_raw_stat(Some(0));
        assert_eq!(resolve_modifier(&effect, &mut ctx), Ok(0.42));
    }

    #[test]
    fn career_fans_unknown_keeps_the_top_tier() {
        // No fan count on the runner: the extract's assumption stands, which is
        // exactly what this effect resolved to before fans were an input.
        let effect = career_fans_spec(0.42, 1.2);
        let mut ctx = EffectResolutionContext::new(None);
        assert_eq!(resolve_modifier(&effect, &mut ctx), Ok(0.42));
    }

    #[test]
    fn career_fans_leave_other_tiered_usages_alone() {
        // Usage 5 has no per-runner input, so a fan count must not touch it.
        let mut effect = spec(SkillType::Accel, 0.2, ValueScalingPolicy::PreAppliedTier);
        effect.value_usage = Some(5);
        effect.pre_applied_multiplier = Some(1.2);
        let mut ctx = EffectResolutionContext::new(None).with_career_fans(Some(0));
        assert_eq!(resolve_modifier(&effect, &mut ctx), Ok(0.2));
    }

    #[test]
    fn career_fans_without_an_applied_multiplier_are_left_alone() {
        // The modifier's basis is unknown, so layering a fan tier on it would
        // guess at what is already folded in.
        let mut effect = career_fans_spec(0.42, 1.2);
        effect.pre_applied_multiplier = None;
        let mut ctx = EffectResolutionContext::new(None).with_career_fans(Some(0));
        assert_eq!(resolve_modifier(&effect, &mut ctx), Ok(0.42));
    }

    #[test]
    fn radiant_star_climax_effects_resolve_to_their_stored_modifiers() {
        // Radiant Star (210061): all three effects carry usage 10, so the skill
        // was inert before usage 10 mapped to a policy. The extract stores
        // raw × 1.2 (the 25+ training-races-won tier), so each resolves to the
        // stored value — 3000/10000 and 3600/10000 and 420/10000.
        for modifier in [0.3, 0.36, 0.042] {
            let effect = spec(
                SkillType::TargetSpeed,
                modifier,
                ValueScalingPolicy::PreAppliedTier,
            );
            let mut ctx = EffectResolutionContext::new(None);
            assert_eq!(resolve_modifier(&effect, &mut ctx), Ok(modifier));
        }
    }

    #[test]
    fn late_corner_overtakes_scale_firelight_by_tier() {
        // Firelight (110341): 0.35 Target Speed. An unknown count (vacuum)
        // takes the 1.25x top tier.
        let effect = spec(
            SkillType::TargetSpeed,
            0.35,
            ValueScalingPolicy::MultiplyLateCornerOvertakeCount,
        );
        for (count, expected) in [
            (Some(0), 0.35),
            (Some(1), 0.35),
            (Some(2), 0.385),
            (Some(3), 0.42),
            (Some(4), 0.4375),
            (Some(9), 0.4375),
            (None, 0.4375),
        ] {
            let mut ctx = EffectResolutionContext::new(None).with_late_corner_overtakes(count);
            let resolved = resolve_modifier(&effect, &mut ctx).expect("resolves");
            assert!(
                (resolved - expected).abs() < 1e-9,
                "count {count:?}: expected {expected}, got {resolved}"
            );
        }
    }

    #[test]
    fn distance_diff_top_adds_bonus_from_twenty_meters_back() {
        // Lyrical Journey (100571): 0.25 Target Speed, +0.1 once 20 m or more
        // behind the leader. An unknown gap (vacuum) takes the bonus.
        let effect = spec(
            SkillType::TargetSpeed,
            0.25,
            ValueScalingPolicy::AddDistanceDiffTop,
        );
        for (gap, expected) in [
            (Some(0.0), 0.25),
            (Some(19.99), 0.25),
            (Some(20.0), 0.35),
            (Some(80.0), 0.35),
            (None, 0.35),
        ] {
            let mut ctx = EffectResolutionContext::new(None).with_distance_from_top(gap);
            let resolved = resolve_modifier(&effect, &mut ctx).expect("resolves");
            assert!(
                (resolved - expected).abs() < 1e-9,
                "gap {gap:?}: expected {expected}, got {resolved}"
            );
        }
    }

    #[test]
    fn multiply_random_rolls_recovery_buckets() {
        let effect = spec(SkillType::Recovery, 1.0, ValueScalingPolicy::MultiplyRandom);
        let mut nothing = FixedRng(0.5);
        let mut low = FixedRng(0.7);
        let mut high = FixedRng(0.95);
        assert_eq!(
            resolve_modifier(
                &effect,
                &mut EffectResolutionContext::new(Some(&mut nothing))
            ),
            Ok(0.0)
        );
        assert_eq!(
            resolve_modifier(&effect, &mut EffectResolutionContext::new(Some(&mut low))),
            Ok(0.02)
        );
        assert_eq!(
            resolve_modifier(&effect, &mut EffectResolutionContext::new(Some(&mut high))),
            Ok(0.04)
        );
    }

    #[test]
    fn multiply_random_requires_rng() {
        let effect = spec(SkillType::Recovery, 1.0, ValueScalingPolicy::MultiplyRandom);
        let mut ctx = EffectResolutionContext::new(None);
        assert_eq!(
            resolve_modifier(&effect, &mut ctx),
            Err(ResolveError::MissingSkillRng)
        );
    }

    #[test]
    fn multiply_random_rejects_non_recovery_effect() {
        let effect = spec(
            SkillType::TargetSpeed,
            1.0,
            ValueScalingPolicy::MultiplyRandom,
        );
        let mut roll = FixedRng(0.95);
        let mut ctx = EffectResolutionContext::new(Some(&mut roll));
        assert_eq!(
            resolve_modifier(&effect, &mut ctx),
            Err(ResolveError::UnsupportedForEffect(
                ValueScalingPolicy::MultiplyRandom
            ))
        );
    }

    #[test]
    fn activated_tagged_multiplier_tiers() {
        assert_eq!(activated_tagged_multiplier(0), 0.0);
        assert_eq!(activated_tagged_multiplier(2), 0.0);
        assert_eq!(activated_tagged_multiplier(3), 1.0);
        assert_eq!(activated_tagged_multiplier(4), 1.0);
        assert_eq!(activated_tagged_multiplier(5), 2.0);
        assert_eq!(activated_tagged_multiplier(6), 3.0);
        assert_eq!(activated_tagged_multiplier(9), 3.0);
    }

    #[test]
    fn luck_runs_my_way_resolves_each_effect_independently() {
        // Copano Rickey's Luck Runs My Way (100981): a Direct Target Speed plus a
        // usage-14 Target Speed and a usage-14 Acceleration. The two Target Speed
        // effects must resolve independently (never merged before resolution).
        use crate::skills::model::{build_skill_effects, RawSkillEffect, SkillAlternative};
        let alt = SkillAlternative {
            base_duration: 50000.0,
            base_duration_usage: None,
            cooldown_time: None,
            condition: "phase>=2".to_owned(),
            precondition: None,
            effects: vec![
                RawSkillEffect {
                    modifier: 2500.0,
                    target: SkillTarget::SelfTarget,
                    effect_type: 27, // Target Speed, Direct
                    value_usage: Some(1),
                    value_level_usage: None,
                    pre_applied_multiplier: None,
                    target_details: None,
                },
                RawSkillEffect {
                    modifier: 500.0,
                    target: SkillTarget::SelfTarget,
                    effect_type: 27, // Target Speed, usage 14
                    value_usage: Some(14),
                    value_level_usage: None,
                    pre_applied_multiplier: None,
                    target_details: None,
                },
                RawSkillEffect {
                    modifier: 500.0,
                    target: SkillTarget::SelfTarget,
                    effect_type: 31, // Acceleration, usage 14
                    value_usage: Some(14),
                    value_level_usage: None,
                    pre_applied_multiplier: None,
                    target_details: None,
                },
            ],
        };
        let specs = build_skill_effects(&alt, 1);
        assert_eq!(
            specs.len(),
            3,
            "the two Target Speed effects must not be merged"
        );
        assert_eq!(specs[0].value_scaling, ValueScalingPolicy::Direct);
        assert_eq!(
            specs[1].value_scaling,
            ValueScalingPolicy::MultiplyActivatedTaggedSkillCount
        );
        assert_eq!(
            specs[2].value_scaling,
            ValueScalingPolicy::MultiplyActivatedTaggedSkillCount
        );
        // 5-second base duration preserved (value scaling changes value only).
        assert_eq!(specs[0].base_duration, 5.0);

        // (green count, scaled Target Speed, scaled Acceleration) per tier.
        let tiers = [
            (0usize, 0.0, 0.0),
            (3, 0.05, 0.05),
            (5, 0.10, 0.10),
            (6, 0.15, 0.15),
        ];
        for (count, scaled_ts, scaled_accel) in tiers {
            let direct = resolve_modifier(
                &specs[0],
                &mut EffectResolutionContext::new(None).with_activated_green_count(count),
            )
            .expect("direct resolves");
            assert!(
                (direct - 0.25).abs() < 1e-9,
                "Direct Target Speed stays 0.25 at count {count}, got {direct}"
            );
            let ts = resolve_modifier(
                &specs[1],
                &mut EffectResolutionContext::new(None).with_activated_green_count(count),
            )
            .expect("ts resolves");
            assert!(
                (ts - scaled_ts).abs() < 1e-9,
                "scaled Target Speed count {count}: expected {scaled_ts}, got {ts}"
            );
            let accel = resolve_modifier(
                &specs[2],
                &mut EffectResolutionContext::new(None).with_activated_green_count(count),
            )
            .expect("accel resolves");
            assert!(
                (accel - scaled_accel).abs() < 1e-9,
                "scaled Acceleration count {count}: expected {scaled_accel}, got {accel}"
            );
        }
    }

    #[test]
    fn multiply_activated_tagged_scales_base_modifier_by_tier() {
        // Copano Rickey's scaled Target Speed base is 0.05: 0/0.05/0.10/0.15
        // across the four count tiers.
        let effect = spec(
            SkillType::TargetSpeed,
            0.05,
            ValueScalingPolicy::MultiplyActivatedTaggedSkillCount,
        );
        let cases = [
            (0usize, 0.0),
            (2, 0.0),
            (3, 0.05),
            (4, 0.05),
            (5, 0.10),
            (6, 0.15),
            (8, 0.15),
        ];
        for (count, expected) in cases {
            let mut ctx = EffectResolutionContext::new(None).with_activated_green_count(count);
            let resolved = resolve_modifier(&effect, &mut ctx).expect("resolves");
            assert!(
                (resolved - expected).abs() < 1e-9,
                "count {count}: expected {expected}, got {resolved}"
            );
        }
    }
}
