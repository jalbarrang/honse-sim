//! Field-agnostic race-orchestration **support** shared by both engines
//! (ADR-0005).
//!
//! The per-frame field snapshot, the per-runner field view, and the small
//! producer leaf-helpers (side-block / overtake proximity reads, approximate
//! condition reads) are pure mechanics over runner positions — they never ask
//! which paradigm is running. Both the contested module (contested) and
//! the vacuum module (synthetic) reuse them so the snapshot machinery cannot
//! drift between engines; each engine differs only in how it *produces*
//! [`FieldInputs`](crate::runner::physics::FieldInputs) from this support.

use crate::pacing::select_pacer;
use crate::runner::lane::is_overtake_target;
use crate::runner::physics::{FrontBlock, RunnerSnapshot};
use crate::runner::skills::FieldView;
use crate::runner::Runner;
use crate::shared_kernel::ids::RunnerId;
use crate::shared_kernel::language::{strategy_matches, Strategy};
use crate::shared_kernel::rng::Prng;
use crate::skills::condition::dynamic::{ActiveRunner, RunnerSnapshot as DynRunnerSnapshot};
use crate::skills::condition::timers::TimedState;
use crate::skills::effect::SkillTarget;

/// Dense per-runner finishing order, indexed by runner id.
///
/// Runner ids are assigned densely from zero and runners are never removed, so
/// an order lookup is an array index instead of a hash probe. The tick used to
/// rebuild a `HashMap` here and clone it twice per frame, and every field-order
/// read (one per runner per tick, plus the dueling pass) paid for hashing.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OrderMap {
    slots: Vec<Option<i64>>,
}

impl OrderMap {
    /// A fresh, empty map.
    pub fn new() -> Self {
        OrderMap::default()
    }

    /// Drop every entry, keeping the allocation for reuse.
    pub fn clear(&mut self) {
        self.slots.clear();
    }

    /// The order assigned to `id`, if any.
    pub fn get(&self, id: RunnerId) -> Option<i64> {
        self.slots.get(id.0 as usize).copied().flatten()
    }

    /// Assign `order` to `id`, growing the backing store as needed.
    pub fn insert(&mut self, id: RunnerId, order: i64) {
        let slot = id.0 as usize;
        if self.slots.len() <= slot {
            self.slots.resize(slot + 1, None);
        }
        self.slots[slot] = Some(order);
    }

    /// How many runners have an assigned order.
    pub fn len(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    /// Whether no runner has an assigned order.
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }
}

impl FromIterator<(RunnerId, i64)> for OrderMap {
    fn from_iter<T: IntoIterator<Item = (RunnerId, i64)>>(iter: T) -> Self {
        let mut map = OrderMap::new();
        for (id, order) in iter {
            map.insert(id, order);
        }
        map
    }
}

/// A read-only snapshot of the whole field, frozen at the start of a frame.
pub struct FieldSnapshot {
    /// Active (unfinished) runners' frozen per-frame state.
    pub entries: Vec<SnapEntry>,
    /// Current finishing order (1-based), with forced-rank overrides applied.
    pub order: OrderMap,
    /// Previous-frame finishing order.
    pub previous_order: OrderMap,
    /// The selected pacer, if any.
    pub pacer: Option<RunnerId>,
    /// The pacer's current position.
    pub pacer_position: Option<f64>,
    /// The pacer's post-promotion position-keep strategy.
    pub pacer_strategy: Option<Strategy>,
    /// Position of the second-furthest-forward runner.
    pub second_place_position: Option<f64>,
    /// Position of the furthest-forward runner.
    pub leader_position: Option<f64>,
    /// Position of the rearmost active runner. Pairs with `leader_position` to
    /// give the field's current spread, which `distance_diff_rate` normalises
    /// against.
    pub last_position: Option<f64>,
    /// Number of active runners.
    pub num_active: i64,
    /// Total field size (finished + active). Used as `num_umas` for order
    /// conditions so thresholds do not shrink as runners cross the line.
    pub num_total: i64,
}

/// One active runner's frozen per-frame state.
#[derive(Clone, Copy)]
pub struct SnapEntry {
    /// Runner id.
    pub id: RunnerId,
    /// Longitudinal position.
    pub position: f64,
    /// Lateral lane offset.
    pub current_lane: f64,
    /// Current speed.
    pub current_speed: f64,
    /// Target speed.
    pub target_speed: f64,
    /// Whether a runner blocked this one in front last tick.
    pub is_front_blocked: bool,
    /// Immutable running style.
    pub strategy: Strategy,
    /// Whether the runner is rushed.
    pub is_rushed: bool,
    /// Whether the runner is dueling.
    pub is_dueling: bool,
    /// Bitmask of positive self-applied effect types activated so far.
    pub activated_advantage_effect_types: u64,
    /// This runner's current visible distance in metres (20 m base plus any
    /// active vision effect), read by the vision-cone target selector.
    pub visible_distance: f64,
    /// CM/LoH team this runner belongs to, for `AllAllies` targeting.
    pub team: Option<i32>,
    /// Whether this runner has already used a recovery skill, for the
    /// `UsedRecovery` selector.
    pub used_recovery: bool,
    /// This runner's uma id (`100302` → `1003`), matched against `UmaId`'s
    /// `target_details`.
    pub uma_id: i32,
}

/// The aggregate's running pacer + finishing-order state, threaded across frames.
#[derive(Default)]
pub struct FieldOrderTracker {
    /// Current pacer id.
    pub pacer: Option<RunnerId>,
    /// Current pacer position (for the observation view).
    pub pacer_position: Option<f64>,
    /// Current finishing order.
    pub runner_order: OrderMap,
}

impl FieldOrderTracker {
    /// A fresh tracker (no pacer, empty order maps).
    pub fn new() -> Self {
        Self::default()
    }

