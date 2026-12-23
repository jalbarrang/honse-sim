# Contributing to honse-sim

## Repository boundary

This repository contains the Blood simulation engine and its WebAssembly adapter.

Keep application tooling out of this workspace. Coordinate WASM DTO and exported-function changes with downstream consumers.

## Contribution licensing

External code contributions require a project-approved contributor agreement that includes the necessary relicensing permission. The project does not accept external code contributions until that agreement exists. Issue reports and design feedback remain welcome.

## Workspace structure

| Path | Purpose |
|---|---|
| `honse-sim/` | The engine: mechanics, race loop, comparisons, observers. |
| `honse-sim-wire/` | Value format, input validation and result encoding. |
| `honse-sim-wasm/` | WebAssembly export, JavaScript loader and types. |
| `honse-sim-accuracy/` | Scores against captured races. |
| `docs/race-mechanics/` | Mechanics reference: chapters, Global distillation, archive. |
| `honse-sim-tasks/` | Gates, npm package, releases, Git hook and docs split. |

Keep the runner step independent of the kind of race. [`docs/simulation/patterns.md`](docs/simulation/patterns.md) explains why.

## Development workflow

See [`README.md`](README.md) for what to install. While you edit:

```bash
blood test
```

Run the full local gate before you push.

```bash
blood run honse-sim-tasks -- gates
```

## Mechanics changes

Read [`docs/race-mechanics/`](docs/race-mechanics/) and [`docs/race-mechanics/GLOBAL.md`](docs/race-mechanics/GLOBAL.md) before you change race behavior.

Add or update tests for each mechanics change. Use deterministic seeds and assert the domain result, not incidental log text.

Run `blood run honse-sim-accuracy` before and after the change. If the scores move on purpose, update the baseline in the same change and say why.

Update the mechanics documentation in the same change when new evidence changes a formula or rule. Cite the source and mark assumptions explicitly.

The contested engine must build inputs from one immutable field snapshot per tick. Each round must depend only on its inputs and seed. Reset state in `Race.prepare_round`.

## WASM boundary changes

Keep reading and validation of outside values in `honse-sim-wire/`. The value format has two halves, `honse-sim-wire/blood/value.blood` and `honse-sim-wasm/js/uma_sim_wasm.js`. Change them together, and update `uma_sim_wasm.d.ts` when the exports change.

Build and inspect the npm package after each boundary change.

```bash
blood run honse-sim-tasks -- package
cd honse-sim-wasm/pkg && npm pack --dry-run
```

The package script preserves the existing JavaScript entry point and WASM asset names. Do not edit generated files manually.

## Version and release process

Every `package.blood`, the npm package, the Git tag, and the GitHub Release use one version.

1. Run `blood run honse-sim-tasks -- bump`.
2. Run `blood run honse-sim-tasks -- gates`.
3. Commit and merge the version change to `main`.
4. Dispatch the `Release` workflow.

The workflow verifies the version, creates the immutable `v<version>` tag, publishes `honse-sim` to npm, and then creates a GitHub Release with generated notes. npm trusted publishing must be configured for `.github/workflows/release.yml` and the `release` environment.

## Pull request checklist

- Run `blood run honse-sim-tasks -- gates`.
- Update mechanics documentation for behavior changes.
- Describe changes to the exported functions and what downstream consumers must do.
