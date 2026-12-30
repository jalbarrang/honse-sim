# Simulation patterns

One race loop, `Race.tick` in `honse-sim/blood/race/race.blood`, runs both kinds of race. `Engine.Contested` is a live field. `Engine.Vacuum` is a synthetic one with configured dueling rates. The runner step (`honse-sim/blood/runner/step.blood`) never asks which one it is in: `surroundings` resolves a `FieldInputs` value for each runner, and the step reads only that.

Each tick is 1/15 second. Each round uses its own seed (`master_seed + round`) and `Race.prepare_round` resets everything, so a round can be run again on its own and come out the same.

## A tick

1. `Field.observe` takes one picture of the field: positions, order, pacer. Every runner reads this same picture, so it does not matter who moves first.
2. Each runner that is still racing gets its `FieldInputs` and takes one step.
3. Debuffs cast this tick are delivered, aimed with the same picture.
4. Dueling (contested only) and spot struggle run over the whole field.
5. Finishers are ordered by the time they crossed the line.

After the tick, the recorders in `honse-sim/blood/observe/` read the race. They never change it. `Race` keeps what the last tick did (`ticked`, `just_finished`, `routed`) for them.

## Order is part of the result

Anything that feeds the random stream or an ordered output must have an explicit order. An earlier version numbered effects while it walked a hash map, so two runs of one seed gave different telemetry. Blood's `Map` keeps insertion order until something is removed. Do not depend on it after a removal: sort, or use a list.

## Speed

The tick is the hot path. A 100-sample run is about 100 x 1200 ticks x field size runner steps, so an allocation per runner per tick happens hundreds of thousands of times. Keep per-tick state in the race and reuse it: `Field` reuses its snapshot, order, place, neighborhood, and overtake-role buffers across ticks and rounds, and scans each runner's neighbors in one pass per tick. `ActiveEffects.version` lets `EffectLog` skip unchanged ticks in one comparison, `EventLog` skips runners whose `Seen` snapshot did not change, `PendingSkill` carries its own `removed` and `ready_at` fields, and `run_duels` / `SpotStruggles` return early when no runner is eligible.

Measure with the captured races in `honse-sim-wasm/tests/fixtures/captures/`, not with a flat mob field. Mobs carry no skills, and skills are most of the work. Telemetry costs more than the race itself when every runner is watched.

## Contested engine

Use it when what runners do to each other must affect the result. The standard race and the contested comparison accept 2 to 12 runners. The comparison can add generated mob runners.

### Lane movement

Over a live field the runner step resolves its target lane with the documented rules (`honse-sim/blood/runner/lane.blood`): vision cone, overtake targets, candidate lanes around each target's crowd scored by distance with the early-race outside penalty, the six normal-mode rules, the extra move lane from the final corner, a 1.5 s overtake linger, the overlap bump, and side blocking as the test for whether a move is possible. Front blocking caps speed at 0.988 to 1.0 times the blocker's speed. The doc measures lanes in course widths; the engine keeps meters and scales the doc's constants (lane change speed, the inward drift, the final-corner lane) by the course width where it reads them. Two numbers are named as assumptions in that module: the longitudinal reach of the "inside uma" in normal-mode rule 5 (3 m, the crowd distance) and the pace-down target lane 0.18 read as meters against the doc's unit, because the captures score worse with it in widths (`honse-sim-accuracy/`). The vacuum engine keeps its approximate lane path; `FieldInputs.live_lanes` is false there.

## Vacuum engine

It models one runner, or a compared pair, with an approximate field. Use it for isolated comparisons.

Conditions about the field are approximated, and dueling uses configured rates. Spot struggle runs the shared rule (`honse-sim/blood/race/spot_struggle.blood`) over the runners who are actually present, so the mechanic is the same in both engines and simply sees a smaller field. Telemetry covers the first `focus_count` runners only (default 1). A same-race comparison passes 2 so both contestants pace off each other in one field.

### Synced RNG

The vacuum engine accepts `sync_rng_runners`, a per-runner list naming the runners that should develop from one RNG stream: the first named runner draws the stream seeds and every later named runner reuses them, so a compared pair rolls the same rushed check, the same wit checks, and the same downhill / lane / dueling draws. Unnamed runners always keep their own stream, and the list has no field-wide default, because syncing a pacer or a mob would make it race identically to the pair. Classic compare names its pair; the site exposes the switch as "Force synced RNG" in Advanced Settings, off by default. Vacuum mode needs no switch, since it races each uma in its own batch on the same master seed and the streams already line up. The contested engine has no equivalent: it races a live field, where the margin comes from blocking and lanes rather than luck.

Measured on Hanshin 1600m, 300 samples, identical builds: with the pair synced, rounds where the two runners activated different skill sets fell from 101/300 to 0/300, and the identical-build gap in classic compare fell from 1.21 to 0.13 mean lengths, sd 1.60 → 0.33. Identical streams are still not identical timing: the two runners sit at different positions, so they consume their streams at different moments and drift apart from there. The feature aligns draws, not trajectories.

