# honse-sim

## What this is

This repository is a [Blood](https://github.com/anomalyco/blood) workspace for deterministic Uma Musume race simulation. The `honse-sim` package owns the mechanics and both kinds of race (live field and synthetic). `honse-sim-wasm` builds the npm package named `honse-sim`.

## Stack

| Area | Technology |
|---|---|
| Engine, input checks, accuracy tool, repository tasks | Blood 0.0.19 |
| Browser boundary | WebAssembly, plus one hand-written JavaScript loader and its types |
| Tests | `blood test`, and a Node check of the built package |
| Distribution | npm, GitHub Releases |

## Commands

| Task | Command |
|---|---|
| Check types and ownership | `blood check` |
| Lint | `blood lint` |
| Test | `blood test` |
| Build npm package | `blood run honse-sim-tasks -- package` |
| Validate release version | `blood run honse-sim-tasks -- validate <version>` |
| Run quick gates | `blood run honse-sim-tasks -- gates --quick` |
| Run full gates | `blood run honse-sim-tasks -- gates` |
| Rebuild the mechanics chapters from the archive | `blood run honse-sim-tasks -- split-guide` |
| Score captured races (local only) | `blood run honse-sim-accuracy` |
| Accept a new accuracy baseline | `UPDATE_ACCURACY_BASELINE=1 blood run honse-sim-accuracy` |
| Compare duels with the captures | `blood run honse-sim-accuracy -- dueling` |

## Rules

- **Blood-only boundary:** Keep frontend code, Node application tooling, application state, and deployment outside this workspace. The JavaScript in `honse-sim-wasm/js/` only loads the WebAssembly file, moves values across and checks the built package. It holds no race logic. `tools/` holds standalone capture utilities that produce inputs for downstream consumers; nothing in the Blood workspace may depend on it.
- **Contribution licensing:** Do not accept external code contributions until the project has an approved contributor agreement with relicensing permission.
- **Shared version:** Every `package.blood`, the npm package, the Git tag, and the GitHub Release carry the same version. `blood run honse-sim-tasks -- bump` writes it.
- **No code comments:** Do not write comments in `.blood` files. Say it with a name, a type, a constant or a test. Put the reason for a decision, an assumption or a special value in `docs/simulation/decisions.md`, and update it when the code it describes changes. The only exception is the copyright notice in `libm.blood`.
- **Mechanics source:** Treat `docs/race-mechanics/` as the mechanics reference: `README.md` indexes the chapters and `GLOBAL.md` distils what is live on the Global release. Update them with cited evidence when behavior changes. `honse-sim-accuracy/` and `honse-sim-wasm/tests/fixtures/captures/baseline.json` record what the captured races measured.
- **Shared kernel:** Keep `kernel/`, `course/`, `skills/`, `stamina/` and `runner/` independent of field ownership and race orchestration. `race/` resolves `FieldInputs` before it calls the runner step.
- **Tick consistency:** Build live-field inputs from one field snapshot per tick so all runners observe the same pre-update state.
- **Round determinism:** A round must depend only on its inputs and seed.
- **Input boundary:** Keep reading and validation of outside values in `honse-sim-wire`. `honse-sim-wasm` only dispatches calls. Change the value format in `honse-sim-wire/blood/value.blood` and `honse-sim-wasm/js/uma_sim_wasm.js` together, and keep `uma_sim_wasm.d.ts` in step. Coordinate exported contract changes with downstream consumers.
- **Optional fields:** An absent key and a key set to `undefined` mean the same thing. Read them with `Value.optional`.
- **Generated npm package:** Use `blood run honse-sim-tasks -- package`. Preserve the `uma_sim_wasm` entry point and asset names. Files under `honse-sim-wasm/pkg/` are generated.
- **Release safety:** Do not publish, tag, or create a GitHub Release outside the manual release workflow.
- **Capture accuracy:** `honse-sim-accuracy` replays real game races and gates against `baseline.json`. It is a local tool, not a CI gate. Run it from the repository root. Run it before and after a mechanics change; a change that moves the scores on purpose must update the baseline in the same change and say why. Fixtures come from torena-hub's `pnpm run race:fixture`, never by hand.
- **Delegated verification:** Re-run `blood run honse-sim-tasks -- gates` and inspect risky diffs before accepting delegated work.

## Key paths

```text
honse-sim/blood/kernel/    random numbers, math and ids
honse-sim/blood/course/    course geometry and phases
honse-sim/blood/skills/    skill model, conditions and activation placement
honse-sim/blood/stamina/   HP drain and spurt decisions
honse-sim/blood/runner/    runner state and the step kernel
honse-sim/blood/race/      field snapshot, pacing, dueling, spot struggle, simulation loop
honse-sim/blood/observe/   telemetry collectors and replay
honse-sim/blood/compare/   build comparison, skill ranking and summaries
honse-sim/blood/tests/     engine tests
honse-sim-wire/            value format, input validation, result and replay encoding
honse-sim-wasm/            WebAssembly export, JavaScript loader, npm package
honse-sim-accuracy/        captured-race scores, duel report, skill placement test
docs/race-mechanics/       mechanics reference: chapters, Global distillation, archive
docs/simulation/           engine design patterns and code decisions
honse-sim-tasks/           gates, npm package, releases, Git hook, docs split
honse-sim-wasm/tests/fixtures/captures/  real game races (engine input + decoded replay) and the accuracy baseline
tools/                     standalone capture utilities, outside the Blood workspace
```

## Gotchas

- Source changes do not update `honse-sim-wasm/pkg/` until `blood run honse-sim-tasks -- package` runs.
- The WebAssembly build needs `wasm-ld`, which Blood does not ship. `honse-sim-tasks` looks in `$BLOOD_WASM_LD`, `PATH`, Homebrew's `lld`, and rustup.
- A native program cannot depend on `honse-sim-wasm`, because that package calls JavaScript. Shared code goes in `honse-sim-wire`.
- npm versions are immutable. A release rerun must skip an exact version that already exists.
- Blood is pre-alpha. The version is in `honse-sim-tasks/blood/build.blood`, both workflows and `README.md`. Rerun the full gates and the accuracy tool when you change it.