    /// Reset to the pre-round state.
    pub fn reset(&mut self) {
        self.pacer = None;
        self.pacer_position = None;
        self.runner_order.clear();
    }
}

/// Build the immutable field snapshot for this frame: resolve + apply pacer
/// promotion (mutating one runner's keep-strategy), then freeze every active
/// runner's state and refresh the order maps in `tracker`.
pub fn build_field_snapshot(
    runners: &mut [Runner],
    finished_runners: &[RunnerId],
    tracker: &mut FieldOrderTracker,
) -> FieldSnapshot {
    // Resolve + apply pacer promotion (mutates one runner's keep-strategy).
    let selection = select_pacer(runners, tracker.pacer);
    let mut pacer_strategy = None;
    if let Some(sel) = selection {
        // Direct index: ids are dense, so a runner's id is its slot in the field.
        let slot = sel.runner_id.0 as usize;
        if sel.promote_to_front_runner {
            if let Some(runner) = runners.get_mut(slot) {
                runner.position_keep_strategy = Strategy::FrontRunner;
            }
        }
        tracker.pacer = Some(sel.runner_id);
        if let Some(runner) = runners.get(slot) {
            tracker.pacer_position = Some(runner.position);
            pacer_strategy = Some(runner.position_keep_strategy);
        } else {
            tracker.pacer_position = None;
        }
    } else {
        tracker.pacer = None;
        tracker.pacer_position = None;
    }

    // Finished membership as a dense bitmask. The per-runner test used to be a
    // linear scan of `finished_runners`, which made snapshot building O(n^2) per
    // tick. Runner ids are assigned densely from zero and runners are never
    // removed, so one bit per id is enough for any legal field.
    let mut finished_mask: u64 = 0;
    for id in finished_runners {
        finished_mask |= 1_u64 << id.0;
    }

    let entries: Vec<SnapEntry> = runners
        .iter()
        .filter(|r| finished_mask & (1_u64 << r.id.0) == 0)
        .map(|r| SnapEntry {
            id: r.id,
            position: r.position,
            current_lane: r.current_lane,
            current_speed: r.current_speed,
            target_speed: r.target_speed,
            is_front_blocked: r.front_blocker.is_some(),
            strategy: r.strategy,
            is_rushed: r.is_rushed,
            is_dueling: r.is_dueling,
            activated_advantage_effect_types: r.activated_advantage_effect_types,
            visible_distance: r.visible_distance(),
            team: r.team,
            used_recovery: r.heals_activated_count > 0,
            uma_id: r.uma_id.parse().unwrap_or_default(),
        })
        .collect();

    // Order by position descending, ties by ascending runner id.
    //
    // `sort_unstable_by` with an explicit id tiebreak produces exactly the order
    // the previous stable sort did — `entries` is built in ascending id order,
    // so stability resolved ties to the lower id — without the merge sort's
    // temporary allocation on every tick.
    let mut sorted: Vec<&SnapEntry> = entries.iter().collect();
    sorted.sort_unstable_by(|a, b| {
        b.position
            .partial_cmp(&a.position)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.id.cmp(&b.id))
    });

    let previous_order = std::mem::take(&mut tracker.runner_order);
    let mut order = OrderMap::new();
    // Finished runners hold the top places (in finish order); runners still on
    // course are ranked behind them. Without this, the order map only ranks
    // active runners, so a trailing runner becomes "order 1" the moment the real
    // leaders cross the line — wrongly satisfying in-the-lead skill gates (e.g.
    // an `order==1` unique) at the very end of the race.
    let finished_count = finished_runners.len() as i64;
    for (place, id) in finished_runners.iter().enumerate() {
        order.insert(*id, place as i64 + 1);
    }
    for (i, entry) in sorted.iter().enumerate() {
        order.insert(entry.id, finished_count + i as i64 + 1);
    }
    // Forced-rank overrides.
    for runner in runners.iter() {
        for region in &runner.forced_rank {
            if runner.position >= region.start && runner.position < region.end {
                order.insert(runner.id, region.rank);
                break;
            }
        }
    }
    tracker.runner_order = order.clone();

    let leader_position = sorted.first().map(|e| e.position);
    let second_place_position = sorted.get(1).map(|e| e.position);
    let last_position = sorted.last().map(|e| e.position);

    let num_active = entries.len() as i64;
    FieldSnapshot {
        num_active,
        num_total: finished_count + num_active,
        entries,
        order,
        previous_order,
        pacer: tracker.pacer,
        pacer_position: tracker.pacer_position,
        pacer_strategy,
        second_place_position,
        leader_position,
        last_position,
    }
}

/// Project the frozen snapshot into the proximity-snapshot list the step's
/// lane-movement / side-block reads consume.
pub fn proximity_snapshots(snapshot: &FieldSnapshot) -> Vec<RunnerSnapshot> {
    snapshot
        .entries
        .iter()
        .map(|e| RunnerSnapshot {
            id: e.id,
            position: e.position,
            current_lane: e.current_lane,
            current_speed: e.current_speed,
            target_speed: e.target_speed,
            is_front_blocked: e.is_front_blocked,
        })
        .collect()
}

/// Build the per-runner [`FieldView`] from the frozen snapshot.
///
/// Convenience wrapper over [`refill_field_view`] for callers with no view to
/// reuse. The engines keep one view per runner and refill it, because this
/// projection is built once per runner per tick and allocating its two series
/// every time is O(n^2) allocations per tick.
pub fn build_field_view(self_id: RunnerId, snapshot: &FieldSnapshot) -> FieldView {
    let mut view = FieldView::default();
    refill_field_view(&mut view, self_id, snapshot);
    view
}

