# Configuration

hodeco reads a core `config.yaml` plus six sibling catalogs:
`services.yaml`, `tasks.yaml`, `schedules.yaml`, `commands.yaml`,
`states.yaml`, and `things.yaml`.

You do not have to create all seven files. With no files at all hodeco starts with
sensible defaults, and the smallest useful setup is a single serial service:

```yaml
# services.yaml
services:
  - alias: ZW
    protocol: zwave
    transport: serial
    entry: /dev/ttyUSB0   # COM4 on Windows
    params:
      baudRate: 115200
```

Everything else can stay implicit until you need it. This page starts with the
files and paths, then walks through the core sections, the catalogs, and the
behavior that is easy to miss.

> **New to the terms?** Read [How hodeco works](Concepts) first. It explains
> what a service, message, task, and schedule are.

## The configuration files

| File | Purpose | Usually edited |
| --- | --- | --- |
| `config.yaml` | Core settings: server, logging, message/task/state/thing history, paths, task-engine and state-engine limits. | Rarely, after the first run. |
| `services.yaml` | One entry per controller. | When adding or moving a controller. |
| `commands.yaml` | External executables that tasks can run. | When adding automation. |
| `schedules.yaml` | Shared timezone/location and reusable schedules. | When adding time-based automation. |
| `tasks.yaml` | Triggers, actions, next rules, and history settings. | When adding automation. |
| `states.yaml` | Background state collectors, target groups, probes, and per-state history. | When building dashboards or state caches. |
| `things.yaml` | Protocol-agnostic Things with typed properties, actions, events, bindings, scopes, and history limits. | When modelling devices for bulk control and integrations. |

The catalogs can also be managed from the UI and the corresponding RPC methods.
`config.yaml` is the only file updated through `config.update`.

When `config.update` writes `config.yaml`, settings that still equal their
built-in defaults are omitted. They stay implicit, so a later release can change
a default without the old value being pinned in the file. `config.get` still
returns the complete effective configuration.

## Where the files live

The configuration file is optional. These are the platform defaults:

| Item | Windows | Linux |
| --- | --- | --- |
| Config | `<exe_dir>\config.yaml` | `/etc/hodeco/config.yaml` |
| Working directory | `<exe_dir>` | `/var/lib/hodeco` |
| Log file | `<working_dir>\log\hodeco.log` | `/var/log/hodeco/hodeco.log` |
| Message history | `<working_dir>\messages` | `/var/lib/hodeco/messages` |
| Task history | `<working_dir>\tasks` | `/var/lib/hodeco/tasks` |
| State history | `<working_dir>\states` | `/var/lib/hodeco/states` |
| Thing history | `<working_dir>\things` | `/var/lib/hodeco/things` |
| Static assets | `<working_dir>\site` | `/usr/share/hodeco/site` |

Relative core paths are resolved after the configured `workingDir` is created
and entered. Catalog paths in `files` are resolved against the directory that
contains `config.yaml`, not against the working directory. This makes it safe to
keep the catalogs next to `config.yaml` even when the working directory is
somewhere else.

Missing catalog files are treated as empty. Unknown fields are rejected, so a
typo fails at startup instead of being silently ignored. There is no migration
from the pre-0.2.0 shape where `services` lived in `config.yaml`.

## Core configuration

This is a complete `config.yaml` with the defaults and the fields most people
change:

```yaml
# config.yaml
workingDir: /var/lib/hodeco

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

httpServer:
  bind: 0.0.0.0
  port: 8180
  maxConnections: 1000  # 0 removes the practical limit
  readTimeout: 5 s
  readHeaderTimeout: 5 s
  writeTimeout: 5 s
  idleTimeout: 2 m
  maxHeaderBytes: 8192
  static:
    dir: /usr/share/hodeco/site
    index: index.html
    spaFallback: true
    precompressed: true

history:
  flushInterval: 30 s    # how often active segments are synced
  fileMode: "0640"
  onCorrupt: ignore      # ignore or fail
  messages:
    dir: /var/lib/hodeco/messages
    memorySize: 10 MiB   # hot in-memory store
    historySize: 10 MiB  # retained on-disk history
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

files:
  services: services.yaml
  tasks: tasks.yaml
  schedules: schedules.yaml
  commands: commands.yaml
  states: states.yaml
  things: things.yaml

taskEngine:
  maxTriggerPayloadSize: 16 KiB   # hard maximum 64 KiB
  maxConcurrentRuns: 32
  maxChainDepth: 16
  maxFanOut: 16
  runFeed:
    maxRows: 1000                 # recent runs kept in memory
    maxSize: 4 MiB                # byte cap; oldest run evicted first

stateEngine:
  minPollInterval: 3 s            # minimum node attempt spacing per service
  responseTimeout: 5 s            # application report window after transmit
  maxBackoff: 5 min               # maximum retry delay for failed nodes/points
```

