# API Types

Shared wire types used by [HTTP API](HTTP-API), [WebSocket](WebSocket), and the per-area API pages.

## Conventions

Primitive aliases in this reference:

| Alias | Wire form |
| --- | --- |
| `uuid` | Lowercase UUID string. |
| `timestamp` | RFC 3339 UTC string. |
| `base64` | Standard Base64 string. |
| `ms` | Non-negative integer milliseconds (API DTOs only). |
| `bytes` | Non-negative integer bytes (API DTOs only). |
| `duration` | Duration string such as `"30 s"` or integer milliseconds on input. |
| `size` | Size string such as `"10 MiB"` or integer bytes on input. |
| `any` | Any JSON value. |

- Field names are camelCase unless a compact row defines short keys.
- `?` marks an optional field; absent or empty optional fields are omitted from responses unless noted.
- `string | string[]` means one value or an array of values.
- Object maps preserve key order where the type is ordered (`metadata`).

Duration and size representation differs by endpoint:

| Endpoint group | Durations / sizes |
| --- | --- |
| `config.get`, `config.update` (`Config`) | Strings (`"5 s"`, `"10 MiB"`). Input accepts strings or integer ms/bytes. |
| `schedules.*` (`ScheduleDefinition`) | Duration strings; `schedules.preview` accepts the same shape. |
| `tasks.*`, `states.*`, `commands.*`, `things.*` DTOs | Integer `ms` / `bytes`. |
| `services.*`, `protocols.catalog` params | Integer `ms` / `bytes` in responses; requests accept strings or integers. |

## Enums

Numeric enums serialize as integers. Message state and direction inputs in filters also accept their camelCase names.

| Enum | Values |
| --- | --- |
| `ProtocolId` | `1` zwave, `2` zigbee |
| `TransportId` | `1` serial |
| `ServiceState` | `0` stopped, `1` starting, `2` running, `3` error |
| `MessageState` | `0` incoming, `1` outgoing, `2` outgoingPending, `3` outgoingFailed, `4` outgoingRejected, `5` outgoingTimedOut |
| `MessageDirection` | `0` incoming, `1` outgoing |
| `MessageOrder` | `0` newestFirst, `1` oldestFirst |
| `StateSource` | `0` polled, `1` unsolicited, `2` optimistic |
| `TriggerType` | `0` message, `1` schedule, `2` http, `3` manual, `4` task, `5` thing |
| `RunOutcome` | `0` succeeded, `1` failed, `2` cancelled |
| `ActionOutcome` | `0` succeeded, `1` failed |
| `SelectorOutcome` | `0` matched, `1` noMatch, `2` error |
| `NextConditionCode` | `0` always, `1` allSucceeded, `2` anyFailed, `3` allFailed, `4` commandResult |
| `NextSkipReason` | `0` taskMissing, `1` taskDisabled, `2` fanOutLimit, `3` chainDepth, `4` taskBusy, `5` rateLimited, `6` taskLimitExceeded, `7` payloadTooLarge, `8` triggerNotFound |
| `RunStage` | `0` trigger, `1` actions, `2` selector, `3` internal |
| `ThingState` | `0` ready, `1` partial, `2` unavailable |
| `BindingState` | `0` ready, `1` unavailable, `2` unresolved |
| `DiscoveryState` | `0` running, `1` finished, `2` cancelled, `3` failed |
| `OccurrenceKind` | `0` scheduled, `1` repeat |
| `OccurrenceSkipReason` | `0` beforeFrom, `1` deniedByTimeWindow, `2` outsideAllowWindow |

String enums:

| Enum | Values |
| --- | --- |
| `MessageTriggerWhen` | `settled`, `new`, `stateChanged` |
| `ThingTriggerMode` | `enter`, `match` |
| `ThingConditionOp` | `eq`, `ne`, `gt`, `gte`, `lt`, `lte` |
| `OutputMode` | `ignore`, `capture` |
| `HttpMethod` | `GET`, `POST` |
| `NextCondition` | `always`, `allSucceeded`, `anyFailed`, `allFailed`, `command-result` |
| `DayMatch` | `any`, `all` |
| `SolarEvent` | `sunrise`, `sunset`, `dawn`, `dusk`, `noon`, `nadir` |
| `CodecKind` | `property`, `action`, `event` |
| `CodecOp` | `read`, `write`, `observe` |
| `SchemaType` | `number`, `integer`, `string`, `boolean`, `object`, `array` |
| `ParamType` | `bool`, `int`, `uint`, `string`, `bytes`, `size`, `duration`, `fileMode`, `json` |

## ServiceRef

