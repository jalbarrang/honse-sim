# Triage Ledger

Local dispositions for race mechanics: where this engine deliberately reads the
vendored reference one way, where it knowingly departs from it, and what is still
open.

The reference lives in `docs/race-mechanics/` (`GLOBAL.md` is the lookup spec,
`chapters/` is generated from `archive/race-mechanics.md` by `split_guide.py`).
That tree is upstream and gets re-synced wholesale, so a project decision written
there does not survive. Decisions live here instead — this file is outside
`race-mechanics/` on purpose.

One entry per mechanic. Keep the evidence with the entry: the code path, the
harness or test that pins it, and the measured number when there is one.

## Speed contributions and the blocking gap as telemetry

**Status:** settled.

**Reference:** § Speed — Target Speed lists the terms that move a runner's target
speed away from `BaseTargetSpeed`; § Blocking gives the cap a blocked runner is
held to.

**Disposition:** the engine already computes `SpeedContributions` (position keep,
downhill, dueling, spot struggle) every tick and already stores the blocking
`FrontBlock`. Both now reach the focus telemetry as per-tick f32 channels
(`positionKeepSpeed`, `downhillSpeed`, `duelingSpeed`, `spotStruggleSpeed`,
`frontBlockGap`), and `RunnerObservation` gained `speed_contributions()` and
`front_block_gap()` for the collector to read. The block gap is stored next to
`front_blocker` because the cap needs the gap, not just the id.

**Why:** a mechanics page that shows why target speed differs from the coefficient
needs the split, not the sum; a blocking topic needs when and for how long, not a
formula with a slider.

**Evidence:** `tests/typed-read-model-series.test.ts` pins the five channels as
`Float32Array` of the trace's length and rejects a non-finite gap;
`cargo test -p honse-sim-wasm --test capture_accuracy -- --ignored` scores the 54
captured races against `baseline.json` unchanged, which is the check that this is
telemetry only. The shared version moved 0.38.0 → 0.39.0 for the contract change
and `pkg/` is rebuilt.

## Current speed with natural deceleration (effect type 22)

**Status:** settled.

**Reference:** § Skills — Current Speed With Natural Deceleration. The effect is
two parts: a current-speed modifier for its duration, then, once it expires, a
one-time modifier of equal magnitude applied to current speed.

**Disposition:** on expiry the modifier moves into the runner's own
`current_speed` (`cleanup_expired_self_skills` and
`cleanup_expired_targeted_skills` in `honse-sim/src/primitives/runner/skills.rs`).
True velocity — `current_speed + modifiers.current_speed` — is therefore
continuous across expiry, and the ordinary deceleration rule takes over
(`current_speed > target_speed` selects phase deceleration in `apply_forces`). A
runner still accelerating toward a target it has not reached yet feels nothing at
all; that is the point of the type, and the reason "target speed drops by X" has
no immediate effect.

**Counterpart:** plain current speed (type 21) has no natural deceleration. A
debuff expiring restores the runner's speed in one step, by the full modifier.

**Evidence:** `honse-sim/tests/speed_trace.rs` is the per-tick probe and gates the
expiry step; `physics` unit tests
`natural_deceleration_keeps_true_speed_continuous_on_expiry` and
`plain_current_speed_debuff_expiry_reverses_instantly` pin both directions.

**Prior bug (2026-11, user report):** the carryover was accumulated into a
`one_frame_accel` field that was reset every tick and never applied, so type 22
behaved exactly like type 21 and expiry was an instant step down — 0.322 m/s
measured for a 0.35 m/s buff.

## Duration scaling (`ability_time_usage`)

**Status:** settled, with two known gaps.

**Reference:** § Skills — Duration scaling. `Duration = BaseDuration ×
CourseDistance / 1000`, then a state-dependent multiplier: usage 2 is
`min(0.8 + DistanceFromTop/62.5m, 1.6)`, usages 3 and 7 are the remaining-HP
tiers, usage 4 adds one second per overtake up to three, and usages 5/6 scale
with the longest blocked-on-either-side spell in the middle leg.

