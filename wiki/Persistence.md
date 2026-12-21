# Persistence

hodeco writes message, task, state, and Thing data to disk. None of it needs an
external database. Message, task, state, and Thing history share one segmented `.hseg`
format; the operational log is covered in [Logging](Logging).

| History | Location | What it answers | Survives restart? |
| --- | --- | --- | --- |
| Message history | `history.messages.dir` | What did the devices say? | Yes; finalized messages only. |
| Task history | `history.tasks.dir/<task-id>/` | What did my automation do? | Yes, when enabled per task. |
| State history | `history.states.dir/<state-id>/` | What values did state collectors observe? | Yes; enabled by default (`maxRows: 0` disables the log). |
| Thing history | `history.things.dir/<thing-id>/latest.bin` | What are the latest Thing values? | Yes, restored from `latest.bin`. |
| Thing log | `history.things.dir/<thing-id>/*.hseg` | Which history-enabled Thing properties changed? | Yes, opt-in per property (`history: true`). |
| Operational log | `hodeco.log` | What did the gateway do? | Yes, subject to rotation. |

## Storage layout

```text
<history.messages.dir>/
  00000001.hseg
  00000001.hidx
  00000002.hseg
  00000002.hidx
  ...

<history.tasks.dir>/
  <task-id>/
    00000001.hseg
    00000002.hseg
    ...

<history.states.dir>/
  <state-id>/
    latest.bin
    00000001.hseg
    00000002.hseg
    ...

<history.things.dir>/
  <thing-id>/
    latest.bin
    00000001.hseg
    00000002.hseg
    ...
```

Segment numbers are decimal and zero-padded to eight digits. The
highest-numbered segment is the active segment; older sealed segments are
immutable. Each `.hseg` file has a 14-byte header, length/CRC-32 framed records,
and a footer on sealed segments. Message, task, state, and Thing history use the
same format with a kind byte in the header.

Each message segment has an optional `.hidx` sidecar with sparse row checkpoints
(every 256 records). It is a derived cache: if a sidecar is missing, stale, or
corrupt, hodeco rebuilds it by scanning the segment frames. Task and state/Thing
history scan records in order and do not use sidecars. A missing `.hseg`
segment is created on demand; no manual setup is required.

State and Thing collectors store a binary `latest.bin` snapshot (HLAT v1,
CRC32-protected, atomically replaced) beside their `.hseg` logs. Startup restores
latest values from `latest.bin` rather than scanning logs; per-probe history
flags exclude individual probes or Thing properties from `.hseg` logging while
still updating latest values and events. Thing collectors use the public state
ID `things/<thing-id>` and live under the separate `history.things.dir` root.

The defaults are 10 MiB of message history with a 10 MiB hot in-memory store, a
4 MiB message segment target, and a 1 MiB segment target for task, state, and
thing history. See [Configuration](Configuration) for the full `history`
section.

## Message history

Message history stores one immutable record when a message reaches a terminal
state: `Incoming`, `Outgoing`, `OutgoingFailed`, `OutgoingRejected`, or
`OutgoingTimedOut`. An `OutgoingPending` message is kept in a small in-memory map
instead of being written. It is recorded when it becomes terminal, when it
exceeds `history.messages.pendingTimeout` (recorded as timed out), or when the
runtime shuts down cleanly.

A pending message receives its final timestamp when it becomes terminal. The
store assigns strictly increasing timestamps (seeded from the retained history
tail at startup), so history append order is also timestamp order; this lets the
list use the sparse row index directly without a late-record merge.

The live `MessageStore` is bounded by `history.messages.memorySize` and starts
empty on each run. On-disk history is bounded by `history.messages.historySize`.
When it grows above the limit, the oldest sealed segments are deleted; the active
segment is never removed. A single oversized active segment may exceed the cap
temporarily.

After retention runs, connected clients receive `events.messageTrimmed` with
the oldest retained message time and the new `storeTotal`. The UI drops local
rows older than that time.

