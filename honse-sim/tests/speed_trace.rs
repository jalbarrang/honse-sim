//! Instrumented speed trace for a **current-speed** skill effect.
//!
//! Prints one row per tick — target speed, current speed, the live current-speed
//! modifier, and true velocity (`current_speed + modifier`) — for a window
//! around the effect's activation and its expiry, then flags every tick where
//! true velocity steps instead of accelerating or decelerating.
//!
//! Repro of the user report "a current speed buff drops the uma by X m/s the
//! instant it expires instead of decaying naturally". The shape is Autumn Neo
//! Universe: a type 22 (current speed with natural deceleration) effect that
//! expires while the runner is still accelerating, where the target-speed drop
//! must have no immediate effect on true velocity.
//!
//! ```text
//! cargo test -p honse-sim --test speed_trace -- --ignored --nocapture
//! ```
//!
//! Knobs (environment variables), all optional:
//!
//! | Var | Default | Meaning |
//! |---|---|---|
//! | `SKILL_TYPE` | `22` | `22` natural deceleration, `21` plain current speed |
//! | `SKILL_VALUE` | `3500` | Raw modifier; `/10000` gives m/s (0.35) |
//! | `SKILL_DURATION` | `3000` | Raw base duration in ms (3 s, scaled by course) |
//! | `TRIGGER_POSITION` | `20` | Position in meters where the effect fires |
//! | `COURSE_DISTANCE` | `2000` | Course length in meters |
//! | `SEED` | `7` | Round seed |
//!
//! The gate at the end is the point of the file: a trace with a step in true
//! velocity is a mechanics bug, not a data quirk.

use std::collections::HashMap;

use honse_sim::contested::{Race, SimulationSettings};
use honse_sim::course::model::CourseData;
use honse_sim::runner::lifecycle::{CreateRunner, RunnerAptitudes};
use honse_sim::shared_kernel::ids::SkillId;
use honse_sim::shared_kernel::language::{
    Aptitude, DistanceType, Grade, GroundCondition, Mood, Orientation, Season, Strategy, Surface,
    TimeOfDay, Weather,
};
use honse_sim::shared_kernel::params::{RaceParameters, StatLine};
use honse_sim::skills::effect::{SkillRarity, SkillTarget};
use honse_sim::skills::model::{RawSkillEffect, Skill, SkillAlternative};

const FRAME_DT: f64 = 1.0 / 15.0;
/// Ticks of trace kept before the trigger, and after the effect's expiry.
const LEAD_IN_TICKS: usize = 20;
const TAIL_TICKS: usize = 40;
/// True-velocity steps above this between two ticks are flagged. Ordinary
/// acceleration and the harshest deceleration stay well under it at 15 FPS
/// (`1.2 m/s² * dt ≈ 0.08`), while an instant current-speed step is the effect
/// value itself (`0.35` in the default scenario).
const STEP_TOLERANCE: f64 = 0.12;

fn env_var<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn flat_course(distance: f64) -> CourseData {
    CourseData {
        course_id: 1,
        race_track_id: 10001,
        distance,
        distance_type: DistanceType::Mid,
        surface: Surface::Turf,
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
    }
}

fn race_params() -> RaceParameters {
    RaceParameters {
        ground: GroundCondition::Firm,
        weather: Weather::Sunny,
        season: Season::Spring,
        time_of_day: TimeOfDay::Midday,
        grade: Grade::G1,
        num_umas: Some(2),
        order_rate_ranges: None,
        sampled_order_trajectory: None,
        skill_id: None,
        strategy_counts: None,
        favorite_strategy: None,
        common_skills: None,
    }
}