**Disposition:** the raw code rides on the alternative (`base_duration_usage`),
maps to `DurationScalingPolicy` in
`honse-sim/src/primitives/skills/duration_scaling.rs`, and is resolved **once per
activation** — the policy is per alternative, so it is not a per-effect value
policy and must not be confused with `ability_value_usage` (ADR-0008 keeps the
families apart). HP is read as absolute `current_health()`, not the ratio,
because the bands are in HP points. Usage 4 is the odd one: the timer starts at
the base duration and grows on the tick the runner's order improves, once per
active effect, capped at three. Only four skills in the dataset carry any code —
Lovely Spring Breeze (`100741`, HP), Your Smile Sparkles as the Waves (`120131`,
HP), 114th Time's the Charm (`110521`, gap to the leader), Red-Hot Discipline
(`100531`, overtakes) — plus their inherited `9xxxxx` versions.

**Known gaps:** usages 5 and 6 are rejected by `from_usage` and degrade to the
base duration, because the engine has no per-runner blocked-side dwell tracker
(and no skill carries one). A *routed* debuff cannot grow its timer from the
caster's overtakes, since the receiver owns the timer; no duration-scaled skill
is a debuff today.

**Evidence:** unit tests in `duration_scaling.rs` pin both HP band tables and the
distance formula; `skills.rs` tests
`duration_usage_scales_the_timer_from_remaining_hp`,
`duration_usage_reads_the_long_hp_band_table_too`,
`distance_diff_top_duration_scales_with_the_gap_to_the_leader`,
`an_overtake_extends_an_increment_order_up_duration_three_times` and
`a_worse_or_unchanged_order_does_not_extend_the_duration` pin the wiring. The
shared version moved 0.40.0 → 0.41.0 for the DTO field and `pkg/` is rebuilt.

## Career-fan value scaling (`ability_value_usage` 12)

**Status:** settled.

**Reference:** the vendored reference has no entry for usage 12. The tier table
this engine uses is the one the site already showed readers
(`src/lib/uma-domain/skills/value-scaling/career-fans.ts`): <20,000 → 0.8x,
20,000–49,999 → 0.9x, 50,000–99,999 → 1.0x, 100,000–159,999 → 1.1x, 160,000+ →
1.2x.

**Disposition:** usage 12 now resolves against a per-runner fan count instead of
being a pass-through. The extract bakes the **top** tier into `modifier` and
records it in `pre_applied_multiplier`; resolution divides that back out and
multiplies by the tier the runner's own count lands in. Three skills carry it —
I Wanna Win with You (`210071`), On the Way to Our Dream (`210072`) and Forger of
Legends (`210351`) — and all three ship the 1.2x multiplier, so the arithmetic is
`modifier / 1.2 * tier` (0.42 → 0.28 at no fans).

A runner with **no** fan count keeps the extract's assumption of the top tier,
which is exactly what these effects resolved to before fans were an input, so
nothing already simulated changes. A negative count deserializes to `None`
rather than clamping into the bottom tier, because no runner is in it.

**Known gaps:** the other tiered usages (2, 3–7, 10, 13, 24) stay pass-through.
Their inputs are not on the runner (team stats, races won, best raw stat,
overseas aptitudes are all race-level or absent), so resolving them would mean
inventing an input rather than reading one.

**Evidence:** `value_scaling.rs` pins the whole tier table
(`career_fans_tiers_scale_the_base_out_of_the_pre_applied_multiplier`), the
no-count pass-through (`career_fans_unknown_keeps_the_top_tier`), that usage 5 is
untouched by a fan count, and that a missing `pre_applied_multiplier` is left
alone rather than guessed at. `dto.rs` pins the boundary
(`create_runner_carries_the_fan_count_and_reads_a_negative_as_unknown`), and
`tests/adapter-params.test.ts` pins the site sending it. The shared version moved
0.41.0 → 0.42.0 for the DTO field and `pkg/` is rebuilt.

## All Stats Up (effect type 32)

**Status:** settled.

**Reference:** the vendored reference has no entry for effect type 32. The site
labels it "All Stats Up", and the skill text says "very slightly increase all
attributes".

