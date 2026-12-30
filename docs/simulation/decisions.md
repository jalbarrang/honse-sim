# Code decisions

The Blood code has no comments. This file holds what the code cannot say: why it does something, and which numbers are assumptions. Formulas and their sources are in [`docs/race-mechanics/`](../race-mechanics/). The way a race runs is in [`patterns.md`](patterns.md).

One exception: `kernel/libm.blood` keeps the copyright notice of the code it was ported from, because the license requires it.

Paths are relative to `honse-sim/blood/` unless they name another package.

## Values that mean something special

| Value | Meaning |
|---|---|
| Runner id | A `u32` that is also the runner's slot in the field. Ids are dense, so an id is an index. |
| `Field.places[id] == 0` | The runner has no place yet. |
| `popularity` | Betting rank, 1 for the favourite. 0 is unknown, and then a popularity condition always passes. |
| `fans` absent or negative | The fan count is unknown. A strength that depends on it keeps the number the data carries. |
| `CasterState.late_corner_overtakes`, `gap_to_leader` as `.None` | There is no real field to measure. The strength assumes the best case. |
| `TickSample.front_block_gap == 0` | Nobody blocks the runner. |
| `OPEN_SPAN_END` (-1) | The end of a rushed or Fully Charged span that is still running. |
| `PositionKeepSpan.end == 0` | A position-keep span that is still running. |
| `dueling_start`, `dueling_end`, `spot_struggle_end`, `extra_move_lane` at -1 | Not set. |
| `NO_SPURT_DELAY` (-1) | No spurt decision yet, or a full spurt that starts at once. |
| `INVALID_WINDOW` | An empty intersection of two windows. Windows are half open: `[start, end)`, in meters. |
| `Timer.t` | Starts negative and rises. The timer has expired once `t >= 0`. |
| `EffectEntry.execution_id` | `seed-runner-sequence`. |
| Coefficient tables | Rows are strategy, surface or phase codes, and row 0 is unused for strategies. Columns are phases, aptitudes S to G, or ground codes. The last spurt uses the late-race column. |

## Same bits on every machine

- `kernel/libm.blood` has its own `exp`, `ln`, `log10` and `pow`. A race is thousands of dependent steps, and one different last bit can change who wins. `pow` covers `0 < x < infinity` and `|y| < 2^31`, which is every power the formulas take.
- `CompensatedSum` (Kahan) adds the small speed modifiers, so thousands of additions do not lose precision.
- A summary adds its samples in sorted order, so the rounding does not depend on the order rounds ran in.
- `stamina_tests` holds one race with exact finish times and HP. A mechanics change that moves them must capture new numbers and say why.

## Random numbers

