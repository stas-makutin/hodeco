# Tasks

A task is a reusable automation recipe in `tasks.yaml`:

- **When?** One or more triggers start a run.
- **What?** The run executes actions in order.
- **Then?** Optional next rules start other tasks based on the result.

Tasks are protocol-agnostic. Wire shapes are in [API Tasks](API-Tasks) and [API Types](API-Types#taskdefinition). Screens are in [Web UI → Tasks](Web-UI#tasks).

## First task

```yaml
# commands.yaml
commands:
  - id: meter
    name: Meter poll
    executable: /usr/local/bin/meter-poll
    args: ["--json"]
    timeout: 10s
```

```yaml
# schedules.yaml
schedules:
  - id: before-sunset
    name: Before sunset
    at: "sunset - 15m"
    days: [mon, tue, wed, thu, fri]
```

```yaml
# tasks.yaml
tasks:
  - id: evening-lights
    name: Evening lights
    triggers:
      - id: sunset
        type: schedule
        schedule: before-sunset
    actions:
      - id: meter
        command: meter
        output: capture
      - id: notify
        message:
          service: { alias: ZW }
          payload: "AQID"
```

The scheduler fires the trigger; the task runs `meter`, then sends the Base64 payload to `ZW`. The completed run appears in the in-memory run feed and, when history is enabled, in the task's history partition.

## Task fields

| Field | Meaning |
| --- | --- |
| `id` | Immutable slug `[a-z][a-z0-9_-]{0,63}`, unique in catalog. Generated from `name` on API add when empty. |
| `name` | Non-empty display name. |
| `description` | Optional note. |
| `labels` | Optional labels for task-list filtering; do not affect execution. Max 32, each max 32 chars, trimmed, unique case-insensitively. |
| `enabled` | Default `true`. Disabled tasks cannot be started by `tasks.fire` or HTTP hooks. |
| `triggers` | When the task starts. Trigger IDs are unique slugs. |
| `actions` | Ordered steps. Action IDs are unique slugs. |
| `next` | Optional rules that start other tasks after the run. |
| `runTimeout` | Whole-run timeout, default `5m`; cancellation kills child processes. |
| `failFast` | Stop after first failed action. Default `true`. |
| `maxRunsPerMinute` | Per-task start rate limit. Default `60`. |
| `history` | Persistent run history limits. Disabled by default (`maxRows: 0`). |

A minimal task needs an ID and name. Triggers are optional when started manually. Actions may be empty (no-op run).

## Labels

Labels are optional free-form strings shown in the task list; the label filter uses OR semantics. A tool creating tasks through `tasks.add` should add a label such as `automated` or its own name:

```json
{"name":"Imported porch rule","labels":["automated","n8n"]}
```

## Triggers

### Schedule trigger

```yaml
triggers:
  - id: sunset
    type: schedule
    schedule: before-sunset
    maxRuns: 365
```

References a schedule in `schedules.yaml`; `maxRuns` is optional and must be > 0. It counts actual starts in memory and resets on gateway restart, task re-enable, and history purge. See [Schedules](Schedules).

### Message trigger

```yaml
triggers:
  - id: motion
    type: message
    when: settled
    states: [incoming]
    protocols: [zwave]
    payload: { offset: 2, bytes: "ABM=" }
```

Filter fields work like `messages.list`: values within a list are ORed, different fields are ANDed, payload expressions use the shared evaluator.

| `when` | Fires |
| --- | --- |
| `settled` | Incoming messages at registration; outgoing messages once they reach a terminal state. |
| `new` | When the message is first registered. |
| `stateChanged` | On each state transition. |

`states` and `directions` narrow the match; `protocols`, `transports`, `services`, and `payload` filter source and contents. Task message triggers ignore raw ZigBee ASH link frames; only EZSP and other protocol data messages start a task. Incoming messages are registered once, so `stateChanged` cannot match them; use `settled` or `new` for device reports.

Payload filters:

- In the editor, a new Z-Wave payload condition starts from the incoming `ApplicationCommandHandler` frame with no command class/command selected; selecting either enables its match switch.
- Opening a stored condition keeps conditions raw. Use **Recognize Z-Wave…** on a raw condition card or **Recognize as Z-Wave message** in the condition editor.
- An exact single interpretation opens the frame editor; ambiguous layouts show a chooser with matched byte offsets.
- Recognition never changes stored bytes and nothing applies until the condition is saved. Only exact equivalents are offered; unmatched fields remain wildcards.
- Multiple byte ranges in one condition are ANDed and must fit the same frame; separate OR conditions are recognized independently.

### Thing trigger

```yaml
triggers:
  - id: cold
    type: thing
    thing: hallway-thermostat
    property: temperature
    conditions:
      - { op: lt, value: 18 }
    mode: enter
    for: 30s
  - id: scene
    type: thing
    thing: hallway-dimmer
    event: scene
    conditions:
      - { field: scene, op: eq, value: 2 }
```

- Property triggers fire on decoded property changes, including optimistic writes (`source: 2`); unchanged polls do not fire.
- Conditions are ANDed. Without conditions the trigger fires on every changed value. `eq`/`ne` work on scalar schemas; `gt`/`gte`/`lt`/`lte` require numeric schemas.
- `mode: enter` (default with conditions) fires once on each false-to-true transition, seeded from restored latest values on startup/reload. `mode: match` fires on every matching new value.
- `for` delays firing until the value stays stable for that duration; valid only for unconditional or `enter` triggers, not `match` or events. Pending timers are memory-only and drop on restart/reload.
- Event triggers fire only for incoming decoded device events, with conditions over top-level fields (omit `field` for scalar data); `mode` and `for` are invalid.
- Trigger context is recorded in run history and command stdin as `run.trigger`.

### HTTP trigger

```yaml
triggers:
  - id: hook
    type: http
    methods: [POST]
    secret: optional
```

- At most one HTTP trigger per task. Empty `methods` allows `GET` and `POST`.
- Hook URL: `GET|POST /api/hooks/{taskId}`; optional shared secret in `X-Hodeco-Secret`.
- Success: `202` with `{"id":"<run uuid>"}`. Status codes and errors are in [HTTP API → HTTP task hooks](HTTP-API#http-task-hooks).
- The run trigger records `method`, `path`, `query`, `remote`, body bytes as `p`, and headers `user-agent`, `content-type`, `x-forwarded-for`, `x-real-ip` when present.

### Manual and child runs

- `tasks.fire` starts a manual run using trigger type `manual`; no trigger entry is needed. Optional `triggerId` replaces the history trigger ID (default `manual`) and must name an existing configured trigger.
- Next-rule child runs use trigger type `task`, inherit the parent payload, and record parent run, chain, depth, and rule.

## Actions

Actions run sequentially. Exactly one kind per action: command, message, delay, enable/disable task, Thing write, or Thing invoke.

### Command

```yaml
actions:
  - id: meter
    command: meter
    args: ["--format", "json"]
    output: capture   # ignore | capture
```

- Command must exist in `commands.yaml`; runs as the service account. The service account must be able to enter the service working directory, enter `workingDir` when set, and execute the program (and read any script path passed in `args`); home directories are commonly `0700`. A spawn failure reports the executable and the configured `workingDir` when set.
- Arguments: catalog args first, then task args, each as separate argv entry.
- Stdin: one JSON document `{ run: { id, taskId, trigger, parentRunId, chainId, depth, startedAt }, payload, payloadLength, metadata, actions }`. Thing triggers include full serialized trigger in `run.trigger`.
- `output: capture` captures stdout up to **8 KiB per run** as raw bytes (Base64 in JSON). `stderr` is not captured.
- Selector stdin includes each action's Base64 `output` and `outputTruncated` flag.

### Message

```yaml
actions:
  - id: notify
    message:
      service: { alias: ZW }
      payload: "AQID"
      ttl: 30s
```

- Payloads are Base64 bytes.
- `ttl` optional: omitted inherits service `outgoingMaxTTL` (default 30 s); `0 s` disables expiry; must be > 0 when present.
- In the UI, message actions use the Send message builder; Z-Wave payloads reopen in the builder when possible, otherwise Raw message.
- Z-Wave SendData payloads store a concrete callback ID; the builder starts random nonzero IDs in `0x01..=0xDF` and allows editing `0..=255`. Callback ID `0` disables completion reporting. The service sends payload and checksum unchanged.

### Delay

```yaml
actions:
  - id: settle
    delay: 5s
    jitter: 30s   # optional
```

- Pauses the run before the next action; may appear anywhere in the action list.
- Wait counts toward `runTimeout`.
- `delay` must be > 0. `jitter` is positive `±jitter`, must not exceed `delay`, and `delay + jitter` must not exceed 24 hours.
- All delay actions together must total less than `runTimeout`.
- A leading delay exposes `delayedUntil` in run summary and `taskRunStarted`; the Runs view shows **Delayed** until the wait ends.

### Enable or disable a task

```yaml
actions:
  - id: pause-pump
    taskEnabled:
      task: pump
      enabled: false
```

Changes the target's `enabled` flag and saves `tasks.yaml`. No-op when already in requested state. Does not cancel an active run. A task may enable/disable itself.

### Thing write and invoke

```yaml
actions:
  - id: warm
    thingWrite:
      - { thing: hallway-thermostat, property: setpoint, value: 22.0 }
  - id: toggle
    thingInvoke: { thing: hallway-dimmer, action: toggle, input: null }
```

- `thingWrite`: `1..256` explicit `{thing, property, value}` entries; duplicate `(thing, property)` rejected; values validated against codec schema. One entry uses unicast; multiple use the bulk planner. Any rejection fails the action; accepted writes stay optimistic. Per-target results and batches are recorded in the run.
- `thingInvoke`: single action target; optional `input` validated against action input schema. Succeeds on enqueue, has no output, and applies no synchronous optimistic property update.
- Referenced Things/capabilities count in `thingInUse` and block removal/renaming.

### Failure and cancellation

- `failFast: true` (default) stops the run after the first failed action; skipped actions are not written to history.
- `runTimeout` cancels the run and child processes, including delay time.
- `tasks.cancelRun` stops an active run: kills command process, interrupts delay, skips remaining actions, prevents next rules from starting tasks. Already-started child runs continue. Recorded as `cancelled` with error `"run cancelled by user"` (distinct from timeout).
- Delay actions do not affect `allSucceeded`, `anyFailed`, or `allFailed`.

## Next rules

Next rules run after actions finish:

```yaml
next:
  - when: allSucceeded
    tasks: log-success
  - when: anyFailed
    tasks: alert
  - when: command-result
    command: classify
    args: []
    cases:
      0: success-task
      1: [notify, retry]
```

| Condition | Starts targets when |
| --- | --- |
| `always` | Run reaches the next-rule step, regardless of outcome. |
| `allSucceeded` | Every action succeeded. |
| `anyFailed` | At least one action failed. |
| `allFailed` | Every action failed. |
| `command-result` | Selector command exit code maps to a configured case. |

- `command-result`: exit codes `0..254` select cases; `255` is reserved selector error. Timeout, signal, spawn failure, and cancellation are errors. Unmatched `0..254` starts nothing and is not an error. A selector error marks the run failed. At most one `command-result` rule per task; it uses `cases`, not `tasks`.
- Targets are deduplicated per parent run; only children that actually start are recorded in parent history.
- `taskEngine.maxChainDepth` and `maxFanOut` bound chains and fan-out.
- A task cannot name itself directly in `tasks` or `cases`; indirect loops through other tasks are allowed.
- Skipped targets produce `skippedNext` entries with reason: target missing, disabled, fan-out limit, chain depth, target busy, rate limit, global run limit, payload too large, or trigger not found. Unmatched conditions and duplicate targets are not recorded; cancellation stops evaluation and creates no skipped entries.

## Runs: feed and history

| | In-memory run feed | Per-task history |
| --- | --- | --- |
| What | Bounded recent completed runs from every task. | Opt-in segmented partition per task. |
| Restart | Cleared. | Persists. |
| Default | Always on. | Off (`maxRows: 0`). |
| Limits | `taskEngine.runFeed.maxRows` (1000) and `maxSize` (4 MiB). | Per-task `history.maxRows` / `history.maxSize`. |
| API | `tasks.runFeed` | `tasks.history` |
| UI | **Runs** view | **History log** on a task |

- Feed holds full run records; `tasks.getRun` resolves recent detail without reading the history partition.
- History is enabled by `history.maxRows > 0`; `history.maxSize` must then be at least 1 KiB. The task editor starts at 200 rows / 100 KiB when enabling history.
- Stored run data: trigger metadata and payload, executed actions, selector result, started next tasks, chain information, and error.
- Persistent rows are not kept in service memory. `tasks.history` reads only the compact `RUN_CORE` summary block; `tasks.getRun` decodes the full record after finding the ID.
- Retention deletes oldest sealed segments and rewrites the boundary segment so limits are enforced exactly.
- `tasks.purgeHistory` deletes the partition, removes that task's feed rows, resets rate and `maxRuns` counters, and clears cached last-run summary. History survives disabling a task.
- With history disabled, completed runs exist only in the feed and are lost on restart. The cached last-run summary remains until restart.
- Schedule-trigger `maxRuns` is a separate runtime counter and works with history disabled.

### Reading runs

| Method | Paging | Filters | Notes |
| --- | --- | --- | --- |
| `tasks.runFeed` | Timestamp cursor (`from`, `until`, `order`, `limit`, returned `next`). | `taskIds`, `triggerIds`, `types`, `outcomes`. | Volatile feed. |
| `tasks.history` | Offset window (`offset`, `limit`, `total`). | Same plus time bounds, order, `includeFeed`. | `includeFeed: true` merges matching live-feed rows, dedupes run IDs, then pages. |
| `tasks.getRun` | — | — | Checks feed first, then task history. |
| `tasks.status` | — | `taskIds`. | Runtime status including `runningRunId`. |
| `tasks.get` | — | `id`. | One task definition. |

Message-trigger detail records message state; direction derives from state and is not duplicated.

## How runs behave

- **One run per task.** A trigger arriving while running is suppressed as `taskBusy`; not queued or replayed.
- **Global concurrency cap.** `taskEngine.maxConcurrentRuns` suppresses triggers as `taskLimitExceeded`.
- **Delayed run is active.** A leading delay holds the task's single-run slot and counts toward `maxConcurrentRuns`. Triggers during delay are suppressed as `taskBusy`. Leading delay applies to every start including manual, API, and child runs.
- **Time budget.** `runTimeout` counts from run start, so initial delay consumes part of it. `delayedUntil` appears in run summaries and `taskRunStarted`.
- **Disabled tasks.** Cannot be started by `tasks.fire` or HTTP hooks. History is preserved. Re-enabling starts fresh from current time.
- **Rate limit.** `maxRunsPerMinute` caps starts in a one-minute window.
- **Shutdown.** Active runs are cancelled during shutdown; gateway waits briefly for them to finish.
- **Purge.** `tasks.purgeHistory` deletes run rows without deleting the task.

## Managing tasks

- YAML edits require restart; `tasks.*`, `schedules.*`, and `commands.*` apply immediately and rewrite the catalog atomically.
- `tasks.fire` starts a manual run; `tasks.cancelRun` stops an active run.
- `tasks.runFeed`, `tasks.history`, and `tasks.getRun` read runs; `tasks.purgeHistory` clears a task's history log and feed rows.
- UI editors and run views are documented in [Web UI → Tasks](Web-UI#tasks).

### References and deletion

- Deleting a schedule or command referenced by a task is rejected with `scheduleInUse` or `commandInUse`, including `usedBy` task IDs.
- Things referenced by task triggers or Thing actions participate in `thingInUse` and block removal/renaming; invalidating updates are rejected.
- Disabled tasks still count as users.
- Services differ: removing a service or changing/clearing its alias is allowed; affected references become unresolved and editable.

## Related pages

- [API Tasks](API-Tasks) — full request/result shapes.
- [Web UI](Web-UI#tasks) — task, schedule, command, and run screens.
- [Schedules](Schedules) — the "when" side.
- [Things](Things) — Thing triggers and actions.
- [Configuration](Configuration#task-engine-taskengine) — engine limits and defaults.
- [HTTP API](HTTP-API#http-task-hooks) — HTTP hook endpoint.
- [WebSocket](WebSocket#tasks) — task notifications.
- [Persistence](Persistence) — task history storage.
