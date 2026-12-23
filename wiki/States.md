# States

State collectors poll devices in the background and keep a small cache of their
current raw values. They are intended for applications that need to read state
within a short deadline and cannot poll every device themselves.

Each collector has its own record log and latest-value cache. A collector can
target one service, one or more addresses, and a set of probes. A probe defines
an optional Get request, expected responses, and optional optimistic updates
from successful outgoing commands.

## Configuration

```yaml
# states.yaml
states:
  - id: dashboard
    name: Dashboard states
    description: State cache for wall panels
    enabled: true
    history:
      maxRows: 10000
      maxSize: 10 MiB
    targets:
      - id: switches
        name: Binary switches
        service: { alias: ZW }
        addresses: ["5", "6", "7"]
        interval: 15 s
        deprioritizeOnUpdate: true
        probes:
          - id: switch
            name: Switch state
            history: true       # false excludes this probe from the log
            request:
              commandClass: 0x25   # Switch Binary
              command: 0x02        # Get
            responses:
              - commandClass: 0x25
                command: 0x03      # Report
              - commandClass: 0x20
                command: 0x03      # Basic Report fallback
            updates:
              - commandClass: 0x25
                command: 0x01      # Set
              - commandClass: 0x20
                command: 0x01      # Basic Set
```

Fields:

- `targets[].addresses`: protocol-native addresses. Z-Wave uses decimal node IDs
  `1..232`.
- `targets[].interval`: minimum spacing between node poll attempts in this
  target. A target with N polling nodes refreshes each node about every
  N × interval. Required when a probe has a request.
- `targets[].deprioritizeOnUpdate`: when true, a matching optimistic update
  moves the node to the end of the target's poll queue. The update does not
  finish an active poll or count as a device report. Default false.
- `probes[].request`: optional Get. Omit it for a listen-only probe. A target
  with no request probes is never polled.
- `probes[].responses`: expected reports. Any matching entry can answer a poll,
  and the same list is used for listen-only reports. At least one response is
  required when a request is present, so every poll can complete or time out.
- `probes[].updates`: outgoing commands that update the state as `optimistic`
  once they reach the successful `Outgoing` message state.
- `probes[].history`: optional boolean, default `true`. Set `false` to keep
  updating latest values and events while excluding the probe from the
  collector's `.hseg` log. Owner `history.maxRows: 0` or `history.maxSize: 0`
  disables all logging regardless of probe flags while still persisting the
  latest snapshot. The UI shows this as **Save to history log**.
- `endpoint`: optional Z-Wave Multi Channel destination/source endpoint.
- `params`: optional encoded command parameters. API/YAML uses Base64; the UI
  edits hex. Empty parameters match any value; without a `mask`, the bytes are
  matched as a prefix.
- `mask`: optional update-only byte and bit mask for `params`. Bits set in the
  mask are compared; zero bits are ignored. The UI builds it from per-field
  checkboxes, so a Meter update can match meter type/scale while ignoring the
  reading. Omit it to match the whole `params` prefix; a non-empty mask must
  select at least one bit.

### Matching outgoing updates

`params` is the Z-Wave command data after the command-class and command bytes.
It is not the full serial frame; full raw message bytes use `payload` elsewhere
in the API. `mask` applies to those command-data bytes.

- **SendData** — the frame's target node must equal the runtime point address;
  command class and command must match; `params` is compared with `mask`.
- **SendDataMulti** — the runtime point node must be in the frame's node list;
  the encapsulated command class, command, and masked command data must match.
- **Multi Channel** — the endpoint must match; the command class and command are
  read from inside the encapsulation, and `mask` applies to the command data
  after them.

The mask only affects matching. The recorded optimistic value is still the full
outgoing message payload.

The scheduler polls one node attempt per service at a time. Services poll
independently, so a slow controller does not hold up another controller. Each
target keeps an ordered queue of its polling nodes, initially in `addresses`
order. One node is polled per target interval. When a node's turn starts it
moves to the end of the queue, regardless of response, timeout, or send failure.
If an attempt runs longer than the interval, the next node runs late; requests
never overlap or get skipped.