### Paths and `workingDir`

`workingDir` is where relative core paths start. hodeco creates the directory if
needed and enters it before resolving relative paths. On Windows the default is
the executable directory; on Linux it is `/var/lib/hodeco` for a system install.

If you move data somewhere else, prefer absolute paths for `log.dir`,
`history.messages.dir`, `history.tasks.dir`, `history.states.dir`,
`history.things.dir`, and `httpServer.static.dir`. Keeping everything relative to a portable
`config.yaml` works well for a release archive; see
[Getting Started](Getting-Started).

### Operational log (`log`)

| Field | What it controls |
| --- | --- |
| `dir`, `file` | Where `hodeco.log` is written. |
| `dirMode`, `fileMode` | Unix permission bits for the directory and file. |
| `maxSize` | Rotate when the file reaches this size. |
| `maxAge` | Rotate when the file reaches this age. |
| `backups` | Rotated files kept per day when `backupDays` is set; otherwise the total number of rotated files to keep. |
| `backupDays` | Number of days of rotated history to keep. |
| `archive` | `zip` (default) compresses rotated files; `none` keeps them plain. |

`maxSize: 0` or `maxAge: 0 s` disables that rotation trigger. Rotation is
enabled only when retention is configured as well. The `.deb` and `.rpm`
packages install a stricter `config.yaml` with `dirMode: "0750"` and
`fileMode: "0640"` for the log. The full behavior is covered in
[Logging](Logging).

### HTTP server and the UI (`httpServer`)

| Field | What it controls |
| --- | --- |
| `bind`, `port` | The listening address. The default is `0.0.0.0:8180`, which accepts connections on every IPv4 interface. Set `bind` to `127.0.0.1` for loopback-only access. |
| `maxConnections` | Connection cap; `0` removes the practical limit. |
| `readTimeout`, `readHeaderTimeout`, `writeTimeout`, `idleTimeout` | Request and connection timeouts. |
| `maxHeaderBytes` | Maximum request header size. |
| `static.dir` | Directory containing the built UI (`site/` or `hodeco-ui/dist`). |
| `static.index` | Index file name, normally `index.html`. |
| `static.spaFallback` | Serve the index for extensionless navigation paths. |
| `static.precompressed` | Serve `.br`/`.gz` sidecars when the client accepts them. |

The default bind address is `0.0.0.0`, so the server accepts connections from
other machines on the network. Set `httpServer.bind` to `127.0.0.1` if hodeco
should only be reachable from the local host. There is no authentication or TLS;
if you expose hodeco beyond your LAN, put it behind a reverse proxy that provides
both.

`precompressed: true` serves a matching `.br` or `.gz` sidecar and falls back to
the raw file when the client accepts neither. Regenerate the sidecars after
editing a raw file, because a stale sidecar can shadow a newer raw file.

### History (`history`)

| Field | What it controls |
| --- | --- |
| `flushInterval` | How often active segments are synced to disk. |
| `fileMode` | Unix permission bits for new history segments. |
| `onCorrupt` | `ignore` skips or truncates corrupt segments; `fail` refuses startup. |
| `messages.dir` | Directory for segmented message history. |
| `messages.memorySize` | Size limit of the live in-memory message store. |
| `messages.historySize` | Retained on-disk message history. The oldest sealed segments are deleted above this size. |
| `messages.segmentSize` | Target size of a message segment before a new one starts. |
| `messages.pendingTimeout` | How long an unresolved outgoing message stays pending before it is recorded as timed out. |
| `tasks.dir` | Directory for per-task history partitions. |
| `tasks.segmentSize` | Target size of a task segment before it is rotated. |
| `states.dir` | Directory for per-state collector history partitions and `latest.bin` snapshots. |
| `states.segmentSize` | Target size of a state segment before it is rotated. |
| `things.dir` | Directory for Thing-owned collectors (`<thing-id>/latest.bin` and opt-in `.hseg` logs). |
| `things.segmentSize` | Target size of a Thing log segment before it is rotated. |

