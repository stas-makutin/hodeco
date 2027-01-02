# Changelog

All notable changes to hodeco are recorded here. The project follows semantic
versioning for the application release. The API version is listed separately
because it can stay compatible across releases.

## 0.8.8 - 2027-01-01

The API stays at `1.0`.

### Added

- **Notification type/event options.** The Z-Wave `notification` event codec
  now labels known notification types and, with its optional
  `notificationType` param, exposes type-specific event choices and filters
  decoding to that type. Codec schema and parameter definitions support
  `allowCustom` so type/event/parameter integer values outside the known lists
  remain accepted for newer protocol values. UI enum fields with custom values
  keep the labeled choices and add a typed custom-value control.

### Changed

- **Protocol and boundary cleanup.** Serial API frame validation now lives in
  `hodeco-zwave` alongside the frame builders, and UI-only notification status
  labels moved behind the `ui` feature while catalog-required notification
  metadata stays in the core crate. Thing binding validation helpers are shared,
  and the state observation path avoids redundant cloning and key allocation.

### Fixed

- **Water sensor clear reports.** Z-Wave `binarySensor` now decodes Notification
  Report idle/no-event events (`0x00` and `0xFE`) as `false` even when a device
  keeps the notification status byte at `0xFF`. Neo Coolcam water leak sensors
  send this clear form, so `waterLeak` now returns to `false` when the leak ends.
- **Optimistic updates after reconfiguration.** A state catalog recompile can no
  longer let a late optimistic update resurrect a removed point in runtime or
  latest state.

## 0.8.7 - 2027-01-01

The API stays at `1.0`.

### Added

- **Z-Wave notification events.** Thing definitions can declare a `notification`
  event codec for Z-Wave Notification Reports (`0x71/0x05`). It exposes
  `status`, `type`, `event`, `parameters`, and optional `sequence` fields for
  event triggers, so tasks can react to alarms and other notification events.
  Node-info fill also suggests a notification event for nodes supporting
  COMMAND_CLASS_NOTIFICATION.

### Changed

- **Codec catalog metadata.** Removed the unused `suggestedKey` field from
  codec entries returned by `things.catalog`.
- **Frontend-only contract labels.** Human-readable enum and schedule labels in
  `hodeco-contract` are now behind its `ui` feature, enabled only by
  `hodeco-ui`, so backend builds no longer link those UI strings. The contract
  also rejects enabling its UI-only `demo` feature together with the backend
  `server-defaults` feature, and the release workflow checks the backend
  feature boundary.
- **Log writer batching.** Queued operational log records are written and
  flushed in batches instead of paying two blocking-pool hops per line.
- **Notification-backed binary sensors.** Z-Wave `binarySensor` properties now
  observe Notification Report On/Off status in addition to Sensor Binary Report.
  Water, smoke, and CO sensors that report alarms through notifications update
  their boolean property and property triggers without definition changes;
  other notification statuses are ignored and polling still uses Sensor Binary
  Get.

### Fixed

- **Task timeout and shutdown races.** Task `runTimeout` cancellation now
  interrupts message sends, Thing writes/invokes, and catalog lock waits with a
  bounded grace period. Service stop/cancel closes the outgoing queue before
  async cleanup so accepted sends cannot remain stuck pending, WebSocket
  upgrades and pending Thing trigger timers are tracked through shutdown,
  service task panics report an error status, and service join failures are
  logged instead of discarded.
- **Task command start errors.** Spawn failures now include the configured
  `workingDir` alongside the executable, making inaccessible directories and
  permissions problems clear (for example `/home/pi` with mode `0700` when the
  service runs as another user).

## 0.8.6 - 2026-12-31

The API stays at `1.0`.

### Changed

- **Protocol boundary.** Demo-only HTTP/TCP protocol and transport catalog
  entries are now behind the `demo` feature of `hodeco-contract`, enabled only
  by the UI workspace, so the gateway and backend contract no longer expose
  fixture-only protocols. `hodeco-zigbee` no longer depends on
  `hodeco-contract`.
- **Reconnect backoff.** Z-Wave and ZigBee serial services now wait for
  `openAttemptsInterval` before reopening a port after a read/write failure
  instead of retrying immediately.
- **Async efficiency.** Idle HTTP connections use a single deadline timer
  instead of per-second polling ticks, WebSocket upgrades are force-cancelled if
  graceful shutdown exceeds its grace period, and message-store queue capacity
  reservations are atomic across concurrent producers.
- **Documentation and licenses.** Updated the API, configuration, Web UI, and
  release wiki pages for current behavior, documented the contract `demo`
  feature, corrected the UI static-asset path example, and refreshed the
  license-generation template and notices.

### Fixed

- **Thing enum value display.** Thing property values and logs now display the
  configured enum label for numeric configuration values after saving enum
  options, instead of leaving the raw integer visible.
- **UI text encoding.** Corrected corrupted en dash, ellipsis, arrow, and degree
  characters in Send message placeholders/errors, task hex validation, and Thing
  logs.
- **Thing timer shutdown.** Debounced Thing property triggers re-check
  cancellation after their sleep before firing during shutdown.

### Removed

- Removed the empty ZigBee `thing_codec_defs` stub, duplicate Z-Wave
  serial-request and send-data compatibility helpers, duplicate ZigBee
  layout-role lookup, and duplicated UI hex parsing helpers.

## 0.8.5 - 2026-12-23

The API stays at `1.0`.

### Added

- **Thing metadata.** Things can carry an optional ordered string key/value map
  (`metadata`) for service-specific data such as Yandex/Alexa names and
  localizations. Entry order is preserved across YAML, JSON, and the UI, and
  empty maps are omitted from saved YAML and API responses. Validation allows
  up to 1024 entries: non-empty keys with no leading/trailing whitespace, at
  most 128 characters without control characters, and values up to 2048
  characters (empty values allowed). The Thing editor has a **Metadata**
  section, and the read-only Thing detail view has a **Metadata** tab after
  **Events**; both use resizable columns and ordered entries.

### Removed

- Unused `filter_chip` and `removable_chip_button` UI widget wrappers.

### Fixed

- **Task history summaries.** Stored run summaries now keep their per-run action
  and next-task counts, so `tasks.history` and task status rows match the full
  run. Listing pages read only block headers and the summary core instead of
  loading each full record, keeping action output and trigger payloads off the
  listing path.

## 0.8.4 - 2026-12-22

The API stays at `1.0`.

### Added

- **App-wide keyboard focus chain.** Tab/Shift+Tab now walks the visual focus
  order of each main view and wraps around at the page edge. Shared field
  widgets record themselves in visual order, lists with row controls continue
  from the selected row through following rows before leaving the list, and
  interactive chips draw a focus ring.
- **Thing detail tabs.** The Things detail view has a fixed summary/bindings
  header and **Properties**, **Actions**, and **Events** tabs. The Properties
  tab merges definition, latest value, and runtime status columns; selecting a
  row opens an auto-sized, resizable pane with typed writes and polls. The
  Events tab uses compact aligned nested field rows with a single shared header.
- **States Latest filters.** The Latest view can show all state collectors,
  user collectors only, or Thing collectors only, and its Collector picker
  includes Things by title. Thing-owned points are polled through `things.poll`.
- **Basic Z-Wave switch compatibility.** `onOff` and `multilevelSwitch` Thing
  properties accept Basic Report (0x20/0x03) responses and match outgoing Basic
  Set (0x20/0x01) frames as optimistic updates.

### Changed

- **Thing navigation and ordering.** Opening Things with no selection selects
  the first visible thing, clicking a selected row toggles it off, Escape
  clears the selection, and property/action/event tabs and Task selectors
  follow the configured `propertyOrder`/`actionOrder`/`eventOrder`.
- **Messages keyboard focus.** The message list is a real focusable stop in
  the page focus chain; search Tab handoff and resize-handle focus traps were
  removed.
- **Message list rendering.** Decoded summaries are cached per message and
  invalidated on state, timestamp, or protocol changes instead of being decoded
  for every visible row on every frame. Unused protocol/UI helpers and an
  obsolete removable-chip widget were removed.
- **License notices.** The generated license notices now explain that they
  include both the hodeco workspace crates and third-party dependencies.
- **Documentation.** Updated the Things/States wiki pages and UI README for the
  detail tabs, compact event table, focus chain, and States Latest filters, and
  removed release-specific version wording from the UI.
- **Release checks.** The release workflow now also lints and tests the
  `hodeco-ui` workspace.

### Fixed

- **Shutdown and persistence safety.** Shutdown now cancels all descendant
  tasks on early errors, waits for and tracks upgraded WebSocket handlers and
  HTTP connections, bounds history shutdown waits, requeues latest snapshots if
  persistence is cancelled, rejects stale latest writes, and stops superseded
  catalog saves from overwriting newer revisions.
- **State polling recovery.** Aborted or panicked poll tasks release their
  active attempt instead of leaving a service blocked until reconfiguration.
- **Pending message races.** Scheduled pending-message expiry now checks the
  live message state so a terminal transition is not replaced by a timeout.
- **Logging and service tasks.** Service status-forwarding tasks are joined
  with the protocol loop, and process spawning for command actions runs on the
  blocking pool.

## 0.8.3 - 2026-12-21

The API stays at `1.0`.

### Added

- **Things scope filter.** The Things list can filter by multiple scopes with a
  searchable multi-select picker, per-scope counts, removable chips inline with
  the filter row, case-insensitive OR matching, and AND composition with search
  and status filters.
- **Configuration enum options editor.** Z-Wave `configuration` properties can
  switch between Integer and Enum options in the form editor, with editable
  integer-value/label rows; node-info filling marks enumerated parameters and
  hints at adding options.
- **Property-change message links.** `events.thingPropertyChanged` now carries
  an optional `messageId` pointing at the originating message (polled,
  unsolicited, or optimistic write), and the Events list links to it when
  present.

### Changed

- **Thing editor Save keeps position.** Saving a Thing update keeps the current
  editor section/property, scroll anchor, expanded navigation sections, and
  node-info probe state.
- **Thing event buffer.** The live in-memory ring buffer is larger (3,000
  entries), uses a deque for constant-time eviction, and is preserved with its
  viewer state across browser tab visibility reconnects; actual disconnects
  still clear it.
- **Protocol boundary.** Z-Wave state-collector frame matching moved into the
  `hodeco-zwave` core crate (`hodeco_zwave::state`), keeping protocol byte
  handling out of the gateway; the gateway still builds without UI-only
  features or `hodeco-codec`.

### Fixed

- **Log rotation race.** Each log record is now flushed before the writer
  rotates or closes the active file, preventing buffered writes from racing
  with renames and archiving.
- **Short Thing event lists.** The Events table no longer re-requests a bottom
  scroll every frame, eliminating last-row blinking when rows fit in the
  viewport.

## 0.8.2 - 2026-12-20

The API stays at `1.0`.

### Changed

- **Async background work.** Thing runtime seeding at startup and Thing status
  refreshes after service events now run on the blocking pool. The protocol
  catalog derives its default protocol and transport lists from the service
  catalog metadata instead of repeating them.
- **Documentation and licensing scripts.** Wiki wording now describes current
  behavior instead of release-specific versions, and both license-generation
  scripts pass the shared `about.toml` explicitly.

### Fixed

- **Removed-collector snapshots.** State reconfiguration now drops in-memory
  latest values and schedules snapshot removal for collectors removed from the
  catalog, while still preserving values for configured collectors whose
  service is unresolved.
