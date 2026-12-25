# API Tasks

Task CRUD, runs, run history, and the command catalog.

Common errors for every method: `invalidParams`, `internalError`, `serverShuttingDown`.

Shared types: [TaskDefinition](API-Types#taskdefinition), [NextRule](API-Types#nextrule), [CommandDefinition](API-Types#commanddefinition), [ServiceRef](API-Types#serviceref), [ServiceKey](API-Types#servicekey), [PayloadExpr](API-Types#payloadexpr), [MessageTimeRange](API-Types#messagetimerange). See [Tasks](Tasks) for run semantics and [HTTP API](HTTP-API#paging) for paging.

## Compact rows

```text
TaskRow = { id: string, valid?: boolean }
TriggerRow = { ti: integer, id: string, type: TriggerType }
RunRow = {
  i: uuid, t: timestamp, s: timestamp, e: timestamp, d?: timestamp,
  ti: integer, tg: integer, o: RunOutcome, a: integer, n: integer, x?: string
}
TaskStatusRow = {
  id: string, valid?: boolean, running?: boolean, runningRunId?: uuid,
  lastRun?: RunSummary, next?: NextFire,
  suppressedRuns?: integer, lastSuppressedReason?: string
}
CommandStatusRow = { id: string, valid?: boolean, usedBy?: string[] }
```

- `RunRow`: `ti` indexes the response `tasks` table, `tg` indexes `triggers`; `t`/`s`/`e`/`d` are `time`, `startedAt`, `finishedAt`, `delayedUntil`; `o`/`a`/`n`/`x` are outcome, action count, next count, error.
- `TriggerRow.ti` is the row's index in the `triggers` table.
- `valid: false` marks unknown IDs.

```text
RunSummary = {
  id: uuid, taskId: string, time: timestamp, startedAt: timestamp,
  delayedUntil?: timestamp, finishedAt: timestamp,
  trigger: { id: string, type: TriggerType },
  outcome: RunOutcome, actionCount: integer, nextCount: integer, error?: string
}
NextFire = {
  at: timestamp, triggerId: string, triggerType: TriggerType, scheduleId?: string
}
```

## Task list row

`tasks.list` returns compact list rows with services replaced by indices.

```text
TaskListRow = {
  id: string, name: string, description: string, labels?: string[],
  enabled: boolean, failFast: boolean, runTimeout: ms, maxRunsPerMinute: integer,
  history: { maxBytes: bytes, maxRows: integer },
  triggers: TaskTriggerListRow[], actions: TaskActionListRow[], next: NextRule[]
}
TaskTriggerListRow =
  { type: "message", id: string, when: MessageTriggerWhen, states?: MessageState[],
    directions?: MessageDirection[], protocols?: ProtocolId[],
    transports?: TransportId[], services?: integer[], payload?: PayloadExpr }
| { type: "schedule", id: string, schedule: string, maxRuns?: integer }
| { type: "http", id: string, methods?: HttpMethod[], secret?: string }
| { type: "thing", id: string, thing: string, property?: string, event?: string,
    conditions?: ThingCondition[], mode?: ThingTriggerMode, for?: ms }
TaskActionListRow = {
  id: string, command?: string, args?: string[], output: OutputMode,
  message?: { service: integer, payload: base64, ttl?: ms },
  delay?: ms, jitter?: ms, taskEnabled?: { task: string, enabled: boolean },
  thingWrite?: { thing: string, property: string, value: any }[],
  thingInvoke?: { thing: string, action: string, input?: any }
}
```

`services` and `message.service` index the response `services` table.

## `tasks.list`

- **Params:** none.
- **Result:** `{ services: ServiceKey[], tasks: TaskListRow[] }`
- **Errors:** none specific.

## `tasks.get`

- **Params:** `{ id: string }`
- **Result:** [TaskDefinition](API-Types#taskdefinition)
- **Errors:** `taskNotFound` (`p.taskId`).

Service references are returned in canonical key form.

## `tasks.add`

- **Params:** [TaskDefinition](API-Types#taskdefinition)
- **Result:** empty.
- **Errors:** `invalidParams`, `alreadyExists`, `configWriteFailed`.

Generates `id` from `name` when omitted. Writes `tasks.yaml` and applies immediately.

## `tasks.update`

- **Params:** [TaskDefinition](API-Types#taskdefinition)
- **Result:** empty.
- **Errors:** `invalidParams`, `taskNotFound`, `configWriteFailed`.

Full replacement; task ID cannot change.

## `tasks.remove`

- **Params:** `{ id: string }`
- **Result:** empty.
- **Errors:** `taskNotFound`, `taskBusy`, `configWriteFailed`.

Removes the task, its history partition, and its feed rows. Fails while the task has an active run.

## `tasks.fire`

- **Params:** `{ taskId: string, triggerId?: string, payload?: base64, metadata?: { [name]: any } }`
- **Result:** `{ id: uuid }` — new run ID.
- **Errors:** `taskNotFound`, `taskDisabled`, `taskBusy`, `taskLimitExceeded`, `taskRateLimited`, `triggerNotFound`, `payloadTooLarge`.

Starts a manual run. `triggerId` replaces the history trigger ID (default `manual`) and must name an existing trigger. `payload` and `metadata` are passed to the run.

## `tasks.cancelRun`

- **Params:** `{ taskId: string, runId: uuid }`
- **Result:** empty.
- **Errors:** `runNotFound` (`p.taskId`, `p.runId`).

Cancels an active run. Completed feed rows are not cancellable.

## `tasks.status`

- **Params:** `{ taskIds?: string[] }`
- **Result:** `{ tasks: TaskStatusRow[] }`
- **Errors:** none specific.

Empty `taskIds` returns all tasks. `running` is omitted when false; `suppressedRuns` is omitted when zero.

## `tasks.history`

- **Params:** `{ taskIds?: string[], triggerIds?: string[], types?: TriggerType[], outcomes?: RunOutcome[], from?: timestamp, until?: timestamp, order?: MessageOrder, limit?: integer, offset?: integer, includeFeed?: boolean }`
- **Result:** `{ tasks: TaskRow[], triggers: TriggerRow[], runs: RunRow[], total: integer }`
- **Errors:** none specific.

Reads persistent per-task history with offset paging. With `includeFeed: true`, matching live-feed rows are merged and deduplicated by run ID before paging. Filter arrays are applied before paging.

## `tasks.runFeed`

- **Params:** `{ taskIds?: string[], triggerIds?: string[], types?: TriggerType[], outcomes?: RunOutcome[], from?: timestamp, until?: timestamp, order?: MessageOrder, limit?: integer }`
- **Result:** `{ tasks: TaskRow[], triggers: TriggerRow[], runs: RunRow[], next?: MessageTimeRange }`
- **Errors:** none specific.

Reads the volatile in-memory recent-run feed using timestamp cursor paging. Pass the returned `next` pair back unchanged to fetch the following page. The feed clears on restart.

## `tasks.getRun`

- **Params:** `{ taskId: string, runId: uuid }`
- **Result:** `TaskRun`
- **Errors:** `runNotFound` (`p.taskId`, `p.runId`).

Checks the run feed first, then the task's history partition.

```text
TaskRun = {
  id: uuid, taskId: string, time: timestamp, startedAt: timestamp,
  delayedUntil?: timestamp, finishedAt: timestamp,
  trigger: RunTrigger, outcome: RunOutcome, chain: RunChain,
  actions: RunAction[], selector?: SelectorResult,
  nextTasks: NextTaskRecord[], skippedNext?: NextSkipRecord[],
  error?: RunError
}
RunChain = { chainId: uuid, parentRunId?: uuid, depth: integer }
RunError = { stage: RunStage, message: string }
NextTaskRecord = {
  taskId: string, runId: uuid, rule: NextConditionCode, selectorExitCode?: integer
}
NextSkipRecord = {
  taskId: string, rule: NextConditionCode, selectorExitCode?: integer, reason: NextSkipReason
}
SelectorResult = {
  commandId: string, executable: string, args: string[], exitCode?: integer,
  outcome: SelectorOutcome, error?: string
}
```

### RunTrigger

Serialized flat with numeric `type: TriggerType`:

```text
{ type: 0, id: string, m: uuid, at: timestamp, service: ServiceRef,
  s: MessageState, p?: base64 }
{ type: 1, id: string, schedule: string, at: timestamp }
{ type: 2, id: string, method: 0 | 1, path: string, query?: string, remote?: string,
  headers?: { [name: string]: string }, p?: base64 }
{ type: 3, id: string, p?: base64, metadata?: { [name: string]: any } }
{ type: 4, id: string, rule: NextConditionCode, p?: base64 }
{ type: 5, id: string, thing: string, property: string, value: any, previous?: any,
  source: StateSource, time: timestamp, messageId?: uuid }
{ type: 5, id: string, thing: string, event: string, data: any,
  time: timestamp, messageId: uuid }
```

Type `0` = message, `1` = schedule, `2` = HTTP, `3` = manual, `4` = task child run, `5` = Thing property or Thing event.

### RunAction

```text
RunAction = {
  id: string, startedAt: timestamp, finishedAt: timestamp, status: ActionOutcome,
  command?: RunCommandAction, message?: RunMessageAction, delay?: RunDelayAction,
  taskEnabled?: RunTaskEnabledAction, thingWrite?: RunThingWriteAction,
  thingInvoke?: RunThingInvokeAction, error?: string
}
RunCommandAction = {
  commandId: string, executable: string, args: string[], exitCode?: integer,
  stdout?: base64, outputTruncated: boolean
}
RunMessageAction = {
  service: ServiceRef, payload: base64, messageId?: uuid, ttl?: ms
}
RunDelayAction = { duration: ms, jitter?: ms }
RunTaskEnabledAction = { taskId: string, enabled: boolean, changed: boolean }
RunThingWriteAction = {
  writes: { thing: string, property: string, value: any, batch?: integer,
            messageId?: uuid, errorCode?: integer, error?: string }[],
  batches?: { network: string, protocol: integer, mode: integer, count: integer,
              messageId: uuid, time: timestamp, state: MessageState }[]
}
RunThingInvokeAction = {
  thing: string, action: string, input?: any, messageId?: uuid,
  errorCode?: integer, error?: string
}
```

## `tasks.purgeHistory`

- **Params:** `{ id: string }`
- **Result:** empty.
- **Errors:** `taskNotFound`, `taskBusy`, `internalError`.

Deletes the task's history partition, removes its feed rows, resets rate and `maxRuns` counters, and clears the cached last-run summary.

## `commands.list`

- **Params:** none.
- **Result:** `{ commands: CommandDefinition[] }`
- **Errors:** none specific.

## `commands.get`

- **Params:** `{ id: string }`
- **Result:** [CommandDefinition](API-Types#commanddefinition)
- **Errors:** `commandNotFound` (`p.commandId`).

## `commands.add`

- **Params:** [CommandDefinition](API-Types#commanddefinition)
- **Result:** empty.
- **Errors:** `invalidParams`, `alreadyExists`, `configWriteFailed`.

Generates `id` from `name` when omitted. Requires non-empty `executable`, `timeout > 0`, non-empty `workingDir` when set, and no NUL bytes in `args`.

## `commands.update`

- **Params:** [CommandDefinition](API-Types#commanddefinition)
- **Result:** empty.
- **Errors:** `invalidParams`, `commandNotFound`, `configWriteFailed`.

Full replacement; effective command ID must exist.

## `commands.remove`

- **Params:** `{ id: string }`
- **Result:** empty.
- **Errors:** `commandNotFound`, `commandInUse` (`p.commandId`, `p.usedBy`), `configWriteFailed`.

Deletion is blocked while any task references the command.

## `commands.status`

- **Params:** `{ commandIds?: string[] }`
- **Result:** `{ commands: CommandStatusRow[] }`
- **Errors:** none specific.

Empty `commandIds` returns all commands. Unknown IDs return `valid: false`.

## Related pages

- [API Types](API-Types) — task and command definitions, triggers, actions, next rules.
- [Tasks](Tasks) — task behavior, runs, and history.
- [Schedules](Schedules) — schedule triggers referenced by tasks.
- [API Schedules](API-Schedules) — schedule catalog methods.
- [WebSocket](WebSocket) — `tasks` topic notifications.
