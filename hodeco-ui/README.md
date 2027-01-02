# hodeco-ui

`hodeco-ui` is the egui-based admin and diagnostics frontend for the
[`hodeco`](../README.md) gateway. It is a separate Cargo workspace under
`hodeco-ui/` and uses `hodeco-contract` for the wire protocol,
`hodeco-codec` for UI-side codec primitives, `hodeco-zwave` and
`hodeco-zigbee` (with the `ui` feature) for protocol definitions, decoding, and
builder metadata, and `hodeco-schedule` for schedule previews and demo fixtures.

You usually do not need to build it. Release archives and packages include the
compiled web UI, and the gateway serves it at the same address as the API.

- New to hodeco? Start with [Getting Started](../wiki/Getting-Started.md) and
  the [wiki home](../wiki/Home.md).
- Working on the UI? Jump to [Run natively](#run-natively) and
  [Build the web bundle](#build-the-web-bundle).
- Looking for protocol metadata? It lives in the `hodeco-zwave` and
  `hodeco-zigbee` crates; runtime JSON overrides were removed.

## What is in the UI

The UI is an admin and diagnostics app, not a separate service. It connects to
the gateway over one WebSocket and covers:

**Operate**

- Networks, services, and discovery, with a read-only network list and
  selected-network details (Info and clickable Things tabs, including technical
  info where available), full service management, and parameter editors that
  use the same `ParamDef` metadata as the gateway.
- Message history with a virtualized, gateway-filtered table and offset-window
  paging over the full retained history.
- A Send message builder driven by the static protocol crate definitions.
- Things with a compact searchable list (an optional **Group by location**
  checkbox, off by default, groups locations including `No location` with a
  **Collapse all**/**Expand all** button when enabled), searchable multi-select
  scope filtering with inline removable chips, and a detail view with a fixed
  header (summary, scopes, history limits, compact bindings with runtime status,
  and **Poll all**/**Edit**/**History log**/**Delete** actions), **Properties**,
  **Actions**, **Events**, and **Metadata** tabs, a merged resizable
  latest-property table with no paging and filter chips (**All**, **Writable**,
  **Readable**, **History log**, **No value**) plus search/source filters and an
  auto-sized context pane holding typed schema writes (including labeled enum
  dropdowns), **Poll**, **Write**, and **Clear selection** (drag the splitter to
  resize or double-click it to fit content), a compact aligned events table,
  resizable key/value metadata columns, schema-typed action inputs with
  unit/range hints and separate unit labels, property log,
  navigation-tree form editor with typed codec parameters (including the
  configuration Integer/Enum options editor), labeled enum codes and enum
  value labels in property values/logs, node-info
  filling with enum hints, Save that keeps the current editor position and
  scroll anchor, editable shared-location dropdown, scope picker, capability
  ordering, protocol-aware binding fields, an ordered **Metadata** section with
  inline resets, Edit JSON toggle, invalid raw fallback, and a live Events ring
  buffer (up to 3,000 entries) for property, event, and status notifications
  with message links. Demo mode includes a large catalog for scrolling and
  property filtering.
- Tasks, schedules, commands, and runs, including command, message, delay,
  task-toggle, thing-write, and thing-invoke actions, labels, filtering, collapsible run details, skipped-next
  reasons, the run feed, per-task history with trigger ID/type/outcome/period
  filters, and a navigation tree for triggers, actions, and next rules.
- State collectors with target/probe editors (including the probe **Save to
  history log** checkbox), a navigation tree for large collectors,
  optimistic-update matching driven by per-field checkboxes from the Z-Wave
  layout, a fast latest-values view with a **Show** filter (**All**, **States
  only**, **Things only**) and a searchable **Collector** filter, plus
  per-point polls, and a per-collector raw record log with device, source, and
  time-window filters.
- Message links from run actions and message triggers back into the Messages
  list.
- Configuration, server details, and a console.
- App-wide Tab/Shift+Tab keyboard navigation through a visual focus chain with
  page-level wrap-around; lists with row controls continue from the selected
  row through following rows before leaving the list, and interactive chips
  draw a visible focus ring.
- Theme switch, banners, toasts, and reconnect handling.

**Inspect**

- Summary, Hex, Parsed, and JSON views for a message.
- Parsed Z-Wave request/response/callback layouts, nested command classes,
  enums, flags, and length/count-driven fields.
- Parsed ZigBee EZSP frames, raw ASH link frames, and nested ZCL clusters and
  attributes.
- Store-wide Find (F3 / Shift+F3) over the current Filters result set, with
  ASCII, UTF-8, UTF-16 LE/BE, or binary hex payload predicates.

**Try without hardware**

- A bundled demo/fixture mode, usable without a gateway or controller.

## Run natively

```powershell
cd hodeco-ui
cargo run --bin hodeco-ui -- --demo
cargo run --bin hodeco-ui -- --gateway-url ws://127.0.0.1:8180/api/ws
```

`--help` prints the available options. Native defaults to
`ws://127.0.0.1:8180/api/ws`.

## Build the web bundle

The web build uses `cargo`, `wasm-bindgen`, optionally `wasm-opt`, and (on
Linux/macOS) the `gzip` CLI; Trunk is not required.

Prerequisites:

```powershell
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130
```

Use the `wasm-bindgen` version matching `hodeco-ui/Cargo.lock` (currently
`0.2.130`).

Install Binaryen if you want the smaller production WASM. The scripts find
`wasm-opt` on `PATH`, or accept an explicit path:

```powershell
.\scripts\build-web.ps1 -WasmOpt C:\tools\binaryen\bin\wasm-opt.exe
```

```sh
WASM_OPT=/opt/binaryen/bin/wasm-opt ./scripts/build-web.sh
```

Without `wasm-opt` the script still succeeds and prints a warning. The backend
gzip-compresses the uncompressed WASM response at runtime, but `wasm-opt`
reduces the transfer size significantly. Use a current Binaryen release; the
scripts run `wasm-opt -Oz` without experimental feature flags, because enabling
them can produce a module that browsers reject.

Build the production assets:

```powershell
cd hodeco-ui
.\scripts\build-web.ps1
```

On Linux/macOS:

```sh
cd hodeco-ui
./scripts/build-web.sh
```

The scripts produce `hodeco-ui/dist/` with the normal assets and gzip sidecars,
plus Brotli sidecars when a Brotli tool is available:

```text
index.html
index.html.br
index.html.gz
hodeco-ui.js
hodeco-ui.js.br
hodeco-ui.js.gz
hodeco-ui_bg.wasm
hodeco-ui_bg.wasm.br
hodeco-ui_bg.wasm.gz
```

`.gz` sidecars use .NET `GZipStream` on PowerShell and the `gzip` CLI on
Linux/macOS. `.br` sidecars are generated when the `brotli` CLI or Python's
`brotli` module is available. Raw assets are always kept as a fallback for
clients that accept neither encoding. Licenses are not copied into `dist/`;
release packages include the application and third-party notices at the package
level.

Point the gateway at the output. Relative static paths resolve from `workingDir` (the executable directory by default on Windows), so use the absolute path to your build output:

```yaml
httpServer:
  static:
    dir: C:\hodeco\hodeco-ui\dist
    index: index.html
    spaFallback: true
    precompressed: true
```

With `precompressed: true`, `ServeDir`/`ServeFile` inspect `Accept-Encoding`
and serve the matching sidecar with `Content-Encoding: br` or `gzip`. If no
sidecar matches, the normal raw file is served. Dynamic gzip is used when the
client accepts gzip but no sidecar was selected. There is no separate UI server;
`httpServer.static.dir` points directly at the built `dist/` directory.

For local testing:

```powershell
.\scripts\serve-web.ps1
```

```sh
./scripts/serve-web.sh
```

The page is served at `http://127.0.0.1:8080` by a plain static file server, so
pass the gateway endpoint explicitly, for example
`http://127.0.0.1:8080/?gateway_url=127.0.0.1:8180`, unless the gateway itself
serves the UI on the same origin.

Pass `-NoOptimize` / `--no-optimize` to skip `wasm-opt` during iteration, and
`-NoCompress` / `--no-compress` to skip sidecar compression.

## Startup overrides

The web build derives the WebSocket endpoint from the page host and directory. The query
parameters are only for remote gateways, different API prefixes, and testing:

| URL | Effect |
| --- | --- |
| `https://gateway.example/` | `wss://gateway.example/api/ws` |
| `https://gateway.example/hodeco/` | `wss://gateway.example/hodeco/api/ws` |
| `https://gateway.example/hodeco/index.html` | `wss://gateway.example/hodeco/api/ws` |
| `https://gateway.example/?gateway_url=/prefix/` | `wss://gateway.example/prefix/api/ws` |
| `http://127.0.0.1:8080/?gateway_url=192.168.1.5:8180` | `ws://192.168.1.5:8180/api/ws` |
| `http://127.0.0.1:8080/?demo=1` | bundled demo fixtures |

The page directory follows normal relative-URL resolution, so
`/hodeco/tasks` also uses `/hodeco/api/ws` while a URL without a trailing slash
uses its parent directory.

Use `--gateway-url` or `?gateway_url=` for overrides. `startup.rs` remains the
single place that parses native CLI arguments and web query parameters. It does
not introduce a UI web server.

## Layout

| Path | Purpose |
| --- | --- |
| `src/app.rs` | shell, state, gateway event reduction, actions |
| `src/app/views/` | tab views and modal dialogs |
| `src/client/` | WebSocket transport, endpoint parsing, connection state machine |
| `src/demo.rs` | in-process fixture gateway |
| `src/startup.rs` | native CLI and browser-query startup |
| `src/visibility.rs` | browser tab visibility, instant reconnect, and reload fallback |
| `src/model.rs` | pure display helpers and message-buffer logic |
| `src/theme.rs`, `src/ui/` | theme, widgets, structured parameter editors |
| `../hodeco-codec/` | UI-side hex, decode result types, and descriptor schema primitives |
| `../hodeco-zwave/`, `../hodeco-zigbee/` | shared protocol framing/Thing codecs, plus static definitions, decoders, UI message-builder presets/helpers, and UI metadata behind the `ui` feature |
| `../hodeco-schedule/` | shared calendar, solar, repeat, and jitter computation |

The UI owns colours and rendering; the protocol crates own protocol decoding,
frame construction, and display metadata. The UI links them with the `ui`
feature and uses their decoded frames and builders; views keep only lightweight
frame-shape checks for editor validation.

## Implementation notes

These details are here for contributors; you do not need them to use the UI.

### Transport

The UI uses WebSocket only (`ewebsock`). There is no HTTP RPC fallback and no
separate backend-for-frontend. The browser connects to
`ws(s)://<page-host><page-directory>/api/ws` by default. Reconnects follow the
gateway's subscribe-then-refresh sequence described in
[WebSocket](../wiki/WebSocket.md).

Browser tabs can be suspended while the socket is closed without the page
seeing the close event. The UI listens for `visibilitychange`; when a tab
becomes visible again it replaces the socket immediately, clears volatile
state, and reloads the current data through the normal bootstrap and refresh
path. The reconnect banner includes a full page reload fallback.

### Networks, services, and parameters

The top-level **Networks** tab has three sub-tabs: **Networks** (default),
**Services**, and **Discovery**. The **Networks** sub-tab lists the networks
derived by `networks.list` with protocol, transport, service entry, live state,
and a Things count. Selecting a row opens a resizable bottom context pane with
**Info** and **Things** tabs. Info shows the network ID, underlying service
key/alias/protocol/transport/entry, live service state/error, and technical
info where available: controller detail from the existing service status
(e.g. EZSP or probed Z-Wave version) and the distinct node count derived from
Things bindings. The Things tab lists the Things using that
network with their binding names; clicking a Thing opens it in the Things tab.
Selection follows the underlying service key across alias renames. No network
action controls are offered currently; the pane notes that network actions are
deferred. **Services** keeps the service list and actions, and **Discovery**
keeps the port-scan flow.

Selectable list views share `ui/list.rs`: Networks, Services, Discovery,
Commands, Tasks, and Schedules use the shared table/controls wrapper, while
windowed State and Thing logs use the shared keyboard-selection helper. Scroll
requests are one-shot navigation events and use minimal alignment, so selecting
a row (including the last row) does not repeatedly request scroll animations or
jitter.

Network and service parameter editors use the same `ParamDef` metadata as the
gateway and send explicit overrides only. The editor shows every effective
value, keeps Save disabled until the override set changes, writes only values
that differ from the definition default, and shows server-fixed fields read-only
with an explicit badge.

### Messages and filters

The Messages view virtualizes the filtered history. It requests 500-row windows
with `messages.list` using `order`, `offset`, and `limit`, plus the matching
`total`; scrolling loads a new contiguous
window around the visible row. The gateway uses sparse `.hidx` row checkpoints
for unfiltered windows and a compact active-filter bitset for filtered windows,
so only the requested rows are decoded. The UI cursor and scrollbar use the
absolute filtered total and do not depend on the loaded window.
`messages.find` locates one matching row for Find without loading the whole
history. Details for a message outside the loaded window are fetched with
`messages.get`.

Table text and the inline message, run, and run-history detail panes are
selectable; `Ctrl+C` copies the selection. Row clicks still select rows, and
double-clicking a message row opens the expanded message dialog.

Filters are a separate OR-of-AND payload condition list plus state, protocol,
transport, and service metadata. **Options...** adds ANDed search-only
conditions without hiding rows. Filters are evaluated by the gateway over the
retained history plus pending outgoing messages; the UI sends protocol-neutral
`PayloadExpr` trees of masked byte leaves. Changing filters keeps the selected
message selected whenever it still matches the filtered result (loading a
window around it if needed); the selection is cleared only when the message is
hidden by the new filters or no longer exists.

Payload condition cards in the Filters and Options dialogs have an enabled
checkbox. Disabled cards stay in the dialog (so they can be edited or
re-enabled later) but do not contribute to the applied payload expression,
active counts, filter chips, or Find. Task trigger payload filters do not show
this toggle because task triggers store only the compiled expression.

The selected-message context pane and expanded message dialog share one
**Use payload** menu with **Send again…**, **Add to filters…**, and **Add to
search options…**. The add actions open the matching dialog, add a new payload
condition entry, and open its editor from the message payload: Z-Wave frames
open the frame editor with every applicable field and match switch enabled
(generic serial frames use the Serial frame editor), ZigBee frames parse the
EZSP command and parameters, and unknown payloads fall back to a raw-bytes
condition at offset 0.

- Z-Wave frame conditions are prepared by the UI and emitted as OR-of-AND
  conditions: one frame kind per condition, coalesced contiguous leaves, and no
  wildcard padding. Frame layouts derive from compiled Z-Wave serial command
  fields defined in `hodeco-zwave`; command-class payloads support typed fixed-width fields with
  kind-specific enum, flag, boolean, and numeric editors, with raw command data
  as the extra tail. Only checked fields participate in the match. The node field
  offers known nodes derived from gateway Things, and classes without named commands use
  a numeric command ID plus raw parameters. The frame picker also lists Serial
  API commands by name; `ZW_GET_VERSION` matches requests and responses by
  default, and every command is listed once.
- The API schema has no protocol-specific fields, and the gateway does not
  decode protocol frames for filtering. The editor also offers **Recognize
  Z-Wave…** on a raw byte condition: it reconstructs an editable frame condition
  when exactly one interpretation fits, or shows a chooser with the exact
  matched-byte preview when several fit.
- Search is a store-wide `messages.find` over the current Filters result set,
  not a list filter. WebSocket notifications are resolved by ID in debounced
  batches and merged into the local list.
- The table scrolls horizontally when needed, supports keyboard row navigation,
  and persists column widths through eframe's egui-memory persistence
  (`localStorage` on the web).

### Message builder

The Send message builder selects a service first; its protocol determines the
editor. Every protocol gets a universal `Raw message` operation. Z-Wave adds
`Raw Serial API frame` and `ZW_SEND_DATA (broadcast)`, plus the static command
catalog from `hodeco-zwave`. Command classes and their commands use static
compiled definitions. The command-class picker is filterable; the command picker
is a normal dropdown.

Send again reopens the stored payload in this builder. Serial API commands
restore their typed request fields, responses map back to the same command
request, and incoming application frames map to a `ZW_SEND_DATA` request to the
source node.

- Commands with fields use typed controls, including packed groups, enums,
  flags, and signed or unsigned variable-width integers. Numeric values are not
  left as hex unless the wire layout is a bitmask, key, repeated list, or
  genuinely raw data.
- Classes without named commands accept raw command bytes; the selected class
  byte is added automatically.
- Each serial command's `builder` field selects its editor. Fielded commands
  render typed controls for nodes, numbers, enums, flags, booleans, and hex
  data; lengths and counts are computed automatically.
- `ZW_SEND_DATA` and `ZW_SEND_DATA_MULTI` read TX options from the serial
  command's `txOptions` values (`ACK`, `LOW_POWER`, `AUTO_ROUTE`, `NO_ROUTE`,
  `EXPLORE`); ACK and `AUTO_ROUTE` are selected by default.
- SendData-style builders start with a random nonzero callback ID in
  `0x01..=0xDF` (outside the `0xE0..=0xEF` engine poll range) and always show a
  decimal callback ID field with drag support (`0..=255`); callback ID `0` is
  allowed and disables completion reporting. Restored payloads keep their
  concrete callback ID, and the service sends it unchanged.
- The per-send TTL uses an **Override TTL** checkbox with the same
  integer-and-unit editor as service parameters; unchecked inherits the
  service's `outgoingMaxTTL` (30 s by default); `0 s` disables expiry.

ZigBee adds EZSP operations from `hodeco-zigbee`: `version`, `networkInit`,
`networkState`, `getNetworkParameters`, `formNetwork`, `permitJoining`,
`leaveNetwork`, `getEui64`, `getNodeId`, `getChildData`, `sendUnicast`,
`sendBroadcast`, `sendMulticast`, configuration/security commands, and
decode-only callbacks. Fields use typed controls with little-endian EZSP
encoding; the gateway adds ASH framing and ACK handling. Send commands also
compose a ZCL frame: cluster/command pickers, general ZCL commands,
direction-aware request/response fields, frame-control direction and
manufacturer options, typed payload fields, and raw bytes. ZigBee destination
addresses are entered as raw hex; labels resolve from gateway Things. Fielded
requests can also be restored from a decoded frame.

### Parsed views

- Z-Wave decoding is driven by compiled static definitions in `hodeco-zwave`: request, response, and
  callback layouts; nested command classes; enums and flags; length/count-driven
  fields; and explicit truncation issues. Notification Command Class (0x71)
  reports decode notification status, notification type, and type-specific event
  names (for example Water alarm / Water leak detected) and include them in the
  frame summary. Known enum fields that accept custom values keep the labeled
  choices and add a typed custom-value control for newer protocol codes; the
  optional `notificationType` codec param narrows event labels and decoding to
  one alarm type.
- ZigBee decoding covers canonical EZSP frames, raw ASH link frames, and nested
  ZCL clusters/attributes. Known sender/destination addresses are labelled from
  gateway Things when bound, otherwise shown as raw addresses.
- A ZigBee payload condition can match the command, network address, group,
  cluster, endpoint, other fixed EZSP fields, ZCL frame control, general or
  cluster ZCL commands, direction-aware typed ZCL fields, raw EZSP parameters,
  and raw ZCL payloads. Field availability, labels, and offsets come from
  semantic `filterSlot`/`role` metadata in `hodeco-zigbee`; a Request/Response
  switch selects the EZSP field layout, and the selected command description is
  shown beneath the picker. Group ID matching covers multicast and
  group-addressed incoming frames. Fields that the selected EZSP command does
  not carry are disabled and cleared.

## Current limitations and deferred items

Configuration and service parameters are editable. `config.update` validates
and atomically writes the core config, persists only, and never restarts the
gateway automatically. Restart-scoped config sections are reported until the
gateway is restarted. Services, tasks, schedules, commands, states, and things
are managed separately: their RPC methods apply immediately and write the
relevant catalog file without a restart. `services.params` stores explicit
overrides and restarts only the affected service.

Protocol definitions and display metadata are compiled into the protocol
crates; the UI no longer reads `zwave.json`, `zigbee.json`, or `entities.json`
at runtime. Device and thing labels come from gateway Things, with raw device
addresses when unbound.

Deferred:

- Global `protocolDefaults` / `transportDefaults` config sections. The
  definition-time `ParamDef` defaults remain compiled in; service `params` are
  overrides.

## Tests and gallery

From the repository root:

```powershell
cargo test -p hodeco-codec -p hodeco-zwave -p hodeco-zigbee --all-features
cd hodeco-ui
cargo test --all-targets
cargo run --example gallery
```

The gallery does not connect to a gateway. It exercises the shared widgets,
tables, parameter editors, dialogs, toasts, hex dump, and parsed decoder.
