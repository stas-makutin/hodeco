# HTTP API

hodeco exposes one JSON RPC endpoint, one WebSocket, a health check, task hooks, and the static UI.

| Route | Purpose |
| --- | --- |
| `POST /api/rpc` | JSON RPC request/response. |
| `GET /api/ws` | WebSocket with RPC calls and live notifications. |
| `GET /api/health` | Returns `{"status":"ok"}`. |
| `GET` / `POST /api/hooks/{task}` | Starts a task's HTTP trigger. |
| `GET /*` | Static frontend assets. |

## Envelope

Request:

```json
{"i":"1","q":"server.info"}
```

| Field | Type | Required | Notes |
| --- | --- | --- | --- |
| `i` | string | yes | Client request ID, copied to the response. |
| `q` | string | yes | Method name from the [method index](#method-index). |
| `p` | object | no | Method params; defaults to `{}`. |

Unknown request fields are rejected.

Success response:

```json
{"i":"1","q":"server.info","p":{"version":"0.8.7","apiVersion":"1.0","startedAt":"2026-01-01T12:00:00Z"}}
```

`p` is omitted when the result is empty.

Error response (HTTP `200` for method-level errors):

```json
{"i":"1","q":"services.status","e":{"c":10,"m":"service not found","p":{"alias":"ZW"}}}
```

| Field | Type | Notes |
| --- | --- | --- |
| `e.c` | integer | Error code (`1..41`). |
| `e.m` | string | Human-readable message. |
| `e.p` | any | Optional details; shape depends on the error. |

## Transport errors

| Status | Cause |
| --- | --- |
| `400` | Malformed JSON or invalid request envelope; body is an `e` error response. |
| `413` | Request body exceeds the RPC/WebSocket limit (512 KiB), or an HTTP hook body exceeds `taskEngine.maxTriggerPayloadSize`. |
| `415` | Content type is not `application/json`. |
| `503` | Server is shutting down (`/api/ws`, hooks). |

`POST /api/rpc` requires `Content-Type: application/json`. Request bodies and WebSocket messages/frames share the 512 KiB limit. Header size, timeouts, and connection count come from `httpServer` in [Configuration](Configuration#http-server-and-ui-httpserver).

## Error codes

Every method can return `invalidParams` (usually with `p.errors: string[]`), `internalError`, and `serverShuttingDown` while the server drains.

| Code | Name | Meaning |
| --- | --- | --- |
| 1 | `invalidRequest` | Malformed envelope or JSON. |
| 2 | `unknownMethod` | Unknown `q` method name. |
| 3 | `invalidParams` | Invalid params, validation failure, or duplicate items. |
| 4 | `internalError` | Internal failure. |
| 5 | `configInvalid` | Core config failed validation. |
| 6 | `configWriteFailed` | Config or catalog file could not be written. |
| 7 | `unknownProtocol` | Protocol ID or name is not recognized. |
| 8 | `unknownTransport` | Transport ID or name is not recognized. |
| 9 | `transportError` | Serial or transport failure. |
| 10 | `serviceNotFound` | Service reference does not match a configured service. |
| 11 | `serviceAlreadyExists` | Service key is already configured. |
| 12 | `serviceAliasConflict` | Alias is already used. |
| 13 | `serviceNotReady` | Service is not running. |
| 14 | `serviceSendFailed` | Send queue or transport rejected the message. |
| 15 | `discoveryNotFound` | Discovery run ID is not found. |
| 16 | `discoveryBusy` | Discovery cannot start or no result slot is free. |
| 17 | `messageNotFound` | Message ID is not in memory or retained history. |
| 18 | `stateNotFound` | State collector ID is not found. |
| 19 | `stateDisabled` | State collector is disabled. |
| 20 | `taskNotFound` | Task ID is not found. |
| 21 | `taskDisabled` | Task is disabled. |
| 22 | `taskBusy` | Task is running or busy. |
| 23 | `taskLimitExceeded` | Global run limit reached. |
| 24 | `triggerNotFound` | Task trigger ID is not found. |
| 25 | `scheduleNotFound` | Schedule ID is not found. |
| 26 | `scheduleInUse` | Schedule is referenced by a task. |
| 27 | `commandNotFound` | Command ID is not found. |
| 28 | `commandInUse` | Command is referenced by a task. |
| 29 | `payloadTooLarge` | Trigger payload exceeds the configured limit. |
| 30 | `runNotFound` | Run ID is not found or is not active. |
| 31 | `serverShuttingDown` | Server is draining and rejects new work. |
| 32 | `unsupportedTransport` | Protocol does not support the transport. |
| 33 | `serviceInUse` | Reserved. |
| 34 | `taskRateLimited` | Task exceeded `maxRunsPerMinute`. |
| 35 | `alreadyExists` | Catalog ID already exists. |
| 36 | `thingNotFound` | Thing ID is not found. |
| 37 | `thingCapabilityNotFound` | Thing property, action, or event is not found. |
| 38 | `thingOperationUnsupported` | Capability does not support the operation. |
| 39 | `thingUnavailable` | Thing is invalid or its binding/service is unavailable. |
| 40 | `thingInUse` | Thing or capability is referenced by a task. |
| 41 | `networkNotFound` | Network ID is not found. |

Error `p` commonly carries `{ "id": ... }`, `{ "resource": ..., "id": ... }`, `{ "errors": [...] }`, `{ "usedBy": [...] }`, or the failing service reference.

## Conventions

- Timestamps are RFC 3339 UTC strings.
- Byte payloads are standard Base64 strings.
- Numeric components: protocol `1` = Z-Wave, `2` = ZigBee; transport `1` = serial. Fields documented as accepting names (`ServiceRef` keys, `services.add`, `discovery.start`, and task message-trigger `protocols`/`transports`) also accept `"zwave"`, `"zigbee"`, `"serial"`. Filter arrays and `protocols.catalog` selectors use numeric IDs.
- Fields are camelCase unless a compact row defines short keys.
- Optional fields are omitted when absent or empty unless noted.
- API catalog definitions use integer milliseconds (`runTimeout`, `poll`, `interval`, `ttl`, `delay`, `for`) and integer bytes (`maxBytes`). `Config`, `schedules.*` definitions, and raw `ScheduleDefinition` fields use duration/size strings such as `"30 s"` and `"10 MiB"`. See [API Types](API-Types#conventions).
- Boolean results, filters, and status arrays use numeric codes or string enums documented in [API Types](API-Types#enums).

### Response-local tables

List responses replace repeated nested objects with index tables:

- `services`: array of `ServiceKey`; rows use an index into this array.
- `states`: array of `StateRow`; probe rows use an index into this array.
- `probes`: array of `ProbeRow`; state log rows use an index into this array.
- `tasks` / `triggers`: arrays of row objects; run rows index into them.

Example: in `messages.list`, `messages[].f` indexes `services[]`. In `states.log`, `records[].p` indexes `probes[]`, and `probes[].state` indexes `states[]`.

### Paging

History lists use offset windows:

| Field | Notes |
| --- | --- |
| `from` | Inclusive RFC 3339 lower time bound. |
| `until` | Exclusive RFC 3339 upper time bound. |
| `order` | `0` newest first (default), `1` oldest first. |
| `offset` | Number of matching rows to skip in the chosen order. |
| `limit` | Window size; default `100`, clamped to `1..10000`. |

The response returns the matching `total`; there is no next cursor.

`tasks.runFeed` uses timestamp cursor paging: pass `from`, `until`, `order`, and `limit`, then resend the returned `next` bound pair to continue.

### Payload expressions

`messages.list`, `messages.find`, `states.log`, `states.findRecord`, and message task triggers accept a protocol-neutral `PayloadExpr` tree. See [PayloadExpr](API-Types#payloadexpr). The gateway evaluates it; no protocol decoding happens server-side for filters.

## Method index

All request and response shapes are defined in the API reference pages.

### System, config, discovery and events

[API System](API-System): `server.info`, `system.restart`, `config.get`, `config.update`, `protocols.catalog`, `discovery.start`, `discovery.get`, `discovery.cancel`, `events.subscribe`, `events.unsubscribe`.

### Services and networks

[API Services](API-Services): `services.list`, `services.add`, `services.remove`, `services.alias`, `services.status`, `services.params`, `services.send`, `networks.list`, `networks.get`.

### Messages

[API Messages](API-Messages): `messages.get`, `messages.list`, `messages.find`.

### States

[API States](API-States): `states.list`, `states.get`, `states.add`, `states.update`, `states.remove`, `states.status`, `states.latest`, `states.log`, `states.findRecord`, `states.poll`, `states.purgeLog`.

### Things

[API Things](API-Things): `things.catalog`, `things.list`, `things.get`, `things.add`, `things.update`, `things.remove`, `things.status`, `things.latest`, `things.poll`, `things.write`, `things.writeMany`, `things.invoke`, `things.log`, `things.purgeLog`.

### Tasks and commands

[API Tasks](API-Tasks): `tasks.list`, `tasks.get`, `tasks.getRun`, `tasks.add`, `tasks.update`, `tasks.remove`, `tasks.fire`, `tasks.cancelRun`, `tasks.status`, `tasks.history`, `tasks.runFeed`, `tasks.purgeHistory`, `commands.list`, `commands.get`, `commands.add`, `commands.update`, `commands.remove`, `commands.status`.

### Schedules

[API Schedules](API-Schedules): `schedules.list`, `schedules.get`, `schedules.add`, `schedules.update`, `schedules.remove`, `schedules.status`, `schedules.preview`, `schedules.setDefaults`, `schedules.solarPreview`.

## HTTP task hooks

`GET|POST /api/hooks/{task}` starts the task's HTTP trigger.

| Request | Result |
| --- | --- |
| Header `X-Hodeco-Secret: <secret>` when the trigger has `secret`. | `202` with `{"id":"<run uuid>"}`. |
| Method must be allowed by the trigger (`GET`/`POST`; empty allows both). | `405` `{"error":"methodNotAllowed"}`. |
| Body length must fit `taskEngine.maxTriggerPayloadSize`. | `413` `{"error":"payloadTooLarge"}`. |
| Bad secret | `401` `{"error":"invalidSecret"}`. |
| Task disabled / busy | `409` `{"error":"taskDisabled"}` or `{"error":"taskBusy"}`. |
| Global limit or rate limit | `429` `{"error":"taskLimitExceeded"}`. |
| Unknown task or no HTTP trigger | `404` `{"error":"taskNotFound"}` or `{"error":"hookNotFound"}`. |
| Server shutting down | `503`. |

The run trigger records `method`, `path`, `query`, `remote`, body bytes as `p` (when non-empty), and headers `user-agent`, `content-type`, `x-forwarded-for`, and `x-real-ip` when present.

## Static assets and health

Static files come from `httpServer.static.dir`:

- `Cache-Control: public, max-age=0, must-revalidate` and mtime validation (`Last-Modified`, `If-Modified-Since`).
- `.br` / `.gz` sidecars when `precompressed: true`.
- COOP/COEP headers.
- SPA fallback to `index` for extensionless navigation paths when `spaFallback: true`; missing asset files return `404`.

`GET /api/health` returns `{"status":"ok"}` while the server is running. During shutdown, RPC calls return `serverShuttingDown`, hooks return `503`, and WebSocket clients receive close code `1001`.

## Related pages

- [API Types](API-Types) — shared shapes, enums, definitions, and payload expressions.
- [WebSocket](WebSocket) — RPC over WebSocket, subscriptions, notifications.
- [Configuration](Configuration) — `config.yaml`, `httpServer`, and catalogs.
- [Web UI](Web-UI) — the bundled frontend.