/// Fill `view` for `self_id` from the frozen snapshot, reusing its allocations.
///
/// Produces exactly the values [`build_field_view`] does; only the storage is
/// reused. `clear` + `extend` keeps the backing capacity, so a steady-state tick
/// performs no allocation here.
pub fn refill_field_view(view: &mut FieldView, self_id: RunnerId, snapshot: &FieldSnapshot) {
    view.self_order = snapshot.order.get(self_id);
    view.self_previous_order = snapshot.previous_order.get(self_id);
    view.num_umas = snapshot.num_total;
    view.leader_position = snapshot.leader_position;
    view.last_position = snapshot.last_position;

    view.other_snapshots.clear();
    view.other_snapshots.extend(
        snapshot
            .entries
            .iter()
            .filter(|e| e.id != self_id)
            .map(|e| DynRunnerSnapshot {
                position: e.position,
                current_lane: e.current_lane,
                current_speed: e.current_speed,
            }),
    );

    view.active_runners.clear();
    view.active_runners
        .extend(snapshot.entries.iter().map(|e| ActiveRunner {
            is_self: e.id == self_id,
            position: e.position,
            strategy: e.strategy,
            is_rushed: e.is_rushed,
            is_dueling: e.is_dueling,
            activated_advantage_effect_types: e.activated_advantage_effect_types,
        }));
}

/// How far a uma can see, in metres, before vision skills move it.
///
/// docs/race-mechanics/chapters/07-lane.md § Vision: "Visible distance starts at
/// 20 m and is only modified by skills". This is the base; the live value is
/// [`Runner::visible_distance`](crate::runner::Runner::visible_distance), which
/// adds every active vision effect (type 8) on the runner.
pub const VISIBLE_DISTANCE_METERS: f64 = 20.0;

/// Lane reach of the vision cone at the far edge, in horse lanes.
const VISIBLE_LANE_REACH: f64 = 11.5;

/// Whether a runner `gap` metres ahead and `lane_gap` metres off the caster's
/// lane sits inside its vision cone (docs/race-mechanics/chapters/07-lane.md §
/// Vision):
///
/// ```text
/// DistanceGap <= VisibleDistance
/// abs(LaneGap)  <= ((DistanceGap / VisibleDistance) * 11.5 HL + 2 HL) / 2
/// ```
///
/// Ahead-only: the cone widens from 1 horse lane at the caster to 6.75 at 20 m,
/// which is how the engine already reads visibility for the `visiblehorse`
/// condition — the transcribed lane test alone would also admit a hair-thin lobe
/// behind the caster, which the cone does not have.
pub fn in_vision_cone(gap: f64, lane_gap: f64, horse_lane: f64, visible_distance: f64) -> bool {
    if visible_distance <= 0.0 || !(0.0..=visible_distance).contains(&gap) {
        return false;
    }
    let half_width = ((gap / visible_distance) * VISIBLE_LANE_REACH + 2.0) / 2.0 * horse_lane;
    lane_gap.abs() <= half_width
}

/// Resolve the target runner ids for an external debuff emitted by `source_id`,
/// reading the frozen field snapshot. The caster is never a target, and finished
/// runners (absent from `entries`) are never hit.
///
/// Only the targets reachable by the self-activation routing path are modeled:
/// `EnemyStrategy` (the Hesitant family) and `KakariStrategy` (the Frenzied
/// family) both match opponents of the derived running style; `All`, the vision
/// cone behind `InFov` (the gaze family), the position-relative
/// `AheadOfSelf`/`BehindSelf`, the kakari (rushed) pairs, `UsedRecovery`, and
/// `AllAllies` (teammates).
///
/// `UmaId` and `AheadOfPosition` read their value from `target_details` — the
/// uma the effect names, and the placing it looks ahead of. An effect that says
/// `UmaId` without a value is a no-op rather than a guess.
pub fn resolve_debuff_targets(
    snapshot: &FieldSnapshot,
    source_id: RunnerId,
    target: SkillTarget,
    target_strategy: Option<Strategy>,
    target_details: Option<i32>,
    horse_lane: f64,
) -> Vec<RunnerId> {
    let source = snapshot.entries.iter().find(|e| e.id == source_id);
    let source_pos = source.map(|e| e.position);
    let source_lane = source.map(|e| e.current_lane);
    let source_vision = source.map(|e| e.visible_distance);
    let source_team = source.and_then(|e| e.team);
    snapshot
        .entries
        .iter()
        .filter(|e| e.id != source_id)
        .filter(|e| match target {
            SkillTarget::EnemyStrategy | SkillTarget::KakariStrategy => {
                target_strategy.is_some_and(|s| strategy_matches(e.strategy, s))
            }
            SkillTarget::All => true,
            // Teammates only. The caster is already excluded above; the data
            // pairs every ally effect with the caster's own, so "all your
            // teammates" never includes the caster itself.
            SkillTarget::AllAllies => source_team.is_some() && e.team == source_team,
            // Field of view (target 4) is the gaze family: 八方にらみ and the
            // 威圧感 pair, whose in-game text is "all enemies in your field of
            // view". It is the vision cone, not "whoever is ahead".
            SkillTarget::InFov => match (source_pos, source_lane, source_vision) {
                (Some(position), Some(lane), Some(vision)) => in_vision_cone(
                    e.position - position,
                    e.current_lane - lane,
                    horse_lane,
                    vision,
                ),
                _ => false,
            },
            SkillTarget::AheadOfSelf => source_pos.is_some_and(|p| e.position > p),
            SkillTarget::BehindSelf => source_pos.is_some_and(|p| e.position < p),
            // The kakari (temptation) pairs: the Trick family, whose in-game
            // text is "girls ahead/behind you that are distracted". Distracted
            // is the rushed state (mechanics § Temptation).
            SkillTarget::KakariAhead => e.is_rushed && source_pos.is_some_and(|p| e.position > p),
            SkillTarget::KakariBehind => e.is_rushed && source_pos.is_some_and(|p| e.position < p),
            // "If an enemy character uses a recovery skill": whoever has healed
            // this race, whoever that is.
            SkillTarget::UsedRecovery => e.used_recovery,
            // The uma the effect names (`skill_data.target_value` holds the uma
            // id, e.g. 1002 for Silence Suzuka).
            SkillTarget::UmaId => target_details.is_some_and(|id| e.uma_id == id),
            // Ahead of a placing: the value names the placing, so position N-1
            // and up are ahead of it. Ever Supreme's "first four girls" carries 5.
            SkillTarget::AheadOfPosition => target_details.is_some_and(|placing| {
                snapshot
                    .order
                    .get(e.id)
                    .is_some_and(|order| order < i64::from(placing))
            }),
            _ => false,
        })
        .map(|e| e.id)
        .collect()
}

