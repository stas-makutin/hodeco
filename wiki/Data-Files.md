# Protocol Metadata

Protocol definitions, decoding metadata, and UI helpers are compiled into Rust crates and shipped in the binary.

## Crates

| Crate | Responsibility |
| --- | --- |
| `hodeco-contract` | Wire types, methods, errors, config schema, parameter metadata, static catalog types; WASM-compatible, no Tokio or transport. The optional `demo` feature adds fixture-only HTTP/TCP entries and `ui` adds human-readable enum and schedule labels; both are enabled only by the UI. |
| `hodeco-codec` | UI-side primitives: hex helpers, semantic decode result types, descriptor schema types; never linked into the gateway. |
| `hodeco-zwave` | Z-Wave framing, wire builders, state frame matching, Thing codecs, codec catalog metadata, controller profiles; UI descriptors, decoders, filters, node-info helpers, and builder presets behind the `ui` feature. |
| `hodeco-zigbee` | ZigBee framing; EZSP definitions, decoders, filters, and builder metadata behind the `ui` feature; Thing codec catalog is empty. |
| `hodeco-schedule` | Calendar, solar, repeat, and jitter computation shared by gateway and UI. |

## Feature boundary

- Gateway builds link default-feature protocol modules only: framing and structural wire builders, Z-Wave state matching, Thing codecs and backend-required catalog metadata, and controller profiles.
- `hodeco-ui` enables the `ui` feature on protocol crates for display strings, descriptor tables, message-builder presets, filters, recognition helpers, and Z-Wave node-info helpers.
- `things.catalog` exposes codec ids, kinds, params, schemas, and variants compiled by the gateway.

## Device labels

Device and Thing labels resolve from gateway Things bound to the network/node/address. Unbound devices show raw addresses. Manage labels through `things.yaml`, `things.*`, or the Things UI.

## Where metadata lives

- Z-Wave: `hodeco-zwave/src/catalog.rs` (Thing codecs), `notification.rs` (notification type/event labels shared with the catalog and UI), `codec.rs` (encode/decode), `state.rs` (state-collector matching), `controller.rs` (multicast profiles), `framing.rs` (frame validation and builders).
- Z-Wave UI metadata: `hodeco-zwave/src/definitions/`, `node_info.rs`, `ui/`.
- ZigBee: `hodeco-zigbee/src/framing.rs`; definitions and UI helpers behind `ui`.
- Shared UI primitives: `hodeco-codec/src/{hex,parsed,schema}.rs`.

## Related pages

- [Things](Things#codecs-and-schemas) — Thing codecs and schemas.
- [Development](Development) — workspace layout and build commands.
- [Configuration](Configuration) — `things.yaml` and catalogs.
