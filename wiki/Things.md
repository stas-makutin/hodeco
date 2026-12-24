# Things

Things are protocol-agnostic device models. A Thing has a title, optional
location, scopes, and metadata, named protocol bindings, and typed capabilities
(properties, actions, and events). hodeco compiles Things onto the existing
state collector and task engines instead of running a second runtime, and
exposes them through
the `things.*` and `networks.*` RPC methods, WebSocket events, and the **Things**
tab in the UI.

Use Things when you want readable device labels, typed values instead of raw
frames, bulk writes for integrations such as voice assistants, or task triggers
and actions based on device capabilities. Raw `states.yaml`/`states.*` remains
available for advanced low-level polling.

## `things.yaml`

Things live in the sixth sibling catalog, configured by `files.things`
(default `things.yaml`):

```yaml
things:
  - id: hallway-dimmer
    title: Hallway dimmer
    description: Ceiling dimmer
    location: Hallway
    scopes: [home, lighting]
    metadata:
      alexa.name: Hallway dimmer
      alexa.name.ru: Диммер в коридоре
    bindings:
      main:
        network: ZW
        node: 3
      meter:
        network: ZW
        node: 3
        endpoint: 2
    properties:
      level:
        title: Level
        poll: 30s
        binding: main
        codec: multilevelSwitch
        history: true
      power:
        title: Power
        poll: 60s
        binding: meter
        codec: meter
        params: { scale: 2 }
        history: true
    history:
      maxSize: 100 MiB
      maxRows: 500000
    actions:
      toggle:
        title: Toggle
        binding: main
        codec: multilevelSwitchToggle
    events:
      scene:
        title: Scene activation
        binding: main
        codec: centralScene
```

| Field | Required | Notes |
| --- | --- | --- |
| `id` | yes | Unique slug `[a-z][a-z0-9_-]{0,63}`; immutable after creation. |
| `title` | yes | Display title. |
| `description` | no | Free text. |
| `location` | no | Room/area label. |
| `scopes` | no | Lowercase unique metadata tokens (up to 32, 32 chars each); filterable in `things.list`, no auth enforcement currently. |
| `metadata` | no | Opaque ordered string key/value map for service-specific data (for example Yandex/Alexa names and localizations). Up to 1024 keys; keys are non-empty, must not have leading/trailing whitespace, max 128 chars, and cannot contain control characters; values may be empty and are at most 2048 chars. Keys are case-sensitive and entry order is preserved. Omitted from YAML and API responses when empty. |
| `bindings` | if capabilities exist | Named targets, unique per Thing. |
| `properties` / `actions` / `events` | no | Capability maps keyed by `[a-z][a-zA-Z0-9_]{0,63}`; names must be unique across all three sections. |
| `history` | no | Optional log limits (`maxSize`, `maxRows`, defaults 10 MiB / 10,000 rows); allowed only when a property has `history: true`. An unused block or zero limit with a history property is rejected. |
| `propertyOrder` / `actionOrder` / `eventOrder` | no | Optional arrays of capability keys controlling editor/display order. Missing keys follow map order; unknown or duplicate keys are rejected. The Thing editor updates these arrays with its Up/Down controls. |

Property fields: optional `title`, `description`, `poll` duration, `history`
boolean (opt-in, default false), required `binding` and `codec`, optional
`params`. Action fields: optional `title`/`description`, required `binding`,
`codec`, optional `params`. Event fields are the same. Effective schemas are
derived from the codec and params, never duplicated in `things.yaml`.

Thing `metadata` is stored on the Thing definition, included in `things.add`,
`things.update`, `things.get`, and `things.list` (as `metadata` on the Thing
summary), and edited in the Thing editor's **Metadata** section. The read-only
Thing detail view shows it in a **Metadata** tab after **Events**. Both views
keep entries in their entered order and use resizable columns. Entries are
omitted from YAML and API payloads when the map is empty; the gateway itself
does not interpret metadata keys.

### Bindings and addresses

A binding has no protocol field; the resolved service/network determines the
protocol and address schema:

- **Z-Wave** (`network` required, `node` 1..232 required, optional `endpoint`
  0..127 default 0; endpoint 0 is the root device; `eui64` rejected).
- **ZigBee** (`network` required, `eui64` 16 hex digits required, optional
  `endpoint` 1..240 default 1; `node` rejected). ZigBee Thing codecs are planned
  for a future release; the current catalog is Z-Wave only.

