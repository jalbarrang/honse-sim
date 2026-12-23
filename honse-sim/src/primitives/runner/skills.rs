//! Skill activation & effect application (t-015).
//!
//! Ports the skill half of `common/runner.ts` (`processSkillActivations`,
//! `activateSkill`, `activateRandomGoldSkill`, the wit check, targeted-effect
//! application) plus `buildSkillData` from `runner/runner.utils.ts` (adapted to
//! take a pre-resolved [`Skill`] instead of a service lookup).
//!
//! Dynamic `extra_condition` gates are evaluated through a
//! [`RunnerConditionView`] that combines the runner's self-state with the
//! per-frame [`FieldView`] (snapshot-derived field data the aggregate builds in
//! t-017). The view is constructed immutably and released before the `&mut self`
//! activation call, so the borrow checker is satisfied and resolution order is
//! irrelevant.

use crate::course::phase::phase_start;
use crate::race_support::VISIBLE_DISTANCE_METERS;
use crate::runner::lifecycle::PrepareContext;
use crate::runner::{Runner, UsedTargetedSkill};
use crate::shared_kernel::ids::SkillId;
use crate::shared_kernel::language::{Phase, Strategy};
use crate::shared_kernel::math::Timer;
use crate::shared_kernel::params::{RaceParameters, StatLine};
use crate::shared_kernel::region::{Region, RegionList};
use crate::shared_kernel::rng::Xoshiro256StarStar;
use crate::skills::activation::ActivationSamplePolicy;
use crate::skills::condition::dynamic::{
    eval_dynamic, ActiveRunner, DynamicCondition, RunnerSnapshot as DynRunnerSnapshot, RunnerView,
};
use crate::skills::condition::language::ConditionParser;
use crate::skills::condition::order::CONTINUE_GRACE_PERIOD_SECONDS;
use crate::skills::condition::timers::TimedState;
use crate::skills::condition::{ApplyParams, ConditionResolution, SkillEvalRunner};
use crate::skills::debuff::{get_external_debuff_effects, is_emittable_external_effect};
use crate::skills::duration_scaling::{
    initial_multiplier, DurationScalingPolicy, OVERTAKE_EXTENSION_CAP, OVERTAKE_EXTENSION_SECONDS,
};
use crate::skills::effect::{SkillRarity, SkillTarget, SkillType};
use crate::skills::model::{
    build_skill_effects, ActiveSkill, ActiveTargetedSkill, EmittedDebuff, PendingSkill,
    PendingTargetedSkill, Precondition, ResolvedSkillEffect, Skill, SkillAlternative,
    SkillEffectSpec, SkillTrigger, TargetedSkillOrigin,
};
use crate::skills::recovery::resolve_effect_modifier;
use crate::skills::value_scaling::EffectResolutionContext;

/// Snapshot-derived field data dynamic skill conditions read through the
/// [`RunnerView`] seam. Built once per frame by the aggregate (t-017).
#[derive(Debug, Clone, Default)]
pub struct FieldView {
    /// This runner's current finishing order (1-based), if assigned.
    pub self_order: Option<i64>,
    /// This runner's previous-tick order, if assigned.
    pub self_previous_order: Option<i64>,
    /// Number of active runners in the field.
    pub num_umas: i64,
    /// The leader's position in meters, if known.
    pub leader_position: Option<f64>,
    /// The rearmost active runner's position in meters, if known.
    pub last_position: Option<f64>,
    /// Snapshots of every *other* active runner.
    pub other_snapshots: Vec<DynRunnerSnapshot>,
    /// Live state of every active runner (including self).
    pub active_runners: Vec<ActiveRunner>,
}

impl FieldView {
    /// The trivial field view used at the gate (no field resolved yet).
    pub fn at_gate() -> Self {
        FieldView::default()
    }
}

/// A read-only [`RunnerView`] combining a runner's self-state with the per-frame
/// [`FieldView`]. The anti-corruption bridge between the racing `Runner` and the
/// skills condition language.
pub struct RunnerConditionView<'a> {
    runner: &'a Runner,
    field: &'a FieldView,
}

impl RunnerView for RunnerConditionView<'_> {
    fn accumulate_time(&self) -> f64 {
        self.runner.accumulate_time.t
    }
    fn skills_activated_count(&self) -> i64 {
        self.runner.skills_activated_count
    }
    fn skills_activated_in_phase(&self, phase: usize) -> i64 {
        self.runner
            .skills_activated_phase_map
            .get(phase)
            .copied()
            .unwrap_or(0)
    }
    fn skills_activated_half_race(&self, half: usize) -> i64 {
        self.runner
            .skills_activated_half_race_map
            .get(half)
            .copied()
            .unwrap_or(0)
    }
    fn heals_activated_count(&self) -> i64 {
        self.runner.heals_activated_count
    }
    fn health_ratio_remaining(&self) -> f64 {
        self.runner.health_policy.health_ratio_remaining()
    }
    fn has_remaining_health(&self) -> bool {
        self.runner.health_policy.has_remaining_health()
    }
    fn has_used_skill(&self, skill_id: &str) -> bool {
        self.runner.used_skills.iter().any(|s| s == skill_id)
    }
    fn start_delay(&self) -> f64 {
        self.runner.start_delay
    }
    fn is_last_spurt(&self) -> bool {
        self.runner.is_last_spurt
    }
    fn last_spurt_transition(&self) -> f64 {
        self.runner.last_spurt_transition
    }
    fn gate(&self) -> i64 {
        self.runner.gate
    }
    fn random_lot(&self) -> i64 {
        self.runner.random_lot
    }
    fn position(&self) -> f64 {
        self.runner.position
    }
    fn current_lane(&self) -> f64 {
        self.runner.current_lane
    }
    fn current_speed(&self) -> f64 {
        self.runner.current_speed
    }
    fn lane_change_speed(&self) -> f64 {
        self.runner.lane_change_speed
    }
    fn horse_lane(&self) -> f64 {
        self.runner.horse_lane
    }
    fn visible_distance(&self) -> f64 {
        self.runner.visible_distance()
    }
    fn section_length(&self) -> f64 {
        self.runner.section_length
    }
    fn course_distance(&self) -> f64 {
        self.runner.course_distance
    }
    fn phase(&self) -> i64 {
        self.runner.phase.index() as i64
    }
    fn strategy(&self) -> Option<Strategy> {
        Some(self.runner.strategy)
    }
    fn is_rushed(&self) -> bool {
        self.runner.is_rushed
    }
    fn times_rushed(&self) -> i64 {
        self.runner.rushed_activations.len() as i64
    }
    fn is_dueling(&self) -> bool {
        self.runner.is_dueling
    }
    fn current_order(&self) -> Option<i64> {
        self.field.self_order
    }
    fn previous_order(&self) -> Option<i64> {
        self.field.self_previous_order
    }
    fn order_min_since_grace(&self) -> Option<i64> {
        self.runner.order_min_since_grace
    }
    fn order_max_since_grace(&self) -> Option<i64> {
        self.runner.order_max_since_grace
    }
    fn overtakes_middle(&self) -> i64 {
        self.runner.overtakes_in_phase(Phase::MidRace)
    }
    fn overtakes_from_late(&self) -> i64 {
        self.runner.overtakes_from_phase(Phase::LateRace)
    }
    fn overtakes_final_corner(&self) -> i64 {
        self.runner.overtakes_final_corner
    }
    fn seconds_held(&self, state: TimedState) -> f64 {
        self.runner.condition_timers.seconds_held(state)
    }
    fn num_umas(&self) -> i64 {
        self.field.num_umas
    }
    fn leader_position(&self) -> Option<f64> {
        self.field.leader_position
    }
    fn last_position(&self) -> Option<f64> {
        self.field.last_position
    }
    fn other_snapshots(&self) -> &[DynRunnerSnapshot] {
        &self.field.other_snapshots
    }
    fn active_runners(&self) -> &[ActiveRunner] {
        &self.field.active_runners
    }
}

/// Inputs to [`build_skill_data`]: a pre-resolved skill plus the static
/// condition-evaluation context.
pub struct BuildSkillDataParams<'a> {
    /// Static view of the runner (base stats / strategy / mood).
    pub runner: &'a SkillEvalRunner,
    /// Race-wide parameters.
    pub race_params: &'a RaceParameters,
    /// The course being raced.
    pub course: &'a crate::course::model::CourseData,
    /// The whole course as a region list.
    pub whole_course: &'a RegionList,
    /// The condition parser (bound to the static catalog).
    pub parser: &'a ConditionParser<'a>,
    /// The pre-resolved skill.
    pub skill: &'a Skill,
    /// Whether to keep triggers whose effect list is empty.
    pub ignore_null_effects: bool,
    /// Engine-supplied condition-resolution strategy (dynamic vs static).
    pub resolution: ConditionResolution,
}

/// Build the [`SkillTrigger`]s for a pre-resolved skill.
///
/// Port of `buildSkillData` (minus the service lookup / simulatable guard, which
/// the data layer performs upstream). Unparseable conditions yield an empty
/// result rather than panicking.
pub fn build_skill_data(params: &BuildSkillDataParams<'_>) -> Vec<SkillTrigger> {
    let skill = params.skill;
    let mut extra = params.race_params.clone();
    extra.skill_id = Some(skill.skill_id.clone());

    let mut triggers: Vec<SkillTrigger> = Vec::new();

    for alt in &skill.alternatives {
        if alt.condition.is_empty() {
            continue;
        }

        let mut full = params.whole_course.clone();
        let mut pending_precondition = None;

        // An empty precondition string means "no precondition" (TS treats it as
        // falsy in `if (skillAlternative.precondition)`). Skipping it is required
        // for skills whose data carries `precondition: ""` (e.g. all_corner_random
        // / rotation greens), which otherwise fail to parse and never activate.
        if let Some(precondition) = alt.precondition.as_deref().filter(|p| !p.is_empty()) {
            let Ok(parsed_pre) = params.parser.parse(precondition) else {
                return Vec::new();
            };
            let pre_params = ApplyParams {
                regions: params.whole_course.clone(),
                course: params.course,
                runner: params.runner,
                extra: &extra,
                resolution: params.resolution,
            };
            let Ok((pre_regions, pre_condition)) = parsed_pre.apply(&pre_params) else {
                return Vec::new();
            };
            if pre_regions.0.is_empty() {
                continue;
            }
            let Some(last) = params.whole_course.last() else {
                continue;
            };
            let bounds = Region::new(pre_regions.0[0].start, last.end);
            full = full.rmap(|r| r.intersect(&bounds));
            pending_precondition = pre_condition.map(|condition| Precondition {
                regions: pre_regions,
                condition,
            });
        }

        let Ok(parsed_op) = params.parser.parse(&alt.condition) else {
            return Vec::new();
        };
        let apply_params = ApplyParams {
            regions: full,
            course: params.course,
            runner: params.runner,
            extra: &extra,
            resolution: params.resolution,
        };
        let Ok((regions, extra_condition)) = parsed_op.apply(&apply_params) else {
            return Vec::new();
        };
        if regions.0.is_empty() {
            continue;
        }

        // Every alternative arms. They are ordered branches of one skill — the
        // game walks them in data order and the first whose conditions hold
        // activates it — so the choice is made at activation time
        // (`earlier_branch_is_ready`), not here. Dropping the later branches left
        // Eternal Encompassing Shine's "further than 5 m back" branch dead and a
        // gated branch without its fallback.
        let effects = build_skill_effects(alt, skill.level);
        if !effects.is_empty() || params.ignore_null_effects {
            triggers.push(SkillTrigger {
                skill_id: skill.skill_id.clone(),
                rarity: skill.rarity,
                tags: skill.tags.clone(),
                activate_lot: skill.activate_lot,
                sample_policy: parsed_op.sample_policy(),
                regions,
                effects,
                extra_condition,
                precondition: pending_precondition,
                target_strategy: derive_target_strategy(&alt.condition),
                cooldown: alt
                    .cooldown_time
                    .filter(|cooldown| *cooldown > 0.0)
                    .map(|c| c / 10000.0),
                duration_scaling: duration_scaling_for(alt),
            });
        }
    }

    if !triggers.is_empty() {
        return triggers;
    }

    // Fallback: place the first alternative after the course end with a
    // constantly-false dynamic condition (summer Goldship unique edge case).
    let Some(first) = skill.alternatives.first() else {
        return Vec::new();
    };
    let effects = build_skill_effects(first, skill.level);
    if effects.is_empty() && !params.ignore_null_effects {
        return Vec::new();
    }
    let mut after_end = RegionList::new();
    after_end.push(Region::new(9999.0, 9999.0));
    vec![SkillTrigger {
        skill_id: skill.skill_id.clone(),
        rarity: skill.rarity,
        tags: skill.tags.clone(),
        activate_lot: skill.activate_lot,
        sample_policy: ActivationSamplePolicy::Immediate,
        regions: after_end,
        effects,
        extra_condition: Some(DynamicCondition::new(|_| false)),
        precondition: None,
        target_strategy: None,
        cooldown: first
            .cooldown_time
            .filter(|cooldown| *cooldown > 0.0)
            .map(|c| c / 10000.0),
        duration_scaling: duration_scaling_for(first),
    }]
}

/// Whether a random-gold effect may summon a skill of this rarity.
fn is_summonable_gold(rarity: SkillRarity) -> bool {
    matches!(rarity, SkillRarity::Gold | SkillRarity::Evolution)
}

/// The duration policy for one alternative.
///
/// An unsupported `ability_time_usage` degrades to [`DurationScalingPolicy::Direct`]
/// rather than rejecting the skill: the base duration is the mechanic's own
/// unscaled value, so the effect is understated instead of invented, and the
/// skill keeps its modeled effects. No skill in the data carries one today; a
/// future one shows up as a wrong length, which is why the mechanics ledger
/// records the mapping.
fn duration_scaling_for(alt: &SkillAlternative) -> DurationScalingPolicy {
    DurationScalingPolicy::from_usage(alt.base_duration_usage)
        .unwrap_or(DurationScalingPolicy::Direct)
}

/// Derive the running style a strategy-targeted external debuff hits from its
/// activation condition. The effect data is identical across each family, so the
/// only signal for *which* strategy is hit is a running-style token in the
/// condition: `running_style_count_<style>_otherself` for the *Hesitant*
/// (`EnemyStrategy`) family, or `running_style_temptation_opponent_count_<style>`
/// for the *Frenzied* (`KakariStrategy`) family. Returns `None` when the
/// condition names no such style.
fn derive_target_strategy(condition: &str) -> Option<Strategy> {
    use crate::shared_kernel::language::Strategy;
    if condition.contains("running_style_count_nige_otherself")
        || condition.contains("running_style_temptation_opponent_count_nige")
    {
        Some(Strategy::FrontRunner)
    } else if condition.contains("running_style_count_senko_otherself")
        || condition.contains("running_style_temptation_opponent_count_senko")
    {
        Some(Strategy::PaceChaser)
    } else if condition.contains("running_style_count_sashi_otherself")
        || condition.contains("running_style_temptation_opponent_count_sashi")
    {
        Some(Strategy::LateSurger)
    } else if condition.contains("running_style_count_oikomi_otherself")
        || condition.contains("running_style_temptation_opponent_count_oikomi")
    {
        Some(Strategy::EndCloser)
    } else {
        None
    }
}