**Disposition:** type 32 adds its modifier to all five stats, each the way its
own stat-up type (1–5) does: Stamina also moves the base stat, Power also moves
the Charge Up stat, and a gate bonus counts toward the pre-race rushed Wit. It
uses the stat row for level scaling. Both carriers are evolved Concentration
skills, Perfect Boost (`102602211`) and Perfect ♪ Order Up! (`103102111`), at
100000 raw, so +10 per stat on the same scale where Right-Handed ○ (400000) is
+40 Speed.

**Evidence:** `runner/skills.rs` (`all_stats_up_raises_every_stat_at_the_gate`).

## Highest raw stat and learned skills (`ability_value_usage` 13 and 2)

**Status:** settled.

**Reference:** GLOBAL.md § Ability-value scaling: usage 13 (MultiplyMaximumRawStatus)
is `<600 → 0.8x · 600–799 → 0.9x · 800–999 → 1.0x · 1000–1099 → 1.1x · ≥1100 →
1.2x`; usage 2 (MultiplySkillNum) is `min(1 + 0.01 * NumSkill, 1.2)`.

**Disposition:** both ship with the 1.2x top tier pre-applied by the extract.
Usage 13 now resolves like usage 12: the engine divides the pre-applied
multiplier out and applies the tier of the runner's highest raw (pre-mood) base
stat, in both engines, since the stats are real inputs. Past My Limits (`210081`)
is 0.42 at 1100+ and 0.28 under 600. Usage 2 stays at 1.2x on purpose: a
simulated runner carries only the skills under test, not its full learned list,
so counting them would understate the six Grand Masters skills (`210261`–`210282`).

**Evidence:** `value_scaling.rs` (`highest_raw_stat_tiers_scale_past_my_limits`,
`learned_skill_count_keeps_the_pre_applied_top_tier`).

## Late-race corner overtakes (`ability_value_usage` 11)

**Status:** settled, from secondary sources.

**Reference:** the vendored reference has no entry for usage 11. umamusu.wiki
labels it "Final Corner Place Change" with no table. Two Japanese guides give
the same table for Firelight (`110341`, gene `910341`), counting passes on
late-race corners (終盤コーナーで追い抜いた回数): 1 → 1.0x, 2 → 1.1x, 3 → 1.2x,
4 → 1.25x (umamusumelabo.com, price-shopping.com).

**Disposition:** the runner keeps `overtakes_late_corner`, an overtake counted
when the runner is inside a corner and in the late race or last spurt. Usage 11
multiplies the modifier by the tier of that count at activation: `0..=1 → 1.0x`,
`2 → 1.1x`, `3 → 1.2x`, `4+ → 1.25x`. The sources stop at 4, so 4 is read as the
cap. Firelight's precondition needs a pass (`is_overtake==1`), so 0 is not
expected in practice. The vacuum engine always applies 1.25x, since its passes
are against a synthetic field. Usage 11 joins `requires_caster_context`.

**Known gaps:** no capture covers Firelight, so the table is not measured.

**Evidence:** `value_scaling.rs` (`late_corner_overtakes_scale_firelight_by_tier`)
pins the table and the vacuum top tier. `runner/skills.rs`
(`late_corner_overtakes_count_only_corner_passes_from_the_late_race`,
`late_corner_overtake_value_reads_the_count_in_contested_and_maxes_in_vacuum`)
pins the counter and the contested/vacuum split.

## Gap-to-leader value bonus (`ability_value_usage` 19)

**Status:** settled.

**Reference:** § Value Scaling, AddDistanceDiffTop (19): "<20 m from 1st → +0.0 ·
≥20 m → +0.1". The reference does not say what unit the +0.1 is in.

**Disposition:** the engine reads it as a flat +0.1 added to the effect's
modifier (so +0.1 m/s on Target Speed), after level scaling. The gap is the
caster's distance to the leader on the activation tick, the same sample duration
usage 2 reads. Only Lyrical Journey (`100571`, gene `900571`) carries it, on
Target Speed in its medium/long alternative: 0.25 m/s, or 0.35 m/s from 20 m back.

The vacuum engine (`ConditionResolution::Static`) always applies the bonus. Its
leader is a synthetic pacer, so the measured gap says nothing about a real race,
and compare mode values a skill at its best case. Usage 19 also joins
`requires_caster_context`, so an injected effect cannot carry it.

