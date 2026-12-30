// Types for uma_sim_wasm.js. Keep the two files in step: both are written by hand.

/**
 * A mergeable reduction of one compare batch, owned by the caller.
 *
 * Each `run*` call races its chunk inside the engine and folds it in, so no
 * per-round telemetry crosses the boundary and the bashin deltas, stamina
 * spreads, and activation profiles are computed once, in the engine. Accumulate the
 * chunks in whatever split they ran, then read `finish()`; the representative
 * races it names are materialised afterwards through `roundIndices`.
 */
export class WasmCompareAccumulator {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * The finished read-model: deltas, spans, stamina spreads, and profiles.
     */
    finish(): any;
    /**
     * Fold another accumulator into this one, keeping sample order.
     */
    merge(other: WasmCompareAccumulator): void;
    /**
     * An empty accumulator.
     */
    constructor();
    /**
     * Race one contested chunk and fold it in.
     */
    runContested(params: any): void;
    /**
     * Race one vacuum/classic chunk and fold it in.
     *
     * The first two focus runners are the compared pair, which is what both
     * the classic (one field, two focused runners) and same-race modes arrange.
     */
    runField(params: any): void;
    /**
     * Race each contestant in its own field and fold the paired rounds in.
     */
    runPaired(params: any): void;
}

/**
 * A position-only baseline, held in the engine.
 *
 * The skill planner races a candidate against a baseline it reuses across
 * combinations. Holding the baseline's positions here means each candidate is
 * raced and reduced inside the engine, so only the bashin summary crosses.
 */