/// Front blocking reach in meters (mechanics § Front Blocking).
const FRONT_BLOCK_DISTANCE: f64 = 2.0;
/// Side blocking reach in meters either way (mechanics § Side Blocking).
const SIDE_BLOCK_DISTANCE: f64 = 1.05;

/// The runner blocking `runner` in front (mechanics § Front Blocking): under
/// 2 m ahead, within 0.75 horse lane when touching narrowing to 0.3 at the
/// limit. The closest one wins.
pub fn front_blocking_runner(
    runner: &Runner,
    snapshots: &[RunnerSnapshot],
    horse_lane: f64,
) -> Option<FrontBlock> {
    front_block_at(
        runner.id,
        runner.position,
        runner.current_lane,
        snapshots,
        horse_lane,
    )
}

fn front_block_at(
    id: RunnerId,
    position: f64,
    lane: f64,
    snapshots: &[RunnerSnapshot],
    horse_lane: f64,
) -> Option<FrontBlock> {
    snapshots
        .iter()
        .filter(|snapshot| snapshot.id != id)
        .filter_map(|snapshot| {
            let distance_gap = snapshot.position - position;
            if distance_gap <= 0.0 || distance_gap >= FRONT_BLOCK_DISTANCE {
                return None;
            }
            let lane_reach = (1.0 - 0.6 * distance_gap / FRONT_BLOCK_DISTANCE) * 0.75 * horse_lane;
            let lane_gap = (snapshot.current_lane - lane).abs();
            (lane_gap <= lane_reach).then_some(FrontBlock {
                id: snapshot.id,
                distance_gap,
                speed: snapshot.current_speed,
            })
        })
        .min_by(|a, b| a.distance_gap.total_cmp(&b.distance_gap))
}

/// Whether another runner sits beside `runner` (mechanics § Side Blocking):
/// within 1.05 m ahead or behind and under two horse lanes across.
pub fn has_side_blocking_runner(
    runner: &Runner,
    snapshots: &[RunnerSnapshot],
    horse_lane: f64,
) -> bool {
    snapshots.iter().any(|snapshot| {
        snapshot.id != runner.id
            && (snapshot.position - runner.position).abs() < SIDE_BLOCK_DISTANCE
            && (snapshot.current_lane - runner.current_lane).abs() < 2.0 * horse_lane
    })
}

/// Who is chasing whom this tick, as bitmasks over runner ids.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OvertakeTargeting {
    /// Runners that are an overtake target of someone.
    pub targeted: u64,
    /// Runners that have at least one overtake target.
    pub targeting: u64,
}

/// Resolve every runner's overtake targets (mechanics § Overtake Targets) from
/// the frozen field.
pub fn overtake_targeting(snapshots: &[RunnerSnapshot], horse_lane: f64) -> OvertakeTargeting {
    let mut result = OvertakeTargeting::default();
    for chaser in snapshots {
        let front_blocker = front_block_at(
            chaser.id,
            chaser.position,
            chaser.current_lane,
            snapshots,
            horse_lane,
        )
        .map(|block| block.id);
        for other in snapshots {
            if other.id != chaser.id && is_overtake_target(chaser, front_blocker, other, horse_lane)
            {
                result.targeted |= 1_u64 << other.id.0;
                result.targeting |= 1_u64 << chaser.id.0;
            }
        }
    }
    result
}

/// `(meters, horse lanes)` window of `behind_near_lane_time` and
/// `infront_near_lane_time`.
const NEAR_LANE_WINDOW: (f64, f64) = (2.5, 1.0);
/// The wider window of `behind_near_lane_time_set1`.
const NEAR_LANE_SET1_WINDOW: (f64, f64) = (5.0, 2.7);

