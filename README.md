# honse-sim

`honse-sim` is a workspace written in [Blood](https://github.com/anomalyco/blood) for deterministic Uma Musume: Pretty Derby race simulation. It contains the simulation engine and its WebAssembly adapter.

## Workspace

| Package | Purpose |
|---|---|
| [`honse-sim`](honse-sim/) | The engine: mechanics, live-field races, synthetic races and comparisons. |
| [`honse-sim-wire`](honse-sim-wire/) | Reads and checks outside input, and writes results. |
| [`honse-sim-wasm`](honse-sim-wasm/) | The WebAssembly module and its JavaScript loader. |
| [`honse-sim-accuracy`](honse-sim-accuracy/) | Scores the engine against captured game races. |
| [`honse-sim-tasks`](honse-sim-tasks/) | Repository chores: gates, npm package, releases, docs split. |

## Requirements

- Blood 0.0.19 and Clang 16 or later. Blood's installer checks the SHA-256 of what it downloads. Then add `~/.blood/bin` to `PATH`.

  ```bash
  curl -fsSL https://raw.githubusercontent.com/anomalyco/blood/v0.0.19/tools/install/install.sh -o install.sh
  sh install.sh --version 0.0.19
  ```

- `wasm-ld`, to build the npm package: `brew install lld` or `apt-get install lld`.
- Node, to check the npm package.
- [git-cliff](https://git-cliff.org/docs/installation) 2.13.1, only to calculate a release version.

## Commands

Run all commands from the repository root.

```bash
blood check
blood lint
blood test
blood run honse-sim-accuracy
```

Run the local quality gates before you push a change.

```bash
blood run honse-sim-tasks -- gates
blood run honse-sim-tasks -- gates --quick
```

## npm package

Consumers install the generated WebAssembly package from npm.

```bash
npm install honse-sim
```

Build the package.

```bash
blood run honse-sim-tasks -- package
```

The script compiles the engine to WebAssembly, adds the loader and types from `honse-sim-wasm/js/`, and runs one captured race through the result. Generated files stay out of Git.

## Releases

Every `package.blood` and the npm package carry the same version. Calculate the next one from Conventional Commits and write it everywhere.

```bash
blood run honse-sim-tasks -- bump
```

The script uses [`cliff.toml`](cliff.toml) and commits after the latest `vX.Y.Z` tag. A `BREAKING CHANGE` footer or `!` increments the major version. A `feat` commit increments the minor version. Other included changes increment the patch version. Release commits do not increment the version. The initial version is `v0.1.1` because this repository does not have a Git release tag yet.

Review the version diff. Commit it to `main`, and run the full gates. Then start the manual [`Release`](.github/workflows/release.yml) workflow. The workflow reads the version from `honse-sim/package.blood`, validates it, and runs the gates and a package dry-run again. It creates an immutable version tag, publishes to npm with trusted publishing, and creates a GitHub Release with generated notes. Reruns resolve the existing tag and skip a version that npm already has.

Versions up to 0.13.0 were written in Rust. crates.io gets no new versions.

## Mechanics documentation

- [`docs/race-mechanics/`](docs/race-mechanics/) contains the detailed mechanics model.
- [`docs/race-mechanics/GLOBAL.md`](docs/race-mechanics/GLOBAL.md) contains formulas and known limitations.
- [`docs/simulation/decisions.md`](docs/simulation/decisions.md) explains the decisions behind the code, which has no comments.
- [`docs/simulation/patterns.md`](docs/simulation/patterns.md) describes how the engine runs a race.

Race mechanics are reverse-engineered and can contain errors. Update the mechanics documentation and cite the source when new evidence changes an implemented rule.

## License

The source and the npm package use the [GPL-3.0-only](LICENSE) license.