export class WasmPositionBaseline {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Parse the baseline read model (`runPlannerCompare`'s rounds).
     */
    constructor(baseline: any);
    /**
     * Race one candidate and summarise its bashin deltas against this baseline.
     */
    summarize(params: any): any;
}

/**
 * A streaming race simulator with per-event JS callbacks.
 *
 * Construct with `new WasmRaceSimulator`, register callbacks, then call
 * `run` to drive the race aggregate over the
 * configured rounds. Callbacks fire live; the serialized batch result is
 * returned at the end.
 */
export class WasmRaceSimulator {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Build a simulator from a `WasmRaceSimParams` JS object.
     */
    constructor(params: any);
    /**
     * Run the configured rounds, firing callbacks live, and return the same
     * serialized shape `runRaceSim` does.
     */
    run(): any;
    /**
     * Register the `after-runner-tick(snapshot)` callback.
     */
    setOnAfterRunnerTick(cb: Function): void;
    /**
     * Register the `before-tick(dt)` callback.
     */
    setOnBeforeTick(cb: Function): void;
    /**
     * Register the `round-end()` callback.
     */
    setOnRoundEnd(cb: Function): void;
    /**
     * Register the `round-start(seed)` callback.
     */
    setOnRoundStart(cb: Function): void;
    /**
     * Register the `runner-finished(runnerId)` callback.
     */
    setOnRunnerFinished(cb: Function): void;
}

/**
 * A skill-comparison baseline, held in the engine.
 *
 * The baseline runner is identical across every candidate in a basin run, so it
 * is simulated once and reused. Parsing it here means each candidate's tracked
 * run is reduced inside the engine and only the summary comes back: a
 * candidate's per-tick telemetry never crosses the boundary, and both sides are
 * measured by the same code.
 */
export class WasmSkillBaseline {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Parse the baseline read model (`runBasinCompare`'s rounds).
     */
    constructor(baseline: any);
    /**
     * Chart payloads for the named rounds of a tracked run.
     *
     * The same `WasmSkillCompareParams` as `summarize`, plus `roundIndices`:
     * the rounds a finished summary named. Each is re-run from its seed and
     * pinned to its own round counter, so these are the batch's own races.
     */
    payloads(params: any): any;
    /**
     * Run the tracked runner and reduce it against this baseline.
     *
     * `params` is a `WasmSkillCompareParams`: the tracked field, the tracked
     * skill id, the fallback effect, and the stretch of the race to score.
     */
    summarize(params: any): any;
}

/**
 * Activation-region evaluator for a course, race, runner, and skill pool.
 */
export class WasmSkillRegionEvaluator {
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Validate and store the course, race, runner, and skills.
     */
    constructor(params: any);
    /**
     * Evaluate static trigger regions for a query override.
     */
    evaluate(query: any): any;
}

/**
 * The ground a finish-time gap is worth, in meters (`delta * 15 m/s`).
 */
export function finishGapMeters(delta_seconds: number): number;

/**
 * The photo-finish margin name for a finish-time gap: `"nose"`, `"head"`,
 * `"neck"`, or `undefined` when the gap is wider than a neck.
 */
export function finishMargin(delta_seconds: number): string | undefined;

/**
 * The late-race HP consumption multiplier for a guts stat.
 */
export function gutsHpBurnMultiplier(guts: number): number;

/**
 * Stamina's HP conversion coefficient for a strategy id (1-5).
 */
export function hpStrategyCoefficient(strategy: number): number;

/**
 * All condition tokens the engine's catalog recognizes.
 *
 * Exposed so an external consumer can cross-check its simulatability gate
 * against the engine that runs the simulation. Any token a consumer treats as
 * simulatable must be resolvable by this engine.
 * Returned as a sorted JS string array.
 */
export function knownConditionTokens(): string[];

/**
 * Takes and returns the last engine trap message, or `undefined` if none occurred.
 */
export function lastPanicMessage(): string | undefined;

/**
 * The HP a runner starts a race with, from stamina, strategy id, and course
 * distance in meters.
 */
export function maxHp(stamina: number, strategy: number, distance: number): number;

/**
 * Run a lean compare-family simulation for the skill/unique basin.
 *
 * `params` is a `WasmCompareParams` JS object, the same shape
 * `runCompare` takes. Returns per-round
 * time/position/velocity, self-cast activation logs, used skills, and finish
 * position only, as typed arrays. The basin
 * reduction reads nothing else, so this drops the HP/lane/pacer/order channels,
 * targeted activations, and mechanic regions the full compare read model
 * carries. Compare Runners still uses `runCompare` for those.
 *
 * Pass `roundIndices` to run only those rounds.
 */
export function runBasinCompare(params: any): any;

/**
 * Run a batch compare-family simulation and return the serialized result.
 *
 * `params` is a `WasmCompareParams` JS object (a small vacuum field over
 * `nsamples` rounds). Returns a plain JS object holding round metadata plus the
 * per-runner series as typed arrays (`Float32Array` / `Int32Array`).
 *
 * `parameters.orderRateRanges` says where the runner is expected to be: four
 * `[low, high]` pairs in percent of the field, one per phase. Each round draws
 * its own places from them. Without it, order conditions always pass.
 *
 * Pass `roundIndices` to run only those rounds: round `i` is seeded
 * `masterSeed + i` and pins its own round counter, so one index reproduces that
 * exact round of the batch without replaying the ones before it. That is how a
 * summary's representative races are materialised without carrying a whole
 * batch across the boundary.
 */
export function runCompare(params: any): any;

/**
 * Run a same-race compare-family simulation and return the serialized result.
 *
 * `params` is a `WasmContestedCompareParams` JS object (2..=12 compared
 * runners, optionally mob-filled via `fillTo`). Returns the same shape
 * `runCompare` does. Pass `roundIndices` to run only those
 * rounds.
 */
export function runContestedCompare(params: any): any;

/**
 * Run a position-only compare-family simulation and return the serialized result.
 *
 * `params` is a `WasmCompareParams` JS object, the same shape
 * `runCompare` takes. Returns per-round focus-runner
 * positions only, as typed arrays. The skill planner's bashin delta reads nothing else, so this
 * drops the velocity/HP/lane/order/effect channels and the per-tick effect
 * reconciliation the full compare read model carries.
 */
export function runPlannerCompare(params: any): any;

/**
 * Run one round and return its replay as packed capture bytes.
 *
 * `params` is a `WasmRaceReplayParams` JS object: the same fields as
 * `runRaceSim` plus the absolute `roundIndex` to
 * reproduce. Returns a
 * `Uint8Array` in the game's own `RaceSimulateData` layout, so a consumer
 * decodes a simulated round with the same reader it uses for a captured race
 * and never handles one JavaScript object per gate per frame.
 *
 * The round is regenerated from `masterSeed + roundIndex`, so it is the batch
 * run's own round rather than a race of the same seed.
 */
export function runRaceReplay(params: any): Uint8Array;

/**
 * Run a batch race simulation and return the serialized result.
 *
 * `params` is a `WasmRaceSimParams` JS object. Returns a plain JS object:
 * per-round finish orders, the focus telemetry, and the event logs, with every
 * per-tick series carried as a typed array (`Float32Array`) instead of one
 * object per sample. A focus trace carries `time`, `position`, `velocity`,
 * `lane`, `health`, `positionKeepSpeed`, `downhillSpeed`, `duelingSpeed`,
 * `spotStruggleSpeed` and `frontBlockGap` (0 when nobody blocks the runner).
 * Replays are not included — call
 * `runRaceReplay` for one round's frames.
 */
export function runRaceSim(params: any): any;

/**
 * Rank candidate skills by their marginal bashin over a baseline runner.
 *
 * `params` is a `WasmSkillRankParams` JS object: the baseline runner plus a
 * list of candidate skills. The engine appends each candidate, computes the
 * per-sample bashin delta internally, and returns only per-candidate stats, so
 * no per-sample telemetry crosses back. `fires` counts the rounds the candidate
 * was used in. The baseline is simulated once.
 */
export function runSkillRank(params: any): any;

/**
 * The pre-race wisdom check pass rate, as a percentage, for a base wit stat.
 */
export function skillActivationPercent(base_wit: number): number;

/**
 * Which of the submitted skills this engine models only partially.
 *
 * `skills` is an array of the same skill objects a simulation takes. Returns one
 * entry per skill that loses at least one effect, each listing the dropped
 * effects and whether the skill is left inert; a fully modeled skill is omitted,
 * so an empty array means full coverage.
 *
 * The engine drops effects it cannot model rather than rejecting the skill —
 * an unmapped effect `type` (what it does), `valueUsage` (how much), or `target`
 * (who receives it), or a tiered usage that did not state the
 * `preAppliedMultiplier` already folded into its modifier — so a simulation
 * always runs, but a dropped effect makes that skill's contribution understated.
 * Exposed so a consumer can say which skills are affected instead of presenting
 * partial results as complete.
 *
 * The answer is a property of the skill data alone, so call it once per skill
 * pool rather than per simulation. It accepts a whole pool: no unmapped code in
 * any submitted skill can make this throw.
 */
export function skillSupportReport(skills: any): any;

/**
 * Price a build's HP against a course without running a race.
 *
 * `params` is a `WasmStaminaBudgetParams` JS object; the result is a
 * `WasmStaminaBudget`. Max HP, the last-spurt threshold, and the guts burn
 * multiplier all come from the functions the engines themselves call, so an
 * answer here and an answer from a race cannot drift apart.
 */
export function staminaBudget(params: any): any;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

/** The engine's raw WebAssembly exports. Only `memory` is meant for use outside this package. */
export interface InitOutput {
    readonly memory: WebAssembly.Memory;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/** Start the engine from bytes or a compiled module. Later calls return the running engine. */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * Start the engine. With no argument it fetches `uma_sim_wasm_bg.wasm` from beside this file.
 * Later calls return the running engine.
 */
export default function init(
    module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>,
): Promise<InitOutput>;