**Evidence:** `value_scaling.rs`
(`distance_diff_top_adds_bonus_from_twenty_meters_back`) pins 19.99 m → no bonus,
20 m → bonus, unknown gap → bonus. `runner/skills.rs`
(`distance_diff_top_value_reads_the_real_gap_in_contested_and_maxes_in_vacuum`)
pins the contested/vacuum split through a real activation.

## Timed field conditions (`*_time`, `*_continuetime`)

**Status:** settled.

**Reference:** § Conditions gives the near-lane window (2.5 m, 1 horse lane, the
runner exactly one place away, reset on a placement change). § Blocking and
§ Overtake Targets give the states the other timers measure.

**Disposition:** the contested engine folds one reading per state per tick into
`ConditionTimers`, and each condition reads how long its state has held without a
break. Blocking reuses the `front_block` / `side_blocked` the step already
resolved; "all" is front plus at least one side. `overtake_target_time` is time
spent as someone's overtake target, `overtake_target_no_order_up_time` is time
spent having one, restarted when the runner gains a place.
`behind_near_lane_time_set1` uses 5 m and 2.7 horse lanes, from the site's
condition descriptions; the reference does not list it.

**Why it mattered:** the conditions compared the whole race clock while the state
held, so after the opening seconds "blocked for 2 s" passed on the first blocked
tick. The two overtake timers also read "near a slower runner" for both roles.

**Known gaps:** the untimed `blocked_front` and `is_overtake` still use their own
wider windows. The vacuum engine has no field and keeps sampling these conditions.

**Evidence:** `condition/blocking.rs`
(`timed_conditions_read_the_run_not_the_race_clock`) and `race_support.rs`
(`near_lane_*`, `overtake_timers_separate_the_chaser_from_the_target`).

**Accuracy baseline:** re-saved with this change and the used-gold fix, at 40
seeds per run instead of 8, because at 8 a harmless reshuffle of the random draws
tripped the gate. Against the old timers at 40 seeds, finish time and HP error do
not move beyond noise; mean HP bias in free runs rises by about 2.5.

## `is_behind_in` compares lanes, not places

**Status:** settled.

**Disposition:** true when the next runner behind sits closer to the inner fence.
The engine used to compare the runner's own place, so *Shadow Break*
(`100161`/`900161`), which also needs `order>=2`, could never fire. With
"gained a place", the lane reading matches 125 of 133 *Shadow Break* outcomes in
the captures; its simulated rate went from 0% to 63%, against 62% recorded.

**Evidence:** `condition/proximity.rs`
(`is_behind_in_reads_the_lane_of_the_next_runner_behind`).

## Preconditions gate at runtime, and every window arms

**Status:** settled.

**Disposition:** a `precondition` has to hold once, inside its own regions. From
then on the alternative waits on its main condition alone. The engine used to
keep only the start of the precondition's region and drop its runtime part, so
"blocked for 2 s in the middle phase" always passed. In the vacuum engine, field
tokens still resolve to regions, so only runner-state tokens gate there.

A skill with no random placement (`Immediate`) and a cooldown arms every region
its condition covers. Only the first used to arm, so *Budding Blossom*
(`100511`/`900511`) lost its final-straight branch after the final corner. A
skill without a cooldown still arms only its first region.

The two errors hid each other: too permissive before, too narrow after.

| Skill | Recorded | Before | After |
|---|---|---|---|
| *Budding Blossom* (`900511`, 256 cases) | 48% | 36% | 44% |
| *Lights of Vaudeville* (`900051`, 43 cases) | 51% | 91% | 51% |

**Evidence:** `runner/skills.rs`
(`a_precondition_has_to_hold_once_before_the_condition_counts`,
`a_skill_with_no_random_placement_arms_every_window`), `skills/activation.rs`
(`immediate_keeps_every_region`). The accuracy baseline was re-saved with both.

## `order_rate_outXX_continue` includes the place the rate rounds to

**Status:** settled for 9 runners. Other field sizes are not in the captures.

**Disposition:** `out70` with 9 runners means 6th or worse, not 7th or worse. In
the captures, among runners never rushed, every skill fired when the best place
held was exactly the rounded one (`out70`: 9 of 9, `out50`: 3 of 3) and none
fired when it was better (0 of 9 and 0 of 4). The vacuum engine and the site's
TypeScript parser follow the same rule.

