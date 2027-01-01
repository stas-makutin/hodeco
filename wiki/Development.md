# Development

hodeco is an ordinary Rust workspace for the backend, contract, schedule engine, codec, and protocol crates, plus a second workspace for the egui UI. Protocol types, decoding, and scheduling are shared; transport and rendering stay on their respective sides.

## First hour

1. Read [How hodeco works](Concepts).
2. Run checks:

   ```sh
   cargo build --workspace
   cargo test --workspace
   ```

3. Run backend and UI separately (demo mode needs no gateway/controller):

   ```powershell
   cargo run -- run
   ```

   ```powershell
   cd hodeco-ui
   cargo run --bin hodeco-ui -- --demo
   ```

   Point UI at a live backend:

   ```powershell
   cd hodeco-ui
   cargo run --bin hodeco-ui -- --gateway-url ws://127.0.0.1:8180/api/ws
   ```

## Where to change things

| Changing… | Start in |
| --- | --- |
| Wire type, method name, error, config field | `hodeco-contract/` |
| Z-Wave/ZigBee decoding, frame building, definitions | `hodeco-zwave/`, `hodeco-zigbee/` (`definitions/` and `ui/` behind `ui` feature) |
| UI-side hex, decode result types, schema primitives | `hodeco-codec/` |
| HTTP routes, RPC handling, WebSocket behavior | `src/http/` |
| Serial services, discovery, message storage, logging | `src/services/`, `src/messages/`, `src/logging/` |
| Message/task/state/Thing history storage | `src/history/` |
| State collectors and Thing compilation | `src/states/`, `src/things/` |
| Tasks, schedules, commands, runs, hooks | `src/automation/` |
| Calendar, solar, repeat, jitter math | `hodeco-schedule/` |
| A UI screen or widget | `hodeco-ui/src/app/views/`, `hodeco-ui/src/ui/` |
| Wiki pages | `wiki/` |

## Workspace layout

| Path | Purpose |
| --- | --- |
| `src/` | Backend server, HTTP/WebSocket API, services, logging, history storage. |
| `tests/` | Backend integration tests, including wiki API coverage check. |
| `hodeco-contract/` | Shared wire types, DTOs, method names, errors, config schema, param metadata. |
| `hodeco-codec/` | UI-side hex helpers, parse/decode result types, descriptor schema types. |
| `hodeco-zwave/` | Z-Wave framing, state matching, Thing codecs, catalog, controller profiles; UI metadata behind `ui`. |
| `hodeco-zigbee/` | ZigBee framing; definitions/UI metadata behind `ui`; Thing codec catalog is empty. |
| `hodeco-schedule/` | Calendar, solar, repeat, jitter computation shared with UI. |
| `hodeco-ui/` | Separate workspace for egui admin/diagnostics frontend. |
| `wiki/` | Source for GitHub wiki. |
| `packaging/` | nFPM package definition. |

- Protocol definitions compile into static Rust descriptor tables (`&'static str` / `&'static [T]`).
- Gateway links only default-feature protocol modules: framing, structural wire builders, Z-Wave Thing codecs and required catalog metadata, controller profiles.
- UI descriptor tables, display strings, node-info helpers, builder presets, filters, and recognition support live behind the `ui` feature, enabled only by `hodeco-ui`.
- `hodeco-codec` is UI-side only. The `demo` feature of `hodeco-contract` adds fixture-only HTTP/TCP catalog entries, and its `ui` feature adds human-readable enum and schedule labels; both are enabled only by `hodeco-ui`. See [Protocol Metadata](Data-Files).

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

UI workspace checks:

```sh
cargo fmt --manifest-path hodeco-ui/Cargo.toml --all --check
cargo clippy --manifest-path hodeco-ui/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path hodeco-ui/Cargo.toml --all-targets
```

Cross-checks:

```sh
cargo check --target x86_64-unknown-linux-gnu --all-targets
cargo check -p hodeco-contract --target wasm32-unknown-unknown
```

### Real controller tests

Ignored Z-Wave test uses a real serial controller (`HODECO_SERIAL_PORT`, default `COM4`):

```powershell
$env:HODECO_SERIAL_PORT = "COM4"
cargo test --test real_controller -- --ignored --nocapture
```

ZigBee tests use `HODECO_ZIGBEE_PORT` (default `COM5`):

```powershell
$env:HODECO_ZIGBEE_PORT = "COM5"
cargo test --test real_zigbee -- --ignored --nocapture
```

## Frontend

```powershell
cd hodeco-ui
cargo run --bin hodeco-ui -- --demo
cargo run --bin hodeco-ui -- --gateway-url ws://127.0.0.1:8180/api/ws
```

Build web assets:

```powershell
.\scripts\build-web.ps1
```

```sh
./scripts/build-web.sh
```

Scripts need `wasm-bindgen` matching `hodeco-ui/Cargo.lock`, optionally `wasm-opt`, and on Linux/macOS `gzip` (PowerShell uses .NET compression). Output: raw assets plus gzip/Brotli sidecars. Licenses are packaged at package level, not inside `dist/`. Details: [hodeco-ui README](../blob/HEAD/hodeco-ui/README.md).

## Licenses

- Backend notices: [`THIRD-PARTY-LICENSES.md`](../blob/HEAD/THIRD-PARTY-LICENSES.md)
- Frontend notices: [`hodeco-ui/THIRD-PARTY-LICENSES.md`](../blob/HEAD/hodeco-ui/THIRD-PARTY-LICENSES.md)

Regenerate after dependency or workspace version changes:

```powershell
.\scripts\generate-licenses.ps1
```

```sh
./scripts/generate-licenses.sh
```

Both need `cargo-about`. Verify allow-list in `deny.toml`:

```sh
cargo deny check licenses
cargo deny --manifest-path hodeco-ui/Cargo.toml check licenses
```

## CI and releases

Branch/PR pushes do not run build/test workflows; wiki sync still runs on `master`/`main` for wiki changes. The release workflow on `v*` tags runs formatting, backend/protocol-UI/UI clippy and tests, a backend feature-boundary check, WASM contract check, web build, and cross-platform builds. It can be run manually without publishing.

See [`RELEASING.md`](../blob/HEAD/RELEASING.md) for targets, artifacts, and wiki token setup.

## Wiki

- Wiki pages are edited in `wiki/` and synced by `.github/workflows/wiki.yml` on pushes to `master`/`main` touching `wiki/`.
- `Home.md` is required; `_Sidebar.md` and `_Footer.md` are navigation helpers.
- The workflow replaces wiki contents, so edit in `wiki/`, not the GitHub wiki UI.
- Add new pages to `_Sidebar.md` and link them from `Home.md`.
- `tests/wiki.rs` checks that every RPC method, notification, and error code is documented.

## Related pages

- [How hodeco works](Concepts) — architecture in plain language.
- [Protocol Metadata](Data-Files) — compiled protocol crates.
- [Releases](Releases) — release artifacts.
- [HTTP API](HTTP-API) — API overview and index.