`messages.list` reads the retained history and merges pending outgoing and
live-store messages that are not written yet. Unfiltered windows use the sparse
row index directly. A filtered list builds a compact in-memory bitset for the
active filter; `select` maps the filtered row offset to the global history row,
and the bitset count is the exact filtered total. The bitset is discarded when
the filter changes or history retention removes rows, and rebuilt on demand.

`messages.find` (Find/F3) uses the same bitset. Time bounds are applied by
binary-searching the selected rows by their timestamps, so the first search of a
new expression scans history once and later Next/Previous searches with the same
expression reuse the bitset. The filter cache keeps a few distinct filters,
including the list filter and the active search expression. A strongly filtered
list or search anchor therefore decodes only the rows it returns.
`messages.get` checks the hot store and pending map first, then scans history. A
message that has been trimmed returns `messageNotFound`.

Store events use a lossless bounded queue between the serial services and the
gateway. If history writes fall behind, serial reads pause rather than silently
dropping message history, task triggers, or state records. WebSocket clients keep
the separate resync-based notification stream described in
[WebSocket](WebSocket).

## Task history

History is opt-in. Each task with history enabled owns a partition directory
under `history.tasks.dir`; the task's `history.maxSize` and `history.maxRows`
control its limits. The task editor starts at 200 rows / 100 KiB when history is
enabled.

Stored runs include trigger metadata and payload, executed actions, selector
result, started next tasks, chain information, and the error. Only executed
actions are stored. Run rows use a monotonically increasing `time` for paging.

A completed run is encoded once; the same bytes feed the in-memory run feed and
the history partition. `tasks.history` reads only the `RUN_CORE` summary block,
so action payloads are not decoded just to build a list page. `tasks.getRun`
reads the full record only after finding a matching run ID.

Retention deletes the oldest sealed segments while a task exceeds `maxRows` or
`maxSize`. If the boundary segment contains too many rows, it is rewritten with
its newest raw frames; the active segment is rotated and trimmed the same way.
`tasks.history` returns compact `tasks`, `triggers`, and `runs` tables; run rows
carry the per-run outcome, action/next counts, and optional error without
duplicating trigger metadata.

The separate in-memory run feed is volatile and is not part of persistent task
history. The History view can merge recent feed rows with `tasks.history` and
`includeFeed: true`; those rows disappear on restart unless the task writes them
to history. See [Tasks](Tasks) for the feed/history split and how to enable
history.

`tasks.purgeHistory` deletes the task's partition, removes that task's feed
rows, resets the in-memory counters, and clears the cached last-run summary.
Deleting a task removes its partition. Directories for tasks that no longer
exist are removed at startup with a warning. A purge only closes and deletes
that task's partition; other tasks can keep writing while it runs.

## State history

Each state collector owns a partition directory under `history.states.dir`.
`history.maxRows` and `history.maxSize` in the state definition control
retention. State history is enabled by default at 10,000 rows / 10 MiB; setting
`maxRows: 0` or `maxSize: 0` disables `.hseg` logging for that state while its
`latest.bin` snapshot and latest values still update.

A state record contains the raw response or outgoing frame, source
(`polled`, `unsolicited`, or `optimistic`), target, probe, device, service, and
the linked message ID. Records are appended after matching and are independent
of message-log retention. `states.log` pages them, and `states.latest` serves
the newest record per point from memory without reading the files.

Retention uses a low-water mark: when a state exceeds its limits, the oldest
portion is pruned and the UI receives `events.stateTrimmed`. `states.purgeLog`
deletes the state partition and clears its latest cache. Deleting a state
removes its partition; orphan state directories are removed at startup.

## Thing history and latest snapshots

Each valid Thing owns a generated state collector with public ID
`things/<thing-id>` stored under `history.things.dir/<thing-id>/` (the fourth
data root, `/var/lib/hodeco/things` on Linux or `./things` portable). The
collector contains `latest.bin` once values exist and `.hseg` log files only
when at least one property sets `history: true` (state/Thing logs create no
`.hidx` sidecars). Property logs are opt-in (default false for Thing properties;
user state probes default `history: true`). All properties still update
`latest.bin` and live `thingPropertyChanged` events even when logging is
disabled. Thing limits default to 10 MiB / 10,000 rows when any
property enables history; `maxRows: 0` or `maxSize: 0` with a history property is
rejected for Things, while user collectors may use zero limits to disable all
logging.