- **Thing log purge concurrency.** `things.purgeLog` now closes and
  synchronizes the open state partition before removing its segments, so it can
  race safely with in-flight writes and keeps `latest.bin` intact.
- **Z-Wave tracked-send shutdown race.** A frame enqueued just before the
  service stops can no longer register a callback waiter after shutdown and
  hang forever.

### Removed

- Unused Z-Wave node-info helpers and the unused `StateRecordKey` type alias.

## 0.8.1 - 2026-12-20

The API stays at `1.0`.

### Added

- **Configuration parameter enums.** Z-Wave `configuration` Thing properties
  accept an optional `options` map from integer values to labels. The resolved
  schema carries `enum` and `enumLabels`, the UI renders a labeled dropdown,
  and writes are validated against the listed values.

### Changed

- **Background work cleanup.** Catalog reconfiguration and seeding, status
  refreshes, and solar previews now run on the blocking pool; service status
  forwarding stops with the service.

### Fixed

- **Numeric write defaults.** Thing write inputs for signed schemas (such as
  signed Z-Wave configuration bytes with documented non-negative ranges) now
  start at `0` when it is in range, or at the nearest bound otherwise, instead
  of the negative schema minimum.
- **Pending Thing timers.** Debounce and enter timers now stop when their task
  is edited, disabled, or removed.

## 0.8.0 - 2026-12-20

### Added

- **Things abstraction.** `things.yaml` plus `things.*` and `networks.*` RPC
  methods, the `things` WebSocket topic and Thing property/event/status
  notifications, task Thing triggers/actions, bulk `things.writeMany` with
  Z-Wave SendDataMulti batching, and optimistic Thing updates.
- **Networks UI.** The top-level **Networks** tab groups the read-only network
  list/detail view with the existing Services and Discovery sub-tabs; network
  pickers and device labels come from gateway networks and Things.
- **Unified latest snapshots and Thing storage.** All state collectors persist
  `latest.bin` atomic snapshots; Thing collectors use the fourth data root
  `history.things.dir` with public state IDs `things/<thing-id>`.
- **Per-probe history filtering.** State probes and Thing properties can opt out
  of `.hseg` logging while still updating latest values and events.
- **Things UI.** Compact master-detail list with collapsible location groups
  (including Collapse all/Expand all) and text-metric-sized rows, keyboard-navigable
  property table with natural Tab/Shift+Tab ordering through page buttons to
  the emphasized Write value control, focused-control scrolling, keyboard
  dropdown selection, schema-typed writes and action inputs with separate unit
  labels, a navigation-tree form editor with typed codec parameters and labeled
  enum codes, an editable shared-location dropdown, a task-label-style scope
  picker, Up/Down capability ordering, protocol-aware binding fields, a
  width-fitting chronological Thing events list with stable selection and
  readable event details, seeded/live demo events, and a large demo catalog
  with ready, partial, unavailable, and invalid things. Things with no bindings
  report unavailable rather than ready.
- **Meter and sensor parameter labels.** The Z-Wave `meter` and
  `multilevelSensor` codecs now provide human-readable `enumLabels` for meter
  types, rate types, scales, sensor types, and sensor scales. Meter coverage
  includes electric/sub-meter pulse counts, power factor, kVar/kVarh extended
  scales, gas/water pulse counts, and heating/cooling scales without exposing
  the reserved gas scale 2.
- **Protocol crates.** `hodeco-zwave` and `hodeco-zigbee` own framing and static
  protocol definitions; Z-Wave also owns Thing codecs and controller profiles.
  UI-only display metadata, descriptor tables, node-info helpers, and UI
  message-builder presets/filter/recognition helpers are gated behind the `ui`
  feature. The gateway links only the core structural modules and
  backend-required Thing codec catalog metadata; UI-side `hodeco-codec`
  primitives are not linked into the gateway.

### API

The API stays at `1.0`.

- Added methods `things.catalog`, `things.list`, `things.get`, `things.add`,
  `things.update`, `things.remove`, `things.status`, `things.latest`,
  `things.poll`, `things.write`, `things.writeMany`, `things.invoke`,
  `things.log`, `things.purgeLog`, `networks.list`, and `networks.get`.
- Added error codes 36–41: `thingNotFound`, `thingCapabilityNotFound`,
  `thingOperationUnsupported`, `thingUnavailable`, `thingInUse`, and
  `networkNotFound`. `serviceInUse` (33) remains reserved but is no longer
  returned by service removal or alias changes.
- Added WebSocket topic `things` with `events.thingPropertyChanged`,
  `events.thingEvent`, and `events.thingStatusChanged`.
- Raw state APIs accept Thing collector IDs `things/<thing-id>`.
- `states.log` and `states.findRecord` require a single `stateId` (breaking
  change; protocol stays `1.0`).

### Changed

- Removed runtime `zwave.json`, `zigbee.json`, and `entities.json` assets and
  overrides; device labels resolve from gateway Things. `hodeco-codec` contains
  UI-side primitives only and stays out of the gateway binary.
- Service removal and alias changes are no longer blocked by references; affected
  Things, states, and tasks become unresolved and remain editable.
- Invalid Thing entries load per-item and stay visible in the API/UI raw editor.
- Tab and Shift+Tab focus navigation scrolls the focused control into view in
  scrollable views and dialogs.
- The state editor's Enable history checkbox restores the loaded limits on a
  round trip, leaving the editor clean when nothing changed.
- Z-Wave controller profiles are probed on connect to size multicast batches;
  the service send queue depth is 16 with fail-fast admission.
- State polls generate random callback IDs in `0xE0..=0xEF` again, matching
  the documented poll range.
- Latest snapshot persistence and periodic history flushes run in dedicated
  background tasks instead of stalling gateway event handling, and message ID
  lookups scan history once per batch.
- Protocol framing and Thing wire builders are shared through the core protocol
  crates; UI-only presets and helpers stay out of the gateway binary.
- Explicit Z-Wave binding endpoint `0` is treated as the root device instead of
  Multi Channel endpoint `0`.

### Fixed

- Z-Wave connect-time version probes acknowledge the controller response frame
  and stop promptly when the service is cancelled.
- Restored `latest.bin` values for configured collectors whose service is
  unresolved at startup are kept and revived when the service returns. Catalog
  reloads now rewrite only snapshots whose contents changed.
- Fixed-point Z-Wave writes reject values with more fractional digits than the
  codec precision before encoding.

## 0.7.8 - 2026-12-15

The API stays at `1.0`.

### Changed

- **Send callback IDs are passed through unchanged.** `services.send` and task
  message actions no longer accept `options.autoCallbackId`; the Z-Wave service
  no longer rewrites callback IDs or recalculates checksums. Callback ID `0`
  remains valid and disables completion reporting. Existing task files with an
  `options` block on message actions must remove that block.
- **Message builder callback defaults.** SendData-style operations always show
  an editable callback ID (`0..=255`), initialized with a random nonzero ID in
  `0x01..=0xDF` for new messages and task actions. Restored payloads keep their
  stored callback ID. State polls generate random callback IDs in
  `0xE0..=0xEF` per probe.
- **Use payload menu.** The selected-message context pane and expanded dialog
  replace the standalone **Send again…** button with a **Use payload** menu
  containing **Send again…**, **Add to filters…**, and **Add to search
  options…**. The add actions open the matching dialog's condition editor
  directly from the message payload; Z-Wave frames open the frame editor with
  all applicable checks enabled so fields can be unchecked before adding.
- **Disabled payload conditions.** Payload condition cards in the message
  Filters and Search options dialogs can be temporarily disabled without being
  removed; disabled cards persist in the dialog but are excluded from matching,
  counts, chips, and Find.

## 0.7.7 - 2026-12-14

This update improves service parameter help text, normalizes duration and size
values in the UI, and allows manual SendData-style frames to use callback ID `0`
to disable completion reporting. The API stays at `1.0`.

### Changed

- **Parameter help text.** Service parameter descriptions include units and
  ranges where useful, and the reported `readTimeout` default is `1600 ms`
  (`0 s` still selects the 1.6 s timeout).
- **Parameter value display.** API duration values in milliseconds and size
  values in bytes display as human-readable units in the UI and compare
  correctly against defaults and overrides, so unchanged values are not shown
  as custom overrides.
- **Manual callback ID zero.** SendData-style frames with callback ID `0` are
  accepted in manual mode and disable completion reporting; the transaction gate
  and timeout tracker do not wait for a callback for them.

### API

- API version stays `1.0`. `protocols.catalog` reports the `readTimeout`
  default as `1600 ms` instead of `0 s`; both select the same 1.6 s timeout.
  Manual SendData-style payloads may carry callback ID `0` to disable completion
  reporting.

## 0.7.6 - 2026-12-14

This release adds service-assigned Z-Wave callback IDs and extends SendData
callback handling to the extended, meta, and bridge command variants. The API
stays at `1.0`.

### Added

