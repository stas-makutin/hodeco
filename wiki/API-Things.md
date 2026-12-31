# API Things

Thing catalog, definitions, runtime status, values, polling, writes, actions, and property logs. Networks are in [API Services](API-Services#networkslist).

Common errors for every method: `invalidParams`, `internalError`, `serverShuttingDown`.

Shared types: [ThingDefinition](API-Types#thingdefinition), [ValueSchema](API-Types#valueschema), [CodecDef](API-Types#codecdef), [UnitDef](API-Types#codecdef), [StateSource](API-Types#enums), [MessageState](API-Types#enums), [MessageOrder](API-Types#enums), [ServiceKey](API-Types#servicekey), [ApiError](API-Types#apierror). See [Things](Things) for validation, codecs, runtime, and UI.

## Output types

```text
ThingInfo = {
  id: string, title: string, description?: string, location?: string, scopes?: string[],
  metadata?: { [key: string]: string },
  history?: { maxBytes?: bytes, maxRows?: integer },
  bindings?: { [name: string]: ThingBindingDefinition },
  properties?: { [key: string]: ThingPropertyInfo },
  actions?: { [key: string]: ThingActionInfo },
  events?: { [key: string]: ThingEventInfo },
  propertyOrder?: string[], actionOrder?: string[], eventOrder?: string[]
}
ThingPropertyInfo = {
  title?: string, description?: string, poll?: ms, history?: boolean,
  binding: string, codec: string, params?: { [name: string]: any },
  schema: ValueSchema, ops: CodecOp[]
}
ThingActionInfo = {
  title?: string, description?: string, binding: string, codec: string,
  params?: { [name: string]: any }, input?: ValueSchema
}
ThingEventInfo = {
  title?: string, description?: string, binding: string, codec: string,
  params?: { [name: string]: any }, data?: ValueSchema
}

ThingSummary = {
  id: string, title: string, location?: string, scopes?: string[],
  metadata?: { [key: string]: string },
  networks?: string[], properties?: string[], actions?: string[], events?: string[]
}
InvalidThingRow = {
  id?: string, title?: string, valid: false, errors: string[], index?: integer
}
InvalidThingInfo = { id: string, valid: false, errors: string[], definition: any }

ThingStatusRow = {
  id: string, valid?: boolean, state?: ThingState,
  bindings?: ThingBindingStatusRow[], properties?: ThingPropertyStatusRow[]
}
ThingBindingStatusRow = {
  name: string, network: string, protocol: ProtocolId, service?: integer, state: BindingState
}
ThingPropertyStatusRow = {
  name: string, binding: string, poll?: ms, lastObserved?: timestamp,
  nextPoll?: timestamp, lastError?: string
}

ThingLatestRow = {
  id: string, valid?: boolean,
  properties?: { [name: string]: { value: any, time: timestamp, source: StateSource } }
}

ThingPollRow = {
  property: string, queued?: boolean, valid?: boolean, e?: ApiError
}

ThingWriteBatch = {
  network: string, protocol: ProtocolId, mode: 0 | 1, count: integer,
  messageId: uuid, time: timestamp, state: MessageState
}
ThingWriteResultRow = {
  id: string, property: string, value?: any, batch?: integer,
  valid?: boolean, e?: ApiError
}

ThingLogRecord = {
  id: uuid, time: timestamp, thing: string, property: string,
  value: any, source: StateSource, messageId?: uuid
}
```

`valid: false` marks invalid or unknown Things in status/latest rows. `InvalidThingRow.index` is present for entries without a parseable ID. `ThingBindingStatusRow.service` indexes the response `services` table. `ThingWriteResultRow.batch` indexes `batches`.

## Errors and details

- `thingNotFound` — `{ id }`
- `thingCapabilityNotFound` — `{ id, property }` or `{ id, action }`
- `thingOperationUnsupported` — `{ id, property }` or `{ id, action }`
- `thingUnavailable` — `{ id }` (invalid Thing, unresolved binding/network, or service not ready)
- `thingInUse` — `{ id, usedBy?: string[] }`

## `things.catalog`

- **Params:** none.
- **Result:** `{ units: { [id]: UnitDef }, protocols: [{ protocol: ProtocolId, codecs: CodecDef[] }] }`
- **Errors:** none specific.

Returns canonical units and codecs from compiled protocol crates. Z-Wave codecs are listed; protocols with no codecs are omitted.

## `things.list`

- **Params:** `{ scopes?: string[], network?: string }`
- **Result:** `{ things: (ThingSummary | InvalidThingRow)[] }`
- **Errors:** none specific.

`scopes` matches any listed scope. `network` matches any binding network. Unfiltered lists append invalid entries; filtered lists contain only matching valid summaries. `metadata` is omitted when empty.

## `things.get`

- **Params:** `{ id: string }`
- **Result:** `ThingInfo | InvalidThingInfo`
- **Errors:** `thingNotFound` (`p.id`).

Valid Things return resolved schemas (no codec variants) and capability ops. Invalid Things with an ID return their raw definition and errors.

## `things.add`

- **Params:** [ThingDefinition](API-Types#thingdefinition)
- **Result:** empty.
- **Errors:** `invalidParams` (`p.errors`), `alreadyExists`, `configWriteFailed`.

Generates `id` from `title` when omitted. Unknown networks are rejected.

## `things.update`

- **Params:** [ThingDefinition](API-Types#thingdefinition)
- **Result:** empty.
- **Errors:** `invalidParams`, `thingNotFound`, `thingInUse`, `configWriteFailed`.

Full replacement. `id` is immutable and required. Rejects updates that remove a capability or change a schema/requirement used by a task.

## `things.remove`

- **Params:** `{ id: string }`
- **Result:** empty.
- **Errors:** `thingNotFound`, `thingInUse`, `configWriteFailed`.

Deletes the definition, its state directory, and its generated collector.

## `things.status`

- **Params:** `{ thingIds?: string[] }`
- **Result:** `{ services: ServiceKey[], things: ThingStatusRow[] }`
- **Errors:** none specific.

Empty `thingIds` returns all valid Things and invalid Things with IDs. Unknown IDs return a row with `valid: false`. Overall `state` is `0` ready, `1` partial, or `2` unavailable; binding states are `0` ready, `1` unavailable, `2` unresolved.

## `things.latest`

- **Params:** `{ thingIds?: string[], properties?: string[], sources?: StateSource[] }`
- **Result:** `{ things: ThingLatestRow[] }`
- **Errors:** none specific.

Memory-only read. Empty `thingIds` returns all valid Things; unknown IDs return `valid: false`. Only properties with a latest value appear.

## `things.poll`

- **Params:** `{ id: string, properties?: string[] }`
- **Result:** `{ rows: ThingPollRow[] }`
- **Errors:** `thingNotFound`, `thingUnavailable` (invalid Thing).

Empty `properties` selects all properties. Per-property rows report `queued: true`, `valid: false` for an unknown property, or `e` for unsupported/unavailable/not-queued (`thingOperationUnsupported` or `thingUnavailable` with details).

## `things.write`

- **Params:** `{ id: string, property: string, value: any, wait?: ms }`
- **Result:** `{ id: string, property: string, value: any, messageId: uuid, time: timestamp, state: MessageState }`
- **Errors:** `thingNotFound`, `thingCapabilityNotFound`, `thingOperationUnsupported`, `thingUnavailable`, `invalidParams`, `serviceSendFailed`.

Validates against the codec schema, sends one frame, and applies the optimistic value synchronously before returning. A service that is not ready returns `thingUnavailable`. `wait` waits up to that many milliseconds for a send transaction state; expiry returns the current `state`. The optimistic value is not rolled back on post-enqueue failure.

## `things.writeMany`

- **Params:** `{ writes: { id: string, property: string, value: any }[] }`
- **Result:** `{ batches?: ThingWriteBatch[], results: ThingWriteResultRow[] }`
- **Errors:** `invalidParams` (empty, more than 256 entries, or duplicate `(id, property)` pairs).

Targets are grouped by network, service, endpoint, and identical encoded command. Same-network Z-Wave groups of at least two nodes use `SendDataMulti` (`mode: 1`), chunked by the cached controller profile; singletons and non-eligible targets stay unicast (`mode: 0`). ZigBee writes are per-target unicast.

- Accepted rows have `value` and `batch` indexing `batches`.
- Unknown Thing/property selectors return `valid: false`.
- Validation or operational failures return `e` with an `ApiError`.
- Optimistic values apply synchronously; partial failures do not roll them back.

## `things.invoke`

- **Params:** `{ id: string, action: string, input?: any, wait?: ms }`
- **Result:** `{ id: string, action: string, messageId: uuid, time: timestamp, state: MessageState }`
- **Errors:** `thingNotFound`, `thingCapabilityNotFound`, `thingOperationUnsupported`, `thingUnavailable`, `invalidParams`, `serviceSendFailed`.

Validates `input` against the action input schema, sends the action frame, and returns after enqueue (or after `wait` for send state). A service that is not ready returns `thingUnavailable`. Actions have no output and no synchronous optimistic property update.

## `things.log`

- **Params:** `{ id: string, properties?: string[], sources?: StateSource[], from?: timestamp, until?: timestamp, order?: MessageOrder, limit?: integer, offset?: integer }`
- **Result:** `{ total: integer, records: ThingLogRecord[] }`
- **Errors:** `thingNotFound`, `thingUnavailable`, `internalError`.

Reads the Thing's `.hseg` log, decodes records with current codecs, and filters to logged properties. Uses offset paging.

## `things.purgeLog`

- **Params:** `{ id: string }`
- **Result:** empty.
- **Errors:** `thingNotFound`, `thingUnavailable`, `internalError`.

Deletes only the Thing's `.hseg` log segments; `latest.bin` and latest values remain.

## Related pages

- [Things](Things) — model, codecs, validation, runtime, tasks, and UI.
- [API Types](API-Types) — `ThingDefinition`, schemas, codecs, enums.
- [Web UI](Web-UI#things) — Things and Events screens.
- [WebSocket](WebSocket) — `things` topic notifications.
