# Codec Data Files

Most people never edit these files. hodeco ships with definitions for the common
Z-Wave and ZigBee commands, and unknown commands still decode as raw bytes with
their IDs. You only need this page when you want to extend the builder, improve a
decoded field, or give devices friendly names.

Three JSON files drive the UI's protocol decoders and device labels:

| File | Purpose |
| --- | --- |
| `hodeco-codec/data/zwave.json` | Z-Wave Serial API commands, command classes, field layouts, enums, and summary templates. |
| `hodeco-codec/data/zigbee.json` | ZigBee EZSP commands, frame layouts, ZCL clusters, attributes, and summary templates. |
| `hodeco-codec/data/entities.json` | Human labels and locations for devices, mapped from protocol-native service and node/NWK IDs. |

All three files are compiled into `hodeco-codec` as fallbacks and can also be
overridden at runtime.

## Which file do I need?

| If you want to… | Edit | Read |
| --- | --- | --- |
| Give a device a readable name or room | `entities.json` | [`entities.json`](#entitiesjson) |
| Add a description or picker priority to a command | `zwave.json` or `zigbee.json` | The command key tables in each section |
| Add typed fields to a Z-Wave command | `zwave.json` | [Fields](#fields) and [Packed groups](#packed-groups) |
| Add typed fields to an EZSP command | `zigbee.json` | The EZSP field notes and the shared field schema |
| Label a ZigBee device across NWK-address changes | `entities.json` | [Service mappings](#service-mappings) |
| Understand why a frame is shown as raw bytes | Either protocol file | [Fallback behavior](#fallback-behavior) |

The bundled definitions are deliberately tolerant: a missing layout is not an
error, it just means more of the frame stays raw. You do not have to describe
every command before using the builder.

## How this page is organized

1. [Runtime loading](#runtime-loading) — where the files are read from and when.
2. [`zigbee.json`](#zigbeejson) — EZSP commands, ZCL frames, clusters, roles.
3. [`zwave.json`](#zwavejson) — Serial API, command classes, fields, packed
   groups, summaries.
4. [`entities.json`](#entitiesjson) — device labels and service mappings.
5. [Editing safely](#editing-safely) — the checks worth doing before you deploy
   a change.

## Runtime loading

Native builds look for `zwave.json`, `zigbee.json`, and `entities.json`:

1. beside the executable;
2. in the current working directory;
3. in the checked-in codec data directory during development.

Web builds fetch all three files from the page root, so a release `site/` can
ship edited copies.

Each file is handled independently. A missing file keeps the embedded copy. An
invalid file logs a warning and keeps the embedded copy for that file. Editing an
external file takes effect when the UI is restarted or the page is reloaded.

### Edits and package upgrades

Linux packages install `/usr/share/hodeco/site/entities.json` as a package
configuration file: Debian records it as a conffile and RPM uses
`%config(noreplace)`. Local device-label edits are therefore preserved when the
package is upgraded. If the package also ships a new default and your copy was
modified, Debian reports a conffile conflict (the new file may be written as
`entities.json.dpkg-dist`) and RPM writes the new file as
`entities.json.rpmnew`. Merge the new devices or services you want into your
copy, then remove the side file.

`zwave.json` and `zigbee.json` are package data, not conffiles. A package
upgrade replaces them with the definitions shipped by the package. Use the
registry keys in [`entities.json`](#entitiesjson) for device labels, not custom
edits to the protocol files, unless you are prepared to reapply those edits
after each upgrade.

Earlier releases shipped `entities.json` as ordinary site data. The first
upgrade that switches it to conffile handling may report a conflict even if you
did not edit it, because the package manager has no previous conffile checksum
to compare. Back up your current file before that one upgrade.

Portable archives and ZIPs do not have package-manager conffile handling, so
extracting a new archive over an old directory replaces `entities.json`.

## Before you edit

- Keep the top-level `version` key. Protocol files must also keep a matching
  `protocol` (and, for ZigBee, `stack`); the UI rejects an external file whose
  protocol does not match.
- Keep IDs unique in their scope. The Z-Wave scope rules are in the
  [`zwave.json`](#zwavejson) section.
- JSON has no comments. Validate the file before deploying it; an invalid file
  silently falls back to the embedded copy and only logs a warning.
- For portable and native builds, prefer a copy next to the executable or in
  `site/` over editing the bundled file in a release directory. For Linux
  packages, edit the installed `site/entities.json`; upgrades preserve it as a
  conffile.
- If you change a definition that the UI previews, reload the page. Native UIs
  need a restart.

## `zigbee.json`

The bundled file describes the Ember EZSP serial stack and the ZCL application
layer used by the ZigBee builder and decoder.

```json
{
  "version": 1,
  "protocol": "zigbee",
  "stack": "ezsp",
  "commands": [],
  "generalCommands": [],
  "zclFrame": {},
  "clusters": []
}
```

| Key | Type | Meaning |
| --- | --- | --- |
| `version` | integer | Catalog version. |
| `protocol` | string | Must be `zigbee`. |
| `stack` | string | Must be `ezsp`. |
| `commands` | array | EZSP commands, request/response field layouts, summaries, and builder metadata. |
| `generalCommands` | array | General ZCL commands, their direction, and descriptions. |
| `zclFrame` | object | ZCL frame-control bits, manufacturer-code width, and endianness. |
| `clusters` | array | ZCL cluster names, commands, attributes, and attribute data types. |

EZSP fields use the same `fields`/`responseFields`, `LayoutField`, and `FieldDef`
shape as `zwave.json`. Multi-byte EZSP and ZCL fields set `"endian": "little"`.
The gateway strips ASH framing; the decoder recognizes raw ASH link frames
(ACK/NAK/RST/RSTACK/ERROR) by their trailing flag, CRC, control type, and length
before falling back to EZSP.

Common EZSP command keys:

| Key | Type | Meaning |
| --- | --- | --- |
| `description` | string, optional | One-line explanation shown below the command in the builder and filter editors. |
| `priority` | integer | Operation-picker sort order; lower values appear first. |
| `defaultOperation` | boolean | Selected when the send-message dialog opens for ZigBee. |
| `emphasize` | boolean | Highlight the command in the Operation picker. |
| `incomingOnly` | boolean | Decoded but not offered as an outgoing builder operation. |
| `noRequestParameters` | boolean | The command has no request parameters. |
| `fields`, `responseFields` | array | Request and response layouts. |
| `requestSummary`, `responseSummary` | string, optional | Summary templates rendered from decoded fields. |

General ZCL commands:

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | integer | ZCL general-command ID, `0`–`255`. |
| `name` | string | Display name used by the decoder, builder, and filter. |
| `description` | string, optional | Guidance shown when the command is selected. |
| `direction` | string | `clientToServer`, `serverToClient`, or `both`. The UIs only offer commands that match the selected direction. |

`zclFrame` controls how both UIs build and decode the ZCL header:

| Key | Type | Meaning |
| --- | --- | --- |
| `frameTypeMask` | integer | Mask applied to frame control to read the frame type. |
| `generalFrameType` | integer | Frame type for general commands. |
| `clusterFrameType` | integer | Frame type for cluster-specific commands. |
| `directionToClientBit` | integer | Frame-control bit for server-to-client direction. |
| `disableDefaultResponseBit` | integer | Frame-control bit for disabling the default response. |
| `manufacturerSpecificBit` | integer | Frame-control bit for a manufacturer-specific frame. |
| `frameControlMask` | integer | Mask used when matching the frame control in filters. |
| `manufacturerCodeLength` | integer | Width of the manufacturer code in bytes. |
| `manufacturerCodeEndian` | string | `big` or `little`. |

Semantic `role` values on EZSP fields drive the builder and decoder:

| Role | Used for |
| --- | --- |
| `target` | Unicast destination NWK address. Enables the known-device picker. |
| `broadcast` | Broadcast destination address. |
| `source` | Sender NWK address in callbacks. |
| `cluster` | ZCL cluster ID. |
| `profile` | ZCL application profile ID. |
| `group` | Multicast group ID. |
| `sourceEndpoint`, `destinationEndpoint` | ZCL endpoints. |
| `payload` | Nested ZCL frame. Also enables typed ZCL composition. |
| `destinationType` | Enum that selects direct, binding, group, broadcast, or multicast delivery. The builder shows the known-device picker for the enum value with `"direct": true`. |
| `length` | Length field used by the decoder. |

Payload-filter slots are independent of `role` and let the filter editor use
any field without command-ID switches:

| `filterSlot` | Meaning |
| --- | --- |
| `network` | Network sender, destination, or broadcast address. |
| `group` | Multicast group ID. |
| `cluster` | ZCL cluster ID. |
| `endpoint` | Source or destination endpoint. |
| `payload` | ZCL message contents. |

Fields without a dedicated semantic slot appear under **Other EZSP fields** in
the filter, provided their frame offset is fixed. This includes fields such as
`profileId`, `apsOptions`, `type`, and response status values.

Unknown commands and clusters are shown as raw bytes with their command or
cluster ID.

## `zwave.json`

The bundled catalog is version 1 and currently describes 135 command classes
with 723 commands, 141 Serial API commands, and 124 packed groups. Most common
commands have typed layouts; the remaining raw fields are documented fallbacks
for variable-length lists and vendor-specific or union payloads.

### Top level

```json
{
  "version": 1,
  "protocol": "zwave",
  "controlFrames": [],
  "frameTypes": [],
  "serialCommands": [],
  "commandClasses": []
}
```

| Key | Type | Meaning |
| --- | --- | --- |
| `version` | integer | Catalog version. The bundled catalog is version 1; bump it only when a published file's schema or content changes meaningfully. |
| `protocol` | string | Must be `zwave`; the UI rejects an external file with a different protocol. |
| `controlFrames`  | array | Single-byte control frames such as ACK, NAK, and CAN. |
| `frameTypes` | array | Data-frame directions (request/response). |
| `serialCommands` | array | Serial API commands and their request/response/callback layouts. |
| `commandClasses` | array | Application command classes and their commands. |

IDs are scoped: serial command IDs must be unique in `serialCommands`, command
class IDs must be unique in `commandClasses`, and command IDs must be unique
within one class.

### Control frames and frame types

```json
{ "id": 6, "name": "ACK", "kind": "ack" }
```

`kind` is `ack`, `nak`, or `can`.

```json
{ "id": 1, "name": "Response", "direction": "response" }
```

`direction` is `request` or `response`.

### Serial commands

```json
{
  "id": 21,
  "name": "ZW_GET_VERSION",
  "description": "Read the controller's Serial API library version.",
  "requestSummary": "ZW_GET_VERSION request",
  "fields": [],
  "noRequestParameters": true,
  "responseSummary": "ZW_GET_VERSION · {libraryVersion}",
  "responseFields": [
    {
      "name": "libraryVersion",
      "label": "Library version",
      "kind": "text",
      "length": 12,
      "description": "Zero-terminated version string.",
      "required": true
    },
    {
      "name": "libraryType",
      "label": "Library type",
      "kind": "enum",
      "required": true,
      "values": [
        { "value": 1, "name": "Static controller" },
        { "value": 2, "name": "Controller" }
      ]
    }
  ]
}
```

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | integer | Serial API function ID. |
| `name` | string | Display name. |
| `description` | string, optional | Longer explanation. |
| `priority` | integer, optional | Operation-picker sort priority. Lower values appear first; defaults to `1000`. |
| `builder` | string, optional | Editor used in the Send message builder: `generic` (default), `sendData`, or `sendDataMulti`. |
| `incomingOnly` | boolean | Incoming notification; decoded but not offered as an outgoing operation. |
| `defaultOperation` | boolean | Selected when the dialog opens for the matching protocol. |
| `emphasize` | boolean | Highlight the operation in the Operation picker. |
| `fields` | array | Request fields; also the builder-facing descriptors. |
| `noRequestParameters` | boolean | The command takes no request parameters. Use this instead of leaving `fields` empty when the layout is simply not documented yet. |
| `requestSummary` | string, optional | Summary template for a request frame. |
| `responseFields` | array, optional | Response layout. |
| `responseSummary` | string, optional | Summary template for a response frame. |
| `callback` | object, optional | Callback layout selected by its parameter data length. |

A callback looks like:

```json
{
  "dataLength": 2,
  "summary": "ZW_SEND_DATA callback · {txStatus}",
  "fields": []
}
```

`dataLength` is the number of command-parameter bytes that selects this callback
layout. Set `"variableLength": true` for callbacks that can append data, such as
an embedded node information frame; `dataLength` is then the minimum length.
Callback fields and summaries work like request/response fields.

A field with `"role": "nodeInfo"` is decoded as a node information frame for a
`node info received` update status and for the adding or removing slave or
controller statuses. It becomes separate basic, generic, and specific device
class fields plus supported and controlled command class lists. The payload is
split at the `0xEF` support/control marker. Other update-status payloads (for
example Smart Start frames) stay as raw hex.

`"role": "commandClassList"` decodes a repeated list of command class IDs and
splits supported and controlled classes at `0xEF` when the marker is present.
`"role": "nodeBitmask"` expands a node bitmask into node IDs. Bit 0 of byte 0 is
node 1 by default; `nodeBase` changes the first node ID. For segmented ID spaces
such as Z-Wave Long Range, `nodeBaseFrom` names an earlier numeric field and
`nodeBaseMultiplier` scales it, so a mask can start at
`nodeBase + field × nodeBaseMultiplier`. `"role": "functionBitmask"` expands a
Serial API function-ID bitmask into function names.

### Operation picker

The **Send message** builder assembles its Operation list from three sources:

1. `Raw message` — a universal UI base operation. It is always available for
   every protocol, sends bytes exactly as entered without framing, and is first.
2. Z-Wave host-side operations provided by `hodeco-codec`:
   - `Raw Serial API frame` — completes the frame and recalculates length and
     checksum;
   - `ZW_SEND_DATA (broadcast)` — SendData to `0xFF` with ACK off and `NO_ROUTE`
     on.
3. Z-Wave `serialCommands` from `zwave.json` that are not marked
   `incomingOnly`.

Serial API names come from `serialCommands` (`ZW_GET_VERSION`, `ZW_SEND_DATA`,
`SERIAL_API_APPL_NODE_INFORMATION`, and so on), without an extra API prefix.

Entries sort by `priority` (lower first). Equal priorities keep their source
order. The first five entries use the accent colour:

| Operation | Priority | Source |
| --- | --- | --- |
| `Raw message` | 0 | UI base operation |
| `Raw Serial API frame` | 5 | `hodeco-codec` |
| `ZW_SEND_DATA` | 10 | `serialCommands` with `builder: "sendData"` |
| `ZW_SEND_DATA_MULTI` | 20 | `serialCommands` with `builder: "sendDataMulti"` |
| `ZW_SEND_DATA (broadcast)` | 30 | `hodeco-codec` |

`ZW_GET_VERSION` uses the normal default priority, so it stays in its catalog
position.

The `builder` value selects the editor:
- `generic` renders the request `fields` as typed controls;
- `sendData` and `sendDataMulti` show the node, command-class, TX-option, and
  callback editors;
- the codec-provided `broadcast` shows the broadcast editor;
- `Raw Serial API frame` and `Raw message` show their raw inputs.

`ZW_SEND_DATA` and `ZW_SEND_DATA_MULTI` read TX options from the selected serial
command's `txOptions` field. The bundled definitions expose `ACK`, `LOW_POWER`,
`AUTO_ROUTE`, `NO_ROUTE`, and `EXPLORE`; the default is ACK and `AUTO_ROUTE` on
(`default: "5"`). Broadcast keeps the fixed recommended options (ACK off,
`NO_ROUTE` on). Switching between the single- and multi-node sends carries the
entered node ID across; switching to a single-node send uses the first node from
a multi-node list while keeping the full list for switching back. SendData-style
builders have **Auto generate** checked by default: the frame/action carries
`options.autoCallbackId: true` and the Z-Wave service fills the callback ID with
a nonzero rotating value in `0x01..=0xDF`, outside the `0xE0..=0xEF` range used
by engine state polls, and recalculates the checksum when the frame is sent.
Unsupported frames and other services ignore the option. Unchecking **Auto
generate** shows a decimal callback ID field with drag support, populated with a
random nonzero ID in `0x01..=0xDF` when it has no value yet. Manual callback ID
`0` is allowed and disables completion reporting for SendData, SendDataMulti,
and broadcast frames.

The Z-Wave payload filter derives frame labels and offsets from the serial
command layouts in `zwave.json`. It uses field roles and kinds rather than fixed
byte positions: `target`, `targets`, `source`, `length`, `commandClass`,
`rxStatus`, and `txStatus`; plus `txOptions`, `callbackId`, and `nodeList` field
kinds. Broadcast uses the `ZW_SEND_DATA` layout with the fixed broadcast node
and TX options. Control-frame labels come from `controlFrames`.

Command-class payloads also use typed fixed-width fields from `commandClasses`.
The field editors are selected by kind: enums use a dropdown, flags use
checkboxes, booleans use a checkbox, numbers use numeric inputs, and hex or text
fields keep their respective editors. The raw command-data field becomes an
extra tail for variable-length or vendor bytes when typed fields are enabled.
Typed fields stop at the first variable-length field or packed group; the rest
remains raw command data. Only checked fields participate in the match;
unchecked fields are omitted from the generated condition. The node field offers
known nodes from `entities.json` for the selected Z-Wave services.

The per-send TTL is an **Override TTL** checkbox followed by the same
integer-and-unit editor used by service parameters. Unchecked inherits the
service's `outgoingMaxTTL` (30 s by default); `0 s` disables expiry.

Fields referenced by `lengthFrom` or `countFrom` are computed from the data or
node list and shown as read-only values. `derived` fields are emitted
automatically. The command ID, frame length, and checksum are added
automatically.

Commands with `noRequestParameters` show a short note and need no input.
Commands whose request layout is not documented yet keep a raw hex fallback.
The Operation picker opens as a popup below its button. Its filter is focused
when the popup opens, and the result list scrolls independently so the filter
stays visible.

### Command classes

```json
{
  "id": 112,
  "name": "Configuration",
  "description": "Device configuration parameters.",
  "commands": [
    {
      "id": 6,
      "name": "Report",
      "fields": [
        { "name": "parameterNumber", "label": "Parameter", "kind": "uint8" },
        {
          "group": "level",
          "length": 1,
          "fields": [
            {
              "name": "size",
              "kind": "enum",
              "mask": 7,
              "role": "length",
              "values": [
                { "value": 0, "name": "0 bytes (no value)" },
                { "value": 1, "name": "1 byte (8 bits)", "length": 1 },
                { "value": 2, "name": "2 bytes (16 bits)", "length": 2 },
                { "value": 4, "name": "4 bytes (32 bits)", "length": 4 }
              ]
            }
          ]
        },
        { "name": "value", "kind": "int", "lengthFrom": "size" }
      ]
    }
  ]
}
```

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | integer | Command class ID. |
| `name` | string | Display name. |
| `description` | string, optional | Longer explanation. |
| `commands` | array | Commands in this class. |

A command has `id`, `name`, optional `description`, optional `fields`, and an
optional `summary` template. A command with no fields still shows its class and
command name; the remaining bytes are displayed as raw `CC data`.

The builder's **Command class** picker lists every class in `zwave.json`,
including legacy classes with no commands, and filters by name or code. The
**Command** picker lists that class's commands as a normal dropdown. Commands
with field descriptors use typed controls; other commands accept optional raw
parameter bytes after the command ID. When a class has no named commands, the
builder shows a raw command-bytes field and adds the selected class byte
automatically. The filter mirrors this with a numeric command ID and raw
parameters. The bundled catalog covers the known standard command-class ID
range, including legacy Security Panel Mode, Security Panel Zone, and Security
Panel Zone Sensor entries. Use **Raw command class bytes** when the class ID
itself is also arbitrary.

### Fields

Fields are shared by serial commands and command classes.

```json
{
  "name": "libraryVersion",
  "label": "Library version",
  "kind": "text",
  "length": 12,
  "description": "Zero-terminated version string.",
  "required": true
}
```

| Key | Type | Meaning |
| --- | --- | --- |
| `name` | string | Stable key used by templates and length/count references. |
| `label` | string | Label shown in the Parsed view. |
| `kind` | string | Decoder type; see below. |
| `description` | string, optional | Field explanation. |
| `default` | string, optional | Initial builder value, parsed according to `kind`. |
| `required` | boolean | Defaults to `true`. Missing required fields are reported as decode issues. |
| `min`, `max` | integer, optional | Allowed range for numeric fields and builder inputs. |
| `values` | array | `{ "value": number, "name": string, "length": number, "direct": boolean, "when": object }` entries for enums and flags. `length` is optional and selects a field width. `direct` marks the destination-type value that enables the known-device picker. `when` maps earlier field names to one or more accepted values; the most specific matching entry wins. |
| `mask` | integer, optional | Mask applied before looking up an enum value, or within a packed group. |
| `shift` | integer, optional | Right-shift applied after `mask` in a packed group. Defaults to `0`. |
| `rawSuffix` | boolean | Append the raw byte to enum/flag labels. |
| `unknown` | string, optional | Text used when an enum value is not known. |
| `role` | string, optional | Semantic role: `value` (default), `length`, `target`, `targets`, `broadcast`, `source`, `commandClass`, `cluster`, `profile`, `group`, `sourceEndpoint`, `destinationEndpoint`, `payload`, `destinationType`, `rxStatus`, `txStatus`, `nodeInfo`, `commandClassList`, `nodeBitmask`, or `functionBitmask`. ZigBee uses the protocol-specific roles; Z-Wave uses the address, command-class, status, node-information, and bitmask roles. |
| `filterSlot` | string, optional | ZigBee payload-filter category: `network`, `group`, `cluster`, `endpoint`, or `payload`. |
| `format` | string, optional | Display format: `default`, `hex`, `decimal`, `level`, `duration`, `meterRateScale`, `txOptions`, or `zWavePlusIcon`. |
| `length` | integer, optional | Fixed byte length for variable-width fields such as `text` and `hex`. |
| `lengthFrom` | string, optional | Take the byte length from an earlier numeric field. If the source is an enum with `length` metadata, use that mapped length. |
| `countFrom` | string, optional | Take a byte count from an earlier numeric field; used for byte-sized elements such as node lists. |
| `precisionFrom` | string, optional | Take decimal precision from an earlier numeric field. The decoded `int`/`uint` value is divided by 10^precision and printed with exactly that many fractional digits. |
| `combine` | array, optional | Build this field from earlier numeric fields instead of wire bytes: `[{ "field": "name", "shift": 2, "bits": 2 }]`. Combined fields are display-only unless `allowCustom` is set; then the builder edits the combined value and writes the bits back to the source fields. `bits` defaults to the source field's full width. |
| `allowCustom` | boolean | For an `enum`, show the predefined choices in the builder plus an editable numeric value. Used for scale fields where vendor-specific values are possible. |
| `remaining` | boolean | Consume all remaining bytes. |
| `derived` | boolean | The builder computes this field; it is not a direct user input. |

`precisionFrom` is used by Meter Report, Multilevel Sensor Report, Thermostat
Setpoint, Humidity Control Setpoint, Prepayment Balance, and Energy Production
values. A precision of `1` renders raw `1234` as `123.4`; precision `0` keeps
`1234`. The decimal point is inserted into the integer's text form, so decoded
values are never converted to floating point and cannot acquire rounding error.

`combine` is for values whose bits are split across bytes. Combined enum fields
can also use `when` conditions on earlier fields. The bundled Meter Report uses
this to label scale `0` as `kWh` for an electric meter and as `Cubic meters` for
a gas or water meter, and to combine the high scale bit with the low bits:

```json
{
  "name": "meterScale",
  "label": "Scale",
  "kind": "enum",
  "allowCustom": true,
  "min": 0,
  "max": 7,
  "combine": [
    { "field": "scaleBit2", "shift": 2, "bits": 1 },
    { "field": "scale", "shift": 0, "bits": 2 }
  ],
  "values": [
    { "value": 0, "name": "kWh", "when": { "meterType": [1, 4, 5] } },
    { "value": 0, "name": "Cubic meters", "when": { "meterType": [2, 3] } }
  ]
}
```

With `allowCustom`, the builder shows one `Scale` row: a dropdown of the
predefined choices for the current meter type plus a small editable value. The
builder masks the value into the packed scale bits before sending, so custom
values still round-trip through the raw fields. The same control is used for
the Multilevel Sensor scale (keyed by `sensorType`) and the Thermostat/Humidity
Control Setpoint scales.

#### Field kinds

| Kind | Meaning |
| --- | --- |
| `node` | One node ID byte. |
| `nodeList` | One or more node ID bytes. |
| `uint8`, `uint16`, `uint32` | Big-endian unsigned integers. |
| `bool` | One byte: `Off` for zero, `On` otherwise. |
| `int` | Signed big-endian integer; width comes from `lengthFrom` or fixed `length`. |
| `uint` | Unsigned big-endian integer; width comes from `lengthFrom` or fixed `length`. |
| `enum` | One byte looked up in `values`, optionally after `mask`. |
| `flags` | Bit set described by `values`. |
| `hex` | Raw bytes rendered as spaced hex. |
| `duration` | Z-Wave duration byte with friendly rendering. |
| `text` | UTF-8 text; trailing NUL padding is trimmed. |
| `txOptions` | Transmit-option bits. |
| `callbackId` | Callback identifier byte. |
| `commandClassData` | Nested command-class data; decoded recursively. |

Numeric values use `uint8`, `uint16`, `uint32`, `int`, or `uint`. `hex` is
reserved for bitmasks, keys, repeated lists, and genuinely variable raw bytes.
For example, Configuration parameter values are signed integers whose width
comes from the `size` enum.

#### Packed groups

A `fields` array can contain a group object that packs several logical fields
into one big-endian integer:

```json
{
  "group": "precisionScaleSize",
  "length": 1,
  "fields": [
    {
      "name": "size",
      "label": "Size",
      "kind": "enum",
      "mask": 7,
      "shift": 0,
      "values": [
        { "value": 1, "name": "1 byte (8 bits)", "length": 1 },
        { "value": 2, "name": "2 bytes (16 bits)", "length": 2 },
        { "value": 4, "name": "4 bytes (32 bits)", "length": 4 }
      ]
    },
    {
      "name": "scale",
      "label": "Scale",
      "kind": "enum",
      "mask": 24,
      "shift": 3,
      "values": [
        { "value": 0, "name": "Celsius" },
        { "value": 1, "name": "Fahrenheit" }
      ]
    },
    {
      "name": "precision",
      "label": "Precision",
      "kind": "uint8",
      "mask": 224,
      "shift": 5,
      "min": 0,
      "max": 7
    }
  ]
}
```

Rules:

- `length` is the group width in bytes.
- Group subfields require `mask` and `shift`.
- Masks must be contiguous, non-overlapping, and fit inside the group width.
- `shift` must match the mask's least-significant set bit.
- Subfields are read and written in order; the group itself is not a field and
  does not appear in decoded output.
- A subfield can be referenced by `lengthFrom`, such as `"lengthFrom": "size"`.
- The group name is diagnostic and is not rendered as a label.
- The same group schema is used by `serialCommands` and `commandClasses`,
  including request, response, and callback layouts.

Bundled packed groups (124 in the current catalog) cover Thermostat Setpoint,
Sensor Multilevel, Meter, Configuration Properties, Multi Channel
endpoint/capability fields, Door Lock handles/conditions/options, Central Scene
key attributes, Supervision session flags, and the Add/Remove/Node ID inclusion
mode flags.

#### Length rules

Only one of the length mechanisms should be used for a field:

- fixed width from `kind` for numeric and enum-like fields;
- `length` for a fixed number of bytes;
- `lengthFrom` for a byte count stored in an earlier numeric field;
- `countFrom` for a byte count stored in an earlier numeric field (for byte-sized elements);
- `remaining: true` to consume the rest of the layout.

`lengthFrom` and `countFrom` must name an earlier field in the same layout whose
kind is numeric. Decode-time issues are reported when a reference is missing.
When the source is an enum with `length` metadata, the selected enum value maps
to the wire length instead of using the raw numeric value. In the **Send
message** dialog, numeric length sources become computed values; enum length
sources stay user-selectable. A fixed-length `nodeList` is padded with zero node
IDs when fewer entries are entered.

#### Summary templates

`requestSummary`, `responseSummary`, `callback.summary`, and command summaries
support these placeholders:

| Placeholder | Value |
| --- | --- |
| `{name}` | The field's display text. |
| `{name:number}` | Numeric value when available, otherwise display text. |
| `{name:hex}` | Hex value when available, otherwise display text. |
| `{commandClassSummary}` | The nested command-class summary. |

Unknown placeholders expand to an empty string. Empty summaries fall back to the
generic `"<command> <direction>"` form.

### Fallback behavior

The decoder is intentionally tolerant:

- unknown serial command IDs show `0xNN` and raw data;
- unknown command classes show `Unknown 0xNN` and raw data;
- known classes with unknown commands show the class name plus the hex command;
- commands without field layouts show raw `CC data`;
- bytes left after a layout are shown as `CC data`;
- malformed frames still produce a frame with decode issues instead of failing.

This is why the catalog can cover a large ID set without every command needing a
fully described layout.

## `entities.json`

`entities.json` maps native service/device IDs to readable labels. The top level
is intentionally protocol-neutral; other applications may add their own fields
and preserve them.

### Top-level shape

```json
{
  "version": 1,
  "devices": [],
  "services": {}
}
```

| Key | Type | Meaning |
| --- | --- | --- |
| `version` | integer | Catalog version. |
| `devices` | array | Stable device labels. |
| `services` | object | Maps service keys to their device lists. |

### Devices

```json
{
  "id": "office-lamp",
  "label": "Office lamp",
  "location": "Office",
  "vendor": "Example"
}
```

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | string | Stable join key. Never shown to the user. |
| `label` | string | Human label. |
| `location` | string, optional | Room or area. |
| other keys | any | Preserved for other applications; ignored by hodeco. |

A device displays as `label (location)` when `location` is non-empty, otherwise
as `label`.

### Service mappings

The `services` object uses one of two key forms:

| Key form | Example | Use |
| --- | --- | --- |
| `alias:<alias>` | `alias:ZW` | Matches a configured service alias. |
| `key:<protocol>/<transport>/<entry>` | `key:zwave/serial/COM3` | Matches the stable service identity and survives alias renames. |

```json
{
  "key:zwave/serial/COM3": {
    "devices": [
      { "deviceId": "controller", "serviceId": 1 },
      { "deviceId": "hallway-dimmer", "serviceId": 3 }
    ]
  },
  "alias:ZW": {
    "devices": [
      { "deviceId": "controller", "serviceId": 1 },
      { "deviceId": "office-lamp", "serviceId": 2 }
    ]
  },
  "alias:ZB": {
    "devices": [
      { "deviceId": "controller", "serviceId": "0x0000", "endpoint": 1 },
      {
        "deviceId": "office-lamp",
        "serviceId": "0x1234",
        "eui64": "00124b000f123456",
        "endpoint": 1,
        "profile": 260
      }
    ]
  }
}
```

A service entry has:

| Key | Type | Meaning |
| --- | --- | --- |
| `devices` | array | Device mappings for this service. |
| other keys | any | Preserved for other applications. |

Each device mapping has:

| Key | Type | Meaning |
| --- | --- | --- |
| `deviceId` | string | Must match a device `id` in the top-level `devices` list. |
| `serviceId` | number or string | Native ID inside the service. Z-Wave uses numeric node IDs; ZigBee accepts a 16-bit NWK address as a number or as `0x1234`. |
| `eui64` | string, optional | Stable ZigBee EUI-64 identity. Survives NWK-address changes; informational in the current UI. |
| `endpoint` | number, optional | ZigBee application endpoint on the mapped node. Used by the builder device picker. |
| `profile` | number, optional | ZigBee application profile for an endpoint-specific mapping. |
| other keys | any | Preserved. |

### Resolution order

For a service reference, the UI builds an ordered key list:

1. composite key: `key:<protocol>/<transport>/<entry>`;
2. alias key: `alias:<alias>`.

The composite key wins. This means a mapping follows a renamed alias as long as
the protocol/transport/entry identity stays the same. If the composite key has
no entry, the alias key is used.

Numeric service IDs in the range `0..=255` also work as Z-Wave node IDs in the
builder's node picker and message views. For ZigBee, a 16-bit NWK address in
`serviceId` maps the device into the builder's device picker and the parsed
message view. Unknown IDs fall back to the raw address; they are never invented
as labels.

NWK addresses are assigned by the network and can change after a device rejoins.
Prefer recording `eui64` when you need an identity that survives rejoining, and
treat `serviceId` as the current network address.

### Editing tips

- Keep device IDs stable; they are join keys, not display text.
- Prefer composite service keys for mappings that should survive alias renames.
- Duplicate `deviceId` values in `devices` are not expected; keep them unique.
- The bundled file is demo/fixture data. A real deployment can replace it next
  to the executable or in the web bundle.
- Invalid JSON keeps the embedded catalog active.

## Editing safely

Before deploying an edited file:

1. **Validate the JSON.** A trailing comma or missing brace makes the whole file
   fall back to the embedded copy.
2. **Check the protocol key.** `zwave.json` must say `zwave`; `zigbee.json` must
   say `zigbee` with `stack: ezsp`.
3. **Check IDs and references.** Command IDs are scoped to their array, and
   `lengthFrom`/`countFrom` must name an earlier field in the same layout.
4. **Reload or restart the UI.** Web builds pick up the file on reload; native
   builds need a restart.
5. **Verify in the builder and the Messages view.** Open the command you changed
   and decode a frame, rather than assuming the new layout is correct.
6. **Keep a copy of the previous file.** If something looks wrong, restoring the
   old version is faster than debugging a fallback.

If a file is invalid, hodeco keeps the embedded catalog for that file and logs a
warning. The gateway itself keeps running.

## Related pages

- [Configuration](Configuration) — service entries and the `files` paths.
- [Tasks](Tasks) — message triggers and payload conditions.
- [Development](Development) — the codec crates and build checks.