/// Stable per-(runner, skill) seed for compare-only placement isolation: the
/// same skill keeps its window when the rest of the build changes.
fn skill_isolation_seed(runner_seed: u32, skill_id: &str) -> u32 {
    let mut hash = 2_166_136_261u32 ^ runner_seed;
    for byte in skill_id.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

impl Runner {
    /// How far this runner can see right now, in metres.
    ///
    /// The 20 m base plus every active vision effect: effects it cast on itself
    /// (Clairvoyance and friends widen their own view) and effects cast on it by
    /// another runner (Illusionist and the Disorient pair narrow it). Additive
    /// and live only for each effect's duration, except the Savvy skills, which
    /// last the whole race — docs/race-mechanics/chapters/
    /// 07-lane.md § Vision: "Visible distance starts at 20 m and is only modified
    /// by skills".
    pub fn visible_distance(&self) -> f64 {
        let self_sum: f64 = self
            .visible_distance_skills_active
            .iter()
            .map(|s| s.modifier)
            .sum();
        let received_sum: f64 = self
            .targeted_visible_distance_active
            .iter()
            .map(|t| t.skill.modifier)
            .sum();
        // A narrowing debuff can stack below zero, which would make the cone
        // empty rather than inverted; clamping keeps `in_vision_cone` meaningful.
        (VISIBLE_DISTANCE_METERS + self.permanent_visible_distance + self_sum + received_sum)
            .max(0.0)
    }

    /// Reset and rebuild the skill-tracking state for a fresh round.
    ///
    /// Port of `initializeSkillTracking` (+ `initializeTargetedSkillTracking`).
    pub(crate) fn initialize_skill_tracking(&mut self, ctx: &PrepareContext<'_>) {
        self.target_speed_skills_active.clear();
        self.current_speed_skills_active.clear();
        self.acceleration_skills_active.clear();
        self.lane_movement_skills_active.clear();
        self.change_lane_skills_active.clear();
        self.visible_distance_skills_active.clear();
        self.permanent_visible_distance = 0.0;
        self.targeted_target_speed_active.clear();
        self.targeted_current_speed_active.clear();
        self.targeted_acceleration_active.clear();
        self.targeted_lane_movement_skills_active.clear();
        self.targeted_change_lane_skills_active.clear();
        self.targeted_visible_distance_active.clear();

        self.skills_activated_count = 0;
        self.skills_activated_phase_map = [0; 4];
        self.skills_activated_half_race_map = [0; 2];
        self.heals_activated_count = 0;
        self.used_skills.clear();
        self.activated_ledger.clear();
        self.activated_advantage_effect_types = 0;
        self.used_targeted_skills.clear();
        self.emitted_debuffs.clear();
        self.pending_skill_removal.clear();
        self.pending_skills.clear();
        self.pending_targeted_skills.clear();
        self.skill_cooldown_until.clear();
        self.skill_wit_passes.clear();

        let eval_runner = self.skill_eval_runner();
        let skills = std::mem::take(&mut self.skills);

        // Parse skill conditions once per runner, not once per round. The
        // trigger data depends only on the (round-invariant) eval runner and the
        // static race context, so rebuilding it every round was pure overhead
        // that scaled with the runner's skill count. That context includes the
        // assumed order bands, which a vacuum round re-draws, so a changed draw
        // That draw is what a later round's conditions read, so a changed draw has
        // to rebuild — otherwise the first round's draw would decide every later
        // round's order conditions.
        let order_ranges = ctx.race_params.sampled_order_trajectory;
        if self.compiled_skill_triggers.is_none() || self.compiled_order_ranges != order_ranges {
            let mut triggers = Vec::new();
            for skill in &skills {
                triggers.extend(build_skill_data(&BuildSkillDataParams {
                    runner: &eval_runner,
                    race_params: ctx.race_params,
                    course: ctx.course,
                    whole_course: ctx.whole_course,
                    parser: ctx.parser,
                    skill,
                    ignore_null_effects: false,
                    resolution: ctx.condition_resolution,
                }));
            }
            self.compiled_skill_triggers = Some(triggers);
            self.compiled_order_ranges = order_ranges;
        }

        let mut pending: Vec<PendingSkill> = Vec::new();
        let mut forced_bypass_granted: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        // Take the cache out so the loop can borrow `self` mutably for the RNG.
        let compiled_triggers = self
            .compiled_skill_triggers
            .take()
            .expect("compiled just above");
        for trigger in &compiled_triggers {
            let base = trigger.skill_id.base().to_owned();
            let forced_pos = self.forced_positions.get(&base).copied();
            // A forced skill activates unconditionally at its position:
            // only the first alternative's trigger gets the bypass so
            // mutually exclusive alternatives cannot both fire there.
            let forced = forced_pos.is_some() && forced_bypass_granted.insert(base);
            let policy = match forced_pos {
                Some(pos) => ActivationSamplePolicy::Fixed(pos),
                None => trigger.sample_policy,
            };
            let realizations = if self.isolate_skill_rng {
                // Advance the shared stream exactly as the default path does:
                // runtime consumers (MultiplyRandom value scaling, forced gold
                // activation) read it, so only the *chosen* window may move.
                let _ = policy.sample(&trigger.regions, ctx.skill_samples, &mut *self.skill_rng);
                let mut isolated = Xoshiro256StarStar::from_u32_seed(skill_isolation_seed(
                    self.runner_seed,
                    trigger.skill_id.as_str(),
                ));
                policy.sample(&trigger.regions, ctx.skill_samples, &mut isolated)
            } else {
                policy.sample(&trigger.regions, ctx.skill_samples, &mut *self.skill_rng)
            };
            if realizations.is_empty() {
                continue;
            }
            let windows = &realizations[ctx.round_iteration % realizations.len()];
            // A skill without a cooldown activates once per race: the extra
            // `all_corner_random` triggers exist so a *cooldown* skill can
            // re-arm at a later corner (mechanics § all_corner_random), not so a
            // one-shot skill can fire at every one of them.
            let one_shot = trigger.cooldown.is_none();
            let mut armed = false;
            for &trigger_region in windows {
                if !trigger_region.is_valid() {
                    continue;
                }
                if one_shot && armed {
                    break;
                }
                armed = true;
                pending.push(PendingSkill {
                    skill_id: trigger.skill_id.clone(),
                    rarity: trigger.rarity,
                    tags: trigger.tags.clone(),
                    activate_lot: trigger.activate_lot,
                    trigger: trigger_region,
                    effects: trigger.effects.clone(),
                    extra_condition: if forced {
                        None
                    } else {
                        trigger.extra_condition.clone()
                    },
                    precondition: if forced {
                        None
                    } else {
                        trigger.precondition.clone()
                    },
                    target_strategy: trigger.target_strategy,
                    forced,
                    cooldown: trigger.cooldown,
                    duration_scaling: trigger.duration_scaling,
                });
            }
        }
        self.compiled_skill_triggers = Some(compiled_triggers);

        // A forced skill whose static conditions produced no trigger on this
        // course/run must still fire: the user scripted "this skill activates
        // here", the same contract as injected debuffs. Synthesize a pending
        // entry from the first alternative that yields modeled effects.
        for skill in &skills {
            let base = skill.skill_id.base().to_owned();
            let Some(&pos) = self.forced_positions.get(&base) else {
                continue;
            };
            if forced_bypass_granted.contains(&base) {
                continue;
            }
            for alt in &skill.alternatives {
                let effects = build_skill_effects(alt, skill.level);
                if effects.is_empty() {
                    continue;
                }
                forced_bypass_granted.insert(base);
                pending.push(PendingSkill {
                    skill_id: skill.skill_id.clone(),
                    rarity: skill.rarity,
                    tags: skill.tags.clone(),
                    activate_lot: skill.activate_lot,
                    trigger: Region::new(pos, pos + 10.0),
                    effects,
                    extra_condition: None,
                    precondition: None,
                    target_strategy: derive_target_strategy(&alt.condition),
                    forced: true,
                    cooldown: alt
                        .cooldown_time
                        .filter(|cooldown| *cooldown > 0.0)
                        .map(|c| c / 10000.0),
                    duration_scaling: duration_scaling_for(alt),
                });
                break;
            }
        }
        self.skills = skills;
        self.pending_skills = pending;

        self.initialize_targeted_skill_tracking(&eval_runner, ctx);
    }

    /// Port of `initializeTargetedSkillTracking`: resolve each injected debuff to
    /// its external-debuff effects and queue a fixed-position
    /// [`PendingTargetedSkill`]. Injected debuffs are pre-resolved [`Skill`]s
    /// (the data layer performs the service lookup upstream).
    fn initialize_targeted_skill_tracking(
        &mut self,
        eval_runner: &SkillEvalRunner,
        ctx: &PrepareContext<'_>,
    ) {
        if self.injected_debuffs.is_empty() {
            return;
        }
        let debuffs = std::mem::take(&mut self.injected_debuffs);
        for debuff in &debuffs {
            let triggers = build_skill_data(&BuildSkillDataParams {
                runner: eval_runner,
                race_params: ctx.race_params,
                course: ctx.course,
                whole_course: ctx.whole_course,
                parser: ctx.parser,
                skill: &debuff.skill,
                ignore_null_effects: false,
                resolution: ctx.condition_resolution,
            });
            for trigger in triggers {
                let external: Vec<SkillEffectSpec> = get_external_debuff_effects(&trigger.effects)
                    .into_iter()
                    .copied()
                    .collect();
                if external.is_empty() {
                    continue;
                }
                let policy = ActivationSamplePolicy::Fixed(debuff.position);
                let realizations =
                    policy.sample(&trigger.regions, ctx.skill_samples, &mut *self.skill_rng);
                if realizations.is_empty() {
                    continue;
                }
                let windows = &realizations[ctx.round_iteration % realizations.len()];
                for &trigger_region in windows {
                    if !trigger_region.is_valid() {
                        continue;
                    }
                    self.pending_targeted_skills.push(PendingTargetedSkill {
                        skill_id: trigger.skill_id.clone(),
                        origin: TargetedSkillOrigin::Injection,
                        source_runner_id: None,
                        trigger: trigger_region,
                        effects: external.clone(),
                    });
                }
            }
        }
        self.injected_debuffs = debuffs;
    }

    fn skill_eval_runner(&self) -> SkillEvalRunner {
        SkillEvalRunner {
            base_stats: StatLine {
                speed: self.base_stats.speed.round() as i32,
                stamina: self.base_stats.stamina.round() as i32,
                power: self.base_stats.power.round() as i32,
                guts: self.base_stats.guts.round() as i32,
                wit: self.base_stats.wit.round() as i32,
            },
            strategy: self.strategy,
            mood: self.mood,
            popularity: self.popularity,
        }
    }

    /// The phase a position falls in, for counting an overtake.
    ///
    /// Read from the position rather than `self.phase` because this runs before
    /// `update_phase` on the same tick, so `self.phase` is still last tick's.
    fn phase_at(position: f64, distance: f64) -> Phase {
        let late = phase_start(distance, Phase::LateRace);
        let last_spurt = phase_start(distance, Phase::LastSpurt);
        let mid = phase_start(distance, Phase::MidRace);
        if position >= last_spurt {
            Phase::LastSpurt
        } else if position >= late {
            Phase::LateRace
        } else if position >= mid {
            Phase::MidRace
        } else {
            Phase::EarlyRace
        }
    }

    /// Count an overtake against the phase it happened in, against the final
    /// corner once that has started, and against late-race corners when
    /// `on_corner` (usage 11).
    ///
    /// The `change_order_up_*` conditions ask how many runners a runner has
    /// passed in a stretch of the race, so the count has to be kept, not
    /// sampled: the game fires The Final Sprint on "passed 2 or more after the
    /// late race began", and a per-tick "is gaining right now" can never reach
    /// 2. Counting per phase (rather than per condition token) is what lets a
    /// token for early or last spurt read its own number for free.
    ///
    /// Called from [`on_update`](Runner::on_update) once per tick, next to the
    /// order-band history so both read the same field snapshot.
    pub(crate) fn observe_overtakes(
        &mut self,
        order: Option<i64>,
        previous: Option<i64>,
        distance: f64,
        final_corner_start: Option<f64>,
        on_corner: bool,
    ) {
        let (Some(current), Some(previous)) = (order, previous) else {
            return;
        };
        // An overtake is the order improving, which means getting smaller.
        if current >= previous {
            return;
        }

        let position = self.position;
        let phase = Self::phase_at(position, distance);
        self.overtakes_by_phase[phase.index()] += 1;

        if final_corner_start.is_some_and(|start| position >= start) {
            self.overtakes_final_corner += 1;
        }
        if on_corner && phase.index() >= Phase::LateRace.index() {
            self.overtakes_late_corner += 1;
        }
    }

    /// Runners passed in `phase` alone.
    pub(crate) fn overtakes_in_phase(&self, phase: Phase) -> i64 {
        self.overtakes_by_phase[phase.index()]
    }

    /// Runners passed from the start of `phase` onwards.
    ///
    /// `change_order_up_end_after` asks for the late race *and* the last spurt,
    /// which is a range of phases rather than one of them.
    pub(crate) fn overtakes_from_phase(&self, phase: Phase) -> i64 {
        self.overtakes_by_phase[phase.index()..].iter().sum()
    }

    /// Fold this tick's finishing order into the `*_continue` band history.
    ///
    /// `order_rate_inXX_continue` / `order_rate_outXX_continue` require a band to
    /// have held for the whole race, not just at the activating tick (mechanics
    /// § order_rate). The first 5 seconds are ignored, so recording starts with
    /// the first tick past the grace period; from then on the runner keeps the
    /// lowest and highest order it has held.
    ///
    /// Called from [`on_update`](Runner::on_update) before the start-delay gate,
    /// so the band is sampled on race time: a runner held at the gate still
    /// records from the 5-second mark instead of starting late.
    pub(crate) fn observe_order_history(&mut self, order: Option<i64>) {
        if self.accumulate_time.t <= CONTINUE_GRACE_PERIOD_SECONDS {
            return;
        }
        let Some(order) = order else {
            return;
        };

        self.order_min_since_grace = Some(
            self.order_min_since_grace
                .map_or(order, |min| min.min(order)),
        );
        self.order_max_since_grace = Some(
            self.order_max_since_grace
                .map_or(order, |max| max.max(order)),
        );
    }

    /// Activate green (gate) skills at the start of the round.
    pub(crate) fn activate_gate_skills(&mut self, course_distance: f64) {
        let field = FieldView::at_gate();
        self.process_skill_activations(&field, course_distance);
    }

    /// Process self-skill activations for this tick.
    pub(crate) fn process_skill_activations(&mut self, field: &FieldView, course_distance: f64) {
        self.cleanup_expired_self_skills();
        self.extend_overtake_durations(field, course_distance);
        self.observe_preconditions(field);

        let mut i = self.pending_skills.len();
        while i > 0 {
            i -= 1;
            if i >= self.pending_skills.len() {
                continue;
            }

            // Expiry + explicit removal, checked by borrowing the id rather than
            // cloning it. This runs for every pending skill every tick, so the
            // old `skill_id.0.clone()` was the hottest allocation in the sim.
            let expired = self.position >= self.pending_skills[i].trigger.end;
            let removed = !self.pending_skill_removal.is_empty()
                && self
                    .pending_skill_removal
                    .contains(&self.pending_skills[i].skill_id.0);
            if expired || removed {
                self.pending_skills.remove(i);
                continue;
            }

            if self.position < self.pending_skills[i].trigger.start {
                continue;
            }

            let forced = self.pending_skills[i].forced;
            let base = self.pending_skills[i].skill_id.base().to_owned();
            let off_cooldown = forced
                || self
                    .skill_cooldown_until
                    .get(&base)
                    .copied()
                    .unwrap_or(f64::NEG_INFINITY)
                    <= self.accumulate_time.t;

            // Do not evaluate a dynamic condition while its skill remains on
            // cooldown. Only clone the pending entry once it actually qualifies,
            // instead of for every in-window skill every tick.
            if !forced && !(off_cooldown && self.pending_extra_passes(i, field)) {
                continue;
            }

            let skill = self.pending_skills[i].clone();
            // Alternatives of one skill are ordered, and the first whose
            // conditions hold wins. This loop walks backwards, so without the
            // check a later branch would take the proc from an earlier one that
            // is ready on the same tick — a gated branch losing to its fallback.
            if !forced && self.earlier_branch_is_ready(i, field) {
                continue;
            }
            if off_cooldown && self.wit_gate(&skill, &base) {
                self.activate_skill(&skill, course_distance, Some(field));
                if skill.cooldown.is_none() {
                    // A branch without a cooldown cannot re-arm, so its siblings
                    // must not follow it into the same tick.
                    self.pending_skill_removal.insert(skill.skill_id.0.clone());
                }
            }

            // A cooldown skill stays armed while its sampled region remains
            // valid. A short random window expires on the next tick, while a
            // dynamic region can reach a later window.
            let keep_armed = !forced
                && skill.cooldown.is_some()
                && !self.pending_skill_removal.contains(&skill.skill_id.0);
            if !keep_armed {
                self.pending_skills.remove(i);
            }
        }
    }

    /// Whether an earlier alternative of the same skill is ready on this tick.
    ///
    /// A skill's alternatives are ordered branches: the game walks them in data
    /// order and the first whose conditions hold activates the skill once. Both
    /// alternatives are armed, so the branch order is enforced here rather than
    /// by dropping the later triggers at build time.
    fn earlier_branch_is_ready(&self, idx: usize, field: &FieldView) -> bool {
        let skill_id = &self.pending_skills[idx].skill_id.0;
        self.pending_skills[..idx]
            .iter()
            .enumerate()
            .any(|(earlier, other)| {
                !other.forced
                    && &other.skill_id.0 == skill_id
                    && other.trigger.start <= self.position
                    && self.position < other.trigger.end
                    && self.pending_extra_passes(earlier, field)
            })
    }

    /// Extend every active effect whose duration grows per overtake
    /// ([`DurationScalingPolicy::IncrementOrderUp`]).
    ///
    /// An overtake is seen as this tick's order beating the previous tick's, the
    /// same signal the `change_order_up_*` conditions read. Each extension adds
    /// `1s * CourseDistance / 1000`, like the base duration, and the three
    /// overtakes are counted per active effect, so the skill's remaining
    /// duration grows once per overtake rather than once per effect copy.
    fn extend_overtake_durations(&mut self, field: &FieldView, course_distance: f64) {
        let (Some(current), Some(previous)) = (field.self_order, field.self_previous_order) else {
            return;
        };
        if current >= previous {
            return;
        }
        let extension = OVERTAKE_EXTENSION_SECONDS * (course_distance / 1000.0);
        let lists: [&mut Vec<ActiveSkill>; 6] = [
            &mut self.target_speed_skills_active,
            &mut self.current_speed_skills_active,
            &mut self.acceleration_skills_active,
            &mut self.lane_movement_skills_active,
            &mut self.change_lane_skills_active,
            &mut self.visible_distance_skills_active,
        ];
        for list in lists {
            for skill in list.iter_mut() {
                let Some(extensions) = skill.overtake_extensions else {
                    continue;
                };
                // `t >= 0` means the timer already expired this tick and the
                // effect is waiting for cleanup; extending it would resurrect a
                // buff whose modifier is about to be reversed.
                if extensions >= OVERTAKE_EXTENSION_CAP || skill.duration_timer.t >= 0.0 {
                    continue;
                }
                skill.duration_timer.t -= extension;
                skill.overtake_extensions = Some(extensions + 1);
            }
        }
    }

    /// One Wit eligibility roll per skill, cached across its trigger windows.
    ///
    /// The game checks activation chance before the race, so a skill either can
    /// activate for the whole race or not at all. The roll is taken lazily at
    /// the first qualifying window (which keeps the RNG stream identical to the
    /// previous single-window behavior for one-shot skills) and every later
    /// window of the same skill reuses the result instead of drawing again.
    fn wit_gate(&mut self, skill: &PendingSkill, base: &str) -> bool {
        // Forced activations fire unconditionally, bypassing the Wit roll —
        // the same contract as injected debuffs.
        if skill.forced {
            return true;
        }
        if let Some(&passed) = self.skill_wit_passes.get(base) {
            return passed;
        }
        let passed = self.should_skip_wit_check(skill) || self.do_wit_check();
        self.skill_wit_passes.insert(base.to_owned(), passed);
        passed
    }

    /// Expire every self-cast duration effect, reversing its modifier.
    ///
    /// Current-speed effects are the one exception to "reverse it": a
    /// natural-deceleration buff (type 22) folds its expired modifier into the
    /// runner's own current speed instead of dropping it, so true speed stays
    /// continuous and the ordinary deceleration rule walks it back to target
    /// (mechanics § Current Speed With Natural Deceleration). That is the whole
    /// point of the type: without it, expiry is an instant step down. A plain
    /// current-speed debuff (type 21) still reverses on the spot.
    fn cleanup_expired_self_skills(&mut self) {
        for modifier in drain_expired(&mut self.target_speed_skills_active) {
            self.modifiers.target_speed.add(-modifier);
        }
        let mut carryover = 0.0;
        let mut removed: Vec<(f64, bool)> = Vec::new();
        self.current_speed_skills_active.retain(|s| {
            if s.duration_timer.t >= 0.0 {
                removed.push((s.modifier, s.natural_deceleration));
                false
            } else {
                true
            }
        });
        for (modifier, natural) in removed {
            self.modifiers.current_speed.add(-modifier);
            if natural {
                carryover += modifier;
            }
        }
        self.current_speed += carryover;
        for modifier in drain_expired(&mut self.acceleration_skills_active) {
            self.modifiers.accel.add(-modifier);
        }
        self.lane_movement_skills_active
            .retain(|s| s.duration_timer.t < 0.0);
        self.change_lane_skills_active
            .retain(|s| s.duration_timer.t < 0.0);
        self.visible_distance_skills_active
            .retain(|s| s.duration_timer.t < 0.0);
    }

    /// Clear every pending precondition that holds on this tick.
    ///
    /// Runs for skills whose own window is still ahead, which is the usual case:
    /// "blocked for 2 s in the middle phase" gates a final-corner skill.
    fn observe_preconditions(&mut self, field: &FieldView) {
        for idx in 0..self.pending_skills.len() {
            let Some(precondition) = &self.pending_skills[idx].precondition else {
                continue;
            };
            let in_region = precondition
                .regions
                .iter()
                .any(|region| (region.start..region.end).contains(&self.position));
            let view = RunnerConditionView {
                runner: self,
                field,
            };
            if in_region && precondition.condition.eval(&view) {
                self.pending_skills[idx].precondition = None;
            }
        }
    }

    /// Whether nothing but its window, cooldown and Wit roll holds a skill back.
    fn pending_extra_passes(&self, idx: usize, field: &FieldView) -> bool {
        let skill = &self.pending_skills[idx];
        if skill.precondition.is_some() {
            return false;
        }
        let view = RunnerConditionView {
            runner: self,
            field,
        };
        eval_dynamic(&skill.extra_condition, &view)
    }

    fn should_skip_wit_check(&self, skill: &PendingSkill) -> bool {
        if !self.wit_checks_enabled {
            return true;
        }
        // Master data is authoritative when present: `activate_lot == 0` means
        // the skill is guaranteed eligible, `1` means it rolls.
        match skill.activate_lot {
            Some(0) => return true,
            Some(_) => return false,
            None => {}
        }
        // Legacy heuristic for skills master.mdb does not describe (GameTora-only
        // / unreleased): green stat-ups and uniques never roll.
        if let Some(first) = skill.effects.first() {
            let type_id = first.effect_type as i32;
            if (1..=6).contains(&type_id) {
                return true;
            }
        }
        skill.rarity == SkillRarity::Unique
    }

    fn do_wit_check(&mut self) -> bool {
        let wit = self.base_stats.wit;
        let roll = self.wit_rng.random();
        let threshold = crate::readouts::skill_activation_chance(wit);
        roll <= threshold
    }

    /// Resolve one effect spec into a concrete [`ResolvedSkillEffect`] against
    /// this runner's state, applying its value-scaling policy exactly once. The
    /// Recovery drain override is a Recovery-specific pre-step that consumes no
    /// RNG roll (see [`resolve_effect_modifier`]).
    fn resolve_effect(
        &mut self,
        base_skill_id: &str,
        spec: &SkillEffectSpec,
        field: Option<&FieldView>,
    ) -> ResolvedSkillEffect {
        let override_value = self.stamina_drain_overrides.get(base_skill_id).copied();
        let activated_green_count = self.activated_ledger.activated_green_count();
        let distance_from_top = self.value_distance_from_top(field);
        // Vacuum's overtakes are against a synthetic field, so usage 11 takes
        // its top tier there (`None`), like usage 19.
        let late_corner_overtakes = (self.condition_resolution != ConditionResolution::Static)
            .then_some(self.overtakes_late_corner);
        let highest_raw_stat = [
            self.stats.speed,
            self.stats.stamina,
            self.stats.power,
            self.stats.guts,
            self.stats.wit,
        ]
        .into_iter()
        .max()
        .unwrap_or_default();
        let context = EffectResolutionContext::new(Some(&mut *self.skill_rng))
            .with_activated_green_count(activated_green_count)
            .with_career_fans(self.fans)
            .with_distance_from_top(distance_from_top)
            .with_late_corner_overtakes(late_corner_overtakes)
            .with_highest_raw_stat(Some(highest_raw_stat));
        let modifier = resolve_effect_modifier(spec, override_value, context).unwrap_or(0.0);
        ResolvedSkillEffect {
            target: spec.target,
            effect_type: spec.effect_type,
            base_duration: spec.base_duration,
            modifier,
        }
    }

    /// The gap to the leader value scaling (usage 19) reads at activation.
    ///
    /// `None` means "assume the bonus": the vacuum engine's leader is a
    /// synthetic pacer, so its gap says nothing about a real race and the
    /// skill is valued at its best case.
    fn value_distance_from_top(&self, field: Option<&FieldView>) -> Option<f64> {
        if self.condition_resolution == ConditionResolution::Static {
            return None;
        }
        field
            .and_then(|field| field.leader_position)
            .map(|leader| (leader - self.position).max(0.0))
    }

    /// Resolve an alternative's duration policy against this runner's state.
    ///
    /// Reads the caster's absolute HP and its gap to the leader, both sampled at
    /// activation, which is when the game fixes the duration.
    fn duration_multiplier(&self, policy: DurationScalingPolicy, field: Option<&FieldView>) -> f64 {
        let distance_from_top = field
            .and_then(|field| field.leader_position)
            .map(|leader| (leader - self.position).max(0.0));
        initial_multiplier(
            policy,
            self.health_policy.current_health(),
            distance_from_top,
        )
    }

    fn activate_skill(
        &mut self,
        skill: &PendingSkill,
        course_distance: f64,
        field: Option<&FieldView>,
    ) {
        let mut specs = skill.effects.clone();
        specs.sort_by_key(|e| i32::from(e.effect_type as i32 == 42));
        let base_skill_id = skill.skill_id.base().to_owned();
        // The duration policy is per alternative, so its state-dependent
        // multiplier is resolved once per activation rather than per effect.
        let duration_multiplier = self.duration_multiplier(skill.duration_scaling, field);

        for spec in &specs {
            // Resolve the effect's value-scaling policy exactly once against the
            // caster's state, before self-application or external-debuff routing.
            let resolved = self.resolve_effect(&base_skill_id, spec, field);

            // External debuffs target other runners (e.g. Wild Wind / Speed
            // Eater bundle a self-buff with an opponent-facing Current Speed
            // debuff; the Hesitant family debuffs a whole enemy strategy). They
            // must never land on the caster: emit the already-resolved effect to
            // the per-frame outbox so the race aggregate's
            // `coordinate_external_debuffs` pass routes it onto the target
            // runners via `receive_targeted_effect`. The caster resolves the
            // value here so the receiver never re-resolves it.
            if is_emittable_external_effect(&resolved) {
                self.emitted_debuffs.push(EmittedDebuff {
                    skill_id: skill.skill_id.clone(),
                    effect: resolved,
                    target: resolved.target,
                    target_strategy: skill.target_strategy,
                    target_details: spec.target_details,
                });
                continue;
            }
            // A selector that names someone other than the caster, without a
            // route to them, is a no-op: the skill still fires and its other
            // effects still apply, but this one lands nowhere. `UmaId` and
            // `AheadOfPosition` are the live cases — their selector value lives
            // in the raw `target_details` column, which the extract does not
            // carry, so the engine cannot say which uma or which placing they
            // mean. Applying them to the caster instead would be a guess.
            if !matches!(resolved.target, SkillTarget::SelfTarget | SkillTarget::All) {
                continue;
            }
            // Record positive self-buffs (resolved value) so opponents can react
            // via is_other_character_activate_advantage_skill (arg = SkillType).
            if resolved.modifier > 0.0 {
                let t = resolved.effect_type as i64;
                if (0..64).contains(&t) {
                    self.activated_advantage_effect_types |= 1u64 << t;
                }
            }
            let scaling = if skill.rarity == SkillRarity::Evolution {
                self.modifiers.special_skill_duration_scaling
            } else {
                1.0
            };
            // A negative base duration means until the finish.
            let scaled_duration = if resolved.base_duration < 0.0 {
                f64::INFINITY
            } else {
                resolved.base_duration * duration_multiplier * (course_distance / 1000.0) * scaling
            };
            self.apply_self_effect(skill, &resolved, scaled_duration, course_distance, field);
        }

        let half_race = usize::from(self.position >= course_distance / 2.0);
        self.skills_activated_half_race_map[half_race] += 1;
        self.skills_activated_phase_map[self.phase.index()] += 1;
        self.skills_activated_count += 1;
        // Every activation appends, so a cooldown skill's second proc shows up
        // in the activation log (and in collectors) as its own entry.
        self.used_skills.push(skill.skill_id.0.clone());
        // Arm the cooldown gate: the next trigger window of this skill cannot
        // activate until the scaled cooldown has elapsed on the race clock.
        if let Some(cooldown) = skill.cooldown {
            let scaled = cooldown * (course_distance / 1000.0);
            self.skill_cooldown_until
                .insert(base_skill_id.clone(), self.accumulate_time.t + scaled);
        }
        // Record only after a successful activation so caster-context scaling
        // (usage 14) counts greens that actually fired this round.
        self.activated_ledger.record(&base_skill_id, &skill.tags);
    }

    /// Add a stat-up effect (types 1–5, or 32 for all five) to the runner.
    ///
    /// Stamina also moves the base stat the HP pool reads, and Power also moves
    /// the Charge Up stat, which excludes the ground penalty baked into
    /// `adjusted_stats` (mechanics § Charge Up). Any other type is ignored.
    fn add_stat_bonus(&mut self, stat: SkillType, modifier: f64) {
        match stat {
            SkillType::SpeedUp => {
                self.adjusted_stats.speed = (self.adjusted_stats.speed + modifier).max(1.0);
            }
            SkillType::StaminaUp => {
                self.adjusted_stats.stamina = (self.adjusted_stats.stamina + modifier).max(1.0);
                self.base_stats.stamina = (self.base_stats.stamina + modifier).max(1.0);
            }
            SkillType::PowerUp => {
                self.adjusted_stats.power = (self.adjusted_stats.power + modifier).max(1.0);
                self.power_skill_modifier += modifier;
            }
            SkillType::GutsUp => {
                self.adjusted_stats.guts = (self.adjusted_stats.guts + modifier).max(1.0);
            }
            SkillType::WisdomUp => {
                self.adjusted_stats.wit = (self.adjusted_stats.wit + modifier).max(1.0);
            }
            SkillType::AllStatsUp => {
                for single in [
                    SkillType::SpeedUp,
                    SkillType::StaminaUp,
                    SkillType::PowerUp,
                    SkillType::GutsUp,
                    SkillType::WisdomUp,
                ] {
                    self.add_stat_bonus(single, modifier);
                }
            }
            _ => {}
        }
    }

    fn apply_self_effect(
        &mut self,
        skill: &PendingSkill,
        effect: &ResolvedSkillEffect,
        duration: f64,
        course_distance: f64,
        field: Option<&FieldView>,
    ) {
        match effect.effect_type {
            SkillType::Noop => {}
            SkillType::SpeedUp
            | SkillType::StaminaUp
            | SkillType::PowerUp
            | SkillType::GutsUp
            | SkillType::WisdomUp
            | SkillType::AllStatsUp => self.add_stat_bonus(effect.effect_type, effect.modifier),
            SkillType::ChangeStrategy => self.position_keep_strategy = Strategy::Runaway,
            // Read pre-race off the pending queue by `rushed_chance` (the rushed
            // roll runs before gate skills fire), so activation is a no-op.
            SkillType::RushedChance => {}
            // Frenzied (type 13) only ever targets opponents (KakariStrategy);
            // a self-application is a no-op.
            SkillType::RushedDuration => {}
            SkillType::MultiplyStartDelay => self.start_delay *= effect.modifier,
            SkillType::SetStartDelay => self.start_delay = effect.modifier,
            SkillType::TargetSpeed => {
                self.modifiers.target_speed.add(effect.modifier);
                self.target_speed_skills_active
                    .push(active_skill(skill, effect, duration, false));
            }
            SkillType::Accel => {
                self.modifiers.accel.add(effect.modifier);
                self.acceleration_skills_active
                    .push(active_skill(skill, effect, duration, false));
            }
            SkillType::LaneMovementSpeed => {
                self.lane_movement_skills_active
                    .push(active_skill(skill, effect, duration, false));
            }
            SkillType::CurrentSpeed | SkillType::CurrentSpeedWithNaturalDeceleration => {
                self.modifiers.current_speed.add(effect.modifier);
                let natural = effect.effect_type == SkillType::CurrentSpeedWithNaturalDeceleration;
                self.current_speed_skills_active
                    .push(active_skill(skill, effect, duration, natural));
            }
            SkillType::Recovery => {
                if effect.modifier > 0.0 {
                    self.heals_activated_count += 1;
                }
                self.health_policy.recover(effect.modifier);
                if self.phase.index() >= 2 && !self.is_last_spurt {
                    self.force_last_spurt_check();
                }
            }
            SkillType::ActivateRandomGold => {
                // `modifier` is already divided by 10000 when the effect is
                // classified, so 564 Escapades' 10000 is 1 rare skill here and
                // its unique's 20000 is 2. Each skill it activates starts at
                // this race's course distance, not this effect's duration.
                //
                // A gold caster counts as spent first: `used_skills` lists it only
                // after its effects, so a gold it summons could summon it back.
                if is_summonable_gold(skill.rarity) {
                    self.pending_skill_removal.insert(skill.skill_id.0.clone());
                }
                self.activate_random_gold_skill(effect.modifier as usize, course_distance, field);
            }
            SkillType::ExtendEvolvedDuration => {
                self.modifiers.special_skill_duration_scaling = effect.modifier;
            }
            SkillType::ChangeLane => {
                self.change_lane_skills_active
                    .push(active_skill(skill, effect, duration, false));
            }
            // Timed for its duration, like the other active effects: the runner
            // reads its own visible distance through `visible_distance()` rather
            // than accumulating into a counter, so nothing to undo on expiry.
            // A negative base duration means the rest of the race (the Savvy
            // skills), like the stat bonus those skills carry beside it.
            SkillType::VisibleDistance if effect.base_duration < 0.0 => {
                self.permanent_visible_distance += effect.modifier;
            }
            SkillType::VisibleDistance => {
                self.visible_distance_skills_active
                    .push(active_skill(skill, effect, duration, false));
            }
        }
    }

    fn activate_random_gold_skill(
        &mut self,
        count: usize,
        course_distance: f64,
        field: Option<&FieldView>,
    ) {
        // Candidates come from the loadout, not from the armed set. A gold whose
        // own conditions cannot hold on this course — a medium-only skill in a
        // mile — never arms, yet the game still lets a random-gold effect summon
        // it: the summon ignores the gold's conditions, distance type included.
        let mut seen_bases = std::collections::HashSet::new();
        let mut gold_candidates: Vec<PendingSkill> = Vec::new();
        for skill in &self.skills {
            if !is_summonable_gold(skill.rarity) {
                continue;
            }
            if !seen_bases.insert(skill.skill_id.base().to_owned()) {
                continue;
            }
            // A gold with a cooldown never joins `pending_skill_removal` when it
            // fires on its own, so the activation log is what marks it used.
            if self.pending_skill_removal.contains(&skill.skill_id.0)
                || self.used_skills.contains(&skill.skill_id.0)
            {
                continue;
            }
            for alt in &skill.alternatives {
                let effects = build_skill_effects(alt, skill.level);
                if effects.is_empty() {
                    continue;
                }
                gold_candidates.push(PendingSkill {
                    skill_id: skill.skill_id.clone(),
                    rarity: skill.rarity,
                    tags: skill.tags.clone(),
                    activate_lot: skill.activate_lot,
                    trigger: Region::new(self.position, self.position + 1.0),
                    effects,
                    extra_condition: None,
                    precondition: None,
                    target_strategy: derive_target_strategy(&alt.condition),
                    forced: true,
                    cooldown: alt
                        .cooldown_time
                        .filter(|cooldown| *cooldown > 0.0)
                        .map(|c| c / 10000.0),
                    duration_scaling: duration_scaling_for(alt),
                });
                break;
            }
        }

        let mut i = gold_candidates.len();
        while i > 0 {
            i -= 1;
            let j = self.force_skill_activator_rng.uniform(i as u32 + 1) as usize;
            gold_candidates.swap(i, j);
        }

        // Every pick is spent before any of them fires, so a summoned gold that
        // summons golds itself cannot pick one of them again.
        gold_candidates.truncate(count);
        for skill in &gold_candidates {
            self.pending_skill_removal.insert(skill.skill_id.0.clone());
        }
        for skill in &gold_candidates {
            self.activate_skill(skill, course_distance, field);
        }
    }

    /// Process targeted (injected / cross-runner) skill activations this tick.
    pub(crate) fn process_targeted_skill_activations(&mut self, course_distance: f64) {
        self.cleanup_expired_targeted_skills();

        let mut i = self.pending_targeted_skills.len();
        while i > 0 {
            i -= 1;
            if i >= self.pending_targeted_skills.len() {
                continue;
            }
            let trigger = self.pending_targeted_skills[i].trigger;
            if self.position >= trigger.end {
                self.pending_targeted_skills.remove(i);
                continue;
            }
            if self.position >= trigger.start {
                let skill = self.pending_targeted_skills[i].clone();
                self.apply_targeted_effect(&skill, course_distance);
                self.pending_targeted_skills.remove(i);
            }
        }
    }

    fn cleanup_expired_targeted_skills(&mut self) {
        for modifier in drain_expired_targeted(&mut self.targeted_target_speed_active) {
            self.modifiers.target_speed.add(-modifier);
        }
        let mut carryover = 0.0;
        let mut removed: Vec<(f64, bool)> = Vec::new();
        self.targeted_current_speed_active.retain(|s| {
            if s.skill.duration_timer.t >= 0.0 {
                removed.push((s.skill.modifier, s.skill.natural_deceleration));
                false
            } else {
                true
            }
        });
        for (modifier, natural) in removed {
            self.modifiers.current_speed.add(-modifier);
            if natural {
                carryover += modifier;
            }
        }
        self.current_speed += carryover;
        for modifier in drain_expired_targeted(&mut self.targeted_acceleration_active) {
            self.modifiers.accel.add(-modifier);
        }
        self.targeted_lane_movement_skills_active
            .retain(|s| s.skill.duration_timer.t < 0.0);
        self.targeted_change_lane_skills_active
            .retain(|s| s.skill.duration_timer.t < 0.0);
        self.targeted_visible_distance_active
            .retain(|s| s.skill.duration_timer.t < 0.0);
    }

    /// Apply an **injected** targeted skill (from the debuff test harness, which
    /// has no caster). Injected effects are unresolved specs, so they are
    /// resolved receiver-locally here. Only caster-context policies (usage 14)
    /// are unsafe without a caster, and those are rejected at the injection DTO
    /// boundary before the race.
    fn apply_targeted_effect(&mut self, skill: &PendingTargetedSkill, course_distance: f64) {
        let mut specs = skill.effects.clone();
        specs.sort_by_key(|e| i32::from(e.effect_type as i32 == 42));
        let base_skill_id = skill.skill_id.base().to_owned();
        let meta = TargetedEffectMeta {
            skill_id: skill.skill_id.clone(),
            origin: skill.origin,
            source_runner_id: skill.source_runner_id,
        };

        for spec in &specs {
            let resolved = self.resolve_effect(&base_skill_id, spec, None);
            self.apply_resolved_targeted_effect(&meta, &resolved, course_distance);
        }
    }

    /// Record and apply one already-resolved targeted effect. Shared by the
    /// injected path (which resolves receiver-locally) and the cross-runner path
    /// (which receives values already resolved by the caster).
    fn apply_resolved_targeted_effect(
        &mut self,
        meta: &TargetedEffectMeta,
        effect: &ResolvedSkillEffect,
        course_distance: f64,
    ) {
        let scaled_duration = effect.base_duration * (course_distance / 1000.0);
        self.used_targeted_skills.push(UsedTargetedSkill {
            skill_id: meta.skill_id.clone(),
            position: self.position,
            effect_type: effect.effect_type,
            effect_target: effect.target,
        });
        self.apply_targeted_effect_kind(meta, effect, scaled_duration);
    }

    fn apply_targeted_effect_kind(
        &mut self,
        meta: &TargetedEffectMeta,
        effect: &ResolvedSkillEffect,
        duration: f64,
    ) {
        match effect.effect_type {
            SkillType::Noop | SkillType::ChangeStrategy | SkillType::RushedChance => {}
            // Frenzied family: worsen a rushed opponent by **overwriting** its
            // rushed timer to the debuff's fixed window (modifier is 5.0s,
            // already scaled). Only meaningful while the target is currently
            // rushed — there is no timer to overwrite otherwise.
            //
            // Not an extension and not stackable: the window restarts at the
            // debuff's value each time, which can shorten a spell that had more
            // budget left. `rushed_timer_locked` then suppresses the 3-second
            // snap-out roll, so nothing but the window ends the spell.
            SkillType::RushedDuration => {
                if self.is_rushed {
                    self.rushed_timer.t = 0.0;
                    self.rushed_max_duration = effect.modifier.max(0.0);
                    self.rushed_timer_locked = true;
                }
            }
            SkillType::SpeedUp
            | SkillType::StaminaUp
            | SkillType::PowerUp
            | SkillType::GutsUp
            | SkillType::WisdomUp
            | SkillType::AllStatsUp => self.add_stat_bonus(effect.effect_type, effect.modifier),
            SkillType::MultiplyStartDelay => self.start_delay *= effect.modifier,
            SkillType::SetStartDelay => self.start_delay = effect.modifier,
            SkillType::TargetSpeed => {
                self.modifiers.target_speed.add(effect.modifier);
                self.targeted_target_speed_active
                    .push(active_targeted(meta, effect, duration, false));
            }
            SkillType::Accel => {
                self.modifiers.accel.add(effect.modifier);
                self.targeted_acceleration_active
                    .push(active_targeted(meta, effect, duration, false));
            }
            SkillType::LaneMovementSpeed => {
                self.targeted_lane_movement_skills_active
                    .push(active_targeted(meta, effect, duration, false));
            }
            SkillType::CurrentSpeed | SkillType::CurrentSpeedWithNaturalDeceleration => {
                self.modifiers.current_speed.add(effect.modifier);
                let natural = effect.effect_type == SkillType::CurrentSpeedWithNaturalDeceleration;
                self.targeted_current_speed_active
                    .push(active_targeted(meta, effect, duration, natural));
            }
            SkillType::Recovery => {
                self.health_policy.recover(effect.modifier);
                if self.phase.index() >= 2 && !self.is_last_spurt {
                    self.force_last_spurt_check();
                }
            }
            SkillType::ActivateRandomGold | SkillType::ExtendEvolvedDuration => {}
            SkillType::ChangeLane => {
                self.targeted_change_lane_skills_active
                    .push(active_targeted(meta, effect, duration, false));
            }
            // Narrowing (or widening) someone else's view — Illusionist and the
            // Disorient pair. Same timed bucket as a self cast, on the receiver.
            SkillType::VisibleDistance => {
                self.targeted_visible_distance_active
                    .push(active_targeted(meta, effect, duration, false));
            }
        }
    }

    /// Entry point for a cross-runner targeted effect (routed by the aggregate).
    ///
    /// The effects arrive **already resolved by the caster** (see
    /// `Self::activate_skill`); the receiver must not re-resolve them, which is
    /// enforced by the [`ResolvedSkillEffect`] type.
    pub fn receive_targeted_effect(
        &mut self,
        skill_id: SkillId,
        effects: Vec<ResolvedSkillEffect>,
        source_runner_id: crate::shared_kernel::ids::RunnerId,
        course_distance: f64,
    ) {
        let meta = TargetedEffectMeta {
            skill_id,
            origin: TargetedSkillOrigin::Runner,
            source_runner_id: Some(source_runner_id),
        };
        let mut effects = effects;
        effects.sort_by_key(|e| i32::from(e.effect_type as i32 == 42));
        for resolved in &effects {
            self.apply_resolved_targeted_effect(&meta, resolved, course_distance);
        }
    }
}

/// Identity of a targeted-effect application, shared by the injected and
/// cross-runner paths so the per-effect application logic is written once.
struct TargetedEffectMeta {
    skill_id: SkillId,
    origin: TargetedSkillOrigin,
    source_runner_id: Option<crate::shared_kernel::ids::RunnerId>,
}

fn active_skill(
    skill: &PendingSkill,
    effect: &ResolvedSkillEffect,
    duration: f64,
    natural_deceleration: bool,
) -> ActiveSkill {
    ActiveSkill {
        skill_id: skill.skill_id.clone(),
        duration_timer: Timer::new(-duration),
        modifier: effect.modifier,
        effect_target: effect.target,
        effect_type: effect.effect_type,
        natural_deceleration,
        overtake_extensions: if skill.duration_scaling.extends_per_overtake() {
            Some(0)
        } else {
            None
        },
    }
}

fn active_targeted(
    meta: &TargetedEffectMeta,
    effect: &ResolvedSkillEffect,
    duration: f64,
    natural_deceleration: bool,
) -> ActiveTargetedSkill {
    ActiveTargetedSkill {
        skill: ActiveSkill {
            skill_id: meta.skill_id.clone(),
            duration_timer: Timer::new(-duration),
            modifier: effect.modifier,
            effect_target: effect.target,
            effect_type: effect.effect_type,
            natural_deceleration,
            // A routed effect is fixed by the caster: only the caster can see its
            // own overtakes, so the receiver never grows the timer.
            overtake_extensions: None,
        },
        origin: meta.origin,
        source_runner_id: meta.source_runner_id,
    }
}

/// Drain expired (timer ≥ 0) self active skills, returning their modifiers so the
/// caller can reverse each on the runner's Kahan accumulator.
fn drain_expired(skills: &mut Vec<ActiveSkill>) -> Vec<f64> {
    let mut removed = Vec::new();
    skills.retain(|s| {
        if s.duration_timer.t >= 0.0 {
            removed.push(s.modifier);
            false
        } else {
            true
        }
    });
    removed
}

/// Drain expired targeted active skills, returning their modifiers.
fn drain_expired_targeted(skills: &mut Vec<ActiveTargetedSkill>) -> Vec<f64> {
    let mut removed = Vec::new();
    skills.retain(|s| {
        if s.skill.duration_timer.t >= 0.0 {
            removed.push(s.skill.modifier);
            false
        } else {
            true
        }
    });
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::course::model::{CourseData, Straight};
    use crate::runner::lifecycle::{CreateRunner, RunnerAptitudes};
    use crate::runner::test_support::{test_course, test_race_params, test_whole_course};
    use crate::shared_kernel::ids::{RunnerId, SkillId};
    use crate::shared_kernel::language::{Aptitude, GroundCondition, Mood, Strategy};
    use crate::shared_kernel::params::StatLine;
    use crate::shared_kernel::rng::Xoshiro256StarStar;
    use crate::skills::condition::catalog::build_catalog;
    use crate::skills::condition::language::ConditionParser;
    use crate::skills::effect::{SkillRarity, SkillTarget, SkillType};
    use crate::skills::model::{RawSkillEffect, Skill, SkillAlternative};
    use crate::stamina::policy::{NoopStaminaPolicy, RaceStateSlice, StaminaPolicy, StaminaStats};
    use std::collections::HashMap;

    fn eval_runner() -> SkillEvalRunner {
        SkillEvalRunner {
            base_stats: StatLine {
                speed: 1000,
                stamina: 1000,
                power: 1000,
                guts: 1000,
                wit: 800,
            },
            strategy: Strategy::PaceChaser,
            mood: Mood::Normal,
            popularity: 0,
        }
    }

    fn target_speed_skill(id: &str, rarity: SkillRarity, condition: &str) -> Skill {
        Skill {
            skill_id: SkillId::new(id),
            rarity,
            tags: vec![],
            activate_lot: None,
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: 30000.0,
                base_duration_usage: None,
                cooldown_time: None,
                condition: condition.to_owned(),
                precondition: None,
                effects: vec![RawSkillEffect {
                    modifier: 4500.0,
                    target: SkillTarget::SelfTarget,
                    effect_type: 27, // TargetSpeed
                    value_usage: None,
                    value_level_usage: None,
                    pre_applied_multiplier: None,
                    target_details: None,
                }],
            }],
        }
    }

    /// A Savvy-shaped skill: Wisdom Up (type 5) bundled with a vision effect (type 8, +10 m), gated on the Pace Chaser running style — the exact shape of real skill 201531 (Pace Chaser Savvy ◎).
    fn savvy_skill(id: &str) -> Skill {
        Skill {
            skill_id: SkillId::new(id),
            rarity: SkillRarity::White,
            tags: vec![],
            activate_lot: None,
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: -10000.0,
                base_duration_usage: None,
                cooldown_time: None,
                condition: "running_style==2".to_owned(),
                precondition: None,
                effects: vec![
                    RawSkillEffect {
                        modifier: 600000.0,
                        target: SkillTarget::SelfTarget,
                        effect_type: 5, // Wisdom Up (modeled)
                        value_usage: Some(1),
                        value_level_usage: Some(1),
                        pre_applied_multiplier: None,
                        target_details: None,
                    },
                    RawSkillEffect {
                        modifier: 100000.0,
                        target: SkillTarget::SelfTarget,
                        effect_type: 8, // vision: +10 m of visible distance
                        value_usage: Some(1),
                        value_level_usage: Some(1),
                        pre_applied_multiplier: None,
                        target_details: None,
                    },
                ],
            }],
        }
    }

    fn runaway_skill(condition: &str) -> Skill {
        Skill {
            skill_id: SkillId::new("202051"),
            rarity: SkillRarity::Gold,
            tags: vec![101, 612],
            activate_lot: None,
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: -1.0,
                base_duration_usage: None,
                cooldown_time: Some(0.0),
                condition: condition.to_owned(),
                precondition: Some(String::new()),
                effects: vec![RawSkillEffect {
                    modifier: 0.0,
                    target: SkillTarget::SelfTarget,
                    effect_type: 6,
                    value_usage: Some(1),
                    value_level_usage: Some(1),
                    pre_applied_multiplier: None,
                    target_details: None,
                }],
            }],
        }
    }

    fn build(skill: &Skill) -> Vec<SkillTrigger> {
        let course = test_course();
        let catalog = build_catalog();
        let parser = ConditionParser::new(&catalog);
        let rp = test_race_params();
        let wc = test_whole_course(&course);
        let eval = eval_runner();
        build_skill_data(&BuildSkillDataParams {
            runner: &eval,
            race_params: &rp,
            course: &course,
            whole_course: &wc,
            parser: &parser,
            skill,
            ignore_null_effects: false,
            resolution: ConditionResolution::Dynamic,
        })
    }

    #[test]
    fn build_skill_data_folds_skill_level_into_flagged_effects() {
        let mut leveled = target_speed_skill("100011", SkillRarity::Unique, "phase>=1");
        leveled.alternatives[0].effects[0].value_level_usage = Some(1);

        let at_level_one = build(&leveled);
        assert_eq!(at_level_one[0].effects[0].modifier, 0.45);

        leveled.level = 6;
        let at_level_six = build(&leveled);
        assert!((at_level_six[0].effects[0].modifier - 0.45 * 1.13).abs() < 1e-12);

        // An effect without the level flag keeps its stored value at any level.
        let mut unflagged = target_speed_skill("100012", SkillRarity::Unique, "phase>=1");
        unflagged.level = 6;
        assert_eq!(build(&unflagged)[0].effects[0].modifier, 0.45);
    }

    #[test]
    fn build_skill_data_produces_trigger_for_phase_condition() {
        let skill = target_speed_skill("100001", SkillRarity::Gold, "phase>=2");
        let triggers = build(&skill);
        assert_eq!(triggers.len(), 1);
        assert!(!triggers[0].regions.0.is_empty());
        assert_eq!(triggers[0].effects[0].effect_type, SkillType::TargetSpeed);
        assert!(triggers[0].regions.0[0].start >= 1200.0);
    }

    #[test]
    fn build_skill_data_arms_the_gated_branch_and_its_fallback() {
        // Seirios-shaped: the first alternative adds a popularity gate, the
        // second is the unconditional fallback. A supplied rank has to choose
        // between them, under the vacuum (static) resolution too, which is what
        // a compare mode's assumed popularity uses. Both branches arm when both
        // can fire; the choice is made at activation time, in data order.
        fn popularity_split_skill() -> Skill {
            let alternative = |condition: &str, modifier: f64| SkillAlternative {
                base_duration: 40000.0,
                base_duration_usage: None,
                cooldown_time: None,
                condition: condition.to_owned(),
                precondition: None,
                effects: vec![RawSkillEffect {
                    modifier,
                    target: SkillTarget::SelfTarget,
                    effect_type: 31, // Acceleration
                    value_usage: None,
                    value_level_usage: None,
                    pre_applied_multiplier: None,
                    target_details: None,
                }],
            };

            Skill {
                skill_id: SkillId::new("100701"),
                rarity: SkillRarity::Unique,
                tags: vec![],
                activate_lot: None,
                level: 1,
                alternatives: vec![
                    alternative("phase>=1&popularity<=3", 5000.0),
                    alternative("phase>=1", 2000.0),
                ],
            }
        }

        fn build_at(popularity: i64, resolution: ConditionResolution) -> Vec<SkillTrigger> {
            let course = test_course();
            let catalog = build_catalog();
            let parser = ConditionParser::new(&catalog);
            let rp = test_race_params();
            let wc = test_whole_course(&course);
            let mut eval = eval_runner();
            eval.popularity = popularity;
            build_skill_data(&BuildSkillDataParams {
                runner: &eval,
                race_params: &rp,
                course: &course,
                whole_course: &wc,
                parser: &parser,
                skill: &popularity_split_skill(),
                ignore_null_effects: false,
                resolution,
            })
        }

        for resolution in [ConditionResolution::Dynamic, ConditionResolution::Static] {
            // A favourite satisfies the gate, so the gated branch arms first and
            // the fallback stays behind it as the second choice.
            let favourite = build_at(1, resolution);
            assert_eq!(favourite.len(), 2, "gate plus fallback ({resolution:?})");
            assert_eq!(favourite[0].effects[0].modifier, 0.5);
            assert_eq!(favourite[1].effects[0].modifier, 0.2);

            // A long shot cannot satisfy the gate, so only the fallback arms.
            let long_shot = build_at(9, resolution);
            assert_eq!(long_shot.len(), 1, "fallback only ({resolution:?})");
            assert_eq!(long_shot[0].effects[0].modifier, 0.2);

            // An unknown rank satisfies every gate, so both arm and the first
            // branch listed wins. That is the pre-knob behaviour, kept for
            // callers that send none.
            let unknown = build_at(0, resolution);
            assert_eq!(unknown.len(), 2);
            assert_eq!(unknown[0].effects[0].modifier, 0.5);
        }
    }

    /// Two alternatives whose gates both pass, with the stronger branch first.
    fn two_branch_skill() -> Skill {
        let alternative = |modifier: f64| SkillAlternative {
            base_duration: 50000.0,
            base_duration_usage: None,
            cooldown_time: Some(5_000_000.0),
            condition: "phase>=2".to_owned(),
            precondition: None,
            effects: vec![RawSkillEffect {
                modifier,
                target: SkillTarget::SelfTarget,
                effect_type: 27,
                value_usage: Some(1),
                value_level_usage: None,
                pre_applied_multiplier: None,
                target_details: None,
            }],
        };

        Skill {
            skill_id: SkillId::new("100671"),
            rarity: SkillRarity::Unique,
            tags: vec![],
            activate_lot: Some(0),
            level: 1,
            alternatives: vec![alternative(4500.0), alternative(3500.0)],
        }
    }

    #[test]
    fn the_earliest_satisfied_alternative_wins() {
        // Both alternatives pass on the same tick, so data order decides: the
        // loop walks pending skills backwards, which would hand the proc to the
        // weaker branch without the branch-priority check.
        let mut r = runner_with_skills(vec![two_branch_skill()]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        assert_eq!(r.pending_skills.len(), 2, "both branches arm");
        r.position = r.pending_skills[0].trigger.start + 1.0;

        r.process_skill_activations(&FieldView::at_gate(), 2400.0);

        assert_eq!(r.used_skills.len(), 1, "one activation only");
        assert!((r.modifiers.target_speed.total() - 0.45).abs() < 1e-12);
    }

    /// CM23 (`10504`): 2000 m turf whose last straight runs 1690–2000 m.
    fn last_straight_course() -> CourseData {
        let mut course = test_course();
        course.distance = 2000.0;
        course.straights = vec![
            Straight {
                start: 0.0,
                end: 375.0,
                front_type: 1,
            },
            Straight {
                start: 875.0,
                end: 1200.0,
                front_type: 1,
            },
            Straight {
                start: 1690.0,
                end: 2000.0,
                front_type: 1,
            },
        ];
        course
    }

    #[test]
    fn the_last_straight_ult_takes_the_branch_its_gap_belongs_to() {
        // Eternal Encompassing Shine: 0.45 near the front, 0.35 when further
        // back, both while 2nd-5th in the last straight. The far branch used to
        // be dropped at build time, so a strung-out field never fired the skill.
        let mut skill = two_branch_skill();
        let gate =
            |condition: &str| format!("is_last_straight_onetime==1&order>=2&order<=5&{condition}");
        skill.alternatives[0].condition = gate("distance_diff_top<=5");
        skill.alternatives[1].condition = gate("distance_diff_top>5");

        let fire = |gap: f64| {
            let course = last_straight_course();
            let mut r = runner_with_skills_on(&course, vec![skill.clone()], HashMap::new());
            prepare_on(&mut r, &course);
            r.wit_checks_enabled = false;
            r.position = 1720.0;
            let field = FieldView {
                self_order: Some(4),
                num_umas: 9,
                leader_position: Some(r.position + gap),
                ..FieldView::at_gate()
            };
            r.process_skill_activations(&field, course.distance);
            assert_eq!(r.used_skills.len(), 1, "gap {gap} fires once");
            r.modifiers.target_speed.total()
        };

        assert!(
            (fire(3.0) - 0.45).abs() < 1e-12,
            "within 5 m: the near branch"
        );
        assert!(
            (fire(9.0) - 0.35).abs() < 1e-12,
            "further back: the far branch"
        );
    }

    #[test]
    fn empty_precondition_is_treated_as_none_and_still_activates() {
        // Regression (ADR-0004 Option-B bug #2): skills whose data carries
        // `precondition: ""` (e.g. all_corner_random / rotation greens) must treat
        // the empty string as "no precondition" and still produce a trigger — not
        // try to parse the empty string, fail, and silently never activate.
        let none_pre = target_speed_skill("200012", SkillRarity::Gold, "phase>=1");
        assert_eq!(
            build(&none_pre).len(),
            1,
            "baseline: no precondition activates"
        );

        let mut empty_pre = target_speed_skill("200012", SkillRarity::Gold, "phase>=1");
        empty_pre.alternatives[0].precondition = Some(String::new());
        let triggers = build(&empty_pre);
        assert_eq!(
            triggers.len(),
            1,
            "empty precondition must behave like no precondition, not suppress the trigger"
        );
        assert!(!triggers[0].regions.0.is_empty());
    }

    #[test]
    fn build_skill_data_keeps_full_regions_for_dynamic_condition() {
        // `is_lastspurt` does not narrow regions; it yields the whole course plus
        // a runtime gate (extra_condition).
        let skill = target_speed_skill("100002", SkillRarity::Gold, "is_lastspurt==1");
        let triggers = build(&skill);
        assert_eq!(triggers.len(), 1);
        assert!(!triggers[0].regions.0.is_empty());
        // Last-spurt portion of the course (>= half distance).
        assert!(triggers[0].regions.0[0].start >= 1200.0);
    }

    fn runner_with_skills(skills: Vec<Skill>) -> Runner {
        runner_with_skills_forced(skills, HashMap::new())
    }

    fn runner_with_skills_forced(
        skills: Vec<Skill>,
        forced_positions: HashMap<String, f64>,
    ) -> Runner {
        runner_with_skills_on(&test_course(), skills, forced_positions)
    }

    fn runner_with_skills_on(
        course: &CourseData,
        skills: Vec<Skill>,
        forced_positions: HashMap<String, f64>,
    ) -> Runner {
        let props = CreateRunner {
            outfit_id: "100302".to_owned(),
            name: "Test".to_owned(),
            mood: Mood::Normal,
            strategy: Strategy::PaceChaser,
            popularity: 0,
            fans: None,
            team: None,
            aptitudes: RunnerAptitudes {
                distance: Aptitude::A,
                strategy: Aptitude::A,
                surface: Aptitude::A,
            },
            stats: StatLine {
                speed: 1000,
                stamina: 1000,
                power: 1000,
                guts: 1000,
                wit: 800,
            },
            skills,
            forced_positions,
            injected_debuffs: vec![],
            forced_rushed_regions: vec![],
            forced_dueling_regions: vec![],
            forced_spot_struggle_regions: vec![],
            forced_downhill_regions: vec![],
            forced_rank: vec![],
            gate: None,
            forced_start_delay: None,
            forced_last_spurt_distance: None,
        };
        Runner::create(
            RunnerId(0),
            course,
            GroundCondition::Firm,
            props,
            Box::new(NoopStaminaPolicy),
            Box::new(Xoshiro256StarStar::from_u32_seed(1)),
        )
    }

    fn prepare(r: &mut Runner) {
        prepare_on(r, &test_course());
    }

    fn prepare_on(r: &mut Runner, course: &CourseData) {
        let catalog = build_catalog();
        let parser = ConditionParser::new(&catalog);
        let rp = test_race_params();
        let wc = test_whole_course(course);
        let ctx = PrepareContext {
            course,
            base_speed: 19.6,
            condition_resolution: ConditionResolution::Dynamic,
            pos_keep_end_multiplier: 3.0,
            race_params: &rp,
            whole_course: &wc,
            parser: &parser,
            skill_samples: 4,
            round_iteration: 0,
        };
        r.on_prepare(Box::new(Xoshiro256StarStar::from_u64_seed(7)), &ctx);
    }

    /// The Copano Rickey (109801) matchup from the saved contested-compare
    /// scenario: `100981` (Luck Runs My Way, usage-14) plus three greens
    /// — Pace Chaser Savvy ○ (201532, tag 612), Collaborative Graded Races ○
    /// (202252, tag 606), Wet Conditions ○ (200162, tag 601).
    fn copano_rickey_full_skills() -> Vec<Skill> {
        let green = |id: &str, tags: Vec<i32>, cond: &str, effect_type: i32| Skill {
            skill_id: SkillId::new(id),
            rarity: SkillRarity::White,
            tags,
            activate_lot: None,
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: -10000.0,
                base_duration_usage: None,
                cooldown_time: Some(0.0),
                condition: cond.to_owned(),
                precondition: Some(String::new()),
                effects: vec![RawSkillEffect {
                    modifier: 400000.0,
                    target: SkillTarget::SelfTarget,
                    effect_type,
                    value_usage: Some(1),
                    value_level_usage: Some(1),
                    pre_applied_multiplier: None,
                    target_details: None,
                }],
            }],
        };
        vec![
            // 100981 Luck Runs My Way: Direct Target Speed + usage-14 Target
            // Speed + usage-14 Acceleration.
            Skill {
                skill_id: SkillId::new("100981"),
                rarity: SkillRarity::Unique,
                tags: vec![401, 403],
                activate_lot: None,
                level: 1,
                alternatives: vec![SkillAlternative {
                    base_duration: 50000.0,
                    base_duration_usage: None,
                    cooldown_time: None,
                    condition: "phase_laterhalf_random==1".to_owned(),
                    precondition: Some(String::new()),
                    effects: vec![
                        RawSkillEffect {
                            modifier: 2500.0,
                            target: SkillTarget::SelfTarget,
                            effect_type: 27,
                            value_usage: Some(1),
                            value_level_usage: None,
                            pre_applied_multiplier: None,
                            target_details: None,
                        },
                        RawSkillEffect {
                            modifier: 500.0,
                            target: SkillTarget::SelfTarget,
                            effect_type: 27,
                            value_usage: Some(14),
                            value_level_usage: None,
                            pre_applied_multiplier: None,
                            target_details: None,
                        },
                        RawSkillEffect {
                            modifier: 500.0,
                            target: SkillTarget::SelfTarget,
                            effect_type: 31,
                            value_usage: Some(14),
                            value_level_usage: None,
                            pre_applied_multiplier: None,
                            target_details: None,
                        },
                    ],
                }],
            },
            // 201532 Pace Chaser Savvy ○: Wisdom Up (green) + vision (unmodeled).
            Skill {
                skill_id: SkillId::new("201532"),
                rarity: SkillRarity::White,
                tags: vec![102, 405, 612],
                activate_lot: None,
                level: 1,
                alternatives: vec![SkillAlternative {
                    base_duration: -10000.0,
                    base_duration_usage: None,
                    cooldown_time: Some(0.0),
                    condition: "running_style==2".to_owned(),
                    precondition: Some(String::new()),
                    effects: vec![
                        RawSkillEffect {
                            modifier: 400000.0,
                            target: SkillTarget::SelfTarget,
                            effect_type: 5,
                            value_usage: Some(1),
                            value_level_usage: Some(1),
                            pre_applied_multiplier: None,
                            target_details: None,
                        },
                        RawSkillEffect {
                            modifier: 50000.0,
                            target: SkillTarget::SelfTarget,
                            effect_type: 8,
                            value_usage: Some(1),
                            value_level_usage: Some(1),
                            pre_applied_multiplier: None,
                            target_details: None,
                        },
                    ],
                }],
            },
            green("202252", vec![401, 606], "is_dirtgrade==1", 1),
            green(
                "200162",
                vec![403, 601],
                "ground_condition==2@ground_condition==3@ground_condition==4",
                3,
            ),
        ]
    }

    /// The three extra greens from the second saved scenario, all
    /// gate-deterministic on this config: Fall Runner ○ (200192/603,
    /// `season==3`), Right-Handed ○ (200012/608, `rotation==1`), Sunny Days ○
    /// (200212/602, `weather==1`).
    fn copano_rickey_extra_greens() -> Vec<Skill> {
        let green = |id: &str, tags: Vec<i32>, cond: &str, effect_type: i32| Skill {
            skill_id: SkillId::new(id),
            rarity: SkillRarity::White,
            tags,
            activate_lot: None,
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: -10000.0,
                base_duration_usage: None,
                cooldown_time: Some(0.0),
                condition: cond.to_owned(),
                precondition: Some(String::new()),
                effects: vec![RawSkillEffect {
                    modifier: 400000.0,
                    target: SkillTarget::SelfTarget,
                    effect_type,
                    value_usage: Some(1),
                    value_level_usage: Some(1),
                    pre_applied_multiplier: None,
                    target_details: None,
                }],
            }],
        };
        vec![
            green("200192", vec![401, 603], "season==3", 1),
            green("200012", vec![401, 608], "rotation==1", 1),
            green("200212", vec![404, 602], "weather==1", 4),
        ]
    }

    /// Build a Copano Rickey Pace Chaser on a dirt-grade (track 10101) course
    /// with the given skills, prepared under Good ground so all three greens'
    /// conditions hold at the gate.
    fn copano_on_dirtgrade(skills: Vec<Skill>) -> Runner {
        use crate::course::model::CourseData;
        use crate::shared_kernel::language::{DistanceType, Orientation, Surface};

        let course = CourseData {
            course_id: 11103,
            race_track_id: 10101, // in DIRT_GRADE_TRACK_IDS -> is_dirtgrade==1
            distance: 2000.0,
            distance_type: DistanceType::Mid,
            surface: Surface::Dirt,
            turn: Orientation::Clockwise,
            course_set_status: vec![],
            corners: vec![],
            straights: vec![],
            slopes: vec![],
            lane_max: 10.0,
            course_width: 30.0,
            horse_lane: 1.5,
            lane_change_acceleration: 0.0,
            lane_change_acceleration_per_frame: 0.0,
            max_lane_distance: 0.0,
            move_lane_point: 0.0,
            is_abroad: false,
        };
        use crate::shared_kernel::language::{Season, Weather};
        let mut rp = test_race_params();
        rp.ground = GroundCondition::Good; // ground_condition==2
        rp.season = Season::Autumn; // season==3 (Fall Runner)
        rp.weather = Weather::Sunny; // weather==1 (Sunny Days)

        let props = CreateRunner {
            outfit_id: "109801".to_owned(),
            name: "Copano Rickey".to_owned(),
            mood: Mood::Normal,
            strategy: Strategy::PaceChaser,
            popularity: 0,
            fans: None,
            team: None,
            aptitudes: RunnerAptitudes {
                distance: Aptitude::S,
                strategy: Aptitude::A,
                surface: Aptitude::A,
            },
            stats: StatLine {
                speed: 1300,
                stamina: 1000,
                power: 1200,
                guts: 600,
                wit: 1100,
            },
            skills,
            forced_positions: HashMap::new(),
            injected_debuffs: vec![],
            forced_rushed_regions: vec![],
            forced_dueling_regions: vec![],
            forced_spot_struggle_regions: vec![],
            forced_downhill_regions: vec![],
            forced_rank: vec![],
            gate: None,
            forced_start_delay: None,
            forced_last_spurt_distance: None,
        };
        let mut r = Runner::create(
            RunnerId(0),
            &course,
            GroundCondition::Good,
            props,
            Box::new(NoopStaminaPolicy),
            Box::new(Xoshiro256StarStar::from_u32_seed(1)),
        );

        let catalog = build_catalog();
        let parser = ConditionParser::new(&catalog);
        let wc = test_whole_course(&course);
        let ctx = PrepareContext {
            course: &course,
            base_speed: 20.0,
            condition_resolution: ConditionResolution::Dynamic,
            pos_keep_end_multiplier: 3.0,
            race_params: &rp,
            whole_course: &wc,
            parser: &parser,
            skill_samples: 4,
            round_iteration: 0,
        };
        r.on_prepare(Box::new(Xoshiro256StarStar::from_u64_seed(7)), &ctx);
        r
    }

    /// Force `100981` to activate and return the runner post-proc.
    fn proc_luck_runs_my_way(r: &mut Runner) {
        r.wit_checks_enabled = false;
        let idx = r
            .pending_skills
            .iter()
            .position(|s| s.skill_id.as_str() == "100981")
            .expect("100981 must be pending after prepare");
        let trigger = r.pending_skills[idx].trigger;
        r.position = trigger.start + 0.5;
        r.process_skill_activations(&FieldView::at_gate(), 2000.0);
    }

    #[test]
    fn copano_rickey_usage_14_benefits_from_activated_greens() {
        // Uma 1: 100981 + three greens (201532/612, 202252/606, 200162/601).
        let mut uma1 = copano_on_dirtgrade(copano_rickey_full_skills());
        // All three greens fire at the gate and are recorded.
        assert_eq!(
            uma1.activated_ledger.activated_green_count(),
            3,
            "the three green skills must activate on a dirt-grade Good-ground course"
        );

        proc_luck_runs_my_way(&mut uma1);
        assert!(uma1.has_used_skill("100981"), "100981 must proc");

        // Uma 2: only 100981 -> no greens -> tier 0x baseline.
        let mut uma2 = copano_on_dirtgrade(vec![copano_rickey_full_skills()
            .into_iter()
            .next()
            .expect("100981 is the first skill")]);
        assert_eq!(uma2.activated_ledger.activated_green_count(), 0);
        proc_luck_runs_my_way(&mut uma2);
        assert!(uma2.has_used_skill("100981"));

        // Target speed carries no start-dash term, so absolute values are clean:
        // green count 3 -> tier 1x adds the usage-14 0.05 on top of the shared
        // Direct 0.25; the no-green runner stays at 0.25.
        assert!(
            (uma1.modifiers.target_speed.total() - 0.30).abs() < 1e-9,
            "uma1 target speed was {}",
            uma1.modifiers.target_speed.total()
        );
        assert!(
            (uma2.modifiers.target_speed.total() - 0.25).abs() < 1e-9,
            "uma2 target speed was {}",
            uma2.modifiers.target_speed.total()
        );

        // Acceleration shares the +24.0 start-dash baseline on both runners, so
        // the usage-14 contribution is the delta: uma1 gets +0.05, uma2 +0.0.
        let accel_delta = uma1.modifiers.accel.total() - uma2.modifiers.accel.total();
        assert!(
            (accel_delta - 0.05).abs() < 1e-9,
            "usage-14 accel delta was {accel_delta} (uma1 {}, uma2 {})",
            uma1.modifiers.accel.total(),
            uma2.modifiers.accel.total()
        );
    }

    #[test]
    fn copano_rickey_usage_14_reaches_tier_3_with_six_greens() {
        // Second saved scenario: 100981 + six greens (201532/612, 202252/606,
        // 200162/601, 200192/603, 200012/608, 200212/602). All six are
        // gate-deterministic on course 11103 (dirt grade, Good, Autumn, Sunny,
        // clockwise, Pace Chaser).
        let mut skills = copano_rickey_full_skills();
        skills.extend(copano_rickey_extra_greens());
        let mut uma1 = copano_on_dirtgrade(skills);
        assert_eq!(
            uma1.activated_ledger.activated_green_count(),
            6,
            "all six greens must activate"
        );
        proc_luck_runs_my_way(&mut uma1);
        assert!(uma1.has_used_skill("100981"));

        // No-green baseline.
        let mut uma2 = copano_on_dirtgrade(vec![copano_rickey_full_skills()
            .into_iter()
            .next()
            .expect("100981 is the first skill")]);
        proc_luck_runs_my_way(&mut uma2);

        // 6 greens -> tier 3x: usage-14 Target Speed 0.05*3 = 0.15 on top of the
        // Direct 0.25 -> 0.40; usage-14 accel delta 0.15.
        assert!(
            (uma1.modifiers.target_speed.total() - 0.40).abs() < 1e-9,
            "uma1 target speed was {}",
            uma1.modifiers.target_speed.total()
        );
        let accel_delta = uma1.modifiers.accel.total() - uma2.modifiers.accel.total();
        assert!(
            (accel_delta - 0.15).abs() < 1e-9,
            "usage-14 accel delta was {accel_delta}"
        );
    }

    #[test]
    fn pending_skills_built_on_prepare() {
        let mut r = runner_with_skills(vec![target_speed_skill(
            "100001",
            SkillRarity::Gold,
            "phase>=2",
        )]);
        prepare(&mut r);
        assert_eq!(r.pending_skills.len(), 1);
        assert_eq!(r.pending_skills[0].skill_id.as_str(), "100001");
    }

    fn debuff_skill(id: &str) -> Skill {
        // Negative current-speed targeting all (other) runners: an injectable
        // external debuff.
        Skill {
            skill_id: SkillId::new(id),
            rarity: SkillRarity::White,
            tags: vec![],
            activate_lot: None,
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: 30000.0,
                base_duration_usage: None,
                cooldown_time: None,
                condition: "phase>=0".to_owned(),
                precondition: None,
                effects: vec![RawSkillEffect {
                    modifier: -5000.0,
                    target: SkillTarget::All,
                    effect_type: 31, // CurrentSpeed
                    value_usage: None,
                    value_level_usage: None,
                    pre_applied_multiplier: None,
                    target_details: None,
                }],
            }],
        }
    }

    #[test]
    fn order_history_starts_after_the_continue_grace_period() {
        let mut r = runner_with_skills(vec![]);
        prepare(&mut r);

        // Inside the grace period nothing is recorded, whatever the order.
        r.accumulate_time = Timer::new(4.0);
        r.observe_order_history(Some(9));
        assert_eq!(r.order_min_since_grace, None);
        assert_eq!(r.order_max_since_grace, None);

        // Past it, every tick folds into the band.
        r.accumulate_time = Timer::new(6.0);
        r.observe_order_history(Some(9));
        r.observe_order_history(Some(3));
        r.observe_order_history(Some(5));
        assert_eq!(r.order_min_since_grace, Some(3));
        assert_eq!(r.order_max_since_grace, Some(9));
    }

    #[test]
    fn order_history_resets_between_rounds() {
        let mut r = runner_with_skills(vec![]);
        prepare(&mut r);
        r.accumulate_time = Timer::new(6.0);
        r.observe_order_history(Some(7));
        assert_eq!(r.order_min_since_grace, Some(7));
        assert_eq!(r.order_max_since_grace, Some(7));

        prepare(&mut r); // next round of the same aggregate

        assert_eq!(r.order_min_since_grace, None);
        assert_eq!(r.order_max_since_grace, None);
        assert_eq!(r.overtakes_by_phase, [0; 4]);
        assert_eq!(r.overtakes_final_corner, 0);
    }

    #[test]
    fn overtakes_accumulate_per_phase() {
        let mut r = runner_with_skills(vec![]);
        prepare(&mut r);
        // A 1600 m course: early 0..266, middle 266..1066, late 1066..1333,
        // last spurt 1333+, final corner at 875.
        let (distance, final_corner) = (1600.0, Some(875.0));

        for (position, phase) in [
            (100.0, Phase::EarlyRace),
            (500.0, Phase::MidRace),
            (1200.0, Phase::LateRace),
            (1500.0, Phase::LastSpurt),
        ] {
            r.position = position;
            r.observe_overtakes(Some(3), Some(4), distance, final_corner, false);
            assert_eq!(r.overtakes_in_phase(phase), 1, "pass at {position} m");
        }

        // One pass each, and the final corner (875 m) was behind the late and
        // last-spurt passes only.
        assert_eq!(r.overtakes_by_phase, [1, 1, 1, 1]);
        assert_eq!(r.overtakes_final_corner, 2);

        // Losing a place counts for nothing.
        r.observe_overtakes(Some(6), Some(2), distance, final_corner, false);
        assert_eq!(r.overtakes_by_phase, [1, 1, 1, 1]);
    }

    #[test]
    fn overtakes_from_a_phase_span_the_later_ones() {
        let mut r = runner_with_skills(vec![]);
        prepare(&mut r);
        let (distance, final_corner) = (1600.0, Some(875.0));

        // Two in the middle, one in the late race, one in the last spurt.
        for position in [500.0, 600.0, 1200.0, 1500.0] {
            r.position = position;
            r.observe_overtakes(Some(3), Some(4), distance, final_corner, false);
        }

        assert_eq!(r.overtakes_in_phase(Phase::MidRace), 2);
        assert_eq!(r.overtakes_from_phase(Phase::MidRace), 4);
        // `change_order_up_end_after` wants the late race through the finish.
        assert_eq!(r.overtakes_from_phase(Phase::LateRace), 2);
        assert_eq!(r.overtakes_from_phase(Phase::LastSpurt), 1);
    }

    #[test]
    fn injected_debuff_queues_fixed_position_targeted_skill() {
        let mut r = runner_with_skills(vec![]);
        r.injected_debuffs = vec![crate::runner::InjectedDebuff {
            skill: debuff_skill("700001"),
            position: 800.0,
        }];
        prepare(&mut r);
        assert_eq!(r.pending_targeted_skills.len(), 1);
        let pending = &r.pending_targeted_skills[0];
        assert_eq!(pending.skill_id.as_str(), "700001");
        assert!(matches!(pending.origin, TargetedSkillOrigin::Injection));
        // Fixed-position policy clips the trigger window around position 800.
        assert!(pending.trigger.start <= 800.0 && pending.trigger.end >= 800.0);
        assert_eq!(pending.effects.len(), 1);
        assert!(pending.effects[0].modifier < 0.0);
    }

    #[test]
    fn injected_non_debuff_effect_is_ignored() {
        // A self-targeted positive effect is not an external debuff.
        let mut skill = debuff_skill("700002");
        skill.alternatives[0].effects[0].target = SkillTarget::SelfTarget;
        skill.alternatives[0].effects[0].modifier = 5000.0;
        let mut r = runner_with_skills(vec![]);
        r.injected_debuffs = vec![crate::runner::InjectedDebuff {
            skill,
            position: 800.0,
        }];
        prepare(&mut r);
        assert!(r.pending_targeted_skills.is_empty());
    }

    #[test]
    fn target_speed_skill_activates_and_applies_modifier() {
        let mut r = runner_with_skills(vec![target_speed_skill(
            "100001",
            SkillRarity::Gold,
            "phase>=2",
        )]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        let trigger = r.pending_skills[0].trigger;
        r.position = trigger.start + 0.5;

        let field = FieldView::at_gate();
        r.process_skill_activations(&field, 2400.0);

        assert_eq!(r.target_speed_skills_active.len(), 1);
        assert!(r.modifiers.target_speed.total() > 0.0);
        assert_eq!(r.skills_activated_count, 1);
        assert!(r.has_used_skill("100001"));
        assert!(r.pending_skills.is_empty());
    }

    #[test]
    fn a_negative_duration_lasts_until_the_finish() {
        // Believe's unique (100951) on a sprint: a small current-speed bonus from
        // the late race to the goal. The Hero skills do the same with
        // acceleration, from the gate.
        let mut late_speed = target_speed_skill("100951", SkillRarity::Unique, "phase>=2");
        late_speed.alternatives[0].base_duration = -1.0;
        late_speed.alternatives[0].effects[0].effect_type = 22;
        late_speed.alternatives[0].effects[0].modifier = 1500.0;
        let mut gate_accel = target_speed_skill("1300011", SkillRarity::Gold, "motivation>=1");
        gate_accel.alternatives[0].base_duration = -1.0;
        gate_accel.alternatives[0].effects[0].effect_type = 31;
        gate_accel.alternatives[0].effects[0].modifier = 1000.0;

        let mut r = runner_with_skills(vec![late_speed, gate_accel]);
        // Twice: the bonuses must not carry over into the next round.
        for _ in 0..2 {
            prepare(&mut r);
            r.wit_checks_enabled = false;
            for position in [10.0, 2000.0, 2399.0] {
                r.position = position;
                r.process_skill_activations(&FieldView::at_gate(), 2400.0);
                for active in r
                    .current_speed_skills_active
                    .iter_mut()
                    .chain(&mut r.acceleration_skills_active)
                {
                    active.duration_timer.advance(60.0);
                }
            }
            r.process_skill_activations(&FieldView::at_gate(), 2400.0);
            assert!((r.modifiers.current_speed.total() - 0.15).abs() < 1e-9);
            let start_dash = 24.0;
            assert!(
                (r.modifiers.accel.total() - start_dash - 0.1).abs() < 1e-9,
                "accel {}",
                r.modifiers.accel.total()
            );
        }
    }

    #[test]
    fn dramatic_final_sprint_needs_two_late_overtakes_to_activate() {
        // OMG! The Final Sprint (100191) is `change_order_up_end_after>=2`. The
        // count is accumulated, so two late passes unlock it.
        let skill = target_speed_skill(
            "100191",
            SkillRarity::Unique,
            "change_order_up_end_after>=2",
        );
        let late_window = |r: &Runner| r.pending_skills[0].trigger;

        let mut one = runner_with_skills(vec![skill.clone()]);
        prepare(&mut one);
        one.overtakes_by_phase[Phase::LateRace.index()] = 1;
        one.position = late_window(&one).start + 0.5;
        one.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(one.skills_activated_count, 0, "one pass must not fire it");

        let mut two = runner_with_skills(vec![skill]);
        prepare(&mut two);
        // One late pass and one last-spurt pass: `end_after` spans both phases.
        two.overtakes_by_phase[Phase::LateRace.index()] = 1;
        two.overtakes_by_phase[Phase::LastSpurt.index()] = 1;
        two.position = late_window(&two).start + 0.5;
        two.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(two.skills_activated_count, 1);
        assert!(two.has_used_skill("100191"));
    }

    #[test]
    fn forced_position_bypasses_dynamic_condition_and_wit_check() {
        // `order==1` resolves to a dynamic gate; with no field resolved
        // (`FieldView::at_gate`, order None) it can never pass. A forced
        // position must activate the skill anyway — and deterministically,
        // with wit checks left enabled.
        let skill = target_speed_skill("100001", SkillRarity::Gold, "phase>=0&order==1");

        // Control: without forcing, the dynamic gate holds the skill back.
        let mut control = runner_with_skills(vec![skill.clone()]);
        prepare(&mut control);
        control.position = 1000.5;
        control.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(control.skills_activated_count, 0, "control must not fire");

        let mut r =
            runner_with_skills_forced(vec![skill], HashMap::from([("100001".to_owned(), 1000.0)]));
        prepare(&mut r);
        assert_eq!(r.pending_skills.len(), 1);
        assert!(r.pending_skills[0].forced);
        assert_eq!(r.pending_skills[0].trigger, Region::new(1000.0, 1010.0));

        r.position = 1000.5;
        r.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(r.skills_activated_count, 1);
        assert!(r.has_used_skill("100001"));
    }

    #[test]
    fn forced_position_overrides_statically_unsatisfiable_condition() {
        // `distance_type==1` (sprint) never matches the Long test course: the
        // trigger survives only as a sentinel `Region::INVALID` window the
        // runner can never reach. Forcing a position must replace it.
        let skill = target_speed_skill("100002", SkillRarity::Gold, "distance_type==1");

        let mut control = runner_with_skills(vec![skill.clone()]);
        prepare(&mut control);
        // The sentinel window sits beyond the course end: unreachable.
        assert!(control.pending_skills[0].trigger.start > 2400.0);

        let mut r =
            runner_with_skills_forced(vec![skill], HashMap::from([("100002".to_owned(), 1200.0)]));
        prepare(&mut r);
        assert_eq!(r.pending_skills.len(), 1);
        assert!(r.pending_skills[0].forced);
        assert_eq!(r.pending_skills[0].trigger, Region::new(1200.0, 1210.0));

        r.position = 1200.5;
        r.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(r.skills_activated_count, 1);
        assert!(r.has_used_skill("100002"));
        assert!((r.modifiers.target_speed.total() - 0.45).abs() < 1e-9);
    }

    #[test]
    fn forced_position_synthesizes_trigger_when_none_is_built() {
        // A condition the parser cannot handle aborts trigger building
        // entirely (`build_skill_data` returns no triggers), so there is
        // nothing for the forced position to override. The runner must
        // synthesize a forced pending entry from the alternative's effects.
        let skill = target_speed_skill("100003", SkillRarity::Gold, "unknown_token_xyz==1");

        let mut control = runner_with_skills(vec![skill.clone()]);
        prepare(&mut control);
        assert!(control.pending_skills.is_empty(), "control has no trigger");

        let mut r =
            runner_with_skills_forced(vec![skill], HashMap::from([("100003".to_owned(), 800.0)]));
        prepare(&mut r);
        assert_eq!(r.pending_skills.len(), 1);
        assert!(r.pending_skills[0].forced);
        assert_eq!(r.pending_skills[0].trigger, Region::new(800.0, 810.0));

        r.position = 800.5;
        r.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(r.skills_activated_count, 1);
        assert!(r.has_used_skill("100003"));
    }

    #[test]
    fn activation_records_green_tags_in_ledger() {
        let mut green = target_speed_skill("200011", SkillRarity::Gold, "phase>=2");
        green.tags = vec![401, 608];
        let mut r = runner_with_skills(vec![green]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        // Tags flow through the trigger onto the pending skill.
        assert_eq!(r.pending_skills[0].tags, vec![401, 608]);
        let trigger = r.pending_skills[0].trigger;
        r.position = trigger.start + 0.5;
        r.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(r.skills_activated_count, 1);
        // The green-tagged activation is recorded for caster-context scaling.
        assert_eq!(r.activated_ledger.activated_green_count(), 1);
    }

    #[test]
    fn activation_ignores_non_green_tags_in_ledger() {
        // 99 Problems-shaped tags (404/405) are not counted greens.
        let mut non_green = target_speed_skill("202181", SkillRarity::Gold, "phase>=2");
        non_green.tags = vec![404, 405];
        let mut r = runner_with_skills(vec![non_green]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        let trigger = r.pending_skills[0].trigger;
        r.position = trigger.start + 0.5;
        r.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(r.skills_activated_count, 1);
        assert_eq!(r.activated_ledger.activated_green_count(), 0);
    }

    /// Wild Wind / Speed Eater bundle a self-target buff with an opponent-facing
    /// Current Speed debuff in the same skill. The caster must receive the
    /// self-buff but never the debuff (regression: it used to self-apply the
    /// Current Speed reduction, slowing its own runner).
    fn wild_wind_like_skill(id: &str) -> Skill {
        Skill {
            skill_id: SkillId::new(id),
            rarity: SkillRarity::Gold,
            tags: vec![],
            activate_lot: None,
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: 18000.0,
                base_duration_usage: None,
                cooldown_time: None,
                condition: "phase>=2".to_owned(),
                precondition: None,
                effects: vec![
                    RawSkillEffect {
                        modifier: 3500.0,
                        target: SkillTarget::SelfTarget,
                        effect_type: 27, // TargetSpeed (self buff)
                        value_usage: None,
                        value_level_usage: None,
                        pre_applied_multiplier: None,
                        target_details: None,
                    },
                    RawSkillEffect {
                        modifier: -1500.0,
                        target: SkillTarget::All,
                        effect_type: 21, // CurrentSpeed (opponent debuff)
                        value_usage: None,
                        value_level_usage: None,
                        pre_applied_multiplier: None,
                        target_details: None,
                    },
                ],
            }],
        }
    }

    #[test]
    fn owned_debuff_effect_is_not_self_applied() {
        let mut r = runner_with_skills(vec![wild_wind_like_skill("202131")]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        let trigger = r.pending_skills[0].trigger;
        r.position = trigger.start + 0.5;

        let field = FieldView::at_gate();
        r.process_skill_activations(&field, 2400.0);

        // Self-target buff applied.
        assert_eq!(r.target_speed_skills_active.len(), 1);
        assert!(r.modifiers.target_speed.total() > 0.0);
        // Opponent-facing Current Speed debuff must NOT land on the caster.
        assert!(r.current_speed_skills_active.is_empty());
        assert!((r.modifiers.current_speed.total()).abs() < 1e-9);
        // The skill still counts as activated.
        assert_eq!(r.skills_activated_count, 1);
        assert!(r.has_used_skill("202131"));
    }

    #[test]
    fn recovery_increments_heal_count() {
        let skill = Skill {
            skill_id: SkillId::new("300001"),
            rarity: SkillRarity::White,
            tags: vec![],
            activate_lot: None,
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: 0.0,
                base_duration_usage: None,
                cooldown_time: None,
                condition: "phase>=2".to_owned(),
                precondition: None,
                effects: vec![RawSkillEffect {
                    modifier: 5000.0,
                    target: SkillTarget::SelfTarget,
                    effect_type: 9,
                    value_usage: None,
                    value_level_usage: None,
                    pre_applied_multiplier: None,
                    target_details: None,
                }],
            }],
        };
        let mut r = runner_with_skills(vec![skill]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        let trigger = r.pending_skills[0].trigger;
        r.position = trigger.start + 0.5;
        let field = FieldView::at_gate();
        r.process_skill_activations(&field, 2400.0);
        assert_eq!(r.heals_activated_count, 1);
    }

    #[test]
    fn derive_target_strategy_reads_both_hesitant_and_frenzied_tokens() {
        // Hesitant (EnemyStrategy) family.
        assert_eq!(
            derive_target_strategy("running_style_count_nige_otherself>=1"),
            Some(Strategy::FrontRunner)
        );
        // Frenzied (KakariStrategy) family — the four running styles.
        assert_eq!(
            derive_target_strategy(
                "running_style_temptation_opponent_count_nige>=1&is_temptation==0"
            ),
            Some(Strategy::FrontRunner)
        );
        assert_eq!(
            derive_target_strategy(
                "running_style_temptation_opponent_count_senko>=1&is_temptation==0"
            ),
            Some(Strategy::PaceChaser)
        );
        assert_eq!(
            derive_target_strategy(
                "running_style_temptation_opponent_count_sashi>=1&is_temptation==0"
            ),
            Some(Strategy::LateSurger)
        );
        assert_eq!(
            derive_target_strategy(
                "running_style_temptation_opponent_count_oikomi>=1&is_temptation==0"
            ),
            Some(Strategy::EndCloser)
        );
        assert_eq!(derive_target_strategy("phase>=2"), None);
    }

    #[test]
    fn change_strategy_skips_wit_check() {
        let mut r = runner_with_skills(vec![runaway_skill("phase>=2")]);
        r.strategy = Strategy::FrontRunner;
        prepare(&mut r);

        assert_eq!(r.pending_skills.len(), 1);
        assert!(r.should_skip_wit_check(&r.pending_skills[0]));
    }

    #[test]
    fn activate_lot_overrides_the_effect_type_heuristic() {
        // activate_lot == 1 forces a green stat-up to roll even though the legacy
        // heuristic (effect types 1..=6) would skip it.
        let mut rolls = target_speed_skill("200491", SkillRarity::White, "phase>=1");
        rolls.alternatives[0].effects[0].effect_type = 5; // Wisdom Up (green)
        rolls.activate_lot = Some(1);

        // activate_lot == 0 makes a target-speed skill guaranteed, where the
        // legacy heuristic would have rolled for it.
        let mut guaranteed = target_speed_skill("200492", SkillRarity::White, "phase>=1");
        guaranteed.activate_lot = Some(0);

        let mut r = runner_with_skills(vec![rolls, guaranteed]);
        prepare(&mut r);

        let pending = |id: &str| {
            r.pending_skills
                .iter()
                .find(|skill| skill.skill_id.0 == id)
                .expect("pending skill")
        };
        assert!(!r.should_skip_wit_check(pending("200491")));
        assert!(r.should_skip_wit_check(pending("200492")));
    }

    #[test]
    fn runaway_activates_at_gate_and_promotes_only_position_keep_strategy() {
        let mut r = runner_with_skills(vec![runaway_skill("running_style==1")]);
        r.strategy = Strategy::FrontRunner;
        r.position_keep_strategy = Strategy::FrontRunner;

        prepare(&mut r);

        assert_eq!(
            r.strategy,
            Strategy::FrontRunner,
            "the race-entry strategy remains unchanged"
        );
        assert_eq!(r.position_keep_strategy, Strategy::Runaway);
        assert_eq!(r.skills_activated_count, 1);
        assert!(r.has_used_skill("202051"));
    }

    #[test]
    fn savvy_skill_builds_both_its_wisdom_and_vision_effects() {
        // A Savvy skill carries Wisdom Up plus a vision effect. Both are modeled
        // now; before vision (type 8) was modeled the skill still had to trigger
        // rather than being discarded wholesale, which this guards.
        let triggers = build(&savvy_skill("201531"));
        assert_eq!(triggers.len(), 1, "the Savvy skill must still trigger");
        let effects: Vec<SkillType> = triggers[0].effects.iter().map(|e| e.effect_type).collect();
        assert_eq!(
            effects,
            vec![SkillType::WisdomUp, SkillType::VisibleDistance]
        );
        // Pace Chaser Savvy ◎ widens the view by 10 m on top of the 20 m base.
        assert_eq!(triggers[0].effects[1].modifier, 10.0);
    }

    #[test]
    fn savvy_skill_activates_at_gate_and_applies_wit_bonus() {
        // End-to-end: Pace Chaser Savvy is a green (running-style) skill, so it
        // activates at the gate during `on_prepare` and adds its wit bonus —
        // rather than silently never firing because of the bundled vision effect.
        let baseline = runner_with_skills(vec![]);
        let wit_before = baseline.adjusted_stats.wit;

        let mut r = runner_with_skills(vec![savvy_skill("201531")]);
        prepare(&mut r);

        // Green skill consumed off the pending queue at the gate.
        assert!(r.pending_skills.is_empty());
        assert_eq!(
            r.skills_activated_count, 1,
            "Savvy must fire, not be dropped"
        );
        assert!(r.has_used_skill("201531"));
        assert_eq!(
            r.adjusted_stats.wit,
            wit_before + 60.0,
            "the modeled Wisdom Up (+60) must apply"
        );
    }

    #[test]
    fn all_stats_up_raises_every_stat_at_the_gate() {
        // Perfect Boost (102602211): start delay ×0.4 plus type 32 at 100000
        // raw, which is +10 to all five stats.
        let mut skill = target_speed_skill("102602211", SkillRarity::Evolution, "always==1");
        skill.alternatives[0].effects[0].effect_type = 32;
        skill.alternatives[0].effects[0].modifier = 100000.0;

        let mut baseline = runner_with_skills(vec![]);
        prepare(&mut baseline);
        let mut r = runner_with_skills(vec![skill]);
        prepare(&mut r);

        assert!(r.has_used_skill("102602211"));
        let (before, after) = (baseline.adjusted_stats, r.adjusted_stats);
        assert_eq!(after.speed, before.speed + 10.0);
        assert_eq!(after.stamina, before.stamina + 10.0);
        assert_eq!(after.power, before.power + 10.0);
        assert_eq!(after.guts, before.guts + 10.0);
        assert_eq!(after.wit, before.wit + 10.0);
        assert_eq!(r.base_stats.stamina, baseline.base_stats.stamina + 10.0);
        assert_eq!(r.power_skill_modifier, 10.0);
    }

    #[test]
    fn savvy_vision_lasts_the_whole_race() {
        let mut r = runner_with_skills(vec![savvy_skill("201531")]);
        // Twice: a new round starts from the base view, it does not stack.
        for _ in 0..2 {
            prepare(&mut r);
            r.position = 2000.0;
            r.process_skill_activations(&FieldView::at_gate(), 2400.0);
            assert_eq!(r.visible_distance(), VISIBLE_DISTANCE_METERS + 10.0);
        }
    }

    #[test]
    fn a_timed_vision_skill_widens_the_view_until_it_expires() {
        let mut skill = savvy_skill("201531");
        skill.alternatives[0].base_duration = 30_000.0;
        let mut r = runner_with_skills(vec![skill]);
        assert_eq!(
            r.visible_distance(),
            VISIBLE_DISTANCE_METERS,
            "the base view applies before anything fires"
        );

        prepare(&mut r);
        assert_eq!(
            r.visible_distance(),
            VISIBLE_DISTANCE_METERS + 10.0,
            "the effect widens the view by 10 m for its duration"
        );

        // Expire the effect: the view returns to the base, not to zero.
        for active in &mut r.visible_distance_skills_active {
            active.duration_timer.t = 0.0;
        }
        r.cleanup_expired_self_skills();
        assert!(r.visible_distance_skills_active.is_empty());
        assert_eq!(r.visible_distance(), VISIBLE_DISTANCE_METERS);
    }

    #[test]
    fn a_received_vision_debuff_narrows_the_view() {
        // Illusionist: −10 m on the runners ahead, applied through the same
        // targeted path as any other opponent debuff.
        let mut r = runner_with_skills(vec![]);
        prepare(&mut r);

        r.receive_targeted_effect(
            SkillId::new("201231"),
            vec![ResolvedSkillEffect {
                target: SkillTarget::AheadOfSelf,
                effect_type: SkillType::VisibleDistance,
                base_duration: 3.0,
                modifier: -10.0,
            }],
            RunnerId(1),
            1600.0,
        );
        assert_eq!(r.visible_distance(), VISIBLE_DISTANCE_METERS - 10.0);

        for active in &mut r.targeted_visible_distance_active {
            active.skill.duration_timer.t = 0.0;
        }
        r.cleanup_expired_targeted_skills();
        assert_eq!(r.visible_distance(), VISIBLE_DISTANCE_METERS);
    }

    #[test]
    fn an_unrouted_selector_is_a_no_op_not_a_self_buff() {
        // `UmaId`'s selector value is not in the data the engine receives, so the
        // effect cannot land on the runner it names. It must not land on the
        // caster instead: the skill fires, its self effect applies, and the
        // unrouted sibling does nothing at all.
        let skill = Skill {
            skill_id: SkillId::new("300071"),
            rarity: SkillRarity::Unique,
            tags: vec![],
            activate_lot: Some(0),
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: -10000.0,
                base_duration_usage: None,
                cooldown_time: None,
                condition: "phase>=0".to_owned(),
                precondition: None,
                effects: vec![
                    RawSkillEffect {
                        modifier: 3500.0,
                        target: SkillTarget::SelfTarget,
                        effect_type: 27,
                        value_usage: Some(1),
                        value_level_usage: None,
                        pre_applied_multiplier: None,
                        target_details: None,
                    },
                    RawSkillEffect {
                        modifier: 100000.0,
                        target: SkillTarget::UmaId,
                        effect_type: 27,
                        value_usage: Some(1),
                        value_level_usage: None,
                        pre_applied_multiplier: None,
                        // No uma named: the effect lands nowhere rather than on
                        // the caster.
                        target_details: None,
                    },
                ],
            }],
        };

        let mut r = runner_with_skills(vec![skill]);
        prepare(&mut r);

        assert!(r.has_used_skill("300071"), "the skill still activates");
        assert!(
            (r.modifiers.target_speed.total() - 0.35).abs() < 1e-9,
            "only the self effect lands, got {}",
            r.modifiers.target_speed.total()
        );
        assert!(r.emitted_debuffs.is_empty(), "nothing was routed anywhere");
    }

    #[test]
    fn an_effect_carries_its_selector_value_to_the_outbox() {
        // The chain the resolver depends on: the raw effect's `target_details`
        // survives `build_skill_effects` into the spec, and the emitted effect
        // keeps it so the aggregate can name the uma or the placing.
        let skill = Skill {
            skill_id: SkillId::new("100851"),
            rarity: SkillRarity::Unique,
            tags: vec![],
            activate_lot: Some(0),
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: 30000.0,
                base_duration_usage: None,
                cooldown_time: None,
                condition: "phase>=0".to_owned(),
                precondition: None,
                effects: vec![RawSkillEffect {
                    modifier: -500.0,
                    target: SkillTarget::AheadOfPosition,
                    effect_type: 21,
                    value_usage: Some(1),
                    value_level_usage: None,
                    pre_applied_multiplier: None,
                    // Ever Supreme: own the first four placings.
                    target_details: Some(5),
                }],
            }],
        };

        let mut r = runner_with_skills(vec![skill]);
        prepare(&mut r);

        assert_eq!(r.emitted_debuffs.len(), 1);
        assert_eq!(r.emitted_debuffs[0].target, SkillTarget::AheadOfPosition);
        assert_eq!(r.emitted_debuffs[0].target_details, Some(5));
    }

    #[test]
    fn receive_targeted_effect_applies_current_speed() {
        let mut r = runner_with_skills(vec![]);
        prepare(&mut r);
        let effects = vec![ResolvedSkillEffect {
            target: SkillTarget::All,
            effect_type: SkillType::CurrentSpeed,
            base_duration: 3.0,
            modifier: -0.5,
        }];
        r.receive_targeted_effect(SkillId::new("999"), effects, RunnerId(5), 2400.0);
        assert_eq!(r.targeted_current_speed_active.len(), 1);
        assert!(r.modifiers.current_speed.total() < 0.0);
        assert_eq!(r.used_targeted_skills.len(), 1);
        // The receiver applies the caster-resolved value verbatim: no re-roll,
        // no re-resolution (enforced by the ResolvedSkillEffect type).
        assert_eq!(r.targeted_current_speed_active[0].skill.modifier, -0.5);
    }

    #[test]
    fn active_skill_expires_and_reverses_modifier() {
        let mut r = runner_with_skills(vec![target_speed_skill(
            "100001",
            SkillRarity::Gold,
            "phase>=2",
        )]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        let trigger = r.pending_skills[0].trigger;
        r.position = trigger.start + 0.5;
        let field = FieldView::at_gate();
        r.process_skill_activations(&field, 2400.0);
        let applied = r.modifiers.target_speed.total();
        assert!(applied > 0.0);
        r.target_speed_skills_active[0].duration_timer.t = 0.0;
        r.process_skill_activations(&field, 2400.0);
        assert!(r.target_speed_skills_active.is_empty());
        assert!(r.modifiers.target_speed.total().abs() < 1e-9);
    }

    /// A manually-armed pending trigger for a cooldown skill, shaped like
    /// See Ya Later! / Professor of Curvature (30s base cooldown).
    fn cooldown_window(start: f64) -> PendingSkill {
        PendingSkill {
            skill_id: SkillId::new("201662"),
            rarity: SkillRarity::Gold,
            tags: vec![],
            activate_lot: None,
            trigger: Region::new(start, start + 10.0),
            effects: vec![SkillEffectSpec {
                target: SkillTarget::SelfTarget,
                effect_type: SkillType::TargetSpeed,
                base_duration: 3.0,
                modifier: 0.35,
                value_scaling: crate::skills::value_scaling::ValueScalingPolicy::Direct,
                value_usage: None,
                pre_applied_multiplier: None,
                value_level_usage: None,
                target_details: None,
            }],
            extra_condition: None,
            precondition: None,
            target_strategy: None,
            forced: false,
            cooldown: Some(30.0),
            duration_scaling: DurationScalingPolicy::Direct,
        }
    }

    #[test]
    fn cooldown_skill_rearms_at_later_trigger_windows() {
        let mut r = runner_with_skills(vec![target_speed_skill(
            "100001",
            SkillRarity::Gold,
            "phase>=2",
        )]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        let field = FieldView::at_gate();
        // Two manually-armed windows of one skill on a 1600m course: the
        // cooldown scales to 30 × 1600/1000 = 48s.
        r.pending_skills = vec![cooldown_window(100.0), cooldown_window(900.0)];

        // First window: procs and arms the cooldown gate.
        r.position = 105.0;
        r.accumulate_time.t = 5.0;
        r.process_skill_activations(&field, 1600.0);
        assert_eq!(r.skills_activated_count, 1);
        assert_eq!(r.pending_skills.len(), 2, "the active window stays armed");
        assert_eq!(r.used_skills.len(), 1);

        // The later window falls inside the cooldown and stays armed until it
        // expires, but it does not proc.
        r.position = 905.0;
        r.accumulate_time.t = 40.0;
        r.process_skill_activations(&field, 1600.0);
        assert_eq!(r.skills_activated_count, 1, "cooldown blocks the re-proc");
        assert_eq!(r.pending_skills.len(), 1);
        r.position = 911.0;
        r.process_skill_activations(&field, 1600.0);
        assert!(r.pending_skills.is_empty());

        // A window after the cooldown elapsed procs again and appends to the
        // activation log.
        r.pending_skills = vec![cooldown_window(1200.0)];
        r.position = 1205.0;
        r.accumulate_time.t = 55.0; // ≥ 5.0 + 48.0
        r.process_skill_activations(&field, 1600.0);
        assert_eq!(r.skills_activated_count, 2);
        assert_eq!(r.used_skills.len(), 2, "second proc appends its own entry");
    }

    /// Budding Blossom's shape: a mid-race block opens a late skill.
    fn blocked_then_late_skill() -> Skill {
        let mut skill = target_speed_skill("100511", SkillRarity::Unique, "phase>=2");
        skill.alternatives[0].precondition =
            Some("phase==1&blocked_side_continuetime>=2".to_owned());
        skill.alternatives[0].cooldown_time = Some(5_000_000.0);
        skill
    }

    /// Hold `runner` side-blocked for three seconds at `position`.
    fn hold_side_block(runner: &mut Runner, position: f64) {
        runner.position = position;
        for _ in 0..4 {
            runner
                .condition_timers
                .observe(TimedState::BlockedSide, true, 1.0);
        }
        runner.process_skill_activations(&FieldView::at_gate(), 2400.0);
        runner
            .condition_timers
            .observe(TimedState::BlockedSide, false, 1.0);
    }

    #[test]
    fn a_precondition_has_to_hold_once_before_the_condition_counts() {
        let late = 2000.0;

        let mut never_blocked = runner_with_skills(vec![blocked_then_late_skill()]);
        prepare(&mut never_blocked);
        never_blocked.position = late;
        never_blocked.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert!(never_blocked.used_skills.is_empty());

        // Blocked in the middle phase, free again by the time the skill fires.
        let mut blocked = runner_with_skills(vec![blocked_then_late_skill()]);
        prepare(&mut blocked);
        hold_side_block(&mut blocked, 800.0);
        assert!(blocked.used_skills.is_empty(), "its own window is ahead");
        blocked.position = late;
        blocked.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(blocked.used_skills, ["100511"]);

        // Blocked, but outside the phase the precondition names.
        let mut too_late = runner_with_skills(vec![blocked_then_late_skill()]);
        prepare(&mut too_late);
        hold_side_block(&mut too_late, late);
        assert!(too_late.used_skills.is_empty());
    }

    #[test]
    fn a_skill_with_no_random_placement_arms_every_window() {
        let mut skill = target_speed_skill(
            "100512",
            SkillRarity::Unique,
            "distance_rate<=10@distance_rate>=90",
        );
        skill.alternatives[0].cooldown_time = Some(5_000_000.0);
        let mut r = runner_with_skills(vec![skill]);
        prepare(&mut r);
        let windows: Vec<(f64, f64)> = r
            .pending_skills
            .iter()
            .map(|pending| (pending.trigger.start, pending.trigger.end))
            .collect();
        assert_eq!(windows, [(0.0, 240.0), (2160.0, 2400.0)]);
    }

    #[test]
    fn cooldown_skill_stays_armed_for_a_later_point_in_one_region() {
        let mut skill = target_speed_skill("201662", SkillRarity::Gold, "phase>=2");
        skill.alternatives[0].cooldown_time = Some(300000.0);
        let mut r = runner_with_skills(vec![skill]);
        prepare(&mut r);
        r.wit_checks_enabled = false;

        let trigger = r.pending_skills[0].trigger;
        assert!(trigger.end - trigger.start > 100.0);

        r.position = trigger.start + 0.5;
        r.accumulate_time.t = 5.0;
        r.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(r.skills_activated_count, 1);
        assert_eq!(r.pending_skills.len(), 1);

        r.position = trigger.end - 1.0;
        r.accumulate_time.t = 80.0;
        r.process_skill_activations(&FieldView::at_gate(), 2400.0);
        assert_eq!(r.skills_activated_count, 2);
        assert_eq!(r.used_skills.len(), 2);
    }

    #[test]
    fn wit_roll_is_cached_across_trigger_windows() {
        // The game rolls the Wit eligibility check before the race, so all
        // windows of a skill share one roll. A cached failure suppresses the
        // later windows; a cached pass lets them proc without a fresh roll.
        let field = FieldView::at_gate();

        let mut failed = runner_with_skills(vec![target_speed_skill(
            "100001",
            SkillRarity::Gold,
            "phase>=2",
        )]);
        prepare(&mut failed);
        failed.skill_wit_passes.insert("201662".to_owned(), false);
        failed.pending_skills = vec![cooldown_window(100.0), cooldown_window(900.0)];
        failed.position = 105.0;
        failed.process_skill_activations(&field, 2400.0);
        failed.position = 905.0;
        failed.process_skill_activations(&field, 2400.0);
        assert_eq!(
            failed.skills_activated_count, 0,
            "cached failure covers every window"
        );

        let mut passed = runner_with_skills(vec![target_speed_skill(
            "100002",
            SkillRarity::Gold,
            "phase>=2",
        )]);
        prepare(&mut passed);
        passed.skill_wit_passes.insert("201662".to_owned(), true);
        passed.pending_skills = vec![cooldown_window(100.0), cooldown_window(900.0)];
        passed.position = 105.0;
        passed.process_skill_activations(&field, 2400.0);
        passed.position = 905.0;
        // Second window on the 2400m test course: the 72s scaled cooldown has
        // elapsed by the time the runner reaches it.
        passed.accumulate_time.t = 100.0;
        passed.process_skill_activations(&field, 2400.0);
        assert_eq!(
            passed.skills_activated_count, 2,
            "cached pass lets later windows proc"
        );
    }

    #[test]
    fn all_corner_random_skill_arms_every_sampled_window() {
        // Professor of Curvature shape: the sampled realization carries every
        // placed trigger window, each carrying the skill's cooldown.
        let mut skill = target_speed_skill("200331", SkillRarity::Gold, "all_corner_random==1");
        skill.alternatives[0].cooldown_time = Some(300000.0);
        let mut r = runner_with_skills(vec![skill]);

        let mut course = test_course();
        course.corners = vec![
            crate::course::model::Corner {
                start: 400.0,
                length: 300.0,
            },
            crate::course::model::Corner {
                start: 1400.0,
                length: 300.0,
            },
        ];
        let catalog = build_catalog();
        let parser = ConditionParser::new(&catalog);
        let rp = test_race_params();
        let wc = test_whole_course(&course);
        let ctx = PrepareContext {
            course: &course,
            base_speed: 19.6,
            condition_resolution: ConditionResolution::Dynamic,
            pos_keep_end_multiplier: 3.0,
            race_params: &rp,
            whole_course: &wc,
            parser: &parser,
            skill_samples: 4,
            round_iteration: 0,
        };
        r.on_prepare(Box::new(Xoshiro256StarStar::from_u64_seed(7)), &ctx);

        assert!(
            r.pending_skills.len() >= 2,
            "one realization must arm every window, got {}",
            r.pending_skills.len()
        );
        assert!(r.pending_skills.iter().all(|p| p.cooldown == Some(30.0)));
        r.activate_random_gold_skill(4, 2400.0, None);
        assert_eq!(
            r.skills_activated_count, 1,
            "duplicate windows must not create duplicate random-gold candidates"
        );
        for pair in r.pending_skills.windows(2) {
            assert!(
                pair[0].trigger.end <= pair[1].trigger.start,
                "windows are distinct and sorted by distance"
            );
        }
    }

    /// The shape of `564 Escapades`: an effect whose value is a count, not a
    /// speed modifier.
    fn random_gold_skill(id: &str, modifier: f64) -> Skill {
        Skill {
            skill_id: SkillId::new(id),
            rarity: SkillRarity::White,
            tags: vec![],
            activate_lot: None,
            level: 1,
            alternatives: vec![SkillAlternative {
                base_duration: 30000.0,
                base_duration_usage: None,
                cooldown_time: Some(5_000_000.0),
                condition: "phase>=1".to_owned(),
                precondition: None,
                effects: vec![RawSkillEffect {
                    modifier,
                    target: SkillTarget::SelfTarget,
                    effect_type: 37, // ActivateRandomGold
                    value_usage: None,
                    value_level_usage: None,
                    pre_applied_multiplier: None,
                    target_details: None,
                }],
            }],
        }
    }

    #[test]
    fn random_gold_summon_ignores_the_golds_own_distance_condition() {
        // The report: "564 Escapades" fired in a mile while the runner owned
        // Dominator, a medium-only gold. A gold whose condition cannot hold on
        // this course never arms, so pulling candidates from the armed set made
        // it impossible to summon. The summon reads the loadout instead.
        let mut r = runner_with_skills(vec![
            random_gold_skill("910071", 10_000.0),
            target_speed_skill("201151", SkillRarity::Gold, "distance_type==3"),
        ]);
        // Nothing armed: this course is long, so a medium-only gold has no window.
        r.pending_skills.clear();
        r.activate_random_gold_skill(1, 2400.0, None);

        assert!(
            r.pending_skill_removal.contains("201151"),
            "the summoned gold must fire despite its own distance condition"
        );
    }

    #[test]
    fn random_gold_summon_skips_a_gold_that_already_fired() {
        let mut r = runner_with_skills(vec![
            random_gold_skill("910071", 10_000.0),
            target_speed_skill("201151", SkillRarity::Gold, "distance_type==3"),
        ]);
        // Fired on its own: logged as used, never marked for removal.
        r.used_skills.push("201151".to_owned());
        r.activate_random_gold_skill(1, 2400.0, None);

        assert_eq!(
            r.used_skills,
            ["201151"],
            "the used gold must not fire again"
        );
    }

    #[test]
    fn golds_that_summon_golds_each_fire_once() {
        let summoner = |id| Skill {
            rarity: SkillRarity::Gold,
            ..random_gold_skill(id, 20_000.0)
        };
        let mut r = runner_with_skills(vec![
            summoner("200011"),
            summoner("200012"),
            summoner("200013"),
        ]);
        prepare(&mut r);
        r.wit_checks_enabled = false;

        let first = r.pending_skills[0].clone();
        r.activate_skill(&first, 2400.0, None);

        let mut used = r.used_skills.clone();
        used.sort();
        assert_eq!(used, ["200011", "200012", "200013"]);
    }

    #[test]
    fn random_gold_activation_reads_the_effect_value_as_a_count() {
        // 10000 means one rare skill and 20000 two. Reading the raw value as a
        // count activated every gold in the build.
        for (modifier, expected) in [(10_000.0, 1), (20_000.0, 2)] {
            let mut r = runner_with_skills(vec![
                random_gold_skill("910071", modifier),
                target_speed_skill("200011", SkillRarity::Gold, "phase>=1"),
                target_speed_skill("200012", SkillRarity::Gold, "phase>=1"),
                target_speed_skill("200013", SkillRarity::Gold, "phase>=1"),
            ]);
            prepare(&mut r);
            r.wit_checks_enabled = false;

            let pending = r
                .pending_skills
                .iter()
                .find(|skill| skill.skill_id.as_str() == "910071")
                .expect("the activating skill is armed")
                .clone();
            r.activate_skill(&pending, 2400.0, None);

            assert_eq!(
                r.pending_skill_removal.len(),
                expected,
                "modifier {modifier} must activate {expected} rare skill(s)"
            );
        }
    }

    #[test]
    fn random_gold_activation_passes_the_course_distance_to_the_activated_skill() {
        // The random-gold effect's own duration must not leak into the skill it
        // activates: a 3 s effect on a 2400 m course lasts 7.2 s, so the rare
        // skill it triggers must last 7.2 s too (not 3 s * 7.2 / 1000).
        let mut r = runner_with_skills(vec![
            random_gold_skill("910071", 10_000.0),
            target_speed_skill("200011", SkillRarity::Gold, "phase>=1"),
        ]);
        prepare(&mut r);
        r.wit_checks_enabled = false;

        let pending = r
            .pending_skills
            .iter()
            .find(|skill| skill.skill_id.as_str() == "910071")
            .expect("the activating skill is armed")
            .clone();
        r.activate_skill(&pending, 2400.0, None);

        let activated = r
            .target_speed_skills_active
            .iter()
            .find(|active| active.skill_id.as_str() == "200011")
            .expect("the rare skill activated");
        let duration = activated.duration_timer.t;
        assert!(
            (duration + 7.2).abs() < 1e-9,
            "the activated skill must scale from the 2400 m course, got {duration}s"
        );
    }

    #[test]
    fn no_cooldown_all_corner_random_skill_arms_only_its_first_window() {
        // The same shape without a cooldown (Lightning Slash and friends): every
        // placed trigger still exists, but only the first one is armed, so the
        // skill procs once instead of stacking at each corner.
        let mut skill = target_speed_skill("200973", SkillRarity::White, "all_corner_random==1");
        skill.alternatives[0].cooldown_time = None;
        let mut r = runner_with_skills(vec![skill]);

        let mut course = test_course();
        course.corners = vec![
            crate::course::model::Corner {
                start: 400.0,
                length: 300.0,
            },
            crate::course::model::Corner {
                start: 1400.0,
                length: 300.0,
            },
        ];
        let catalog = build_catalog();
        let parser = ConditionParser::new(&catalog);
        let rp = test_race_params();
        let wc = test_whole_course(&course);
        let ctx = PrepareContext {
            course: &course,
            base_speed: 19.6,
            condition_resolution: ConditionResolution::Dynamic,
            pos_keep_end_multiplier: 3.0,
            race_params: &rp,
            whole_course: &wc,
            parser: &parser,
            skill_samples: 4,
            round_iteration: 0,
        };
        r.on_prepare(Box::new(Xoshiro256StarStar::from_u64_seed(7)), &ctx);

        assert_eq!(
            r.pending_skills.len(),
            1,
            "a skill without a cooldown arms one window"
        );
        assert!(r.pending_skills[0].cooldown.is_none());
    }

    #[test]
    fn build_skill_data_normalizes_cooldown_to_seconds() {
        let mut skill = target_speed_skill("200331", SkillRarity::Gold, "all_corner_random==1");
        skill.alternatives[0].cooldown_time = Some(300000.0);
        let triggers = build(&skill);
        assert_eq!(triggers[0].cooldown, Some(30.0));

        skill.alternatives[0].cooldown_time = Some(0.0);
        assert_eq!(build(&skill)[0].cooldown, None);

        skill.alternatives[0].cooldown_time = None;
        assert_eq!(build(&skill)[0].cooldown, None);
    }

    /// A 3 s Target Speed skill carrying a raw `ability_time_usage` code.
    fn duration_skill(id: &str, usage: Option<i32>) -> Skill {
        let mut skill = target_speed_skill(id, SkillRarity::Unique, "phase>=2");
        skill.alternatives[0].base_duration_usage = usage;
        skill
    }

    /// Arm and fire the runner's first pending skill where it stands.
    fn fire_first_pending(r: &mut Runner, field: &FieldView, course_distance: f64) {
        let trigger = r.pending_skills[0].trigger;
        r.position = trigger.start + 0.5;
        r.process_skill_activations(field, course_distance);
    }

    /// A stamina policy whose remaining HP is a fixed value, so HP-scaled
    /// durations can be exercised without running the stamina model.
    struct FixedHealth(f64);

    impl StaminaPolicy for FixedHealth {
        fn init(&mut self, _stats: &StaminaStats) {}
        fn tick(&mut self, _state: &RaceStateSlice, _dt: f64) {}
        fn has_remaining_health(&self) -> bool {
            true
        }
        fn health_ratio_remaining(&self) -> f64 {
            0.5
        }
        fn recover(&mut self, _modifier: f64) {}
        fn get_last_spurt_pair(
            &mut self,
            _state: &RaceStateSlice,
            max_speed: f64,
            _base_target_speed2: f64,
        ) -> (f64, f64) {
            (-1.0, max_speed)
        }
        fn is_max_spurt(&self) -> bool {
            false
        }
        fn current_health(&self) -> f64 {
            self.0
        }
    }

    #[test]
    fn duration_usage_scales_the_timer_from_remaining_hp() {
        // Duration scaling is applied on top of the usual course-distance
        // scaling: 3 s on a 2400 m course is 7.2 s at 1x, times the HP tier.
        let mut r = runner_with_skills(vec![duration_skill("100741", Some(3))]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        // 3500 HP is the top short-band tier (4x).
        r.health_policy = Box::new(FixedHealth(3600.0));

        fire_first_pending(&mut r, &FieldView::at_gate(), 2400.0);

        let timer = r.target_speed_skills_active[0].duration_timer.t;
        assert!((timer + 3.0 * 2.4 * 4.0).abs() < 1e-9, "got {timer}");
    }

    #[test]
    fn duration_usage_reads_the_long_hp_band_table_too() {
        let mut r = runner_with_skills(vec![duration_skill("100741", Some(7))]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        // 2000 HP is 2.5x on the long (Matikane) bands, 1.5x on the short ones.
        r.health_policy = Box::new(FixedHealth(2000.0));

        fire_first_pending(&mut r, &FieldView::at_gate(), 2400.0);

        let timer = r.target_speed_skills_active[0].duration_timer.t;
        assert!((timer + 3.0 * 2.4 * 2.5).abs() < 1e-9, "got {timer}");
    }

    #[test]
    fn duration_usage_without_a_code_keeps_the_base_duration() {
        let mut r = runner_with_skills(vec![duration_skill("100741", None)]);
        prepare(&mut r);
        r.wit_checks_enabled = false;

        fire_first_pending(&mut r, &FieldView::at_gate(), 2400.0);

        let timer = r.target_speed_skills_active[0].duration_timer.t;
        assert!((timer + 3.0 * 2.4).abs() < 1e-9, "got {timer}");
    }

    #[test]
    fn distance_diff_top_duration_scales_with_the_gap_to_the_leader() {
        let mut r = runner_with_skills(vec![duration_skill("110521", Some(2))]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        let trigger = r.pending_skills[0].trigger;
        r.position = trigger.start + 0.5;

        // 50 m behind the leader is the formula's 1.6x cap.
        let field = FieldView {
            leader_position: Some(r.position + 50.0),
            ..FieldView::at_gate()
        };
        r.process_skill_activations(&field, 2400.0);

        let timer = r.target_speed_skills_active[0].duration_timer.t;
        assert!((timer + 3.0 * 2.4 * 1.6).abs() < 1e-9, "got {timer}");
    }

    /// Fire a Lyrical Journey-shaped skill (0.25 Target Speed, usage 19) with the
    /// leader `gap` meters ahead and return the applied Target Speed modifier.
    fn fire_distance_diff_top_value(gap: f64, resolution: ConditionResolution) -> f64 {
        let mut skill = target_speed_skill("100571", SkillRarity::Unique, "phase>=2");
        skill.alternatives[0].effects[0].modifier = 2500.0;
        skill.alternatives[0].effects[0].value_usage = Some(19);
        let mut r = runner_with_skills(vec![skill]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        r.condition_resolution = resolution;
        let trigger = r.pending_skills[0].trigger;
        r.position = trigger.start + 0.5;
        let field = FieldView {
            leader_position: Some(r.position + gap),
            ..FieldView::at_gate()
        };
        r.process_skill_activations(&field, 2400.0);
        r.target_speed_skills_active[0].modifier
    }

    #[test]
    fn distance_diff_top_value_reads_the_real_gap_in_contested_and_maxes_in_vacuum() {
        let contested = ConditionResolution::Dynamic;
        assert!((fire_distance_diff_top_value(19.0, contested) - 0.25).abs() < 1e-9);
        assert!((fire_distance_diff_top_value(20.0, contested) - 0.35).abs() < 1e-9);
        // Vacuum's leader is synthetic, so the bonus applies even right on it.
        let vacuum = ConditionResolution::Static;
        assert!((fire_distance_diff_top_value(0.0, vacuum) - 0.35).abs() < 1e-9);
    }

    #[test]
    fn late_corner_overtakes_count_only_corner_passes_from_the_late_race() {
        let mut r = runner_with_skills(vec![]);
        prepare(&mut r);
        // 1600 m: the late race starts at 1066 m.
        let (distance, final_corner) = (1600.0, Some(875.0));
        for (position, on_corner) in [
            (500.0, true),
            (1200.0, false),
            (1200.0, true),
            (1500.0, true),
        ] {
            r.position = position;
            r.observe_overtakes(Some(3), Some(4), distance, final_corner, on_corner);
        }
        assert_eq!(r.overtakes_late_corner, 2);
    }

    /// Fire a Firelight-shaped skill (0.35 Target Speed, usage 11) after
    /// `overtakes` late-race corner passes and return the applied modifier.
    fn fire_late_corner_overtake_value(overtakes: i64, resolution: ConditionResolution) -> f64 {
        let mut skill = target_speed_skill("110341", SkillRarity::Unique, "phase>=2");
        skill.alternatives[0].effects[0].modifier = 3500.0;
        skill.alternatives[0].effects[0].value_usage = Some(11);
        let mut r = runner_with_skills(vec![skill]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        r.condition_resolution = resolution;
        r.overtakes_late_corner = overtakes;
        fire_first_pending(&mut r, &FieldView::at_gate(), 2400.0);
        r.target_speed_skills_active[0].modifier
    }

    #[test]
    fn late_corner_overtake_value_reads_the_count_in_contested_and_maxes_in_vacuum() {
        let contested = ConditionResolution::Dynamic;
        assert!((fire_late_corner_overtake_value(1, contested) - 0.35).abs() < 1e-9);
        assert!((fire_late_corner_overtake_value(3, contested) - 0.42).abs() < 1e-9);
        // Vacuum's passes are against a synthetic field: always the top tier.
        let vacuum = ConditionResolution::Static;
        assert!((fire_late_corner_overtake_value(0, vacuum) - 0.4375).abs() < 1e-9);
    }

    #[test]
    fn an_overtake_extends_an_increment_order_up_duration_three_times() {
        let mut r = runner_with_skills(vec![duration_skill("100531", Some(4))]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        fire_first_pending(&mut r, &FieldView::at_gate(), 2400.0);

        let base = 3.0 * 2.4;
        assert!((r.target_speed_skills_active[0].duration_timer.t + base).abs() < 1e-9);

        // Five improving ticks, but only three overtakes may extend the timer
        // (+1 s scaled by course distance each: 2.4 s here).
        for order in (0..5).rev() {
            let field = FieldView {
                self_previous_order: Some(order + 2),
                self_order: Some(order + 1),
                ..FieldView::at_gate()
            };
            r.process_skill_activations(&field, 2400.0);
        }

        let active = &r.target_speed_skills_active[0];
        assert!((active.duration_timer.t + (base + 3.0 * 2.4)).abs() < 1e-9);
        assert_eq!(active.overtake_extensions, Some(3));
    }

    #[test]
    fn a_worse_or_unchanged_order_does_not_extend_the_duration() {
        let mut r = runner_with_skills(vec![duration_skill("100531", Some(4))]);
        prepare(&mut r);
        r.wit_checks_enabled = false;
        fire_first_pending(&mut r, &FieldView::at_gate(), 2400.0);
        let base = 3.0 * 2.4;

        for (previous, current) in [(3, 3), (2, 4)] {
            let field = FieldView {
                self_previous_order: Some(previous),
                self_order: Some(current),
                ..FieldView::at_gate()
            };
            r.process_skill_activations(&field, 2400.0);
        }

        let active = &r.target_speed_skills_active[0];
        assert!((active.duration_timer.t + base).abs() < 1e-9);
        assert_eq!(active.overtake_extensions, Some(0));
    }
}