Z-Wave polls use `ACK | AUTO_ROUTE` (`0x05`) transmit options. Explorer fallback
is intentionally not used because explore frames are broadcast-like and can
overload a busy controller. State polls route through the same service path and
generate a random callback ID in `0xE0..=0xEF` for each probe; the frame is sent
unchanged. User/task SendData frames keep their concrete callback ID from the
message builder or stored task payload (initial random IDs use `0x01..=0xDF`);
the service sends them and their checksums unchanged. Callback ID `0` is allowed
and disables completion reporting, so the service does not wait for a callback
on that transaction. All SendData frames share one service-level transaction
gate, so only one SendData transaction is active per controller.

Each probe frame waits for its matching `ZW_SEND_DATA` callback before the next
outgoing frame is written. A synchronous response with `retVal` `0` fails the
attempt immediately. The callback is the controller's transmit-complete signal,
not a device state report. If the callback does not arrive within the Z-Wave
service `sendDataTimeout`, the service sends `ZW_SEND_DATA_ABORT` and waits for
the abort callback. The whole node attempt no longer uses a separate
state-engine deadline.

Reports are asynchronous after that. A sent point remains in flight until its
report arrives or the non-blocking report window (`responseTimeout` from the
SendData attempt end) expires. A point is never polled again while its previous report
window is open; other points and nodes can continue. A report inside the window
is `polled`; a late report is `unsolicited`. A manual poll waits for the open
window too, but it bypasses node/point backoff.

A slow-but-successful attempt adds a capped delay to its target:

```text
penalty = min(attempt_duration, target.interval)
next slot = max(attempt_start + interval, attempt_end + penalty)
```

Controller-level failures (`Not idle`, abort failure, serial/link failure, and
an unresponsive controller) open an exponentially backed-off per-service
circuit. Node-specific failures (`No ACK`, `No route`, `Fail`, total report
silence) back off that node or point only and do not pause other targets. Backoff
is capped by `maxBackoff`.

`stateEngine` in `config.yaml` controls the service floor, response wait, and
backoff cap:

```yaml
stateEngine:
  minPollInterval: 3 s
  responseTimeout: 5 s
  maxBackoff: 5 min
```

`minPollInterval` is the minimum spacing between node poll attempts on one
service, across all targets, measured from attempt end. `responseTimeout` is the
non-blocking application report window after a SendData attempt. The controller
transmit timeout is the Z-Wave service's `sendDataTimeout` (default 15 s), and
`controllerRecovery` (default true) enables automatic reset/port-reopen
recovery. `maxBackoff` defaults to 5 minutes; its effective minimum is
`2 × responseTimeout`, and lower configured values are clamped with a warning.

## UI

The **States** tab has two sub-tabs, **Collectors** and **Latest**. Each
collector also has its own full-page **History log** view:

- **Collectors** — a table with keyboard selection, collector status, and
  Edit/Latest/History log/Poll/Delete actions that stay visible in the default layout.
  The **History log** action opens that collector's history log page; it is not a combined
  all-states view.
  The full-page editor uses typed command
  class/command pickers, known-node dropdowns, duration and size controls, and
  grouped target/probe cards. **Copy probes…** appends every probe from another
  saved collector target, generating unique names and IDs; existing probes are
  kept. Unsaved edits in another open editor are not visible as copy sources.
  Each probe has a **Save to history log** checkbox (default enabled); it is
  disabled with a note when collector history log is disabled, because the collector
  switch overrides probe flags and no `.hseg` records are written in that
  state (latest values, events, and `latest.bin` still update).
  Probes can add **Optimistic updates**: choose the command to observe, then
  tick individual fields from the compiled Z-Wave field layout.
  No ticks means any value; selected packed fields and combined fields such as
  Meter scale are matched at bit level. Commands without a field layout fall
  back to an exact byte prefix. Saving an existing collector keeps the editor
  open; creating a new collector returns to the list.
- **Latest** — one row per runtime probe (a target address plus a probe
  definition), including Thing-owned `things/<id>` collectors. A **Show** filter
  selects **All**, **States only**, or **Things only**, and a searchable
  **Collector** filter (choices filtered to the active Show choice) narrows the
  table to one user collector or one Thing. The any-option label follows the
  Show choice (**All collectors**, **All states**, **All things**), and Things
  are labelled with their title/location and ID (`Thing: <title> (<location>) ·
  <id>` or `Thing: <id>`). Changing either filter clears the selected row and
  context pane and refreshes; a filtered view shows `X of Y probes · E errors`
  and an empty result displays `No matching state values`. The Age column uses
  compact units such as `13h 3m` or `1d 7h`. The Action column is visible in the
  default layout, and the table scrolls horizontally when the window is too
  narrow for all columns. The row **Poll** action queues an immediate poll for
  that exact state/target/probe/device point, not for the whole collector.
  Thing-owned points poll through `things.poll`; `states.poll` remains for user
  collectors. While the view is open it refreshes silently once per second so
  age and next-poll estimates stay current. Selecting a row opens a resizable
  context pane with the same Summary, Hex, Parsed, and JSON views as Messages.
  The pane shows the state record ID and the linked message ID separately. In
  the Latest pane the record ID opens the record in the state history log; in
  the history log pane it is plain text because the pane is already showing that
  record. The message ID opens the message in the Messages list.