A network ID is the configured service alias, or the canonical
`protocol/transport/entry` key when the service has no alias. Effective network
IDs must be unique across services. `network` IDs are configured in
`services.yaml`; there is no separate network catalog or `network` field on
services.

Invalid startup behavior is per-item: top-level YAML syntax/shape errors stop
startup, while each `things:` entry is parsed/validated independently. Invalid
entries with an ID remain visible (`things.list` with `valid:false`/`errors`,
`things.get` with raw `definition`) and editable/removable; entries without a
parseable ID are reported with an `index` and preserved on file saves, but
cannot be addressed by ID. A missing network at startup is a valid unresolved
binding (`state: 2`), not an invalid Thing. API `things.add`/`things.update`
still reject unknown networks.

## Codecs and schemas

The gateway builds `things.catalog` from compiled protocol-crate definitions:
`{ units, protocols: [{ protocol, codecs }] }`. Each codec carries `id`, `kind`
(`property`/`action`/`event`), `suggestedKey`, `title`, `description`, `params`,
plus property `ops` (`read`/`write`/`observe`) and `schema`, action `input`, or
event `data`.

Schema forms:

- Scalar: `type` (`number`/`integer`/`string`/`boolean`), optional `unit`,
  `precision` (`0..7`, `number` only), `enum`, `enumLabels`, `minimum`,
  `maximum`.
- Array: `type: "array"`, `items` scalar schema, optional `minItems`/`maxItems`.
- Flat object: `type: "object"`, `properties` of scalar/array schemas, optional
  `required`; unknown fields are rejected. No nested objects or descriptions.

Parameterized codecs expose base `schema` plus `variants` keyed by effective
params; exactly one variant must match. `things.get` returns the resolved
concrete schema without `variants`. Optional `enumLabels` maps serialized enum
values to human-readable picker labels.

Initial units: `percent` (%), `celsius` (°C), `fahrenheit` (°F), `kelvin` (K),
`watt` (W), `kilowatt` (kW), `wattHour` (Wh), `kilowattHour` (kWh),
`kilovoltAmpereHour` (kVAh), `kilovar` (kVar), `kilovarHour` (kVarh), `volt` (V),
`ampere` (A), `lux` (lx), `kilopascal` (kPa), `ppm`, `second` (s), `hour` (h),
`cubicMeter` (m³), `cubicFoot` (ft³), and `usGallon` (US gal). No implicit unit
conversion is done.

Z-Wave property codecs include `onOff`, `multilevelSwitch`,
`binarySensor`, `multilevelSensor` (type/scale variants), `meter`, `battery`,
`clock`, `indicator`, `protection`, `thermostatMode`, `thermostatOperatingState`,
`thermostatFanMode`, `thermostatFanState`, `thermostatSetpoint`, `configuration`,
`association`, `associationGroupName`, and `associationGroupCommands`. Actions
include `multilevelSwitchSet` (integer 0..99 percent input, where 99
represents full/100% on the wire) and `multilevelSwitchToggle` (no input).
`onOff` and `multilevelSwitch` also accept Basic Report (0x20/0x03) as a
response and match outgoing Basic Set (0x20/0x01) frames as optimistic updates.
Events include `centralScene`, which
subscribes to COMMAND_CLASS_CENTRAL_SCENE (0x5B) NOTIFICATION (0x03); it has no
codec parameters and decodes a flat data object
`{scene: integer 1..255, key: enum [pressed, released, held, pressed2, pressed3]}`
with both fields required. Device command-class support is not probed at
definition time; unsupported/partial classes surface through poll errors in
`things.status.properties[].lastError`.

`thermostatSetpoint` takes required `setpointType` and optional `unit`
(`celsius` by default, or `fahrenheit`). The effective schema carries the
resolved unit annotation; omitting `unit` keeps the default Celsius schema.

`configuration` takes required `parameter` (1..255), optional `size`
(`1`/`2`/`4`, default `1`), optional `signed` (default `false`), and optional
`options` for parameters whose value is a fixed enumeration. `options` is an
object mapping integer values to labels; quote numeric keys. Keys must fit the
selected size and signedness, labels must be non-empty strings, and the map must
not be empty:

```yaml
- codec: configuration
  params:
    parameter: 14
    options:
      "0": White
      "1": Red
      "2": Green
```

The resolved property schema has integer `enum` values, matching `enumLabels`,
and the range of the option values; the UI renders it as a labeled dropdown and
writes are validated against the options. Use `options` only when the list is
the complete set of allowed values—numeric parameters with a range plus a few
special values should keep the range schema instead.

