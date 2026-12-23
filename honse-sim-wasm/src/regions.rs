//! Static activation regions: the engine answering "where and how often can this
//! skill fire?" without racing anything.
//!
//! The skill visualizer, the skill list filter and the planner's eligibility check
//! all need this answer, and all three used to get it from a TypeScript port of the
//! condition language. The port drifted from the engine twice (per-phase bands vs a
//! trajectory being the expensive one), so the evaluation moved here: one
//! implementation, and the app keeps only parsing for display and text matching.
//!
//! A preview has no race and no seed, so the bands are read at their middle rather
//! than drawn (`median_order_trajectory`). That is the same answer the TypeScript
//! mirror gave for point bands, and the median of the band for banded ones.

use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

use honse_sim::course::model::CourseData;
use honse_sim::runner::skills::{build_skill_data, BuildSkillDataParams};
use honse_sim::shared_kernel::language::{Mood, Strategy};
use honse_sim::shared_kernel::params::{
    median_order_trajectory, PhaseOrderRateRanges, RaceParameters, StatLine,
};
use honse_sim::shared_kernel::region::RegionList;
use honse_sim::skills::activation::ActivationSamplePolicy;
use honse_sim::skills::condition::catalog::build_catalog;
use honse_sim::skills::condition::language::ConditionParser;
use honse_sim::skills::condition::{ConditionCatalog, ConditionResolution, SkillEvalRunner};
use honse_sim::skills::model::Skill;

use crate::dto::{
    to_mood, to_strategy, DtoError, WasmCourseData, WasmRaceParameters, WasmSkillInput,
    WasmStatLine,
};

/// The static view of the runner activation regions depend on.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmConditionRunner {
    /// Stats before any race adjustment.
    pub stats: WasmStatLine,
    /// Running style (numeric).
    pub strategy: i32,
    /// Motivation (numeric).
    pub mood: i32,
    /// Betting popularity, as `mood`-style numeric code. Absent means unknown.
    #[serde(default)]
    pub popularity: Option<i32>,
}

/// What the evaluator is built from: everything that does not change per query.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmSkillRegionParams {
    /// The course the regions are measured on.
    pub course: WasmCourseData,
    /// Race conditions, including any assumed order-rate bands.
    pub parameters: WasmRaceParameters,
    /// The runner the conditions are evaluated against.
    pub runner: WasmConditionRunner,
    /// The skills to evaluate.
    pub skills: Vec<WasmSkillInput>,
}

/// What one evaluation asks: the parts that vary between previews.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmSkillRegionQuery {
    /// Strategy to evaluate under (numeric); the runner's own when absent.
    #[serde(default)]
    pub strategy: Option<i32>,
    /// Motivation to evaluate under (numeric); the runner's own when absent.
    #[serde(default)]
    pub mood: Option<i32>,
    /// Order-rate bands to evaluate with, `[[lo, hi]; 4]` in percent.
    #[serde(default)]
    pub order_rate_ranges: Option<[[u32; 2]; 4]>,
    /// The field those bands are a percentage of.
    #[serde(default)]
    pub num_umas: Option<u32>,
    /// Evaluate only these skills. `None` evaluates everything the evaluator holds.
    /// A probe asks about one skill at a time, so this keeps its cost bounded.
    #[serde(default)]
    pub skill_ids: Option<Vec<String>>,
}

/// One activation window.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmSkillRegion {
    /// Start distance in metres.
    pub start: f64,
    /// End distance in metres.
    pub end: f64,
}

/// One trigger alternative: where it can fire, and how.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmSkillTrigger {
    /// Candidate windows, clamped to the course.
    pub regions: Vec<WasmSkillRegion>,
    /// The activation point is random inside the windows rather than at their start.
    pub is_random: bool,
    /// The trigger carries a condition that only resolves mid-race.
    pub has_dynamic_condition: bool,
}

/// What one skill can do, as the engine sees it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WasmSkillRegions {
    /// Skill id as submitted.
    pub skill_id: String,
    /// `Some` when the skill's data or conditions could not be read, in which case
    /// `triggers` is empty. Consumers use this to mark a skill unsupported.
    pub error: Option<String>,
    /// Triggers with at least one window. Empty means "cannot activate here".
    pub triggers: Vec<WasmSkillTrigger>,
}

struct EvaluatedSkill {
    skill_id: String,
    skill: Option<Skill>,
    error: Option<String>,
}

/// A build evaluated once, queried per (strategy, mood, bands) without rebuilding.
pub struct SkillRegionEvaluator {
    course: CourseData,
    parameters: RaceParameters,
    whole_course: RegionList,
    base_stats: StatLine,
    strategy: Strategy,
    mood: Mood,
    popularity: i64,
    skills: Vec<EvaluatedSkill>,
    catalog: ConditionCatalog,
}

impl SkillRegionEvaluator {
    /// Convert the submitted build once. A skill that cannot be read is kept with
    /// the reason, so one bad row does not fail the whole preview.
    pub fn new(params: WasmSkillRegionParams) -> Result<Self, DtoError> {
        let course = params.course.into_domain()?;
        let parameters = params.parameters.to_domain()?;
        let strategy = to_strategy(params.runner.strategy)?;
        let mood = to_mood(params.runner.mood)?;
        let base_stats = StatLine {
            speed: params.runner.stats.speed,
            stamina: params.runner.stats.stamina,
            power: params.runner.stats.power,
            guts: params.runner.stats.guts,
            wit: params.runner.stats.wit,
        };
        let popularity = i64::from(params.runner.popularity.unwrap_or(0));

        let catalog = build_catalog();
        let parser = ConditionParser::new(&catalog);
        let mut skills = Vec::with_capacity(params.skills.len());

        for input in params.skills {
            let skill_id = input.skill_id.clone();
            let converted = input.into_domain();

            let (skill, error) = match converted {
                Err(err) => (None, Some(err.to_string())),
                Ok(skill) => match unreadable_condition(&skill, &parser) {
                    Some(err) => (None, Some(err)),
                    None => (Some(skill), None),
                },
            };

            skills.push(EvaluatedSkill {
                skill_id,
                skill,
                error,
            });
        }

        let mut whole_course = RegionList::new();
        whole_course.push(honse_sim::shared_kernel::region::Region::new(
            0.0,
            course.distance,
        ));

        Ok(Self {
            course,
            parameters,
            whole_course,
            base_stats,
            strategy,
            mood,
            popularity,
            skills,
            catalog,
        })
    }

