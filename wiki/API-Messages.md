# API Messages

Read retained message history, locate messages, and search with payload expressions.

Common errors for every method: `invalidParams`, `internalError`, `serverShuttingDown`.

Shared types: [ServiceKey](API-Types#servicekey), [ServiceRef](API-Types#serviceref), [Message](API-Types#message), [PayloadExpr](API-Types#payloadexpr), [MessageState](API-Types#enums), [MessageDirection](API-Types#enums), [MessageOrder](API-Types#enums). See [HTTP API](HTTP-API#paging) for paging rules.

## Message filters

`messages.list`, `messages.find`, and task `message` triggers share these filter fields (within a list values are ORed; different fields are ANDed):

```text
MessageFilters = {
  from?: timestamp,
  until?: timestamp,
  order?: MessageOrder,
  states?: MessageState[],
  directions?: MessageDirection[],
  protocols?: ProtocolId[],
  transports?: TransportId[],
  services?: ServiceRef[],
  ids?: uuid[],
  payload?: PayloadExpr
}
```

- `from` is inclusive; `until` is exclusive.
- `ids` restricts returned rows but does not narrow `total`. Maximum 10,000 IDs.
- `payload` is evaluated by the gateway against raw message bytes.

## MessageRow

```text
MessageRow = { i: uuid, t: timestamp, f: integer, s: MessageState, p: base64 }
```

`f` indexes the response `services` table. `p` is the raw frame bytes.

## `messages.get`

- **Params:** `{ id: uuid }`
- **Result:** [Message](API-Types#message)
- **Errors:** `messageNotFound` (`p.id`).

Checks live memory first, then retained history. Trimmed or unknown IDs return `messageNotFound`.

## `messages.list`

- **Params:** `MessageFilters` plus `{ limit?: integer, offset?: integer }`
- **Result:** `{ services: ServiceKey[], messages: MessageRow[], total: integer, storeTotal: integer }`
- **Errors:** `serviceNotFound` (unresolved service filter).

| Field | Notes |
| --- | --- |
| `messages` | One offset window in `order`; pending and live-store rows are merged and deduplicated by ID. |
| `total` | Matching retained + live rows after filters and time bounds; `ids` does not narrow it. |
| `storeTotal` | All retained history rows plus pending and unwritten live-store rows, ignoring filters. |

`offset` must be `0` when `ids` is non-empty. `limit` defaults to `100`, clamped to `1..10000`.

## `messages.find`

- **Params:** `MessageFilters` plus `{ id?: uuid }`
- **Result:** `{ message?: Message, index?: integer, total: integer }`
- **Errors:** `serviceNotFound` (unresolved service filter).

Without `id`, returns the first match in `order` within the time bounds. With `id`, `from`/`until`/`order` are ignored for locating the row (exact-ID lookup); `id` and `ids` cannot be combined.

- `index` is always a zero-based oldest-first position among rows matching the full filter set (metadata and payload).
- `total` counts matches of the full filter set; `ids` and exact-ID `id` do not narrow it.
- General mode returns the first hit in the requested `order` and its index in the oldest-first filtered sequence.
- Exact-ID mode ignores time bounds and `order` for location and returns the hit's absolute oldest-first index.

When no row matches, `message` and `index` are omitted and `total` is returned.

## Related pages

- [API Types](API-Types) — `Message`, `MessageRow`, enums, `PayloadExpr`.
- [WebSocket](WebSocket) — `messages` topic notifications.
- [Logging](Logging) — message history retention and storage.
- [HTTP API](HTTP-API#paging) — offset window rules.
