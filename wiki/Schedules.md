# Schedules

A schedule answers **when**. It is a reusable recurrence definition in `schedules.yaml`; a task's schedule trigger references it by ID. Occurrences are computed in the gateway process; the browser displays previews and next times.

Wire shapes are in [API Schedules](API-Schedules) and [API Types](API-Types#scheduledefinition). UI controls are in [Web UI → Schedules](Web-UI#schedules).

## Examples

**Every weekday at 09:00**

```yaml
schedules:
  - id: weekday-morning
    name: Weekday morning
    at: "09:00"
    days: [mon, tue, wed, thu, fri]
```

**15 minutes before sunset with two repeats**

```yaml
schedules:
  - id: before-sunset
    name: Before sunset
    at: "sunset - 15m"
    repeatAt: [30m, 1h]
```

**Every third day at 09:00**

```yaml
schedules:
  - id: every-third-day
    name: Every third day
    from: 2026-01-01
    at: "09:00"
    every: 3d
```

**One-shot**

```yaml
schedules:
  - id: once
    name: One time
    from: 2026-06-01T12:00:00
```

A task references the schedule by ID:

```yaml
# tasks.yaml
triggers:
  - id: sunset
    type: schedule
    schedule: before-sunset
    maxRuns: 365
```

`maxRuns` is optional and caps actual starts for that trigger. See [Tasks](Tasks#schedule-trigger).

## Shared defaults

Top-level `location` and `timezone` are defaults for every schedule:

```yaml
location: [52.52, 13.405, 34]   # lat, lon, elevation m
timezone: Europe/Berlin
```

A schedule can override either. Location is used for solar events; timezone for local times and date filters. Without a timezone hodeco uses the configured default, then the host timezone, then UTC. Clearing the shared location is rejected while any schedule needs it for solar events.

## Fields

```yaml
schedules:
  - id: before-sunset
    name: Before sunset
    timezone: Europe/Berlin
    location: [52.52, 13.405, 34]
    from: 2026-01-01
    until: 2026-12-31
    at: "sunset - 15m"
    days: [mon, tue, wed, thu, fri]
    jitter: 30s
    repeatAt: [30m, 1h]
```

| Field | Meaning |
| --- | --- |
| `id` | Immutable slug `[a-z][a-z0-9_-]{0,63}`, unique in catalog. Generated from `name` on API add when empty. |
| `name` | Display name. |
| `description` | Optional note. |
| `timezone` | Optional IANA timezone; falls back to shared default, host timezone, then UTC. |
| `location` | Optional `[lat, lon]` or `[lat, lon, elevation_m]` for solar events. Lat ±90, lon ±180, elevation -500..10000. |
| `from`, `until` | Start/end of schedule. Required `from` when `every` is used; `until` exclusive. Date or timestamp. |
| `at` | Fixed times, hourly minute marks, or solar events. One value or list. |
| `every` | One base cadence. |
| `days`, `months`, `years` | Date filters. |
| `dayMatch` | `any` (default) or `all` when several day rules are present. |
| `allow`, `deny` | Inclusive local-time windows; `deny` wins. |
| `except` | Dates and inclusive date ranges to skip. |
| `jitter` | Deterministic ± offset applied to occurrences. |
| `repeatAt` | Extra offsets after every base occurrence. |

### `at`

- Fixed times: `09:00`, `09:00:30`.
- Hourly minute mark: `:15` (15 minutes past every hour).
- Solar events: `sunrise`, `sunset`, `dawn`, `dusk`, `noon`, `nadir`.
- Signed solar offsets: `sunset - 15m`, `sunrise + 30m`.

### `every`

Accepts `s`, `m`, `h`, `d`, `w`, `mo`, `y` (and longer unit names).

- **Calendar cadence** (`d`, `w`, `mo`, `y`) selects dates and can combine with `at`. `at: "09:00"` + `every: 3d` runs every third day at 09:00.
- **Elapsed cadence** (`s`, `m`, `h`) is a continuous interval from `from`; cannot combine with `at` or date filters. Use `repeatAt` for fixed offsets after an At occurrence.
- `every` requires `from`; date-only `from` means local midnight in the schedule timezone.
- Multiple base cadences require multiple schedules; a task can reference several schedule triggers.

### Date filters

`days` accepts:

| Form | Example |
| --- | --- |
| Weekday | `mon`, `tuesday` |
| Month day `1..31` | `15` |
| Last day of month | `last` |
| Last weekday (Mon–Fri) | `lw` |
| Weekday nearest day N | `15w` |
| Nth or last weekday | `1mon`, `-2fri`, `last mon` |

`months` accepts `jan`..`dec` (or `1`..`12`); `years` filters years. When several day rules are present, `dayMatch: all` requires all; `any` allows any.

Negative nth positions count from the end of the month:

| UI position | Stored | Example |
| --- | --- | --- |
| 1st | `1mon` | first Monday |
| 2nd | `2mon` | second Monday |
| … | … | … |
| Last | `-1mon` | last Monday |
| 2nd-last | `-2mon` | second-to-last Monday |
| 3rd-last | `-3mon` | third-to-last Monday |
| 4th-last | `-4mon` | fourth-to-last Monday |
| 5th-last | `-5mon` | fifth-to-last Monday |

Validation accepts `1..=5` and `-5..=-1`; `0` is rejected. Missing occurrences mean no match. `last monday` is an alias for `-1mon`; `lw` is the last weekday whichever it is.

### Windows and exceptions

- `allow`/`deny` are inclusive windows `HH:MM~HH:MM` (or `from`/`to`) in the effective timezone. Windows may wrap midnight; `deny` wins.
- `except` accepts dates and inclusive `from..to` ranges. An occurrence whose local date falls inside a range is skipped.
- `from`/`until` accept `YYYY-MM-DD` (local midnight) or RFC 3339; `until` is exclusive. Years 1..9999.

### Solar events and DST

- NOAA-style calculations: `dawn`/`dusk` are civil twilight.
- Sunrise/sunset apply observer elevation horizon dip: `dip_deg = 0.0293 * sqrt(elevation_m)`.
- Polar events that do not exist are skipped.
- Nonexistent local times (DST spring forward) are skipped; ambiguous local times use the first occurrence.

### Jitter

`jitter` is a deterministic ± offset applied to base and repeat occurrences. It is seeded from the schedule, base time, and attempt index, and clamped to `from`/`until`. The same schedule and attempt always produce the same offset.

## Repeats

`repeatAt` adds extra occurrences after every base occurrence, including from-only one-shots:

```yaml
repeatAt: [30m, 1h]
```

- One duration or list; omit for no repeats.
- Each offset is measured from the base occurrence, not the previous repeat. The example runs at base, +30m, and +1h.
- Number of extra runs equals number of entries; no count or unlimited mode.
- Offsets must be > 0, unique, and at most 100 years. Applied ascending; `repeatIndex` is one-based.
- Repeats are elapsed durations (`1d` = 24 hours, not a calendar day).
- A repeat landing on or after the next base occurrence is skipped; the next base starts a new sequence.
- `until` stops repeats at its boundary.
- Allow/deny windows suppress an attempt but do not change remaining offsets.

## Previewing and status

| Method | Result |
| --- | --- |
| `schedules.list` | Shared `defaults` (including resolved `systemTimezone`) and schedule definitions. |
| `schedules.status` | Each schedule's next occurrence and `usedBy` task IDs. |
| `schedules.preview` | Draft occurrences; default 20, clamped 1..100; includes skipped allow/deny candidates with reasons and one-based `repeatIndex`. |
| `schedules.solarPreview` | All six solar events for a date/location/timezone; absent polar events omit times. |

## Runtime behavior

- Scheduler state is memory-only. On restart or task enable, the next future occurrence is computed from the catalog, including remaining `repeatAt` occurrences of an active base.
- Occurrences more than five seconds overdue are skipped rather than replayed after suspend/clock jump.
- `maxRuns` counts actual starts per trigger in memory. It resets on gateway restart, task re-enable, and task history purge. It works without task history.
- Deleting a schedule still referenced by a task is blocked with `scheduleInUse`.

## UI

The Schedules page (under Tasks) covers shared defaults, the full-page structured schedule editor, the shared location/solar-preview dialog, preview refresh, repeat rows, special-day builder, and jitter controls. See [Web UI → Schedules](Web-UI#schedules).

## Related pages

- [API Schedules](API-Schedules) — request/result shapes.
- [Web UI](Web-UI#schedules) — schedule list, defaults, editor, and location dialog.
- [Tasks](Tasks) — schedule triggers and run history.
- [Configuration](Configuration#schedule-catalog-schedulesyaml) — `schedules.yaml` and defaults.
- [API Types](API-Types#scheduledefinition) — schedule definition shape.
