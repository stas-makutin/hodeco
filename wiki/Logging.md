# Logging

hodeco writes two kinds of records for different questions:

| File | Answers |
| --- | --- |
| `hodeco.log` | What did the service do? Startup, configuration, HTTP, serial, and errors. |
| `messages/*.hseg` | What did devices say? Segmented frame history that powers message views. |

They have separate retention and rotation settings.

## Which log to check?

| Symptom | Start with |
| --- | --- |
| Process will not start | `hodeco.log`, then stdout/stderr or Windows Event Log if the log file never opened. |
| HTTP server not listening | `hodeco.log` for bind address and bind errors. |
| Controller will not connect | `hodeco.log` for serial open error; check port and permissions. |
| Frames missing or decode oddly | Messages view, then message history directory. |
| Task did not run or failed | Runs view or `tasks.getRun`; `hodeco.log` may show spawn/config errors. |
| History disappeared after restart | [Persistence](Persistence) — each history kind has different rules. |

## Operational log

```yaml
log:
  dir: /var/log/hodeco
  file: hodeco.log
  dirMode: "0755"
  fileMode: "0644"
  maxSize: 100 MiB
  maxAge: 1 d
  backups: 5
  backupDays: 14
  archive: zip        # zip (default) or none
```

- `maxSize: 0` or `maxAge: 0 s` disables that rotation trigger.
- Rotation runs only when retention is configured.
- `archive: zip` compresses rotated files; `archive: none` keeps plain rotated files.
- Packages install `dirMode: "0750"` and `fileMode: "0640"`. The values above are built-in defaults.

- Log records queue to a background task whose I/O, rotation, and archiving use the blocking pool, so they do not block request or serial tasks.
- The queue is bounded; if the writer cannot keep up, new records are dropped instead of stalling the gateway.
- Message-history appends/flushes, task/state-history reads/writes, and config write-back also run on the blocking pool.
- Start/stop/restart waits at most 5 seconds for the writer.

File lines use a single-letter level and one space before the message:

```text
2026-01-01 12:00:00.000 I http server listening
2026-01-01 12:00:01.000 W service retry scheduled
```

Levels: `E` error, `W` warning, `I` info, `D` debug, `T` trace.

`RUST_LOG` selects how much is logged. It accepts comma-separated bare levels and `target=level` directives where target is a crate/module prefix:

```text
RUST_LOG=debug
RUST_LOG=warn,hodeco=debug
RUST_LOG=off,hodeco::http::ws=debug
```

Last matching directive wins; `off` disables a target or global default. Without `RUST_LOG` or with an unparsable value, everything logs at `info`. The filter is re-read on every start and soft restart.

stdout/stderr and the Windows Event Log are reserved for initialization and fatal process failures. Linux does not use logrotate or stdout redirection for the application log.

## History storage overview

Message, task, state, and Thing history use the `history` section:

```yaml
history:
  flushInterval: 30 s
  fileMode: "0640"
  onCorrupt: ignore  # ignore or fail
  messages:
    dir: /var/lib/hodeco/messages
    memorySize: 10 MiB
    historySize: 10 MiB
    segmentSize: 4 MiB
    pendingTimeout: 5 min
  tasks:
    dir: /var/lib/hodeco/tasks
    segmentSize: 1 MiB
  states:
    dir: /var/lib/hodeco/states
    segmentSize: 1 MiB
  things:
    dir: /var/lib/hodeco/things
    segmentSize: 1 MiB
```

- `messages.memorySize` bounds the live in-memory store.
- `messages.historySize` bounds retained on-disk segments.
- `flushInterval` controls periodic `sync_data`; records are visible as soon as written.
- `onCorrupt` skips/truncates corrupt data (`ignore`) or fails startup (`fail`).

Keep the four history directories to preserve history and latest snapshots across upgrades or moves. Layout, retention, snapshots, and crash behavior are in [Persistence](Persistence).

## Service logs

- **Windows service:** operational logs go to the configured log file; Event Log records startup/configuration failures and log-writer errors.
- **systemd:** initialization and fatal messages go to stdout/stderr (forwarded to the journal); operational events go to the application log file.

```sh
journalctl -u hodeco
```

The systemd unit uses `LogsDirectory=hodeco` and `StateDirectory=hodeco`, creating `/var/log/hodeco` and `/var/lib/hodeco` with service-user ownership.

## Related pages

- [Configuration](Configuration#operational-log-log) — full `log` and `history` sections.
- [Persistence](Persistence) — history layout, retention, snapshots.
- [Things](Things#runtime-and-storage) — Thing collectors and property logs.
- [Releases](Releases) — package layout and service management.