**Evidence:** `condition/order.rs`
(`order_rate_out_continue_accepts_the_place_the_rate_rounds_to`),
`condition/catalog.rs`
(`order_rate_out_continue_includes_the_place_the_rate_rounds_to`).

## `temptation_count` is the runner's own count for the race

**Status:** settled.

**Disposition:** counts how many times the runner itself has been rushed so far.
It used to count every runner rushed on the current tick, so a rival could block
the skill and an earlier rush of its own could not. In the captures,
`temptation_count==0` skills fired 0 of 7 times when their runner had been rushed.
The `temptation_count_behind` / `_infront` and `running_style_temptation_count_*`
tokens still count runners rushed right now.

**Evidence:** `condition/state.rs`
(`temptation_count_reads_the_runners_own_race_so_far`).

## The Frenzied family spares teammates

**Status:** settled.

**Reference:** § Skill Target: "Teammates are excluded from the effect of debuffs."

**Disposition:** `RushedDuration` (type 13, `200791`, `200801`, `200811`,
`200821`) is a debuff with a positive modifier. The teammate rule looked at the
sign alone, so it also hit the caster's team. `harms_receiver` now covers it in
both engines.

**Evidence:** `contested/race.rs`
(`frenzied_overwrites_only_rushed_matching_strategy_opponents`).

## Savvy vision lasts the whole race

**Status:** settled, from player knowledge.

**Disposition:** the eight Savvy skills (`201521`–`201552`) carry a vision effect
(type 8) with a base duration of `-1`, which means the rest of the race. The
engine used to read it as a timer that had already run out, so the bonus was gone
on the first tick. It is now a flat bonus, like the Wit bonus beside it, and the
telemetry does not report it as a timed window.

The captures cannot confirm it: only one recorded gaze came from a Savvy runner,
and its targets fit both readings. In the game's replays the event carries `-1`
too, as it does for every passive stat skill.

**Known gaps:** the lane rules still use a fixed 20 m view, so no vision skill
moves them. Feeding them the live view was tried on the captures: no measurable
gain, and the accuracy gate failed. Vision reaches gaze targets and `visiblehorse`.

**Evidence:** `runner/skills.rs` (`savvy_vision_lasts_the_whole_race`).

## A `-1` duration lasts until the finish

**Status:** settled, from the skill texts.

**Disposition:** a timed effect with a base duration of `-1` never expires. The
engine used to read it as a timer that had already run out. Five skill entries
have one, all upcoming on Global: Believe's unique (`100951`, `900951`), whose
sprint branch adds current speed, and Energetic, Sunny and Rainy Hero (`1300011`,
`1300021`, `1300031`), which add acceleration.

The Japanese texts say so. Believe's reads 短距離レースならゴールするまで ("in a
sprint race, until the goal"). The Hero skills read レース中常に ("always during
the race"). No capture has these skills.

Unlike Savvy vision, these are timed windows in the telemetry: they run from the
activation to the finish.

**Evidence:** `runner/skills.rs` (`a_negative_duration_lasts_until_the_finish`).

## The favorite's running style (`running_style_equal_popularity_one`)

**Status:** settled.

**Disposition:** the favorite is the runner the caller ranked `popularity: 1`.
Popularity is an outside value; the engine never derives it from a gate, which is
shuffled every round. With no ranked field the condition does not constrain, the
same as `popularity`.

**Evidence:** `contested/race.rs`
(`the_favorite_is_the_supplied_rank_not_a_gate`), `condition/catalog.rs`
(`equal_popularity_one_compares_with_the_favorite`).

## Overtake counts for `change_order_up_*`

**Status:** settled.

**Reference:** the reference covers overtake *targeting* and the overtake-based
duration bonus (1 s per pass, up to 3), but not the three condition tokens. Their
names carry the meaning: `change_order_up_<region>` asks how many places a runner
made up in that region.

