# Persistence

hodeco writes three different kinds of history to disk. None of them needs an
external database. Message and task history share one segmented `.hseg` format;
the operational log is covered in [Logging](Logging).

| History | Location | What it answers | Survives restart? |
| --- | --- | --- | --- |
| Message history | `history.messages.dir` | What did the devices say? | Yes; finalized messages only. |
| Task history | `history.tasks.dir/<task-id>/` | What did my automation do? | Yes, when enabled per task. |
| Operational log | `hodeco.log` | What did the gateway do? | Yes, subject to rotation. |

## Storage layout

```text
<history.messages.dir>/
  00000001.hseg
  00000002.hseg
  ...

<history.tasks.dir>/
  <task-id>/
    00000001.hseg
    00000002.hseg
    ...
```

Segment numbers are decimal and zero-padded to eight digits. The
highest-numbered segment is the active segment; older sealed segments are
immutable. Each `.hseg` file has a 14-byte header, length/CRC-32 framed records,
and a footer on sealed segments. Message and task history use the same format
with a kind byte in the header.

The defaults are 10 MiB of message history with a 10 MiB hot in-memory store, a
4 MiB message segment target, and a 1 MiB task segment target. See
[Configuration](Configuration) for the full `history` section.

## Message history

Message history stores one immutable record when a message reaches a terminal
state: `Incoming`, `Outgoing`, `OutgoingFailed`, `OutgoingRejected`, or
`OutgoingTimedOut`. An `OutgoingPending` message is kept in a small in-memory map
instead of being written. It is recorded when it becomes terminal, when it
exceeds `history.messages.pendingTimeout` (recorded as timed out), or when the
runtime shuts down cleanly.

The live `MessageStore` is bounded by `history.messages.memorySize` and starts
empty on each run. On-disk history is bounded by `history.messages.historySize`.
When it grows above the limit, the oldest sealed segments are deleted; the active
segment is never removed. A single oversized active segment may exceed the cap
temporarily.

After retention runs, connected clients receive `events.messageTrimmed` with
the oldest retained message time and the new `storeTotal`. The UI drops local
rows older than that time. Hot-store eviction no longer emits
`events.messageDropped`; the notification remains defined for compatibility.

`messages.list` reads the retained history and merges pending outgoing and
live-store messages that are not written yet. `messages.get` checks the hot
store and pending map first, then scans history. A message that has been trimmed
returns `messageNotFound`.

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
`storeTotals` reports the retained rows and bytes per task.

The separate in-memory run feed is volatile and is not part of persistent task
history. The History view can merge recent feed rows with `tasks.history` and
`includeFeed: true`; those rows disappear on restart unless the task writes them
to history. See [Tasks](Tasks) for the feed/history split and how to enable
history.

`tasks.purgeHistory` deletes the task's partition, removes that task's feed
rows, resets the in-memory counters, and clears the cached last-run summary.
Deleting a task removes its partition. Directories for tasks that no longer
exist are removed at startup with a warning.

## Migration and old files

`history` replaces the old `messageLog` and `taskLog` sections. There is no data
migration: old `messages.log` and `*.tlog` files are left untouched and are never
read. Configure the new directories and keep the old files for reference or
delete them manually after you no longer need them.

## Backups, upgrades, and resets

- **Back up** the five YAML files and both history directories if you want to
  preserve configuration and history.
- **Reset message history**: stop hodeco, delete the message history directory,
  and start again.
- **Reset one task's history**: use `tasks.purgeHistory` rather than deleting a
  file while the gateway is running.
- **Move to another machine**: keep `config.yaml` and the four catalogs, and
  update any absolute paths. Keep the history directories if you want the old
  history.

The exact file paths are in the [Configuration](Configuration) defaults table.

## Crash behavior

- Records are written to the file immediately; `flushInterval` controls
  `sync_data`, not visibility.
- On a clean shutdown or soft restart, pending messages are recorded as timed
  out and active segments are synced.
- Task history writes each completed run before the run task finishes.
- A partial trailing frame is discarded on the next open; the valid prefix
  remains readable.
- `history.onCorrupt: ignore` skips corrupt sealed segments and truncates a torn
  active tail. `fail` refuses startup.

## Related pages

- [Logging](Logging) — the operational log and rotation.
- [Configuration](Configuration) — the `history` section and defaults.
- [Tasks](Tasks) — enabling per-task history and reading runs.
- [Releases](Releases) — upgrades and package upgrades.
