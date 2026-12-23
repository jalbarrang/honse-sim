# ADR-0009: Vacuum Order Bands Are Sampled, Not Guaranteed

## Status

Accepted. **Amended by
[ADR-0010](0010-vacuum-order-is-a-trajectory.md)**, which keeps the sampling
principle below but draws anchors on the phase boundaries instead of one frozen
position per phase: a band is still a distribution, joined now by the drift the
last consequence of this ADR names.

## Context

The vacuum engine has no field, so it resolves `order` / `order_rate`
conditions against per-phase **bands** (`RaceParameters::order_ranges`) instead
of live positions. `order_phase_filter` reads those bands *existentially*: a
condition is satisfiable when **any** position inside the band admits it. That
is sound as an answer to "could this happen", but it is not an answer to "does
this happen", and the engine had no way to say the second one.

The consequence is a hard `0 %`/`100 %` split with nothing in between. A skill
whose requirement the band straddles fires in **every** sample, and one the band
misses entirely never fires:

- `order>=3 & order_rate<=40` on a nine-runner field needs 3rd–4th. The shipped
  Late Surger late band is `4–6`, which contains 4, so Shooting for Victory!
  fired in 40 of 40 samples at 1068 m and the basin reported 3.93 L
  (`900101`) / 8.85 L (`100101`).
- The same skill on a Pace Chaser fires at 989 m, where the vacuum runner is
  already at its phase target speed, so it reported exactly **0.00 L** — correct
  arithmetic, but decided entirely by *where* the band let it fire, not by how
  often the runner is actually there.
- A whole-field band `1–9` collapses to `None` and reads as "unconstrained",
  which passes **every** order condition.

Measured against a real field on the contested engine, the same Late Surger
triggers that condition in ~19 % of CM 22 races. The basin said 100 %.

## Decision

A band is treated as a **distribution over positions**, and each vacuum round
draws one position per phase from it before the static filters run.

- `sample_phase_orders` (`shared_kernel/params.rs`) draws a **triangular**
  position over `[lo, hi]`, peaked at the band's midpoint: the middle of a band
  is its median by construction, and each end is progressively less likely.
  `lo == hi` stays a point mass, so a caller that wants a guarantee still gets
  one.
- The draw replaces the band with a **point band** `[(k, k); 4]`, so every
  existing filter, comparator and `*_continue` rule keeps working unchanged and
  now evaluates one concrete position. This also makes chained conditions sound:
  `order>=20% & order<=40%` can no longer pass on two different positions of the
  same band.
- **One draw per phase per round, never per tick.** Order is temporally
  correlated; an independent draw per frame would visit any target band at least
  once and restore the 100 % behaviour.
- The draw is keyed on `(master_seed, round_index)` only, so
  `prepare_round_at` still reproduces a round on its own and a chunked batch
  still stitches back into one run (ADR-0004 rule).
- The per-round band is part of the **trigger cache key**
  (`Runner::compiled_order_ranges`): a changed draw rebuilds the cached
  `SkillTrigger` regions, otherwise the first round's draw would decide every
  later round's order conditions.
- Only the vacuum engine is affected — it is the only user of
  `ConditionResolution::Static`. The contested engine resolves conditions
  dynamically and passes no bands.

## Update (honse-sim 0.32.0): the bands arrive as order rates

The bands are now stated in percent of the field (`RaceParameters::
order_rate_ranges`) rather than as positions, because that is what a skill's own
`order_rate` is. Nothing in this ADR changes as a result: `sample_phase_orders`
renders the rate band to positions with `rate_to_position` and then draws exactly
as described above, and the point band it writes is still what the filters judge
(`RaceParameters::sampled_order_ranges`). The draw therefore remains one per
phase, triangular over the rendered band, and unchanged in distribution — see
docs/adr/0005 in the app for why the representation moved and what a rate-space
draw would cost.

## Consequences

- An order-gated skill now reports a **rate**. On CM 22 for the build in
  question, the basin moved from 3.93 L / 100 % to 0.886 L / 22.5 % (`900101`)
  and from 8.85 L / 100 % to 1.97 L / 22.5 % (`100101`), against a contested
  measurement of ~19 %.
- Provenance is now visible: the SkillBassin table reports the share of races
  the skill fired in, so a 100 % row and a 22 % row are no longer
  indistinguishable at a glance.
- **A rate is not the whole answer.** Two known gaps remain:
  1. *Magnitude.* The vacuum has no traffic, so one proc is worth 3.9 L there
     against 0.59 L in a real nine-runner field. Sampling fixes the rate, not the
     per-proc size; the contested engine stays the reference for value.
  2. *Intra-phase drift.* One draw per phase cannot express a runner climbing
     from 6th to 3rd across the late phase, which is exactly the motion a
     last-corner skill needs. A window at the phase's entry is judged by the
     phase's whole distribution, so it still understates closing styles relative
     to a per-section model.
- The default bands are still guesses. They now shape a distribution rather than
  a guarantee, which makes a too-narrow band *suppress* a skill (a front-runner
  late band of `1–2` would zero a skill the contested engine procs ~22 % of the
  time), so measured per-phase histograms remain the follow-up.

## Discarded options

- **Uniform sampling over the band.** No shape control: a wide band would make
  top-40 % skills *more* likely, which is backwards for "I am unsure, so I am
  probably mid-pack".
- **Sampling per frame.** Restores the 100 % behaviour through temporal
  independence.
- **A probability multiplier on the existing region filter.** Equivalent to
  one draw per phase for a single condition, but it cannot fix the unsound
  intersection of two order conditions over one band, and it leaves the
  activation pinned to the region's first frame.
