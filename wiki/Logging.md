# Logging

hodeco writes two different things, for two different questions:

| File | Question it answers |
| --- | --- |
| `hodeco.log` | What did the service do? Startup, configuration, HTTP, serial, and error events. |
| `messages/*.hseg` | What did the devices say? The segmented frame history (with `.hidx` row checkpoints) that powers the message views. |

They have separate retention and rotation settings because they grow at very
different rates. If you are troubleshooting, start with the table below.

## Which log should I look at?

| Symptom | Start with |
| --- | --- |
| The process will not start | `hodeco.log`, then stdout/stderr or the Event Log if the log file was never opened. |
| The HTTP server is not listening | `hodeco.log` for the bind address and bind errors. |
| A controller will not connect | `hodeco.log` for the serial open error, then check the port and permissions. |
| Frames are missing or decode oddly | The Messages view first, then the message history directory for persistence issues. |
| A task did not run or failed | The Runs view or `tasks.getRun`; `hodeco.log` may show spawn or configuration errors. |
| History disappeared after a restart | [Persistence](Persistence) — message, task, state, and Thing history have different rules. |

## Operational log

Operational logs go to the configured rotating file. The `log` section controls
size and age limits, backup retention, and ZIP archiving:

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
- Rotation is enabled only when retention is configured as well.
- `archive: zip` compresses rotated files and is the default; set `archive: none`
  to keep plain rotated files.
- The `.deb` and `.rpm` packages install a stricter `config.yaml` with
  `dirMode: "0750"` and `fileMode: "0640"`. The values above are the built-in
  defaults used when no config file overrides them.

Log records are queued to a background Tokio task whose file I/O, rotation, and
archiving use the blocking pool, so they never block request or serial tasks.
The queue is bounded: if the writer cannot keep up, new records are dropped
rather than stalling the gateway. Message-history appends, flushes,
task/state-history reads and writes, and configuration write-back run on the
blocking pool too. Starting, stopping, or restarting waits at most five seconds
for the writer; a stuck filesystem cannot hold the service lifecycle.

File log lines use a single-letter level and one space before the message:

```text
2026-01-01 12:00:00.000 I http server listening
2026-01-01 12:00:01.000 W service retry scheduled
```

Levels are `E` (error), `W` (warning), `I` (info), `D` (debug), and `T`
(trace; accepted by the filter, but nothing emits trace records yet).

The `RUST_LOG` environment variable selects how much is logged. It accepts a
comma-separated list of bare levels and `target=level` directives, where a
target is a crate or module path prefix such as `hodeco` or
`hodeco::services::zwave`. Examples:

```text
RUST_LOG=debug                # everything at debug or above
RUST_LOG=warn,hodeco=debug    # warn globally, more detail from hodeco
RUST_LOG=off,hodeco::http::ws=debug # debug only the WebSocket module
```

When several directives match a module, the last one wins; `off` disables a
target or the global default. Without `RUST_LOG`, or with an unparsable value,
everything logs at `info`. The filter is re-read on every start and soft
restart.

stdout/stderr and the Windows Event Log are reserved for initialization and
fatal process failures. Linux does not use logrotate or stdout redirection for
the application log.

## History storage

Message, task, state, and Thing history are covered by the `history` section:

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
- `messages.historySize` bounds the retained on-disk segments.
- `flushInterval` controls periodic `sync_data`; records are visible as soon as
  they are written.
- `onCorrupt` decides whether corrupt segments are skipped/truncated or treated
  as a startup failure.

The message, task, state, and Thing history directories are the ones to keep if
you want history and latest snapshots after an upgrade or a move. See [Persistence](Persistence) for the
segment layout, retention, and crash behavior. The old `messageLog` and
`taskLog` sections and their `messages.log` / `*.tlog` files are not read.

## Service logs

When running as a Windows service, operational logs go to the configured log
file and the Event Log is used for startup/configuration failures and log-writer
errors.

When running under systemd, initialization and fatal messages go to
stdout/stderr, which systemd forwards to the journal; operational events still go
to the application log file.

```sh
journalctl -u hodeco
```

The systemd unit uses `LogsDirectory=hodeco` and `StateDirectory=hodeco`, so
`/var/log/hodeco` and `/var/lib/hodeco` are created with the service user's
ownership when the service starts.

## Related pages

- [Configuration](Configuration) — the full `log` and `history` sections.
- [Persistence](Persistence) — message, task, state, and Thing history on disk.
- [Things](Things) — Thing collectors and their optional property logs.
- [Releases](Releases) — package layout and service management.
