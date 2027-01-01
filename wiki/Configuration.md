# Configuration

hodeco reads a core `config.yaml` plus six sibling catalogs: `services.yaml`, `tasks.yaml`, `schedules.yaml`, `commands.yaml`, `states.yaml`, and `things.yaml`.

No files are required. With no files hodeco starts with defaults; the smallest useful setup is one serial service:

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

See [How hodeco works](Concepts) for terminology, and the catalog pages for full semantics: [Services](#service-catalog-servicesyaml), [Commands](#command-catalog-commandsyaml), [Schedules](#schedule-catalog-schedulesyaml), [Tasks](Tasks), [States](States), [Things](Things).

## Configuration files

| File | Purpose | Usually edited |
| --- | --- | --- |
| `config.yaml` | Core: server, logging, history, paths, task/state engine limits. | Rarely after first run. |
| `services.yaml` | Controller entries and params. | Adding or moving a controller. |
| `commands.yaml` | External executables for tasks. | Adding automation. |
| `schedules.yaml` | Shared timezone/location and reusable schedules. | Adding time-based automation. |
| `tasks.yaml` | Triggers, actions, next rules, history. | Adding automation. |
| `states.yaml` | Background state collectors. | Building dashboards/state caches. |
| `things.yaml` | Protocol-agnostic Things. | Modelling devices for bulk control/integrations. |

Catalogs are also managed from the UI and RPC methods. `config.yaml` is updated through `config.update`.

When `config.update` writes `config.yaml`, values equal to built-in defaults are omitted so later default changes apply. `config.get` returns the complete effective configuration.

## Where files live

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

Relative core paths resolve after `workingDir` is created and entered. Catalog paths in `files` resolve against the directory containing `config.yaml`, not the working directory.

Missing catalog files are treated as empty. Unknown fields are rejected. The initial default `config.yaml` path may be absent; an explicit `--config` path must exist.

## Core configuration

Complete `config.yaml` with defaults:

```yaml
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
  flushInterval: 30 s
  fileMode: "0640"
  onCorrupt: ignore      # ignore or fail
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
    maxRows: 1000
    maxSize: 4 MiB

stateEngine:
  minPollInterval: 3 s
  responseTimeout: 5 s
  maxBackoff: 5 min
```

### Paths and `workingDir`

`workingDir` is the base for relative core paths. hodeco creates it if needed and enters it before resolving relative paths. Prefer absolute paths for `log.dir`, `history.{messages,tasks,states,things}.dir`, and `httpServer.static.dir` when moving data; relative paths work well for portable archives.

### Operational log (`log`)

| Field | Controls |
| --- | --- |
| `dir`, `file` | Log file location. |
| `dirMode`, `fileMode` | Unix permission bits (`"0755"`, `"0644"`). Packages use `"0750"` / `"0640"`. |
| `maxSize` | Rotate when file reaches size; `0` disables trigger. |
| `maxAge` | Rotate when file reaches age; `0 s` disables trigger. |
| `backups` | Rotated files kept per day when `backupDays` is set; otherwise total kept. |
| `backupDays` | Days of rotated history to keep. |
| `archive` | `zip` compresses rotated files; `none` keeps plain files. |

Rotation is enabled only when retention is configured. Full behavior is in [Logging](Logging).

### HTTP server and UI (`httpServer`)

| Field | Controls |
| --- | --- |
| `bind`, `port` | Listen address; default `0.0.0.0:8180`. Use `127.0.0.1` for loopback only. |
| `maxConnections` | Connection cap; `0` removes practical limit. |
| `readTimeout`, `readHeaderTimeout`, `writeTimeout`, `idleTimeout` | Request/connection timeouts. |
| `maxHeaderBytes` | Maximum request header size. |
| `static.dir` | Built UI directory (`site/` or `hodeco-ui/dist`). |
| `static.index` | Index file name, normally `index.html`. |
| `static.spaFallback` | Serve index for extensionless navigation paths. |
| `static.precompressed` | Serve `.br`/`.gz` sidecars when accepted. |

There is no authentication or TLS. Exposing hodeco beyond the LAN requires a reverse proxy providing both.

### History (`history`)

| Field | Controls |
| --- | --- |
| `flushInterval` | How often active segments are synced to disk. |
| `fileMode` | Unix permission bits for new segments. |
| `onCorrupt` | `ignore` skips/truncates corrupt data; `fail` refuses startup. |
| `messages.dir` | Segmented message history directory. |
| `messages.memorySize` | Live in-memory message store limit. |
| `messages.historySize` | Retained on-disk history limit; oldest sealed segments are deleted. |
| `messages.segmentSize` | Message segment target size. |
| `messages.pendingTimeout` | How long unresolved outgoing messages stay pending before recorded as timed out. |
| `tasks.dir`, `tasks.segmentSize` | Per-task history directory and segment target. |
| `states.dir`, `states.segmentSize` | State history directory and segment target. |
| `things.dir`, `things.segmentSize` | Thing history directory and segment target. |

History shares one `.hseg` format. Message segments have rebuildable `.hidx` sparse row checkpoints; task/state/Thing segments have no sidecars. State and Thing collectors also persist atomically replaced `latest.bin` snapshots. Per-task, per-state, and per-Thing limits live in their definitions. See [Persistence](Persistence).

### Catalog paths (`files`)

Paths are relative to the directory containing `config.yaml`. Point them elsewhere if the service account can read/write there. Task history directories for removed tasks are deleted at startup.

### Task engine (`taskEngine`)

| Field | Controls |
| --- | --- |
| `maxTriggerPayloadSize` | Maximum trigger payload; hard ceiling 64 KiB. |
| `maxConcurrentRuns` | Global cap on active runs. |
| `maxChainDepth` | Maximum next-rule chain depth. |
| `maxFanOut` | Maximum tasks started from one run. |
| `runFeed.maxRows`, `runFeed.maxSize` | Bounds of volatile recent-runs buffer. |

The run feed clears on restart and is independent of per-task history. See [Tasks](Tasks#runs-feed-and-history).

### State engine (`stateEngine`)

| Field | Controls |
| --- | --- |
| `minPollInterval` | Minimum spacing between node poll attempts on one service. |
| `responseTimeout` | Application report window after a SendData transaction. |
| `maxBackoff` | Maximum retry delay; effective minimum `2 × responseTimeout`; lower values clamp with warning. |

The controller transmit timeout is the Z-Wave service `sendDataTimeout`. See [States](States#scheduling-and-transactions).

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
| `alias` | Short name used by UI, API, tasks, state targets, network IDs. Keep stable. |
| `protocol` | `zwave` or `zigbee`. |
| `transport` | `serial`. |
| `entry` | Serial port; prefer stable by-id path on Linux. |
| `params` | Protocol/transport param overrides; full set from `protocols.catalog`. |

### Service params

| Param | Default | Notes |
| --- | --- | --- |
| `baudRate` | `115200` (Z-Wave), `57600` (ZigBee) | Check controller manual. |
| `dataBits` | `"8"` | `"5"`..`"8"`. |
| `parity` | `none` | `none`, `odd`, `even`. |
| `stopBits` | `"1"` | `"1"`, `"2"`. |
| `flowControl` | `none` | `none`, `software`, `hardware`. |
| `readTimeout` | `1.6 s` | Z-Wave serial reply wait; `0 s` and lower values use 1.6 s floor. ZigBee uses ASH timers. |
| `writeTimeout` | `5 s` | Serial write bound; `0 s` disables. |
| `openAttemptsInterval` | `3 s` | Port reopen interval; `0 s` uses `100 ms`. |
| `outgoingMaxTTL` | `30 s` | Send queue expiry; `0 s` disables. Per-send override via `ttl`. |
| `sendDataTimeout` | `15 s` (Z-Wave) | Wait for SendData callback before `ZW_SEND_DATA_ABORT`; range 1–60 s. |
| `controllerRecovery` | `true` (Z-Wave) | Soft reset before reopening after unresponsive transaction. |
| `ashAckTimeout` | `1.6 s` (ZigBee) | ASH ACK wait, doubles after timeout; range 100 ms–10 s. |
| `ashMaxRetries` | `5` (ZigBee) | ASH retries before link restart; range 1–20. |

Service aliases and keys must be unique; effective network IDs must be unique. Manage services in **Networks > Services** or `services.*`; direct YAML edits require restart.

Task and state catalogs accept either service reference form:

```yaml
service: { alias: ZW }
service: { protocol: zwave, transport: serial, entry: /dev/ttyUSB0 }
```

Aliases are shorter and survive port changes. Composite keys survive alias renames and match numeric API keys. The UI displays aliases when present and writes readable catalog forms.

## Command catalog (`commands.yaml`)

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
| `id` | Immutable ASCII slug, unique in catalog. |
| `name` | Display name. |
| `executable` | Program to run; must be non-empty. |
| `args` | Fixed arguments; task arguments append after these. No NUL bytes. |
| `workingDir` | Optional working directory; non-empty when set. |
| `timeout` | Optional per-command timeout; default 10s; must be > 0. |
| `description` | Optional UI note. |

Commands run as the service account, which must be able to enter the service working directory, enter `workingDir` when set, and execute `executable` (and read any script passed in `args`). Stdin/stdout behavior is in [Tasks](Tasks#command).

## Schedule catalog (`schedules.yaml`)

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

`location` and `timezone` are shared defaults; schedules may override either. Without timezone: host timezone, then UTC. Full rules: [Schedules](Schedules).

## Task catalog (`tasks.yaml`)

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

Detailed rules: [Tasks](Tasks).

## States catalog (`states.yaml`)

Background collectors with targets, probes, and history limits:

```yaml
states:
  - id: dashboard
    name: Dashboard states
    targets:
      - id: switches
        service: { alias: ZW }
        addresses: ["5", "6"]
        interval: 15 s
        probes:
          - id: switch
            name: Switch state
            history: true
            request: { commandClass: 0x25, command: 0x02 }
            responses:
              - { commandClass: 0x25, command: 0x03 }
```

Detailed rules: [States](States).

## Things catalog (`things.yaml`)

```yaml
things:
  - id: hallway-dimmer
    title: Hallway dimmer
    location: Hallway
    scopes: [home, lighting]
    metadata:
      alexa.name: Hallway dimmer
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      level:
        title: Level
        poll: 30s
        binding: main
        codec: multilevelSwitch
        history: true
    history: { maxRows: 10000, maxSize: 10 MiB }
    actions:
      toggle: { binding: main, codec: multilevelSwitchToggle }
```

Things compile onto generated state collectors, decode typed values, and support task triggers/actions and bulk writes. See [Things](Things).

## How changes take effect

| Change | Applies |
| --- | --- |
| `config.update` (UI/API) | Validated and written atomically. Response lists `restartRequired` sections; apply via `system.restart`. |
| `services.*`, `tasks.*`, `schedules.*`, `commands.*`, `states.*`, `things.*` | Catalog written atomically and applied immediately. |
| Direct YAML edit | Requires restart. There is no file watcher. |

A restart applies restart-scoped settings in place: tears down the listener, services, scheduler, task runs, and history stores, reloads core config and all catalogs, and restarts in the same process. Process ID does not change; the UI shows **Restarting** and reconnects automatically. Console, Windows service, and Linux systemd modes use this loop.

The service account must be able to write config and catalog files. Packages make `/etc/hodeco` group-writable by `hodeco`; manual installs may need a writable `--config` path or adjusted permissions.

References:

- Removing a service or changing/clearing its alias is allowed; Things, tasks, and state targets referencing it become unresolved and editable.
- Deleting a referenced schedule or command is rejected with `scheduleInUse` or `commandInUse`.
- Removing/renaming a Thing or capability referenced by a task is rejected with `thingInUse` (40); updates that invalidate task conditions/values fail with `invalidParams`.
- Disabled tasks still count as users.

## Validation and IDs

- Service aliases and keys (and effective network IDs), catalog IDs, task trigger/action IDs, Thing binding/capability keys, and state target/probe IDs are unique within their scope.
- Catalog IDs are immutable ASCII slugs `[a-z][a-z0-9_-]{0,63}`. State IDs cannot contain `/`; `things/` is reserved for Thing collectors. The server generates IDs when an API/UI create request omits them.
- Unknown fields are rejected.
- Missing catalog files are empty; missing default `config.yaml` uses platform defaults while sibling catalogs still load from default names.
- Delay actions require positive duration; jitter requires a delay, is positive, and cannot exceed delay. Each delay + jitter is at most 24 hours; total delay actions must be less than `runTimeout`.
- A task cannot name itself as a direct next target in `next[*].tasks` or `cases`; indirect loops are allowed.
- Task labels: up to 32, each up to 32 characters, trimmed, unique case-insensitively.
- A state target with a request probe needs positive `interval`, and every request needs at least one expected response.
- Thing scopes: up to 32 lowercase tokens; metadata limits are in [Things](Things#thingsyaml).

## Troubleshooting

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| Startup fails with unknown field | Typo or unsupported field. | Correct or remove it. Unknown fields are rejected on purpose. |
| Duplicate ID or alias error | Two entries share a key. | Make IDs/aliases unique per catalog. |
| UI changes do not persist | Service account cannot write file. | Fix ownership/permissions or use writable `--config` path. |
| Deleted service leaves Things/states/tasks unavailable | References name a removed alias/network. | Edit definitions to restore alias or new service; unresolved refs stay editable. |
| Duration/delay rejected | Outside allowed range or delay total too high. | Keep each delay+jitter ≤ 24 h and total < `runTimeout`. |
| UI shows old files after edit | Direct YAML edit. | Restart gateway; no file watcher. |

## Related pages

- [How hodeco works](Concepts) — vocabulary.
- [Getting Started](Getting-Started) — first run and service setup.
- [Tasks](Tasks), [Schedules](Schedules), [Things](Things), [States](States) — catalogs in practice.
- [Logging](Logging) and [Persistence](Persistence) — runtime files.
- [HTTP API](HTTP-API) — `config.get`, `config.update`, catalog methods.
