# Web UI

The bundled egui frontend runs as a browser/WASM app served by the gateway at the same address as the API. It talks to the gateway over one WebSocket and shows the same data as `POST /api/rpc`.

- Open `http://127.0.0.1:8180/` after starting hodeco.
- Local native UI: `hodeco-ui --gateway-url ws://127.0.0.1:8180/api/ws`.
- Demo without a gateway: `?demo=1` in the browser or `--demo` natively.
- Start-up URL details are in [hodeco-ui README](../blob/HEAD/hodeco-ui/README.md).

## Shell

The top bar has eight tabs with number-key shortcuts using Ctrl/Cmd:

| Key | Tab |
| --- | --- |
| `Ctrl/Cmd+1` | Networks |
| `Ctrl/Cmd+2` | Messages |
| `Ctrl/Cmd+3` | Tasks |
| `Ctrl/Cmd+4` | Things |
| `Ctrl/Cmd+5` | States |
| `Ctrl/Cmd+6` | Configuration |
| `Ctrl/Cmd+7` | Server |
| `Ctrl/Cmd+8` | Console |

- Theme switch, connection banner, toasts, and restart banner.
- Tab / Shift+Tab follow a visual focus chain with wrap-around. Lists continue through row controls before leaving the list.
- `Esc` clears a selection or closes an open context pane.
- Reconnect follows the [WebSocket](WebSocket#reconnect-sequence) sequence: subscribe, refresh, continue.
- When a hidden browser tab becomes visible again, the UI immediately reconnects and clears volatile state because a suspended tab may miss a close event.

## Networks

Three sub-tabs: **Networks**, **Services**, **Discovery**.

### Networks

- Read-only list derived from `networks.list`: network ID, protocol, transport, entry, live state, and Things count.
- Selecting a row opens a resizable context pane with **Info** and **Things** tabs.
- **Info** shows network ID, service key/alias/protocol/transport/entry, state/error, controller detail, and distinct node count derived from Thing bindings.
- **Things** lists Things bound to this network with binding names; clicking a Thing opens it in the Things tab.
- Selection follows the underlying service key across alias changes. No network CRUD actions are offered.

### Services

- Service list and add/edit/remove/alias actions.
- Service editor uses the same `ParamDef` metadata as `protocols.catalog`.
- Shows every effective value; writes only explicit overrides.
- Save stays disabled until the override set changes.
- Server-fixed (`const`) fields are read-only with a badge.
- Removing a service or clearing its alias is allowed; references in states, tasks, and Things become unresolved and remain editable.

### Discovery

- Choose protocol, transport, and params, then start a serial-port scan.
- Shows running, finished, cancelled, or failed state, plus probed entries and errors.
- A responding entry can be used when adding a service.

## Messages

### List and filters

- Virtualized gateway-filtered table backed by `messages.list` offset windows (500 rows per request) and the absolute filtered `total`.
- Scroll loads contiguous windows around the visible row; the scrollbar reflects the full total.
- Filters cover state, direction, protocol, transport, service, and payload condition cards.
- Payload filter lists are OR of ANDed conditions; metadata fields are ANDed.
- Each payload card has an enabled checkbox; disabled cards stay editable but do not participate.
- **Options…** adds ANDed search-only conditions that do not hide rows.
- Filter chips summarize active filters; **Clear filters** resets them.
- Selection is kept when the selected message still matches after a filter change.
- Table scrolls horizontally when narrow; column widths persist in browser storage.

### Message detail and actions

- Context pane and expanded dialog share **Summary**, **Hex**, **Parsed**, and **JSON** views.
- Z-Wave views decode serial API layouts, nested command classes, enums, flags, and length/count fields. Notification reports show known type and event labels while accepting newer custom numeric codes.
- ZigBee views decode canonical EZSP frames, raw ASH link frames, nested ZCL clusters and attributes.
- Device labels come from gateway Things bound to the address, otherwise raw addresses are shown.
- Text is selectable; `Ctrl+C` copies the selection. Double-click opens the expanded message dialog.
- **Use payload** menu: **Send again…**, **Add to filters…**, **Add to search options…**.
- **Add to filters/search** opens the payload editor from the message bytes and falls back to raw bytes for unknown payloads.
- Message IDs in run detail and history link back to the Messages list; trigger IDs are shown as plain text.

### Find

- **Find** / `F3` searches the whole current filter result set via `messages.find`.
- **Find previous** / `Shift+F3` steps backwards.
- Payload predicates support ASCII, UTF-8, UTF-16 LE/BE, and binary hex conditions.
- Payload editors support raw bytes, Z-Wave frame conditions, and ZigBee frame conditions.
- **Recognize Z-Wave…** reconstructs a frame condition only when an interpretation matches exactly; ambiguous matches show a chooser with byte offsets.
- Known nodes in Z-Wave condition editors come from gateway Things.

### Send message builder

- Choose a service first; its protocol selects the editor.
- All protocols offer **Raw message**.
- Z-Wave adds **Raw Serial API frame**, **ZW_SEND_DATA (broadcast)**, and the compiled serial command catalog.
- Command classes/commands use static compiled definitions; typed controls cover enums, flags, booleans, numeric fields, packed groups, and variable-width numbers.
- `ZW_SEND_DATA` / `ZW_SEND_DATA_MULTI` TX options come from command metadata; `ACK` and `AUTO_ROUTE` are selected by default.
- SendData callback ID starts random in `0x01..=0xDF`, is editable `0..=255`, and `0` disables completion reporting.
- **Override TTL** toggles per-send TTL; unchecked inherits the service `outgoingMaxTTL`; `0 s` disables expiry.
- ZigBee adds EZSP operations and ZCL composition with cluster/command pickers, direction-aware fields, typed payload fields, and raw bytes.
- ZigBee destination addresses are raw hex; labels resolve from gateway Things.
- **Send again** opens the stored payload in the builder. Serial API commands restore typed fields; incoming application frames map to `ZW_SEND_DATA` to the source node.

## Things

The **Things** tab has **Things** and **Events** sub-tabs.

### Things list

- Compact virtualized searchable list with status badges and filter chips.
- Searchable multi-select scope filter: case-insensitive OR across selected scopes, AND with search and status filters; removable chips sit beside **Clear**.
- Sorting controls.
- Optional **Group by location** checkbox, off by default. Groups include **No location**; grouping adds **Collapse all** / **Expand all**.
- Invalid entries appear as error rows and stay editable/removable.
- Demo mode includes ready, partial, unavailable, and invalid Things plus a large multi-property controller for scroll and property-filter testing.
- Opening the view with no selection selects the first visible Thing automatically.
- Keyboard: Up/Down/PageUp/PageDown/Home/End navigate; clicking the selected row toggles it off; `Escape` clears selection.

### Thing detail header

- Fixed header shows title, ID, location, overall state, description, scopes, history limits, and compact bindings with runtime status.
- Actions: **Poll all**, **Edit**, **History log**, **Delete**.
- Detail tabs: **Properties**, **Actions**, **Events**, **Metadata**.
- Capabilities follow `propertyOrder`, `actionOrder`, and `eventOrder`.

### Properties tab

- Filter chips: **All**, **Writable**, **Readable**, **History log**, **No value**.
- Search, source filter, and **Clear filters**.
- Resizable, full-height, horizontally scrolling merged table with no paging.
- Columns: `Property`, `Value`, `Source`, `Binding`, `Poll`, `Last observed`, `Next poll`, `Error`, `Ops` (`Ops` hidden when the pane is narrow).
- Keyboard: Up/Down/PageUp/PageDown/Home/End navigate; clicking the selected row toggles it off; `Enter` is a no-op; `Escape` clears selection.
- Selecting a row opens an auto-sized resizable bottom pane with property details, **Poll**, typed **Write value**, **Write**, and **Clear selection**.
- Drag the splitter to resize, or double-click it to fit content.
- Tab from the selected row focuses **Write value** (or **Poll** for read-only; **Clear selection** when not ready). Shift+Tab returns to the list with the row still selected.
- The focused control and selected row scroll into view.

### Actions tab

- Each action is its own control group with schema-typed inputs, units, range hints, and separate unit labels.
- An action without an input schema says so and shows no input control.
- Invoke results and errors appear inline.

### Events tab

- Compact table of declared events.
- Columns `Event`, `Binding`, `Codec`, plus nested `Field`, `Type`, and `Constraints` columns aligned in the same row.
- Required fields are marked `*`.

### Metadata tab

- Read-only ordered key/value table with resizable columns.
- Entries stay in entered order; empty metadata is omitted from the API and YAML.

### Thing editor

Opened by **Edit** as a full-page view with a navigation-tree form:

| Section | Contents |
| --- | --- |
| General | Title, derived/editable ID, description, location dropdown with shared locations, scope picker. |
| Bindings | Protocol-aware binding address fields, runtime status, **Request node info** for Z-Wave. |
| Properties | Typed property fields, codec params, poll, history opt-in, order controls, duplicate. |
| Actions | Typed action fields, codec params, order controls. |
| Events | Typed event fields, codec params, order controls. |
| History | Log limits (`maxSize`, `maxRows`); enabled only when a property has history. |
| Metadata | Ordered key/value rows with inline add/remove/reset. |

- All fields follow the Configuration field pattern: label, control, unit selector when applicable, `was:` hint after changes, and Reset.
- Typed schema-parameter editors include the **configuration** Integer/Enum options editor with editable option values and labels.
- Enumerated parameters are marked and the editor hints at adding options.
- Enumerated schema/parameter fields that accept custom values show the known choices plus a typed custom-value control for newer protocol values.
- The scope picker matches the task-label picker.
- **Save** keeps the current editor position and scroll anchor.
- Title-derived IDs are generated for new Things.
- Capability Up/Down ordering is saved as `propertyOrder` / `actionOrder` / `eventOrder`.
- Property **Duplicate** clones a property with a unique key.
- **Edit JSON** toggles a raw JSON editor.
- Invalid raw definitions fall back to a raw editor.
- **Request node info** (Z-Wave binding) sends `ZW_REQUEST_NODE_INFO`, shows supported command classes, and can fill missing properties, actions, and events with conservative defaults.
- When the node supports metadata commands, probing also queries association group names and configuration parameter details/names best effort. Failure of optional queries does not block the basic node-info fill.
- Fill buttons (**Fill properties**, **Fill actions**, **Fill events**, **Fill all**) appear in the binding detail and editor capability sections.
- ZigBee Things have binding fields but no node-discovery/fill flow.

### Thing history log

- Opened by **History log**; full-page and scoped to one Thing.
- Filters: property, period, source.
- Offset-window paging with selection and context pane.
- **Purge history log** clears log segments only; latest values remain.
- Message IDs link to the Messages list; **Back** returns.
- Record and message IDs are shown separately; the record ID opens the record in the log view.

### Events sub-tab

- Live in-memory ring buffer of up to 3,000 `thingPropertyChanged`, `thingEvent`, and `thingStatusChanged` notifications.
- Oldest-to-newest order; auto-follow only while at the bottom and with no selection.
- A selected row stays in place as new events arrive.
- Event data is shown as readable fields and preserved as JSON in the context pane.
- Filters: Thing and event type; **Clear**; stable selection; context pane.
- **Source / Message ID** shows the full UUID link without abbreviating.
- Events clear on an actual connection drop; never persisted or replayed.
- A visibility reconnect preserves the existing in-memory buffer.
- Demo mode emits seeded and periodic notifications of all three kinds.

Network pickers come from `networks.list`; unresolved references stay visible and editable. The States **Collectors** editor uses the same **Save to history log** checkbox on probes; the States screen does not edit Thing-owned collectors.

## States

Two sub-tabs: **Collectors** and **Latest**; plus a per-collector history page.

### Collectors

- Keyboard-selectable collector table with status and Edit/Latest/History log/Poll/Delete actions visible in the default layout.
- **History log** opens that collector's record log, not a combined all-states view.
- Full-page editor has typed command class/command pickers, known-node dropdowns, duration/size controls, and grouped target/probe cards.
- **Copy probes…** appends probes from another saved collector target with unique names/IDs; existing probes are kept; unsaved edits in other editors are not sources.
- Each probe has **Save to history log** (default enabled). It is disabled with a note when collector history is disabled, because the collector switch overrides probe flags.
- Probe **Optimistic updates**: choose the outgoing command, then tick fields from the compiled Z-Wave layout. No ticks match any value; packed/combined fields match at bit level; commands without a layout fall back to exact byte prefix.
- Saving an existing collector keeps the editor open; creating a new collector returns to the list.
- Large collectors use a navigation tree.

### Latest

- One row per runtime probe, including Thing-owned `things/<id>` collectors.
- **Show** filter: **All**, **States only**, **Things only**.
- Searchable **Collector** filter narrows to one user collector or one Thing; choices follow **Show**.
- Any-option label follows **Show** (**All collectors**, **All states**, **All things**).
- Things are labelled with title/location and ID: `Thing: <title> (<location>) · <id>` or `Thing: <id>`.
- Changing filters clears the selected row and context pane and refreshes.
- Filtered status shows `X of Y probes · E errors`; empty result shows `No matching state values`.
- Age uses compact units such as `13h 3m` or `1d 7h`.
- **Action** column is visible in default layout; table scrolls horizontally when narrow.
- Row **Poll** queues an immediate poll for that exact state/target/probe/device point. Thing points use `things.poll`; user collectors use `states.poll`.
- Refreshes silently once per second while open so age and next-poll estimates stay current.
- Row selection opens a resizable context pane with Summary, Hex, Parsed, and JSON views.
- Record ID and linked message ID are separate: record ID opens the state history record; message ID opens the message in Messages.

### History log

- Scoped to one collector, opened from a collector row.
- Keyboard-selectable table of saved records.
- Device filter accepts multiple addresses; source and fixed time-window filters; default is last 24 hours; **All time** available.
- Loads offset windows around the visible row in both directions.
- Context pane matches Latest; Back returns to Collectors; clicking the selected row clears it.
- **Purge history log** deletes saved records after confirmation.

## Tasks

Four sub-tabs: **Tasks**, **Schedules**, **Commands**, **Runs**.

### Task list

- Text actions: **Edit**, **Run**, **Cancel**, **History log**, **Delete**.
- Status row stays visible; empty/filter states render inside the table area.
- **Cancel** is enabled only while the task is running.
- Header shows last run, next run, and suppressed counts.
- **Run now** is disabled when the task is disabled or running.
- **Labels** column; label filter uses OR semantics; task search does not match labels.
- Empty/filter states stay inside the table.

### Task editor

Full-page editor with sections:

- **General**
- **Triggers**
- **Actions**
- **Next**
- **Limits & History log** (can reset defaults)

All sections use structured controls:

- Triggers: message filters with payload condition editor and **Recognize Z-Wave…**, schedule picker, HTTP trigger fields, Thing trigger picker with schema-typed conditions, enter/match mode, and settle `for`.
- Actions: command, message via Send message builder, delay/jitter, enable/disable task, `thingWrite` rows with schema-typed values and units, `thingInvoke` with schema-typed input (or a note when the action has no input schema).
- Next rules: condition, selector command, args, tasks, and exit-code cases.
- Run details render Thing triggers, writes, invoke errors, and batches.
- A Thing condition/input uses the same schema-typed controls as the Things page, with enum/boolean dropdowns, bounded numeric inputs, units, `was:` hints, and Reset.

### Task history log

- Full-page per-task log opened from **History log**.
- Backed by `tasks.history` with `includeFeed: true`, so recent in-memory runs appear even without persistent history.
- 500-row window with absolute row cursor, same chronology, keyboard navigation, selection, and bottom autoscroll as Runs.
- Scrolls horizontally when narrow.
- Trigger, trigger ID, trigger type, outcome, and period filters are sent to `tasks.history`; rows are not filtered locally.
- Selecting a row fetches full detail via `tasks.getRun`.
- Detail pane groups General, Trigger, Actions, Selector, Next tasks, Error, and Raw JSON; all collapsible.

### Runs

- Windowed chronological live feed: oldest first, newest last.
- Shows 200 rows at a time, keeping up to 1,000 local rows.
- Scroll to top loads older rows; scroll to bottom loads newer rows.
- New runs autoscroll only when already at the bottom; otherwise a pending-run counter stays visible.
- Filters: task, trigger type, outcome (including **Running**), period (including **All time**).
- Running rows appear at the bottom with a spinner; **Control** column holds **Cancel**.
- Clicking a row toggles the bottom detail pane; `Esc` or **Close** clears it.
- With a running row selected, Tab moves focus to its **Cancel** action; running detail also offers **Cancel run**.
- Links in details open the related message in Messages.

### Schedules

- List shows rule summary, next time, usage, and text actions.
- **Defaults** editor for shared `location` and `timezone`.
- Timezone uses **Default / Custom**; Custom shows a searchable IANA picker inline.
- Location uses **None / Custom** in the Defaults dialog and **Default / Custom** in the schedule editor.
- Defaults **Save** stays disabled until a setting changes.
- Clearing the location is rejected while any schedule needs it for solar events.
- **Set location…** opens a shared two-pane dialog: coordinates on the left, solar preview for a selectable date on the right.
- When the schedule uses **Default**, the button reads **Set default location…** / **Edit default location…** and the dialog offers **Save default**.
- The schedule dialog also offers **Use as default**, saving coordinates as the shared default and switching the schedule to **Default**.
- Schedule editor is full-page, two-column, with explicit **Refresh** for the server preview.
- `from` / `until`: `YYYY-MM-DD` date field plus optional **Time** checkbox with hour/minute/second controls. Date-only values use the schedule timezone; checked time converts to RFC 3339. Fields normalize on Enter or focus loss; invalid drafts show in the fixed header.
- **Recurrence** is always visible. At and Every empty makes the schedule a one-shot at **From**.
- Structured controls cover At rows, Every base cadence, Repeat, day/month/year filters, and jitter.
- Fixed At times use hour/minute/second controls; solar offsets use signed amount plus unit; Every uses amount/unit controls.
- Repeat has ordered **Repeat after** rows with add/remove controls.
- Special-day builder offers `1st…5th`, `Last`, and `2nd-last…5th-last`; validation accepts `1..=5` and `-5..=-1` and rejects `0`.
- Jitter uses the common **Add jitter** row with a `±` number-plus-unit editor; the editor is disabled (not hidden) when jitter is off.

### Commands

- List with search and status.
- Modal editor for executable, args, working directory, timeout, description.
- Shows task usage; delete is blocked while referenced.
- Standard field controls with `was:` hints and Reset.

## Configuration

- Full-page structured editor for core `config.yaml` sections with a jump-to list.
- Sections: **Paths**, **Catalog files**, **Log**, **HTTP server**, **History log**, **Task engine**, **State engine**.
- Every editable field follows the standard label/control/unit/`was:`/Reset pattern.
- **Save** persists via `config.update` and never restarts automatically.
- If the save response has `restartRequired`, a banner lists affected sections and offers **Restart gateway**.
- **Refresh** reloads the effective config; **Discard** resets unsaved edits.

## Server

- Shows server version, API version, start time and uptime, connection state, message store total, and restart control (**Restart server.**).
- API version mismatch banner when the UI expects a different `apiVersion`.
- Protocol and transport catalog with params, defaults, and descriptions.
- **Copy diagnostics** copies version, connection, and catalog details.
- **Refresh** reloads server info and catalog.

## Console

- Raw JSON RPC diagnostics over the same WebSocket session.
- Method picker (all methods except event subscribe/unsubscribe), generated example params, editable JSON params, **Copy request**, and **Send**.
- Invalid JSON is rejected locally before sending.
- Request history keeps expandable entries with responses and errors; **Clear history** resets it.
- Mutations take effect immediately and bypass UI workflows; a warning banner marks the console as a diagnostics surface.

## Related pages

- [HTTP API](HTTP-API) and [WebSocket](WebSocket) — the wire protocol behind every screen.
- [Things](Things) — model, codecs, runtime, and tasks.
- [States](States) — collectors and latest values.
- [Tasks](Tasks) and [Schedules](Schedules) — automation semantics.
- [Configuration](Configuration) — fields edited in Configuration.