History uses one `.hseg` format for messages, tasks, states, and things. Message
segments have a rebuildable `.hidx` sparse row checkpoint sidecar; deleting it
is safe. Task and state/Thing segments do not create sidecars. State and Thing
collectors also persist an atomically replaced `latest.bin` snapshot; per-probe
`history` flags exclude individual probes/properties from `.hseg` logging while
still updating latest values and events. Message history keeps finalized
messages only; outgoing messages are held in memory until they reach a terminal
state, time out, or the runtime shuts down. Per-task `maxRows` and `maxSize` limits
live in `tasks.yaml`; per-state limits live in `states.yaml`; per-Thing limits
live in `things.yaml`. Task history is trimmed exactly; state history prunes
down to a 90% low-water mark after exceeding its limits. See
[Persistence](Persistence).

`history` replaces the old `messageLog` and `taskLog` sections. There is no data
migration: old `messages.log` and `*.tlog` files are left untouched and are never
read. See [Persistence](Persistence) for the layout and retention behavior.

### Catalog paths (`files`)

```yaml
files:
  services: services.yaml
  tasks: tasks.yaml
  schedules: schedules.yaml
  commands: commands.yaml
  states: states.yaml
  things: things.yaml
```

These paths are relative to the directory containing `config.yaml`. You can
point them at a different directory as long as the hodeco service can read and
write them.

Task history directories for tasks that no longer exist are removed at startup.
History is opt-in per task; see [Tasks](Tasks) for `history.maxRows` and
`history.maxSize`.

### Task engine (`taskEngine`)

| Field | What it controls |
| --- | --- |
| `maxTriggerPayloadSize` | Maximum trigger payload; the hard ceiling is 64 KiB. |
| `maxConcurrentRuns` | Global cap on active task runs. |
| `maxChainDepth` | Maximum depth of a next-rule chain. |
| `maxFanOut` | Maximum number of tasks started from one run. |
| `runFeed.maxRows`, `runFeed.maxSize` | Bounds of the volatile recent-runs buffer. |

The run feed is independent of per-task history. It clears on restart and holds
the most recent completed runs from every task. See [Tasks](Tasks) for the
feed/history split.

### State engine (`stateEngine`)

| Field | What it controls |
| --- | --- |
| `minPollInterval` | Minimum spacing between node poll attempts on one service, across all targets. |
| `responseTimeout` | Application report window after a SendData transaction. The controller transmit timeout is configured per Z-Wave service. |
| `maxBackoff` | Maximum retry delay for a failed node or probe. Default `5 min`. The effective value is `max(maxBackoff, 2 × responseTimeout)`; lower values are clamped with a startup warning. |

State collectors poll one node per target interval, rotating the target's address
queue after each attempt. A target with N polling nodes refreshes each node about
every N × interval, but a point is never polled again while its previous report
window is still open. See [States](States) for the callback gate, report windows,
backoff, and circuit breaker behavior. Per-state history limits live in the state
definition rather than in `config.yaml`.

## Service catalog (`services.yaml`)

```yaml
services:
  - alias: ZW
    protocol: zwave
    transport: serial
    entry: /dev/ttyUSB0
    params:
      baudRate: 115200
      openAttemptsInterval: 3 s
      outgoingMaxTTL: 30 s
      sendDataTimeout: 15 s
      controllerRecovery: true
  - alias: ZB
    protocol: zigbee
    transport: serial
    entry: /dev/ttyUSB1
    params:
      baudRate: 57600
      flowControl: none
      openAttemptsInterval: 3 s
      outgoingMaxTTL: 30 s
      ashAckTimeout: 1.6 s
      ashMaxRetries: 5
```

| Field | Meaning |
| --- | --- |
| `alias` | Short name used by the UI, API, task references, and state targets. Keep it stable. |
| `protocol` | `zwave` or `zigbee`. |
| `transport` | `serial` today. |
| `entry` | Serial port. Use a stable by-id path on Linux when possible. |
| `params` | Protocol and transport parameters. The exact set is exposed by `protocols.catalog`. |

The parameters that usually matter:

- `baudRate` — the controller's serial speed. The examples above are common
  defaults, not universal; check the controller's manual.
- `dataBits`, `parity`, `stopBits` — the serial framing, normally `8`, `none`,
  and `1`. Change these only when the controller's manual requires it.
- `openAttemptsInterval` — how often hodeco retries opening the port. Default
  `3 s`; `0 s` uses `100 ms`.
- `outgoingMaxTTL` — how long an outgoing message may wait in the service queue
  before it expires. Default `30 s`; `0 s` disables the TTL. The message
  builder's **Override TTL** changes it for one send without touching the
  service configuration.
- `readTimeout` — bounds the wait for a Z-Wave serial reply. Default `1.6 s`;
  `0 s` also uses the 1.6 s Z-Wave ACK timeout, and lower values are clamped to
  at least 1.6 s. ZigBee uses its ASH timers instead.