### Isolated skill placement

The game picks every skill's pre-race activation region from one skill PRNG while walking the runner's skills in id order (`mechanics § x_random`, `§ activate_count_x`). Adding a skill therefore re-rolls the placement of every skill after it, which is faithful but makes a measured marginal a measurement of the whole build: on the Chukyo 1200 CM, adding one corner skill moved a cooldown skill's window by up to 550 m in a reference simulator.

`isolate_skill_rng` is the compare-path exception. When set, each skill samples its own placement from a seed derived from `(runner seed, skill id)`, so the window is stable across builds. The shared stream still advances exactly as before — runtime consumers (`MultiplyRandom` value scaling, forced gold activation) read it, and skipping those draws moved per-frame HP on 52 of 53 captures. With one seed and one skill, isolation reproduces the designed window.

It is a deliberate deviation, not a mechanics claim: the capture harness cannot tell the two apart (53 fixtures, 32 seeds, every graded channel a wash), so the game's stream topology is unobservable from race output. Compare Skills, Compare Uniques, the planner and the ranker turn it on; Race Sim, Classic/Contested compare and the capture fixtures leave it off. `honse-sim/tests/skill_rng_isolation.rs` gates both directions.

## Observer projections

Engines publish lifecycle events through `RaceObserver`. Collectors convert those events into finish orders, per-tick telemetry, skill activation ranges, targeted effects, and state-transition logs.

Keep simulation state separate from output projections. Add a collector when a consumer requests a new read model and existing observer events contain the necessary values.

### On-demand replay projection

The replay projection (`honse-sim/blood/observe/replay.blood`) records every gate on every tick, which makes it the heaviest read model: on a nine-runner field it is roughly 40% of a 100-round run's engine time. So the batch entry point, `runRaceSim`, never records one. A caller that wants frames asks for one round through `run_race_replay`, which regenerates that round on its own.

`run_race_replay` reproduces the batch run's own round rather than merely a race of the same seed. `Race.prepare_round` takes the round number, which selects the sampled skill-trigger window.

`honse-sim-wire/blood/replay_bytes.blood` packs the round into the capture's little-endian bytes and returns one `Uint8Array`, so a round never becomes one JavaScript object per gate per frame. The site decodes it with `decodeRaceSimData`, the same reader a captured race goes through. That file and the site's `encodeRaceScenarioBytes` (`src/modules/race-sim/share/race-scenario.ts`) must agree byte for byte.

### Read-model series cross as typed arrays

Every bulk per-tick series crosses the WASM boundary as a `Float32Array` (and integer channels as `Int32Array`). This covers the compare read models (`runCompare`, `runContestedCompare`, `runPlannerCompare`, `runBasinCompare`) and the race-sim focus telemetry. `honse-sim-wire/blood/results.blood` writes them.

The consumers hold these payloads for every sampled round — the compare worker accumulates them before reducing, and the race-sim result keeps every round for the track view and the charts — so the series dominate memory. Measured:

| payload | rounds | series | held as typed arrays | held before |
|---|---|---|---|---|
| compare, one runner | 500 | 3.0M numbers | 12.0 MB external + ~1 MB heap | ~35 MB on the JS heap |
| race-sim focus, nine runners | 100 | 3.9M numbers | 15.4 MB external + ~4 MB heap | one object per sample per tick |

The compare call is also about 20% faster. The engine still computes in `f64` — only these read models narrow, and the largest quantisation error measured over 100 compare rounds is 6.1e-5 m on position, 9.5e-7 m/s on velocity, and 1.8e-6 s on time. A regression back to `number[]` or per-sample objects would still typecheck, so the consumer's `tests/typed-read-model-series.test.ts` pins the contract at runtime.

### Compare reduces in the engine

A comparison is read as a summary plus four races per panel, so `runCompare`
returning every round made the boundary carry a batch to compute a dozen
numbers. `honse-sim/blood/compare/summary.blood` owns that reduction now: the bashin
deltas, mechanic spans, stamina spreads, ledger means, and per-skill activation
profiles.

`WasmCompareAccumulator` is a mergeable accumulator. Each `run*` call races its
chunk inside the engine and folds it in, so nothing crosses per chunk; `merge`
combines chunks in the engine; `finish` returns the summary. The summary names the
sample behind each statistic, and the consumer re-runs those rounds through
`roundIndices` — the same index-pinned entry point `runRaceReplay` uses. Twelve
rounds instead of 500, and one implementation for every consumer of the engine.

Two invariants hold the numbers still:

- The accumulator keeps per-round ledger rows and sums them in round order at
  `finish`, so a chunked batch reduces to the same mean one pass would. Float
  addition is not associative, and a `+=` per chunk would drift in the last bits.
- The delta and the HP spreads are measured on the **transported** values
  (`f32`-narrowed position and hp), not the engine's own `f64`, so a summary
  agrees bit for bit with a consumer that diffs the series it received.

