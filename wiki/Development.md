# Development

Working on hodeco is mostly ordinary Rust: one Cargo workspace for the backend,
contract, schedule engine, codec, and protocol crates; a second workspace for the
egui UI. The
interesting part is the split between them — protocol types, decoding, and
scheduling are shared, while transport and rendering stay on their respective
sides.

If you are new to the code, start with this page's [first hour](#your-first-hour)
section, then use [Where to change things](#where-to-change-things) when you
know what you want to touch.

## Your first hour

1. Read [How hodeco works](Concepts) so the terms in the code match the terms in
   the docs.
2. Run the local checks once to make sure the toolchain works:

   ```sh
   cargo build --workspace
   cargo test --workspace
   ```

3. Run the backend and the UI separately. The UI's demo mode gives you a
   populated app without a gateway or a serial controller:

   ```powershell
   # terminal 1
   cargo run -- run
   ```

   ```powershell
   # terminal 2
   cd hodeco-ui
   cargo run --bin hodeco-ui -- --demo
   ```

4. Pick the area you want to change from the table below, and read the matching
   crate or module before editing.

The UI and backend can also run together. Start the backend, then point the UI
at it:

```powershell
cd hodeco-ui
cargo run --bin hodeco-ui -- --gateway-url ws://127.0.0.1:8180/api/ws
```

## Where to change things

| If you are changing… | Start in |
| --- | --- |
| A wire type, method name, error, or config field | `hodeco-contract/` |
| Z-Wave or ZigBee decoding, frame building, or definitions | `hodeco-zwave/`, `hodeco-zigbee/` (`definitions/` and `ui/` behind the `ui` feature for display, builder-preset, filter, and recognition helpers) |
| UI-side hex, decode result types, or schema primitives | `hodeco-codec/` |
| HTTP routes, RPC handling, WebSocket behavior | `src/http/` |
| Serial services, discovery, message storage, logging | `src/services/`, `src/messages/`, `src/logging/` |
| Message, task, state, and thing history storage | `src/history/` |
| Background state collectors and Thing compilation | `src/states/` |
| Things catalog, runtime, writes, and bulk planning | `src/things/` |
| Tasks, schedules, commands, run history, hooks | `src/automation/` |
| Calendar, solar, repeat, or jitter math | `hodeco-schedule/` |
| A UI screen or widget | `hodeco-ui/src/app/views/`, `hodeco-ui/src/ui/` |

## Workspace layout

| Path | Purpose |
| --- | --- |
| `src/` | Backend server, HTTP/WebSocket API, services, logging, and history storage. |
| `tests/` | Backend integration tests. |
| `hodeco-contract/` | Shared wire types, DTOs, method names, errors, config schema, and parameter metadata. |
| `hodeco-codec/` | UI-side hex helpers, parse/decode result types, and descriptor schema types. |
| `hodeco-zwave/` | Pure Z-Wave framing, state frame matching, Thing codecs, codec catalog, and controller profiles; static descriptor definitions, node-info helpers, and UI metadata behind the `ui` feature. |
| `hodeco-zigbee/` | Pure ZigBee framing; static definitions and UI metadata behind the `ui` feature; Thing codecs are planned. |
| `hodeco-schedule/` | Calendar, solar, repeat, and jitter computation shared with the UI. |
| `hodeco-ui/` | Separate workspace for the egui admin/diagnostics frontend. |
| `wiki/` | Source for the GitHub wiki. |
| `packaging/` | nFPM package definition used by the release workflow. |

Protocol definitions are compiled into `hodeco-zwave` and `hodeco-zigbee` as
static Rust descriptor tables (`&'static str` / `&'static [T]`). There are no
runtime protocol JSON files or override loaders. The gateway links only the
default-feature core modules (framing and structural wire builders, Z-Wave
Thing codecs and their backend-required catalog metadata, and controller
profiles); UI descriptor tables, display strings, node-info helpers, UI
message-builder presets, filters, and frame-recognition support live behind
each crate's optional `ui` feature, which only `hodeco-ui` enables.
`hodeco-codec` likewise holds UI-side primitives and is not linked into the
gateway. See [Protocol Metadata](Data-Files) for the crate boundaries.

## Build and test

```sh
cargo build --workspace
cargo test --workspace
cargo test -p hodeco-zwave --features ui
cargo test -p hodeco-zigbee --features ui
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p hodeco-zwave --features ui --all-targets -- -D warnings
cargo clippy -p hodeco-zigbee --features ui --all-targets -- -D warnings
```

The UI is a separate workspace, so run its checks separately:

```sh
cargo fmt --manifest-path hodeco-ui/Cargo.toml --all --check
cargo clippy --manifest-path hodeco-ui/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path hodeco-ui/Cargo.toml --all-targets
```

Cross-check the backend for Linux:

```sh
cargo check --target x86_64-unknown-linux-gnu --all-targets
```

Check the shared contract as a WASM-compatible dependency:

```sh
cargo check -p hodeco-contract --target wasm32-unknown-unknown
```

### Real controller test

The ignored Z-Wave test uses a real serial controller. Set
`HODECO_SERIAL_PORT` (default `COM4`):

```powershell
$env:HODECO_SERIAL_PORT = "COM4"
cargo test --test real_controller -- --ignored --nocapture
```

The ZigBee tests use `HODECO_ZIGBEE_PORT` (default `COM5`):

```powershell
$env:HODECO_ZIGBEE_PORT = "COM5"
cargo test --test real_zigbee -- --ignored --nocapture
```

## Frontend

The UI is a separate workspace. Build and run it with:

```powershell
cd hodeco-ui
cargo run --bin hodeco-ui -- --demo
cargo run --bin hodeco-ui -- --gateway-url ws://127.0.0.1:8180/api/ws
```

Build the web assets:

```powershell
.\scripts\build-web.ps1
```

```sh
./scripts/build-web.sh
```

The scripts need `wasm-bindgen` matching `hodeco-ui/Cargo.lock`, optionally
`wasm-opt`, and on Linux/macOS the `gzip` CLI (PowerShell uses .NET compression).
The result is raw assets and gzip sidecars, plus Brotli sidecars when a Brotli
tool is available; licenses are added at the package level, not inside `dist/`.
See the [UI README](../blob/HEAD/hodeco-ui/README.md) for details.

## Licenses

Third-party licenses and attribution notices are listed in
[`THIRD-PARTY-LICENSES.md`](../blob/HEAD/THIRD-PARTY-LICENSES.md) for the backend
and
[`hodeco-ui/THIRD-PARTY-LICENSES.md`](../blob/HEAD/hodeco-ui/THIRD-PARTY-LICENSES.md)
for the frontend. Regenerate both after a dependency change:

```powershell
.\scripts\generate-licenses.ps1
```

```sh
./scripts/generate-licenses.sh
```

Both scripts require `cargo-about`. The allow-list in `deny.toml` is verified
with:

```sh
cargo deny check licenses
cargo deny --manifest-path hodeco-ui/Cargo.toml check licenses
```

## CI and releases

Ordinary branch and pull-request pushes do not run the build/test workflow; the
wiki sync workflow still runs for wiki changes on `master`/`main`. The release
workflow runs formatting for both workspaces, backend, protocol-UI, and UI
clippy and tests, the WASM contract check, the web build, and cross-platform
builds when a `v*` tag is pushed. It can also be run manually from the Actions
tab without publishing.

See [`RELEASING.md`](../blob/HEAD/RELEASING.md) for the target list, artifact
layout, and the wiki token setup.

## Wiki

Wiki pages are edited in `wiki/` and synced to the GitHub wiki by
`.github/workflows/wiki.yml` on pushes to `master` (or `main`) that touch
`wiki/`. `Home.md` is required; `_Sidebar.md` and `_Footer.md` are wiki
navigation helpers.

The workflow treats `wiki/` as the source of truth and replaces the wiki
contents, so edit pages in `wiki/` rather than in the GitHub wiki UI. If you add
a page, add it to `_Sidebar.md` and link it from `Home.md` so readers can find
it.

## Related pages

- [How hodeco works](Concepts) — the architecture in plain language.
- [Protocol Metadata](Data-Files) — compiled protocol crates and definitions.
- [Releases](Releases) — what the release workflow produces.