- `writeTimeout` — bounds serial writes; default `5 s`, `0 s` disables the
  timeout.
- `sendDataTimeout` (Z-Wave) — how long to wait for a SendData callback before
  sending `ZW_SEND_DATA_ABORT`. Default `15 s`; range 1-60 s.
- `controllerRecovery` (Z-Wave) — attempt a controller soft reset before
  reopening the port after an unresponsive transaction. Default `true`.
- `flowControl` — `none`, `software`, or `hardware`. The HUSBZB-1 ZigBee side
  works with `none` at 57600 8N1; use `software` if your stick or firmware
  requires XON/XOFF.
- `ashAckTimeout`, `ashMaxRetries` — the ZigBee ASH link layer. The gateway owns
  ACK/NAK handling; clients send and receive EZSP frames. ASH
  ACK/NAK/RST/RSTACK/ERROR frames are stored as raw link messages in the message
  history.

Service aliases and keys must be unique. You can manage services from the
**Networks > Services** view or the `services.*` methods; edits to the file itself require a
restart.

Task and state catalogs accept either form of service reference:

```yaml
service: { alias: ZW }
service: { protocol: zwave, transport: serial, entry: /dev/ttyUSB0 }
```

Aliases are shorter and survive port changes. Composite keys survive alias
renames and match the numeric keys returned by the API. The UI shows the alias
when one exists and writes catalogs in that readable form.

## Command catalog (`commands.yaml`)

Commands are external executables that tasks can run.

```yaml
commands:
  - id: meter
    name: Meter poll
    executable: /usr/local/bin/meter-poll
    args: ["--json"]
    workingDir: /var/lib/hodeco   # optional
    timeout: 10s
    description: Read the meter value
```

| Field | Meaning |
| --- | --- |
| `id` | Immutable ASCII slug, unique in the catalog. |
| `name` | Display name. |
| `executable` | Program to run. |
| `args` | Fixed arguments; task arguments are appended after these. |
| `workingDir` | Optional working directory. |
| `timeout` | Optional per-command timeout. |
| `description` | Optional note shown in the UI. |

Commands run as the hodeco service account. See [Tasks](Tasks) for stdin,
stdout capture, and what happens on failure.

## Schedule catalog (`schedules.yaml`)

Schedules define *when*; tasks reference them.

```yaml
location: [52.52, 13.405, 34]   # lat, lon, elevation m
timezone: Europe/Berlin

schedules:
  - id: before-sunset
    name: Before sunset
    at: "sunset - 15m"
    days: [mon, tue, wed, thu, fri]
    repeatAt: [30m, 1h]
```

The `location` and `timezone` keys are shared defaults. A schedule can override
either. Without a configured timezone, hodeco uses the host timezone; if that
cannot be detected, it uses UTC. See [Schedules](Schedules) for fixed times,
solar events, recurrence, repeats, filters, and previews.

## Task catalog (`tasks.yaml`)

A task combines triggers, actions, and optional next rules.

```yaml
tasks:
  - id: evening-lights
    name: Evening lights
    labels: [lighting, automated]
    enabled: true
    runTimeout: 10m
    triggers:
      - id: sunset
        type: schedule
        schedule: before-sunset
    actions:
      - id: meter
        command: meter
        args: ["--once"]
        output: capture
      - id: notify
        message:
          service: { alias: ZW }
          payload: "AQID"
          ttl: 30s
    next:
      - when: allSucceeded
        tasks: log-success
```

The task page covers trigger types (including Thing property/event triggers),
action behavior (including thingWrite/thingInvoke), next rules, run limits, and
history in detail: [Tasks](Tasks).

## Things catalog (`things.yaml`)

Things describe devices with named protocol bindings and typed capabilities:

```yaml
things:
  - id: hallway-dimmer
    title: Hallway dimmer
    location: Hallway
    scopes: [home, lighting]
    metadata:
      alexa.name: Hallway dimmer
      alexa.name.ru: Диммер в коридоре
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      level:
        title: Level
        poll: 30s
        binding: main
        codec: multilevelSwitch
        history: true
    history:
      maxRows: 10000
      maxSize: 10 MiB
    actions:
      toggle:
        binding: main
        codec: multilevelSwitchToggle
```

