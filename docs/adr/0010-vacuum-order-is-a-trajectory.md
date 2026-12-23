# ADR-0010: The vacuum order is a trajectory, not a frozen draw

## Status

Accepted (2026-10-30). Amends ADR-0009.

## Context

ADR-0009 replaced "a band is a guarantee" with "a band is a distribution": one
triangular draw per phase, then a point band, so an order-gated skill fires at a
rate instead of in every sample. That fixed the 0%/100% split and left one error
standing, which ADR-0009 itself named — *intra-phase drift*: one draw per phase
cannot express a runner climbing from 6th to 3rd **across** a phase.

Measured on CM 22 with an End Closer in a nine-runner field (300 contested races),
the drift is the whole story, not a rounding detail:

| phase | order at 0% | 25% | 50% | 75% | 100% |
|---|---|---|---|---|---|
| mid | 7 | 8 | 8 | 7 | 7 |
| late | 7 | 5 | **3** | 1 | 1 |

and the share of races the runner is in 5th–6th is 80% *at some point* in the late
phase but 16% *at its midpoint*. A frozen draw can only answer the second number,
so `order_rate 50-70` skills were scored as if the runner sat in the window rather
than crossing it: Moving Past, and Beyond measured 80% fires / 2.25 L in the basin
against 43% / 0.55 L in a real field.

## Decision

The vacuum engine draws **anchors on the phase boundaries** and moves the order
between them.

- `RaceParameters::order_rate_ranges` keeps its meaning as the assumption, in
  percent, and now describes **the order held by the end of each phase** (the
  finish, for the last spurt). The start is drawn from the early band as well,
  because the gate is a scrum and a runner settles into early rather than entering
  it at a measured position.
- `sample_order_trajectory` draws five anchors (`OrderTrajectory`) from those four
  bands, one per boundary plus the finish, with the same triangular draw and the
  same `(master_seed, round_index)` keying as before. A band that renders to one
  position is still a point mass.
- `order_at_distance` interpolates linearly between the anchors and rounds to the
  position a runner would be graded at.
- The order-condition family keeps `ConditionResolution::Static`: instead of
  narrowing to phase windows, `order_trajectory_filter` walks the course at a 5 m
  stride and returns the distance intervals where the trajectory satisfies the
  comparison. Passing through a position becomes an interval; `*_continue`
  conditions scan cumulatively from the start, so a band the runner has left stays
  broken.

This also simplifies the comparators: `>=`, `<=`, `>`, `<`, `==`, `!=` are now
plain predicates over a concrete order rather than "does this band admit the
comparison", and the band-validity checks disappear with them.

## Consequences

- A skill's rate now depends on *when* the runner is where it needs to be, which
  is the question those skills ask.
- Magnitudes move a lot: Moving Past's value collapses from 2.25 L to 0.00 L,
  against 0.55 L in a real field, because it now fires during the pass at the
  final corner where an acceleration buff buys nothing.
- **The bands now matter more, and their shape more than their width.** One linear
  segment per phase under-fits the measured curve: the real climb is 7 → 5 → 3 → 1
  across the late phase, while a 7 → 2 segment gives 5.75 → 4.5 → 3.25. With
  build-shaped anchors (7-9 / 7-9 / 1-3 / 1-2 of nine) the basin lands Pump Iron at
  20% / 0.52 L against 21% / 0.76 L in a real field, which is the mechanism
  working; Moving Past undershoots (0% against 43%) because the coarse segment
  never quite puts it in 5th-6th inside the corner. Finer anchors — one per 1/12,
  or a curvature term — are the next step, and `scripts/measure-order-bands.ts`
  already reports the curve they would be fitted to.
- Bands are stat-dependent: measured in an even nine-runner field they describe an
  average build, and a CM-grade runner is stronger, so the shipped defaults move a
  strong build too slowly through the middle of the race. The scenario card is
  where a reader states their own trajectory; per-build defaults are a separate
  question.
- Cost: one 5 m-stride scan per order condition per round. Regions are rebuilt
  every round anyway, because a vacuum round re-draws its anchors and the trigger
  cache keys on them.
