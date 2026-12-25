# WebSocket

`GET /api/ws` carries the same JSON RPC calls as `POST /api/rpc` plus server-pushed notifications. RPC requests and responses use the envelope in [HTTP API](HTTP-API#envelope); notifications use a different shape.

Connect with `ws://` or `wss://`. The bundled UI uses `ws(s)://<page-host><page-directory>/api/ws`, for example `wss://host/hodeco/api/ws` when served at `/hodeco/`. Frame/message size limit is 512 KiB.

## RPC over WebSocket

- Send the same `{ i, q, p? }` JSON object as HTTP.
- Responses have `{ i, q, p? }` or `{ i, q, e }`.
- Text frames are JSON; binary frames are accepted when valid UTF-8 JSON.
- Malformed requests return `{ "i": "", "q": "", "e": { "c": 1, "m": "..." } }` and keep the connection open.
- `system.restart` returns its response and then closes the connection; reconnect after the restart.

## Subscribe

No notifications are delivered until the connection subscribes.

```json
{"i":"1","q":"events.subscribe","p":{"topics":["messages","things"]}}
```

- `events.subscribe` params: `{ topics: string[] }`; result `{ invalid?: string[] }`.
- `events.unsubscribe` params: `{ topics: string[] }`; result `{ invalid?: string[] }`.
- Unknown topics are returned in `invalid`; valid topics still apply.
- Subscriptions are per connection and are lost on reconnect. There is no replay.

| Topic | Notifications |
| --- | --- |
| `messages` | `events.messageNew`, `events.messageTrimmed`, `events.messageStateChanged` |
| `discovery` | `events.discoveryStarted`, `events.discoveryFinished` |
| `services` | `events.serviceStateChanged` |
| `states` | `events.stateRecordNew`, `events.stateTrimmed` |
| `tasks` | `events.taskRunStarted`, `events.taskRunFinished`, `events.taskRunDropped` |
| `things` | `events.thingPropertyChanged`, `events.thingEvent`, `events.thingStatusChanged` |

## Notification envelope

```json
{"q":"events.messageTrimmed","p":{"before":"2026-11-26T12:00:00Z","storeTotal":123456}}
```

Notifications contain only `q` and `p`; there is no `i`. Shared types are in [API Types](API-Types).

## Messages

| Notification | Payload |
| --- | --- |
| `events.messageNew` | [Message](API-Types#message): `{ i, t, service: ServiceRef, s: MessageState, p: base64 }` |
| `events.messageStateChanged` | `{ i: uuid, t: timestamp, s: MessageState }` |
| `events.messageTrimmed` | `{ before: timestamp, storeTotal: integer }` |

`messageNew` is emitted for finalized application frames and raw ZigBee ASH link frames. Task message triggers ignore ASH link frames. `messageStateChanged` is a delta; apply it to the existing row. `messageTrimmed` means rows older than `before` were removed; replace the local total with `storeTotal`.

## Discovery

`events.discoveryStarted` and `events.discoveryFinished` carry [DiscoveryInfo](API-System#discoveryget).

## Services

`events.serviceStateChanged` payload:

```text
{ service: ServiceKey, status: ServiceStatus }
```

Reports runtime state only; it does not reload configuration.

## States

| Notification | Payload |
| --- | --- |
| `events.stateRecordNew` | `StateRecord` |
| `events.stateTrimmed` | `{ stateId: string, before: timestamp, storeTotal: integer }` |

```text
StateRecord = {
  id: uuid, time: timestamp, stateId: string, targetId: string, probeId: string,
  device: string, service: ServiceRef, source: StateSource,
  messageId?: uuid, payload: base64
}
```

Thing collectors use `stateId` `things/<thing-id>`. `stateTrimmed` reports removed old rows; use `states.latest` for current values.

## Tasks

```text
events.taskRunStarted  = { id: uuid, taskId: string, trigger: { id, type: TriggerType },
                           startedAt: timestamp, delayedUntil?: timestamp }
events.taskRunFinished = {
  i: uuid, taskId: string, t: timestamp, s: timestamp, e: timestamp, d?: timestamp,
  trigger: { id, type: TriggerType }, o: RunOutcome, a: integer, n: integer, x?: string
}
events.taskRunDropped  = { ids: uuid[] }
```

- `taskRunFinished` fields: `t` time, `s` startedAt, `e` finishedAt, `d` delayedUntil, `o` outcome, `a` action count, `n` next count, `x` error. Fetch [`tasks.getRun`](API-Tasks#tasksgetrun) for full action output.
- `taskRunDropped` fires when feed rows are evicted, purged, or their task is removed.

## Things

```text
events.thingPropertyChanged = {
  thing: string, property: string, value: any, previous?: any,
  source: StateSource, time: timestamp, messageId?: uuid
}
events.thingEvent = {
  thing: string, event: string, data: any, time: timestamp, messageId: uuid
}
events.thingStatusChanged = {
  thing: string, state: ThingState,
  bindings: { name: string, state: BindingState }[]
}
```

- `thingPropertyChanged`: decoded value changes. `previous` is omitted when no prior value exists. Optimistic values (`source: 2`) emit synchronously; a later same-value report is deduplicated.
- `thingEvent`: decoded incoming device events matching a Thing event capability; decode failures are ignored. `data` is always present and may be `{}`.
- `thingStatusChanged`: emitted on overall/binding availability transitions only; no startup burst and no CRUD notifications. `things.status` remains authoritative for property timestamps and errors.

## Backpressure and liveness

- Each connection has a 256-message outgoing queue. Overflow closes with `1013` reason `slow consumer`.
- A lagging server-side event stream closes with `1013` (`event stream lagged` or `event stream resync required`).
- Server pings every 30 seconds; connections idle for 60 seconds close with `1001` (`idle timeout`).
- Server shutdown closes with `1001` (`server shutting down`).
- Response encoding failure closes with `1011` (`response encoding failed`).
- Normal close uses `1000` (`connection closed`).

Treat any `1001`/`1013`/`1011` close as reconnect-and-resubscribe.

## Reconnect sequence

1. Reconnect to `/api/ws`.
2. Send `events.subscribe` with required topics.
3. Refresh state with list/status methods: `services.list`, `services.status`, `messages.list`, `states.latest`, `states.status`, `things.list`, `things.latest`, `things.status`, `tasks.status`, and `discovery.get` when needed.
4. Continue consuming notifications.

The bundled UI also reconnects when a hidden browser tab becomes visible, because a suspended tab can miss the close frame.

## Related pages

- [HTTP API](HTTP-API) — envelope, errors, and all RPC methods.
- [API Types](API-Types) — shared shapes and enums.
- [Web UI](Web-UI) — how the bundled client uses the socket.
