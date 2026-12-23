# ADR-0010: The vacuum order is a trajectory, not a frozen draw

## Status

Accepted (2026-10-30). Amends [ADR-0009](0009-vacuum-order-bands-are-sampled.md).

## Context

One draw per phase cannot show a runner that climbs from 7th to 1st during the late phase. That is what an End Closer does. Over 300 contested races with nine runners, its middle place was:

| Phase | 0% | 25% | 50% | 75% | 100% |
|---|---|---|---|---|---|
| Mid | 7 | 8 | 8 | 7 | 7 |
| Late | 7 | 5 | 3 | 1 | 1 |

It was in 5th or 6th at some point of the late phase in 80% of races, but in only 16% at the midpoint.

## Decision

Draw places at the phase borders and move between them (`honse-sim/blood/kernel/trajectory.blood`).

- Each range describes the place at the end of its phase, and the last one describes the finish. The start is drawn from the early range too, so there are five anchors.
- Between two anchors the place moves in a straight line and is rounded.
- An order condition walks the course in 5 m steps and keeps the stretches where the planned place passes. A `*_continue` condition ends at the first step that fails.

## Consequences

- A rate now depends on when the runner is in the right place, which is what those skills ask.
- The shape of the ranges matters more than their width. One line per phase is less curved than the measured climb, so some skills still fire too rarely. More anchors are the next step.
- Triggers are rebuilt when the drawn trajectory changes, which costs one 5 m scan per order condition per round.