/// Fold this tick's field into the runner's [`ConditionTimers`].
///
/// Blocking reuses what the step already resolved, so a "blocked for 2 s" skill
/// and the lane movement agree on who is blocked. The near-lane checks look only
/// at the runner exactly one place away, and restart when the runner's own
/// placement changes (mechanics § Conditions).
///
/// [`ConditionTimers`]: crate::skills::condition::timers::ConditionTimers
pub fn observe_condition_timers(
    runner: &mut Runner,
    snapshot: &FieldSnapshot,
    targeting: OvertakeTargeting,
    blocked_front: bool,
    blocked_side: bool,
    horse_lane: f64,
    dt: f64,
) {
    let bit = 1_u64 << runner.id.0;
    let order = snapshot.order.get(runner.id);
    let previous_order = snapshot.previous_order.get(runner.id);
    let (position, lane) = (runner.position, runner.current_lane);

    let near = |place_offset: i64, (max_distance, max_lanes): (f64, f64)| {
        order.is_some_and(|order| {
            snapshot.entries.iter().any(|entry| {
                entry.id != runner.id
                    && snapshot.order.get(entry.id) == Some(order + place_offset)
                    && (entry.position - position).abs() < max_distance
                    && (entry.current_lane - lane).abs() < max_lanes * horse_lane
            })
        })
    };
    let near_infront = near(-1, NEAR_LANE_WINDOW);
    let near_behind = near(1, NEAR_LANE_WINDOW);
    let near_behind_set1 = near(1, NEAR_LANE_SET1_WINDOW);

    let timers = &mut runner.condition_timers;
    if previous_order.is_some() && order != previous_order {
        timers.restart(TimedState::NearInfront);
        timers.restart(TimedState::NearBehind);
        timers.restart(TimedState::NearBehindSet1);
    }
    if matches!((order, previous_order), (Some(now), Some(before)) if now < before) {
        timers.restart(TimedState::HasOvertakeTarget);
    }
    for (state, held) in [
        (TimedState::BlockedFront, blocked_front),
        (TimedState::BlockedSide, blocked_side),
        (TimedState::BlockedAll, blocked_front && blocked_side),
        (TimedState::IsOvertakeTarget, targeting.targeted & bit != 0),
        (
            TimedState::HasOvertakeTarget,
            targeting.targeting & bit != 0,
        ),
        (TimedState::NearInfront, near_infront),
        (TimedState::NearBehind, near_behind),
        (TimedState::NearBehindSet1, near_behind_set1),
    ] {
        timers.observe(state, held, dt);
    }
}

/// Whether `runner` is overtaking another runner (pushes the target lane out).
/// A contested-field producer reads this from the live proximity snapshot.
pub fn is_overtaking_runner(
    runner: &Runner,
    snapshots: &[RunnerSnapshot],
    horse_lane: f64,
) -> bool {
    let lane_threshold = horse_lane * 2.0;
    snapshots.iter().any(|snapshot| {
        if snapshot.id == runner.id {
            return false;
        }
        let is_faster = runner.current_speed > snapshot.current_speed;
        let distance_gap = (snapshot.position - runner.position).abs();
        let lane_delta = (snapshot.current_lane - runner.current_lane).abs();
        is_faster && distance_gap <= 5.0 && lane_delta <= lane_threshold
    })
}

/// Read an approximate-condition value, falling back to its start value when
/// not yet ticked. A synthetic-field producer reads side-block / overtake from
/// these instead of a live field.
pub fn condition_value(runner: &Runner, name: &str) -> i32 {
    if let Some(value) = runner.condition_values.get(name) {
        return *value;
    }
    runner
        .conditions
        .get(name)
        .map_or(0, |condition| condition.value_on_start())
}

