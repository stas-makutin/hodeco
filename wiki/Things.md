# Things

Things are protocol-agnostic device models. Each Thing has a title, optional location, scopes, metadata, named protocol bindings, and typed capabilities (properties, actions, events). Valid Things compile into a generated state collector (`things/<thing-id>`) and integrate with tasks, events, and the UI.

Full request/response shapes are in [API Things](API-Things) and [API Types](API-Types#thingdefinition). Screen details are in [Web UI → Things](Web-UI#things).

## `things.yaml`

Configured by `files.things` (default `things.yaml`):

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
      main: { network: ZW, node: 3 }
      meter: { network: ZW, node: 3, endpoint: 2 }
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
      maxRows: 500000
      maxSize: 100 MiB
    actions:
      toggle: { binding: main, codec: multilevelSwitchToggle }
    events:
      scene: { binding: main, codec: centralScene }
```

| Field | Required | Notes |
| --- | --- | --- |
| `id` | yes | Unique slug `[a-z][a-z0-9_-]{0,63}`; generated from `title` on API add when empty; immutable. |
| `title` | yes | Display title; non-empty. |
| `description` | no | Free text, max 4096 chars. |
| `location` | no | Room/area label. |
| `scopes` | no | Up to 32 lowercase tokens `[a-z0-9_-]{1,32}`, unique; metadata only. |
| `metadata` | no | Ordered opaque string map. Max 1024 entries; keys 1..128 chars, no surrounding whitespace or control characters; values 0..2048 chars. Omitted when empty. |
| `bindings` | with capabilities | Named targets, unique names `[A-Za-z_][A-Za-z0-9_-]{0,63}`. |
| `properties` / `actions` / `events` | no | Keyed by names matching `[a-z][a-zA-Z0-9_]{0,63}`; unique across all three sections. |
| `propertyOrder` / `actionOrder` / `eventOrder` | no | Capability key arrays controlling UI order. Unknown or duplicate keys are rejected; missing keys follow map order. |
| `history` | no | `maxSize` / `maxRows`, default 10 MiB / 10,000 rows. Allowed only when a property has `history: true`; zero limits rejected with a history property. |

Property fields: optional `title`, `description`, `poll` (positive duration; requires readable codec), `history` (boolean, default `false`), required `binding` and `codec`, optional `params`. Action and event fields: optional `title`, `description`, required `binding` and `codec`, optional `params`. Effective schemas are resolved from codec + params and never stored in `things.yaml`.

Invalid entries load per item:

- Top-level YAML syntax/shape errors stop startup.
- Invalid entries with an ID remain visible in `things.list` (`valid: false`, `errors`), readable via `things.get` (raw definition), and editable/removable.
- Entries without a parseable ID are reported with `index` and preserved on save, but cannot be addressed by ID.
- A missing network at startup leaves the binding unresolved (`state: 2`); API add/update rejects unknown networks.

## Bindings and networks

A binding has no protocol field; its network determines the protocol.

| Network protocol | Address fields |
| --- | --- |
| Z-Wave | `network` required, `node` 1..232 required, optional `endpoint` 0..127 (default 0 = root); `eui64` rejected. |
| ZigBee | `network` required, `eui64` 16 hex digits required, optional `endpoint` 1..240 (default 1); `node` rejected. |

- Network ID is the configured service alias, or `protocol/transport/entry` for an unaliased service. Effective network IDs are unique across services.
- ZigBee has no Thing codecs; capabilities on a ZigBee binding are rejected.
- A missing network in `things.yaml` is unresolved, not an invalid Thing. Service removal or alias changes leave references unresolved and editable.

## Codecs and schemas

`things.catalog` returns `{ units, protocols: [{ protocol, codecs }] }` from compiled protocol crates. Each codec carries `id`, `kind` (`property`/`action`/`event`), `title`, `description`, `params`, plus property `ops` and `schema`, action `input`, or event `data`. Parameterized codecs expose `variants` keyed by effective params; `things.get` returns the resolved concrete schema.

Schema forms:

- Scalar: `type` (`number`/`integer`/`string`/`boolean`), optional `unit`, `precision` (`0..7`, numbers only), `enum`, `enumLabels`, `allowCustom`, `minimum`, `maximum`. With `allowCustom: true`, `enum`/`enumLabels` list known choices and labels, while other values of the schema type within the range are still accepted.
- Array: `type: "array"`, `items` scalar schema, optional `minItems`/`maxItems`.
- Flat object: `type: "object"`, `properties` of scalar/array schemas, optional `required`; unknown fields rejected; no nested objects.

Decimals are plain finite JSON numbers. Decoding uses exact decimal arithmetic. Writes validate range, finite values, integer-only codecs, and fractional digits against `precision`. The UI formats precision schemas as fixed-point text and other decimals as trimmed decimal text.

Units: `percent` (%), `celsius` (°C), `fahrenheit` (°F), `kelvin` (K), `watt` (W), `kilowatt` (kW), `wattHour` (Wh), `kilowattHour` (kWh), `kilovoltAmpereHour` (kVAh), `kilovar` (kVar), `kilovarHour` (kVarh), `volt` (V), `ampere` (A), `lux` (lx), `kilopascal` (kPa), `ppm`, `second` (s), `hour` (h), `cubicMeter` (m³), `cubicFoot` (ft³), `usGallon` (US gal). No implicit unit conversion.

### Z-Wave codecs

| Codec | Kind | Params | Value / input / data |
| --- | --- | --- | --- |
| `onOff` | property | none | boolean; read/write/observe |
| `multilevelSwitch` | property | none | integer 0..99 `%` (99 = full/100%); read/write/observe |
| `binarySensor` | property | none | boolean; read/observe |
| `multilevelSensor` | property | `sensorType` required (1 air temp, 2 general, 3 luminance, 4 power, 5 humidity, 8 pressure, 15 voltage, 16 current, 17 CO₂), `scale` required (0, 1) | number with unit from variant |
| `meter` | property | `type` default 1, `rateType` default 0, `scale` required | number with unit from variant; see scale table |
| `battery` | property | none | integer 0..100 `%`; read/observe |
| `clock` | property | none | object `{weekday, hour, minute}` all required |
| `indicator` | property | `indicatorId` default 0 | integer 0..255 |
| `protection` | property | none | enum `unprotected` / `protectedBySequence` / `noOperationPossible` |
| `thermostatMode` | property | none | enum: `off`, `heat`, `cool`, `auto`, `auxiliary`, `resume`, `fanOnly`, `furnace`, `dryAir`, `moistAir`, `autoChangeover`, `energySaveHeat`, `energySaveCool`, `away`, `manufacturerSpecific` |
| `thermostatOperatingState` | property | none | enum: `idle`, `heating`, `cooling`, `fanOnly`, `pendingHeat`, `pendingCool`, `vent` |
| `thermostatFanMode` | property | none | enum: `autoLow`, `onLow`, `autoHigh`, `onHigh`, `circulate`, `humidity` |
| `thermostatFanState` | property | none | enum: `idle`, `running`, `runningHigh` |
| `thermostatSetpoint` | property | `setpointType` required, `unit` default `celsius` or `fahrenheit` | number, precision 1, unit from variant |
| `configuration` | property | `parameter` required 1..255, `size` default 1 (`1`,`2`,`4`), `signed` default false, `options` optional | integer ranged by size/signed, or enum from `options` |
| `association` | property | `group` required 1..255 | integer 1..232 array, 0..232 items |
| `associationGroupName` | property | `group` required 1..255 | string; read/observe |
| `associationGroupCommands` | property | `group` required 1..255 | integer 0..255 array; read/observe |
| `multilevelSwitchSet` | action | none | input integer 0..99 `%` |
| `multilevelSwitchToggle` | action | none | no input |
| `centralScene` | event | none | object `{scene: integer 1..255, key: pressed \| released \| held \| pressed2 \| pressed3}`, both required |
| `notification` | event | `notificationType` optional (known types 1..22, custom integer allowed) | object `{status: off \| noPendingNotifications \| on \| unknown, type: integer 0..255 with known type labels, event: integer 0..255 with known labels for the selected type, parameters: integer 0..255[] with 0..31 items, sequence?: integer 0..255}`; `status`, `type`, `event`, and `parameters` are required. `type`, `event`, and `notificationType` accept custom integer values for newer codes |

Supported mappings:

- `onOff` and `multilevelSwitch` accept Basic Report (0x20/0x03) as a response and match outgoing Basic Set (0x20/0x01) as optimistic updates.
- `binarySensor` accepts Sensor Binary Report (0x30/0x03) and Notification Report (0x71/0x05); Notification status `0xFF` decodes `true`, `0x00` decodes `false`, and other statuses are ignored. Notification events `0x00` and `0xFE` (idle/no event) decode `false` even when a device keeps the status byte at `0xFF`, as Neo Coolcam water sensors do when the leak clears. Polling still requests Sensor Binary Get; Notification Reports are observed as responses or unsolicited reports.
- `centralScene` subscribes to COMMAND_CLASS_CENTRAL_SCENE (0x5B) NOTIFICATION (0x03).
- `notification` subscribes to COMMAND_CLASS_NOTIFICATION (0x71) REPORT (0x05) and exposes all notification types/events for event triggers. `type` has labels for known notification types; setting the optional `notificationType` codec param narrows both decoding and the `event` label list to that type (for example `params: { notificationType: 5 }` for Water alarm). Status maps `0x00` to `off`, `0xFE` to `noPendingNotifications`, `0xFF` to `on`, and other values to `unknown`; `type`, `event`, and `parameters` stay raw numeric values instead of decoded type-specific names, and unknown numeric type/event values are always accepted.
- `multilevelSensor` parameter `enumLabels`: numeric values carry labels in `things.catalog`.
- `thermostatSetpoint` default `celsius` keeps the Celsius schema; omitting `unit` resolves to Celsius.

Meter scale by `type`:

| Type | Scales |
| --- | --- |
| 1 electric, 6 sub-meter | `0` kWh, `1` kVAh, `2` W, `3` pulse count, `4` V, `5` A, `6` power factor (-1..1), `7` kVar, `8` kVarh |
| 2 gas | `0` m³, `1` ft³, `3` pulse count |
| 3 water | `0` m³, `1` ft³, `2` US gal, `3` pulse count |
| 4 heating, 5 cooling | `0` kWh |

`configuration` `options` maps integer values to labels:

- Quote numeric keys. Keys must fit the selected size/signedness; labels must be non-empty; the map must be non-empty.
- The resolved schema becomes an integer enum with matching `enumLabels` and the option-value range.
- The UI shows a dropdown, validates writes against the options, and displays the option label for decoded values.
- Use `options` only for a complete enumeration, not for numeric ranges with special values.

```yaml
params:
  parameter: 14
  options:
    "0": White
    "1": Red
    "2": Green
```

Device command-class support is not probed at definition time. Missing or partial classes appear as poll errors in `things.status.properties[].lastError`.

## Runtime and storage

- Each valid Thing compiles into state collector points under public collector ID `things/<thing-id>`.
- Data lives in `history.things.dir/<thing-id>/` (default `/var/lib/hodeco/things` on Linux, `./things` portable/Windows): `latest.bin` plus `.hseg` logs once values exist. State/Thing logs create no `.hidx` sidecars.
- All properties update `latest.bin`, `things.latest`, and `events.thingPropertyChanged`.
- Only `history: true` properties append records to `.hseg`; `things.log` decodes records with current codecs and filters to logged properties.
- `things.purgeLog` deletes only `.hseg` segments; `latest.bin` stays.
- Removing a Thing deletes its directory. Startup orphan cleanup deletes `<things dir>/<id>/` only when no valid or invalid Thing with that ID exists. Latest snapshots for configured Things with an unresolved network are kept and revive when the network returns.
- A property without `poll` is listen-only/on-demand: unsolicited reports, optimistic writes, and manual `things.poll`. Readable properties still support manual polls.

Availability in `things.status`:

| State | Code | Meaning |
| --- | --- | --- |
| Thing ready | `0` | At least one binding, all ready. |
| Thing partial | `1` | At least one ready and at least one not ready. |
| Thing unavailable | `2` | No ready bindings, including no bindings. |
| Binding ready | `0` | Binding resolves to a running service. |
| Binding unavailable | `1` | Network resolved but service not ready. |
| Binding unresolved | `2` | Network ID not found. |

`events.thingStatusChanged` emits on transitions only, with no startup burst or CRUD notifications. Z-Wave multilevel levels use the protocol range `0..99` where `99` represents full/100%.

## Writes and optimistic values

- `things.write` and `things.writeMany` validate against the codec schema and apply optimistic values synchronously (`source: 2`) before returning.
- A later matching report reconciles/deduplicates; post-enqueue failures do not roll back the optimistic value.
- `things.invoke` has no synchronous optimistic property update; probe `updates` rules may still apply when the outgoing frame is observed.
- `wait` on write/invoke waits only for the send transaction state, never RF completion.

## Bulk writes and multicast

`things.writeMany` accepts `{ writes: [{ id, property, value }] }`:

- `1..256` entries; duplicate `(id, property)` pairs are rejected.
- Targets group by network, protocol, endpoint, and identical encoded command payload.
- Same-network Z-Wave groups of two or more nodes become `SendDataMulti` (`mode: 1`), chunked by the cached controller profile; singletons and non-eligible targets stay unicast (`mode: 0`).
- ZigBee bulk writes are per-target unicast.
- Multicast safe limit: `floor(min(232, frame_budget - 9 - payload_len) * 0.8)`, capped by the cached controller profile probed on connect: `700`/`800`/`900` → 180 B budget, cap 232; `500` → 128 B, cap 232; fallback → 128 B, cap 32.
- Each service has a fail-fast send queue depth of 16; overflow rejects affected targets per row instead of blocking.
- Payloads that do not fit or unsupported profiles fall back to unicast. S2 multicast is not supported.

## API and events

All shapes are in [API Things](API-Things).

```text
networks.list      read-only { services, networks } from configured services
networks.get       read-only { id, service, state } or networkNotFound (41)

things.catalog     static units + protocol codecs
things.list        summaries; filters scopes/network; invalid rows on unfiltered list
things.get         compiled definition or invalid raw definition; thingNotFound (36)
things.add         create; generates id from title; alreadyExists (35) on collision
things.update      full replacement; immutable id; validates task references
things.remove      deletes definition and state directory; thingInUse (40) if referenced
things.status      availability and property lastObserved/nextPoll/lastError
things.latest      memory-only latest values; filters thingIds/properties/sources
things.poll        queue manual polls for Thing properties
things.write       single write; optional wait ms for send state
things.writeMany   bulk writes with batches and per-row results
things.invoke      single action; optional wait ms for send state
things.log         decoded property log with source/time/paging filters
things.purgeLog    purge log segments, keep latest.bin
```

Errors:

- `thingNotFound` (36) — `{ id }`.
- `thingCapabilityNotFound` (37) — `{ id, property }` or `{ id, action }`.
- `thingOperationUnsupported` (38) — capability lacks the operation.
- `thingUnavailable` (39) — invalid Thing, unresolved binding/network, or service unavailable.
- `thingInUse` (40) — `{ id, usedBy }`.

WebSocket topic `things` delivers `events.thingPropertyChanged`, `events.thingEvent`, and `events.thingStatusChanged`; payloads are in [WebSocket](WebSocket#things). Device labels resolve from Things bound to the network/node/address, otherwise raw addresses are shown.

## Task integration

- `type: "thing"` triggers watch one property or one event.
- Property triggers support ANDed `conditions`, `mode: enter|match`, and optional positive `for` settle duration. They fire on decoded value changes including optimistic `source: 2`; unchanged polls do not fire.
- `mode: enter` (default with conditions) fires once on each false-to-true transition, seeded from restored latest values. `mode: match` fires on every matching value. `for` delays firing until the condition/value is stable and is not valid with `match`; pending timers are memory-only.
- Event triggers fire on incoming decoded events with optional conditions over top-level data fields (or scalar event data); `mode` and `for` are invalid.
- Trigger context is recorded in run history and command stdin as `run.trigger`.
- `thingWrite` runs `1..256` explicit `{thing, property, value}` entries through the bulk planner. Partial failure fails the action but accepted writes stay optimistic.
- `thingInvoke` invokes one explicit action target and succeeds on enqueue.
- Validation rejects missing Thing/capability references, invalid conditions/values, duplicate write pairs, and empty/oversized write lists. Referenced Things/capabilities participate in `thingInUse` and block removal/renaming; updates that invalidate task conditions/values are rejected.

See [Tasks](Tasks) for triggers, actions, and run behavior.

## UI

The **Things** tab has **Things** and **Events** sub-tabs. Full control-by-control documentation is in [Web UI → Things](Web-UI#things).

| Screen | Summary |
| --- | --- |
| Things list | Searchable virtualized list, status badges, scope/multi-filters, location grouping, invalid rows, keyboard selection. |
| Detail header | Title/ID/location/state, description, scopes, history limits, binding status, Poll all/Edit/History log/Delete. |
| Properties | Filter chips, search/source filters, merged definition/value/status table, bottom pane with typed Write/Poll. |
| Actions | One group per action with schema-typed input and units. |
| Events | Declared event table with nested field/type/constraint columns. |
| Metadata | Read-only ordered key/value table. |
| Editor | Navigation-tree form for General, Bindings, Properties, Actions, Events, History, Metadata; typed params, ordering, duplicate, Edit JSON, node-info fill. |
| History log | Per-Thing decoded property log with property/period/source filters, paging, purge, message links. |
| Events tab | Live ring buffer of property/event/status notifications with filters and message links. |

The States **Collectors** editor uses the same **Save to history log** checkbox on probes; the States screen does not edit Thing-owned collectors. Network pickers come from `networks.list`; unresolved references stay visible and editable.

## Limitations

- No ZigBee Thing codecs, polling, or node discovery/fill yet.
- No S2 security, inclusion/exclusion, persistent node inventory, or network CRUD. Editor node-info probing is transient and adds no node inventory API.
- No separate Thing-level collector hosting, named groups, or bulk invoke.
- Event history is not persisted; only live `things` notifications are available.
- Scopes are metadata only; no authentication or token enforcement.
- Actions have no output.

## Related pages

- [API Things](API-Things) and [API Types](API-Types#thingdefinition) — full wire shapes.
- [Web UI](Web-UI#things) — Things and Events screens.
- [Configuration](Configuration#things-catalog-thingsyaml) — `things.yaml` and paths.
- [States](States) — underlying collector engine.
- [Tasks](Tasks) — Thing triggers and actions.
- [WebSocket](WebSocket#things) — live notifications.
- [Persistence](Persistence) — `latest.bin` and log storage.
