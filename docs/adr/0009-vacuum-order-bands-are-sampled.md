# ADR-0009: Vacuum order bands are sampled, not guaranteed

## Status

Accepted. Amended by [ADR-0010](0010-vacuum-order-is-a-trajectory.md), which keeps the sampling and changes what is drawn.

## Context

The vacuum engine has no field, so it judged `order` and `order_rate` conditions against one range of places per phase. A condition passed when any place in the range allowed it. That answers "could this happen", not "how often does it happen".

So a skill fired in every sample or in none. `order>=3 & order_rate<=40` needs 3rd or 4th of nine. A late range of 4 to 6 contains 4, and the skill fired in 40 of 40 samples. On the contested engine the same runner met the condition in about 19% of races.

## Decision

A range is a distribution over places, and each round draws from it before the conditions are judged.

- The draw is the mean of two uniform numbers, so the middle of the range is the most likely. A range with one place is still a guarantee.
- A place is drawn per round, never per tick. A fresh draw every tick would visit every place in the range and bring back the 100%.
- The draw depends only on the master seed and the round number, so a round can be run again on its own.
- The draw is part of what decides if cached triggers can be reused.
- Ranges are given in percent of the field (`orderRateRanges`), because that is what `order_rate` means.

The contested engine is not affected. It reads real places.

## Consequences

- An order skill now reports a rate. The example went from 100% to 22.5%.
- The size of one activation is still wrong. There is no traffic in a vacuum, so a skill is worth more there than in a field. Use the contested engine for value.
- The ranges are guesses, and a range that is too narrow now hides a skill.

## Discarded options

- An even draw over the range. A wide range would make "top 40%" skills more likely, which is backwards when a wide range means "not sure".
- A probability on top of the old filter. It cannot fix two order conditions that pass on two different places of the same range.