    /// Evaluate every submitted skill under one set of conditions.
    pub fn evaluate(
        &self,
        query: &WasmSkillRegionQuery,
    ) -> Result<Vec<WasmSkillRegions>, DtoError> {
        let strategy = match query.strategy {
            Some(value) => to_strategy(value)?,
            None => self.strategy,
        };
        let mood = match query.mood {
            Some(value) => to_mood(value)?,
            None => self.mood,
        };

        let mut parameters = self.parameters.clone();
        if let Some(num_umas) = query.num_umas {
            parameters.num_umas = Some(num_umas);
        }
        if let Some(bands) = query.order_rate_ranges {
            let ranges: PhaseOrderRateRanges = bands.map(|[lo, hi]| (lo, hi));
            let num_umas = parameters.num_umas.unwrap_or(9);

            parameters.order_rate_ranges = Some(ranges);
            // The condition filters read the trajectory, never the bands, so a
            // preview renders the bands the way a race would and then reads that.
            parameters.sampled_order_trajectory = Some(median_order_trajectory(ranges, num_umas));
        }

        let runner = SkillEvalRunner {
            base_stats: self.base_stats,
            strategy,
            mood,
            popularity: self.popularity,
        };
        let parser = ConditionParser::new(&self.catalog);
        let mut out = Vec::with_capacity(self.skills.len());

        for evaluated in &self.skills {
            if let Some(only) = query.skill_ids.as_ref() {
                if !only.iter().any(|id| id == &evaluated.skill_id) {
                    continue;
                }
            }

            let Some(skill) = evaluated.skill.as_ref() else {
                out.push(WasmSkillRegions {
                    skill_id: evaluated.skill_id.clone(),
                    error: evaluated.error.clone(),
                    triggers: Vec::new(),
                });
                continue;
            };

            let triggers = build_skill_data(&BuildSkillDataParams {
                runner: &runner,
                race_params: &parameters,
                course: &self.course,
                whole_course: &self.whole_course,
                parser: &parser,
                skill,
                ignore_null_effects: true,
                resolution: ConditionResolution::Static,
            });

            out.push(WasmSkillRegions {
                skill_id: evaluated.skill_id.clone(),
                error: None,
                triggers: triggers
                    .iter()
                    .map(|trigger| WasmSkillTrigger {
                        regions: trigger
                            .regions
                            .iter()
                            .filter(|region| region.start < self.course.distance)
                            .map(|region| WasmSkillRegion {
                                start: region.start,
                                end: region.end.min(self.course.distance),
                            })
                            .collect(),
                        is_random: !matches!(
                            trigger.sample_policy,
                            ActivationSamplePolicy::Immediate
                        ),
                        has_dynamic_condition: trigger.extra_condition.is_some()
                            || trigger.precondition.is_some(),
                    })
                    .filter(|trigger| !trigger.regions.is_empty())
                    .collect(),
            });
        }

        Ok(out)
    }
}

/// The first condition (or precondition) in `skill` the parser cannot read, if
/// any. `build_skill_data` treats an unreadable condition as "no triggers", which
/// is indistinguishable from "gated out here", so the reason is captured first.
fn unreadable_condition(skill: &Skill, parser: &ConditionParser<'_>) -> Option<String> {
    for alternative in &skill.alternatives {
        if let Some(precondition) = alternative
            .precondition
            .as_deref()
            .filter(|p| !p.is_empty())
        {
            if let Err(err) = parser.parse(precondition) {
                return Some(err.to_string());
            }
        }
        if let Err(err) = parser.parse(&alternative.condition) {
            return Some(err.to_string());
        }
    }

    None
}

/// A build evaluated once, queried per preview.
///
/// Construct it with the course, race conditions, runner and skills, then call
/// `evaluate` for each (strategy, mood, bands) combination a preview asks about.
/// Building it converts the skills and parses their conditions once, so the queries
/// themselves stay cheap.
#[wasm_bindgen]
pub struct WasmSkillRegionEvaluator {
    inner: SkillRegionEvaluator,
}

#[wasm_bindgen]
impl WasmSkillRegionEvaluator {
    /// Build an evaluator from a [`WasmSkillRegionParams`] JS object.
    #[wasm_bindgen(constructor)]
    pub fn new(params: JsValue) -> Result<WasmSkillRegionEvaluator, JsError> {
        let dto: WasmSkillRegionParams = crate::from_js(params)?;
        let inner = SkillRegionEvaluator::new(dto).map_err(|err| JsError::new(&err.to_string()))?;

        Ok(Self { inner })
    }

    /// Evaluate every skill under one [`WasmSkillRegionQuery`].
    pub fn evaluate(&self, query: JsValue) -> Result<JsValue, JsError> {
        let query: WasmSkillRegionQuery = crate::from_js(query)?;
        let regions = self
            .inner
            .evaluate(&query)
            .map_err(|err| JsError::new(&err.to_string()))?;

        crate::to_js(&regions)
    }
}