**Disposition:** the counters are accumulated per runner and **per race phase**
(`overtakes_by_phase`, indexed by `Phase`), plus one separate
`overtakes_final_corner` for the final-corner boundary, which starts inside the
late race and so is a distance, not a phase. Each token reads what its name asks
for: `change_order_up_middle` the middle phase,
`change_order_up_end_after` the sum from the late race onward (late + last spurt),
`change_order_up_finalcorner_after` the boundary counter. Phases rather than
tokens is the point: a token for the early race or the last spurt that the data
gains later reads a number that already exists. All of it folds once per tick in
`Runner::on_update` from the same field snapshot the skill step reads, and resets
in `on_prepare` with the rest of the round state.

**Why it mattered:** the conditions used to compare a *per-tick boolean* ("did the
order improve this tick", 0 or 1) against the threshold, so `>=2` could never
hold and `>=1` only held on the exact sampled tick. 20 skill rows were affected —
The Final Sprint (`100191`, `>=2`) measured 0/500 on a real field, Behold Thine
Emperor's Divine Might (`100171`/`900171`, `>=3`) and Guten Appetit
(`110371`/`910371`, `>=2`) could never fire, and Allegro of Valor (`101171`) mixes
`>=1` and `>=3`.

**Known gaps:** the counters read the order delta between consecutive ticks, so a
runner who passes two people in one tick counts one; the game's simulation moves
one place at a time, so this has not been observed. Nothing else consumes them.

**Evidence:** `condition/order.rs` pins the count-vs-tick reading
(`change_order_up_reads_the_phase_count_not_the_tick`,
`change_order_up_middle_reads_the_middle_count`); `runner/skills.rs` pins the
per-phase folding, the range sums and the round reset
(`overtakes_accumulate_per_phase`, `overtakes_from_a_phase_span_the_later_ones`,
`dramatic_final_sprint_needs_two_late_overtakes_to_activate`).

## Random gold summons read the loadout, not the armed set

**Report:** a mile race where Grass Wonder owned *Dominator* (`201151`, a gold
whose condition is `distance_type==3&phase_random==2&order_rate>50`) and *564
Escapades* (`910071`, `activate_random_gold`). Escapades fired; no gold followed.

**Reading:** `activate_random_gold` may summon any gold the runner owns. The
summon ignores that gold's own conditions — distance type included — so a
medium-only gold can fire in a mile. The first implementation picked from
`pending_skills`, the armed set, which a medium-only skill never joins on a mile
course; the pool is now the runner's loadout (gold and evolution rarities,
deduped by base id, skipping anything already activated or summoned) and the
skill is activated as `forced`, so no condition or Wit check runs.

**Already used golds:** never summoned. Across the captures *564 Escapades*
summoned 86 golds, all unused, and summoned nothing the 2 times every gold was
spent. The pool reads `used_skills` as well as `pending_skill_removal`, because a
gold with a cooldown never joins the latter when it fires on its own; without
that check a spent gold fired twice and the captures' HP scores drifted.
`random_gold_summon_skips_a_gold_that_already_fired` pins it.

**Golds that summon golds:** every pick, and a gold caster itself, counts as spent
before any of them fires, so each fires once. No shipped gold carries the effect;
without the rule two of them would summon each other forever
(`golds_that_summon_golds_each_fire_once`).

**Evidence:** `primitives/runner/skills.rs`
(`random_gold_summon_ignores_the_golds_own_distance_condition`) summons
`201151` with nothing armed and asserts it fires;
`random_gold_activation_reads_the_effect_value_as_a_count` and
`random_gold_activation_passes_the_course_distance_to_the_activated_skill` keep
the count and duration readings honest.

## `is_last_straight_onetime` is a zone, not a 10 m point

**Report:** OG Dia's unique, *Eternal Encompassing Shine* (`100671`/`900671`), never
fired in race sims on CM23 (course `10504`, last straight 1690–2000 m), even in
races where a late surger held 4th place 3.8 m off the lead through the straight.
Its first alternative wants
`is_last_straight_onetime==1 & order>=2 & order<=5 & distance_diff_top<=5`, which
that race satisfies for 80 m.

