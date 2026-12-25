# Persistence

hodeco stores message, task, state, and Thing data on disk without an external database. All four history kinds share one segmented `.hseg` format; the operational log is in [Logging](Logging).

| History | Location | Answers | Survives restart? |
| --- | --- | --- | --- |
| Message history | `history.messages.dir` | What did devices say? | Yes; finalized messages only. |
| Task history | `history.tasks.dir/<task-id>/` | What did automation do? | Yes, when enabled per task. |
| State history | `history.states.dir/<state-id>/` | What did collectors observe? | Yes; enabled by default (`maxRows: 0` disables log). |
| Thing history | `history.things.dir/<thing-id>/latest.bin` | What are latest Thing values? | Yes, restored from `latest.bin`. |
| Thing log | `history.things.dir/<thing-id>/*.hseg` | Which history-enabled Thing properties changed? | Yes, opt-in per property. |
| Operational log | `hodeco.log` | What did gateway do? | Yes, subject to rotation. |

## Storage layout

```text
<history.messages.dir>/
  00000001.hseg
  00000001.hidx
  00000002.hseg
  00000002.hidx
  ...

<history.tasks.dir>/<task-id>/
  00000001.hseg
  ...

<history.states.dir>/<state-id>/
  latest.bin
  00000001.hseg
  ...

<history.things.dir>/<thing-id>/
  latest.bin
  00000001.hseg
  ...
```

- Segment numbers are decimal, zero-padded to 8 digits. The highest is the active segment; older sealed segments are immutable.
- Each `.hseg` has a 14-byte header, length/CRC-32 framed records, and a footer on sealed segments, with a kind byte in the header.
- Message segments have an optional `.hidx` sidecar with sparse row checkpoints every 256 records. It is a derived cache; missing, stale, or corrupt sidecars are rebuilt by scanning frames.
- Task and state/Thing segments scan records in order and create no sidecars.
- Missing `.hseg` segments are created on demand.