fn runner(name: &str, stats: StatLine) -> CreateRunner {
    CreateRunner {
        outfit_id: "100302".to_owned(),
        name: name.to_owned(),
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
        stats,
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

/// A one-alternative skill carrying exactly one current-speed effect, shaped
/// like the real data (`modifier` and `base_duration` are raw ×10000 values).
fn current_speed_skill(effect_type: i32, modifier: f64, base_duration: f64) -> Skill {
    Skill {
        skill_id: SkillId::new("990001"),
        rarity: SkillRarity::Gold,
        tags: vec![],
        activate_lot: Some(0),
        level: 1,
        alternatives: vec![SkillAlternative {
            base_duration,
            base_duration_usage: None,
            cooldown_time: None,
            condition: "phase>=0".to_owned(),
            precondition: None,
            effects: vec![RawSkillEffect {
                modifier,
                target: SkillTarget::SelfTarget,
                effect_type,
                value_usage: Some(1),
                value_level_usage: None,
                pre_applied_multiplier: None,
                target_details: None,
            }],
        }],
    }
}

/// One tick of the trace.
struct Tick {
    tick: usize,
    time: f64,
    position: f64,
    target_speed: f64,
    current_speed: f64,
    modifier: f64,
    active: bool,
}

impl Tick {
    /// The speed the runner actually travels at.
    fn true_speed(&self) -> f64 {
        self.current_speed + self.modifier
    }
}

fn build_race(
    course_distance: f64,
    effect_type: i32,
    modifier: f64,
    base_duration: f64,
    trigger_position: f64,
) -> Race {
    let mut race = Race::new(
        flat_course(course_distance),
        GroundCondition::Good,
        SimulationSettings::default(),
        race_params(),
    );

    let mut focus = runner(
        "Focus",
        StatLine {
            speed: 1000,
            stamina: 1200,
            power: 1000,
            guts: 600,
            wit: 800,
        },
    );
    focus.skills = vec![current_speed_skill(effect_type, modifier, base_duration)];
    // Forcing the position pins the trigger window, so the effect fires where
    // the report says it does and bypasses the Wit roll.
    focus
        .forced_positions
        .insert("990001".to_owned(), trigger_position);
    race.add_runner(focus);

    // A deliberately slow field mate: it falls behind at once, so the focus
    // runner is never blocked and never duels. The trace stays clean.
    race.add_runner(runner(
        "Trailer",
        StatLine {
            speed: 100,
            stamina: 600,
            power: 100,
            guts: 100,
            wit: 100,
        },
    ));

    race
}

fn main_trace() {
    let effect_type: i32 = env_var("SKILL_TYPE", 22);
    let raw_modifier: f64 = env_var("SKILL_VALUE", 3500.0);
    let base_duration: f64 = env_var("SKILL_DURATION", 3000.0);
    let trigger_position: f64 = env_var("TRIGGER_POSITION", 20.0);
    let course_distance: f64 = env_var("COURSE_DISTANCE", 2000.0);
    let seed: u64 = env_var("SEED", 7);

    let mut race = build_race(
        course_distance,
        effect_type,
        raw_modifier,
        base_duration,
        trigger_position,
    );
    race.prepare_round(seed);

    let ticks: Vec<Tick> = {
        let mut ticks: Vec<Tick> = Vec::new();
        let mut tick = 0;
        while race.finished_runners().len() < race.runners().len() {
            race.on_update(FRAME_DT);
            tick += 1;
            let focus = race
                .runners()
                .iter()
                .find(|r| r.name == "Focus")
                .expect("focus runner present");
            ticks.push(Tick {
                tick,
                time: focus.accumulate_time.t,
                position: focus.position,
                target_speed: focus.target_speed,
                current_speed: focus.current_speed,
                modifier: focus.modifiers.current_speed.total(),
                active: !focus.current_speed_skills_active.is_empty(),
            });
        }
        ticks
    };

    // The trace window: from a little before activation to the tail after expiry.
    let first_active = ticks
        .iter()
        .position(|t| t.active)
        .expect("the forced effect never activated");
    let last_active = ticks
        .iter()
        .rposition(|t| t.active)
        .expect("the forced effect never activated");
    assert!(
        last_active + 1 < ticks.len(),
        "the effect was still active on the last tick: nothing to inspect at expiry"
    );
    let from = first_active.saturating_sub(LEAD_IN_TICKS);
    let to = (last_active + TAIL_TICKS).min(ticks.len() - 1);

    eprintln!(
        "effect type {effect_type}, raw modifier {raw_modifier} ({:.2} m/s), base duration {base_duration} ms",
        raw_modifier / 10_000.0
    );
    eprintln!(
        "course {course_distance} m, trigger at {trigger_position} m, seed {seed}, {} ticks total",
        ticks.len()
    );
    eprintln!(
        "effect active on ticks {first_active}..{last_active} (t {:.2}s..{:.2}s)",
        ticks[first_active].time, ticks[last_active].time
    );
    eprintln!();
    eprintln!("tick | time  | pos     | target | current | mod    | true   | d_true | active");
    eprintln!("-----+-------+---------+--------+---------+--------+--------+--------+-------");

    let mut previous: Option<&Tick> = None;
    for sample in &ticks[from..=to] {
        let delta = previous.map_or(0.0, |p| sample.true_speed() - p.true_speed());
        let marker = if sample.tick == first_active {
            " <- activates"
        } else if sample.tick == last_active + 1 {
            " <- expires"
        } else {
            ""
        };
        eprintln!(
            "{:>4} | {:>5.2} | {:>7.1} | {:>6.2} | {:>7.2} | {:>6.2} | {:>6.2} | {:+6.2} | {:<5}{marker}",
            sample.tick,
            sample.time,
            sample.position,
            sample.target_speed,
            sample.current_speed,
            sample.modifier,
            sample.true_speed(),
            delta,
            if sample.active { "yes" } else { "no" },
        );
        previous = Some(sample);
    }

    // A current-speed buff *starts* with an instant step: that is the effect.
    // Type 22 (natural deceleration) must not *end* with one — expiry has to be
    // continuous, with the ordinary deceleration rule taking over from there.
    // Type 21 has no such rule: losing it restores the speed in one step.
    let activation_step = ticks[first_active].true_speed() - ticks[first_active - 1].true_speed();
    let expiry_step = ticks[last_active + 1].true_speed() - ticks[last_active].true_speed();
    let decays_naturally = effect_type == 22;
    eprintln!();
    eprintln!("activation step {activation_step:+.3} m/s (instant by design)");
    eprintln!(
        "expiry step     {expiry_step:+.3} m/s ({})",
        if decays_naturally {
            "must stay within ±0.12: natural deceleration"
        } else {
            "expected to step by the effect value: plain current speed"
        }
    );

    assert!(
        activation_step.abs() > STEP_TOLERANCE,
        "a current-speed effect should boost true velocity on activation, got {activation_step:+.3} m/s"
    );
    if decays_naturally {
        assert!(
            expiry_step.abs() <= STEP_TOLERANCE,
            "true velocity stepped {expiry_step:+.3} m/s at expiry (t {:.2}s, {:.1} m): a current \
             speed effect with natural deceleration must decay, not jump",
            ticks[last_active + 1].time,
            ticks[last_active + 1].position
        );
        eprintln!("ok: the effect boosted instantly and decayed continuously");
    } else {
        assert!(
            expiry_step.abs() > STEP_TOLERANCE,
            "plain current speed should reverse in one step, got {expiry_step:+.3} m/s"
        );
        eprintln!("ok: the effect boosted instantly and reversed in one step, as type 21 does");
    }
}

#[test]
#[ignore = "instrumented trace, not a CI gate — run with --ignored --nocapture"]
fn current_speed_effect_speed_trace() {
    main_trace();
}
