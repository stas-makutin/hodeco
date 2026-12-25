# API Schedules

Schedule catalog, shared defaults, occurrence preview, and solar preview.

Common errors for every method: `invalidParams`, `internalError`, `serverShuttingDown`.

Shared types: [ScheduleDefinition](API-Types#scheduledefinition), [SolarEvent](API-Types#enums), [OccurrenceKind](API-Types#enums). See [Schedules](Schedules) for rule semantics.

## Types

```text
Location = [latitude, longitude] | [latitude, longitude, elevation]
          // input also accepts { latitude, longitude, elevation? }
ScheduleDefaults = {
  location?: Location,
  timezone?: string,
  systemTimezone?: string
}
ScheduleOccurrence = {
  at: timestamp,
  local: string,
  kind: OccurrenceKind,
  repeatIndex?: integer,
  skipped?: boolean,
  reason?: OccurrenceSkipReason
}
ScheduleStatusRow = {
  id: string,
  valid?: boolean,
  next?: ScheduleOccurrence,
  usedBy?: string[]
}
SolarPreviewEvent = {
  event: SolarEvent,
  at?: timestamp,
  local?: string
}
```

- `local` is the occurrence time formatted in the schedule timezone.
- `repeatIndex` is one-based and appears on repeat occurrences.
- `skipped` is present only for filtered preview candidates; `reason` explains the skip.
- `valid: false` marks unknown schedule IDs.

## `schedules.list`

- **Params:** none.
- **Result:** `{ defaults: ScheduleDefaults, schedules: ScheduleDefinition[] }`
- **Errors:** none specific.

`defaults.systemTimezone` is the resolved host timezone used when no timezone default is configured.

## `schedules.get`

- **Params:** `{ id: string }`
- **Result:** [ScheduleDefinition](API-Types#scheduledefinition)
- **Errors:** `scheduleNotFound` (`p.scheduleId`).

## `schedules.add`

- **Params:** [ScheduleDefinition](API-Types#scheduledefinition)
- **Result:** empty.
- **Errors:** `invalidParams`, `alreadyExists`, `configWriteFailed`.

Generates `id` from `name` when omitted. Writes `schedules.yaml` and applies immediately.

## `schedules.update`

- **Params:** [ScheduleDefinition](API-Types#scheduledefinition)
- **Result:** empty.
- **Errors:** `invalidParams`, `scheduleNotFound`, `configWriteFailed`.

Full replacement; schedule ID must exist.

## `schedules.remove`

- **Params:** `{ id: string }`
- **Result:** empty.
- **Errors:** `scheduleNotFound`, `scheduleInUse` (`p.scheduleId`, `p.usedBy`), `configWriteFailed`.

Deletion is blocked while any task references the schedule.

## `schedules.status`

- **Params:** `{ scheduleIds?: string[] }`
- **Result:** `{ schedules: ScheduleStatusRow[] }`
- **Errors:** none specific.

Empty `scheduleIds` returns all schedules. Unknown IDs return `valid: false`.

## `schedules.preview`

- **Params:** `{ schedule: ScheduleDefinition, limit?: integer }`
- **Result:** `{ occurrences: ScheduleOccurrence[] }`
- **Errors:** `invalidParams`.

Computes future occurrences for a draft schedule without saving it. `limit` defaults to `20` and is clamped to `1..100`. Empty `id`/`name` default to `preview`/`Preview`. The result includes skipped allow/deny candidates and their reasons.

## `schedules.setDefaults`

- **Params:** `{ location: Location | null, timezone: string | null }`
- **Result:** empty.
- **Errors:** `invalidParams`, `configWriteFailed`.

Both fields are required and nullable. `location: null` clears the shared location; `timezone: null` inherits the host timezone. Validates every existing schedule against the new defaults before writing `schedules.yaml`.

## `schedules.solarPreview`

- **Params:** `{ location: Location, date: "YYYY-MM-DD", timezone?: string }`
- **Result:** `{ date: string, timezone: string, events: SolarPreviewEvent[] }`
- **Errors:** `invalidParams`.

Returns one entry for each solar event (`sunrise`, `sunset`, `dawn`, `dusk`, `noon`, `nadir`). Events that do not occur on that date omit `at` and `local`. Without `timezone`, uses the configured schedule default or host timezone.

## Related pages

- [Schedules](Schedules) — rules, repeats, daylight saving, and UI.
- [API Types](API-Types) — `ScheduleDefinition` and enums.
- [API Tasks](API-Tasks) — tasks that reference schedules.
- [Configuration](Configuration#schedule-catalog-schedulesyaml) — `schedules.yaml` defaults.
