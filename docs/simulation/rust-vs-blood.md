# Rust engine and Blood engine compared

Measured on 2026-12-23. Rust is torena-hub at `b11802ae` (0.43.0, Rust 1.97.0). Blood is this repository at `f64dbb7` (Blood 0.0.19). At those commits both follow the same race rules except one, so they do the same work. The correctness section also covers the fixes made after that.

**Verdict:** the port was worth it for speed, size and simplicity. The engine is 1.5 to 3 times faster in most jobs, with about half the code and no outside packages. The price is a young language and far fewer tests.

## Speed

Milliseconds per simulated round in Node, lower is better. Each value is the middle of 5 runs over 11 captured races, repeated in 3 fresh processes. The 3 processes agreed within 2%.

| Job | Rust | Blood | Blood is |
|---|---:|---:|---|
| Race simulation, 9 runners | 11.0 | 6.6 | 1.7x faster |
| Contested compare, 9 runners | 6.4 | 4.4 | 1.5x faster |
| Single runner without a field | 1.78 | 0.60 | 2.9x faster |
| Skill ranking, 6 candidates | 2.76 | 2.67 | about the same |
| One full replay | 7.7 | 7.1 | 1.1x faster |

The Rust package builds its WebAssembly layer for size, so I also built all of it for speed. That gained 3% at most and changes nothing above.

Outside the browser, the accuracy tool ran 9 races at 20 seeds in 1.15 s with Blood and 2.67 s with Rust (2.3x faster). It printed the same 18 score lines for both.

## Size

| | Rust | Blood | Change |
|---|---:|---:|---|
| Download, Brotli (`.wasm` + `.js`) | 242 KB | 209 KB | 14% less |
| `.wasm` on disk | 899 KB | 841 KB | 7% less |
| Memory after the speed test | 4.7 MB | 5.9 MB | 25% more |

## Code

Lines without blanks and comments.

| | Rust | Blood |
|---|---:|---:|
| Engine and WebAssembly layer | 18,421 | 8,867 |
| Comment lines in them | 5,978 | 11 |
| Outside packages in the lock file | 29 | 0 |

- The Rust count leaves out the skill region tool (256 lines), which this repository does not have.
- Part of the gap is layout: Blood lines hold more. Counted in characters, still with that tool, Blood is 41% smaller.
- The Blood count has 310 lines of JavaScript written by hand. Rust generates that file. Here a person must keep it in step with the engine.

## Working on it

| | Rust | Blood |
|---|---:|---:|
| Build the package, from nothing | 13.8 s | 2.2 s |
| Build it again after a small edit | 11.1 s | 0.5 s |
| Check types, from nothing | 5.7 s | 0.5 s |
| Build and run the tests, from nothing | 17.8 s | 10.3 s |
| Toolchain on disk | 1.7 GB | 212 MB |

- The Rust build includes `wasm-opt`. The Blood build leaves out the check of the built package in Node, which our `package` task adds.
- The Rust test run has 552 tests and the Blood one has 90, so those times are not for the same work.
- Blood still needs `wasm-ld` from another toolchain.
- The build, release and docs scripts were Bash and Python. Now they are Blood.

## Correctness

- **Same results:** after both sides fixed the bugs below, 1,364 comparisons over the 62 captured races gave no difference. Half used the races as captured, half used random new conditions, targets and durations. Nothing was left out.
- **Bugs found:** writing the engine twice exposed five in Rust: repeated skill events in replays, activation rates up to 200%, a "longer rush" debuff that hit teammates, vision effects logged twice, and gold skills that could activate each other without end. All five are fixed there.
- **Bugs in both:** effects with a duration of -1 ended at once instead of lasting to the finish. A gold activated by another gold could also fire twice in Blood. Both engines have the fixes now.
- That gain came from having two engines to compare, not from Blood itself.

## What we lost

- **Tests.** 552 became 90, and test code went from about 13,900 lines to 1,033, without the accuracy tools. Many Rust tests check one small rule each. Here the captured races and the comparison with Rust carry more of that weight, and the comparison is not a permanent test.
- **Maturity.** Blood is pre-alpha and may break code between versions. We are pinned to 0.0.19.
- **People and tools.** Few people know Blood, and Rust has more editor support, packages and answers online.
- **Two exports** used by the site: `WasmSkillRegionEvaluator` and `lastPanicMessage`. torena-hub cannot switch to this package without them.
- **One more copy.** While torena-hub keeps its Rust engine, each new rule must be written twice.

## How sure this is

- The speed numbers come from one computer (Apple M4 Max, Node 26) that was also doing other work. No browser was measured.
- The port also changed the design: one race loop instead of two, and other data layouts. These numbers do not show how much of the gain is the language. A Rust rewrite with the new design might win some of it too.
- Builds and tests were timed once.

## Update (2026-12-30, after Rust #92-#94 and Blood parity port)

Both engines now match at torena-hub `a28c1156` (inside-blocked force-in rule, 77 captures including 15 Pisces Cup `10504` races with 1-indexed popularity, `WasmSkillRegionEvaluator`, `lastPanicMessage`, plus the per-tick bookkeeping and single-pass neighbor-scan optimizations from #93 and #94).

Measured in 3 fresh Node processes (median of 5 runs over 15 captures, 4 samples each):

| Job | Rust (`a28c1156`) | Blood (`--release --opt 3`) | Difference |
|---|---:|---:|---|
| Race simulation, 9 runners | 4.08 ms | 4.75 ms | Rust 1.16x faster |
| Site race (all 9 focused) | 5.04 ms | 5.50 ms | Rust 1.09x faster |
| Contested compare, 9 runners | 4.63 ms | 5.07 ms | Rust 1.10x faster |
| Single runner (solo compare) | 0.39 ms | 0.41 ms | ~same (Rust 1.05x) |
| Skill ranking, 6 candidates | 1.54 ms | 1.59 ms | ~same (Rust 1.03x) |
| One full replay | 4.93 ms | 5.19 ms | ~same (Rust 1.05x) |

| | Rust | Blood | Change |
|---|---:|---:|---|
| Download, Brotli (`.wasm` + `.js`) | 230 KB | 210 KB | 9% less |
| `.wasm` + `.js` on disk | 891 KB | 856 KB | 4% less |
| WASM linear memory after test | 6.6 MB | 12.1 MB | 82% more |

Once Rust stopped allocating and hashing on unchanged ticks (#93/#94), the earlier 1.5-2.9x Blood speed lead flipped to a small Rust edge (~3-16%, helped by Full LTO + `wasm-opt` vs Blood's ThinLTO). Blood still wins on rebuild speed, bundle size, code size (~half), and zero external dependencies, and now has full export parity and bit-identical output across all 77 captures.

## What to do next

1. Run the accuracy tool with `blood run --release honse-sim-accuracy`. The default build is not optimized: the full check took 174 s, and 20 s with `--release`, with the same result.
2. Move the most useful Rust tests over, starting with single rules that the captured races rarely touch.
3. Decide if torena-hub moves to the Blood engine. That ends the double work, and it needs the two missing exports first.