Defaults: 10 MiB message history, 10 MiB hot memory store, 4 MiB message segment target, 1 MiB segment target for task/state/Thing history. Full settings: [Configuration → History](Configuration#history-history).

## Message history

- One immutable record is stored when a message reaches a terminal state: `Incoming`, `Outgoing`, `OutgoingFailed`, `OutgoingRejected`, or `OutgoingTimedOut`.
- `OutgoingPending` messages stay in a small in-memory map. They are recorded when terminal, when exceeding `history.messages.pendingTimeout` (as timed out), or on clean shutdown.
- Pending messages receive their final timestamp on terminal transition. The store assigns strictly increasing timestamps seeded from the retained tail, so append order equals timestamp order.
- The live `MessageStore` is bounded by `history.messages.memorySize` and starts empty each run.
- On-disk history is bounded by `history.messages.historySize`. Oldest sealed segments are deleted when exceeded; the active segment is never removed and may temporarily exceed the cap alone.
- After retention, clients receive `events.messageTrimmed` with `before` and new `storeTotal`.
- `messages.list` reads retained history and merges pending plus unwritten live-store rows, deduplicating by ID.
- Unfiltered windows use `.hidx`; filtered queries build a compact active-filter bitset, discarded on filter change or retention and rebuilt on demand.
- `messages.find` uses the same bitset and applies time bounds by binary search.
- `messages.get` checks hot store and pending map first, then history. Trimmed messages return `messageNotFound`.
- Store events use a lossless bounded queue between services and gateway. If history writes fall behind, serial reads pause rather than silently dropping history, task triggers, or state records.

## Task history

- Opt-in per task. Each task with history enabled owns `<history.tasks.dir>/<task-id>/`; limits come from `history.maxSize` and `history.maxRows`.
- The task editor starts at 200 rows / 100 KiB when enabling history.
- Stored runs include trigger metadata/payload, executed actions, selector result, started next tasks, chain info, and error. Only executed actions are stored.
- Run rows use monotonically increasing `time` for paging.
- A completed run is encoded once; the same bytes feed the in-memory run feed and history partition.
- `tasks.history` reads only the compact `RUN_CORE` summary block; `tasks.getRun` decodes the full record after finding the run ID.
- Retention deletes oldest sealed segments while a task exceeds limits and rewrites the boundary segment so limits are exact.
- `tasks.purgeHistory` deletes the partition, removes feed rows, resets counters, and clears cached last-run summary.
- Deleting a task removes its partition. Directories for removed tasks are deleted at startup with a warning. Purging one task does not block others.

## State history

- Each state collector owns `<history.states.dir>/<state-id>/`; retention uses `history.maxRows` and `history.maxSize` in the definition.
- Default: 10,000 rows / 10 MiB. `maxRows: 0` or `maxSize: 0` disables `.hseg` logging while latest values and `latest.bin` still update.
- A state record stores raw response/outgoing frame bytes, source (`polled`, `unsolicited`, `optimistic`), target, probe, device, service, and linked message ID.
- Records append after matching and are independent of message retention.
- Retention uses a low-water mark: oldest rows are pruned after exceeding limits, and clients receive `events.stateTrimmed`.
- `states.log` pages records; `states.latest` serves latest values from memory without reading files.
- `states.purgeLog` deletes the state partition, clears latest cache, and purges runtime values.
- Deleting a state removes its partition; orphan state directories are removed at startup.

## Thing history and latest snapshots

- Each valid Thing owns generated state collector `things/<thing-id>` under `history.things.dir/<thing-id>/`.
- Contains `latest.bin` once values exist and `.hseg` logs only when a property sets `history: true`. State/Thing logs create no `.hidx`.
- Thing property logging is opt-in (default `false`); user state probe logging defaults `true`.
- All properties update `latest.bin` and live `thingPropertyChanged` events even when logging is disabled.
- Thing limits default to 10 MiB / 10,000 rows when any property enables history. Zero limits with a history property are rejected for Things; user collectors may use zero to disable all logging.
- `latest.bin`: magic `HLAT`, version `1`, record count, records sorted by `(target_id, probe_id, device)`, trailing CRC32. Writes use `latest.tmp-<uuid>` in same directory, flush, and atomic replace. Leftover temp files are cleaned at startup. Snapshots do not count toward log limits.
- Startup loads `latest.bin` from `history.states.dir` and `history.things.dir`, seeding latest values without notifications.
- For collectors that compiled points, only matching records are kept. A configured collector with no compiled points (for example unresolved service at startup) keeps its snapshot so values revive when the service returns.
- `.hseg` logs are never scanned to reconstruct latest on startup.
- Corrupt snapshots follow `history.onCorrupt`: `ignore` warns, starts empty, overwrites on next save; `fail` stops startup.
- Dirty collectors are persisted in background batches, at most one rewrite per collector per 500 ms, plus flush on graceful shutdown or in-process restart. Hard crashes may lose up to that window; previous atomic snapshot stays valid.
- Removing a Thing deletes its directory. Startup orphan cleanup removes `<things dir>/<id>/` only when no valid or invalid Thing with that ID exists. Unresolved/invalid Things keep snapshots until resolved.

## Backups, resets, and moves

- **Back up:** `config.yaml`, the six catalogs, and `messages/`, `tasks/`, `states/`, `things/` (plus `log/` if needed).
- **Reset message history:** stop hodeco, delete the message history directory, start again.
- **Reset one task's history:** use `tasks.purgeHistory` instead of deleting files while running.
- **Reset one Thing log:** use `things.purgeLog` to keep `latest.bin`.
- **Move machine:** keep config, catalogs, and history directories; update absolute paths.

Exact paths are in [Configuration → Where files live](Configuration#where-files-live).

## Crash behavior

- Records are written to the file immediately; `flushInterval` controls `sync_data`, not visibility.
- On clean shutdown or soft restart, pending messages are recorded as timed out and active segments are synced.
- Task history writes each completed run before the run task finishes.
- State/Thing records append after latest cache update; per-probe history flags filter logging at record time. Latest snapshots write asynchronously in coalesced batches.
- A partial trailing frame is discarded on next open; valid prefix remains readable.
- `history.onCorrupt: ignore` skips corrupt sealed segments, truncates torn active tails, and ignores corrupt `latest.bin`. `fail` refuses startup on any of them.

## Related pages

- [Logging](Logging) — operational log and rotation.
- [Configuration](Configuration#history-history) — `history` fields and defaults.
- [Tasks](Tasks#runs-feed-and-history) — enabling per-task history and reading runs.
- [Things](Things#runtime-and-storage) — Thing history and snapshots.
- [States](States) — collector limits and retention.
- [Releases](Releases) — upgrades.