`protection` exposes the Z-Wave Protection command class local protection
state as `unprotected`, `protectedBySequence`, or `noOperationPossible`
(read/write/observe).

`meter` takes optional `type` (default `1` electric; also `2` gas, `3` water,
`4` heating, `5` cooling, `6` electric sub-meter), `rateType` (`0` unspecified,
`1` import/consumed, `2` export/produced), and required `scale`. Scale meanings
follow the meter type: electric/sub-meter `0` kWh, `1` kVAh, `2` W, `3` pulse
count, `4` V, `5` A, `6` unitless power factor (`-1..1`), `7` kVar and `8` kVarh
(extended scale byte); gas `0` m³, `1` ft³, `3` pulse count; water `0` m³,
`1` ft³, `2` US gal, `3` pulse count; heating/cooling `0` kWh. Numeric enum
parameters carry human-readable `enumLabels` in `things.catalog`; the UI
aligns numeric enum values and labels in columns (`  1  Electric`,
`  3  Pulse count`) like known-node entries while persisted values remain
numeric.

Decimals are plain finite JSON numbers. Decoding uses exact decimal arithmetic
and normalized numbers (`2150`/2 and `215`/1 both `21.5`); writes validate range,
finite values, integer-only codecs, and fractional digits against schema
`precision`. UI formatting uses fixed-point text for precision schemas and
trimmed decimal text otherwise, never exponent/float artifacts.

## Runtime behavior

Each valid Thing compiles into generated state collector points under the public
state collector ID `things/<thing-id>`. The Thing's data lives in the fourth data
root `history.things.dir/<thing-id>/` (default `/var/lib/hodeco/things` on Linux
or `./things` portable/Windows), containing `latest.bin` plus `.hseg` logs once
values exist; `.hseg` logging is opt-in per property and state/Thing logs do not
create `.hidx` sidecars.

- All properties update `latest.bin`, `things.latest`, and
  `events.thingPropertyChanged`.
- Only properties with `history: true` append records to `.hseg`; logs use the
  thing's `history` limits, and `things.log` decodes records with the current
  codec, filtered to the Thing's logged properties.
- `things.purgeLog` deletes only the Thing's log segments, leaving `latest.bin`
  intact.
- Removing a Thing deletes its directory. Startup orphan cleanup deletes
  `<things dir>/<id>/` only when no valid or invalid Thing with that ID exists.
  Latest snapshots for configured Things whose network is unresolved at startup
  are kept and revive when the network returns.
- A property without `poll` is listen-only/on-demand (unsolicited reports,
  optimistic writes, manual `things.poll`). A readable property without `poll`
  still supports manual polls.

Thing availability is reported in `things.status`: overall `state` is `0` ready
(at least one binding, all ready), `1` partial (at least one ready and at least
one not ready), or `2` unavailable (no ready bindings, including a thing with
no bindings); each binding is `0` ready, `1` unavailable, or `2` unresolved.
`events.thingStatusChanged` emits on transitions only, with no startup burst or
CRUD notifications. Z-Wave multilevel levels use the protocol range `0..99`
where `99` represents full/100%.

`things.write` and `things.writeMany` validate against the codec schema and
apply optimistic values synchronously (source `2`) before returning; a matching
later report reconciles/dedupes and post-enqueue failures do not roll back the
optimistic value. `things.invoke` has no synchronous optimistic property update
(probe `updates` rules may still apply when the outgoing frame is observed).

## Bulk writes and multicast limits

`things.writeMany` accepts `{ writes: [{ id, property, value }] }` with 1..256
entries and unique `(id, property)` pairs. Targets are grouped by network,
protocol, endpoint, and identical encoded command payload. Same-network Z-Wave
groups of at least two nodes become `SendDataMulti` (`mode: 1`), chunked by the
cached controller profile; singletons and non-eligible targets stay unicast
(`mode: 0`). ZigBee bulk writes are per-target unicast.

The Z-Wave multicast safe limit is
`floor(min(232, frame_budget - 9 - payload_len) * 0.8)`, capped by the cached
controller profile, which is probed on connect (`700`/`800`/`900` → 180 B
budget, cap 232; `500` → 128 B, cap 232; fallback → 128 B, cap 32). It is not
exposed in any API. Each service has a fail-fast send queue depth of 16; excess
bulk batches reject affected targets per-row instead of blocking.

Controller profiles are conservative and internal; a payload that does not fit
or an unsupported profile falls back to unicast. S2 multicast planning is
reserved for a future security milestone.

