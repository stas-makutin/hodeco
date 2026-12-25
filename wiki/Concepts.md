# How hodeco works

hodeco is a gateway between serial controllers and your network. A controller is a USB stick or serial adapter that talks to devices over Z-Wave or ZigBee. hodeco owns the serial port, keeps device state and message history, and exposes both through one API and one web UI. Other programs ask hodeco instead of opening the port.

## Terms

| Term | Meaning |
| --- | --- |
| **Gateway** | The running `hodeco` process: config, serial connections, HTTP/WebSocket server, history, state collectors, logging, automation. |
| **Service** | One controller connection: `alias`, `protocol` (`zwave` or `zigbee`), `transport` (`serial`), `entry` (serial port), and params. |
| **Controller** | Physical stick/adapter behind a service. |
| **Device or node** | A home device reachable through the controller. |
| **Network** | Read-only view of one configured service. ID is the service alias, or `protocol/transport/entry` when unaliased. |
| **Message** | One frame or event in either direction with metadata and a decoded view; stored in message history. |
| **Discovery** | Serial-port scan: probes host ports with a protocol and reports responding entries. Not device pairing. |
| **Command** | External executable declared in `commands.yaml`; tasks run it and may capture output. |
| **Schedule** | Reusable "when" definition in `schedules.yaml`: time, solar event, recurrence, or one-shot. |
| **Task** | Automation recipe in `tasks.yaml`: triggers start it, actions run in order, next rules start other tasks. |
| **Trigger** | What starts a run: schedule, incoming message, HTTP hook, Thing property/event, manual call, or parent task. |
| **Action** | One run step: command, message, delay, enable/disable task, Thing write, or Thing invoke. |
| **Run** | One task execution with outcome, action results, and optional history. |
| **Thing** | Protocol-agnostic device model in `things.yaml` with named bindings, typed properties/actions/events, and optional metadata. |
| **State collector** | Background poller in `states.yaml` with targets, probes, latest values, and logs. |
| **Catalog** | One of six sibling YAML files: `services.yaml`, `tasks.yaml`, `schedules.yaml`, `commands.yaml`, `states.yaml`, `things.yaml`. |

### Terms that trip people up

- **"Service" is overloaded.** A hodeco service is one controller entry; the Windows service/systemd unit is "the hodeco service".
- **Discovery is not pairing.** It probes serial ports; pairing devices is a separate protocol operation.
- **A command is an executable.** A Z-Wave/ZigBee command is a protocol operation in the compiled protocol crates.
- **A schedule is not a task.** Schedule = when; task = what and owns triggers, actions, history.
- **A Thing is not a state collector.** Things compile onto generated state collectors (`things/<thing-id>`) and add typed codecs, actions, events, tasks, and bulk writes.
- **History is split by kind.** Message history (frames), task history (opt-in runs), state history (default on, per-probe opt-out), Thing history (latest snapshots plus opt-in property logs), and the separate operational log.

## A message's journey

1. Controller sends bytes over serial.
2. Service reads the frame and adds protocol/service metadata.
3. Gateway appends finalized frames to bounded segmented history. Pending outgoing messages stay in memory until terminal.
4. Subscribed clients receive `events.messageNew` or state-change notifications.
5. UI updates its list; `messages.list` pages/filters history later.
6. Matching task message triggers start runs.

Outgoing messages reverse the path: `services.send` → service frames payload → controller writes serial port.

## Where things live

The core `config.yaml` plus six catalogs are siblings by default; `config.yaml` points at the catalogs.

| File | Contents |
| --- | --- |
| `config.yaml` | Server bind/port, logging, history, file locations, task/state engine limits. |
| `services.yaml` | One entry per controller: port, protocol, params. |
| `commands.yaml` | Executables tasks can run. |
| `states.yaml` | Background collectors, targets, probes, logs. |
| `things.yaml` | Things with bindings, capabilities, scopes, metadata, history limits. |
| `schedules.yaml` | Shared location/timezone defaults and schedules. |
| `tasks.yaml` | Triggers, actions, limits, next rules. |

Runtime paths:

| Path | Contents |
| --- | --- |
| `log/hodeco.log` | Operational log (platform defaults may differ; see [Configuration](Configuration)). |
| `messages/` | Segmented message history (`.hseg` + `.hidx` checkpoints). |
| `tasks/` | Per-task run history partitions for tasks with history enabled. |
| `states/` | State collector logs and `latest.bin` snapshots. |
| `things/` | Thing collector `latest.bin` snapshots and opt-in property logs. |
| `site/` | Compiled web UI served by gateway. |

Defaults and paths: [Configuration](Configuration#where-files-live). Storage details: [Persistence](Persistence).

## Related pages

- [Getting Started](Getting-Started) — install and first run.
- [Configuration](Configuration) — files and field reference.
- [Web UI](Web-UI) — all screens.
- [HTTP API](HTTP-API) — routes, envelope, and API reference.
- [Tasks](Tasks) and [Schedules](Schedules) — automation.
