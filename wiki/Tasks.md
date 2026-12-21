# Tasks

A task is the "what should happen" part of hodeco automation. It is a reusable
recipe with three questions:

- **When?** One or more triggers start a run.
- **What?** The run executes actions in order.
- **Then?** Optional next rules can start other tasks based on the result.

Tasks are protocol-agnostic. Any protocol or transport that hodeco supports can
drive a message trigger or a message action.

Tasks live in `tasks.yaml` (see [Configuration](Configuration)). The gateway
applies changes made through the `tasks.*` methods immediately; there is no
restart.

If you are new to tasks, read [Your first task](#your-first-task), then the
sections on [triggers](#triggers), [actions](#actions), and
[next rules](#next-rules). The detailed lifecycle rules are grouped later under
[How runs behave](#how-runs-behave).

## Your first task

Let's make a task that runs on weekday evenings, polls a command, and then sends
a message. You need a command entry and a schedule entry first.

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

Here is what happens:

1. The scheduler computes the next occurrence of `before-sunset` from
   `schedules.yaml`.
2. When it fires, the task starts a run with the `schedule` trigger.
3. The `meter` action runs the executable, appends the task's own arguments
   (none here), and captures its stdout.
4. The `notify` action sends the Base64 payload to service `ZW`.
5. The run finishes with an outcome. It appears in the **Runs** view and in the
   `tasks.runFeed` feed; if the task enables the history log, the same encoded run is
   also written to the task's history partition.

To try it:

- If you edited the YAML files directly, restart hodeco and use **Run now** in
  the UI to check it immediately.
- If you used the UI editors, the changes are already active.

The easiest way to watch what happened is the **Runs** view in the Tasks tab.
Select a run to see its trigger, chain, collapsible action details, selector,
next tasks, and error (if any). Message IDs and message-trigger IDs are links
into the Messages list.

## The shape of a task

| Field | Meaning |
| --- | --- |
| `id` | Immutable ASCII slug, unique in the catalog. |
| `name` | Display name. |
| `description` | Optional note. |
| `labels` | Optional free-form labels for task-list filtering. They do not affect execution. |
| `enabled` | Disabled tasks cannot be started by `tasks.fire` or HTTP hooks. Default `true`. |
| `triggers` | When the task starts. A task can have several. |
| `actions` | What the run does, in order. |
| `next` | Which tasks to start after this run, based on the result. |
| `runTimeout` | Whole-run timeout. Default `5m`; cancellation also kills child processes. |
| `failFast` | Stop after the first failed action. Default `true`. |
| `maxRunsPerMinute` | Rate limit for starts of this task. Default `60`. |
| `history` | Opt-in persistent run history. Disabled by default. |

A minimal task needs an ID and a name. In practice you will also add at least
one action; a task with no actions finishes without doing anything. Triggers are
optional if you only start it with `tasks.fire`. HTTP hooks need an `http`
trigger entry of their own.

```yaml
tasks:
  - id: ping-controller
    name: Ping controller
    actions:
      - id: ping
        command: ping-controller
```

## Labels

Labels organize a large task list. They are optional, free-form strings; a task
can have several. The task list shows them in a **Labels** column and filters by
them with OR semantics: selecting `lighting` and `automated` shows tasks that
have either label. The task search does not match labels.

Labels never change how a task runs and do not affect history. A task can have up
to 32 labels, each up to 32 characters, and labels must be unique within a task
case-insensitively.

Tools that create tasks through `tasks.add` should pass a label such as
`automated` or their own name so the admin can find their tasks:

```json
{
  "i": "1",
  "q": "tasks.add",
  "p": {
    "name": "Imported porch rule",
    "labels": ["automated", "n8n"]
  }
}
```

## Triggers

Triggers are the "when". A task can have more than one, and each trigger has an
`id` that is used in run history and filters. Only one HTTP trigger is allowed
per task.

### Schedule trigger

Reference a schedule from `schedules.yaml`:

```yaml
triggers:
  - id: sunset
    type: schedule
    schedule: before-sunset
    maxRuns: 365
```

`maxRuns` is an optional cap on actual starts for this trigger. It is counted in
memory and resets on gateway restart, task re-enable, and history log purge. See
[Schedules](Schedules) for the schedule itself.

### Message trigger

A message trigger starts the task when an incoming or outgoing message matches
its filters:

```yaml
triggers:
  - id: motion
    type: message
    when: settled          # settled | new | stateChanged
    states: [incoming]
    protocols: [zwave]
    payload: { offset: 2, bytes: "ABM=" }
```

The filter fields work like `messages.list`: values within one list are ORed,
different fields are ANDed, and payload expressions use the shared evaluator.

| `when` value | Fires… |
| --- | --- |
| `settled` | For incoming messages at registration, and for outgoing messages once they reach a terminal state. |
| `new` | When the message is first registered. |
| `stateChanged` | On each state transition. |

`states` and `directions` narrow the match. `protocols`, `transports`,
`services`, and `payload` filter the source and contents. Task message triggers
ignore raw ZigBee ASH link frames; only EZSP and other protocol data messages can
start a task.

In the task editor, a new Z-Wave payload condition starts on the incoming
`ApplicationCommandHandler` frame with no command class or command selected.
Selecting either one enables its match switch automatically. Incoming messages
are registered once, so `stateChanged` cannot match them: use `settled` or `new`
for device reports.

Opening a payload filter keeps every stored condition raw; recognition is
explicit. Use **Recognize Z-Wave…** on a raw condition card, or **Recognize as Z-Wave
message** in the condition editor, to try the matcher. An exact single
interpretation opens in the frame editor; when several frame layouts produce the
same bytes, the editor asks which one to show and lists the matched byte offsets
for each choice. Choosing an interpretation never changes the byte pattern, and
nothing is applied until the condition is saved. Only exact equivalents are
offered: fields that the stored trigger does not match remain wildcards, so some
frame types or command fields cannot appear. Multiple byte ranges in one
condition are ANDed and must all fit the same frame; separate OR conditions are
recognized independently.

### Thing trigger

A Thing trigger watches one Thing property change or one decoded Thing event:

```yaml
triggers:
  - id: cold
    type: thing
    thing: hallway-thermostat
    property: temperature
    conditions:
      - op: lt
        value: 18
    mode: enter        # enter | match (default enter, only with conditions)
    for: 30s           # optional positive settle duration
  - id: scene
    type: thing
    thing: hallway-dimmer
    event: scene
    conditions:
      - field: scene
        op: eq
        value: 2
```

Property triggers fire on decoded Thing property changes, including optimistic
writes (source `2`). Unchanged polls or reports do not fire. Without conditions
the trigger fires on every changed value; with conditions they are ANDed, `eq`
/ `ne` apply to scalar schemas, and `gt` / `gte` / `lt` / `lte` require numeric
schemas. `mode: enter` (the default with conditions) fires once on each
false-to-true transition, seeded from restored latest values on
startup/recompile; `mode: match` fires on every matching new value. `for`
delays firing until the
condition/value stays stable for that duration (enter/unconditional only;
disallowed with `match`); pending timers are memory-only and dropped on restart
or config reload.

Event triggers fire only for incoming decoded device events, with conditions
ANDed over top-level fields (omit `field` for scalar event data); `mode` and
`for` are not allowed on event triggers. Trigger context (Thing, capability,
current value or event data, time, source/messageId where applicable) is stored
in run history and in command stdin as `run.trigger`. In the task editor,
Thing condition values use schema-typed controls with units and validation:
enum and boolean values are dropdowns, numeric values use bounded inputs, and
array/object values use structured controls, all with the standard previous
value (`was:`) and Reset behavior. Object event data field pickers list the
event codec's schema fields with their types. When an event data schema is
unavailable, conditions cannot be added and the editor explains why instead of
offering a free-form field.

### HTTP trigger

```yaml
triggers:
  - id: hook
    type: http
    methods: [POST]
    secret: optional
```

The hook URL is `/api/hooks/{taskId}` and remains stable because task IDs are
immutable. The optional shared secret is sent in `X-Hodeco-Secret`. A successful
start returns `202` with `{"id":"<run uuid>"}`; `401` means a bad secret, `409`
means the task is disabled or busy, `413` means the payload is too large, and
`429` means a rate or concurrency limit. See [HTTP API](HTTP-API) for the
request shapes.

### Manual and API runs

Manual and API runs use `tasks.fire`. They do not need a trigger entry. Every
`tasks.fire` run is recorded with the `manual` trigger type. The optional
`triggerId` only replaces the history trigger ID (default `manual`) and must
name an existing configured trigger.

### Child runs

Runs started by next rules use the `task` trigger type and inherit the parent
trigger payload. They carry the parent run, chain, depth, and rule in
metadata/history.

## Actions

Actions run sequentially. There are six kinds: command, message, delay,
task enabled, Thing write, and Thing invoke. The first four are unchanged; the
Thing actions are described below.

### Run a command

```yaml
actions:
  - id: meter
    command: meter
    args: ["--format", "json"]
    output: capture       # ignore | capture
```

The command must exist in `commands.yaml`. hodeco runs it as the service
account. The catalog arguments come first, then the task arguments, each as a
separate argv entry. One JSON document is written to stdin; for Thing triggers
it includes the full serialized trigger under `run.trigger` plus the existing
`payload`, `metadata`, and `actions` fields.

With `output: capture`, stdout is captured up to 8 KiB per run. Captured stdout
is raw bytes; the JSON API represents it as a Base64 string. `stderr` is not
captured. Selector stdin includes each action's Base64 `output` and
`outputTruncated` flag.

### Send a message

```yaml
actions:
  - id: notify
    message:
      service: { alias: ZW }
      payload: "AQID"
      ttl: 30s
```

Message payloads are Base64-encoded bytes in JSON and YAML. In the UI, message
actions are configured with the Send message builder; service, payload, and TTL
are stored on the action. Z-Wave payloads are decoded back into the builder when
possible; other payloads open as Raw message. The builder's Raw message field is
the escape hatch for payloads that are not generated from a protocol operation.

`ttl` is optional. Omit it to inherit the service's `outgoingMaxTTL` (30 s by
default); set it to `0 s` to disable expiry.

Z-Wave SendData actions store their concrete callback ID in the payload; the
builder starts new frames with a random nonzero ID and allows editing `0..=255`.
Callback ID `0` is allowed and disables completion reporting. The service sends
the stored payload and checksum unchanged. Existing task files with an
`options` block on message actions must remove that block.

### Delay

```yaml
actions:
  - id: settle
    delay: 5s
    jitter: 30s      # optional
```

A delay action pauses the run before the next action. It can be placed anywhere
in the action list, so it also controls spacing between other actions. The wait
is part of `runTimeout`. Jitter is a positive magnitude in `±jitter` form and
must not exceed the delay. A task's delay actions must total less than
`runTimeout`.

When the first action is a delay, the run summary and `taskRunStarted`
notification still expose `delayedUntil`, so the Runs view shows a **Delayed**
state until the initial wait ends.

### Enable or disable a task

```yaml
actions:
  - id: pause-pump
    taskEnabled:
      task: pump
      enabled: false
```

This changes the target task's `enabled` flag and saves `tasks.yaml`. It is a
no-op when the target is already in the requested state. Disabling a task does
not cancel an already active run. A task may enable or disable itself; only next
rules reject direct self-targets.

### Write Thing properties

```yaml
actions:
  - id: warm
    thingWrite:
      - thing: hallway-thermostat
        property: setpoint
        value: 22.0
      - thing: hallway-dimmer
        property: level
        value: 80
```

`thingWrite` accepts 1..256 explicit targets `{thing, property, value}`; multiple
properties per Thing are allowed, duplicate `(thing, property)` pairs are
rejected, and values are validated against the effective codec schema. One
entry uses unicast; multiple entries use the bulk planner (`SendDataMulti` where
valid, split into chunks). Accepted/enqueued writes succeed immediately with
optimistic property updates; any rejection fails the action while accepted
writes stay optimistic and are not rolled back. Per-target results and batches
are recorded in the run.

### Invoke a Thing action

```yaml
actions:
  - id: toggle
    thingInvoke:
      thing: hallway-dimmer
      action: toggle
      input: null
```

`thingInvoke` targets one Thing capability and validates optional `input` against
the action input schema. It succeeds on enqueue acceptance, has no output, and
does not apply a synchronous optimistic property update (state-engine outgoing
match rules may update property probes later).

### Failure and cancellation

- With `failFast: true` (the default), the run stops after the first failed
  action. Skipped actions are not written to history.
- `runTimeout` cancels the run and its child processes. It covers the whole run,
  including delay actions.
- `tasks.cancelRun` stops an active run by task and run ID. Cancellation kills a
  running command process, interrupts a delay, skips the remaining actions, and
  prevents its next rules from starting new tasks. Already-started child runs are
  not cancelled. The run is recorded as `cancelled` with a "run cancelled by
  user" error, which distinguishes it from a `runTimeout` cancellation.
- Delay actions do not affect `allSucceeded`, `anyFailed`, or `allFailed`; the
  other action kinds do.

## Next rules

Next rules run after the actions finish. They can start other tasks based on the
outcome:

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

| Condition | Starts the target when… |
| --- | --- |
| `always` | The run reaches the next-rule step, regardless of outcome. |
| `allSucceeded` | Every action succeeded. |
| `anyFailed` | At least one action failed. |
| `allFailed` | Every action failed. |
| `command-result` | A selector command's exit code maps to a configured case. |

`command-result` runs the selector command. Exit codes `0..254` select a case;
`255` is a reserved selector error. Timeout, signal, spawn failure, and
cancellation are errors. An unmatched `0..254` starts nothing and is not an
error. A selector error marks the whole run failed. There is at most one
`command-result` rule per task.

Targets are deduplicated per parent run, and only children that actually start
are recorded in the parent history. `maxChainDepth` and `maxFanOut` bound
chains; both are set in `taskEngine`.

A task cannot name itself directly in `tasks` or in a `cases` target list.
Indirect loops through other tasks are allowed, for example `A → B → A`.

Runs record **skippedNext** entries for targets that matched a rule but could
not start, with one of these reasons: target missing, target disabled, fan-out
limit, chain-depth limit, target busy, target rate limit, global run limit,
payload too large, or trigger not found. Unmatched conditions and duplicate
targets are not recorded; cancellation stops evaluation and does not create
skipped entries.

## Runs: the live feed and history

There are two places to see completed runs, and they answer different questions.

| | In-memory run feed | Per-task history |
| --- | --- | --- |
| What it is | A bounded buffer of recent completed runs from every task. | An opt-in segmented partition per task. |
| Survives restart? | No. | Yes. |
| Default | Always on. | Off. |
| Limits | 1,000 runs and 4 MiB. | `history.maxRows` and `history.maxSize` per task. |
| API | `tasks.runFeed` | `tasks.history` |
| UI | **Runs** view | **History log** action on a task |

The feed holds the most recent completed runs up to 1,000 runs and 4 MiB. The
oldest run is evicted when either limit is exceeded. Feed rows are full run
records, so `tasks.getRun` can resolve recent detail without reading the task's
history partition. The feed clears on restart.

The per-task History view asks `tasks.history` to merge matching feed rows with
`includeFeed: true`. Duplicate run IDs are returned once, so recent runs appear
even when the task has no history partition. Those feed rows still disappear on
restart unless the task writes them to history.

Task history is separate and opt-in. Set `history.maxRows` greater than zero to
enable it; `maxSize` must then be at least 1 KiB. Enabling it from the task
editor starts with 200 rows / 100 KiB; existing tasks keep their configured
limits.

When enabled, each task owns a `.hseg` partition under `history.tasks.dir`
(`tasks/` by default). Runs include trigger metadata/payload, executed actions,
selector result, started next tasks, chain information, and the error. Persistent
rows are not retained in service memory. `tasks.history` reads only the
`RUN_CORE` summary block for list pages; `tasks.getRun` decodes the full record
only after finding the run ID. Retention deletes the oldest sealed segments and
rewrites the boundary segment so `maxRows`/`maxSize` are enforced exactly.
`tasks.purgeHistory` deletes the partition, removes
that task's feed rows, resets `maxRuns` counters, and clears the cached last-run
summary. History rows survive disabling a task.

With history disabled, completed runs exist only in the feed and are lost on
restart. The in-process last-run summary remains until restart.
Schedule-trigger `maxRuns` is a separate runtime counter and still works when
history is disabled.

### Reading runs through the API

`tasks.runFeed` keeps timestamp-cursor paging. The request takes inclusive
`from`, exclusive `until`, `order`, and `limit`; the response returns an optional
complete `next` bound pair. It has no manual page count. By contrast,
`messages.list` and `tasks.history` use `offset` windows and return a matching
`total`.

`tasks.history` reads history partitions as an absolute window: `offset` and
`limit` select rows in the requested `order`, and the response includes `total`
instead of a `next` cursor. It supports task, trigger, trigger type, outcome,
time, and order filters. With `includeFeed: true`, matching rows from the live
feed are merged in and deduplicated by run ID before paging. The full-page
history log view sets this flag and exposes trigger type, outcome, and period filters
through these request fields rather than filtering a local copy of the file.

`tasks.get` returns one task definition. `tasks.status` reports runtime status,
including `runningRunId` while a run is active. `tasks.getRun` checks the feed
first, then the task's history partition.

Message-trigger detail records the message `state`; direction is derived from
that state and is not duplicated in run results or history partitions.

## How runs behave

These rules are the ones that matter when a task does not behave the way you
expected.

- **One run per task.** Only one run is active per task. A trigger that arrives
  while the task is running is suppressed as `taskBusy`; it is not queued or
  replayed.
- **Global concurrency cap.** `taskEngine.maxConcurrentRuns` suppresses triggers
  as `taskLimitExceeded`.
- **Delay actions and jitter.** A Delay action pauses the run where it appears.
  Its optional `jitter` adds a deterministic symmetric offset, so that wait is
  `delay ± jitter`. Jitter must not exceed the delay. Each delay plus jitter is
  capped at 24 hours, and all delay actions together must total less than
  `runTimeout`.
- **A delayed run is already active.** It holds the task's single-run slot and
  counts toward `maxConcurrentRuns`. Triggers that arrive during the delay are
  suppressed as `taskBusy`. A leading delay applies to every start, including
  manual, API, and task-to-task child runs.
- **Time budget.** `delayedUntil` in run summaries and `taskRunStarted`
  notifications identifies when the initial leading delay ends. `runTimeout`
  counts from the run's start, so the wait consumes part of the run budget.
- **Disabled tasks.** Disabled tasks cannot be started by `tasks.fire` or HTTP
  hooks. History is preserved. Enabling a task starts fresh from the current
  time.
- **Rate limit.** `maxRunsPerMinute` caps how often a task can start in a
  one-minute window.
- **Shutdown.** Active runs are cancelled during service shutdown and the
  gateway waits briefly for them to finish before exiting.
- **Purge.** `tasks.purgeHistory` deletes a task's run rows without deleting the
  task.

### Delay actions and jitter in practice

```yaml
actions:
  - id: settle
    delay: 5m
    jitter: 30s
```

`delay` is required in a delay action; `jitter` is optional. With this example,
the run waits between 4m30s and 5m30s before the next action. The wait
is part of the run, so the total of all delay actions must be less than
`runTimeout`. The configuration validator and the task editor both check the
limits.

## Managing tasks

### In the UI

The **Tasks** tab contains Tasks, Schedules, Commands, and Runs.

The task list uses text actions (`Edit`, `Run`, `Cancel`, `History log`, `Delete`),
keeps its status row visible, and renders empty/filter states inside the table
area. Cancel is enabled only while the task is running. The header shows the
last and next run plus suppressed counts. **Run now** is disabled while the task
is disabled or already running.

The task editor is a full-page view with **General**, **Triggers**, **Actions**,
**Next**, and **Limits & History log** sections. All sections use structured
controls rather than JSON textareas. Thing trigger and action editors provide
Thing/property/event/action pickers, schema-typed condition values, enter/match
mode, settle-for durations with visible inline help, thingWrite target rows
with schema-typed value controls and units, and thingInvoke schema-typed action
inputs; actions with no input schema say so and offer no input control. Run
details render Thing triggers, writes, invoke errors, and batches. **Limits &
History log** can reset defaults.

The **Runs** view is a windowed chronological feed: oldest first, newest last.
It shows 200 rows at a time and keeps at most 1,000 local rows. Scrolling to the
top loads older rows; scrolling to the bottom loads newer rows. New runs
autoscroll only while you are at the bottom; otherwise the pending-run counter
stays visible.

Filters are task, trigger type, outcome (including **Running**), and period
(including **All time**). Running rows appear at the bottom with a spinner. The
**Control** column holds **Cancel** for a running row. Running and completed
rows share one selection model: click a row to toggle the bottom detail pane,
and **Esc** or **Close** clears it. With a running row selected, Tab moves focus
to that row's **Cancel** action. Running detail also offers **Cancel run**.

The task row's **History log** action opens a full-page per-task history log backed by
`tasks.history` with `includeFeed: true`, so recent in-memory runs are visible
even when the task has no persistent history. It uses a 500-row window with an
absolute row cursor, the same chronology, keyboard navigation, selection, and
bottom autoscroll as Runs, and scrolls horizontally when the window is too
narrow for all columns.
Trigger, trigger ID, trigger type, outcome, and period filters are sent to
`tasks.history`; history rows are never loaded wholesale to filter them in the
UI. Selecting a row fetches the full run with `tasks.getRun` and shows it in the
bottom detail pane. Run
details are grouped into General, Trigger, Actions, Selector, Next tasks, Error,
and Raw JSON sections; all sections are collapsible.

### From a file or the API

- Edit `tasks.yaml` and restart, or use the `tasks.*` methods to apply
  immediately.
- `tasks.add`, `tasks.update`, and `tasks.remove` rewrite the catalog file
  atomically.
- `tasks.fire` starts a manual run.
- `tasks.cancelRun` stops an active run.
- `tasks.runFeed`, `tasks.history`, and `tasks.getRun` read runs.
- `tasks.purgeHistory` clears a task's history log and feed rows.

### References and deletion

Commands and schedules are shared catalogs. Deleting a schedule or command that
is still referenced by a task is rejected with `scheduleInUse` or
`commandInUse`; the error includes the task IDs. Things referenced by task
triggers or Thing actions participate in `thingInUse` (40) and block removal or
capability renames; updating a Thing in a way that invalidates an existing
task's condition or action value is also rejected. Disabled tasks still count as
users. Services are different: removing a service or changing/clearing its
alias is allowed, and affected Thing/state/task references become unresolved and
editable until fixed.

## Related pages

- [Schedules](Schedules) — the "when" side in detail.
- [Things](Things) — Thing property/event triggers and Thing actions in detail.
- [Configuration](Configuration) — `tasks.yaml`, `commands.yaml`, and the task
  engine limits.
- [HTTP API](HTTP-API) — `tasks.*` methods and HTTP hooks.
- [WebSocket](WebSocket) — `taskRunStarted`, `taskRunFinished`, and
  `taskRunDropped` notifications.
- [Persistence](Persistence) — how task history is stored on disk.