## API and events

```text
networks.list      read-only { services, networks } derived from configured services
networks.get       read-only { id, service, state } or networkNotFound (41)

things.catalog     static units + protocol codecs
things.list        summaries; filters scopes/network; invalid rows on unfiltered list
things.get         compiled definition (or invalid raw definition) / thingNotFound (36)
things.add         create; generates id from title; alreadyExists (35) on collision
things.update      full replacement; immutable id; validates task references
things.remove      deletes thing and its state directory; thingInUse (40) if referenced
things.status      overall/binding availability and property lastObserved/nextPoll/lastError
things.latest      fast memory read; optional thingIds/properties/sources filters
things.poll        queue manual polls for a Thing property
things.write       single write; optional wait ms for send state
things.writeMany   bulk writes with batches and per-row results
things.invoke      single action invoke; optional wait ms for send state
things.log         decoded property log with source/time/paging filters
things.purgeLog    purge log segments, keep latest.bin
```

Single-target runtime methods use direct errors (`thingNotFound` 36,
`thingCapabilityNotFound` 37 with `id` plus `property`/`action`,
`thingOperationUnsupported` 38, `thingUnavailable` 39, `thingInUse` 40).
Invalid Things with an ID return `thingUnavailable` (39) on runtime methods,
`valid:false` rows in status/latest, and raw definitions from `things.get`.
`things.write`
and `things.invoke` return numeric `state` on post-enqueue failures/timeouts;
`wait` only waits for the send transaction state, never RF completion.

WebSocket topic `things` delivers `events.thingPropertyChanged`,
`events.thingEvent`, and `events.thingStatusChanged`; see
[WebSocket](WebSocket). Network labels and device labels are derived from
gateway Things (binding network/address) or shown as raw addresses; there is no
entity catalog.

## Task integration

Thing triggers use `type: thing` with either a Thing `property` or `event`.
Property triggers support ANDed `conditions`, `mode: enter|match` (only with
conditions; default `enter`; enter fires once on each false-to-true transition), and optional
positive `for` settle duration; they fire on all property value changes
including optimistic source `2`. Event triggers fire on incoming decoded device
events with optional conditions over top-level event data fields (or the scalar
value when the event data schema is scalar) and no `mode`/`for`. The task editor
uses schema-typed controls with units and validation for Thing condition values
(including enum/boolean dropdowns), and event condition fields come from the
event codec's `data` schema. When that schema is unavailable, the editor
explains why conditions cannot be added and does not offer a free-form field.
Trigger context is recorded in run history and command stdin.

Tasks can run `thingWrite` (1..256 explicit `{thing, property, value}` entries
using the bulk planner; partial failures fail the action but keep accepted writes
optimistic) and `thingInvoke` (single explicit action target; succeeds on
enqueue). In the task editor, write values and invoke inputs use the same
schema-typed controls and units as the Things detail view. Task validation checks
Thing/capability references and values;
referenced Things participate in `thingInUse` and block removal/renaming, and
Thing updates that invalidate existing task conditions/values are rejected. See
[Tasks](Tasks).

## UI

The **Things** tab has **Things** and **Events** sub-tabs.