**Reading:** the `_onetime` suffix promises at most one proc per race, not a
narrower window. The game evaluates a zone condition every frame the runner is
inside it, and the skill's own cooldown is what stops a second proc. The parser
instead pinned the region to `[last_straight.start, +10 m]` — a guess carried over
from the TypeScript port with a "TODO ask kuromi" on it — so every skill pairing
this token with an order or gap gate (*Eternal Encompassing Shine*, *Spooky,
Scary, Happy* `110581`) had those gates tested only on the straight's first 10 m,
where a surger is typically still 6th. Six data rows total: the three uniques and
their inherited variants; *Firelight* (`110341`) has no extra gate and is
unaffected.

**Disposition:** `is_last_straight_onetime` now resolves to the whole last
straight, the same geometry as `is_last_straight`, in both the engine
(`condition/catalog.rs`) and the app's TS parser
(`course-conditions.ts`, which the skill card previews read). All three
last-straight readers share one `last_straight_bounds` helper so they cannot
drift apart again.

**Evidence:** `condition/catalog.rs` —
`last_straight_onetime_is_the_whole_last_straight` pins the region to the full
straight, asserts parity with `is_last_straight`, and asserts an `order_rate`
gate stays a live predicate rather than shrinking the window. Replaying the
report: before the change the skill never activated; after it, the first
alternative fires at 1720 m in 4th (3.8 m off the lead) for the expected
+0.45 m/s over 10 s.

## Skill alternatives are ordered branches, all armed

**Report:** the same ultimate, when the field strung out: the player wanted the
`order>=2 & order<=5` half of the condition honoured with the *far* branch
(`distance_diff_top>5`, +0.35 m/s). It never fired — not because the gap was hard
to reach, but because the branch could never be armed.

**Reading:** a skill's `alternatives` are ordered branches of one skill. The game
walks them in data order and the first whose conditions hold activates the skill,
once. `build_skill_data` instead *dropped* every alternative after the first that
produced a window (unless the condition named a multi-trigger token, which no data
row does), so a second branch was dead code: Eternal Encompassing Shine could only
ever take the near branch, and 30 of the 60 multi-alternative skills — the gated
branch plus its unconditional fallback (*∴win Q.E.D.*, *Sunny Breeze*, *Joyful
Voyage!*, …) — had no working fallback either.

**Disposition:** every alternative arms. Order is enforced at activation time
(`earlier_branch_is_ready` in `runner/skills.rs`): the activation loop walks
pending skills backwards, so a branch that is also ready defers to any earlier
armed branch of the same skill. The skill's cooldown (keyed by base id) is what
stops a second branch after a proc; a branch *without* a cooldown drops its
siblings through `pending_skill_removal`, the same mechanism a random-gold summon
uses. The four cooldown-less multi-alternative skills are statically disjoint
(`base_power>=1200` vs `1000..1200`, `popularity<=3` vs `>=4`), so only one of
their branches can arm at all.

**Evidence:** `runner/skills.rs`
(`the_last_straight_ult_takes_the_branch_its_gap_belongs_to`) fires the real skill
shape at 1720 m in 4th place: a 3 m gap gives 0.45 m/s, a 9 m gap gives 0.35 m/s,
one activation either way. `the_earliest_satisfied_alternative_wins` pins the
ordering rule on two branches whose gates both pass, and
`build_skill_data_arms_the_gated_branch_and_its_fallback` pins the arming shape
(gate first, fallback behind it). The region evaluator now answers two windows
for 18 of the 60 multi-alternative skills on CM23 instead of one, which is what
the skill cards draw.

**Known gap:** the accuracy harness is already failing against `baseline.json` on
this checkout (31 entries, unrelated captures), so it could not be used as a gate
here. Comparing the two runs, this change moves four entries: one new (Mejiro
Palmer free HP 35.1 → 37.2), one worse (Narita Brian free HP 48.8 → 50.1), one
better (Special Week free HP 63.5 → 62.9) and one within rounding (42.1 → 42.2).
The baseline was not updated; it needs a pass on a clean tree first.

**Engine-level gate:** `honse-sim/tests/skill_alternatives.rs` runs a real
contested race on CM23 with the field spread wide (three runners clear, the late
surger 4th and ~18 m back) and reads the branch off the runner's target-speed
modifier: it must be 0.35, with the tick's order 4, gap over 5 m and position
inside the last straight. Against the previous builder the same race failed —
the only branch it could take was the near one, and it only "fired" at 1981 m
once every runner ahead of her had finished.