/// Assign one gate per runner for a round.
///
/// A runner with a fixed gate keeps it. The remaining gates are dealt to the
/// remaining runners by a Fisher-Yates shuffle over `rng`, so an all-free field
/// consumes exactly the draws it always did and a fully pinned field consumes
/// none. `gate_count` may exceed the field (the vacuum engine always deals
/// from nine); a fixed gate outside `0..gate_count` or claimed twice is a
/// caller bug and is honored as given.
pub fn assign_gates(fixed: &[Option<i64>], gate_count: usize, rng: &mut dyn Prng) -> Vec<i64> {
    let mut free_gates: Vec<i64> = (0..gate_count as i64)
        .filter(|gate| !fixed.contains(&Some(*gate)))
        .collect();
    for i in (1..free_gates.len()).rev() {
        let j = rng.uniform(i as u32 + 1) as usize;
        free_gates.swap(i, j);
    }
    let mut free_gates = free_gates.into_iter();
    fixed
        .iter()
        .map(|slot| slot.or_else(|| free_gates.next()).unwrap_or(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::test_support::test_runner;

    fn entry(id: u32, position: f64, strategy: Strategy) -> SnapEntry {
        SnapEntry {
            id: RunnerId(id),
            position,
            current_lane: 0.0,
            current_speed: 20.0,
            target_speed: 20.0,
            is_front_blocked: false,
            strategy,
            is_rushed: false,
            is_dueling: false,
            activated_advantage_effect_types: 0,
            visible_distance: VISIBLE_DISTANCE_METERS,
            team: None,
            used_recovery: false,
            uma_id: 0,
        }
    }

    /// Course horse lane width used by the geometric selectors.
    const HORSE_LANE: f64 = 1.5;

    /// Selector-only shim over [`super::resolve_debuff_targets`]: these tests ask
    /// which runners a selector picks, not how a lane width or a selector value
    /// was supplied, so both stay at their defaults here. Tests that exercise
    /// either call the real function.
    fn resolve_debuff_targets(
        snapshot: &FieldSnapshot,
        source_id: RunnerId,
        target: SkillTarget,
        target_strategy: Option<Strategy>,
        horse_lane: f64,
    ) -> Vec<RunnerId> {
        super::resolve_debuff_targets(
            snapshot,
            source_id,
            target,
            target_strategy,
            None,
            horse_lane,
        )
    }

    fn snapshot(entries: Vec<SnapEntry>) -> FieldSnapshot {
        FieldSnapshot {
            num_total: entries.len() as i64,
            num_active: entries.len() as i64,
            entries,
            order: OrderMap::new(),
            previous_order: OrderMap::new(),
            pacer: None,
            pacer_position: None,
            pacer_strategy: None,
            second_place_position: None,
            leader_position: None,
            last_position: None,
        }
    }

    fn ids(mut v: Vec<RunnerId>) -> Vec<RunnerId> {
        v.sort_by_key(|r| r.0);
        v
    }

    #[test]
    fn enemy_strategy_targets_matching_others_only() {
        // R0 = caster (Late Surger), R1/R2 front runners, R3 pace chaser.
        let snap = snapshot(vec![
            entry(0, 100.0, Strategy::LateSurger),
            entry(1, 120.0, Strategy::FrontRunner),
            entry(2, 80.0, Strategy::Runaway), // Runaway counts as nige (front)
            entry(3, 90.0, Strategy::PaceChaser),
        ]);
        let got = resolve_debuff_targets(
            &snap,
            RunnerId(0),
            SkillTarget::EnemyStrategy,
            Some(Strategy::FrontRunner),
            HORSE_LANE,
        );
        assert_eq!(ids(got), vec![RunnerId(1), RunnerId(2)]);
    }

    #[test]
    fn enemy_strategy_excludes_self_even_if_same_style() {
        // A front runner casting a nige-targeting debuff hits the *other* front
        // runner, never itself.
        let snap = snapshot(vec![
            entry(0, 100.0, Strategy::FrontRunner),
            entry(1, 120.0, Strategy::FrontRunner),
            entry(2, 90.0, Strategy::PaceChaser),
        ]);
        let got = resolve_debuff_targets(
            &snap,
            RunnerId(0),
            SkillTarget::EnemyStrategy,
            Some(Strategy::FrontRunner),
            HORSE_LANE,
        );
        assert_eq!(got, vec![RunnerId(1)]);
    }

    #[test]
    fn enemy_strategy_without_derived_strategy_hits_nobody() {
        let snap = snapshot(vec![
            entry(0, 100.0, Strategy::LateSurger),
            entry(1, 120.0, Strategy::FrontRunner),
        ]);
        let got = resolve_debuff_targets(
            &snap,
            RunnerId(0),
            SkillTarget::EnemyStrategy,
            None,
            HORSE_LANE,
        );
        assert!(got.is_empty());
    }

    #[test]
    fn all_and_position_relative_targets() {
        let snap = snapshot(vec![
            entry(0, 100.0, Strategy::PaceChaser),  // caster
            entry(1, 120.0, Strategy::FrontRunner), // ahead
            entry(2, 80.0, Strategy::LateSurger),   // behind
        ]);
        assert_eq!(
            ids(resolve_debuff_targets(
                &snap,
                RunnerId(0),
                SkillTarget::All,
                None,
                HORSE_LANE
            )),
            vec![RunnerId(1), RunnerId(2)]
        );
        assert_eq!(
            resolve_debuff_targets(
                &snap,
                RunnerId(0),
                SkillTarget::AheadOfSelf,
                None,
                HORSE_LANE
            ),
            vec![RunnerId(1)]
        );
        assert_eq!(
            resolve_debuff_targets(&snap, RunnerId(0), SkillTarget::InFov, None, HORSE_LANE),
            vec![RunnerId(1)]
        );
        assert_eq!(
            resolve_debuff_targets(
                &snap,
                RunnerId(0),
                SkillTarget::BehindSelf,
                None,
                HORSE_LANE
            ),
            vec![RunnerId(2)]
        );
    }

    #[test]
    fn the_vision_cone_widens_with_distance_and_stops_at_twenty_metres() {
        // docs/race-mechanics/chapters/07-lane.md § Vision: 1 horse lane wide at
        // the caster, 6.75 at the 20 m edge. Horse lane = 1.5 m here.
        let base = VISIBLE_DISTANCE_METERS;
        assert!(in_vision_cone(0.0, 1.4, HORSE_LANE, base));
        assert!(!in_vision_cone(0.0, 1.6, HORSE_LANE, base));
        // 10 m out the window is 3.875 HL ≈ 5.81 m wide each side.
        assert!(in_vision_cone(10.0, 5.8, HORSE_LANE, base));
        assert!(!in_vision_cone(10.0, 6.0, HORSE_LANE, base));
        // The edge itself is in view; past it nothing is.
        assert!(in_vision_cone(20.0, 10.1, HORSE_LANE, base));
        assert!(!in_vision_cone(20.01, 0.0, HORSE_LANE, base));
        // Nothing behind the caster is.
        assert!(!in_vision_cone(-0.5, 0.0, HORSE_LANE, base));
    }

    #[test]
    fn a_widened_view_reaches_further_and_a_narrowing_one_shorter() {
        // Clairvoyance adds 15 m; Illusionist takes 10 m off.
        let widened = VISIBLE_DISTANCE_METERS + 15.0;
        let narrowed = VISIBLE_DISTANCE_METERS - 10.0;
        assert!(in_vision_cone(30.0, 0.0, HORSE_LANE, widened));
        assert!(!in_vision_cone(
            30.0,
            0.0,
            HORSE_LANE,
            VISIBLE_DISTANCE_METERS
        ));
        assert!(!in_vision_cone(15.0, 0.0, HORSE_LANE, narrowed));
        assert!(in_vision_cone(9.0, 0.0, HORSE_LANE, narrowed));
        // A view narrowed to nothing sees nothing, however close the target.
        assert!(!in_vision_cone(0.0, 0.0, HORSE_LANE, 0.0));
    }

    #[test]
    fn in_fov_hits_only_the_runners_inside_the_cone() {
        let mut caster = entry(0, 100.0, Strategy::EndCloser);
        caster.current_lane = 0.0;
        let mut near = entry(1, 112.0, Strategy::FrontRunner);
        near.current_lane = 1.0; // 12 m ahead, alongside: in view
        let mut far = entry(2, 140.0, Strategy::FrontRunner);
        far.current_lane = 0.0; // 40 m ahead: past the 20 m edge
        let mut wide = entry(3, 110.0, Strategy::FrontRunner);
        wide.current_lane = 8.0; // 10 m ahead but 8 m across: outside the cone
        let mut behind = entry(4, 92.0, Strategy::FrontRunner);
        behind.current_lane = 0.0; // directly behind: not in view

        let snap = snapshot(vec![caster, near, far, wide, behind]);
        let got = resolve_debuff_targets(&snap, RunnerId(0), SkillTarget::InFov, None, HORSE_LANE);
        assert_eq!(got, vec![RunnerId(1)]);
    }

    #[test]
    fn a_widened_view_catches_a_runner_outside_the_base_cone() {
        // 25 m ahead is out of view at the 20 m base and in view at 30 m, which
        // is what a +10 m vision skill buys the caster.
        let mut caster = entry(0, 100.0, Strategy::EndCloser);
        caster.visible_distance = 30.0;
        let mut rival = entry(1, 125.0, Strategy::FrontRunner);
        rival.current_lane = 2.0;

        let snap = snapshot(vec![caster, rival]);
        assert_eq!(
            resolve_debuff_targets(&snap, RunnerId(0), SkillTarget::InFov, None, HORSE_LANE),
            vec![RunnerId(1)]
        );

        // Same geometry with the base view: nothing is in sight.
        let mut plain = entry(0, 100.0, Strategy::EndCloser);
        plain.visible_distance = VISIBLE_DISTANCE_METERS;
        let mut rival = entry(1, 125.0, Strategy::FrontRunner);
        rival.current_lane = 2.0;
        let snap = snapshot(vec![plain, rival]);
        assert!(
            resolve_debuff_targets(&snap, RunnerId(0), SkillTarget::InFov, None, HORSE_LANE)
                .is_empty()
        );
    }

    #[test]
    fn all_allies_targets_teammates_only() {
        let mut caster = entry(0, 100.0, Strategy::LateSurger);
        caster.team = Some(1);
        let mut teammate = entry(1, 120.0, Strategy::FrontRunner);
        teammate.team = Some(1);
        let mut opponent = entry(2, 110.0, Strategy::FrontRunner);
        opponent.team = Some(2);
        let teamless = entry(3, 105.0, Strategy::PaceChaser);

        let snap = snapshot(vec![caster, teammate, opponent, teamless]);
        assert_eq!(
            resolve_debuff_targets(&snap, RunnerId(0), SkillTarget::AllAllies, None, HORSE_LANE),
            vec![RunnerId(1)]
        );
    }

    #[test]
    fn the_kakari_pairs_need_a_rushed_target_on_their_side() {
        let mut ahead_rushed = entry(1, 120.0, Strategy::FrontRunner);
        ahead_rushed.is_rushed = true;
        let ahead_calm = entry(2, 118.0, Strategy::FrontRunner);
        let mut behind_rushed = entry(3, 80.0, Strategy::PaceChaser);
        behind_rushed.is_rushed = true;
        let behind_calm = entry(4, 82.0, Strategy::PaceChaser);
        let snap = snapshot(vec![
            entry(0, 100.0, Strategy::LateSurger),
            ahead_rushed,
            ahead_calm,
            behind_rushed,
            behind_calm,
        ]);

        assert_eq!(
            resolve_debuff_targets(
                &snap,
                RunnerId(0),
                SkillTarget::KakariAhead,
                None,
                HORSE_LANE
            ),
            vec![RunnerId(1)]
        );
        assert_eq!(
            resolve_debuff_targets(
                &snap,
                RunnerId(0),
                SkillTarget::KakariBehind,
                None,
                HORSE_LANE
            ),
            vec![RunnerId(3)]
        );
    }

    #[test]
    fn used_recovery_targets_whoever_has_healed() {
        let healer = entry(1, 120.0, Strategy::FrontRunner);
        let mut healed = healer;
        healed.used_recovery = true;
        let snap = snapshot(vec![
            entry(0, 100.0, Strategy::LateSurger),
            healed,
            entry(2, 90.0, Strategy::PaceChaser),
        ]);

        assert_eq!(
            resolve_debuff_targets(
                &snap,
                RunnerId(0),
                SkillTarget::UsedRecovery,
                None,
                HORSE_LANE
            ),
            vec![RunnerId(1)]
        );
    }

    #[test]
    fn uma_id_targets_the_runner_it_names() {
        // `target_details` is the uma id (`skill_data.target_value`), e.g. 1002
        // for Silence Suzuka.
        let mut named = entry(1, 120.0, Strategy::FrontRunner);
        named.uma_id = 1002;
        let other = entry(2, 110.0, Strategy::FrontRunner);
        let snap = snapshot(vec![entry(0, 100.0, Strategy::LateSurger), named, other]);

        assert_eq!(
            super::resolve_debuff_targets(
                &snap,
                RunnerId(0),
                SkillTarget::UmaId,
                None,
                Some(1002),
                HORSE_LANE
            ),
            vec![RunnerId(1)]
        );
        // Without the selector value the effect lands on nobody rather than on a
        // guess.
        assert!(super::resolve_debuff_targets(
            &snap,
            RunnerId(0),
            SkillTarget::UmaId,
            None,
            None,
            HORSE_LANE
        )
        .is_empty());
    }

    #[test]
    fn ahead_of_position_targets_the_placings_inside_it() {
        // Ever Supreme carries 5 and its text is "the first four girls": ahead of
        // the fifth placing means orders 1..=4.
        let mut snap = snapshot(vec![
            entry(0, 100.0, Strategy::LateSurger),
            entry(1, 130.0, Strategy::FrontRunner),
            entry(2, 120.0, Strategy::PaceChaser),
            entry(3, 110.0, Strategy::PaceChaser),
            entry(4, 95.0, Strategy::EndCloser),
        ]);
        for (id, order) in [(1u32, 1i64), (2, 2), (3, 4), (4, 5)] {
            snap.order.insert(RunnerId(id), order);
        }

        assert_eq!(
            ids(super::resolve_debuff_targets(
                &snap,
                RunnerId(0),
                SkillTarget::AheadOfPosition,
                None,
                Some(5),
                HORSE_LANE
            )),
            vec![RunnerId(1), RunnerId(2), RunnerId(3)]
        );
    }

    #[test]
    fn assign_gates_keeps_fixed_gates_and_deals_the_rest() {
        use crate::shared_kernel::rng::Xoshiro256StarStar;
        let fixed = [None, Some(0), None, Some(2)];
        let mut rng = Xoshiro256StarStar::from_u64_seed(1);
        let gates = assign_gates(&fixed, 4, &mut rng);
        assert_eq!(gates[1], 0);
        assert_eq!(gates[3], 2);
        let mut free = vec![gates[0], gates[2]];
        free.sort_unstable();
        assert_eq!(free, vec![1, 3]);
    }

    #[test]
    fn assign_gates_without_fixed_gates_is_a_permutation() {
        use crate::shared_kernel::rng::Xoshiro256StarStar;
        let mut rng = Xoshiro256StarStar::from_u64_seed(7);
        let mut gates = assign_gates(&[None; 9], 9, &mut rng);
        gates.sort_unstable();
        assert_eq!(gates, (0..9).collect::<Vec<i64>>());
    }

    fn field(places: &[(u32, f64, f64)], previous: &[(u32, i64)]) -> FieldSnapshot {
        let mut snap = snapshot(
            places
                .iter()
                .map(|&(id, position, _)| entry(id, position, Strategy::PaceChaser))
                .collect(),
        );
        for (slot, &(id, _, lane)) in places.iter().enumerate() {
            snap.entries[slot].current_lane = lane;
            snap.order.insert(RunnerId(id), slot as i64 + 1);
        }
        snap.previous_order = previous
            .iter()
            .map(|&(id, order)| (RunnerId(id), order))
            .collect();
        snap
    }

    fn observe(runner: &mut Runner, snap: &FieldSnapshot, targeting: OvertakeTargeting) {
        observe_condition_timers(runner, snap, targeting, false, false, HORSE_LANE, 1.0);
    }

    #[test]
    fn near_lane_timers_restart_when_the_runner_changes_place() {
        let mut runner = test_runner(0, Strategy::PaceChaser);
        runner.position = 100.0;
        // Runner 1 sits 2 m back in the same lane.
        let second = field(
            &[(9, 150.0, 0.0), (0, 100.0, 0.0), (1, 98.0, 0.0)],
            &[(0, 2)],
        );
        for _ in 0..4 {
            observe(&mut runner, &second, OvertakeTargeting::default());
        }
        let held = |runner: &Runner, state| runner.condition_timers.seconds_held(state);
        assert_eq!(held(&runner, TimedState::NearBehind), 3.0);
        assert_eq!(held(&runner, TimedState::NearInfront), 0.0);

        let gained = field(&[(0, 100.0, 0.0), (1, 98.0, 0.0)], &[(0, 2)]);
        observe(&mut runner, &gained, OvertakeTargeting::default());
        assert_eq!(held(&runner, TimedState::NearBehind), 0.0);
    }

    #[test]
    fn near_lane_checks_only_the_runner_one_place_away() {
        let mut runner = test_runner(0, Strategy::PaceChaser);
        runner.position = 100.0;
        // Next in order is wide (3 lanes); the one behind them is in lane.
        let snap = field(
            &[(0, 100.0, 0.0), (1, 99.0, 3.0 * HORSE_LANE), (2, 98.0, 0.0)],
            &[(0, 1)],
        );
        for _ in 0..3 {
            observe(&mut runner, &snap, OvertakeTargeting::default());
        }
        let timers = runner.condition_timers;
        assert_eq!(timers.seconds_held(TimedState::NearBehind), 0.0);
        assert_eq!(timers.seconds_held(TimedState::NearBehindSet1), 0.0);

        // 4 m and 2 lanes back is outside the plain window, inside `_set1`.
        let wide = field(&[(0, 100.0, 0.0), (1, 96.0, 2.0 * HORSE_LANE)], &[(0, 1)]);
        for _ in 0..3 {
            observe(&mut runner, &wide, OvertakeTargeting::default());
        }
        let timers = runner.condition_timers;
        assert_eq!(timers.seconds_held(TimedState::NearBehind), 0.0);
        assert_eq!(timers.seconds_held(TimedState::NearBehindSet1), 2.0);
    }

    #[test]
    fn overtake_timers_separate_the_chaser_from_the_target() {
        let mut ahead = entry(0, 105.0, Strategy::PaceChaser);
        ahead.current_speed = 19.0;
        ahead.target_speed = 19.0;
        let mut snap = snapshot(vec![ahead, entry(1, 100.0, Strategy::PaceChaser)]);
        let targeting = overtake_targeting(&proximity_snapshots(&snap), HORSE_LANE);
        assert_eq!((targeting.targeted, targeting.targeting), (0b01, 0b10));

        let mut chaser = test_runner(1, Strategy::PaceChaser);
        chaser.position = 100.0;
        snap.order.insert(RunnerId(1), 3);
        snap.previous_order.insert(RunnerId(1), 3);
        for _ in 0..3 {
            observe(&mut chaser, &snap, targeting);
        }
        let held = |runner: &Runner, state| runner.condition_timers.seconds_held(state);
        assert_eq!(held(&chaser, TimedState::HasOvertakeTarget), 2.0);
        assert_eq!(held(&chaser, TimedState::IsOvertakeTarget), 0.0);

        // Gaining a place ends "no order up".
        snap.order.insert(RunnerId(1), 2);
        observe(&mut chaser, &snap, targeting);
        assert_eq!(held(&chaser, TimedState::HasOvertakeTarget), 0.0);
    }
}