- **Things**: compact virtualized searchable list with status badges, filter
  chips, a searchable multi-select scope filter (case-insensitive OR across
  selected scopes, combined with search/status filters using AND, with removable
  chips inline beside Clear), sorting, an optional **Group by location**
  checkbox (off by default; groups include `No location`, with a **Collapse
  all**/**Expand all** button when grouping is enabled), and invalid error rows;
  a detail monitor/control view with a fixed header (title, ID, location, state,
  **Poll all**/**Edit**/**History log**/**Delete** actions, description, scopes,
  history limits, and compact bindings with runtime status), then **Properties**,
  **Actions**, and **Events** tabs. The Properties tab has filter chips (**All**,
  **Writable**, **Readable**, **History log**, **No value**), search, source
  filter, and **Clear filters** above a resizable, full-height horizontally
  scrolling merged table of property definition, latest value, and runtime
  status columns: `Property`, `Value`, `Source`, `Binding`, `Poll`,
  `Last observed`, `Next poll`, `Error`, and `Ops` (Ops is hidden when the pane
  is too narrow). The property list has no pages and follows message-list
  keyboard rules: Up/Down/PageUp/PageDown/Home/End navigate, clicking a selected
  row toggles it off, Enter is a no-op, and Escape clears the selection.
  Selecting a row opens an auto-sized, resizable bottom pane with property
  details, **Poll**, **Write** (below the typed `Write value` control), and
  **Clear selection**; drag the splitter to resize or double-click it to fit
  content. Tab from the selected row focuses Write value (or Poll for a
  read-only property; Clear selection when the gateway is not ready), Shift+Tab
  from that primary control returns to the list with the row still selected, and
  both the focused control and selected row are scrolled into view. The Actions
  tab renders each action in its own control group with typed inputs, and the
  Events tab is a compact table of declared events with aligned nested value
  fields in the same row (`Event`, `Binding`, and `Codec` columns plus nested
  `Field`, `Type`, and `Constraints` columns; required fields are marked with
  `*`). Opening the Things view with no selection selects the first visible
  thing automatically, capabilities follow
  `propertyOrder`/`actionOrder`/`eventOrder`, and Tab/Shift+Tab follow the
  page's visual focus chain and wrap around. The **Edit** action opens a
  full-page editor with a navigation-tree form (General, Bindings, Properties,
  Actions, Events, History log) and typed schema-parameter editors (including
  the configuration Integer/Enum options editor with editable option values and
  labels), a task-label-style scope picker, node-info filling that marks
  enumerated parameters and hints at adding options, Save that keeps the current
  editor position and scroll anchor, an editable location dropdown with shared
  location options, protocol-aware binding address fields, Up/Down capability
  ordering persisted as `propertyOrder`/`actionOrder`/`eventOrder`, property
  duplication (clones a property with a unique key), title-derived IDs, an
  **Edit JSON** toggle, invalid raw fallback, and a full-page **Thing history
  log** with property, period, and source filters, paging, selection/context
  pane, purge, and message navigation. A Z-Wave binding exposes **Request node
  info**, which sends `ZW_REQUEST_NODE_INFO`, shows the supported command
  classes from
  the node information frame, and can fill missing properties/actions/events
  from those classes (with conservative parameter/group defaults). When the
  node supports the metadata commands, probing also queries association group
  names and configuration parameter details/names best-effort; failure of those
  optional queries depends on device support and leaves the basic node-info
  fill usable. The binding detail and the editor's Properties/Actions/Events
  sections expose the fill buttons. ZigBee node discovery is deferred with ZigBee Thing
  codecs (it will need ZDO Simple Descriptor queries for endpoints/clusters).
  The demo fixture includes a large catalog with ready,
  partial, unavailable, and invalid things plus a large multi-property
  controller for exercising scrolling and property filtering.
- **Events**: a live in-memory ring buffer (up to 3,000 entries) of
  `thingPropertyChanged`, `thingEvent`, and `thingStatusChanged` notifications
  shown oldest-to-newest with auto-follow only while the list is at the bottom
  and no event is selected; a selected row stays in place when new events
  arrive. Event data is formatted as readable fields (also preserved in the
  context JSON) rather than a raw JSON string. The table fits the available
  width, keeps Thing/type filters, clear, stable selection, and a context pane,
  and its **Source / Message ID** column shows the complete UUID link without
  abbreviating it. Events are cleared on an actual connection drop and never
  persisted or replayed; a browser tab visibility reconnect preserves the
  existing in-memory buffer. The demo emits seeded and periodic example
  notifications for all three kinds.

The state **Collectors** editor shows the same **Save to history log** checkbox
on probes; the States screen does not edit Thing-owned collectors. Network
pickers come from `networks.list`; unresolved references are shown as
unresolved and remain editable.

## Storage and limitations

- Data layout is described in [Persistence](Persistence). `latest.bin` uses the
  HLAT v1 CRC32 snapshot format; startup restores from snapshots, not `.hseg`.
- No separate Thing-level collector hosting (Things generate state collectors),
  no named groups, no bulk invoke.
- ZigBee Thing codecs/polling are deferred to a future release.
- No S2 security, inclusion/exclusion, persistent node inventory, or network
  CRUD. Editor node-info probing is transient and does not add a node-inventory
  API.
- Event history is not persisted; only live `things` notifications are
  available.
- Scopes are metadata only; no authentication/token enforcement.

## Related pages

- [Configuration](Configuration) — `things.yaml` and history paths.
- [Tasks](Tasks) — Thing triggers and actions.
- [States](States) — the underlying collector engine.
- [HTTP API](HTTP-API) and [WebSocket](WebSocket) — request shapes and events.
- [Persistence](Persistence) — `latest.bin` and log storage.
