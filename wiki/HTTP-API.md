# HTTP API

hodeco has one RPC endpoint, one WebSocket, one health check, task hooks, and
the static UI. Everything the browser does goes through the same routes that are
available to your own scripts.

If you only use the web UI, you do not need this page. If you are writing a
script or another app, start with [A first request](#a-first-request), then use
the [method map](#method-map) to find the call you need.

| Route | Purpose |
| --- | --- |
| `POST /api/rpc` | Compact JSON request/response. |
| `GET /api/ws` | WebSocket for RPC calls and live notifications. |
| `GET /api/health` | Health check. |
| `GET/POST /api/hooks/{task}` | Starts a task's HTTP trigger. |
| `GET /*` | Static frontend assets. |

RPC requests use `application/json`. The request body limit is 512 KiB and is
shared with WebSocket messages. The header limit, connection limit, header-read
timeout, idle timeout, and request/response body timeouts are enforced from the
`httpServer` config section.

## A first request

The current envelope is minimal: `i` is a string, `q` is a known method name, and
`p` is an optional object of params. Unknown request fields are rejected.

```sh
curl -s http://127.0.0.1:8180/api/rpc \
  -H 'content-type: application/json' \
  -d '{"i":"1","q":"server.info"}'
```

A successful response looks like:

```json
{
  "i": "1",
  "q": "server.info",
  "p": {
    "version": "0.8.5",
    "apiVersion": "1.0",
    "startedAt": "2026-01-01T12:00:00Z"
  }
}
```

`server.info` returns the crate version, the independent `apiVersion`
(currently `1.0`), and `startedAt`. Empty results omit `p` entirely.

## Responses and errors

There are two layers of failure:

- **Transport failures** use HTTP status codes. Malformed JSON or a malformed
  envelope is `400`, an oversized body is `413`, and the wrong content type is
  `415`.
- **Method-level failures** — an unknown method, invalid params, a missing
  service — come back as an error object in the response body with HTTP `200`.

An error response looks like this:

```json
{
  "i": "2",
  "q": "services.status",
  "e": {
    "c": 10,
    "m": "service not found",
    "p": {"alias": "ZW"}
  }
}
```

Error codes are contiguous numeric values from `1` to `41`; `0` is reserved.
The Thing/network additions are `36` `thingNotFound`, `37`
`thingCapabilityNotFound`, `38` `thingOperationUnsupported`, `39`
`thingUnavailable`, `40` `thingInUse`, and `41` `networkNotFound`. `33`
`serviceInUse` remains reserved but is no longer returned by `services.remove`
or alias changes. Always check for `e` before reading `p`.

## Method map

The method names live in `hodeco-contract`. The groups below match the way the
UI and the documentation are organized.

| Area | Methods | Related |
| --- | --- | --- |
| System and server | `system.restart`, `server.info` | [Configuration](Configuration) |
| Configuration | `config.get`, `config.update` | [Configuration](Configuration) |
| Metadata | `protocols.catalog`, `things.catalog` | [Configuration](Configuration), [Things](Things) |
| Networks | `networks.list`, `networks.get` | [Things](Things), [Configuration](Configuration) |
| Things | `things.list`, `things.get`, `things.add`, `things.update`, `things.remove`, `things.status`, `things.latest`, `things.poll`, `things.write`, `things.writeMany`, `things.invoke`, `things.log`, `things.purgeLog` | [Things](Things) |
| Discovery | `discovery.start`, `discovery.get`, `discovery.cancel` | [Getting Started](Getting-Started) |
| Services | `services.list`, `services.add`, `services.remove`, `services.alias`, `services.status`, `services.params`, `services.send` | [Configuration](Configuration) |
| Messages | `messages.get`, `messages.list`, `messages.find` | [Logging](Logging), [Protocol Metadata](Data-Files) |
| States | `states.list`, `states.get`, `states.add`, `states.update`, `states.remove`, `states.status`, `states.latest`, `states.log`, `states.findRecord`, `states.poll`, `states.purgeLog` | [States](States) |
| Tasks | `tasks.list`, `tasks.get`, `tasks.getRun`, `tasks.add`, `tasks.update`, `tasks.remove`, `tasks.fire`, `tasks.cancelRun`, `tasks.status`, `tasks.runFeed`, `tasks.history`, `tasks.purgeHistory` | [Tasks](Tasks) |
| Schedules | `schedules.list`, `schedules.get`, `schedules.add`, `schedules.update`, `schedules.remove`, `schedules.status`, `schedules.preview`, `schedules.setDefaults`, `schedules.solarPreview` | [Schedules](Schedules) |
| Commands | `commands.list`, `commands.get`, `commands.add`, `commands.update`, `commands.remove`, `commands.status` | [Tasks](Tasks) |
| Events | `events.subscribe`, `events.unsubscribe` | [WebSocket](WebSocket) |

`system.restart` returns its response before restarting. The gateway then shuts
down its runtime, reloads configuration and catalogs, and starts again inside the
same process; the response does not wait for the new listener.

`config.get` and `config.update` include `stateEngine.maxBackoff`. The field is
additive and defaults to `5 min`; the effective value is at least
`2 × stateEngine.responseTimeout`, and lower configured values are clamped with
a warning. Z-Wave services expose `sendDataTimeout` and `controllerRecovery` as
protocol parameters. `stateEngine.responseTimeout` is the report window after a
SendData transaction; the controller transmit timeout is per service.
`states.status` reports collector runtime state without log rows; `states.latest`
reports the current point values. In both, `nextPoll` includes report windows,
node/point backoff, and the service circuit cooldown. See [States](States).

`discovery.*` is a serial-port scan, not device pairing: it probes the host's
ports with the selected protocol and reports which entries respond, so you can
choose an `entry` for a service.

`messages.list` is the workhorse: an offset window over a timestamp-bounded,
filtered history, with metadata and ID filters, and protocol-neutral masked
`PayloadExpr` trees evaluated by the gateway, not the browser. `messages.get`
fetches one message by ID.

## Common recipes

### List services and check their state

```json
{"i":"1","q":"services.list"}
```

The result contains a `services` array of definitions: alias, numeric protocol
and transport, entry, and explicit parameter overrides. Use `services.status`
with a service reference for runtime state. The status includes an optional
`detail` string; ZigBee services use it for the negotiated EZSP version, for
example `EZSP v4 · stack 0x5410`, and Z-Wave services use it for the probed
controller version when available, for example `Z-Wave 800`.

### Read the recent messages

```json
{
  "i": "1",
  "q": "messages.list",
  "p": {
    "limit": 50
  }
}
```

The result is `{ services, messages, total, storeTotal }`. Rows are compact
`{i,t,f,s,p}` and `f` indexes the response-local `services` table. `total` is
the matching row count after filters and timestamp bounds. `storeTotal` counts
retained history rows plus pending and live-store rows that are not written to
history yet, not just the current page. Pending and live-store messages are
merged into the page and deduplicated by ID. There is no `position` field.

`ids`, when present, restricts only the returned rows. It does not narrow
`total`; this lets notification batches look up a handful of changed messages
while still reporting the full filtered list size.

`offset` skips that many matching rows in the requested `order`, and `limit`
selects the window size. `order` is `0` for newest-first (the default) and `1`
for oldest-first. There is no `next` cursor. `from` and `until` are time-range
filters only, with `from` inclusive and `until` exclusive. `protocols` and
`transports` filters use numeric IDs.

`messages.find` performs a store-wide search with the same filters plus a
payload query and returns `{ message?, index?, total }`. With `id`, it uses
exact-ID mode: the index is the matching hit's absolute oldest-first row index,
`from`/`until`/`order` are ignored for location, and `total` excludes the ID
restriction. Without `id`, it returns the first matching row and its index.
The index is relative to the full find filters, including the payload query, so
it is not necessarily the hit's row in a list that omits the search predicate.

Message history is bounded on disk. After retention deletes old segments,
subscribed clients receive `events.messageTrimmed` with the oldest retained
message time and the new store total. Use `messages.get` or a list refresh to
resolve a trimmed or evicted ID.

### Read the current device state

```json
{
  "i": "1",
  "q": "states.latest",
  "p": {
    "stateIds": ["dashboard"],
    "devices": ["5"]
  }
}
```

The result contains `states`, `services`, and `probes` tables plus a `points`
array. Each point indexes a `probe` and carries the latest record fields
(`time`, `source`, `messageId`, `payload`), plus `nextPoll` and `lastError`.
Source codes are `0` polled, `1` unsolicited, `2` optimistic. There is no `now`,
`ageSeconds`, or `intervalSeconds`; compute age from `time`. Applications parse
`payload` locally. This is a memory read and is the intended path for short
response deadlines.

`states.status` reports collector runtime state (`probes`, `errorCount`,
`lastObserved`, `nextPoll`) without log rows. `states.status`, `states.latest`,
`states.log`, and `states.findRecord` accept Thing collector IDs
(`things/<thing-id>`), while `states.poll` remains for user collectors. `states.log`
and `states.findRecord` require a single `stateId`; unknown IDs return a
`{id, valid:false}` state row and empty results. `states.findRecord` locates one
record by UUID with the same tables as `states.log` and returns `record`,
`index`, and `total` when found.

Use `states.log` for paged history and `states.poll` to queue an immediate
refresh.

### Read and control Things

`networks.list` returns a response-local `services` table plus rows
`{ id, service, state }` in configured order. The network ID is the service
alias, or `protocol/transport/entry` for an unaliased service. `networks.get`
takes `{ id }` and returns `{ id, service, state }` with an inline service key,
or `41` `networkNotFound`. Network state is the live numeric service state.
`networks.*` never probes the controller and has no CRUD or identity/node
inventory.

`things.catalog` returns `{ units, protocols: [{ protocol, codecs }] }` with the
static codec catalog (currently Z-Wave codecs), effective schemas/params, and
canonical units. Device labels are no longer stored in an entity catalog; use
Thing titles/locations or raw addresses.

```json
{
  "i": "1",
  "q": "things.latest",
  "p": { "thingIds": ["hallway-dimmer", "office-sensor"], "sources": [1, 2] }
}
```

`things.latest` returns rows shaped as
`{ things: [{ id, valid?, properties: { name: { value, time, source } } }] }`
and is optimized for sub-second integration reads. `things.status` reports overall
`state` (0 ready, 1 partial, 2 unavailable), bindings (`0` ready, `1` unavailable,
`2` unresolved), and property runtime status including `lastObserved`,
`nextPoll`, and `lastError`. `things.list` filters by `scopes` (any match) and
`network`; unfiltered lists append invalid entries
`{ id?, title?, valid:false, errors, index? }`. Thing definitions, `things.list`
summaries, and `things.get` results include an optional ordered `metadata`
string map; empty metadata is omitted from API responses and saved YAML. See
[Things](Things) for the metadata limits and editor behavior.

```json
{
  "i": "1",
  "q": "things.writeMany",
  "p": {
    "writes": [
      { "id": "hallway-dimmer", "property": "level", "value": 40 },
      { "id": "hallway-dimmer", "property": "level", "value": 60 }
    ]
  }
}
```

The second duplicate entry is rejected as invalid params; use unique
`(id, property)` pairs. `things.writeMany` accepts 1..256 flat writes and returns
`{ batches?, results }` in request order. Accepted rows carry
`{ id, property, value, batch }` and batches carry
`{ network, protocol, mode, count, messageId, time, state }` where `mode: 0` is
unicast and `mode: 1` is Z-Wave
`SendDataMulti`; matching same-network Z-Wave payloads are chunked by the cached
controller profile, and single/non-eligible targets remain unicast. Optimistic
values apply synchronously before the response and are never rolled back on
post-enqueue failure. Unknown selectors return per-row `valid:false`; operational
failures (including queue-full at depth 16) return per-row `e`.

`things.write` takes a single `{ id, property, value, wait? }`; `wait` is optional
milliseconds to wait for the send transaction state. Expiry returns the normal
result with the current numeric `state` (`MessageState`, e.g. `2` pending, `1`
outgoing, `3` failed, `5` timed out). `things.invoke` takes
`{ id, action, input?, wait? }` and returns `{ id, action, messageId, time, state }`
(actions have no output currently). `things.poll` takes single `id` plus
optional `properties` and returns per-property rows with `queued:true`,
`valid:false`, or `e`. `things.log` takes single `id` plus filters (`properties`,
`sources`, `from`, `until`, `order`, `offset`, `limit`) and returns
`{ total, records }`. `things.purgeLog` removes only the Thing's `.hseg` log
files and leaves `latest.bin` untouched.

Task Thing integration uses `type: "thing"` triggers with `thing` plus either
`property` (optional `conditions`, `mode`, `for` in milliseconds) or `event`
(optional field conditions), and flattened `thingWrite` / `thingInvoke` action
fields. Validation returns `invalidParams` for missing Thing/capability
references, invalid conditions/values, duplicate `(thing, property)` writes, or
empty/too-large write lists. See [Things](Things) and [Tasks](Tasks).

### Send a message

```json
{
  "i": "1",
  "q": "services.send",
  "p": {
    "service": {"alias": "ZW"},
    "payload": "AQID",
    "ttl": 30000
  }
}
```

`payload` is Base64-encoded bytes and is sent exactly as supplied, including any
Z-Wave SendData callback ID and checksum. `ttl` is optional and in milliseconds:
omit it to inherit the service's `outgoingMaxTTL` (30 s by default); set it to
`0` to disable expiry. The UI builder exposes the same choice as **Override
TTL**.

For Z-Wave SendData-style payloads (`ZW_SEND_DATA`, `ZW_SEND_DATA_MULTI`,
broadcast, Ex, Meta, Bridge, and Multi_Bridge variants), callback ID `0` is
valid and disables completion reporting, so the service does not wait for a
callback. The message builder and task message actions generate a concrete
callback ID in the stored payload; the service does not rewrite it or
recalculate the checksum.

ZigBee payloads are canonical EZSP frames:

```text
seq | frameControlLow | frameControlHigh = 0x01 | frameId (2, LE) | parameters
```

The gateway adds ASH framing, CRC, escaping, and ACK handling. ASH ACK/NAK are
handled by the gateway; the gateway also records link frames as raw message
payloads for diagnostics. `services.send` preserves the caller's EZSP frame
exactly; it does not rewrite the sequence.

Task message actions use the shape
`{"message": {"service": ..., "payload": ..., "ttl": ...}}`. The payload is sent
exactly as stored, including its concrete callback ID and checksum.

### Create a labeled task

Tools that create tasks can attach free-form labels. The UI shows them in the
task list and filters by them; they do not affect execution.

```json
{
  "i": "1",
  "q": "tasks.add",
  "p": {
    "name": "Imported porch rule",
    "labels": ["automated", "n8n"]
  }
}
```

A task accepts up to 32 labels, each up to 32 characters. Labels are trimmed and
must be unique within a task, case-insensitively.

### Start a task manually

```json
{
  "i": "1",
  "q": "tasks.fire",
  "p": {"taskId": "evening-lights"}
}
```

The result contains `{ id }` with the new run UUID. The optional `triggerId`
replaces the history trigger ID (default `manual`) and must name an existing
configured trigger. An optional `payload` and `metadata` are carried into the
run.

### Call an HTTP task hook

HTTP hooks are the one non-RPC endpoint:

```sh
curl -i -X POST http://127.0.0.1:8180/api/hooks/evening-lights \
  -H 'X-Hodeco-Secret: optional'
```

`GET|POST /api/hooks/{task}` starts the task's HTTP trigger and returns `202`
with `{"id":"<run uuid>"}`. A bad secret is `401`, a disabled or busy task is
`409`, an oversized payload is `413`, and a rate or concurrency limit is `429`.

The run trigger records the request `path`, query, remote address, and the
`user-agent`, `content-type`, `x-forwarded-for`, and `x-real-ip` headers when
present. The body is stored as trigger payload bytes.

## Paging

`messages.list`, `states.log`, `things.log`, and `tasks.history` use offset windows:

- `from` is an inclusive time filter;
- `until` is an exclusive time filter;
- `order` selects the direction;
- `offset` skips matching rows in that direction;
- `limit` caps the window;
- the response returns a matching `total`, not a `next` cursor.

`tasks.runFeed` still uses timestamp cursor paging because it reads the volatile
in-memory recent-run buffer. The request takes `from`, `until`, `order`, and
`limit`; the response returns an optional `next` bound pair. `tasks.history`
reads persistent per-task history files and uses the same offset window. Both
return compact `tasks`, `triggers`, and `runs` tables, and both accept
`taskIds`, `triggerIds`, `types`, and `outcomes` filters; the service applies
them before paging. Set `includeFeed: true` on `tasks.history` to merge matching
feed rows and remove duplicate run IDs before paging; the UI uses this so recent
runs remain visible for tasks without persistent history. `tasks.getRun` checks
the feed first and falls back to the task's history file.

## Static assets

Static assets are served from `httpServer.static.dir` with:

- mtime-based cache validation (`Last-Modified` and `If-Modified-Since`);
- optional gzip and Brotli sidecars when `precompressed: true`;
- COOP/COEP headers;
- SPA fallback for extensionless navigation paths when `spaFallback: true`;
- `404` for missing asset files such as `.wasm`, `.js`, and `.css`.

Release builds include raw assets plus `.br` and `.gz` sidecars; clients that
accept neither encoding still receive the raw file. Refresh sidecars after
changing a bundled asset, because a stale sidecar can shadow the newer raw file.

## Health and readiness

`GET /api/health` reports healthy while the server is running. During shutdown,
new RPC requests receive a `serverShuttingDown` error and HTTP hooks return
`503` while existing work is drained.

## Where the exact shapes live

The exact request and result shapes are defined by the `hodeco-contract` crate
and are exercised by its contract tests. If this page and the code disagree, the
crate wins. The method names are in
`hodeco-contract/src/api/methods.rs`, the request/result payloads are in
`hodeco-contract/src/api/payloads.rs`, and the compact rows and response tables
are in `hodeco-contract/src/api/rows.rs` and
`hodeco-contract/src/api/models.rs`.

## Related pages

- [WebSocket](WebSocket) — the live transport and notification subscriptions.
- [Tasks](Tasks) — task semantics behind `tasks.*` and HTTP hooks.
- [Schedules](Schedules) — `schedules.preview` and recurrence rules.
- [Configuration](Configuration) — `config.get` and `config.update`.
