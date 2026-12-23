//! Engine-level gate for a skill's alternative branches.
//!
//! Eternal Encompassing Shine (`100671`) has two branches that between them
//! cover "2nd–5th in the last straight, any gap": +0.45 m/s while within 5 m of
//! the leader, +0.35 m/s further back. The builder used to drop every
//! alternative after the first, so the far branch was dead code and a strung-out
//! field got nothing at all.
//!
//! This runs a real contested race with the field spread wide (three runners
//! clear, the late surger 4th and ~18 m back) and reads the branch the engine
//! actually took off the runner's target-speed modifier.
//!
//! ```text
//! cargo test -p honse-sim --test skill_alternatives
//! ```

use std::collections::HashMap;

use honse_sim::contested::{Race, SimulationSettings};
use honse_sim::course::model::{Corner, CourseData, Straight};
use honse_sim::runner::lifecycle::{CreateRunner, RunnerAptitudes};
use honse_sim::shared_kernel::ids::SkillId;
use honse_sim::shared_kernel::language::{
    Aptitude, DistanceType, Grade, GroundCondition, Mood, Orientation, Season, Strategy, Surface,
    TimeOfDay, Weather,
};
use honse_sim::shared_kernel::params::{RaceParameters, StatLine};
use honse_sim::skills::effect::{SkillRarity, SkillTarget};
use honse_sim::skills::model::{RawSkillEffect, Skill, SkillAlternative};

const TICK_SECONDS: f64 = 1.0 / 15.0;
/// The skill's stored values are ×10000 m/s: +0.35 for the far branch.
const FAR_BRANCH_MODIFIER: f64 = 0.35;
const SKILL_ID: &str = "100671";

/// CM23 (`10504`): 2000 m turf, last straight 1690–2000 m.
fn cm23() -> CourseData {
    CourseData {
        course_id: 10504,
        race_track_id: 10005,
        distance: 2000.0,
        distance_type: DistanceType::Mid,
        surface: Surface::Turf,
        turn: Orientation::Clockwise,
        course_set_status: vec![],
        corners: vec![
            Corner {
                start: 375.0,
                length: 250.0,
            },
            Corner {
                start: 625.0,
                length: 250.0,
            },
            Corner {
                start: 1200.0,
                length: 250.0,
            },
            Corner {
                start: 1450.0,
                length: 240.0,
            },
        ],
        straights: vec![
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
        ],
        slopes: vec![],
        lane_max: 12000.0,
        course_width: 30.0,
        horse_lane: 1.5,
        lane_change_acceleration: 0.03,
        lane_change_acceleration_per_frame: 0.002,
        max_lane_distance: 14.0625,
        move_lane_point: 450.0,
        is_abroad: false,
    }
}

fn race_params(num_umas: u32) -> RaceParameters {
    RaceParameters {
        ground: GroundCondition::Firm,
        weather: Weather::Sunny,
        season: Season::Spring,
        time_of_day: TimeOfDay::Midday,
        grade: Grade::G1,
        num_umas: Some(num_umas),
        order_rate_ranges: None,
        sampled_order_trajectory: None,
        skill_id: None,
        strategy_counts: None,
        favorite_strategy: None,
        common_skills: None,
    }
}

fn runner(name: &str, strategy: Strategy, speed: i32) -> CreateRunner {
    CreateRunner {
        outfit_id: "100302".to_owned(),
        name: name.to_owned(),
        mood: Mood::Normal,
        strategy,
        popularity: 0,
        fans: None,
        team: None,
        aptitudes: RunnerAptitudes {
            distance: Aptitude::A,
            strategy: Aptitude::A,
            surface: Aptitude::A,
        },
        // Stamina well past what 2000 m costs, so the field never fades and the
        // gap to the leader is a function of the speed tiers alone.
        stats: StatLine {
            speed,
            stamina: 1600,
            power: 1000,
            guts: 800,
            wit: 900,
        },
        skills: vec![],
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
    }
}