Bindings reference a network ID (service alias or canonical key); Z-Wave
bindings require `node` 1..232 and optional `endpoint` 0..127, while ZigBee
bindings require `eui64` and optional `endpoint` 1..240 (default 1).
Capabilities reference a binding plus a codec from `things.catalog`. The history
block is optional and defaults to 10 MiB / 10,000 rows; it is allowed only when
at least one property sets `history: true`, and zero limits are rejected when a
property enables history. A missing network in `things.yaml` is a valid unresolved
binding at startup; `things.add`/`things.update` still reject unknown networks.
Invalid Thing entries load per-item and remain visible/editable in the API and UI
without stopping startup. Optional Thing `metadata` is a string key/value map
for service-specific data (Yandex/Alexa names, localizations) and is omitted from
saved YAML when empty. See [Things](Things) for semantics, codecs, and bulk
control.

## How changes take effect

There are two different paths:

| Change | When it applies |
| --- | --- |
| `config.update` (UI or API) | The core config is validated and written atomically. The response lists sections that need a restart; use `system.restart` or the Server tab to apply them in place. |
| `services.*`, `tasks.*`, `schedules.*`, `commands.*`, `states.*`, `things.*` | The relevant catalog is written atomically and applied immediately. No restart is needed. |
| Editing a YAML file directly | Requires a restart. There is no file watcher. |

A restart applies restart-scoped settings in place: the gateway tears down its
HTTP listener, services, scheduler, task runs, and history stores, reloads the
core config and all catalogs, and starts again in the same process. The process
ID does not change; the UI shows **Restarting** and reconnects automatically.
The console, Windows service, and Linux systemd run modes all use this loop.

The service account must be able to write the config and catalog files for
write-back to succeed. The packages make `/etc/hodeco` group-writable by
`hodeco`; a manual install may need a writable `--config` path or adjusted
permissions.

Removing a service or changing/clearing its alias is allowed even when Things,
tasks, or state targets reference it; those references become unresolved and
can be fixed later by editing the definition or restoring the alias/service.
Deleting a schedule or command that a task still uses is rejected with
`scheduleInUse` or `commandInUse`; removing or renaming a Thing or capability
referenced by a task is rejected with `thingInUse` (40), and an update that
invalidates an existing task condition/value is rejected as invalid params.
Disabled tasks still count as users. Remove the references first, then delete
the catalog entry.

## Validation and IDs

- Service aliases and keys (and effective network IDs), task/schedule/command/
  state/Thing IDs, task trigger/action IDs, Thing binding/capability keys, and
  state target/probe IDs must be unique within their scope. Effective network
  ID collisions are configuration errors.
- Task, schedule, command, state, and Thing IDs are immutable ASCII slugs
  matching `[a-z][a-z0-9_-]{0,63}`; state IDs cannot contain `/`, and the
  `things/` namespace is reserved for Thing collectors. The server generates one when an API/UI create
  request omits it.
- Unknown fields are rejected.
- Missing catalog files are treated as empty. A missing default `config.yaml`
  means the platform defaults, but the sibling catalogs are still loaded from
  their default names; an explicit `--config` path must exist.
- Delay actions require a positive duration. Jitter requires a delay, must be
  positive, and must not exceed the delay. Each delay plus jitter is limited to
  24 hours, and all delay actions together must total less than `runTimeout`.
- A task cannot name itself as a direct next target in `next[*].tasks` or
  `next[*].cases[*]`. Indirect loops through other tasks are allowed.
- Task labels are optional. A task can have up to 32 labels, each up to 32
  characters. Labels are trimmed and must be unique within the task,
  case-insensitively.
- A state target with a request probe needs a positive interval, and each
  request probe needs at least one expected response.

## Troubleshooting configuration

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| Startup fails with an unknown field | A typo or a field from an older version. | Remove or correct the field. Unknown fields are rejected on purpose. |
| Duplicate ID or alias error | Two entries share a key. | Make IDs and aliases unique within their catalog. |
| Changes in the UI do not persist | The service account cannot write the file. | Fix ownership/permissions, or use a writable `--config` path. |
| A deleted service leaves Things/states/tasks unavailable | References still name the removed alias or network. | Edit the definitions to point at the restored/new service or alias; unresolved references are kept and editable. |
| A duration or delay is rejected | The value is outside the allowed range, or delay actions total too much. | Keep each delay plus jitter under 24 hours and the total below `runTimeout`. |
| The UI still uses old files after an edit | The file was edited directly. | Restart the gateway; there is no file watcher. |

## Related pages

- [How hodeco works](Concepts) — the vocabulary used above.
- [Getting Started](Getting-Started) — first run and service setup.
- [Tasks](Tasks) and [Schedules](Schedules) — the catalogs in practice.
- [Logging](Logging) and [Persistence](Persistence) — the runtime files.
- [HTTP API](HTTP-API) — `config.get`, `config.update`, and the catalog methods.
