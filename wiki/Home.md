# Welcome to hodeco

hodeco shares home devices attached to serial Z-Wave and ZigBee controllers with your local network. One process owns the controller; the bundled web UI, scripts, and other clients share devices, live state, and history through one JSON API and WebSocket instead of competing for the serial port.

hodeco is quiet infrastructure: one process, a small set of YAML files, and a browser. It runs on a Raspberry Pi, mini-PC, or Windows box with no external database and no cloud account.

> **Trusted networks only.** Authentication and TLS are not implemented, and the default bind address is `0.0.0.0`, so the UI and API listen on every network interface. Set `httpServer.bind` to `127.0.0.1` for local-host-only access. For remote access, use a reverse proxy that provides authentication and TLS.

## Start here

| You want to… | Read |
| --- | --- |
| Understand the model | This page, then [How hodeco works](Concepts) |
| Run it and see the UI | [Getting Started](Getting-Started) |
| Connect a controller | [Getting Started](Getting-Started), then [Configuration](Configuration) |
| Automate devices | [Tasks](Tasks) and [Schedules](Schedules) |
| Model and control devices | [Things](Things) |
| Write a script or client | [HTTP API](HTTP-API), [API Types](API-Types), [WebSocket](WebSocket) |
| Learn the screens | [Web UI](Web-UI) |
| Build from source | [Development](Development) |

## Try it in five steps

1. Plug a Z-Wave or ZigBee USB controller into the machine.
2. Install hodeco from a release archive or `.deb`/`.rpm` package.
3. Start it and open <http://127.0.0.1:8180/>.
4. Add the serial service in the UI, or put it in `services.yaml`.
5. Watch frames in **Messages**, then add a task or connect a script.

Detailed setup, serial-port discovery, and troubleshooting: [Getting Started](Getting-Started).

## How it fits together

```text
                    ┌─────────────────────────────┐
  browser / WASM UI │  static assets + WebSocket  │
                    └──────────────┬──────────────┘
                                   │
                            ┌──────▼──────┐
                            │   hodeco    │
                            └──┬───┬───┬──┘
                               │   │   │
             hodeco-contract ──┘   │   └── logs + message history
             (wire types,          │
              methods, schema)     └── serial ── controller
                                                (Z-Wave and
                                                 ZigBee EZSP)
```

| Piece | Role |
| --- | --- |
| `hodeco` | Gateway: HTTP/WebSocket API, service lifecycle, logging, message/task/state/Thing history, state collection, Things runtime, Z-Wave and ZigBee EZSP serial services. |
| `hodeco-contract` | Shared wire types, method names, errors, config schema, parameter metadata, static catalog types; WASM-compatible. The optional `demo` feature adds fixture-only HTTP/TCP catalog entries for the UI demo server, and `ui` adds human-readable enum and schedule labels; only the UI enables them. |
| `hodeco-schedule` | Calendar, solar, repeat, and jitter computation shared by gateway and UI. |
| `hodeco-ui` | egui admin and diagnostics frontend; native and browser/WASM from the same code. |
| `hodeco-codec` | UI-side codec primitives: hex helpers, decode result types, descriptor schema types. |
| `hodeco-zwave` / `hodeco-zigbee` | Pure protocol crates: framing, Z-Wave Thing codecs and controller profiles, static definitions and UI metadata behind the `ui` feature. |

## What it does

- **Shares the controller.** One service owns the serial port; UI, scripts, and clients share devices through one API.
- **Talks to the controller** with configurable baud rate/timeouts, automatic reopen, and live service state.
- **Keeps message history.** Bounded segmented history with paging, time/metadata filters, payload expressions, parsed views, and Send again.
- **Collects state.** Background collectors poll Z-Wave targets at a controlled pace, keep a latest-value cache and `latest.bin` snapshots, and write per-state logs with per-probe opt-out.
- **Models Things.** `things.yaml` defines protocol-agnostic devices with typed properties/actions/events, scopes, metadata, and bindings; compiled onto state and task engines with bulk writes and live events.
- **Streams live updates.** Subscribe to `messages`, `discovery`, `services`, `tasks`, `states`, and `things` topics over WebSocket.
- **Ships its own UI.** egui admin/diagnostics app compiled to WASM and served by the same process, with demo mode for hardware-free use.
- **Runs as a service.** Windows service and systemd integration with log/state directories.

## Supported controllers

| Protocol | Transport | Status |
| --- | --- | --- |
| Z-Wave | serial | Supported |
| ZigBee (Ember EZSP) | serial | Supported |

Each controller is one `services.yaml` entry. New protocols are added behind the same contract.

## Documentation map

**Learn the basics**

- [How hodeco works](Concepts) — vocabulary and model.
- [Getting Started](Getting-Started) — install, run, connect a controller.
- [Configuration](Configuration) — config, catalogs, and fields.

**Use it day to day**

- [Web UI](Web-UI) — every tab, editor, filter, and run view.
- [Tasks](Tasks) — triggers, actions, next rules, run history.
- [Schedules](Schedules) — fixed times, solar events, repeats, previews.
- [Things](Things) — device models, codecs, bulk writes, task integration.
- [States](States) — background polling, latest values, logs.
- [Persistence](Persistence) — stored data, restarts, backups.
- [Logging](Logging) — operational log vs message history.

**Integrate with it**

- [HTTP API](HTTP-API) — routes, envelope, errors, conventions, method index.
- [API Types](API-Types) — shared shapes, enums, definitions, payload expressions.
- [API System](API-System), [API Services](API-Services), [API Messages](API-Messages), [API States](API-States), [API Things](API-Things), [API Tasks](API-Tasks), [API Schedules](API-Schedules) — every request and response shape.
- [WebSocket](WebSocket) — RPC, subscriptions, notification payloads.
- [Protocol Metadata](Data-Files) — compiled protocol crates and definitions.

**Project**

- [Releases](Releases) — targets, archives, packages, upgrades.
- [Development](Development) — workspace commands, cross-checks, licenses.

## Project status

Pre-1.0 (`0.8.7`). The wire API version is independent of the crate version and is `1.0`. Z-Wave and ZigBee EZSP over serial are supported.

## Project links

- [Source repository](../)
- [Published releases](../releases)
- [Release process](../blob/HEAD/RELEASING.md)
- [Changelog](../blob/HEAD/CHANGELOG.md)