- Each mechanic has its own stream (xoshiro256**, seeded through SplitMix64 from its parent's next 32-bit draw). A mechanic that draws more cannot disturb another.
- The number and order of draws in `SamplePolicy.sample` are a contract. Change them and old seeds give other races.
- `Runner.prepare` has a fixed order, because each step may draw numbers or read what an earlier step set. The rushed roll reads gate skills off the pending list, so it comes before they fire. A scripted start delay wins over the draw and over gate skills.
- With `isolate_skill_rng`, each skill samples from a seed made of the runner seed and the skill id (FNV-1a). The shared stream still advances, because value rolls during the race read it. Skill ranking always turns this on: without it, adding a skill would move where every other skill fires.
- A tie for first into the late race is drawn from the stream of the highest id.

## Skills

- Skills fire in order of numeric base id, then full id. `100351-2` and `100351` are the same skill.
- Every alternative the course allows is armed, and the earliest one in the data that is ready fires. A later branch waits while an earlier one holds on the same tick. Once a skill without a cooldown fires, its other branches are dropped. A condition the engine cannot place drops the whole skill.
- A precondition is watched from the start of the race and only has to hold once, inside its own windows. After that it stays met for the round.
- `Immediate` keeps every window the condition allows. A skill without a cooldown still arms only the first.
- A skill that fits nowhere on a course keeps its first alternative, past the finish and never true, so a random gold effect can still pick it.
- An empty precondition in the data means none.
- Of a pinned skill, only the first alternative skips its conditions, so two alternatives that exclude each other cannot both fire. A pinned skill fires even when no alternative fits the course.
- `all_corner_random` draws up to four corner triggers, so a skill with a cooldown can fire again. A skill without one keeps the first only. A skill with a cooldown stays armed while its window lasts.
- Wit is rolled once per skill per race. Greens and uniques never roll.
- A skill that counts greens does not count itself.
- Usages 12 (fans) and 13 (highest raw stat) swap the tier already inside the number for the tier the runner earned. If the runner's value is unknown, the number stays as sent.
- An effect with a tier in its number but no `preAppliedMultiplier` is dropped. Nobody knows which tier its number carries, and a visible gap is better than a wrong number that looks right. See [ADR 0008](../adr/0008-runtime-effect-value-scaling.md).
- Only recoveries can roll a random strength.
- The evolved-duration bonus applies after the other effects of a skill.
- `baseDurationUsage` stretches the effects on the caster, not the ones sent to others. HP and the gap to the leader are read once, before the skill changes them. Usage 4 adds one second per 1000 m of course for each overtake, at most three times. Usages 5 and 6 are not modeled and run for the plain duration.
- **Assumption:** usage 11 pays 1.0, 1.1, 1.2 and 1.25 for up to 1, 2, 3 and 4 or more overtakes on late corners. The table comes from Japanese guides, not from game data.
- Speed lost to a natural-deceleration effect is given back when it ends. It is added to the runner's own speed, so the runner slows down from there instead of dropping at once.
- A random gold effect draws from every gold or evolved skill the runner has not used, also ones the course ruled out. A gold caster and every gold drawn count as used before any of them fires, so golds that activate golds fire once each.
- An effect aimed at others that cannot be sent to them does nothing. It never lands on the caster instead.
- Vision reaches 20 m plus the vision effects a runner has.
- A duration of -1 on the caster's own effect means until the finish. The Japanese texts of `100951` ("until the goal" in a sprint) and `1300011`, `1300021`, `1300031` ("always during the race") say so. For the vision of the Savvy skills (`201521` to `201552`) it comes from player knowledge, because the captures cannot tell. That vision is a flat bonus for the round, so it shows no window in the telemetry.
- A debuff on others never touches its caster. A teammate counts as a target but takes no harm. Harm is a negative strength or a longer rush, whose number is positive. Good effects do reach teammates. Every outbox is read before any debuff lands, so one delivery cannot change who the next one hits.
- Frenzied restarts a rush with a fixed length. It does not extend it or stack, and the runner cannot calm down early.

## Conditions

- `rule` narrows the course before the race, `policy` says where inside the result the trigger lands, and `live` replaces the rule when there is a real field to ask. Without `live`, the rule and policy stand in with a plausible random window.
- When two conditions must both hold, the more specific sample policy wins. A straight and every corner cannot be combined.
- With two `corner_random` branches joined by `@`, the first one the course satisfies is used. The two corners are not sampled together.
- Corners 1 to 4 count back from the finish, so `corner==4` is the last one on any course and longer courses repeat the numbers. 0 is everywhere that is not a corner.
- A condition with a time in it (`blocked_front_continuetime`, `behind_near_lane_time` and the rest) reads how long the state has held. The first tick counts as 0 seconds, and one tick without it starts over. A near runner has to be exactly one place away, and a change of place restarts that count.
- `change_order_up_*` counts overtakes in its part of the race, and `temptation_count` counts the runner's own rushes in this race.
- Without a real field, an order condition reads a planned place along the course. See [ADR 0010](../adr/0010-vacuum-order-is-a-trajectory.md). A `*_continue` condition stops for good at the first place that breaks it.
- The favourite's style is known only when a runner in the field has popularity 1. Otherwise the condition passes.
- Order history starts 5 seconds after the gates open and runs on the race clock, so a late start does not pause it.
- `PHASE_OVERRUN_SKILLS` have a phase window that runs 10 m past the phase end.
- Gates past the eighth wrap around, as bracket numbers do.
- **Assumption:** `lane_type` splits the course at half its width. No source gives the game's boundary, and the data only compares against 0.

## Runner

- A blocked runner has its speed capped, not its target speed. Acceleration keeps building, so it springs clear.
- Early-race force-in speed applies only when the runner is more than 0.12 course widths from the inner rail and the inside (rail side) is blocked. A runner on the outside does not trigger it. Without a real field, the vacuum engine reads its sampled `blocked_side`.
- The tick a runner leaves the gate moves it only for the time left after its delay.
- Finish time is interpolated inside the tick. Without that, everyone who crosses on the same tick would tie.
- Finished runners keep the top places. Without that, the last runner on the course would count as first.
- Without a front runner, whoever set the pace before keeps the job. At the start the most forward style is promoted to front runner.
- Runaway counts as a front runner wherever the game has no separate rule. In spot struggle the two never mix, and each style starts at most one per race. Every struggle ends at the same section, wherever it started.
- A duel needs two seconds together. Speed, HP and place only matter on the tick it starts. A runner that already left a duel cannot help start another.
- Charge Up counts power past 1200 in full and leaves out the ground penalty, so skill power is kept apart. A spot struggle or a rush costs a share of the gauge once per entry.
- **Assumption:** in `cruising_lane`, "inside" reaches as far along the course as the crowd distance, 3 m.
- The vacuum engine guesses about neighbours once a second, with one chance to start and another to go on.

## Stamina

- `stamina/readouts.blood` holds formulas that both a planner and the race use, so the two cannot disagree.
- The ledger prices each active cause against the same tick without it. It assumes the runner has reached its target speed, so it overstates a little while accelerating.
- Rushing is charged nothing for speed. It forces position keeping, and charging it too would count pace-up twice.
- A pinned spurt within 3 m of the late-race line is a full spurt, because the game logs the first frame past the line.
- `stamina_budget` caps all heals together at one bar, since the race caps each heal as it lands. Heals scale with the bar, so the Stamina requirement multiplies the distance term by them.

## Recording and comparing

- Effects with the same skill, type, target and strength look the same from outside, so the log counts them. Entries are numbered in key order.
- A skill that fires twice in a round has two effects. The profile keeps the first start and duration, because their sum is a duration no single one had. A round counts once per 25 m bin. `rate` counts rounds, not activations, so it never passes 100%. A skill that only hits others has a rate but no start or duration.
- Series cross to JavaScript as 32-bit floats. Summaries round the same way (`as_transported_f32`), so they match what a caller computes. Skill ranking uses full precision, because its series never leave the engine.
- `rounds_without_margin` above 0 leaves the spurt margin without a representative round.
- Activation bins are capped at 1,000,000, so a stray sentinel distance cannot reserve a huge list.
- The game shows times 18% longer than its simulation runs, so the replay scales them. Runners already home keep their last frame. A skill id outside the game's numbers is left out of the replay.
- The replay writes each skill event once.
- `runningSpent` is the HP the real speed would cost with no status. Against `baselineSpent` it shows what speed itself cost.

## Input and output

- Values cross as one tag byte, then the content, little endian. `honse-sim-wire/blood/value.blood` is one half and `honse-sim-wasm/js/uma_sim_wasm.js` is the other. Change them together.
- Objects and lists start with their count. A field added in `results.blood` must raise the count next to it.
- An absent field and an `undefined` one are the same.
- A seed is a JavaScript number while it is exact, then a bigint.
- `honse_call` keeps nothing between calls. A JavaScript object with state holds it as bytes and sends it back. `WasmSkillRegionEvaluator` follows the same rule: the constructor validates the params and holds them in JS, and `evaluate` sends them with the query.
- `lastPanicMessage` returns and clears any recorded trap message (`undefined` when none was recorded). When a WASM trap fires inside `honse_call`, the loader skips `blood_free` in `finally` so a retired `wasm32` instance does not mask the original error.
- An effect with an unknown target is dropped before anything else is checked, so it cannot refuse the whole skill. Target 0 means the caster.
- A coverage report accepts unknown levels and rarities, because one skill must not stop a report on the whole pool.
- An injected debuff has no caster, so its strength cannot depend on one. Usages 11, 14 and 19 are refused.
- `orderRateRanges` holds percent of the field, not places. The older `orderRanges` is ignored.
- `fillTo` wins over the older `fillMobs: true`, which means 9.

## Accuracy tool

- The default is 40 seeds. With 8, the noise between runs was as large as the changes to measure. Scores from different seed counts cannot be compared.
- The baseline was saved again when skill timing, strength scaling, vision and the new targets were ported from torena-hub. Over the 62 races at 40 seeds, the mean skill activation error went from 0.258 to 0.251 and the mean finish time error from 0.320 s to 0.327 s (free runs). The new rules follow the mechanics reference, so the small loss in finish time was accepted.
- The baseline was re-synced with torena-hub (`a28c1156`): 77 captures (62 existing with 1-indexed popularity + 15 Pisces Cup `10504` captures) with the inside-blocked force-in rule. All 77 captures match the Rust baseline with zero regressions.
- Each score may get worse by a small tolerance, which only absorbs rounding between machines.
- A pinned run fails when it fires other skills than the game did, because its scores mean nothing then.
- Lane error is not a number when a recording has no lanes, so a missing column never looks perfect.
- The game does not record downhill mode. The tool infers it from a one second downhill sample that drains under half the documented rate, since only that mode's 0.4 can do it (pacing down is 0.6). Rushed samples are skipped.
- `placement_tests` compares random placement with two other simulators. Neither is the game, so it checks a shape: even inside a phase or straight, and an equal chance per corner whatever its length. A bucket may differ by 6% or three standard errors, whichever is more. The first bucket and last 10 m of a region are skipped, because the reference writes a position one tick late.

## Repository tasks

- `BLOOD_VERSION` pins the compiler, because Blood changes between versions. The workflows and `README.md` name it too.
- `package` runs the built package in Node, because the compiler cannot see the JavaScript loader.
- `npm-state` stops when npm has the version with another file. npm versions never change.
- `split-guide` drops the archive's hand-written contents, rewrites links, collects six short sections in one chapter and removes needless backslashes. It checks that every word survived. Three heading levels are repaired. Line 1214 linked position keeping's normal mode to the Lane chapter, and the split points it at the right one. When the export repeats an anchor, the last one wins.
