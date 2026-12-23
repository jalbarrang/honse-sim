# Architecture Decision Records

These records were written in the `torena-hub` repository before the engine's decisions were recognised as belonging here. That repository has since retired ADRs in favour of OpenSpec specs, and they moved rather than being ported, because they describe engine architecture and mechanics that this repository owns.

| ADR | Subject |
| --- | --- |
| [0005](0005-split-sim-engines.md) | Two simulation engines over shared pure primitives |
| [0008](0008-runtime-effect-value-scaling.md) | Runtime effect value scaling |
| [0009](0009-vacuum-order-bands-are-sampled.md) | Vacuum order bands are sampled, not guaranteed |
| [0010](0010-vacuum-order-is-a-trajectory.md) | The vacuum order is a trajectory, not a frozen draw |

Records 0005 and 0008 describe the engine when it was written in Rust, and they keep the file names of that time. The decisions still hold in the Blood engine, with one change to 0005: the two engines now share one race loop, and `surroundings` in `honse-sim/blood/race/race.blood` is where they differ. [`docs/simulation/patterns.md`](../simulation/patterns.md) describes the current code.

The numbering is inherited and non-contiguous. Keep it: the gaps are meaningful, since the missing numbers were real records that either moved into `torena-hub`'s specs or were dropped.

## Retired records that 0005 and 0008 reference

Both files cite sibling ADRs that no longer exist anywhere. They are named here so a reader is not left searching:

- **ADR-0003, runtime simulatability gate** — still live behaviour, now specified in `torena-hub` at `openspec/specs/skill-simulatability/spec.md`. ADR-0008's consequence about unsupported value policies feeding that gate remains true.
- **ADR-0004, WASM-vs-TS statistical parity sign-off**, and **ADR-0006, retire the TypeScript simulation oracle** — both dropped, and both obsolete rather than merely retired. The TypeScript engine, the parity harness, and the tolerances 0004 pinned are all gone; this crate is the only simulation path and has been for some time. The three per-skill bugs 0004's amendment uncovered are fixed in engine code and guarded by this repository's own tests, so nothing depends on those records.

Recoverable from `torena-hub`'s git history if the full text is ever wanted.