```text
ServiceRef =
  { alias: string }
| { protocol: ProtocolId, transport: TransportId, entry: string }
```

- Exactly one form is allowed.
- Key form accepts numeric component IDs or names (`"zwave"`, `"serial"`); API responses use numeric IDs.
- `alias` must match a configured service alias; key form matches the service key.

## ServiceKey

```text
ServiceKey = { protocol: ProtocolId, transport: TransportId, entry: string }
```

Used in response `services` tables and as the composite service reference accepted on input. Inputs accept numeric IDs or names for `protocol` and `transport`.

## ServiceDefinition

```text
ServiceDefinition = {
  alias?: string,
  protocol: ProtocolId,
  transport: TransportId,
  entry: string,
  params?: { [name]: any }
}
```

`params` contains explicit overrides only.

## ServiceStatus

```text
ServiceStatus = {
  state: ServiceState,
  error?: string,
  detail?: string
}
```

`detail` is protocol-specific text such as the EZSP version or probed Z-Wave controller version.

## Message

```text
Message = { i: uuid, t: timestamp, service: ServiceRef, s: MessageState, p: base64 }
```

Single-message responses (`messages.get`, `events.messageNew`). List responses use compact `MessageRow` with `f` indexing the `services` table.

## MessageTimeRange

```text
MessageTimeRange = { from?: timestamp, until?: timestamp }
```

Used as `tasks.runFeed` `next` cursor.

## ApiError

```text
ApiError = { c: integer, m: string, p?: any }
```