fn dia_ult() -> Skill {
    let branch = |condition: &str, modifier: f64| SkillAlternative {
        base_duration: 50000.0,
        base_duration_usage: None,
        cooldown_time: Some(5_000_000.0),
        condition: condition.to_owned(),
        precondition: None,
        effects: vec![RawSkillEffect {
            modifier,
            target: SkillTarget::SelfTarget,
            effect_type: 27, // Target speed
            value_usage: Some(1),
            value_level_usage: None,
            pre_applied_multiplier: None,
            target_details: None,
        }],
    };

    Skill {
        skill_id: SkillId::new(SKILL_ID),
        rarity: SkillRarity::Unique,
        tags: vec![],
        activate_lot: Some(0),
        level: 1,
        alternatives: vec![
            branch(
                "is_last_straight_onetime==1&order>=2&order<=5&distance_diff_top<=5",
                4500.0,
            ),
            branch(
                "is_last_straight_onetime==1&order>=2&order<=5&distance_diff_top>5",
                3500.0,
            ),
        ],
    }
}

/// Where the focused runner stood on the tick its skill fired.
#[derive(Debug)]
struct Activation {
    position: f64,
    order: usize,
    gap: f64,
    modifier: f64,
}

#[test]
fn a_strung_out_field_takes_the_far_branch_of_the_ult() {
    let mut race = Race::new(
        cm23(),
        GroundCondition::Good,
        SimulationSettings::default(),
        race_params(6),
    );

    let mut dia = runner("Dia", Strategy::LateSurger, 900);
    dia.skills = vec![dia_ult()];
    race.add_runner(dia);

    // Three runners clear at the front, then Dia, then two end closers far
    // enough back that she holds 4th.
    for (name, strategy, speed) in [
        ("Lead1", Strategy::FrontRunner, 1500),
        ("Lead2", Strategy::FrontRunner, 1500),
        ("Lead3", Strategy::PaceChaser, 1500),
        ("Trail1", Strategy::EndCloser, 100),
        ("Trail2", Strategy::EndCloser, 100),
    ] {
        race.add_runner(runner(name, strategy, speed));
    }

    race.prepare_round(1);

    let mut activation: Option<Activation> = None;
    while race.finished_runners().len() < race.runners().len() {
        race.on_update(TICK_SECONDS);

        // Standings over the runners still racing: a finished runner keeps its
        // position but no longer counts as the leader the engine measures the
        // gap against.
        let finished = race.finished_runners();
        let mut positions: Vec<(String, f64)> = race
            .runners()
            .iter()
            .filter(|r| !finished.contains(&r.id))
            .map(|r| (r.name.clone(), r.position))
            .collect();
        positions.sort_by(|a, b| b.1.total_cmp(&a.1));
        let Some(position) = positions
            .iter()
            .find(|(name, _)| name == "Dia")
            .map(|p| p.1)
        else {
            continue;
        };
        let order = positions
            .iter()
            .position(|(name, _)| name == "Dia")
            .expect("Dia is in the standings")
            + 1;
        let gap = positions[0].1 - position;

        let dia = race
            .runners()
            .iter()
            .find(|r| r.name == "Dia")
            .expect("Dia is in the field");
        if dia.used_skills.iter().any(|id| id == SKILL_ID) && activation.is_none() {
            activation = Some(Activation {
                position,
                order,
                gap,
                modifier: dia.modifiers.target_speed.total(),
            });
        }
    }

    let activation = activation.expect("the ult fired at all");
    assert!(
        (activation.modifier - FAR_BRANCH_MODIFIER).abs() < 1e-12,
        "took the far branch: {activation:?}"
    );
    // The branch it took is the one its gate asks for: 2nd-5th, more than 5 m
    // back, inside the last straight.
    assert!(
        (2..=5).contains(&activation.order),
        "order gate: {activation:?}"
    );
    assert!(activation.gap.floor() > 5.0, "gap gate: {activation:?}");
    assert!(
        activation.position >= 1690.0,
        "last straight: {activation:?}"
    );
}
