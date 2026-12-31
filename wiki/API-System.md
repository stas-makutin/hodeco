# API System

System, configuration, protocol catalog, discovery, and event subscription methods.

Common errors for every method: `invalidParams`, `internalError`, `serverShuttingDown`.

Shared types: [Config](API-Types#config), [ParamDef](API-Types#paramdef), [ProtocolId](API-Types#enums), [TransportId](API-Types#enums). See [HTTP API](HTTP-API) for the envelope and [WebSocket](WebSocket) for subscription behavior.

## `server.info`

- **Params:** none.
- **Result:** `{ version: string, apiVersion: string, startedAt: timestamp }`
- **Errors:** none specific.

`version` is the crate version; `apiVersion` is the wire API version (`"1.0"`).

## `system.restart`

- **Params:** none.
- **Result:** empty (`p` omitted).
- **Errors:** none specific.

The response is sent before the in-process restart begins. The listener, services, scheduler, and stores reload; the process ID does not change.

## `config.get`

- **Params:** none.
- **Result:** [Config](API-Types#config) — complete effective configuration.
- **Errors:** none specific.

## `config.update`

- **Params:** `{ config: Config }` — full replacement config.
- **Result:** `{ restartRequired?: string[] }`
- **Errors:** `configInvalid` (`p.errors?: string[]`), `configWriteFailed`.

Validates and atomically writes `config.yaml`. Values equal to built-in defaults are omitted from the file. The response lists changed sections that need a restart; call `system.restart` to apply them.

## `protocols.catalog`

- **Params:** `{ protocols?: ProtocolId[], transports?: TransportId[] }`
- **Result:** `{ transports: CatalogTransport[], protocols: CatalogProtocol[] }`
- **Errors:** none specific.

```text
CatalogTransport = {
  id: TransportId, valid?: boolean, name?: string, description?: string
}
CatalogProtocol = {
  id: ProtocolId, valid?: boolean, name?: string, description?: string,
  transports: CatalogProtocolTransport[]
}
CatalogProtocolTransport = {
  id: TransportId, valid?: boolean, name?: string, description?: string,
  params?: ParamDef[]
}
```

Empty `protocols` or `transports` selects all known components. Unknown IDs are returned with `valid: false`; protocol/transport pairs that are not supported also return `valid: false`. Duration and size param bounds are converted to integer ms/bytes.

## `discovery.start`

- **Params:** `{ protocol: ProtocolId | string, transport: TransportId | string, params?: { [name]: any } }`
- **Result:** `{ id: uuid }`
- **Errors:** `unknownProtocol`, `unknownTransport`, `unsupportedTransport`, `discoveryBusy`, `invalidParams`.

Starts a serial-port scan. `params` uses the same protocol/transport params as `services.add`. This is a port scan, not device pairing. Probe and transport failures are reported asynchronously in `discovery.get` (`state: failed` and `error`) and the `discoveryFinished` notification.

## `discovery.get`

- **Params:** `{ id?: uuid }`
- **Result:** `DiscoveryInfo`
- **Errors:** `discoveryNotFound`.

```text
DiscoveryInfo = {
  id: uuid,
  protocol: ProtocolId,
  transport: TransportId,
  state: DiscoveryState,
  error?: string,
  entries?: DiscoveryEntry[]
}
DiscoveryEntry = {
  entry: string,
  available: boolean,
  description?: string,
  error?: string
}
```

Omit `id` to read the most recent discovery run. Entries list probed ports and whether each responded.

## `discovery.cancel`

- **Params:** `{ id: uuid }`
- **Result:** empty.
- **Errors:** `discoveryNotFound`.

Cancels a running scan. Cancelling a completed scan is a no-op.

## `events.subscribe`

- **Params:** `{ topics: string[] }`
- **Result:** `{ invalid?: string[] }`
- **Errors:** none specific.

Valid topics: `messages`, `discovery`, `services`, `tasks`, `states`, `things`. Valid topics are applied; unknown topics are returned in `invalid`. Subscriptions apply per WebSocket connection; on `POST /api/rpc` the session is discarded. See [WebSocket](WebSocket).

## `events.unsubscribe`

- **Params:** `{ topics: string[] }`
- **Result:** `{ invalid?: string[] }`
- **Errors:** none specific.

Removes valid topics from the connection's subscription set; unknown topics are returned in `invalid`.

## Related pages

- [API Types](API-Types) — shared shapes and enums.
- [Configuration](Configuration) — `Config` fields and defaults.
- [WebSocket](WebSocket) — live notification payloads.
- [Getting Started](Getting-Started) — finding a serial port with discovery.
