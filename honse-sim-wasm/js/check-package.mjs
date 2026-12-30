// Checks a built package: every name the types declare exists, and a captured race runs through it.
// Usage: node check-package.mjs <package directory>

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const packageDir = path.resolve(process.argv[2]);
const sim = await import(pathToFileURL(path.join(packageDir, "uma_sim_wasm.js")).href);
await sim.default({ module_or_path: fs.readFileSync(path.join(packageDir, "uma_sim_wasm_bg.wasm")) });

const types = fs.readFileSync(path.join(packageDir, "uma_sim_wasm.d.ts"), "utf8");
const declared = [...types.matchAll(/^export (?:class|function) (\w+)/gm)].map((match) => match[1]);
const exported = Object.keys(sim).filter((name) => name !== "default");
assert.deepEqual(exported.sort(), declared.sort(), "the loader and its types name different exports");

const captures = new URL("../tests/fixtures/captures/", import.meta.url);
const name = fs.readdirSync(captures).filter((file) => file.endsWith(".json") && file !== "baseline.json").sort()[0];
const { params } = JSON.parse(fs.readFileSync(new URL(name, captures), "utf8"));
const input = { ...params, nsamples: 2, masterSeed: 1 };
const batch = sim.runRaceSim(input);
assert.deepEqual(sim.runRaceSim(input), batch, "the same seed gave two different races");
assert.ok(sim.runRaceReplay({ ...input, roundIndex: 1 }).length > 0, "the replay is empty");
assert.throws(() => sim.runRaceSim({}), Error, "bad input must throw");

const simulator = new sim.WasmRaceSimulator(input);
let rounds = 0;
simulator.setOnRoundStart(() => { rounds += 1; });
simulator.run();
assert.equal(rounds, 2, "the engine did not call the listener once per round");

const totals = new sim.WasmCompareAccumulator();
totals.free();

assert.equal(sim.lastPanicMessage(), undefined, "no panic should be recorded initially");
const evaluator = new sim.WasmSkillRegionEvaluator({
    course: params.course,
    parameters: params.parameters,
    runner: {
        stats: params.runners[0].stats,
        strategy: params.runners[0].strategy,
        mood: params.runners[0].mood,
        popularity: params.runners[0].popularity,
    },
    skills: params.runners[0].skills,
});
const regions = evaluator.evaluate({});
assert.equal(regions.length, params.runners[0].skills.length, "evaluator should return one entry per skill");
evaluator.free();
console.log(`package check passed: ${exported.length} exports, ${name}`);
