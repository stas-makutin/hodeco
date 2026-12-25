# API Services

Service and network management, service parameters, and sending messages.

Common errors for every method: `invalidParams`, `internalError`, `serverShuttingDown`.

Shared types: [ServiceRef](API-Types#serviceref), [ServiceKey](API-Types#servicekey), [ServiceDefinition](API-Types#servicedefinition), [ServiceStatus](API-Types#servicestatus), [MessageState](API-Types#enums). See [Configuration](Configuration#service-catalog-servicesyaml) for service semantics.

## `services.list`

- **Params:** none.
- **Result:** `{ services: ServiceDefinition[] }`
- **Errors:** none specific.

Returns configured services in catalog order with explicit parameter overrides only.

## `services.add`

- **Params:** `{ alias?: string, protocol: ProtocolId | string, transport: TransportId | string, entry: string, params?: { [name]: any } }`
- **Result:** empty.
- **Errors:** `unknownProtocol`, `unknownTransport`, `unsupportedTransport`, `serviceAlreadyExists`, `serviceAliasConflict`, `invalidParams`, `configWriteFailed`.

Validates params against [`protocols.catalog`](API-System#protocolscatalog), writes `services.yaml`, and starts the service immediately. Effective network IDs must stay unique.

## `services.remove`

- **Params:** `{ service: ServiceRef }`
- **Result:** empty.
- **Errors:** `serviceNotFound`, `configWriteFailed`.

Removes the service from `services.yaml` and stops it. References in states, tasks, and Things remain and become unresolved.

## `services.alias`

- **Params:** `{ service: ServiceRef, alias: string | null }`
- **Result:** empty.
- **Errors:** `serviceNotFound`, `serviceAliasConflict`, `invalidParams`, `configWriteFailed`.

`alias` is required. `null` clears it. Effective network IDs must stay unique.

## `services.status`

- **Params:** `{ service: ServiceRef }`
- **Result:** [ServiceStatus](API-Types#servicestatus)
- **Errors:** `serviceNotFound`.

## `services.params`

- **Params:** `{ service: ServiceRef, params: { [name]: any } }`
- **Result:** empty.
- **Errors:** `serviceNotFound`, `invalidParams`, `configWriteFailed`.

`params` is a full replacement of explicit overrides. Validated values are written to `services.yaml`, and the affected service restarts.

## `services.send`

- **Params:** `{ service: ServiceRef, payload: base64, ttl?: ms }`
- **Result:** `{ id: uuid, time: timestamp, state: MessageState }`
- **Errors:** `serviceNotFound`, `serviceNotReady`, `serviceSendFailed`, `invalidParams`, `transportError`.

`payload` is sent exactly as supplied. `ttl` is optional: omitted inherits the service's `outgoingMaxTTL` (default 30 s); `0` disables expiry. The gateway does not rewrite callback IDs or checksums.

- **Z-Wave:** payload is a complete serial frame, including SendData callback ID and checksum. Callback ID `0` is valid and disables completion reporting.
- **ZigBee:** payload is a canonical EZSP frame: `seq | frameControlLow | frameControlHigh = 0x01 | frameId (u16 LE) | parameters`. The gateway adds ASH framing, CRC, escaping, and ACK/NAK handling. The EZSP sequence is preserved.

`state` is the message's state at response time; it may later change to a terminal state.

## `networks.list`

- **Params:** none.
- **Result:** `{ services: ServiceKey[], networks: NetworkRow[] }`
- **Errors:** none specific.

```text
NetworkRow = { id: string, service: integer, state: ServiceState }
```

`service` indexes the response `services` table. Networks are derived from configured services in configured order. `id` is the service alias, or `protocol/transport/entry` for an unaliased service.

## `networks.get`

- **Params:** `{ id: string }`
- **Result:** `{ id: string, service: ServiceKey, state: ServiceState }`
- **Errors:** `networkNotFound` (`p.id`).

Networks are read-only and never probe the controller.

## Related pages

- [API Types](API-Types) — shared shapes and enums.
- [Configuration](Configuration#service-catalog-servicesyaml) — `services.yaml` and protocol parameters.
- [API Messages](API-Messages) — message history produced by sends and receives.
- [WebSocket](WebSocket) — `services` topic notifications.