- **History log** — opened from a collector row and scoped to that collector. The page
  has a keyboard-selectable table of saved records. The device filter accepts
  multiple addresses, and there are source and fixed time-window filters.
  Records load in offset windows around the visible row in both directions, and
  the same context pane is available. The default window is the last 24 hours;
  All time is available. The Back button returns to the collector list, and
  clicking the selected row again clears it. **Purge history log** deletes the
  collector's saved records after confirmation.

## API

```text
states.list        definitions
states.get         one definition
states.add
states.update
states.remove
states.status      runtime state without log rows
states.latest      fast current values from memory
states.log         paged record history
states.findRecord  locate one record for exact navigation
states.poll        queue an immediate refresh for user collectors
states.purgeLog
```

Thing-owned points are polled through `things.poll`; `states.poll` remains for
user collectors.

`states.latest` is the fast read path. It returns `states`, `services`, and
`probes` tables plus a `points` array with one entry per runtime point, and never
reads the log files. It accepts multiple `stateIds` plus `targetIds`, `probeIds`,
`devices`, and `sources` filters. Each collector also persists a CRC-protected
`latest.bin` snapshot; startup restores values from `latest.bin` only and never
scans `.hseg` logs. Each point indexes a probe and carries the
latest record fields (`time`, `source`, `messageId`, `payload`), plus `nextPoll`
and `lastError`. There is no `now`, `ageSeconds`, or `intervalSeconds`; compute
age from `time`.

`states.get` returns the stored definition. `states.status` reports runtime state
(`probes`, `errorCount`, `lastObserved`, `nextPoll`) without log rows, and
`nextPoll` includes the point's open report window, node/point backoff, and the
service circuit cooldown.

`source` is a numeric code:

- `0` (`polled`) — a response received while the point had an outstanding report
  window;
- `1` (`unsolicited`) — a listen-only report, or a report received after that
  window expired;
- `2` (`optimistic`) — a successful outgoing command matched by
  `probes[].updates`.

Optimistic values are assumptions. A later report replaces them.

`states.log` requires one `stateId` (a user collector ID or a Thing-owned
`things/<thing-id>` collector) and supports `targetIds`, `probeIds`, `devices`,
`sources`, `from`, `until`, `order`, `offset`, `limit`, and a raw `payload`
expression. It returns `states`, `services`, and `probes` tables plus compact
`{i,t,p,d,s,m?,b}` records, the matching `total`, and an optional `invalid`
filter report. There is no `next` cursor; `offset` selects the window. Unknown
`stateId` returns a `{id, valid:false}` state row with empty results.
`states.findRecord` takes one record UUID plus the same single-`stateId` filters
and returns the same tables plus `record`, `index`, and `total`, or just `total`
when the record is not found. `states.status` also accepts `things/<thing-id>`
IDs; `states.poll` remains for user collectors, while Thing property points use
`things.poll`.

State records are raw frames. Applications parse the payload locally. The UI
can render a decoded summary for display without changing the stored bytes.

## Events

Topic: `states`.

- `events.stateRecordNew` — a new raw record.
- `events.stateTrimmed` — old records for a state were removed by retention.

## Limitations

- Z-Wave only for now. ZigBee state targets are rejected.
- No Z-Wave S0/S2 security, secure inclusion, or decryption.
- No CRC16 or Security/S2 encapsulation matching.
- No Z-Wave Long Range polling (node IDs above 232).
- No broadcast optimistic updates.
- Multiple collectors may poll the same node; requests are not deduplicated yet.
- State values remain raw bytes; parsing is a client concern (Thing collectors decode them into typed values).
- Latest snapshots restore values, not messages; a retained `.hseg` does not backfill latest on startup.