- **Service-assigned auto callback IDs.** `services.send` and task message
  actions accept an optional `options` section with `options.autoCallbackId`
  (default `false`). When it is true for a supported Z-Wave SendData-style
  frame (`ZW_SEND_DATA`, `ZW_SEND_DATA_MULTI`, broadcast, `ZW_SEND_DATA_EX`,
  `ZW_SEND_DATA_MULTI_EX`, `ZW_SEND_DATA_META`, `ZW_SEND_DATA_BRIDGE`,
  `ZW_SEND_DATA_META_BRIDGE`, `ZW_SEND_DATA_MULTI_BRIDGE`), the Z-Wave service
  replaces the callback ID with a nonzero rotating ID in `0x01..=0xDF` (outside
  the engine's `0xE0..=0xEF` state-poll range) and recalculates the frame
  checksum; other frames and services ignore the option.
- **Callback controls in the message builder.** **Auto generate** is checked by
  default and delegates callback ID assignment to the Z-Wave service. Unchecking
  it shows a decimal callback ID field with drag support, populated with a random
  nonzero ID in `0x01..=0xDF` when it has no value yet. Task message actions
  store the option and show the automatic callback mode in the action summary.

### Changed

- **Extended SendData callback handling.** The Z-Wave service recognizes
  extended, meta, and bridge SendData variants for callback matching,
  synchronous rejection, and transaction gating.
- **SendData callback ID validation.** SendData-style frames with callback ID
  `0` are rejected unless `options.autoCallbackId` asks the service to assign
  one.

### API

- API version stays `1.0`. `services.send` and task message actions accept an
  optional `options` section; task definitions return it from `tasks.get` and
  `tasks.list`. Without `options.autoCallbackId`, `services.send` rejects
  SendData-style payloads with callback ID `0`.

## 0.7.5 - 2026-12-14

This release hardens Z-Wave SendData transactions and controller recovery, and
moves logging onto Tokio tasks without a dedicated writer thread. The API stays
at `1.0`.

### Added

- **Z-Wave service transaction controls.** `sendDataTimeout` (default `15 s`)
  and `controllerRecovery` (default `true`) are exposed as Z-Wave service
  parameters.
- **Auto callback IDs in the message builder.** SendData/SendDataMulti/broadcast
  builders default to a rotating nonzero callback ID in `0xE0..=0xEF`, with a
  manual override field.
- **SendData abort and recovery.** A missing transmit callback sends
  `ZW_SEND_DATA_ABORT`, waits for the abort result, and can reset/reopen an
  unresponsive controller.

### Changed

- **One SendData transaction at a time.** State polls, task actions, and manual
  sends share a service-level gate; no next frame is written while a SendData
  callback is outstanding. SendData frames with callback ID `0` are rejected.
- **Report timeout separate from transmit timeout.** `stateEngine.responseTimeout`
  now only controls the report window; the controller transmit timeout is a
  Z-Wave service parameter.
- **Node failures no longer open the service circuit.** Only controller-level
  failures pause all polls.
- **Serial link retries.** NAK/CAN/ACK timeouts retransmit up to three times with
  Serial API delays; the ACK timeout is at least 1600 ms.
- **Serial defaults.** `writeTimeout` defaults to `5 s`; `outgoingMaxTTL`
  defaults to `30 s`.
- **Scheduling.** Services poll independently instead of waiting on each other;
  the per-service minimum poll interval is measured from attempt end.
  Controller failures open an exponentially backed-off service circuit.
- **Tokio log writer.** Log records now go to a background Tokio task instead of
  a dedicated OS thread; file I/O and rotation use the blocking pool, and
  startup, shutdown, and flush no longer poll or sleep on the service thread.

### Fixed

- **Immediate SendData rejection.** A synchronous SendData/SendDataMulti
  response with RetVal `0` now fails the transaction immediately and releases
  the next queued frame instead of waiting for the transmit timeout.
- **SendData callback labels.** Decoded callbacks now use the Serial API status
  names: `0x01` is No ACK and `0x04` is No route.
- **Queued poll expiry.** A tracked state poll that expires in the outgoing
  queue now releases its waiter with a local error instead of waiting forever.
- **Disabled log fields.** Filtering a log level now skips formatting field
  values as well as the message.

### API

- API version stays `1.0`. The new Z-Wave parameters are additive service
  parameters. `services.send` rejects SendData/SendDataMulti/broadcast payloads
  with callback ID `0`.

## 0.7.4 - 2026-12-13

This patch fixes Z-Wave inclusion and exclusion callback decoding, message
history Find, and browser-tab reconnects. It also adds a safer Send again flow
and named Serial API command filters. The API stays at `1.0`.

### Fixed

- **Learn-mode callbacks.** `ZW_ADD_NODE_TO_NETWORK` (0x4A),
  `ZW_REMOVE_NODE_FROM_NETWORK` (0x4B), `ZW_ADD_CTRL_AND_ASSIGN_PRIMARY_CTRL`
  (0x4C), and `ZW_CONTROLLER_CHANGE` (0x4D) callbacks now use their learn-mode
  layout: callback ID, status, source node, node information length, and an
  optional node information frame. Previously the callback bytes were decoded
  as an outgoing request, so the callback ID appeared as the mode and the
  status appeared as the callback ID. Inclusion callbacks also decode the
  embedded basic, generic, and specific device classes and supported command
  classes.
- **Message history Find.** Find/F3 now selects matches outside the loaded
  message window. The find result index is relative to the search predicate,
  not the list filters, so using it as a list cursor selected the first row and
  discarded the pending window. The anchor now keeps the full filtered total
  instead of truncating the list at the hit.
- **Browser tab resume.** Returning to a background browser tab now replaces a
  possibly half-open WebSocket immediately and reloads the full app data set.
  Background throttling can hide a disconnect and drop notifications, so the
  UI no longer stays on stale data or a dead socket. Reconnect banners also
  offer a full page reload as a fallback.
- **Endpoint switch cleanup.** Connecting to a different gateway now clears all
  gateway-scoped state, including task, schedule, command, run, state,
  configuration, and protocol-parameter editors. Previously some stale data
  could remain visible until the new gateway answered.

### Added

- **Send again opens the message builder.** The message context panel and
  detail dialog now open the Send message dialog with the selected payload
  restored into its protocol-specific operation and fields for any Serial API
  command. Responses map back to their serial request, incoming application
  frames map to a SendData request to the source node, and values such as a
  Configuration Get parameter or node target can be changed before sending.
  Unsupported payloads fall back to raw message mode.
- **Serial API command filters.** The Z-Wave frame picker can match any Serial
  API command by name, such as `ZW_REMOVE_NODE_FROM_NETWORK`, with optional
  frame type, parameters, and structural bytes. The picker is searchable, uses
  the same command labels as the Send message dialog, and lists each command
  once. `ZW_GET_VERSION` matches request and response frames by default.

### API

- API version stays `1.0`. There are no request or response shape changes.

## 0.7.3 - 2026-12-13

This patch hardens the Z-Wave serial handshake and closes several API, history,
schedule, and UI edge cases. The API stays at `1.0`.

### Changed

- **Z-Wave callback tracking.** The unused manual callback-ID allocator is
  gone; only the reserved `0xE0..=0xEF` state-poll range is tracked.
  `services.send` payloads and callback IDs are untouched.

### Fixed

- **Serial acknowledgements.** An outgoing Z-Wave frame now waits for the
  controller's single-byte ACK before the next frame is written. A NAK, CAN, or
  acknowledgement timeout marks the pending message as failed and cancels its
  SendData callback, so a rejected frame cannot be followed by another request
  as if it had been accepted.
- **Shutdown message drain.** The message store stops applying queue
  backpressure before serial services shut down, so their final frames are
  recorded for the shutdown flush instead of waiting for an event consumer that
  is already stopping.
- **Task-history service keys.** A message action records the resolved numeric
  service key instead of the catalog alias. Records written by earlier builds
  with an alias marker are still read back as the alias.
- **Empty command executables.** `commands.add` and `commands.update` now
  reject an empty executable instead of writing a catalog that fails
  validation on the next startup.
- **State record lookup.** `states.findRecord` searches the whole filtered log
  instead of only the newest page, so an older record opens with its correct
  oldest-first index.
- **Service usage checks.** Removing a service by its composite key now detects
  tasks and states that reference it by alias, while changing an alias is
  blocked only by references to that alias rather than by service-key
  references.
- **Task action validation.** `tasks.add` and `tasks.update` now reject an
  action with more than one kind, `args`/`output` outside a command action, or
  `jitter` without a delay. Previously the extra fields were silently dropped.
- **Numeric protocol and transport IDs in message triggers.** `tasks.yaml`
  message-trigger `protocols` and `transports` accept names or numeric IDs and
  are written back as names. Unknown values are rejected instead of creating a
  trigger that never matches.
- **Schedule date bounds.** Schedule `from`/`until` and `except` dates outside
  years 1 through 9999 are rejected, so an extreme date cannot reach unchecked
  calendar arithmetic. `repeatAt` offsets above 100 years are rejected and
  oversized calendar intervals are clamped to the search horizon.
- **System timezone fallback.** When the host timezone cannot be read,
  schedules now use UTC as documented instead of guessing a zone with the same
  current offset, which could pick different daylight-saving rules.
- **Runs toolbar.** The stale `Feed` usage gauge is gone; the server stopped
  returning feed statistics in 0.7.0, so the UI always showed hard-coded zero
  values.
- **Console request copy.** The console copies the current `{i,q,p}` request
  envelope, so the text can be replayed with `curl` or another client.

### API

- API version stays `1.0`. There are no request or response shape changes.

## 0.7.2 - 2026-12-13

This patch fixes Z-Wave command decoding for Configuration and Z-Wave Plus
Info reports. The API stays at `1.0`.

### Fixed

- **Configuration parameters and sizes.** Configuration Set, Get, and Report now
  use the correct one-byte parameter number. The value size is read from the
  low three bits of the Level byte, and Configuration Set also exposes the
  reset-to-default bit. Configuration Reports with size zero now decode
  without an error.
- **Z-Wave Plus Info details.** Role type, node type, installer icon, and user
  icon are now rendered by name instead of raw hex, with standard icon-type
  names. The report summary shows the Z-Wave Plus version, role, and node type.

### API

- API version stays `1.0`. There are no request or response shape changes.

## 0.7.1 - 2026-12-12

This patch keeps the 0.7 API stable and focuses on catalog readability,
service-lifecycle robustness, and documentation accuracy.

### Changed

- **Bounded log shutdown and cheaper filtered logging.** Starting, restarting,
  or stopping the service no longer waits indefinitely for a stuck log writer;
  the writer is detached after five seconds. Disabled log levels are filtered
  before fields and messages are formatted.
- **Discovery recovers from a failed task.** A discovery task that panics or is
  aborted releases its active slot and reports a failed discovery instead of
  leaving discovery busy until restart.
- **Shared serial service lifecycle.** Z-Wave and ZigBee now use one port-open,
  read-error, status, send-queue, and shutdown implementation. Behavior is
  unchanged, but the two protocol loops can no longer drift apart.

### Fixed

- **Readable service references in task and state catalogs.** Service keys in
  `tasks.yaml` and `states.yaml` are written back with protocol and transport
  names, matching `services.yaml` and the 0.6.x form. Both the alias form and the
  composite `{ protocol, transport, entry }` form are accepted, so catalogs
  written by either the UI or the API keep working.
- **Alias normalization in the UI.** Loading a task or state definition replaces
  a saved composite key with the service's current alias when one exists. The
  task and state editors therefore show readable service names, and re-saving a
  definition does not rewrite it with a different form.

### API

- API version stays `1.0`. There are no request or response shape changes; the
  fixes are compatible with 0.7.0 clients.

## 0.7.0 - 2026-12-11

This release reshapes the JSON/WebSocket API into a compact Go-style envelope
and cleans up history storage. It is intentionally breaking; the API version
stays `1.0` because there is no compatibility promise yet. No migration is
provided: older history files are rejected and regenerated.

### Changed

- **Compact envelope.** Requests use `{i,q,p}`; success responses use
  `{i,q,p}` and omit empty `p`; errors use `{i,q,e:{c,m,p}}`; notifications use
  `{q,p}`. Error codes are contiguous numbers `1..35`.
- **Numeric component IDs.** Protocol and transport IDs are `u16` in the API
  and internal service keys (`1` Z-Wave, `2` ZigBee; `1` serial). YAML accepts
  names or numbers and writes names. User-defined IDs stay strings and runtime
  IDs stay UUIDs.
- **Configuration compatibility.** `config.yaml` and the service, task,
  schedule, and command catalogs keep their 0.6.x shape. `states.yaml` also
  accepts the old `type: zwave` probe tag on requests, responses, and updates;
  0.7 writes the untagged probe shape. Old history files are still not
  migrated.
- **Compact message rows.** All message representations use
  `{i,t,service,s,p}`. List responses add `{services,messages:[{i,t,f,s,p}]}`
  and use `f` to index the service table. `messages.find` exact-ID mode returns
  an absolute oldest-first `index`.
- **CRUD/runtime split.** `services.list`, `states.list`, `tasks.list`,
  `schedules.list`, and `commands.list` return definitions; status methods
  return runtime state. Mutations return empty success. Add/update take the
  definition directly.
- **Status and lookup methods.** Added `protocols.catalog`, `states.status`,
  `states.findRecord`, `tasks.status`, `schedules.status`, and
  `commands.status`. Removed `protocols.list`, `protocols.info`,
  `protocols.params`, and `transports.list`.
- **Compact history.** Task history and run feed use `{tasks,triggers,runs}`
  tables and `{i,t,s,e,d?,ti,tg,o,a,n,x?}` rows. State logs and latest values
  use `states/services/probes` tables. `storeTotals` and `feed` statistics are
  gone. `server.info.protocolVersion` is now `apiVersion`.
- **TLOG v2.** Run records use numeric service keys, a single trigger ID in
  `RUN_CORE`, `u8` block kinds, optional-field bitmasks, derived action/next
  counts, and no per-run dictionaries. History segment version is `4`.
- **State pane navigation.** State record message links now locate the message
  in the Messages list instead of opening a modal. The state detail pane shows
  the record ID and linked message ID separately. In the Latest pane the record
  ID opens that record in the collector's state log; in the log pane it is plain
  text. The message ID opens the message in the Messages list.
- **Z-Wave state poll callback range.** State polls use the reserved
  `0xE0..=0xEF` callback range; manual tracked sends use the remaining non-zero
  IDs.

## 0.6.3 - 2026-12-10

This release makes the UI recover from a silently dead WebSocket. When a
request times out, the UI now reconnects and resyncs instead of showing the
error while staying "Connected". Protocol version `1.0` is unchanged.

### Fixed

- **UI reconnect after a half-open WebSocket.** Any timed-out request now
  triggers the normal reconnect and resync path, not only bootstrap requests.
  The banner names the request that timed out, for example
  `messages.list timed out`. A browser refresh is no longer needed when the
  socket stops delivering responses but has not reported a close.

## 0.6.2 - 2026-12-10

This release gates Z-Wave state polling on the controller's transmit-complete
callback instead of a fixed request gap, so slow or dead nodes cannot build up a
probe queue. A configurable retry backoff cap keeps failed nodes and probes from
retrying too often. Protocol version `1.0` is unchanged.

### Added

- **New `stateEngine.maxBackoff` setting.** Defaults to `5 min`; the effective
  value is at least `2 × responseTimeout`, and lower values are clamped with a
  warning.

### Changed

- **Z-Wave state polls wait for SendData completion.** Each probe uses a rotating
  callback ID from `1..255`, shared by every collector on the controller. The
  next probe is sent only after the matching `ZW_SEND_DATA` callback arrives, and
  the whole node attempt shares one `responseTimeout` deadline. The fixed probe
  request gap is gone.
- **Reports no longer hold the controller slot.** Once the last callback arrives,
  other nodes can poll while earlier points wait in a non-blocking report window.
  A point is not polled again until its previous window closes, so timeouts are
  deterministic.
- **Slow and failed nodes are scheduled fairly.** Slow successful attempts add a
  capped delay to their target. Node and point failures use capped exponential
  backoff. Controller-level failures (`Not idle`, callback timeout, and three
  consecutive transmit failures) open a per-service circuit breaker for
  `2 × responseTimeout`.
- **State polling status semantics.** `inFlight` now means a report is still
  expected. `nextPoll` includes report windows, backoff, and circuit cooldown.
  `lastError` may contain send-side errors. Response shapes and protocol version
  `1.0` are unchanged.
- **Z-Wave serial bitmask rendering.** Neighbor table lines, bridge multicast
  masks, virtual-node masks, and Long Range node masks now expand to node IDs
  through field roles in `zwave.json`. Long Range masks support a per-segment
  node base. The serial definitions for those commands also include their
  previously missing response layouts.
- **Escape clears list selections.** Task history and the state log now drop
  the selected row and its detail pane with Escape, matching the message list.

## 0.6.1 - 2026-12-09

0.6.1 makes state logs collector-focused, adds exact-point polling, and removes
misleading connection and window chrome.

### Added

- **Per-collector state logs.** The Log action on a collector opens a focused
  page for that collector instead of a combined all-states view. It filters by
  device, source, and a fixed time window (last hour, 24 hours, 7 days, 30 days,
  or all time). The Latest view refreshes silently once per second while open.
- **Per-point manual polls.** The Latest row action now queues one exact
  state/target/probe/device point instead of the whole collector.
- **Trigger ID filter in task history.** The per-task History view can narrow
  runs by a specific trigger ID in addition to trigger type, outcome, and time
  period.

### Changed

- **Z-Wave state polls use `ACK | AUTO_ROUTE` (`0x05`).** Explorer fallback is
  omitted because explore frames are broadcast-like and can overload a busy
  controller.
- **Catalog recompiles apply in order.** State runtime reconfiguration is
  serialized, so a slow compile cannot install an older catalog snapshot after a
  newer one.
- **Cheaper state matching.** Incoming Z-Wave frames are matched against the
  addressed node first, and link or unrelated frames skip the collector scan.
- **Simpler window chrome.** The bottom status bar is gone. Connection state
  stays in the top bar, the connection dialog shows when the initial data load
  completed, and the startup phase is labeled "Loading" instead of "Syncing".

### Fixed

- **Last-run metadata after retention.** Rewriting a task-history boundary
  segment now records the new frame offset, so the cached last run survives a
  restart after pruning.
- **Wasted space below the message list.** The table now reserves only its
  header and horizontal scroll bar, so it fills the window height instead of
  stopping short.

## 0.6.0 - 2026-12-08

0.6.0 focuses on large-history navigation and reliability: message history gains
sparse indexes and filtered bitsets, the gateway event path is lossless, and
WebSocket and history work stays off Tokio workers. The `.hseg` format moves to
version 3 with no migration; see the note below.

### Changed

- **Large message history navigation and search.** Message history now uses a
  version 3 `.hseg` format, plus rebuildable `.hidx` sparse row checkpoints for
  message segments. Unfiltered list windows read only the requested rows.
  Filtered lists and Find/F3 search build a compact in-memory bitset for the
  active filter, giving exact totals and direct `select`/`rank` access without
  materializing the full history. Time-bounded windows binary-search selected
  row timestamps, and the cache retains the list filter and recent search
  expressions.
- **Final timestamps for pending messages.** Pending outgoing messages receive
  their timestamp when they become terminal, keeping history append order equal
  to timestamp order. The live store is seeded from the retained history tail at
  startup, so a clock rollback cannot insert new rows out of order either.
- **Message-only history indexes.** Only message segments create `.hidx`
  checkpoints. Task and state history scan records in order, so they no longer
  pay for unused sidecars or a rescan after task retention rewrites a boundary
  segment.
- **Filtered history cache hardening.** The active-filter bitset is invalidated
  by a retention generation instead of row count alone, tail reads happen
  outside the cache lock, and short or stale bitsets fall back to an exact scan.
- **Schedule work stays off Tokio workers.** The automation scheduler computes
  cursor creation and advances on the blocking pool, matching the preview and
  list paths.
- **Lossless gateway event path.** Serial services now publish typed store
  events through a bounded in-memory queue. Message recording is async and waits
  for queue capacity, so a slow disk applies backpressure to the link instead of
  silently dropping history, task triggers, or state records. WebSocket fan-out
  remains a separate resync-based broadcast.
- **Per-partition purge lifecycle.** Task and state deletion closes the
  partition, removes it from the store map, and deletes its directory without
  holding a global history lock. Other tasks and states keep writing while a
  large directory is removed.
- **Typed RPC replies.** Dispatch now returns typed result values instead of
  building a `serde_json::Value` response tree. JSON serialization happens only
  at the HTTP/WebSocket boundary, once per response.
- **Lighter history reads.** `messages.get` decodes only the ID of non-matching
  rows, filtered queries reuse cached bitsets without copying them, and message
  and task appends take the retention write lock only when they are actually over
  a limit.
- **Sidecar validation.** A `.hidx` checkpoint that no longer points at a frame
  header is discarded and rebuilt instead of being used for a seek.
- **Larger history windows.** Messages, task history, and the state log request
  500-row windows; the run feed requests 200 rows.
- **List navigation follows visible rows.** Page Up/Down move by the number of
  rows actually visible in the table instead of a fixed 10-row step. Messages and
  run history keep an absolute cursor independent of the loaded window.
- **State collector save stays in the editor.** Saving an existing collector
  updates the draft in place, matching the task editor; creating a new collector
  still returns to the list.
- **Compact state ages.** The Latest state Age column now uses larger units such
  as `13h 3m`, `1d 7h`, and `1y 35d` instead of raw seconds.
- **Sparse config writes.** `config.update` omits settings equal to their
  built-in defaults from `config.yaml`, so untouched values keep following
  future default changes.
- **List table horizontal scrolling.** The State Latest and Collectors tables
  size their columns so their Action columns stay visible by default. Latest,
  Log, and task history now scroll horizontally when columns do not fit, joining
  the other list views.
- **States UI terminology.** Collector counts and the Latest subtitle use
  **probes** for runtime address × probe-definition instances.

### Fixed

- **Catalog loading without `config.yaml`.** Services, tasks, schedules,
  commands, and states written by the API are reloaded even when the optional
  core configuration file has not been created yet.
- **ID-restricted `messages.find`.** A find with `ids` now reports the hit's
  position among every metadata match instead of its position among just the
  candidate IDs.
- **Message history directory permissions.** The message history directory no
  longer inherits `log.dirMode`; only the log directory uses that setting.
- **Lossless event queue wakeups.** A producer waiting for queue capacity can no
  longer miss a drain notification and stall the serial link.
- **Shutdown covers early task exits.** Registry and discovery tasks are stopped
  by the run lifecycle even when the gateway task exits first, so an early
  failure cannot leave serial or discovery work running into a restart.
- **Task editor false dirty state.** Opening an existing task now compares
  against the same trimmed and sorted form that Save writes, so padded names,
  command arguments, or protocol lists no longer enable Discard or block Close.
- **State collector reaches routed nodes.** Z-Wave polls now use
  `ACK | AUTO_ROUTE | EXPLORE` (`0x25`) and callback ID `0`. ACK-only frames
  could not route to nodes outside direct range, and the unused callback stream
  is gone.
- **Slow WebSocket readers cannot pin the gateway.** Frame writes now have a
  deadline, so a peer that stops reading is disconnected instead of leaving its
  writer task and connection permit blocked indefinitely.

### API

- API version is `1.0`. There are no external clients yet, so the
  response-shape change does not require a version bump.

> The history format change has no migration. Old `.hseg` files are skipped by
> default (`history.onCorrupt: ignore`) and new history starts empty. Delete the
> old message, task, and state history directories to reclaim space, or use
> `history.onCorrupt: fail` to stop until they are removed.

## 0.5.3 - 2026-12-07

0.5.3 is a release focused on large-history navigation, faster automation editing,
and a cleaner paging API. It includes one response-shape change: paged history
methods return offset windows instead of timestamp cursors.

### Added

- **Store-wide message find.** `messages.find` returns the first matching row
  with its absolute oldest-first `position` and the matching `total`, so a client
  can jump to a hit without downloading the history.
- **Virtualized history tables.** The Messages, Run History, and State Log views
  request 50-row windows around the visible row, keep the scrollbar over the full
  filtered `total`, and show placeholders while a window loads.
- **Task and collector editor trees.** Triggers, actions, next rules, targets,
  and probes get a persistent navigation tree with per-section details, add,
  move, and remove controls, and selection that survives edits.
- **Recognize raw payload filters.** A raw byte condition can be turned back into
  an editable Z-Wave frame condition. Equivalent interpretations are offered in
  a chooser with the exact matched-byte preview.
- **Per-target poll queues.** Each state target rotates its own node queue. An
  expected report, or an optimistic update with `deprioritizeOnUpdate`, moves the
  node to the end, and multiple probes on one node are spaced by a fixed 250 ms
  gap.
- **`deprioritizeOnUpdate`** on state targets completes the active poll attempt
  when a matching optimistic update arrives.

### Changed

- **History paging API.** `messages.list`, `states.log`, and `tasks.history` take
  `offset` and return a matching `total` (plus `position` for messages). The
  `next` cursor is gone; `from` and `until` are time-range filters only.
  `tasks.runFeed` keeps its timestamp cursor because it reads the bounded
  in-memory feed.
- **State collector configuration.** `stateEngine.requestGap` was removed; the
  internal probe gap is fixed at 250 ms. Configs that still contain `requestGap`
  are rejected as unknown fields.
- **Request probes need a response.** A state probe with a `request` must also
  define at least one expected `response`, so every poll can complete or time out
  deterministically.
- **Less work on Tokio workers.** State compilation and single-schedule
  next-occurrence calculations now run on the blocking pool, message listing
  scans history once instead of twice, and message, task, and state windows share
  one paging helper. Catalog mutations build their replacement snapshot outside
  the read lock, state-record batches avoid a full clone before the history hop,
  and log timestamps are formatted on the writer thread instead of a Tokio
  worker.

### Protocol

- Protocol version stays `1.0`. The paged history responses replace `next` with
  `total`/`position`; clients that read `next` must switch to offset windows.
  There are no external clients yet, so no protocol bump is required.

## 0.5.2 - 2026-12-06

Patch release focused on Z-Wave controller command coverage, direction-aware
decoding, state/UI fixes, and removal of unused compatibility paths.

### Added

- **More Z-Wave controller commands in the builder.** Return-route, SUC/SIS,
  learn-mode, network-update, and send-SUC-ID commands now expose their
  documented fields, response values, and callbacks. Association reports show
  the group counts separately from the node list, and Multi Channel Association
  and IP Association include the endpoint byte.
- **Direction-aware frame decoding.** Messages carry their incoming or outgoing
  direction into the decoder, so a serial request and a callback with the same
  length no longer share the wrong field layout.

### Fixed

- **New state points poll promptly.** Reconfiguring the collector runtime keeps a
  newly added point's initial due time instead of clearing it.
- **Device labels in state tables.** The Latest and Log views resolve known
  Z-Wave node IDs to the names from `entities.json`, and the record detail shows
  the same label.
- **Developer gallery build.** The `gallery` example no longer references a
  widget that was removed in 0.5.1, so `cargo run --example gallery` works
  again.
- **Zero-byte size fields.** Task and configuration size editors share one
  parser and show an unset limit as `0 B` instead of `0 TiB`.
- **Catalog ID errors.** Schedule and command validation now reports a catalog
  ID error instead of calling every ID a task ID.

### Changed

- **Compatibility aliases removed.** The unused `events.messageDropped`
  notification, the `?server=`/`--server` UI aliases, and the snake_case
  `device_id`/`service_id` entity keys are gone. Use `events.messageTrimmed`,
  `?gateway_url=`/`--gateway-url`, and the camelCase keys.
- **History format cleanup.** The unused stderr slot was removed from task-run
  command records, so the `.hseg` segment version is now `2`. Older history
  segments are not migrated; with `history.onCorrupt: ignore` they are skipped
  with a warning.
- **Lighter message and history queries.** Message listing clones only the live
  rows newer than the persisted history, ID filters use a hash set, and periodic
  history flushes share one blocking task instead of four. These are internal
  performance changes with no API impact.
- **Deterministic schedule fallback.** If the host timezone cannot be detected,
  schedule calculations use UTC instead of repeating the platform lookup on
  every request.

### Protocol

- The unused `events.messageDropped` notification was removed. No emitted
  request or response shape changed, so the protocol version stays `1.0`.

## 0.5.1 - 2026-12-06

Patch release focused on startup and history performance, shutdown safety, and
documentation accuracy. The JSON-RPC protocol stays `1.0`; there are no request
or response changes.

### Fixed

- **Solar event times.** Sunrise, sunset, dawn, dusk, and solar noon now use the
  correct day number in the solar calculation, so events no longer shift by
  about 12 hours.
- **Startup with large state logs.** The gateway restores latest values only for
  state points that are still configured and stops scanning a state once those
  points are found, so a large or partly obsolete log no longer delays startup.
- **Recent history lookups.** `messages.get` and `tasks.getRun` scan the newest
  segments first and decode only the matching record, so details open quickly
  even when the history is large.
- **Soft-restart history safety.** Task and state history reject late writes from
  abandoned runs after shutdown, runs that ignore the drain timeout are aborted,
  and message history is flushed even when the gateway task exits early, so
  files reopened by the next runtime cannot be written by the old one.

### Changed

- **Quieter message events.** The unused internal message-drop event path is
  gone. The public `events.messageDropped` notification stays defined for older
  clients, but the gateway does not emit it.

### Protocol

- No changes. The protocol version stays `1.0`.

## 0.5.0 - 2026-12-05

Release focused on background device state collection. The JSON-RPC protocol
stays `1.0`; the new API is additive.

### Added

- **State collectors.** A new `states.yaml` catalog defines named collectors
  with target groups, addresses, polling intervals, probes, expected responses,
  and optional optimistic update rules.
- **Background polling.** A shared scheduler polls one node slot per service at
  a time, respecting `stateEngine.minPollInterval`, `requestGap`, and
  `responseTimeout`. Due, unsolicited, and optimistic updates postpone the next
  poll.
- **State API.** `states.list`, `states.get`, `states.add`, `states.update`,
  `states.remove`, `states.latest`, `states.log`, `states.poll`, and
  `states.purgeLog`.
- **Fast latest values.** `states.latest` reads current raw values from memory
  with age, interval, next-poll, source, and error metadata.
- **Persistent state logs.** Each state has its own segmented `.hseg` log with
  per-state row/size retention. Raw records survive message-log retention and
  link back to the message log by ID.
- **Optimistic state.** Successful outgoing `SendData` and `SendDataMulti` Set
  commands can update state as `source: optimistic`; a later report replaces
  it. Probe rules live in `probes[].updates` and use per-field checkboxes from
  the Z-Wave JSON layout. The resulting `mask` supports bit-level matching for
  packed fields such as Meter type/scale.
- **Previous-value hints.** Collector history settings and task limits/history
  show `was: …` beside changed values, matching the Configuration tab.
- **Multi Channel support.** Z-Wave probes can target an endpoint through Multi
  Channel Command Encapsulation.
- **States UI.** New top-level States tab with Collectors, Latest, and Log
  views. Top-level shortcuts are now `Ctrl+1..7`. Targets can copy all probes
  from another collector target, with unique generated names and IDs, and the
  Log view can purge the selected state's saved records.
- **State events.** `events.stateRecordNew` and `events.stateTrimmed` on the
  `states` topic.
- **Configuration.** `files.states`, `history.states`, and `stateEngine` are
  editable in the Configuration view and validated by the gateway.
- **Schedule default location.** The location dialog can save coordinates as
  the shared default and switch the current schedule to use it.
- **Message builder node carry-over.** Switching between single- and
  multi-node sends keeps the entered node ID; multi-node sends reduce to the
  first node when switching back to a single target.

### Limitations

- State collectors support Z-Wave only in this release.
- Z-Wave S0/S2 secure devices, including garage openers and locks, are not
  supported by the state collector yet.
- CRC16 and Security/S2 encapsulation matching, Z-Wave Long Range, and
  broadcast optimistic updates are deferred.
- State values are returned as raw bytes; parsing remains a client concern.

### Protocol

- Protocol version stays `1.0`. Existing requests and responses are unchanged.

## 0.4.3 - 2026-12-04

Patch release focused on accurate Z-Wave scale and precision reporting. There
are no configuration or protocol changes.

### Added

- **Editable scale controls with predefined or custom values.** Z-Wave scale
  fields can show predefined choices while still accepting a custom numeric
  value. The control is used by Meter Report, Multilevel Sensor Report,
  Thermostat Setpoint, and Humidity Control Setpoint.
- **Meter Report scale labels by meter type.** Meter Report now combines the
  high and low scale bits and labels scale `0` as `kWh` for electric meters,
  `Cubic meters` for gas and water meters, and the remaining known units for
  each meter type. The mapping lives in `zwave.json`, so it can be extended
  without changing code.
- **Sensor Multilevel scale labels.** Scale names now follow the selected
  sensor type from the bundled `zwave.json` catalog.

### Fixed

- **Precision values in command responses.** Meter Report, Multilevel Sensor
  Report, Thermostat Setpoint, Humidity Control Setpoint, Prepayment, and Energy
  Production values now render with the encoded decimal precision. The decimal
  point is inserted into the integer string, so no floating-point conversion or
  rounding is involved.

### Protocol

- Protocol version stays `1.0`. There are no JSON-RPC request or response
  changes in this release.

## 0.4.2 - 2026-11-30

Release focused on Z-Wave command-class coverage and readable long-name
pickers. There are no configuration or protocol changes.

### Added

- **Complete Meter command class.** Meter Get now exposes rate type and scale,
  Meter Report exposes meter type, rate type, scale, precision, size, and value,
  and Meter Supported Report exposes supported rate types, reset support, and
  supported scales. Meter Pulse, Energy Production, Basic Tariff Info,
  Prepayment, Meter Table, Rate Table, and Tariff Table classes also gained
  their standard commands and typed fields.
- **Typed Meter fields in the builder.** Meter Get and Meter Report now use the
  catalog fields instead of a fixed preset, so rate type, meter type, scale,
  precision, and size are editable in the Send message dialog.
- **Missing commands across the Z-Wave catalog.** Multilevel Switch, Multilevel
  Sensor, Configuration, Thermostat Setpoint, Thermostat Operating State,
  Humidity Control Setpoint, Firmware Update, Time, Multi Channel, Association
  Group Information, Security, Security 2, User Code, Schedule Entry Lock,
  Door Lock Logging, Climate Control Schedule, Entry Control, Irrigation,
  Lock, Grouping Name, Geographic Location, IP Association, Z/IP Naming,
  Mailbox, DMX, and other classes now list their standard commands.
- **Wider searchable dropdowns.** Known-node, command-class, command, operation,
  and task selectors now size their popup to the widest option, up to a screen
  cap. Labels that still do not fit show their full text in a hover tooltip.

### Fixed

- **Incorrect catalog command IDs.** Energy Production now uses Get `0x02` and
  Report `0x03`; Security uses the standard `0x02`/`0x03` supported commands,
  `0x40`/`0x80` nonces, and `0x81` encapsulation; Multi Channel uses the
  standard `0x0D` encapsulation and `0x0E`/`0x0F` aggregated-members commands;
  Time includes Time Offset Set and the correct offset IDs.
- **Command selection in the builder.** Choosing a different command class now
  always selects that class's first command instead of keeping a same-numbered
  command from the previous class.
- **Three-byte unsigned fields.** The builder now parses, encodes, and restores
  unsigned fields of one to eight bytes, covering the Meter Table status,
  dataset, and Prepayment currency fields.
- **Callback ID defaults.** Z-Wave commands with a callback ID now default to
  `0` (callback disabled) in the builder and filter editors instead of `1`.

### Protocol

- Protocol version stays `1.0`. There are no JSON-RPC request or response
  changes in this release.

## 0.4.1 - 2026-11-29

Patch release that adds millisecond precision to task delay actions in the UI.
There are no configuration or protocol changes.

### Fixed

- **Task delay actions with milliseconds.** The task editor's Delay and jitter
  fields now offer `ms` units and accept values below one second, down to
  `1 ms`. Previously the duration picker only exposed seconds and larger units.

### Protocol

- Protocol version stays `1.0`. There are no JSON-RPC request or response
  changes in this release.

## 0.4.0 - 2026-11-29

Release focused on in-process restart, unified bounded history storage,
task-action flexibility, richer run diagnostics, message navigation, and
prefix-aware web startup. The JSON-RPC protocol stays `1.0` even though the
configuration and task schemas change.

### Added

- **In-process restart.** `system.restart` now tears down and rebuilds the
  gateway runtime inside the same process. The process ID stays the same, all
  startup-scoped configuration and catalogs are reloaded, and console, Windows
  service, and Linux systemd runs all use the same loop.
- **Restartable logging.** The log writer and rotation sink are started fresh
  for each run, so `log.*` changes apply on restart. Logging no longer uses
  `tracing`/`tracing-subscriber`: records go straight to the writer thread, and
  `RUST_LOG` selects levels with a small `target=level` subset.
- **Delay action.** Tasks can pause between actions with an optional deterministic
  jitter. A leading delay still sets `delayedUntil`.
- **Task enabled action.** A task can enable or disable another task; the change
  is persisted to `tasks.yaml`. Self-targeting is allowed for this action.
- **Skipped-next telemetry.** Run records now include `skippedNext` entries with
  the target, matching rule, selector exit code, and reason when a next target
  cannot start.
- **Richer run detail.** Collapsible per-action cards show timings, command
  arguments and output, message payloads and IDs, delay waits, and task-toggle
  results. Next tasks show started children and skipped targets, and child-run
  links open the run in the Runs view.
- **Message links.** Message action and message-trigger IDs open the linked
  message in the Messages list. A missing message shows a warning and loads the
  oldest message page.
- **Prefix-aware web startup.** The browser UI derives its default WebSocket
  endpoint from the page directory, for example `/hodeco/` →
  `ws://host/hodeco/api/ws`.

### Changed

- **Server restart text.** The confirmation now explains that the gateway
  restarts in place; the old external-supervisor wording is removed.
- **Task editor.** Commands, messages, delays, and task toggles are all action
  cards. Actions and next rules have **Up**/**Down** reordering controls.
- **Task schema.** Top-level task `delay` and `jitter` are removed; use a Delay
  action instead.
- **Next rules.** A task cannot target itself directly in `tasks` or `cases`;
  indirect loops through other tasks remain allowed.
- **Runs detail.** Actions are collapsed by default unless they failed. The
  bottom detail pane starts taller, and Task History uses the same richer pane.
- **Process restart helpers removed.** Console self-relaunch, the Linux
  restart-exit code, and the Windows restart-helper process are gone.
  `hodeco restart` remains a service-manager administrative command.
- **Configuration break.** `messageLog` and `taskLog` keys are rejected. History
  data is not migrated: old `messages.log` and `*.tlog` files are left
  untouched and are never read. Configure `history.messages.dir` and
  `history.tasks.dir` for the new segmented files.
- **Message history semantics.** Only finalized messages are written. Pending
  outgoing messages are held in memory, then recorded as timed out when they
  exceed `history.messages.pendingTimeout` or the runtime shuts down.
- **Task history metadata.** `tasks.history` reads run summaries without
  decoding action payloads, and `storeTotals` reports the retained rows and
  bytes per task.

### Fixed

- **Scheduler repeat resume.** A restart or catalog edit inside an active repeat
  window now continues the remaining repeats instead of jumping to the next base
  occurrence. Occurrences more than five seconds overdue are skipped instead of
  replayed in a burst after a suspend or clock jump.
- **Pending history transition.** A terminal message state can no longer
  deadlock the history writer while retention prunes a segment.
- **Live message list.** `messages.list` merges the live store during the short
  window before history is written, and `messages.get` checks the live store
  before scanning history.
- **Run cancellation after completion.** `tasks.cancelRun` returns
  `runNotFound` once the run is recorded, even while its optional history write
  is still finishing.
- **UI resync and dialogs.** Bootstrap request timeouts now force a reconnect
  instead of reporting a successful sync, stale schedule-preview timeouts no
  longer clear a newer preview, and Run-now errors stay visible in the dialog.

### Protocol

- Protocol version stays `1.0`.
- `TaskRun` gains the additive `skippedNext` field and `RunAction` gains
  `delay` / `taskEnabled` result fields.
- `events.taskRunStarted.delayedUntil` now describes the end of a leading Delay
  action.
- `events.messageTrimmed` is added with `{ before, storeTotal }`. `messages.list`
  `storeTotal` counts retained history rows plus pending outgoing messages and
  live-store rows that are not written to history yet.
- `events.messageDropped` remains part of the protocol but is not sent when the
  in-memory hot store evicts a message.

## 0.3.4 - 2026-11-28

Patch release that makes `ZW_SEND_DATA` summaries show the nested command
instead of only the target node and byte count. There are no configuration or
message-log format breaks.

### Changed

- **ZW_SEND_DATA request summary.** Outgoing messages now show the target node
  and the nested command summary, for example
  `ZW_SEND_DATA → node 5 · SWITCH_BINARY Set · On`.
- **ZW_SEND_DATA_MULTI request summary.** The summary now includes the target
  node list and the nested command summary.

### Protocol

- Protocol version stays `1.0`. There are no JSON-RPC request or response
  changes in this release.

## 0.3.3 - 2026-11-28

Patch release focused on Z-Wave catalog accuracy, filterable selectors,
browser clipboard behavior, and run-detail readability. There are no
configuration or message-log format breaks.

### Added

- **Filterable known-node pickers.** Z-Wave `node` and `nodeList` fields now
  show a searchable known-node dropdown in the message builder and frame-filter
  editors. Field detection is driven by `zwave.json`; labels come from
  `entities.json`.
- **Filterable task-editor selectors.** Schedule, target-task, command, and
  next-rule command pickers now use the same searchable dropdown with a fixed
  popup height. Target tasks remain multi-select.
- **Send again.** The message context pane and expanded message dialog can
  requeue the current payload through its service.
- **Z-Wave SendData response fields.** Send paths now define a typed `retVal`
  response field in `zwave.json` instead of falling back to raw data.

### Changed

- **Z-Wave API names.** Serial commands use official names such as
  `ZW_APPLICATION_UPDATE` and `ZW_SEND_DATA`. Command classes use the official
  names without the `COMMAND_CLASS_` prefix, for example `ASSOCIATION` and
  `SWITCH_BINARY`.
- **Basic Set default.** The `ZW_SEND_DATA` builder starts with `BASIC` /
  `Basic Set` instead of `SWITCH_BINARY`.
- **Bottom-pane layout.** Long message and run values wrap, and the detail panes
  can scroll in both directions when content still exceeds the panel.

### Fixed

- **Browser `Ctrl+C` in bottom panes.** Selection copying now works over plain
  HTTP by writing the selected text through the browser copy event's
  `clipboardData` while the event is active.
- **Run detail debug text.** Message actions, command arguments, exit codes,
  selector outcomes, and error stages now use readable values instead of Rust
  `Debug` output such as `Some(...)`.
- **ZW_SEND_DATA response value.** `0x01` is now displayed as `Success`, and
  `0x00` as `Failure`, matching the Serial API response.

### Protocol

- Protocol version stays `1.0`. There are no JSON-RPC request or response
  changes in this release.

## 0.3.2 - 2026-11-26

Patch release with task-builder restoration, package upgrade safety, copyable
UI text, and more complete Z-Wave decoding. There are no configuration or
message-log format breaks.

### Added

- **Copyable text in Messages and Runs.** Table text and the inline message,
  run, and run-history detail panes are selectable. `Ctrl+C` copies the
  selection. Row clicks and double-click-to-expand still work.
- **Z-Wave node information decoding.** `ApplicationControllerUpdate`
  `node info received` payloads are split into basic, generic, and specific
  device classes plus supported and controlled command class lists. The
  `0xEF` support/control marker is honored. Other update statuses keep their
  raw payloads.
- **More Z-Wave catalog decoding.** `SerialAPIStarted` and
  `Multi Channel Capability Report` command-class lists resolve to class names.
  `GetInitData` node bitmasks expand to node IDs. `GetCapabilities` function
  bitmasks expand to Serial API function names. `ZW_GetNodeProtocolInfo`
  responses expose listening/routing/speed/protocol flags, optional/FLiRS/
  beaming/security flags, and basic/generic device class names.

### Changed

- **Package upgrades preserve device labels.** Linux packages install
  `/usr/share/hodeco/site/entities.json` as a conffile (`%config(noreplace)` on
  RPM), so local node labels survive upgrades. Debian may prompt with a
  `.dpkg-dist` merge file; RPM writes `.rpmnew`. The staged package site tree no
  longer contains `entities.json`; it is installed through the conffile entry.

### Fixed

- **Task message builder restores typed Z-Wave fields.** Reopening a saved task
  message now restores fields for any command with a `zwave.json` layout, not
  only the built-in command presets. The stored frame is rebuilt and compared
  before the typed state is accepted; otherwise the raw editor remains.

### Protocol

- Protocol version stays `1.0`. There are no JSON-RPC request or response
  changes in this release.

## 0.3.1 - 2026-11-26

Patch release with run-history, Z-Wave builder, restart, and first-run access
fixes. There are no configuration or message-log format breaks.

### Added

- **Live rows in per-task history.** `tasks.history` accepts
  `includeFeed: true`. Matching rows from the in-memory run feed are merged with
  file rows and deduplicated by run ID before paging. The History view sets this
  flag, so recent runs remain visible for tasks without persistent history.
- **AUTO_ROUTE by default.** Z-Wave SendData-style builder operations select
  `ACK` and `AUTO_ROUTE` by default. The defaults come from the command catalog
  and can still be changed per message.
- **Thermostat Setpoint types.** Added Away heating, Away cooling, and Full
  power labels for the newer setpoint type values.

### Changed

- **Server restart now restarts the gateway.** `system.restart` performs a
  graceful shutdown and starts the gateway again instead of only stopping it.
  Console runs start a replacement process, systemd uses its failure-restart
  policy, and the Windows service restarts through the service manager. The
  Server tab and confirmation dialog explain the new behavior.
- **Default HTTP bind is now `0.0.0.0`.** The UI and API accept connections on
  every IPv4 interface by default. Set `httpServer.bind: 127.0.0.1` for
  loopback-only access. Authentication and TLS are still not implemented.
- **Blank catalog IDs stay blank until save, then the server generates them.**
  The task, schedule, and command editors no longer refill an intentionally
  cleared ID field while typing. IDs are still derived from the name by default.

### Fixed

- **Z-Wave Thermostat Setpoint size parsing and building.** The size field now
  uses the wire values `1`, `2`, and `4` for 1-, 2-, and 4-byte values instead
  of `0`, `1`, and `2`. One- and two-byte reports decode correctly, and the
  builder emits the matching precision/scale/size byte and value width.
- **Per-task history for tasks without persistent history.** The History action
  now shows recent in-memory runs instead of an empty page when the task has no
  TLOG file. Rows that also exist in the file are returned once.
- **Browser ID generation.** IDs generated in the web UI use `web-time` instead
  of `std::time::SystemTime`, which panics on `wasm32-unknown-unknown`.
- **Z-Wave size-field regression coverage.** Added a catalog test covering the
  size mappings for Thermostat Setpoint, Multilevel Sensor, Meter, Humidity
  Control Setpoint, and Configuration.

### Protocol

- Protocol version stays `1.0`. `tasks.history` adds the optional `includeFeed`
  request field; it defaults to `false`, so existing clients keep file-only
  behavior.

## 0.3.0 - 2026-11-25

0.3.0 adds ZigBee support over Ember EZSP serial coordinators, with the same
raw-relay model as Z-Wave, and improves the Z-Wave builder and filter. There are
no configuration or message-log format breaks in this release.

### Added

- **ZigBee (Ember EZSP) services.** `protocol: zigbee` over `transport: serial`.
  The gateway owns ASH framing, acknowledgements, retries, reset, reconnect, and
  EZSP version negotiation; clients send and receive canonical EZSP frames:
  `seq | frameControlLow | frameControlHigh=0x01 | frameId (LE) | parameters`.
  Discovery negotiates EZSP and reports the stack version. The HUSBZB-1 ZigBee
  side defaults to 57600 8N1.
- **Serial flow control.** `flowControl` accepts `none`, `software`, or
  `hardware` and defaults to `none`.
- **ZigBee link tuning.** `ashAckTimeout` (default 1.6 s) and `ashMaxRetries`
  (default 5) control ASH acknowledgement timing and retry count; the gateway
  reopens the link when the retry count is exhausted.
- **ASH link diagnostics.** ASH ACK/NAK/RST/RSTACK/ERROR frames are stored as raw
  wire messages in the message history. A missing acknowledgement is visible as
  an outgoing EZSP request that never reaches the acknowledged state, with no
  corresponding link ACK. ASH link frames never trigger tasks.
- **ZigBee message decoding and builder.** EZSP request, response, and callback
  layouts, nested ZCL cluster commands and attributes, and raw ASH link-frame
  decoding. Curated clusters include On/Off, Level, Color Control, Groups,
  Scenes, Identify, and the common measurement clusters. The builder covers
  coordinator commands such as `networkInit`, `formNetwork`, `permitJoining`,
  `leaveNetwork`, `sendUnicast`, `sendBroadcast`, and `sendMulticast`, with typed
  little-endian fields. Send commands can compose a ZCL payload with cluster and
  command pickers, general ZCL commands, direction-aware fields, manufacturer
  codes, typed payload fields, and known-device NWK/endpoint selection. Fielded
  requests can be restored from decoded frames; raw EZSP parameters and raw ZCL
  bytes remain available as fallbacks. Unknown commands and clusters fall back
  to raw bytes.
- **ZigBee payload conditions.** Match the EZSP command, network address, group,
  cluster, endpoint, other fixed EZSP fields, raw EZSP parameters, ZCL frame
  control/direction, general or cluster ZCL commands, typed ZCL fields, and raw
  ZCL payloads. A Request/Response switch selects the EZSP field layout. Fields
  that the selected command does not carry are disabled and cleared, so an
  address is not left attached to `permitJoining` or another non-addressed
  command. Group ID matching covers `sendMulticast` and group-addressed
  `incomingMessageHandler` frames.
- **ZigBee entity labels and codec data.** `entities.json` accepts 16-bit NWK
  addresses, optional EUI-64, endpoint, and profile metadata. The parsed view
  labels known sender/destination addresses, and the builder and filter offer
  known-device pickers. Legacy `device_id` and `service_id` keys remain accepted
  as aliases. `zigbee.json` provides runtime-editable EZSP commands, general ZCL
  commands, ZCL frame-control metadata, and ZCL cluster definitions, loaded like
  `zwave.json`.
- **Service status detail.** `ServiceStatus.detail` optionally carries
  protocol-specific information such as `EZSP v4 · stack 0x5410`.
- **Z-Wave builder and filter improvements.** TX option checkboxes come from the
  serial command's `txOptions` values, and broadcast TX options are fixed.
  Command class and command pickers list catalog values only; the **Match in
  filter** checkbox controls whether the selected value participates. New
  Z-Wave frame conditions start at Basic Set, so the common case needs no extra
  selection. Command-class payloads can optionally be matched with typed
  fixed-width fields; only checked fields participate, and raw command data
  remains the default or an extra tail when typed fields are enabled. The node
  field offers known nodes from `entities.json`, and typed command fields use
  enum, flag, boolean, and numeric editors instead of free-form text.
- **Z-Wave catalog corrections.** Display names such as Switch Binary, Switch
  Multilevel, Scene Activation, Start Level Change, and Meter Supported Get now
  use normal spacing. Classes without named command definitions remain usable:
  the builder accepts raw command bytes with the class byte added automatically,
  and the filter accepts a numeric command ID with raw parameters.
- **Demo fixtures.** ZigBee service, discovery, EZSP, ASH, and ZCL messages,
  including `permitJoining`, `sendUnicast`, On/Off, Level, Color Control, and
  attribute reports. The entity catalog maps several ZigBee NWK addresses,
  endpoints, profiles, and EUI-64 values; discovery also includes unconfigured
  serial ports that can be added.
- **Linux packaging.** The `.deb` and `.rpm` packages now install a systemd unit,
  a sysusers definition, a default `config.yaml`, and maintainer scripts. They
  create or repair the service account, add serial groups when present, prepare
  the runtime directories, and start or stop the unit on install, upgrade, and
  removal.
- **ARMv6 release target.** `arm-unknown-linux-musleabihf` covers Raspberry Pi 1,
  Zero, Zero W, and 32-bit Raspberry Pi OS.
- **Task labels.** Tasks accept optional free-form `labels`. The Tasks UI shows a
  Labels column and a searchable label filter; selecting several labels matches
  tasks with any of them. Labels are organizational only and do not affect
  execution. Tools that create tasks through `tasks.add` can label them with
  `automated` or their own name.

### Changed

- **ZigBee discovery timing.** Discovery now allows the full EZSP reset and
  version-negotiation handshake instead of reusing the shorter Z-Wave probe
  budget, so HUSBZB-1 and similar coordinators are detected reliably.
- **ZIP log archives by default.** Rotated operational logs use ZIP compression
  by default. Set `log.archive: none` to keep rotated files as plain files.
- **Package-managed systemd unit.** When the service is installed by a package,
  `hodeco install` and `hodeco uninstall` leave it alone and point to the package
  manager instead of creating or removing a manual unit.

### UI

- The UI endpoint option is now `--gateway-url` and `?gateway_url=`.
- Failed dialog actions show a truncated error beside the buttons in the fixed
  footer, so a long scrollable body cannot hide it.

### Protocol

- Protocol version stays `1.0`. The new fields and capabilities are additive;
  the core configuration shape is unchanged. `tasks.yaml` gains an optional
  `labels` field; older binaries reject it because unknown fields are rejected.

## 0.2.0 - 2026-11-21

0.2.0 adds a protocol-agnostic automation engine, reusable schedules and
commands, per-task run history, and the Tasks area of the UI.

### Breaking changes

- **Configuration is split into five files.** `config.yaml` no longer accepts a
  `services` list. Services, tasks, schedules, and commands live in
  `services.yaml`, `tasks.yaml`, `schedules.yaml`, and `commands.yaml` next to
  the core configuration. There is no migration from the old single-file shape;
  an old `services` key now fails startup with an unknown-field error.
- **The message-log format is incompatible.** Existing message-history files
  are not migrated, renamed, or read. With `messageLog.onCorrupt: ignore` (the
  default) an unsupported file is replaced at startup; with `onCorrupt: fail`
  startup is refused. Delete or archive the old message log before upgrading.
- **The HTTP task action is removed.** Use a command such as `curl` or
  PowerShell for webhooks and HTTP requests.
- **Task actions always accept extra arguments.** The `allowTaskCommand` gate
  was removed. Command definitions are a reuse mechanism, not a security
  boundary.
- **One active run per task.** There is no overlap, queue, or per-task
  concurrency setting. Triggers that arrive while a task is running are
  suppressed and counted; they are not replayed later.
- **Task and schedule state is not caught up after downtime.** Missed schedule
  occurrences are skipped.
- **`tasks.get` now returns task info.** Run detail moved to `tasks.getRun`
  (`{ taskId, runId }`). This matches the other catalog `get` methods.
- **Command output is binary.** `actions[].command.stdout` is Base64-encoded
  bytes in JSON and in history. `stderr` is not captured. Selector stdin includes
  each command action's Base64 `output` and `outputTruncated` flag.
- **Task message actions no longer forward the trigger payload, and their payload
  is always Base64 bytes.** Task message actions must define a concrete
  `payload` string containing Base64-encoded bytes; there are no `source`/`text`
  variants. Compose it with the Send message builder. The trigger payload remains
  available to selectors and to `task`-type run history, but is not a message
  source.
- **Task definitions accept only message, schedule, and HTTP triggers.** Manual
  and API runs are always available and do not need a trigger entry. A task
  cannot declare another task as its trigger; task-to-task starts are expressed
  only in the source task's `next` rules. Run history still labels those runs
  with the `task` and `manual` trigger types.
- **Task history is opt-in and file-only.** Tasks without a `history` block no
  longer save completed runs. Set `history.maxRows` greater than zero to enable
  it; `history.maxSize` must then be at least 1 KiB. Persistent rows are no
  longer retained in service memory. The in-memory last-run summary remains
  available either way.
- **`tasks.history` uses `messages.list` paging.** The request no longer takes
  `next`; clients send the returned `from` / `until` bounds back. `tasks.getRun`
  resolves recent runs from the feed before falling back to the history file.
- **Message run triggers no longer include `direction`.** `state` already
  implies the direction, so the API and TLOG records omit it. There is no
  released history format to migrate.
- **`taskLog.maxSize` and `taskLog.maxRows` are removed.** Per-task history
  limits now live only in each task's `history.maxSize` / `history.maxRows`.
  `taskLog` keeps the directory, permissions, compaction, and corruption
  settings shared by every history file.
- **Schedule recurrence is flat.** The `on` and `loop` blocks are removed.
  `at`, `every`, `days`, `dayMatch`, `months`, and `years` are schedule-level
  fields. The old loop becomes a finite `repeatAt` list of offsets; there is no
  repeat count or unlimited repeat mode. Schedule jitter is a single top-level
  field applied to base and repeat occurrences.
- **Schedule repeats are fixed offsets.** `repeatAt: [30m, 1h]` runs once at
  30 minutes and once at 1 hour after each base occurrence, not 30 minutes and
  then 1 hour later. Repeats at or after the next base occurrence are skipped.
- **Schedule occurrences use `repeat`.** The occurrence kind `loop` is now
  `repeat`, and repeat occurrences include a one-based `repeatIndex`.
- **Multiple base cadences use multiple schedules.** A single schedule has one
  `every` value. Reference several schedules from a task instead of unioning
  cadences in one definition.

### Dependencies

- Added `chrono-tz` and `iana-time-zone` for IANA timezone and system-zone
  handling. Both are required for correct DST, calendar, and solar scheduling.
- `hodeco-ui` added `jiff` for civil date handling in the schedule date pickers.

### Configuration

- Added `files` to point at the four sibling catalogs.
- Added `taskLog` for settings shared by every task history file (`dir`,
  `fileMode`, `compactionFactor`, `compactInterval`, `onCorrupt`). Per-task
  retention is configured on each task's `history` block.
- Added `taskEngine` limits (`maxTriggerPayloadSize`, `maxConcurrentRuns`,
  `maxChainDepth`, `maxFanOut`) and the bounded `taskEngine.runFeed`
  (`maxRows`, `maxSize`).
- Added `messageLog.compactionFactor` and `messageLog.compactInterval`.
- `messageLog.autoPersist` now defaults to 60 seconds and controls how often
  message history is written to disk.
- `httpServer.maxConnections: 0` removes the practical connection cap.

### Automation

- Tasks with message, schedule, and HTTP triggers, always-available manual/API
  runs, and task-to-task starts from next rules.
- Sequential command and message actions with `failFast`, `runTimeout`, and
  optional 8 KiB-per-run output capture.
- Next-task rules: `always`, `allSucceeded`, `anyFailed`, `allFailed`, and
  `command-result` with exit codes `0..254` (`255` is reserved for selector
  errors).
- Reusable command catalog with JSON on stdin, fixed plus task arguments, an
  optional working directory, and a timeout.
- Reusable schedule catalog with fixed times, hourly minute marks, civil
  twilight and solar events, calendar intervals, day/month/year filters,
  allow/deny windows, exceptions, repeats, and deterministic jitter.
- Sunrise and sunset apply the observer elevation horizon-dip correction.
- HTTP hook at `/api/hooks/{task}` with optional `X-Hodeco-Secret`.
- Added the bounded in-memory run feed (`taskEngine.runFeed`, default 1,000 rows
  / 4 MiB). It holds recent runs from every task, evicts the oldest by rows or
  bytes, and clears on restart. `tasks.runFeed` exposes it with
  `messages.list` paging, and `events.taskRunDropped` reports evictions.
- Task history is opt-in and file-backed. Tasks without a `history` block do
  not save completed runs. When enabled, the service keeps only row/byte
  metadata and the latest summary per task; list and detail reads decode files
  on demand. `history.maxRows: 0` disables history for that task.
  Schedule-trigger `maxRuns` is counted in memory and is independent of history.
- Per-task `history.maxSize` and `history.maxRows` control history-file
  retention. Cleanup of files for removed tasks runs at startup.
- Repeats run once per `repeatAt` offset after every base occurrence, including
  a from-only one-shot. A repeat at or after the next base occurrence is
  skipped; `until` stops repeats at its boundary. Allow/deny suppress an
  attempt without changing the remaining offsets.
- Negative nth weekdays (`-1mon` … `-5mon`) are supported end to end.
- Repeat offsets with long calendar cadences use a previous-base lookback
  instead of the previous 31-day cap.
- `tasks.*`, `schedules.*`, and `commands.*` RPC methods, plus
  `events.taskRunStarted`, `events.taskRunFinished`, and
  `events.taskRunDropped` on the `tasks` topic.
- Tasks support an optional `delay` and symmetric `jitter`, capped at 24 hours
  combined. Delayed runs remain active, hold their concurrency slot, and count
  toward `runTimeout`. Run summaries and run-started events include
  `delayedUntil`.
- `schedules.setDefaults` updates the shared location and timezone in
  `schedules.yaml` and revalidates every existing schedule. `schedules.list`
  also returns the resolved host `systemTimezone`.
- `schedules.solarPreview` returns sunrise, sunset, dawn, dusk, solar noon,
  and nadir for a location and local date.

### UI

- Top-level navigation is now Services, Messages, Tasks, Configuration, Server,
  and Console; Services contains Services and Discovery sub-tabs.
- Tasks contains Tasks, Schedules, Commands, and Runs.
- The task list mirrors the Services table, with text row actions and stable
  empty/filter states.
- Full-page task and schedule editors, a command modal, and a Runs view with
  inline details.
- Configuration edits the shared `taskLog` block alongside the message log.
- Configuration also edits the catalog `files` paths and `taskEngine` safety
  limits, including the run feed, with grouped controls and inline field
  descriptions.
- Service parameter dialogs use the same muted help-text style.
- The Schedules page has a **Defaults** editor for shared location and timezone.
  Timezone uses **Default / Custom** radios with an inline searchable IANA
  dropdown; location uses **None / Custom** with a gated **Set location…** button.
  Save stays disabled until something changes. The schedule editor mirrors this
  with **Default / Custom** location labels.
- Location editing uses one shared two-pane dialog with coordinates and a
  solar-event preview filling the two halves of the dialog; the body scrollbar
  only appears when needed.
- Schedule **From** and **Until** use a `YYYY-MM-DD` field, **Pick date**, and a
  **Time** checkbox with hour/minute/second controls. Time controls stay visible
  but greyed when off. Dates use the schedule timezone; a checked time is
  converted to RFC 3339 for the API. Invalid drafts report in the fixed header.
- Date pickers can be closed and reopened reliably; clicking the button while a
  picker is open now closes it.
- Schedule and task jitter use one unlabelled row with **Add jitter**, `±`, and
  the shared number-plus-unit duration editor; disabled controls remain visible.
- Runs is a windowed chronological feed: 50-row pages, a 1,000-row local
  window, newest at the bottom, and autoscroll only while already at the bottom.
  The page-size selector and manual older-page button are gone. Active runs show
  a spinner and elapsed time; new rows while scrolled up are counted instead of
  forcing a scroll. The resizable bottom detail pane matches Messages.
- Running and completed runs share one selection and keyboard model. Clicking
  the selected row or **Close** clears the selection and hides the pane. Detail
  shows a hex payload and “Output: not captured” when capture is disabled. Row
  clicks use run identity like Messages, so filtered and running offsets cannot
  select the wrong row. Cell text is non-selectable so clicking any label
  selects the row, and selecting a run no longer locks Tab focus in the list.
- **Cancel active runs.** `tasks.cancelRun` takes a task and run ID and stops a
  delayed or running run: it kills the current command process, skips remaining
  actions and next rules, and records a `cancelled` run with a “cancelled by
  user” error distinct from timeout messages. The task list has a separate
  **Cancel** action, running rows put **Cancel** in the Runs **Control** column,
  and running-run detail has **Cancel run**. `tasks.get` and `tasks.list` expose
  `runningRunId` for the active run.
- The task row's **History** action opens a full-page per-task history backed by
  `tasks.history`, with the same keyboard navigation, selection, windowed
  paging, and bottom autoscroll as Runs. Enabling history log in the task editor
  starts at 200 rows / 100 KiB; existing tasks keep their configured limits.
- Task history adds Trigger, Outcome, and Period filters backed by
  `tasks.history`; the UI does not filter an in-memory copy of the history.
- Run detail is grouped into collapsible General, Trigger, Actions, Selector,
  Next tasks, Error, and Raw JSON sections, with aligned label/value fields.
- Message run triggers record `state` only. `direction` is derived from the
  state and is no longer included in run API results or history records.
- Runs adds **Running** to the outcome filter and **All time** to the period
  filter. The row control and next-task columns are labeled **Control** and
  **Next tasks**.
- Task, schedule, and command forms group related controls into bordered
  sections with inline field descriptions. Number-plus-unit controls preserve
  the entered number when the unit changes, adjusting only when a minimum would
  be violated.
- Task and schedule editors show validation and save errors in the fixed header
  and disable Save/Close while the draft is invalid.
- Task Limits & History adds full-width **Execution**, **Start delay**, and
  **History** groups. Start delay has enable and add-jitter checkboxes plus
  duration input/unit controls; jitter is a positive `±` magnitude. Runs waiting
  for their delay show a **Delayed** state and the history detail shows the delay
  window.
- Task trigger, action, and next-rule editors use structured cards; schedule
  recurrence and repeats use structured fields instead of JSON textareas.
- The recurrence section is always visible; there are no recurrence or loop
  enable checkboxes. Leaving At and Every empty makes the schedule a one-shot at
  **From**.
- Schedule recurrence uses time controls for fixed At entries, signed
  amount/unit solar offsets, an every checkbox with number/unit controls,
  add/remove year rows, and a structured special-day-rule builder. Elapsed-time
  every values of 24 hours or more, such as `30h` or `1800m`, are supported.
- Schedule previews are cleared when the timezone changes or a preview request
  fails, instead of showing stale occurrences. Exception date ranges now skip
  elapsed-time every occurrences and repeat attempts as well as calendar
  occurrences.
- Repeat uses ordered **Repeat after** offset rows with add/remove controls;
  there is no repeat count or unlimited mode. The editor states that repeats at
  or after the next scheduled occurrence are skipped. Allow/deny windows use
  separate from/to time controls, and exceptions use from/to date fields with
  pickers and add/remove.
- The special-day builder exposes `Last` and `2nd-last` … `5th-last` positions.
- Schedule and command editors auto-generate IDs from the name until the ID is
  edited, matching the task editor.
- The command modal uses the standard Cancel/Save footer; the redundant Discard
  button was removed. Its groups and fields fill the dialog width. Timeout uses
  the shared value-plus-unit editor, and each argument row reserves the
  **Remove** button width so the input plus button matches **Executable** and
  **Working directory**.
- Task editor content fills the workspace; Details stacks Name, ID, Description, and
  an Enabled checkbox with its help text. The schedule editor uses a flexible
  form with a compact 350 px rail; Preview and Used by are grouped sections
  without a vertical divider, and the rail scrolls as one. Preview puts Refresh
  on the title row, and empty Used by shows a muted **None**.
- Schedule previews show only the schedule timezone; the duplicate UTC column and
  UTC occurrence lines were removed. The demo gateway now uses the shared
  schedule engine for previews and next times instead of a synthetic hourly
  list.
- Message triggers now use protocol and transport drop-downs, explain the `when`
  mode, and share the full Messages payload-condition editor instead of the
  simple raw-byte dialog.
- A schedule trigger's run cap is labelled **Max runs**, matching the API field
  `maxRuns`.
- Message actions are configured in the Send message builder, where service,
  payload, and TTL are selected. New message actions have no stored service; the
  builder preselects the first configured service. Payload bytes are stored as
  Base64. Z-Wave payloads reopen in the builder when they decode; other payloads
  fall back to Raw message. The action card shows a **Compose message…** button
  followed by Service, TTL, the payload byte count, and the full payload hex.
  Command action and command-result selector argument fields use the same
  full-width rows; empty arguments are dropped on save.
- The Parsed message view shows each frame's byte count and decoded summary,
  every field's byte range, and TX options as named flags with the raw value.
- Task-editor multi-select dropdowns (next-rule targets and message-trigger
  protocols, transports, and services) stay open while checkboxes are toggled;
  click outside or press Esc to close them.
- Next-rule task selectors match the right edge of the rule's Remove button.
  Command-result task selectors use the same width and still leave room for
  their own Remove button.
- Task headers show next fire and suppressed counts, Run now respects
  disabled/running state, and Limits & History can reset defaults.
- Schedule day chips, row-based window/exception editors, and timezone-accurate
  preview replace the previous text-only controls.
- Next rules mark disabled targets, prevent duplicate exit-code cases, and
  enforce one command-result rule.
- HTTP triggers show their hook endpoint and only one can be added per task.
- Tab from a selected running row focuses that row’s **Cancel** action instead
  of jumping to the first focusable control on the page. **Esc** clears the Runs
  selection and hides the detail pane, matching Messages.

### Protocol

- Protocol version stays `1.0`. The new methods are additive at the transport
  level; the configuration shape change is an application/configuration break.

## 0.1.0 - 2026-11-15

Initial public release.
