# API States

State collector definitions, runtime status, latest values, and record history.

Common errors for every method: `invalidParams`, `internalError`, `serverShuttingDown`.

Shared types: [ServiceRef](API-Types#serviceref), [ServiceKey](API-Types#servicekey), [StateDefinition](API-Types#statedefinition), [StateSource](API-Types#enums), [PayloadExpr](API-Types#payloadexpr), [MessageOrder](API-Types#enums). See [States](States) for collector semantics.

Thing collectors use public state IDs `things/<thing-id>`. `states.status`, `states.latest`, `states.log`, and `states.findRecord` accept those IDs; `states.poll` is for user collectors only.

## Output types

```text
StateRow = { id: string, valid?: boolean }
ProbeRow = { state: integer, targetId: string, service: integer, probeId: string }
InvalidFilters = { targetIds?: string[], probeIds?: string[], devices?: string[] }

StateLogRow = {
  i: uuid, t: timestamp, p: integer, d: string,
  s: StateSource, m?: uuid, b: base64
}

StateLatestPointRow = {
  id?: uuid, probe: integer, device: string,
  time?: timestamp, source?: StateSource, messageId?: uuid, payload?: base64,
  nextPoll?: timestamp, lastError?: string
}

StateStatusRow = {
  id: string, valid?: boolean, probes: integer, errorCount: integer,
  lastObserved?: timestamp, nextPoll?: timestamp
}
```

- `valid: false` marks an unknown collector or Thing collector ID; `valid` is omitted for known IDs.
- `ProbeRow.state` indexes the response `states` table; `ProbeRow.service` indexes `services`.
- `StateLogRow.p` indexes the response `probes` table.
- `StateLatestPointRow` omits `id`, `time`, `source`, `messageId`, and `payload` until the point has a record.

## `states.list`

- **Params:** none.
- **Result:** `{ services: ServiceKey[], states: StateListRow[] }`
- **Errors:** none specific.

```text
StateListRow = {
  id: string, name: string, description: string, enabled: boolean,
  history: { maxBytes: bytes, maxRows: integer },
  targets: StateTargetListRow[]
}
StateTargetListRow = {
  id: string, name: string, service: integer, addresses: string[],
  interval?: ms, deprioritizeOnUpdate?: boolean, probes?: StateProbe[]
}
```

`service` indexes the response `services` table.

## `states.get`

- **Params:** `{ id: string }`
- **Result:** [StateDefinition](API-Types#statedefinition)
- **Errors:** `stateNotFound` (`p.id`).

Service references are returned in canonical key form.

## `states.add`

- **Params:** [StateDefinition](API-Types#statedefinition)
- **Result:** empty.
- **Errors:** `invalidParams` (`p.errors`), `alreadyExists`, `configWriteFailed`.

Generates missing state, target, and probe IDs from names. Writes `states.yaml` and applies immediately.

## `states.update`

- **Params:** [StateDefinition](API-Types#statedefinition)
- **Result:** empty.
- **Errors:** `invalidParams`, `stateNotFound`, `configWriteFailed`.

Full replacement; the effective state ID must exist.

## `states.remove`

- **Params:** `{ id: string }`
- **Result:** empty.
- **Errors:** `stateNotFound`, `configWriteFailed`.

Removes the definition, its history partition, and its latest snapshot.

## `states.status`

- **Params:** `{ stateIds?: string[] }`
- **Result:** `{ states: StateStatusRow[] }`
- **Errors:** none specific.

Empty `stateIds` selects all user collectors. Unknown IDs return a zero-count row with `valid: false`. `nextPoll` includes report windows, node/point backoff, and service circuit cooldown.

## `states.latest`

- **Params:** `{ stateIds?: string[], targetIds?: string[], probeIds?: string[], devices?: string[], sources?: StateSource[] }`
- **Result:** `{ states: StateRow[], services: ServiceKey[], probes: ProbeRow[], points: StateLatestPointRow[], invalid?: InvalidFilters }`
- **Errors:** none specific.

Reads the in-memory latest cache only; never scans logs. Unknown filter values are echoed in `invalid`.

## `states.log`

- **Params:** `{ stateId: string, targetIds?: string[], probeIds?: string[], devices?: string[], sources?: StateSource[], from?: timestamp, until?: timestamp, order?: MessageOrder, limit?: integer, offset?: integer, payload?: PayloadExpr }`
- **Result:** `{ states: StateRow[], services: ServiceKey[], probes: ProbeRow[], records: StateLogRow[], total: integer, invalid?: InvalidFilters }`
- **Errors:** none specific.

Requires one `stateId`. Unknown IDs return a `valid: false` state row and empty results. Uses offset paging (`limit` default 100, max 10000).

## `states.findRecord`

- **Params:** `{ id: uuid }` plus the `states.log` filter fields (including required `stateId`)
- **Result:** `{ states: StateRow[], services: ServiceKey[], probes: ProbeRow[], record?: StateLogRow, index?: integer, total: integer, invalid?: InvalidFilters }`
- **Errors:** none specific.

Locates one record by ID within the filtered log. `index` is the record's zero-based position among matching records in the requested `order`. When not found, `record` and `index` are omitted and `total` is returned.

## `states.poll`

- **Params:** `{ id: string, targetIds?: string[], probeIds?: string[], devices?: string[] }`
- **Result:** `{ queued: integer, invalid?: InvalidFilters }`
- **Errors:** `stateNotFound`, `stateDisabled`.

Queues immediate polls for matching points and returns how many were queued. Unknown filter values are reported in `invalid`. Thing properties poll through [`things.poll`](API-Things#thingspoll).

## `states.purgeLog`

- **Params:** `{ id: string }`
- **Result:** empty.
- **Errors:** `stateNotFound`, `internalError`.

Deletes the collector's history partition and clears its latest cache.

## Related pages

- [API Types](API-Types) — `StateDefinition`, enums, `PayloadExpr`.
- [States](States) — collector model, matching, scheduling, and UI.
- [Persistence](Persistence) — state logs and latest snapshots.
- [API Things](API-Things) — Thing collectors and `things.poll`.
