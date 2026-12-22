# Protocol Metadata

Protocol definitions and UI metadata are compiled into the Rust protocol crates
`hodeco-zwave` and `hodeco-zigbee`; hodeco no longer loads `zwave.json`,
`zigbee.json`, or `entities.json` at runtime.

- `hodeco-codec` keeps UI-side primitives only: hex helpers, semantic decode
  result types, and descriptor schema types. It is linked by the frontend and
  the protocol `ui` features, never by the gateway.
- `hodeco-zwave` and `hodeco-zigbee` keep their backend-usable structural code
  (framing and wire builders; for Z-Wave also state frame matching, Thing
  codecs, the codec catalog and its backend-required
  titles/descriptions/param metadata, and controller profiles) in
  default-feature modules. UI display strings, descriptor tables,
  UI message-builder presets (raw-frame completion, broadcast, response, and
  command presets), filters, recognition helpers, and Z-Wave node-info helpers
  live behind the `ui` feature; the gateway builds without that feature, and
  `hodeco-ui` enables it.
- Device and thing labels are no longer stored in an entity catalog. Labels
  resolve from gateway Things bound to the network/node/address, or fall back to
  raw device addresses.
- Thing codecs and their parameter schemas are exposed by `things.catalog` and
  compiled by the gateway.

Runtime overrides and the Linux package conffile for `entities.json` were
removed in 0.8.0. Local device labels belong in `things.yaml` (managed through
`things.*` or the UI Things tab).

## Where protocol metadata lives

- Z-Wave: `hodeco-zwave/src/catalog.rs` (Thing codecs), `codec.rs`
  (encode/decode), `state.rs` (state-collector frame matching),
  `controller.rs` (multicast profiles), `framing.rs`, and `lib.rs` re-exports;
  `definitions/`, `node_info.rs`, and `ui/` are behind the `ui` feature.
- ZigBee: `hodeco-zigbee/src/framing.rs`; `definitions/` and `ui/` are behind
  the `ui` feature, and ZigBee Thing codecs are planned for a future release.
- Shared UI-side primitives: `hodeco-codec/src/{hex,parsed,schema}.rs`.
