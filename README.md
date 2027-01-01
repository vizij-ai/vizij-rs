# Vizij

> **Give your robot a face.** Vizij renders and drives expressive, animated
> faces — as a native app, in the browser, or headless on a robot — from one
> portable face asset.

The heart of this repository is the **`vizij` app**: point it at a face GLB and
it runs the face as a live device — rendering it, executing its behavior
graphs, and serving its control surfaces.

## Run it

```bash
cargo run -p vizij -- --glb path/to/face.glb
```

A window opens with the face — alive, not a picture. By default the app:

- executes the face's own graphs from the embedded `VIZIJ_bundle` (rig, pose
  drivers, programs — the authored idle program autoplays);
- exposes the **[face standard](docs/face-standard.md)** vocabulary: write a
  `standard/vizij/*` control (gaze, expressions, visemes, FACS muscles) and the
  face performs it, whatever its rig;
- composes the **[ROS4HRI](docs/ros4hri.md) mapping**, so the face understands
  the ROS4HRI face vocabulary out of the box (`--no-ros4hri` opts out);
- registers the **`say` speech skill** — text-to-speech with the lips driven
  from the visemes it streams; by default the AWS-backed cloud provider (zero
  setup, no credentials in the app), build with `--features tts-piper` to
  speak fully locally through Piper, or register a provider of your own — and
  the **`play_viseme` skill**, one viseme shape through its envelope; the
  fifteen viseme weights are plain inputs a lipsync source of yours may drive
  directly; see [Speech (TTS)](crates/vizij/README.md#speech-tts)
  and [Skills](docs/skills.md);
- serves arora's local WebSocket bridge for live control and inspection.

### On a ROS 2 robot

Check `vizij --help` for `--ros2`. The desktop release build enables
`studio`, which does not include ROS 2. For DDS, build from source with
`ros2` (alias for `ros2-dds`). For Zenoh, see the
[ROS 2 build and interface guide](docs/ros4hri.md#choosing-a-client).

```bash
cargo run --locked -p vizij --features ros2 -- --glb path/to/face.glb --frame-rate 15 --ros2
```

With the ROS4HRI profile enabled, the device exposes these interfaces.

- **typed input topics** — `/skill/set_expression`, `/robot_face/look_at`,
  `/tts/viseme` and `/tts/visemes` feed the `standard/ros4hri/*` keys.
  To request speech, use the `/skill/say` action.
- **the `/skill/look_at` action** (`interaction_skills/LookAt`) — goal-driven
  gaze with tracking, glances, reset, priorities, and standard error codes;
- **the face image** on `/robot_face/image_raw/compressed` (a
  `sensor_msgs/CompressedImage`, PNG at 15 Hz in this example, off by default, `--frame-format raw` for a
  `sensor_msgs/Image` on `/robot_face/image_raw`) — `rqt_image_view` shows the
  face;
- **data topics** under `/<namespace>/keys/<path>` — every other store key
  published, and the face's free inputs (what no graph writes) subscribed as
  `std_msgs` where representable. Check each type with `ros2 topic info -v`.
  Valence and arousal use `Float32`.

[ROS4HRI support](docs/ros4hri.md) documents the full contract;
[the app README](crates/vizij/README.md) documents every flag.

### Headless

```bash
cargo run -p vizij -- --glb path/to/face.glb --snapshot out.png --size 763x760
cargo run -p vizij -- --glb path/to/face.glb --headless --frame-rate 15
```

One frame rendered offscreen to PNG, or a windowless device streaming rendered
frames into the store — same behavior, no display. Headless is for streaming
the face somewhere: over the device's bridges, and on the face image topic
when exposed as ROS4HRI (`--ros2`). Frames are off at startup: a client turns
them on, off or to another rate by writing the device's
`display/face/frame_rate` (frames per second, at most 30), and `--frame-rate`
is the rate it starts at. A device under `--ros2 --no-ros4hri` publishes no
frame.

### Speech (TTS)

The device registers a **`say(text, voice) → Status`** skill that synthesizes
speech, plays it, and drives the face's lips from the viseme at the audio
playhead. Hear the provider directly:

```bash
cargo run -p vizij --example say -- "Hello, world!"
cargo run -p vizij --features tts-piper --example say -- "Hello, world!"  # local Piper
```

Provider setup — the fully-local Piper build, pointing the cloud provider at
your own AWS-backed deployment, and where text enters — is in
[the app README](crates/vizij/README.md#speech-tts).

## What it supports

| Capability | Where it's documented |
|---|---|
| The face-standard control vocabulary (gaze & lids, expressions, visemes, FACS muscle tier) | [face standard](docs/face-standard.md) |
| ROS4HRI: typed face topics **and** the `/skill/look_at` gaze action | [ROS4HRI support](docs/ros4hri.md) |
| Skills: goal-driven behaviors shipped as editable graph fragments, overridable per face — gaze, and the two viseme players | [Skills](docs/skills.md) |
| Speech: the `say` skill, lips driven live — local Piper or the AWS-backed cloud provider | [Speech (TTS)](crates/vizij/README.md#speech-tts) |
| Animation clips + node-graph programs from the face's `VIZIJ_bundle` | [the app README](crates/vizij/README.md) |
| Bridges: local WebSocket (always on), ROS 2 (`--ros2`), Semio Studio (the `studio` build, unless `--no-studio`) | [the app README](crates/vizij/README.md) |
| Headless rendering: one-shot snapshots or frames-to-store | [the app README](crates/vizij/README.md) |
| Face assets as GLB bundles: inspect, pack, validate coverage (L0–L3) | [`vizij-bundle`](crates/tools/vizij-bundle/README.md) |

## Find your use case

| I want to… | Start here |
|---|---|
| Show a face on a robot, drive it from ROS 2 | the [`vizij` app](crates/vizij/README.md) + [ROS4HRI support](docs/ros4hri.md) |
| Author or edit a face (design, rig, animate, program) | the **authoring app** in [vizij-web](https://github.com/vizij-ai/vizij-web) (`apps/vizij-authoring`) |
| Show a face on a desktop or kiosk | the [`vizij` app](crates/vizij/README.md), released with installers per OS ([installing a release](crates/vizij/README.md#installing-a-release)) |
| Show a face on an Android tablet | **[vizij-standalone](https://github.com/vizij-ai/vizij-web/tree/main/apps/vizij-standalone)** (vizij-web) |
| Embed a live face in my own web app | [`@vizij/runtime`](npm/@vizij/runtime/README.md) (the browser device) + the React packages in [vizij-web](https://github.com/vizij-ai/vizij-web) |
| Pilot faces from [Semio Studio](https://studio.semio.ai) | the `studio` build of the app, enrolled from its settings pane ([app README](crates/vizij/README.md)), or the standalone's studio-bridge build |
| Pack, validate, or embed profiles and mappings into face assets | [`vizij-bundle`](crates/tools/vizij-bundle/README.md) — the model: [profiles and mappings](docs/profiles-and-mappings.md) |
| Use the node-graph engine on its own | [vizij-graph-core](crates/node-graph/vizij-graph-core/README.md), or its [npm wrapper](#domain-stacks) |
| Play keyframe animations on their own | Arora's [`arora-animation`](https://crates.io/crates/arora-animation) (the engine) and [`arora-animation-module`](https://crates.io/crates/arora-animation-module) (`@arora/animation`, the module a Vizij device links) |

The rest of this README covers developing in the workspace itself.

---

## Table of Contents

1. [Toolchain & Requirements](#toolchain--requirements)
2. [Setup](#setup)
3. [Common Workflows](#common-workflows)
4. [Testing](#testing)
5. [Publishing & Versioning](#publishing--versioning)
6. [Workspace Layout](#workspace-layout)
7. [Domain Stacks](#domain-stacks)
8. [Development Tips](#development-tips)
9. [Reference Documentation](#reference-documentation)

---

## Toolchain & Requirements

- **Rust**: Stable toolchain via [rustup](https://rustup.rs/) plus the `wasm32-unknown-unknown` target.
- **Node.js**: v18 or newer (v20 recommended) with Corepack enabled (`corepack enable`).
- **pnpm**: v9.x (locked at `pnpm-lock.yaml`).
- **wasm-pack** & **wasm-bindgen-cli**: `cargo install wasm-pack wasm-bindgen-cli`
- Optional: `cargo-watch` (required for `pnpm run watch:wasm:*` scripts), `just`, or other workflow helpers.

Ensure Git LFS is configured if you pull large fixture assets.

---

## Setup

Clone the repo and install dependencies the first time you work with the workspace:

```bash
git clone https://github.com/vizij-ai/vizij-rs.git
cd vizij-rs

corepack enable
pnpm install               # install npm workspace deps (wasm wrappers, scripts)
cargo fetch                # prefetch Rust dependencies (optional but speeds CI)
rustup target add wasm32-unknown-unknown
cargo install cargo-watch --locked   # optional: required for pnpm run watch:wasm:*
pnpm run build:shared               # build support packages (@vizij/value-json, @vizij/test-fixtures, @vizij/wasm-loader)
```

Install the shared git hooks (formatting, clippy, tests):

```bash
bash scripts/install-git-hooks.sh
```

Hooks can be extended using the `HOOK_RUN_*` environment variables documented in `scripts/hook-tasks.sh`. Don't bypass them: a hook failing on code you did not touch points at a dirty checkout or stale generated files, and that is what to fix.

---

## Common Workflows

### Build all crates and wrappers

```bash
# remember to install first
pnpm run build
```

This command runs the Rust workspace build, each WASM build, and the shared npm package builds (`@vizij/value-json`, `@vizij/wasm-loader`, `@vizij/test-fixtures`). Under the hood `build:rust` runs `cargo build --all-features --all-targets`, and the WASM scripts write their generated artifacts directly into `npm/@vizij/*/pkg/`.

### Build a specific WASM stack

```bash
pnpm run build:wasm:graph
pnpm run build:wasm:runtime
```

Each script invokes the corresponding Node helper in `scripts/`, which runs `wasm-pack build --target web --release` for the matching crate and writes the generated JS + `.wasm` artifacts into the npm package's `pkg/` directory.

### Continuous rebuilds during development

The node graph's WASM build has a watch script that relies on `cargo-watch`:

```bash
pnpm run watch:wasm:graph
```

These scripts rebuild the WASM artefacts whenever source files change. For short-lived experiments you can still publish a global link via the `link:wasm:*` scripts, but the recommended flow is:

1. Build the desired stack(s) here (`pnpm run build:wasm:graph` etc.).
2. In `vizij-web`, run `pnpm run wasm:link` (or `WASM_PKGS="node-graph" pnpm run wasm:link`) to point the workspace at these builds.
3. Use `pnpm run wasm:status` in `vizij-web` to confirm the resolution, and `pnpm run wasm:unlink` when you want to return to the published packages.

This keeps the published versions as the default source of truth while still allowing synchronous iteration when necessary.

### Shared npm packages

The support packages (`@vizij/value-json`, `@vizij/test-fixtures`, `@vizij/wasm-loader`) share the build flow, but only `@vizij/value-json` currently has a standalone test script:

```bash
pnpm run build:shared   # rebuild support packages after API/fixture changes
pnpm run test:shared    # runs the current shared-package test target (@vizij/value-json)
pnpm run link:value-json
```

Use `pnpm run link:value-json` (or the aggregate `pnpm run link:wasm`) when you need to exercise local builds inside `vizij-web`.

### Generate API docs locally

Build the publishable docs site locally with:

```bash
pnpm run docs:site
```

That command generates:

- Rust API docs in `target/docs-rust/doc`
- TypeDoc output in `target/docs-typedoc`
- a publishable combined site in `target/docs-site`

The GitHub Actions docs workflow publishes `target/docs-site` to GitHub Pages from `main` and uploads it as an artifact for pull requests.

---

## Fixture Catalog

- `fixtures/manifest.json` is the single source of truth for animation, node-graph, and orchestration fixture names.
- The Rust crate [`vizij-test-fixtures`](crates/test-fixtures/vizij-test-fixtures/README.md) exposes helpers to load fixtures by name (JSON strings, strongly typed values, filesystem paths).
- The npm package [`@vizij/test-fixtures`](npm/@vizij/test-fixtures/README.md) mirrors the same manifest for browser/Node consumers; rebuild it with `pnpm run build:shared`.
- Adding fixtures? Update the manifest, include representative tests, and bump both the Rust crate and npm package versions together.

---

## Testing

Rust tests are colocated with their crates. To run the full test suite:

```bash
pnpm run test:rust        # cargo test --workspace --all-features
pnpm run check:rust       # fmt --check, clippy, build, and test
pnpm run test             # rust tests + wasm wrapper tests + test:shared
pnpm run test:wasm        # wrapper package test suites
```

Per-crate runs are equally useful:

```bash
cargo test -p vizij-graph-core
```

The wrapper packages exercise their generated bindings through package-level test scripts:

```bash
pnpm --filter "@vizij/node-graph" test
```

Fixtures live in `fixtures/` for repeatable scenario testing. Use them in integration tests or in downstream applications via `npm/@vizij/test-fixtures`.

---

### Performance baselines (Node/WASM)

- Canonical scenarios live in `fixtures/perf_scenarios` (hashes tracked in `fixtures/perf_scenarios/index.json`).
- Build wasm once: `pnpm run build:wasm`
- Full run (appends table rows in `../vizij_docs/current_documentation/perf_baselines.md` when that companion checkout exists): `pnpm run perf:wasm`
- Verify-only (no append, warns on signature/variance drift): `pnpm run perf:wasm:verify`
- CI smoke uses: `SMOKE=1 VERIFY_ONLY=1 pnpm run perf:smoke`
- Update goldens intentionally: `UPDATE_GOLDEN=1 pnpm run perf:wasm`

Scenarios cover: tiny smoke, defaults-only, kitchen mid (25 blocks), and kitchen heavy (500 blocks). Each run records samples, warmup, steps, dt, ABI, build type, commit, and signatures.

---

## Quality Gates

Before landing changes, run the same checks that CI enforces:

- `./.githooks/pre-commit` – `cargo fmt --all` plus clippy.
- `./.githooks/pre-push` – fmt check, clippy, rust tests, and node registry verification.
- `pnpm run build` – workspace build, wasm bundles, shared packages.
- `pnpm run test` – rust tests, wasm wrapper tests, and the current shared-package test target.
- `pnpm run check:rust` – aligns with the full Rust CI pipeline.
- `pnpm run build:wasm:<stack>` – rebuild specific stacks touched by your changes.
- `bash scripts/dry-run-release.sh` – preflight before publishing crates/npm packages.

Document skipped steps in PR descriptions so reviewers have the right context.

---

### Verifying Hooks

To ensure your git hooks are correctly installed, run:

```bash
./scripts/doctor.sh
```

If the check fails, run `./scripts/install-git-hooks.sh` to fix it.

### Publishing & Versioning

npm packages and crates publish **from CI when their version reaches `main`**: a
publishable `@vizij/*` package or crate whose version on `main` is not on its
registry yet is published, and one already there is skipped, so re-runs are
safe.

- **npm:** [`publish-npm.yml`](.github/workflows/publish-npm.yml) runs on every
  push to `main` that touches `npm/**`, and on `workflow_dispatch` (optionally
  for one package). It runs [`scripts/ci-publish.mjs`](scripts/ci-publish.mjs),
  which asks the registry package by package, builds only what it will publish
  (a wasm wrapper from its crates first), and publishes a prerelease version
  (`3.0.0-alpha.0`) under its own dist-tag, so `latest` keeps the last release.
  `node scripts/ci-publish.mjs --dry-run` lists what it would publish.
- **crates:** [`publish-crates.yml`](.github/workflows/publish-crates.yml) runs on
  every push to `main` that touches a crate's `Cargo.toml`, and on
  `workflow_dispatch`. It publishes the crates it lists, in dependency order.

Authentication is trusted publishing (OIDC) on both registries, with no token in
the repository's secrets: each `@vizij/*` package names `publish-npm.yml` as its
trusted publisher, and each crate names `publish-crates.yml`. **Do not rename
either file**; a renamed one publishes nothing until every trusted publisher is
reconfigured. Trusted publishing cannot create a package or a crate, so a new
one's first version is published by hand, and the workflows handle every later
one. Each publishable npm package has `"private": false` and a
`publishConfig.access` entry.

#### Releasing a change

- **npm:** in your PR, run `pnpm changeset` and commit the generated
  `.changeset/*.md`, written for a reader of the changelog. Once it merges,
  [`release.yml`](.github/workflows/release.yml) opens or updates a **Version
  Packages** PR that applies every pending changeset: the version bumps, patch
  bumps cascaded to workspace dependents, and the `CHANGELOG.md` entries.
  Merging that PR lands the versions on `main`, and `publish-npm.yml` publishes
  them. A package on a prerelease version is bumped by hand instead, because a
  changeset turns `3.0.0-alpha.0` into `3.0.0` whatever the bump.
- **crates:** bump the version in the crate's `Cargo.toml` and add its
  `CHANGELOG.md` entry in the PR; merging it publishes the crate.

---

## Workspace Layout

```
vizij-rs/
├─ crates/
│  ├─ api/
│  │  ├─ vizij-api-core            # Shared Value/Shape/TypedPath types
│  │  └─ vizij-api-wasm            # wasm-bindgen helpers for Value/WriteBatch JSON
│  ├─ node-graph/
│  │  ├─ vizij-graph-core          # Node graph format and its evaluation on the behavior tree
│  │  ├─ vizij-graph-wasm          # wasm-bindgen binding
│  │  └─ vizij-graph-registry-export # Registry export utility used by npm tooling
│  ├─ interop/                     # Adapters that run the Vizij stacks on Arora seams
│  │  ├─ vizij-arora               # Vizij↔Arora Value interop (identity + Shape.meta sidecar)
│  │  ├─ vizij-arora-store         # Vizij Blackboard exposed as an Arora DataStore
│  │  ├─ vizij-arora-hal           # Vizij rig presented as an Arora HAL
│  │  ├─ vizij-arora-behavior      # Vizij node graph as an Arora behavior interpreter
│  │  ├─ vizij-arora-host          # Bundle composition, face standard, profiles & mappings (ROS4HRI), skills
│  │  └─ vizij-animation-artifact  # Writes arora-animation-module's module directory: the guest @vizij/runtime's tests load
│  ├─ tools/
│  │  └─ vizij-bundle              # Face-GLB bundle tool: inspect/pack/validate, declare profiles, embed mappings
│  ├─ vizij                        # The view and the device on every target: the desktop app (cargo run), the browser module (@vizij/runtime)
│  └─ test-fixtures/
│     └─ vizij-test-fixtures       # Loads JSON fixtures referenced across stacks
├─ npm/
│  ├─ @vizij/node-graph            # Wrapper around `vizij-graph-wasm`
│  ├─ @vizij/runtime               # Vizij faces in the browser: the view and the device in one wasm module
│  ├─ @vizij/test-fixtures         # Browser bundle of shared JSON fixtures
│  ├─ @vizij/value-json            # Shared JSON coercion helpers
│  └─ @vizij/wasm-loader           # Loader that enforces ABI compatibility
├─ fixtures/                       # Sample graphs and animations (+ manifest)
└─ scripts/                        # Build, watch, and release helpers
```

The major runtime crates and npm packages include dedicated READMEs with domain-specific guidance; the top-level README focuses on cross-cutting processes.

---

## Domain Stacks

Each domain ships as a **core crate** with deterministic runtime logic plus a
**WASM binding** re-exported through the matching `npm/@vizij/*` wrapper
package.

| Stack          | Core Crate               | WASM Binding               | npm wrapper                  |
| -------------- | ------------------------ | -------------------------- | ---------------------------- |
| Node graph     | `vizij-graph-core`       | `vizij-graph-wasm`         | `@vizij/node-graph`     |
| Test fixtures  | `vizij-test-fixtures`    | —                          | `@vizij/test-fixtures`       |

Shared API crates (`vizij-api-core`, `vizij-api-wasm`) provide the Value/Shape/TypedPath contract that keeps the stacks interoperable. A node graph runs on arora-sdk's behavior tree: `vizij-graph-core` translates it into a tree's detached nodes, calls of arora-sdk's `arora-dataflow-nodes` functions.
`vizij-test-fixtures` exposes the JSON assets defined under `fixtures/`, while `vizij-graph-registry-export` supports registry generation for the node-graph npm tooling.

Each WASM crate exposes a stable `abi_version()` (currently `2`); the npm wrappers verify this at runtime and instruct you to rebuild if versions drift.

### Interop (Arora)

The `crates/interop/*` family adapts the Vizij stacks onto Arora runtime seams so a Vizij runtime can run as an Arora device (browser or native). These crates are internal to the workspace; only the wasm-facing ones ship an npm package.

| Crate | Purpose | npm package |
| ------------------------ | ---------------------------------------------------------------------- | -------------------------- |
| `vizij-arora`            | Vizij↔Arora `Value` interop: identity passthroughs + `Shape.meta` sidecar helpers. | — |
| `vizij-arora-store`      | Vizij Blackboard exposed as an Arora `DataStore`.                      | — |
| `vizij-arora-hal`        | Vizij rig presented as an Arora HAL.                                   | — |
| `vizij-arora-behavior`   | Vizij node graph driven as an Arora behavior interpreter.              | — |
| `vizij-arora-host`       | Composes a face's bundle graphs; hosts the [face standard](docs/face-standard.md) vocabulary, the [profiles and mappings](docs/profiles-and-mappings.md) registries (incl. [ROS4HRI](docs/ros4hri.md)), and the skills registry. | — |
| `vizij-animation-artifact` | Writes `arora-animation-module`'s module directory (header, records, guest): the guest `@vizij/runtime`'s tests load. | — |
| `vizij`                  | The Bevy view and the arora device of a face, on every target: the desktop binary, the browser module (its `web` module). | `@vizij/runtime` |

### Support Packages

| Package | Purpose |
|---------|---------|
| `@vizij/value-json` | TypeScript helpers that normalise Value/Shape payloads to match `vizij-api-core`. |
| `@vizij/test-fixtures` | Workspace package that bundles the shared fixture manifest + JSON for browsers and Node tooling. |
| `@vizij/wasm-loader` | Shared loader that caches wasm-bindgen modules, resolves `file://` URLs, and enforces ABI checks. |

These packages build quickly (`pnpm run build:shared`) and should be rebuilt whenever fixtures or API contracts change.

---

## Development Tips

- **ABI mismatches**: If you see `ABI mismatch: expected 2` from a wasm wrapper, rebuild the Rust crate and rerun `pnpm run build:wasm:<stack>` to regenerate JS glue.
- **Time-dependent nodes**: a graph host sets `t`/`dt` on its `TreeRuntime` before each evaluation, as `ProcessingGraph` and `vizij-graph-wasm` do.
- **URDF features**: Enable the `urdf_ik` feature on `vizij-graph-core` if you need robotics nodes in native builds (`cargo build -p vizij-graph-core --features urdf_ik`). The WASM package ships with the feature enabled by default.
- **Fixtures**: The `fixtures/` directory includes ready-to-use JSON files for graphs and animations. They are mirrored into `npm/@vizij/test-fixtures` for web consumers.

---

## Documentation Maintenance

- Keep `ROADMAP.md` aligned with the state of the codebase—move completed work out as soon as it lands.
- When adding new stacks or support packages, update this README, `AGENTS.md`, and the relevant per-crate `agents.md` files so coding agents stay in sync.
- Treat README updates as part of your definition of done: if behaviour changes, explain it where future contributors expect to find it.

---

## Reference Documentation

- Hosted API docs site (published from `main`): <https://vizij-ai.github.io/vizij-rs/>
- Rust API index: <https://vizij-ai.github.io/vizij-rs/rust/>
- npm API index: <https://vizij-ai.github.io/vizij-rs/npm/>

### Crate & Package Guides

- [vizij/README](crates/vizij/README.md) — the native app (the `vizij` binary)
- [Face standard](docs/face-standard.md) & [ROS4HRI support](docs/ros4hri.md)
- [vizij-bundle/README](crates/tools/vizij-bundle/README.md) — the face-GLB bundle tool
- [vizij-graph-core/README](crates/node-graph/vizij-graph-core/README.md)
- [vizij-api-core/README](crates/api/vizij-api-core/README.md)
- [vizij-test-fixtures/README](crates/test-fixtures/vizij-test-fixtures/README.md)
- [@vizij/node-graph/README](npm/@vizij/node-graph/README.md)
- [@vizij/value-json/README](npm/@vizij/value-json/README.md)
- [@vizij/test-fixtures/README](npm/@vizij/test-fixtures/README.md)
- [@vizij/wasm-loader/README](npm/@vizij/wasm-loader/README.md)

If you notice gaps or outdated instructions, please open an issue or ping the Vizij runtime team. High-quality documentation is as critical as the code it describes.

---

## Planning & Roadmap

High-level initiatives, open questions, and cross-stack follow-ups live in [ROADMAP.md](ROADMAP.md). Update it alongside feature work so contributors have an accurate view of what is in flight and what still needs owners.
