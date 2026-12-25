# States

State collectors poll devices in the background and cache their current raw values for short-deadline reads. Each collector owns a record log and latest-value cache, targets one service, one or more addresses, and a set of probes. A probe defines an optional Get request, expected responses, and optional optimistic updates.

Wire shapes are in [API States](API-States) and [API Types](API-Types#statedefinition). Screens are in [Web UI → States](Web-UI#states).

## Configuration

```yaml
# states.yaml
states:
  - id: dashboard
    name: Dashboard states
    description: State cache for wall panels
    enabled: true
    history:
      maxRows: 10000
      maxSize: 10 MiB
    targets:
      - id: switches
        name: Binary switches
        service: { alias: ZW }
        addresses: ["5", "6", "7"]
        interval: 15 s
        deprioritizeOnUpdate: true
        probes:
          - id: switch
            name: Switch state
            history: true
            request: { commandClass: 0x25, command: 0x02 }
            responses:
              - { commandClass: 0x25, command: 0x03 }
              - { commandClass: 0x20, command: 0x03 }
            updates:
              - { commandClass: 0x25, command: 0x01 }
              - { commandClass: 0x20, command: 0x01 }
```

| Field | Notes |
| --- | --- |
| `targets[].addresses` | Protocol-native addresses. Z-Wave uses decimal node IDs `1..232`. |
| `targets[].interval` | Minimum spacing between node poll attempts in this target. A target with N polling nodes refreshes each node about every N × interval. Required when a probe has a request. |
| `targets[].deprioritizeOnUpdate` | Move the node to the end of the target's poll queue after a matching optimistic update. Does not finish an active poll or count as a device report. Default `false`. |
| `probes[].request` | Optional Get. Omit for a listen-only probe. Targets with no request probes are never polled. |
| `probes[].responses` | Expected reports. Any matching entry answers a poll; the same list handles listen-only reports. At least one is required with a request. |
| `probes[].updates` | Outgoing commands that mark the state `optimistic` once the message reaches successful `Outgoing` state. |
| `probes[].history` | Default `true`. `false` still updates latest values and events but skips `.hseg` logging. Owner `maxRows: 0` or `maxSize: 0` disables all logging while keeping latest snapshots. UI: **Save to history log**. |
| `endpoint` | Optional Z-Wave Multi Channel destination/source endpoint. |
| `params` | Base64 command parameters in YAML/API (UI edits hex). Empty matches any value; without `mask`, bytes match as a prefix. |
| `mask` | Update-only byte/bit mask for `params`. Set bits are compared, zero bits ignored. A non-empty mask must select at least one bit. |

### Matching outgoing updates

`params` is the Z-Wave command data after command-class and command bytes, not the full serial frame. `mask` applies to those bytes.

| Frame | Match rule |
| --- | --- |
| SendData | Target node equals point address; command class/command match; `params` compared with `mask`. |
| SendDataMulti | Point node is in the node list; encapsulated class, command, and masked data match. |
| Multi Channel | Endpoint matches; class and command are read inside encapsulation; `mask` applies after them. |

The mask affects matching only; the recorded optimistic value is the full outgoing payload.

## Scheduling and transactions

- Services poll independently; one node attempt per service at a time.
- Each target keeps an ordered queue of polling nodes in `addresses` order. One node is polled per target interval. When a node's turn starts it moves to the queue end, regardless of response, timeout, or failure.
- If an attempt runs longer than the interval, the next node runs late; requests never overlap or skip.
- Z-Wave polls use `ACK | AUTO_ROUTE` (`0x05`) transmit options; Explorer fallback is not used.
- State polls use random callback IDs in `0xE0..=0xEF`; user/task SendData frames keep their stored callback ID. Callback ID `0` disables completion reporting.
- All SendData frames share one service-level transaction gate: one active SendData transaction per controller.
- Each probe frame waits for its matching `ZW_SEND_DATA` callback before the next outgoing frame. Synchronous `retVal` `0` fails the attempt immediately.
- If the callback does not arrive within the Z-Wave service `sendDataTimeout`, the service sends `ZW_SEND_DATA_ABORT` and waits for the abort callback.

Reports are asynchronous after the transaction:

- A sent point stays in flight until its report arrives or the non-blocking report window (`stateEngine.responseTimeout` from SendData attempt end) expires.
- A point is never polled again while its report window is open; other points/nodes continue.
- A report inside the window has source `polled`; a late report has source `unsolicited`.
- A manual poll waits for an open report window but bypasses node/point backoff.

Slow-but-successful attempts add a capped delay:

```text
penalty = min(attempt_duration, target.interval)
next slot = max(attempt_start + interval, attempt_end + penalty)
```

Failure handling:

| Failure class | Examples | Effect |
| --- | --- | --- |
| Controller-level | `Not idle`, abort failure, serial/link failure, unresponsive controller | Opens an exponentially backed-off per-service circuit. |
| Node/point-specific | `No ACK`, `No route`, `Fail`, total report silence | Backs off that node or point only; other targets continue. |

Backoff is capped by `maxBackoff`.

## State engine settings

```yaml
stateEngine:
  minPollInterval: 3 s
  responseTimeout: 5 s
  maxBackoff: 5 min
```

| Field | Meaning |
| --- | --- |
| `minPollInterval` | Minimum spacing between node poll attempts on one service, across targets, measured from attempt end. |
| `responseTimeout` | Non-blocking application report window after a SendData attempt. |
| `maxBackoff` | Retry delay cap. Effective minimum is `2 × responseTimeout`; lower values are clamped with a warning. |

The controller transmit timeout is the Z-Wave service `sendDataTimeout` (default 15 s); `controllerRecovery` (default `true`) enables automatic reset/port-reopen recovery.

## Sources

| Code | Name | Meaning |
| --- | --- | --- |
| `0` | polled | Report arrived while the point had an outstanding report window. |
| `1` | unsolicited | Listen-only report, or report after the window expired. |
| `2` | optimistic | Successful outgoing command matched by `probes[].updates`. |

Optimistic values are assumptions; a later report replaces them.

State records store raw frame bytes. Applications parse payloads locally; the UI renders a decoded display view without changing stored bytes. Thing collectors decode their records into typed values.

## API and events

All request/result shapes are in [API States](API-States).

- Thing-owned collectors use state ID `things/<thing-id>`.
- `states.status`, `states.latest`, `states.log`, and `states.findRecord` accept Thing collector IDs; `states.poll` is for user collectors.
- `states.latest` is memory-only and returns `states`, `services`, and `probes` tables plus `points`. Compute age from each point's `time`.
- `states.log` and `states.findRecord` require one `stateId`; unknown IDs return a `{id, valid:false}` row with empty results.
- `states.log` returns compact records `{i,t,p,d,s,m?,b}`, tables, `total`, and optional `invalid` filter report.
- Startup restores latest values from CRC-protected `latest.bin` snapshots only, never from `.hseg` logs.

Topic `states`:

- `events.stateRecordNew` — new raw record.
- `events.stateTrimmed` — old records for a state were removed by retention.

## UI

The **States** tab has **Collectors** and **Latest** sub-tabs plus a per-collector **History log** page. See [Web UI → States](Web-UI#states) for all controls and filters.

## Limitations

- Z-Wave only; ZigBee state targets are rejected.
- No Z-Wave S0/S2 security, secure inclusion, or decryption.
- No CRC16 or Security/S2 encapsulation matching.
- No Z-Wave Long Range polling (node IDs above 232).
- No broadcast optimistic updates.
- Multiple collectors may poll the same node; requests are not deduplicated.
- State values remain raw bytes; parsing is a client or Thing concern.
- Latest snapshots restore values, not messages; retained `.hseg` logs do not backfill latest on startup.

## Related pages

- [API States](API-States) — full wire shapes.
- [Web UI](Web-UI#states) — Collectors, Latest, and History log screens.
- [Configuration](Configuration#state-engine-stateengine) — engine defaults.
- [Things](Things) — Thing collectors and typed values.
- [Persistence](Persistence) — logs and latest snapshots.