`c` is an [error code](HTTP-API#error-codes), `m` is the message, and `p` carries optional details. Appears as the `e` field of error responses and inside per-row errors such as `ThingPollRow.e` and `ThingWriteResultRow.e`.

## PayloadExpr

A leaf or boolean group.

```text
PayloadExpr =
  { offset?: integer | null, bytes: base64, mask?: base64, neg?: boolean }
| { op?: "and" | "or", neg?: boolean, args: PayloadExpr[] }
```

Leaf:

| Field | Notes |
| --- | --- |
| `offset` | Byte offset. Omitted = `0`. `null` = match anywhere. |
| `bytes` | Non-empty pattern bytes. |
| `mask` | Optional per-byte mask; missing/empty = all `0xFF`. Shorter masks pad with `0xFF`; longer masks truncate. |
| `neg` | Invert the match. Default `false`. |

Group:

| Field | Notes |
| --- | --- |
| `op` | `"and"` (default) or `"or"`. |
| `args` | Non-empty child expressions. |
| `neg` | Invert the group result. Default `false`. |

Limits: nesting depth 8 (root counts as 1), 64 leaves, 32 KiB per leaf, 64 KiB total pattern and mask bytes. Mixed leaf/group fields and unknown fields are rejected.

## Config

```text
Config = {
  workingDir: string,
  log: {
    dir: string, file: string, dirMode: string, fileMode: string,
    maxSize: size, maxAge: duration, backups: integer, backupDays: integer,
    archive: "none" | "zip"
  },
  httpServer: {
    bind: string, port: integer, maxConnections: integer,
    readTimeout: duration, readHeaderTimeout: duration,
    writeTimeout: duration, idleTimeout: duration, maxHeaderBytes: integer,
    static: { dir: string, index: string, spaFallback: boolean, precompressed: boolean }
  },
  history: {
    flushInterval: duration, fileMode: string, onCorrupt: "ignore" | "fail",
    messages: {
      dir: string, memorySize: size, historySize: size,
      segmentSize: size, pendingTimeout: duration
    },
    tasks: { dir: string, segmentSize: size },
    states: { dir: string, segmentSize: size },
    things: { dir: string, segmentSize: size }
  },
  files: {
    services: string, tasks: string, schedules: string,
    commands: string, states: string, things: string
  },
  taskEngine: {
    maxTriggerPayloadSize: size, maxConcurrentRuns: integer,
    maxChainDepth: integer, maxFanOut: integer,
    runFeed: { maxRows: integer, maxSize: size }
  },
  stateEngine: {
    minPollInterval: duration, responseTimeout: duration, maxBackoff: duration
  }
}
```

Field meanings and defaults are in [Configuration](Configuration#core-configuration). Durations and sizes are strings.

## ParamDef

```text
ParamDef = {
  name: string,
  type: ParamType,
  default?: any,
  required?: boolean,
  const?: boolean,
  enum?: any[],
  enumLabels?: { [value: string]: string },
  allowCustom?: boolean,
  min?: any,
  max?: any,
  description?: string
}
```

For `duration` and `size` params in `protocols.catalog`, `default`/`min`/`max` are integer ms/bytes. With `allowCustom: true`, the listed `enum` values are known choices/labels while other values of the parameter type within `min`/`max` are accepted.

## ValueSchema

```text
ValueSchema = {
  type: SchemaType,
  unit?: string,
  precision?: integer,
  enum?: any[],
  enumLabels?: { [value: string]: string },
  allowCustom?: boolean,
  minimum?: number,
  maximum?: number,
  properties?: { [name]: ValueSchema },
  required?: string[],
  items?: ValueSchema,
  minItems?: integer,
  maxItems?: integer
}
```

Scalar schemas use `type`, unit/precision/enum/min/max. `allowCustom: true` means the listed `enum` values are known choices/labels, while other values of the schema type within the range are still accepted. Arrays add `items`, `minItems`, `maxItems`. Flat objects add `properties` and `required`; nested objects are not used.

## CodecDef

```text
CodecDef = {
  id: string,
  kind: CodecKind,
  title: string,
  description: string,
  ops?: CodecOp[],
  schema?: ValueSchema,
  variants?: CodecVariant[],
  input?: ValueSchema,
  data?: ValueSchema,
  params?: ParamDef[]
}
CodecVariant = { params: { [name]: any }, schema: ValueSchema }
UnitDef = { name: string, symbol: string }
```

Property codecs use `ops` and `schema` (or `variants` keyed by effective params). Action codecs use `input`. Event codecs use `data`. `things.get` resolves variants to one concrete schema.

## StateDefinition

Used by `states.add`, `states.update`, and `states.get`.

```text
StateDefinition = {
  id: string,
  name: string,
  description: string,
  enabled: boolean,
  history: { maxBytes: bytes, maxRows: integer },
  targets: StateTargetDefinition[]
}
StateTargetDefinition = {
  id: string,
  name: string,
  service: ServiceRef,
  addresses: string[],
  interval?: ms,
  deprioritizeOnUpdate?: boolean,
  probes?: StateProbe[]
}
StateProbe = {
  id: string,
  name: string,
  history?: boolean,
  request?: StateZWaveCommand,
  responses?: StateZWaveResponse[],
  updates?: StateZWaveCommand[]
}
StateZWaveCommand = {
  endpoint?: integer,
  commandClass: integer,
  command: integer,
  params?: base64,
  mask?: base64
}
StateZWaveResponse = {
  endpoint?: integer,
  commandClass: integer,
  command: integer,
  params?: base64
}
```

- `history` defaults to 10 MiB / 10,000 rows; `probe.history` defaults to `true`.
- `interval` is required when a probe has `request`.
- `responses` requires at least one entry when `request` is present.
- `endpoint` is the Z-Wave Multi Channel endpoint; omitted means root.
- `mask` applies to `params` for optimistic updates; a non-empty mask must select at least one bit.
- `states.add` generates missing top-level, target, and probe IDs from names when omitted.

## TaskDefinition

Used by `tasks.add`, `tasks.update`, and `tasks.get`.

```text
TaskDefinition = {
  id: string,
  name: string,
  description: string,
  labels?: string[],
  enabled: boolean,
  failFast: boolean,
  runTimeout: ms,
  maxRunsPerMinute: integer,
  history: { maxBytes: bytes, maxRows: integer },
  triggers: TaskTriggerDefinition[],
  actions: TaskActionDefinition[],
  next: NextRule[]
}
```

Defaults: `enabled: true`, `failFast: true`, `runTimeout: 300000`, `maxRunsPerMinute: 60`, `history: { maxBytes: 102400, maxRows: 0 }`.

### TaskTriggerDefinition

```text
TaskTriggerDefinition =
  { type: "message", id: string, when: MessageTriggerWhen, states?: MessageState[],
    directions?: MessageDirection[], protocols?: ProtocolId[], transports?: TransportId[],
    services?: ServiceRef[], payload?: PayloadExpr } // protocols/transports accept IDs or names on input
| { type: "schedule", id: string, schedule: string, maxRuns?: integer }
| { type: "http", id: string, methods?: HttpMethod[], secret?: string }
| { type: "thing", id: string, thing: string, property?: string, event?: string,
    conditions?: ThingCondition[], mode?: ThingTriggerMode, for?: ms }

ThingCondition = { field?: string, op: ThingConditionOp, value: any }
```

- A Thing trigger requires exactly one of `property` or `event`; `mode` requires conditions and is not valid with `event`; `for` is positive and not valid with `mode: match` or `event`.
- At most one HTTP trigger per task.
- `when` defaults to `settled` on input and is always present in responses.
- `maxRuns` must be greater than zero when present.

### TaskActionDefinition

```text
TaskActionDefinition = {
  id: string,
  command?: string,
  args?: string[],
  output: OutputMode,
  message?: { service: ServiceRef, payload: base64, ttl?: ms },
  delay?: ms,
  jitter?: ms,
  taskEnabled?: { task: string, enabled: boolean },
  thingWrite?: { thing: string, property: string, value: any }[],
  thingInvoke?: { thing: string, action: string, input?: any }
}
```

- Exactly one action kind field must be present: `command`, `message`, `delay`, `taskEnabled`, `thingWrite`, or `thingInvoke`.
- `output` defaults to `ignore` on input and is always present in responses.
- `args` and `output` are valid only with `command`.
- `jitter` is valid only with `delay`, must be positive, must not exceed `delay`, and `delay + jitter` must not exceed 24 hours.
- All delay actions together must total less than `runTimeout`.
- `thingWrite` accepts `1..256` unique `(thing, property)` entries.

### NextRule

```text
NextRule = {
  when: NextCondition,
  command?: string,
  args?: string[],
  tasks?: string | string[],
  cases?: { [exitCode: string]: string | string[] }
}
```

`command` and `cases` are valid only for `when: "command-result"`, which requires `command` and uses `cases` instead of `tasks`; at most one `command-result` rule per task; exit code `255` is reserved. Other conditions require non-empty `tasks` and reject `command`/`cases`. A task cannot target itself directly.

## ScheduleDefinition

Used by `schedules.add`, `schedules.update`, `schedules.get`, `schedules.list`, and embedded in `schedules.preview`. Durations are strings and dates/times use the text forms below.

```text
ScheduleDefinition = {
  id: string,
  name: string,
  description: string,
  timezone?: string,
  location?: [lat, lon] | [lat, lon, elevation],
  from?: ScheduleDate,
  until?: ScheduleDate,
  at?: AtSpec | AtSpec[],
  every?: string,
  days?: (string | integer)[],
  dayMatch?: DayMatch,
  months?: Month[],
  years?: integer[],
  jitter?: duration,
  repeatAt?: duration | duration[],
  allow?: TimeWindow | TimeWindow[],
  deny?: TimeWindow | TimeWindow[],
  except?: DateRange | DateRange[]
}
```

| Type | Wire form |
| --- | --- |
| `ScheduleDate` | `YYYY-MM-DD` (local midnight) or RFC 3339 timestamp. |
| `AtSpec` | String (`"09:00"`, `"09:00:30"`, `":15"`, `"sunset"`, `"sunset - 15m"`) or `{ time?: string, solar?: SolarEvent, offset?: string }`. |
| `Month` | `jan`..`dec` (also accepts `1`..`12`). |
| `TimeWindow` | `"16:00~22:00"` or `{ from: string, to: string }`. |
| `DateRange` | `"2026-01-01"` or `"2026-01-01..2026-12-31"`, or `{ from: string, to: string }`. |

`every` accepts calendar units (`d`, `w`, `mo`, `y`; aliases like `days`, `months`) or elapsed durations (`s`, `m`, `h`). Schedule rules are in [Schedules](Schedules).

## CommandDefinition

```text
CommandDefinition = {
  id: string,
  name: string,
  description: string,
  executable: string,
  args: string[],
  workingDir?: string,
  timeout: ms
}
```

`timeout` defaults to 10,000 ms.

## ThingDefinition

Used by `things.add`, `things.update`, and embedded in `things.get`/`things.list` as info/summary. Input shape:

```text
ThingDefinition = {
  id: string,
  title: string,
  description?: string,
  location?: string,
  scopes?: string[],
  metadata?: { [key: string]: string },
  history?: { maxBytes?: bytes, maxRows?: integer },
  bindings?: { [name: string]: ThingBindingDefinition },
  properties?: { [key: string]: ThingPropertyDefinition },
  actions?: { [key: string]: ThingActionDefinition },
  events?: { [key: string]: ThingEventDefinition },
  propertyOrder?: string[],
  actionOrder?: string[],
  eventOrder?: string[]
}
ThingBindingDefinition = { network: string, node?: integer, eui64?: string, endpoint?: integer }
ThingPropertyDefinition = {
  title?: string, description?: string, poll?: ms, history?: boolean,
  binding: string, codec: string, params?: { [name]: any }
}
ThingActionDefinition = ThingEventDefinition = {
  title?: string, description?: string, binding: string, codec: string, params?: { [name]: any }
}
```

- `id` is generated from `title` on add when empty.
- `metadata` preserves entry order; keys are max 128 chars with no control characters or surrounding whitespace; values are max 2048 chars; max 1024 entries.
- Binding and capability rules are in [Things](Things).