### The lean reductions (skill basin, planner)

The skill/unique basin and the skill planner ask narrower questions and get
leaner read models for it (`runBasinCompare`, `runPlannerCompare`). Their
reductions live in `honse-sim/blood/compare/skill.blood`: the bashin delta (whole race or
a window of it), the tracked skill's activation metadata, and the confidence
summary. Both entry points reuse a baseline the caller would otherwise re-run
per candidate, so the baseline arrives as a read model and is held by a
JavaScript object (`WasmSkillBaseline`, `WasmPositionBaseline`): `summarize` races
the candidate inside the engine and returns statistics, and `payloads` rebuilds
only the four races a chart draws, by index.

The ranker uses the same window delta, so the ranker,
the basin, and the planner cannot disagree about what a skill was worth.

## Capture accuracy harness

`honse-sim-accuracy` replays real game races through the contested engine and scores the result against the game's own replay. It is the feedback loop for reducing model error: every fixture is one race the game actually ran.

A fixture holds two things:

- The `runRaceSim` parameters a downstream would send for that race, with every runner pinned to its recorded gate and start delay through `CreateRunner.gate` and `CreateRunner.forced_start_delay`.
- The decoded `RaceSimulateData` payload: per-frame distance, speed, and HP, per-runner results, and every skill activation with its time.

torena-hub's `pnpm run race:fixture <horseACT capture> --out honse-sim-wasm/tests/fixtures/captures` writes them. This side only reads JSON, so the game data decoder and skill resolution stay outside this workspace.

Each fixture runs twice over `ACCURACY_SAMPLES` seeds (default 40, deterministic). `ACCURACY_FIXTURE=<substring>` narrows a run to matching files, and a higher sample count is the right tool when digging into one race. `ACCURACY_TRACE=<gate>` prints one runner frame by frame, and `ACCURACY_TRACE=field` prints every runner. `ACCURACY_NO_DUELING=1` shows how much dueling matters, and that run fails on purpose. `blood run honse-sim-accuracy -- dueling` reports how often duels happen. A replay does not record duels, so that report measures the engine alone.

- **free**: the engine rolls skill activations itself. This scores the whole model, randomness included, against one drawn outcome, so it is noisy by construction.
- **pinned**: skills the game fired are forced at the recorded distance with `forced_positions`, skills it never fired are removed, the last spurt starts at the recorded distance through `CreateRunner.forced_last_spurt_distance`, rushed spells run where the game recorded them through `forced_rushed` with the engine's own rushed roll disabled, and downhill mode runs where the recorded HP drain shows its 0.4 factor through `forced_downhill` with the per-second roll disabled. What remains is deterministic (speed, acceleration, HP) plus the rolls the replay never records, so a pinned residual is either a formula error, one of those rolls, or a field interaction such as blocking.

Scores per run: finish time MAE and bias, winner hit rate, Spearman rank correlation of the finish order, spurt start MAE, skill activation error, and, over the recorded frames, trajectory MAE, speed and HP MAE and bias, and lane MAE. Lane is in meters from the rail; the replay's `lane_position` is 10000 units per course width, as in the game's capture. Frames are matched by time, not index: the engine's replay starts at the first tick while the game records a frame at 0. A per-runner breakdown prints under each pinned run with speed and HP bias per race phase, so an aggregate points at a runner and a phase.

The harness runs locally only, from the repository root: `blood run honse-sim-accuracy`. `baseline.json` stores the last accepted scores. It exits with an error when finish time MAE or trajectory MAE regress past a small tolerance. Accept a new baseline with `UPDATE_ACCURACY_BASELINE=1` only in the change that moves the mechanics, and say why in that change.

Outcomes the replay does not record and the engine still rolls in pinned mode: per-section wit variance and dueling. Lane position and the blocking runner are recorded but have no seam; the per-runner report prints the blocked share per phase for the game and the engine side by side, which is where the closers' late-race speed excess shows up as overtaking time. The recorded spurt distance pins the transition only; the spurt speed follows from the HP formula for that transition.

The engine's replay records a frame at time 0, the prepared field standing in the gates, and then one per tick, the same shape as the game's capture.

## Add a simulation use case

1. Choose the contested engine or the vacuum engine.
2. Define a parameter type and a result type in `honse-sim/blood/race/simulate.blood` or `honse-sim/blood/compare/`.
3. Validate field size, sample count, and engine-specific settings before setup.
4. Build one race with `RaceSetup.build` and reuse it for every round.
5. Give the recorders the race after each tick.
6. Use `master_seed + round_index` for each round.
7. Call `Race.prepare_round` before each run.
8. Add deterministic tests for equal seeds and seed-offset batches.
9. Add input reading and result writing in `honse-sim-wire`, and a case in `honse-sim-wasm/blood/exports.blood`, only for use cases that external consumers request.

Do not add consumer-side statistics or UI shaping to an engine. Return domain telemetry and let the consumer derive presentation-specific summaries.
