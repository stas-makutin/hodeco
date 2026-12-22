# WebSocket

The WebSocket is the live transport for the UI and API clients. It carries the
same RPC requests as `POST /api/rpc`, plus server-pushed notifications on the
same connection. If you are building a dashboard or anything that should react
to frames as they arrive, this is usually simpler than polling the HTTP API.

Connect to `GET /api/ws` with `ws://` or `wss://`. The browser UI connects to
`ws(s)://<page-host><page-directory>/api/ws` by default, for example
`wss://host/hodeco/api/ws` when the UI is served at `/hodeco/`.

## Connect and subscribe

No events are delivered until the client subscribes. The envelope matches the
HTTP RPC endpoint: a string `i`, a `q` method name, and an optional object of
`p` params.

```json
{"i":"1","q":"events.subscribe","p":{"topics":["messages","services"]}}
```

`events.unsubscribe` takes the same `topics` array. Valid topics are `messages`,
`discovery`, `services`, `tasks`, `states`, and `things`. Unknown topics are
returned in `p.invalid`; valid topics are still applied. Notifications have only `q` and
`p`.

A typical client does four things after connecting:

1. Send `events.subscribe` with the topics you need.
2. Load the current state with the list methods (`services.list`,
   `messages.list`, `states.latest`, `things.list`, `tasks.list`).
3. Consume notifications as they arrive.
4. On reconnect, repeat from step 1.

Subscribing does not replay missed events. The list methods are how you fill the
gap.

## What you receive

| Topic | Notifications |
| --- | --- |
| `messages` | `events.messageNew`, `events.messageTrimmed`, `events.messageStateChanged` |
| `discovery` | `events.discoveryStarted`, `events.discoveryFinished` |
| `services` | `events.serviceStateChanged` |
| `states` | `events.stateRecordNew`, `events.stateTrimmed` |
| `tasks` | `events.taskRunStarted`, `events.taskRunFinished`, `events.taskRunDropped` |
| `things` | `events.thingPropertyChanged`, `events.thingEvent`, `events.thingStatusChanged` |

The `messages` topic includes both application frames and raw ZigBee ASH link
frames (ACK/NAK/RST/RSTACK/ERROR). Task message triggers ignore ASH link frames;
only EZSP and other protocol data messages can start a task.

`events.messageNew` carries the compact message row `{i,t,service,s,p}` with
an inline service reference whose protocol and transport are numeric.
`events.messageStateChanged` is a delta `{i,t,s}`; apply it to the existing row
without refetching the payload.

`events.messageTrimmed` carries `{ before, storeTotal }` after history retention
deletes old segments. `before` is the oldest retained message time; drop local
rows older than it and replace the local total with `storeTotal`.

`events.stateRecordNew` carries a full state record with raw payload, numeric
source, a service reference with numeric protocol/transport, target, probe,
device, and message ID. Records for Thing collectors use state ID
`things/<thing-id>`.
`events.stateTrimmed` carries `{ stateId, before, storeTotal }` after state-log
retention removes old rows. Use `states.latest` for the current value and
`states.log` for history (single `stateId` per call).

`events.thingPropertyChanged` carries
`{ thing, property, value, previous?, source, time, messageId? }` for decoded
value changes. `previous` is omitted on the first observation without a restored
value; a restored latest value that is unchanged does not emit; optimistic
source `2` is emitted synchronously and a later same-value report is deduped.
`messageId` is the originating message UUID when the record came from a message
(polled, unsolicited, or optimistic write); it is omitted when no message
exists. `events.thingEvent` carries
`{ thing, event, data, time, messageId }` for decoded incoming device events
matching a Thing event capability (no outgoing/optimistic events). Decode
failures are ignored and `data` is always required, possibly `{}`.
`events.thingStatusChanged` carries compact availability
`{ thing, state, bindings:[{name,state}] }` with overall Thing state `0` ready /
`1` partial / `2` unavailable and binding state `0` ready / `1` unavailable /
`2` unresolved. It emits only on overall/binding transitions, with no initial
startup burst or CRUD notifications; `things.status` remains authoritative for
property timestamps and `lastError`. Scopes do not filter delivery.

`events.taskRunStarted` carries `{ id, taskId, trigger:{id,type}, startedAt }`
plus `delayedUntil` when the run starts with a Delay action.

`events.taskRunFinished` carries a compact summary
`{i,taskId,t,s,e,d?,trigger:{id,type},o,a,n,x?}`. Fetch `tasks.getRun` for full
action output.

`events.taskRunDropped` carries `{ ids }` when the bounded in-memory run feed
evicts rows or a task's feed rows are purged or removed.

`events.serviceStateChanged` carries
`{ service:{protocol,transport,entry}, status:{state,error?,detail?} }` and
reports runtime state only; it never triggers a config reload. After
reconnecting, refresh with `services.list` and `services.status` rather than
assuming you missed nothing.

## Backpressure and liveness

The gateway is explicit about clients that fall behind:

- Each connection has a bounded outgoing queue of 256 messages. A slow consumer
  is closed with code `1013`.
- If the server-side event stream lags, the connection is also closed with
  `1013`.
- The server sends pings every 30 seconds and closes connections idle for
  60 seconds.

Treat `1013` as a resubscribe signal, not a fatal error.

## Reconnect recipe

1. Reconnect to `/api/ws`.
2. Send `events.subscribe` with the topics you need.
3. Refresh state with the list methods (`services.list`, `services.status`,
   `messages.list`, `states.latest`, `states.status`, `things.list`,
   `things.latest`, `things.status`, `tasks.status`), and discovery results if
   relevant.
4. Continue consuming notifications.

This is exactly what the bundled UI does; keeping the same sequence in your own
client avoids gaps after a restart or a slow-consumer close. The UI also treats
a browser tab becoming visible again as a reconnect boundary, because a
suspended tab can miss a close and any notifications sent while it was hidden.

## Client checklist

- Use one connection for both RPC calls and notifications.
- Subscribe before you rely on events.
- Treat `1013` and a dropped connection the same way: reconnect, resubscribe,
  refresh.
- Do not assume notifications are replayed.
- Keep the list refresh bounded. Use the paging methods instead of loading the
  entire history on every reconnect.

## Related pages

- [HTTP API](HTTP-API) — the request/response side and the RPC methods.
- [Tasks](Tasks) — what task runs and outcomes mean.
- [Things](Things) — the `things` topic and Thing property/event/status events.
- [Persistence](Persistence) — why the run feed is volatile and history is not.