`latest.bin` uses a binary format: magic `HLAT`, version `1`, record count,
records sorted by `(target_id, probe_id, device)` (without per-record length
prefixes), and a trailing CRC32 over the preceding bytes. Writes use
`latest.tmp-<uuid>` in the same directory, flush, and atomically replace
`latest.bin`. Leftover temp files are cleaned at startup. Snapshots do not count
toward log limits. Startup loads `latest.bin` from `history.states.dir` and
`history.things.dir` and seeds in-memory latest values without notifications.
For collectors that compiled points, only records matching those points are
kept; a configured collector with no compiled points (for example one whose
service is unresolved at startup) keeps its snapshot so its values revive when
the service returns. `.hseg` logs are never scanned to reconstruct latest on
startup. Corrupt snapshots follow `history.onCorrupt` (`ignore` warns, starts
empty, and overwrites on the next save; `fail` stops startup).

Dirty collectors are coalesced and persisted in the background (at most one
rewrite per collector per 500 ms, and a flush on graceful shutdown or in-process
restart). Hard crashes may lose up to that window, but the previous atomic
snapshot remains valid. Removing a Thing deletes its directory; startup orphan
cleanup removes `<things dir>/<id>/` only when no Thing with that ID exists in
`things.yaml` (valid or invalid entries count as existing). Unresolved or
invalid Things keep their on-disk snapshots intact until resolved.

## Migration and old files

`history` replaces the old `messageLog` and `taskLog` sections. There is no data
migration: old `messages.log` and `*.tlog` files are left untouched and are never
read. Configure the new directories and keep the old files for reference or
delete them manually after you no longer need them.

hodeco 0.7.x and 0.8.0 write segment format version `4`; 0.6.x wrote version `3`, and
releases up to 0.5.3 wrote version `2`. Older `.hseg` files are not migrated.
With `history.onCorrupt: ignore` they are skipped with a warning and a new
segment is created; with `fail`, startup stops until the old history directories
are removed. Version 4 uses numeric service keys and the TLOG v2 run encoding;
message segments also use `.hidx` sparse row checkpoints, while task and
state/Thing history do not create sidecars.

## Backups, upgrades, and resets

- **Back up** `config.yaml`, the six catalogs, and the history directories if
  you want to preserve configuration and history.
- **Reset message history**: stop hodeco, delete the message history directory,
  and start again.
- **Reset one task's history**: use `tasks.purgeHistory` rather than deleting a
  file while the gateway is running.
- **Move to another machine**: keep `config.yaml` and the six catalogs, and
  update any absolute paths. Keep `messages/`, `tasks/`, `states/`, and
  `things/` if you want the old history and latest values.

The exact file paths are in the [Configuration](Configuration) defaults table.

## Crash behavior

- Records are written to the file immediately; `flushInterval` controls
  `sync_data`, not visibility.
- On a clean shutdown or soft restart, pending messages are recorded as timed
  out and active segments are synced.
- Task history writes each completed run before the run task finishes.
- State/Thing log records append after the state runtime updates the latest
  cache; `record_is_logged` filters per-probe history flags at recording time.
  Latest snapshots are written asynchronously in coalesced batches (see above).
- A partial trailing frame is discarded on the next open; the valid prefix
  remains readable.
- `history.onCorrupt: ignore` skips corrupt sealed segments, truncates a torn
  active tail, and ignores corrupt `latest.bin` snapshots. `fail` refuses
  startup on any of them.

## Related pages

- [Logging](Logging) — the operational log and rotation.
- [Configuration](Configuration) — the `history` section and defaults.
- [Tasks](Tasks) — enabling per-task history and reading runs.
- [Things](Things) — per-Thing history limits, property logs, and latest snapshots.
- [States](States) — per-state history limits and retention.
- [Releases](Releases) — upgrades and package upgrades.
