//! Things tab: thing list/detail, navigation-tree typed definition editor
//! (with raw JSON fallback), thing log, and a live ring buffer of thing
//! notifications.

use super::super::App;
use crate::model;
use crate::theme::palette;
use crate::ui::fields;
use crate::ui::list;
use crate::ui::widgets::ScrollAreaFocusExt as _;
use crate::ui::widgets::{self, ComboOptions, ListNav, Tone};

use egui::{PopupCloseBehavior, RichText, Ui};
use egui_extras::{Column, TableBuilder};
use hodeco_contract::api::notifications::{
    ThingEventNotification, ThingPropertyChangedNotification, ThingStatusChangedNotification,
};
use hodeco_contract::api::things::{
    InvalidThingInfo, NetworksListResult, ThingActionDefinition, ThingActionInfo,
    ThingBindingDefinition, ThingDefinition, ThingEventDefinition, ThingHistoryDefinition,
    ThingInfo, ThingLatestValue, ThingListRow, ThingLogRecord, ThingPropertyDefinition,
    ThingStatusRow, ThingSummary, ThingsCatalogResult,
};
use hodeco_contract::domain::{
    CodecDef, CodecKind, CodecOp, MAX_THING_METADATA_KEY_LEN, MAX_THING_METADATA_KEYS,
    MAX_THING_METADATA_VALUE_LEN, Message, MessageState, ParamDef, ParamType, SchemaType,
    ServiceRef, StateSource, ThingMetadata, ThingState, UnitDef, ValueSchema,
    validate_thing_metadata,
};
use hodeco_contract::utils::{HumanDuration, id_from_name};
use hodeco_zwave::node_info::{self, ConfigurationParameterInfo, NodeInfo, NodeInfoEvent};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::str::FromStr;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;
use uuid::Uuid;
use web_time::Instant;

pub(crate) const THING_EVENT_CAP: usize = 3000;
pub(crate) const THING_LOG_WINDOW_ROWS: u32 = 500;
const THING_LATEST_HEADER_HEIGHT: f32 = 26.0;
const THING_LATEST_ROW_HEIGHT: f32 = 40.0;
/// Width at which the properties table keeps the optional Ops column.
const THING_PROPERTY_OPS_MIN_WIDTH: f32 = 760.0;
const THING_LOG_MIN_WIDTH: f32 = 1120.0;
const LEFT_LIST_WIDTH: f32 = 430.0;
const THING_GROUP_ROW_HEIGHT: f32 = 26.0;
const THING_LOCATION_MAX_LEN: usize = 64;
const THING_SCOPE_MAX_LEN: usize = hodeco_contract::domain::MAX_THING_SCOPE_LEN;
const THING_SCOPE_MAX_COUNT: usize = hodeco_contract::domain::MAX_THING_SCOPES;
const THING_CAPABILITY_KEY_MAX_LEN: usize = hodeco_contract::domain::MAX_CAPABILITY_KEY_LEN;
const THING_EDITOR_NAV_WIDTH: f32 = 240.0;
const NODE_INFO_TIMEOUT: Duration = Duration::from_secs(10);
const NODE_QUERY_TIMEOUT: Duration = Duration::from_secs(6);
const NODE_PROBE_MAX_GROUPS: usize = 16;
const NODE_PROBE_MAX_PARAMETERS: usize = 32;
const SCOPE_PICKER_HEIGHT: f32 = 360.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocationOption {
    pub key: String,
    pub label: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScopeOption {
    pub key: String,
    pub label: String,
    pub count: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct ThingListEntry {
    pub key: String,
    pub id: Option<String>,
    pub title: String,
    pub location: Option<String>,
    pub summary: Option<ThingSummary>,
    pub invalid: bool,
    pub errors: Vec<String>,
}

impl ThingListEntry {
    pub fn from_row(row: ThingListRow) -> Self {
        match row {
            ThingListRow::Valid(summary) => Self {
                key: summary.id.clone(),
                id: Some(summary.id.clone()),
                title: summary.title.clone(),
                location: summary.location.clone(),
                summary: Some(summary),
                invalid: false,
                errors: Vec::new(),
            },
            ThingListRow::Invalid(invalid) => {
                let key = invalid
                    .id
                    .clone()
                    .unwrap_or_else(|| format!("#invalid-{}", invalid.index.unwrap_or(0)));
                let title = invalid
                    .title
                    .clone()
                    .filter(|title| !title.trim().is_empty())
                    .or_else(|| invalid.id.as_ref().map(|id| format!("Invalid thing {id}")))
                    .unwrap_or_else(|| {
                        format!(
                            "Invalid thing #{}",
                            invalid.index.map(|index| index + 1).unwrap_or(1)
                        )
                    });
                Self {
                    key,
                    id: invalid.id,
                    title,
                    location: None,
                    summary: None,
                    invalid: true,
                    errors: invalid.errors,
                }
            }
        }
    }

    pub fn display_title(&self) -> &str {
        if self.title.trim().is_empty() {
            self.id.as_deref().unwrap_or("Invalid thing")
        } else {
            &self.title
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ThingListFilter {
    #[default]
    All,
    Ready,
    Partial,
    Unavailable,
    Invalid,
}

impl ThingListFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Ready,
        Self::Partial,
        Self::Unavailable,
        Self::Invalid,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Ready => "Ready",
            Self::Partial => "Partial",
            Self::Unavailable => "Unavailable",
            Self::Invalid => "Invalid",
        }
    }

    fn matches(self, entry: &ThingListEntry, state: Option<ThingState>) -> bool {
        match self {
            Self::All => true,
            Self::Invalid => entry.invalid,
            Self::Ready => !entry.invalid && state == Some(ThingState::Ready),
            Self::Partial => !entry.invalid && state == Some(ThingState::Partial),
            Self::Unavailable => !entry.invalid && state == Some(ThingState::Unavailable),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ThingListSort {
    #[default]
    Title,
    Location,
    State,
    Id,
    Properties,
}

impl ThingListSort {
    pub const ALL: [Self; 5] = [
        Self::Title,
        Self::Location,
        Self::State,
        Self::Id,
        Self::Properties,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Location => "Location",
            Self::State => "State",
            Self::Id => "ID",
            Self::Properties => "Most properties",
        }
    }
}

fn thing_location_key(entry: &ThingListEntry) -> Option<&str> {
    entry
        .location
        .as_deref()
        .map(str::trim)
        .filter(|location| !location.is_empty())
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum ThingDetail {
    Valid(ThingInfo),
    Invalid(InvalidThingInfo),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThingSection {
    General,
    Bindings,
    Properties,
    Actions,
    Events,
    Metadata,
    History,
}

impl ThingSection {
    const ALL: [Self; 7] = [
        Self::General,
        Self::Bindings,
        Self::Properties,
        Self::Actions,
        Self::Events,
        Self::Metadata,
        Self::History,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Bindings => "Bindings",
            Self::Properties => "Properties",
            Self::Actions => "Actions",
            Self::Events => "Events",
            Self::Metadata => "Metadata",
            Self::History => "History log",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ThingNav {
    Section(ThingSection),
    Binding(String),
    Property(String),
    Action(String),
    Event(String),
    Metadata(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThingMetadataRow {
    pub id: u64,
    pub key: String,
    pub value: String,
    /// Loaded key/value pair for an existing entry; `None` for entries added
    /// in this editor session.
    pub baseline: Option<(String, String)>,
}

fn metadata_rows_from_map(
    metadata: &ThingMetadata,
    baseline: Option<&ThingMetadata>,
    next_id: &mut u64,
) -> Vec<ThingMetadataRow> {
    metadata
        .iter()
        .map(|(key, value)| {
            let id = *next_id;
            *next_id = next_id.wrapping_add(1);
            ThingMetadataRow {
                id,
                key: key.clone(),
                value: value.clone(),
                baseline: baseline.and_then(|previous| {
                    previous
                        .get(key)
                        .map(|previous_value| (key.clone(), previous_value.clone()))
                }),
            }
        })
        .collect()
}

pub(crate) fn metadata_rows_to_map(rows: &[ThingMetadataRow]) -> ThingMetadata {
    let mut map = ThingMetadata::new();
    for row in rows {
        let key = row.key.trim();
        if key.is_empty() && row.value.is_empty() {
            continue;
        }
        if key.is_empty() {
            continue;
        }
        // Keep the entered row position; if a key was edited to duplicate an
        // earlier one the validation error blocks saving anyway.
        map.insert(key.to_string(), row.value.clone());
    }
    map
}

pub(crate) fn metadata_rows_signature(rows: &[ThingMetadataRow]) -> Vec<(String, String)> {
    rows.iter()
        .filter(|row| !(row.key.trim().is_empty() && row.value.is_empty()))
        .map(|row| (row.key.trim().to_string(), row.value.clone()))
        .collect()
}

/// Per-row validation errors plus section-level errors.
fn metadata_rows_validation_errors(
    rows: &[ThingMetadataRow],
) -> (BTreeMap<u64, String>, Vec<String>) {
    let mut row_errors = BTreeMap::new();
    let mut section_errors = Vec::new();
    let mut seen: BTreeMap<String, u64> = BTreeMap::new();
    let mut count = 0usize;
    for row in rows {
        let key = row.key.trim();
        if key.is_empty() && row.value.is_empty() {
            continue;
        }
        count += 1;
        let mut error = None;
        if key.is_empty() {
            error = Some("Key is required.".to_string());
        } else if key.chars().count() > MAX_THING_METADATA_KEY_LEN {
            error = Some(format!(
                "Key must be at most {MAX_THING_METADATA_KEY_LEN} characters."
            ));
        } else if key.chars().any(char::is_control) {
            error = Some("Key must not contain control characters.".to_string());
        } else if row.value.chars().count() > MAX_THING_METADATA_VALUE_LEN {
            error = Some(format!(
                "Value must be at most {MAX_THING_METADATA_VALUE_LEN} characters."
            ));
        } else if seen.contains_key(key) {
            error = Some(format!("Duplicate key '{key}'."));
        } else {
            seen.insert(key.to_string(), row.id);
        }
        if let Some(error) = error {
            row_errors.insert(row.id, error);
        }
    }
    if count > MAX_THING_METADATA_KEYS {
        section_errors.push(format!(
            "At most {MAX_THING_METADATA_KEYS} metadata entries are allowed."
        ));
    }
    (row_errors, section_errors)
}

#[derive(Debug, Clone)]
pub(crate) struct ThingEditor {
    pub original_id: Option<String>,
    pub is_new: bool,
    pub id_auto: bool,
    pub text: String,
    pub error: Option<String>,
    pub saving: bool,
    pub draft: Option<ThingDefinition>,
    pub raw_mode: bool,
    pub nav: ThingNav,
    /// Monotonic anchor for the detail scroll area and editor widget IDs.
    /// Navigation and add/remove change it; renaming a capability key in
    /// place does not, so the focused key field keeps its egui identity.
    pub(crate) nav_scroll_revision: u64,
    /// Maps a renamed capability key back to its loaded baseline key so the
    /// `was:` hints and Reset buttons keep referring to the saved item.
    pub(crate) baseline_keys: BTreeMap<(u8, String), String>,
    expanded_bindings: bool,
    expanded_properties: bool,
    expanded_actions: bool,
    expanded_events: bool,
    expanded_metadata: bool,
    reveal_nav: bool,
    pub poll_text: BTreeMap<String, String>,
    pub history_size_text: String,
    pub invalid_fields: BTreeSet<String>,
    pub editor_error: Option<String>,
    pub baseline: Option<ThingDefinition>,
    pub baseline_text: String,
    pub(crate) node_probe: Option<ThingNodeProbe>,
    pub validation_errors: Vec<String>,
    pub location_text: String,
    pub scope_search: String,
    pub scope_picker_was_open: bool,
    pub metadata_rows: Vec<ThingMetadataRow>,
    pub next_metadata_row_id: u64,
    pub(crate) metadata_scroll_pending: bool,
}

impl ThingEditor {
    fn from_draft(
        original_id: Option<String>,
        is_new: bool,
        draft: ThingDefinition,
        raw_mode: bool,
    ) -> Self {
        let poll_text = draft
            .properties
            .iter()
            .map(|(name, property)| {
                (
                    name.clone(),
                    property
                        .poll
                        .map(format_duration_ms)
                        .unwrap_or_else(|| "30 s".to_string()),
                )
            })
            .collect();
        let history_size_text = draft
            .history
            .as_ref()
            .and_then(|history| history.max_bytes)
            .map(format_size_bytes)
            .unwrap_or_else(|| "10 MiB".to_string());
        let location_text = draft.location.clone().unwrap_or_default();
        let mut next_metadata_row_id = 0;
        let metadata_rows = metadata_rows_from_map(
            &draft.metadata,
            Some(&draft.metadata),
            &mut next_metadata_row_id,
        );
        let text = model::pretty_json(&draft);
        Self {
            original_id,
            is_new,
            id_auto: is_new,
            text: text.clone(),
            error: None,
            saving: false,
            draft: Some(draft.clone()),
            raw_mode,
            nav: ThingNav::Section(ThingSection::General),
            nav_scroll_revision: 0,
            baseline_keys: BTreeMap::new(),
            expanded_bindings: true,
            expanded_properties: true,
            expanded_actions: true,
            expanded_events: true,
            expanded_metadata: true,
            reveal_nav: false,
            poll_text,
            history_size_text,
            invalid_fields: BTreeSet::new(),
            editor_error: None,
            baseline: Some(draft),
            baseline_text: text,
            node_probe: None,
            validation_errors: Vec::new(),
            location_text,
            scope_search: String::new(),
            scope_picker_was_open: false,
            metadata_rows,
            next_metadata_row_id,
            metadata_scroll_pending: false,
        }
    }

    pub fn new_add() -> Self {
        let title = "New thing".to_string();
        let draft = ThingDefinition {
            id: id_from_name("thing", &title),
            title,
            ..ThingDefinition::default()
        };
        Self::from_draft(None, true, draft, false)
    }

    pub fn edit_valid(info: &ThingInfo) -> Self {
        let definition = definition_from_info(info);
        Self::from_draft(Some(info.id.clone()), false, definition, false)
    }

    pub fn edit_invalid(id: &str, invalid: &InvalidThingInfo) -> Self {
        let mut value = invalid.definition.clone();
        if let Some(object) = value.as_object_mut() {
            let missing_id = object
                .get("id")
                .and_then(Value::as_str)
                .is_none_or(|value| value.trim().is_empty());
            if missing_id {
                object.insert("id".to_string(), Value::String(id.to_string()));
            }
        }
        let parsed = serde_json::from_value::<ThingDefinition>(value.clone()).ok();
        match parsed {
            Some(draft) => {
                let mut editor = Self::from_draft(Some(id.to_string()), false, draft, true);
                editor.text = model::pretty_json(&value);
                editor.baseline_text = editor.text.clone();
                editor.baseline = editor.draft.clone();
                editor.validation_errors = invalid.errors.clone();
                editor
            }
            None => {
                let text = model::pretty_json(&value);
                Self {
                    original_id: Some(id.to_string()),
                    is_new: false,
                    id_auto: false,
                    text: text.clone(),
                    error: None,
                    saving: false,
                    draft: None,
                    raw_mode: true,
                    nav: ThingNav::Section(ThingSection::General),
                    nav_scroll_revision: 0,
                    baseline_keys: BTreeMap::new(),
                    expanded_bindings: true,
                    expanded_properties: true,
                    expanded_actions: true,
                    expanded_events: true,
                    expanded_metadata: true,
                    reveal_nav: false,
                    poll_text: BTreeMap::new(),
                    history_size_text: String::new(),
                    invalid_fields: BTreeSet::new(),
                    editor_error: None,
                    baseline: None,
                    baseline_text: text,
                    node_probe: None,
                    validation_errors: invalid.errors.clone(),
                    location_text: String::new(),
                    scope_search: String::new(),
                    scope_picker_was_open: false,
                    metadata_rows: Vec::new(),
                    next_metadata_row_id: 0,
                    metadata_scroll_pending: false,
                }
            }
        }
    }

    pub fn is_dirty(&self) -> bool {
        if self.raw_mode || self.draft.is_none() {
            self.text.trim() != self.baseline_text.trim()
        } else if self.draft.as_ref() != self.baseline.as_ref() {
            true
        } else {
            let baseline_signature: Vec<(String, String)> = self
                .baseline
                .as_ref()
                .map(|definition| {
                    definition
                        .metadata
                        .iter()
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect()
                })
                .unwrap_or_default();
            metadata_rows_signature(&self.metadata_rows) != baseline_signature
        }
    }

    /// Applies a successfully saved update and keeps the editor open with a
    /// clean baseline while preserving the current navigation position, scroll
    /// anchor, and expanded sections.
    pub fn apply_saved(&mut self, saved: ThingDefinition) {
        let raw_mode = self.raw_mode;
        let nav = self.nav.clone();
        let nav_scroll_revision = self.nav_scroll_revision;
        let expanded_bindings = self.expanded_bindings;
        let expanded_properties = self.expanded_properties;
        let expanded_actions = self.expanded_actions;
        let expanded_events = self.expanded_events;
        let expanded_metadata = self.expanded_metadata;
        let reveal_nav = self.reveal_nav;
        let node_probe = self.node_probe.clone();
        let mut next = Self::from_draft(Some(saved.id.clone()), false, saved, raw_mode);
        next.nav = nav;
        next.nav_scroll_revision = nav_scroll_revision;
        next.expanded_bindings = expanded_bindings;
        next.expanded_properties = expanded_properties;
        next.expanded_actions = expanded_actions;
        next.expanded_events = expanded_events;
        next.expanded_metadata = expanded_metadata;
        next.reveal_nav = reveal_nav;
        next.node_probe = node_probe;
        next.error = None;
        *self = next;
    }

    fn basic_validation(definition: &ThingDefinition, is_new: bool) -> Result<(), String> {
        if definition.title.trim().is_empty() {
            return Err("title is required".to_string());
        }
        if is_new && definition.id.trim().is_empty() {
            return Err("id is required".to_string());
        }
        if !is_new && definition.id.trim().is_empty() {
            return Err("id is required when updating a thing".to_string());
        }
        if definition.scopes.len() > THING_SCOPE_MAX_COUNT {
            return Err(format!(
                "at most {THING_SCOPE_MAX_COUNT} scopes are allowed"
            ));
        }
        let mut seen_scopes = BTreeSet::new();
        for scope in &definition.scopes {
            let scope = scope.trim();
            if scope.is_empty() {
                return Err("scopes cannot be empty".to_string());
            }
            if !is_valid_thing_scope(scope) {
                return Err(format!(
                    "scope '{scope}' must use lowercase letters, digits, '_' or '-' (max {THING_SCOPE_MAX_LEN} characters)"
                ));
            }
            if !seen_scopes.insert(scope.to_lowercase()) {
                return Err(format!("duplicate scope '{scope}'"));
            }
        }
        if let Some(error) = validate_thing_metadata(&definition.metadata)
            .into_iter()
            .next()
        {
            return Err(error);
        }
        for (name, property) in &definition.properties {
            if !definition.bindings.contains_key(&property.binding) {
                return Err(format!(
                    "property '{name}' references unknown binding '{}'",
                    property.binding
                ));
            }
        }
        for (name, action) in &definition.actions {
            if !definition.bindings.contains_key(&action.binding) {
                return Err(format!(
                    "action '{name}' references unknown binding '{}'",
                    action.binding
                ));
            }
        }
        for (name, event) in &definition.events {
            if !definition.bindings.contains_key(&event.binding) {
                return Err(format!(
                    "event '{name}' references unknown binding '{}'",
                    event.binding
                ));
            }
        }
        Ok(())
    }

    pub fn parse(&self) -> Result<ThingDefinition, String> {
        if self.raw_mode || self.draft.is_none() {
            let definition: ThingDefinition = serde_json::from_str(self.text.trim())
                .map_err(|error| format!("invalid thing definition JSON: {error}"))?;
            Self::basic_validation(&definition, self.is_new)?;
            return Ok(definition);
        }
        let mut definition = self.draft.clone().unwrap_or_default();
        if !self.invalid_fields.is_empty() {
            return Err("one or more fields contain invalid values".to_string());
        }
        let (row_errors, section_errors) = metadata_rows_validation_errors(&self.metadata_rows);
        if let Some(error) = section_errors
            .first()
            .or_else(|| row_errors.values().next())
        {
            return Err(error.clone());
        }
        definition.scopes = definition
            .scopes
            .iter()
            .map(|scope| scope.trim().to_string())
            .collect();
        definition.metadata = metadata_rows_to_map(&self.metadata_rows);
        Self::basic_validation(&definition, self.is_new)?;
        Ok(definition)
    }

    fn sync_raw_from_draft(&mut self) {
        let metadata = metadata_rows_to_map(&self.metadata_rows);
        if let Some(draft) = &mut self.draft {
            draft.metadata = metadata;
        }
        if let Some(draft) = &self.draft {
            self.text = model::pretty_json(draft);
        }
    }

    fn sync_draft_from_raw(&mut self) -> Result<(), String> {
        let definition: ThingDefinition = serde_json::from_str(self.text.trim())
            .map_err(|error| format!("invalid thing definition JSON: {error}"))?;
        let baseline = self.baseline.clone();
        let baseline_text = self.baseline_text.clone();
        let id_auto = self.id_auto;
        let mut editor = Self::from_draft(self.original_id.clone(), self.is_new, definition, false);
        editor.id_auto = id_auto;
        let baseline_metadata = baseline.as_ref().map(|definition| &definition.metadata);
        let mut next_id = 0;
        editor.metadata_rows = editor
            .draft
            .as_ref()
            .map(|draft| metadata_rows_from_map(&draft.metadata, baseline_metadata, &mut next_id))
            .unwrap_or_default();
        editor.next_metadata_row_id = next_id;
        editor.baseline = baseline;
        editor.baseline_text = baseline_text;
        editor.error = self.error.clone();
        editor.saving = self.saving;
        *self = editor;
        Ok(())
    }

    fn reconcile_nav(&mut self) {
        let draft = self.draft.as_ref();
        let Some(draft) = draft else {
            return;
        };
        let valid = match &self.nav {
            ThingNav::Section(_) => true,
            ThingNav::Binding(key) => draft.bindings.contains_key(key),
            ThingNav::Property(key) => draft.properties.contains_key(key),
            ThingNav::Action(key) => draft.actions.contains_key(key),
            ThingNav::Event(key) => draft.events.contains_key(key),
            ThingNav::Metadata(key) => self
                .metadata_rows
                .iter()
                .any(|row| row.key.trim() == key.as_str()),
        };
        if valid {
            return;
        }
        self.nav = ThingNav::Section(match self.nav {
            ThingNav::Binding(_) => ThingSection::Bindings,
            ThingNav::Property(_) => ThingSection::Properties,
            ThingNav::Action(_) => ThingSection::Actions,
            ThingNav::Event(_) => ThingSection::Events,
            ThingNav::Metadata(_) => ThingSection::Metadata,
            ThingNav::Section(section) => section,
        });
    }

    fn select_nav(&mut self, nav: ThingNav) {
        let metadata_row = matches!(nav, ThingNav::Metadata(_));
        if self.nav != nav {
            self.nav = nav;
            self.nav_scroll_revision = self.nav_scroll_revision.wrapping_add(1);
            self.reveal_nav = true;
            match self.nav {
                ThingNav::Binding(_) => self.expanded_bindings = true,
                ThingNav::Property(_) => self.expanded_properties = true,
                ThingNav::Action(_) => self.expanded_actions = true,
                ThingNav::Event(_) => self.expanded_events = true,
                ThingNav::Metadata(_) => self.expanded_metadata = true,
                ThingNav::Section(_) => {}
            }
        }
        if metadata_row {
            self.metadata_scroll_pending = true;
        }
    }

    /// Keeps the current item selected after an in-place key rename without
    /// changing the scroll/widget anchor or requesting a nav-tree reveal.
    fn rename_nav(&mut self, nav: ThingNav) {
        self.nav = nav;
    }

    fn baseline_key(&self, kind: u8, key: &str) -> String {
        self.baseline_keys
            .get(&(kind, key.to_string()))
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    fn record_rename(&mut self, kind: u8, old: &str, new: &str) {
        let origin = self
            .baseline_keys
            .remove(&(kind, old.to_string()))
            .unwrap_or_else(|| old.to_string());
        if origin == new {
            self.baseline_keys.remove(&(kind, new.to_string()));
        } else {
            self.baseline_keys.insert((kind, new.to_string()), origin);
        }
    }

    fn forget_baseline_key(&mut self, kind: u8, key: &str) {
        self.baseline_keys.remove(&(kind, key.to_string()));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NodeProbeStep {
    NodeInfo,
    AssociationGroupings,
    AssociationGroupName(u8),
    ConfigProperties(u16),
    ConfigName(u16),
}

/// One best-effort node discovery session in the Thing editor. It sends
/// `ZW_REQUEST_NODE_INFO`, derives supported command classes, then queries
/// association group names and configuration parameter metadata when the
/// node reports those command classes. Every query advances by message
/// notifications and has a non-blocking timeout, so the editor never waits.
#[derive(Debug, Clone)]
pub(crate) struct ThingNodeProbe {
    pub binding: String,
    pub network: String,
    pub node: u8,
    pub service: ServiceRef,
    pub info: Option<NodeInfo>,
    pub group_count: Option<u8>,
    pub group_names: BTreeMap<u8, String>,
    pub config_parameters: BTreeMap<u16, ConfigurationParameterInfo>,
    pub config_names: BTreeMap<u16, String>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub fill_message: Option<String>,
    step: Option<NodeProbeStep>,
    queue: VecDeque<NodeProbeStep>,
    pending_send: Option<Vec<u8>>,
    awaiting_since: Option<Instant>,
    skip_group_names: bool,
    skip_config_names: bool,
    config_names_queued: bool,
}

impl ThingNodeProbe {
    fn start(
        binding_key: &str,
        binding: &ThingBindingDefinition,
        service: ServiceRef,
    ) -> Option<Self> {
        let node = binding.node?;
        let frame = node_info::request_node_info_frame(node)?;
        Some(Self {
            binding: binding_key.to_string(),
            network: binding.network.clone(),
            node,
            service,
            info: None,
            group_count: None,
            group_names: BTreeMap::new(),
            config_parameters: BTreeMap::new(),
            config_names: BTreeMap::new(),
            error: None,
            notice: None,
            fill_message: None,
            step: Some(NodeProbeStep::NodeInfo),
            queue: VecDeque::new(),
            pending_send: Some(frame),
            awaiting_since: None,
            skip_group_names: false,
            skip_config_names: false,
            config_names_queued: false,
        })
    }

    pub(crate) fn matches_binding(
        &self,
        binding_key: &str,
        binding: &ThingBindingDefinition,
    ) -> bool {
        self.binding == binding_key
            && self.network == binding.network
            && binding.node == Some(self.node)
    }

    pub(crate) fn active(&self) -> bool {
        self.step.is_some() || self.pending_send.is_some()
    }

    pub(crate) fn status_text(&self) -> String {
        if let Some(error) = &self.error {
            return error.clone();
        }
        match &self.step {
            Some(NodeProbeStep::NodeInfo) => {
                format!("Waiting for node {} information...", self.node)
            }
            Some(NodeProbeStep::AssociationGroupings) => {
                "Querying association group count...".to_string()
            }
            Some(NodeProbeStep::AssociationGroupName(group)) => {
                format!("Querying association group {group} name...")
            }
            Some(NodeProbeStep::ConfigProperties(parameter)) => {
                format!("Querying configuration parameter {parameter}...")
            }
            Some(NodeProbeStep::ConfigName(parameter)) => {
                format!("Querying configuration parameter {parameter} name...")
            }
            None if self.info.is_some() => "Node information received.".to_string(),
            None => String::new(),
        }
    }

    fn append_notice(&mut self, notice: &str) {
        match &mut self.notice {
            Some(existing) if !existing.is_empty() => {
                if !existing.contains(notice) {
                    existing.push(' ');
                    existing.push_str(notice);
                }
            }
            _ => self.notice = Some(notice.to_string()),
        }
    }

    fn tick(&mut self, now: Instant) {
        let Some(since) = self.awaiting_since else {
            return;
        };
        let timeout = if matches!(self.step, Some(NodeProbeStep::NodeInfo)) {
            NODE_INFO_TIMEOUT
        } else {
            NODE_QUERY_TIMEOUT
        };
        if now.duration_since(since) < timeout {
            return;
        }
        self.awaiting_since = None;
        match self.step.take() {
            Some(NodeProbeStep::NodeInfo) => {
                self.queue.clear();
                self.pending_send = None;
                self.error = Some("Node information request timed out.".to_string());
                return;
            }
            Some(NodeProbeStep::AssociationGroupings) => {
                self.skip_group_names = true;
                self.queue
                    .retain(|step| !matches!(step, NodeProbeStep::AssociationGroupName(_)));
                self.append_notice("Association metadata query timed out.");
            }
            Some(NodeProbeStep::AssociationGroupName(_)) => {
                self.skip_group_names = true;
                self.queue
                    .retain(|step| !matches!(step, NodeProbeStep::AssociationGroupName(_)));
                self.append_notice("Association group name query timed out.");
            }
            Some(NodeProbeStep::ConfigProperties(_)) => {
                self.skip_config_names = true;
                self.queue.retain(|step| {
                    !matches!(
                        step,
                        NodeProbeStep::ConfigProperties(_) | NodeProbeStep::ConfigName(_)
                    )
                });
                self.append_notice("Configuration metadata query timed out.");
            }
            Some(NodeProbeStep::ConfigName(_)) => {
                self.skip_config_names = true;
                self.queue
                    .retain(|step| !matches!(step, NodeProbeStep::ConfigName(_)));
                self.append_notice("Configuration name query timed out.");
            }
            None => {}
        }
        self.start_next_step();
    }

    fn start_next_step(&mut self) {
        self.awaiting_since = None;
        while let Some(step) = self.queue.pop_front() {
            let data = match &step {
                NodeProbeStep::AssociationGroupings => {
                    Some(node_info::association_groupings_get_command())
                }
                NodeProbeStep::AssociationGroupName(group) => {
                    Some(node_info::association_group_name_get_command(*group))
                }
                NodeProbeStep::ConfigProperties(parameter) => {
                    Some(node_info::configuration_properties_get_command(*parameter))
                }
                NodeProbeStep::ConfigName(parameter) => {
                    Some(node_info::configuration_name_get_command(*parameter))
                }
                NodeProbeStep::NodeInfo => None,
            };
            let Some(data) = data else {
                continue;
            };
            if data.len() < 2 {
                continue;
            }
            if let Some(frame) = hodeco_zwave::build_send_data(
                self.node,
                data[0],
                data[1],
                &data[2..],
                None,
                next_node_probe_callback_id(),
            ) {
                self.pending_send = Some(frame);
                self.step = Some(step);
                return;
            }
        }
        self.step = None;
        self.pending_send = None;
    }

    fn handle_message(&mut self, payload: &[u8]) {
        if self.awaiting_since.is_none() {
            // The next query has not been sent yet (or the probe already
            // timed out); ignore late or unrelated traffic.
            return;
        }
        let Some(step) = self.step.clone() else {
            return;
        };
        match step {
            NodeProbeStep::NodeInfo => {
                let mut matched = None;
                for event in node_info::parse_node_info_events(payload) {
                    match &event {
                        NodeInfoEvent::Received(info) if info.node_id == self.node => {
                            matched = Some(event);
                            break;
                        }
                        NodeInfoEvent::Failed { node_id } if *node_id == self.node => {
                            matched = Some(event);
                            break;
                        }
                        _ => {}
                    }
                }
                match matched {
                    Some(NodeInfoEvent::Received(info)) => {
                        let classes = info.supported_classes.clone();
                        let mut queue = VecDeque::new();
                        if classes.contains(&node_info::CC_ASSOCIATION) {
                            queue.push_back(NodeProbeStep::AssociationGroupings);
                        }
                        if classes.contains(&node_info::CC_CONFIGURATION) {
                            queue.push_back(NodeProbeStep::ConfigProperties(1));
                        }
                        self.info = Some(info);
                        self.error = None;
                        self.queue = queue;
                        self.start_next_step();
                    }
                    Some(NodeInfoEvent::Failed { .. }) => {
                        self.error = Some(format!(
                            "Node {} did not report node information.",
                            self.node
                        ));
                        self.step = None;
                        self.queue.clear();
                        self.pending_send = None;
                        self.awaiting_since = None;
                    }
                    _ => {}
                }
            }
            NodeProbeStep::AssociationGroupings => {
                let Some((source, count)) = node_info::parse_association_groupings_report(payload)
                else {
                    return;
                };
                if source != self.node {
                    return;
                }
                self.group_count = Some(count);
                let supports_names = self.info.as_ref().is_some_and(|info| {
                    info.supported_classes
                        .contains(&node_info::CC_ASSOCIATION_GRP_INFO)
                });
                if supports_names && !self.skip_group_names {
                    let limit = usize::from(count).min(NODE_PROBE_MAX_GROUPS);
                    for group in (1..=limit).rev() {
                        self.queue
                            .push_front(NodeProbeStep::AssociationGroupName(group as u8));
                    }
                }
                self.start_next_step();
            }
            NodeProbeStep::AssociationGroupName(group) => {
                let Some((source, reported_group, name)) =
                    node_info::parse_association_group_name_report(payload)
                else {
                    return;
                };
                if source != self.node || reported_group != group {
                    return;
                }
                if !name.trim().is_empty() {
                    self.group_names.insert(group, name);
                }
                self.start_next_step();
            }
            NodeProbeStep::ConfigProperties(parameter) => {
                let Some((source, info)) =
                    node_info::parse_configuration_properties_report(payload)
                else {
                    return;
                };
                if source != self.node || info.parameter != parameter {
                    return;
                }
                let next = info.next_parameter;
                self.config_parameters.insert(parameter, info);
                let valid_next = next != 0
                    && next != parameter
                    && !self.config_parameters.contains_key(&next)
                    && self.config_parameters.len() < NODE_PROBE_MAX_PARAMETERS;
                if valid_next {
                    self.queue.push_front(NodeProbeStep::ConfigProperties(next));
                } else if !self.skip_config_names && !self.config_names_queued {
                    self.config_names_queued = true;
                    let parameters: Vec<u16> = self.config_parameters.keys().copied().collect();
                    for parameter in parameters.into_iter().rev() {
                        self.queue.push_front(NodeProbeStep::ConfigName(parameter));
                    }
                }
                self.start_next_step();
            }
            NodeProbeStep::ConfigName(parameter) => {
                let Some((source, reported_parameter, name)) =
                    node_info::parse_configuration_name_report(payload)
                else {
                    return;
                };
                if source != self.node || reported_parameter != parameter {
                    return;
                }
                if !name.trim().is_empty() {
                    self.config_names.insert(parameter, name);
                }
                self.start_next_step();
            }
        }
    }
}

fn next_node_probe_callback_id() -> u8 {
    static NEXT: AtomicU8 = AtomicU8::new(0x30);
    loop {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        // Keep clear of callback ID 0 and the state engine's polling range.
        if (0x01..=0xDF).contains(&id) {
            return id;
        }
    }
}

/// Feeds one incoming Z-Wave message to the editor's active node probe.
pub(crate) fn handle_node_probe_message(app: &mut App, message: &Message) {
    if message.state != MessageState::Incoming {
        return;
    }
    let Some(probe) = app
        .things
        .editor
        .as_mut()
        .and_then(|editor| editor.node_probe.as_mut())
    else {
        return;
    };
    if !model::refs_match(&app.services, &message.service, &probe.service) {
        return;
    }
    probe.handle_message(message.payload.as_slice());
}

fn is_valid_thing_scope(scope: &str) -> bool {
    hodeco_contract::domain::is_valid_scope_token(scope)
}

fn ordered_capability_names<T>(order: &[String], map: &BTreeMap<String, T>) -> Vec<String> {
    hodeco_contract::domain::ordered_keys(order, map.keys())
}

fn codec_definition<'a>(
    catalog: Option<&'a ThingsCatalogResult>,
    codec_id: &str,
    kind: CodecKind,
) -> Option<&'a CodecDef> {
    let catalog = catalog?;
    catalog
        .protocols
        .iter()
        .flat_map(|protocol| protocol.codecs.iter())
        .find(|codec| codec.id == codec_id && codec.kind == kind)
}

fn format_duration_ms(milliseconds: u64) -> String {
    HumanDuration::from_std(std::time::Duration::from_millis(milliseconds)).to_string()
}

fn format_size_bytes(bytes: u64) -> String {
    hodeco_contract::utils::Size::from_bytes(bytes).to_string()
}

fn definition_from_info(info: &ThingInfo) -> ThingDefinition {
    ThingDefinition {
        id: info.id.clone(),
        title: info.title.clone(),
        description: info.description.clone(),
        location: info.location.clone(),
        scopes: info.scopes.clone(),
        metadata: info.metadata.clone(),
        history: info.history.clone(),
        bindings: info.bindings.clone(),
        properties: info
            .properties
            .iter()
            .map(|(name, property)| {
                (
                    name.clone(),
                    ThingPropertyDefinition {
                        title: property.title.clone(),
                        description: property.description.clone(),
                        poll: property.poll,
                        history: property.history,
                        binding: property.binding.clone(),
                        codec: property.codec.clone(),
                        params: property.params.clone(),
                    },
                )
            })
            .collect(),
        actions: info
            .actions
            .iter()
            .map(|(name, action)| {
                (
                    name.clone(),
                    ThingActionDefinition {
                        title: action.title.clone(),
                        description: action.description.clone(),
                        binding: action.binding.clone(),
                        codec: action.codec.clone(),
                        params: action.params.clone(),
                    },
                )
            })
            .collect(),
        events: info
            .events
            .iter()
            .map(|(name, event)| {
                (
                    name.clone(),
                    ThingEventDefinition {
                        title: event.title.clone(),
                        description: event.description.clone(),
                        binding: event.binding.clone(),
                        codec: event.codec.clone(),
                        params: event.params.clone(),
                    },
                )
            })
            .collect(),
        property_order: info.property_order.clone(),
        action_order: info.action_order.clone(),
        event_order: info.event_order.clone(),
    }
}

pub(crate) fn parse_thing_get(value: Value) -> Result<ThingDetail, String> {
    if let Ok(info) = serde_json::from_value::<ThingInfo>(value.clone()) {
        return Ok(ThingDetail::Valid(info));
    }
    match serde_json::from_value::<InvalidThingInfo>(value) {
        Ok(invalid) => Ok(ThingDetail::Invalid(invalid)),
        Err(error) => Err(format!("invalid response payload: {error}")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThingEventKind {
    PropertyChanged,
    Event,
    StatusChanged,
}

impl ThingEventKind {
    pub const ALL: [Self; 3] = [Self::PropertyChanged, Self::Event, Self::StatusChanged];

    pub const fn label(self) -> &'static str {
        match self {
            Self::PropertyChanged => "Property changed",
            Self::Event => "Event",
            Self::StatusChanged => "Status changed",
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::PropertyChanged => Tone::Info,
            Self::Event => Tone::Success,
            Self::StatusChanged => Tone::Warning,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ThingEventEntry {
    pub time: chrono::DateTime<chrono::Utc>,
    pub kind: ThingEventKind,
    pub thing: String,
    pub name: String,
    pub detail: String,
    pub data: Option<Value>,
    pub source: Option<StateSource>,
    pub message_id: Option<Uuid>,
}

impl ThingEventEntry {
    pub fn property(update: &ThingPropertyChangedNotification) -> Self {
        let mut detail = format_value(&update.value, None);
        if let Some(previous) = &update.previous
            && previous != &update.value
        {
            detail.push_str(&format!(" (was {})", format_value(previous, None)));
        }
        Self {
            time: update.time,
            kind: ThingEventKind::PropertyChanged,
            thing: update.thing.clone(),
            name: update.property.clone(),
            detail,
            data: None,
            source: Some(update.source),
            message_id: update.message_id,
        }
    }

    pub fn event(update: &ThingEventNotification) -> Self {
        Self {
            time: update.time,
            kind: ThingEventKind::Event,
            thing: update.thing.clone(),
            name: update.event.clone(),
            detail: format_event_data(&update.data),
            data: Some(update.data.clone()),
            source: None,
            message_id: Some(update.message_id),
        }
    }

    pub fn status_changed(update: &ThingStatusChangedNotification) -> Self {
        let bindings = update
            .bindings
            .iter()
            .map(|binding| format!("{}: {}", binding.name, binding_state_label(binding.state)))
            .collect::<Vec<_>>()
            .join(", ");
        let detail = if bindings.is_empty() {
            thing_state_label(update.state).to_string()
        } else {
            format!("{} ({bindings})", thing_state_label(update.state))
        };
        Self {
            time: chrono::Utc::now(),
            kind: ThingEventKind::StatusChanged,
            thing: update.thing.clone(),
            name: "status".to_string(),
            detail,
            data: None,
            source: None,
            message_id: None,
        }
    }
}

fn format_event_data(value: &Value) -> String {
    match value {
        Value::Object(map) if map.is_empty() => "-".to_string(),
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by_key(|(name, _)| name.as_str());
            entries
                .into_iter()
                .map(|(name, value)| format!("{name}: {}", format_event_value(value)))
                .collect::<Vec<_>>()
                .join(", ")
        }
        Value::Array(items) if items.is_empty() => "—".to_string(),
        Value::Array(items) => items
            .iter()
            .map(format_event_value)
            .collect::<Vec<_>>()
            .join(", "),
        other => format_event_value(other),
    }
}

fn format_event_value(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => format_number(number, None),
        Value::Null => "—".to_string(),
        other => other.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ThingLogFilters {
    pub property: Option<String>,
    pub source: Option<StateSource>,
    pub period_hours: u32,
}

impl Default for ThingLogFilters {
    fn default() -> Self {
        Self {
            property: None,
            source: None,
            period_hours: 24,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ThingLatestFilter {
    #[default]
    All,
    Writable,
    Readable,
    History,
    Missing,
}

impl ThingLatestFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Writable,
        Self::Readable,
        Self::History,
        Self::Missing,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Writable => "Writable",
            Self::Readable => "Readable",
            Self::History => "History log",
            Self::Missing => "No value",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ThingDetailTab {
    #[default]
    Properties,
    Actions,
    Events,
    Metadata,
}

impl ThingDetailTab {
    pub const ALL: [Self; 4] = [
        Self::Properties,
        Self::Actions,
        Self::Events,
        Self::Metadata,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Properties => "Properties",
            Self::Actions => "Actions",
            Self::Events => "Events",
            Self::Metadata => "Metadata",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Properties => 0,
            Self::Actions => 1,
            Self::Events => 2,
            Self::Metadata => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ThingPropertyColumn {
    Property,
    Value,
    Source,
    Binding,
    Poll,
    LastObserved,
    NextPoll,
    Error,
    Ops,
}

impl ThingPropertyColumn {
    fn title(self) -> &'static str {
        match self {
            Self::Property => "Property",
            Self::Value => "Value",
            Self::Source => "Source",
            Self::Binding => "Binding",
            Self::Poll => "Poll",
            Self::LastObserved => "Last observed",
            Self::NextPoll => "Next poll",
            Self::Error => "Error",
            Self::Ops => "Ops",
        }
    }

    /// Compact default width that still fits the header/timestamp/source text
    /// at the default 1280px window. Extra table width is distributed using
    /// [`Self::extra_weight`] instead of being soaked up by the last column.
    fn base_width(self) -> f32 {
        match self {
            Self::Property => 166.0,
            Self::Value => 78.0,
            Self::Source => 74.0,
            Self::Binding => 52.0,
            Self::Poll => 44.0,
            Self::LastObserved => 126.0,
            Self::NextPoll => 126.0,
            Self::Error => 38.0,
            Self::Ops => 44.0,
        }
    }

    fn min_width(self) -> f32 {
        match self {
            Self::Property => 95.0,
            Self::Value => 60.0,
            Self::Source => 55.0,
            Self::Binding => 42.0,
            Self::Poll => 38.0,
            Self::LastObserved => 110.0,
            Self::NextPoll => 110.0,
            Self::Error => 34.0,
            Self::Ops => 40.0,
        }
    }

    /// Width at which the column's typical content is fully visible. Extra
    /// table space fills these targets in priority order before expanding the
    /// flexible columns.
    fn preferred_width(self) -> f32 {
        match self {
            Self::Property => 220.0,
            Self::Value => 95.0,
            Self::Source => 100.0,
            Self::Binding => 60.0,
            Self::Poll => 48.0,
            Self::LastObserved => 126.0,
            Self::NextPoll => 126.0,
            Self::Error => 220.0,
            Self::Ops => 136.0,
        }
    }

    /// Share of any extra horizontal space left after columns reach their
    /// preferred widths. Property names and sources grow most; timestamp
    /// columns stay fixed because their content has a fixed width.
    fn extra_weight(self) -> f32 {
        match self {
            Self::Property => 8.0,
            Self::Value => 2.0,
            Self::Source => 3.0,
            Self::Binding => 1.0,
            Self::Poll => 0.0,
            Self::LastObserved => 0.0,
            Self::NextPoll => 0.0,
            Self::Error => 1.0,
            Self::Ops => 0.0,
        }
    }
}

/// Initial column widths for the property table. The returned widths plus the
/// table's item spacing fill `available_width` when it is at least the base
/// width, and fall back to the base widths (horizontal scrolling) when narrow.
fn thing_property_column_widths(
    columns: &[ThingPropertyColumn],
    available_width: f32,
    spacing: f32,
) -> Vec<f32> {
    let gaps = spacing * columns.len().saturating_sub(1) as f32;
    let budget = (available_width - gaps).max(0.0);
    let mut widths: Vec<f32> = columns.iter().map(|column| column.base_width()).collect();
    let mut extra = (budget - widths.iter().sum::<f32>()).max(0.0);
    // Fill compact columns to their readable widths first. Ops goes first
    // because its label is otherwise truncated as soon as the window widens,
    // while Property/Source can still grow from the weighted remainder.
    for column in [
        ThingPropertyColumn::Ops,
        ThingPropertyColumn::Property,
        ThingPropertyColumn::Source,
        ThingPropertyColumn::Value,
        ThingPropertyColumn::Poll,
        ThingPropertyColumn::Binding,
        ThingPropertyColumn::Error,
    ] {
        let Some(index) = columns.iter().position(|candidate| *candidate == column) else {
            continue;
        };
        let boost = (column.preferred_width() - widths[index])
            .max(0.0)
            .min(extra);
        widths[index] += boost;
        extra -= boost;
    }
    let total_weight: f32 = columns.iter().map(|column| column.extra_weight()).sum();
    if total_weight > 0.0 {
        for (width, column) in widths.iter_mut().zip(columns) {
            *width += extra * column.extra_weight() / total_weight;
        }
    }
    for (width, column) in widths.iter_mut().zip(columns) {
        *width = width.max(column.min_width());
    }
    widths
}

fn thing_property_columns(available_width: f32) -> Vec<ThingPropertyColumn> {
    let mut columns = vec![
        ThingPropertyColumn::Property,
        ThingPropertyColumn::Value,
        ThingPropertyColumn::Source,
        ThingPropertyColumn::Binding,
        ThingPropertyColumn::Poll,
        ThingPropertyColumn::LastObserved,
        ThingPropertyColumn::NextPoll,
        ThingPropertyColumn::Error,
    ];
    if available_width >= THING_PROPERTY_OPS_MIN_WIDTH {
        columns.push(ThingPropertyColumn::Ops);
    }
    columns
}

#[derive(Debug, Default)]
pub(crate) struct ThingsUi {
    pub thing_list_focus_id: Option<egui::Id>,
    pub catalog: Option<ThingsCatalogResult>,
    pub things: Vec<ThingListEntry>,
    pub loading: bool,
    pub error: Option<String>,
    pub search: String,
    pub list_filter: ThingListFilter,
    pub selected_scopes: BTreeSet<String>,
    pub scope_filter_search: String,
    pub scope_filter_was_open: bool,
    pub list_sort: ThingListSort,
    pub group_by_location: bool,
    pub collapsed_locations: BTreeSet<String>,
    pub selected: Option<String>,
    pub detail: Option<ThingDetail>,
    pub detail_tab: ThingDetailTab,
    pub detail_tab_button_ids: [Option<egui::Id>; 4],
    pub detail_header_focus_ids: Vec<egui::Id>,
    pub detail_header_first_focus_id: Option<egui::Id>,
    pub detail_header_last_focus_id: Option<egui::Id>,
    pub detail_content_first_focus_id: Option<egui::Id>,
    pub detail_pane_height: Option<f32>,
    pub detail_pane_content: Option<(String, f32)>,
    /// Full valid definitions cached for thing/device labels across the UI.
    pub infos: BTreeMap<String, ThingInfo>,
    pub detail_loading: bool,
    pub detail_error: Option<String>,
    pub statuses: BTreeMap<String, ThingStatusRow>,
    pub status_services: Vec<hodeco_contract::domain::ServiceKey>,
    pub latest: BTreeMap<String, BTreeMap<String, ThingLatestValue>>,
    pub latest_generation: u64,
    pub editor: Option<ThingEditor>,
    pub confirm_delete: Option<String>,
    pub delete_error: Option<String>,
    pub write_inputs: BTreeMap<String, SchemaInput>,
    pub write_errors: BTreeMap<String, String>,
    pub action_inputs: BTreeMap<String, SchemaInput>,
    pub action_errors: BTreeMap<String, String>,
    pub action_pending: Option<String>,
    pub log_open: bool,
    pub log_records: Vec<ThingLogRecord>,
    pub log_total: u64,
    pub log_loading: bool,
    pub log_window_offset: u64,
    pub log_window_loading: bool,
    pub log_error: Option<String>,
    pub log_generation: u64,
    pub log_filters: ThingLogFilters,
    /// Period lower bound frozen until the next explicit refresh/filter change.
    pub log_from: Option<chrono::DateTime<chrono::Utc>>,
    pub log_selected: Option<usize>,
    pub log_context: Option<ThingLogRecord>,
    pub log_scroll_to_top: bool,
    /// Body height of the log table in the last frame.
    pub log_list_height: f32,
    pub log_visible_start: u64,
    pub log_visible_rows: usize,
    pub confirm_purge_log: Option<String>,
    pub latest_filter: ThingLatestFilter,
    pub latest_search: String,
    pub latest_source: Option<StateSource>,
    pub latest_property: Option<String>,
    pub latest_write_control_id: Option<egui::Id>,
    pub latest_primary_control_id: Option<egui::Id>,
    pub latest_scroll_to_pane_control: bool,
    /// Body height of the property table in the last frame, used to keep the
    /// selected row visible when the details pane opens or is resized.
    pub latest_list_height: f32,
    pub events: VecDeque<ThingEventEntry>,
    pub event_thing_filter: Option<String>,
    pub event_type_filter: Option<ThingEventKind>,
    pub event_selected: Option<usize>,
    pub event_at_bottom: bool,
    pub event_scroll_to_bottom: bool,
    pub event_list_height: f32,
    pub event_visible_start: u64,
    pub event_visible_rows: usize,
}

impl ThingsUi {
    pub fn reset_connection(&mut self) {
        self.things.clear();
        self.loading = false;
        self.error = None;
        self.list_filter = ThingListFilter::default();
        self.selected_scopes.clear();
        self.scope_filter_search.clear();
        self.scope_filter_was_open = false;
        self.list_sort = ThingListSort::default();
        self.group_by_location = false;
        self.collapsed_locations.clear();
        // Keep the selected key across a reconnect: it is stable and is
        // reconciled against the reloaded list (and its detail re-fetched).
        self.detail = None;
        self.detail_tab = ThingDetailTab::default();
        self.detail_tab_button_ids = [None; 4];
        self.detail_header_focus_ids.clear();
        self.detail_header_first_focus_id = None;
        self.detail_header_last_focus_id = None;
        self.detail_content_first_focus_id = None;
        self.detail_pane_height = None;
        self.detail_pane_content = None;
        self.infos.clear();
        self.detail_loading = false;
        self.detail_error = None;
        self.statuses.clear();
        self.status_services.clear();
        self.latest.clear();
        self.latest_generation = self.latest_generation.wrapping_add(1);
        self.confirm_delete = None;
        self.delete_error = None;
        self.write_inputs.clear();
        self.write_errors.clear();
        self.action_inputs.clear();
        self.action_errors.clear();
        self.action_pending = None;
        self.log_open = false;
        self.log_records.clear();
        self.log_total = 0;
        self.log_loading = false;
        self.log_window_offset = 0;
        self.log_window_loading = false;
        self.log_error = None;
        self.log_generation = self.log_generation.wrapping_add(1);
        self.log_filters = ThingLogFilters::default();
        self.log_from = None;
        self.log_selected = None;
        self.log_context = None;
        self.log_scroll_to_top = false;
        self.log_list_height = 0.0;
        self.log_visible_start = 0;
        self.log_visible_rows = 0;
        self.confirm_purge_log = None;
        self.latest_filter = ThingLatestFilter::default();
        self.latest_search.clear();
        self.latest_source = None;
        self.latest_property = None;
        self.latest_write_control_id = None;
        self.latest_primary_control_id = None;
        self.latest_scroll_to_pane_control = false;
        self.latest_list_height = 0.0;
        self.events.clear();
        self.event_thing_filter = None;
        self.event_type_filter = None;
        self.event_selected = None;
        self.event_at_bottom = true;
        self.event_scroll_to_bottom = false;
        self.event_list_height = 0.0;
        self.event_visible_start = 0;
        self.event_visible_rows = 0;
    }

    pub fn record_event(&mut self, entry: ThingEventEntry) {
        let matches = self.event_matches(&entry);
        self.events.push_back(entry);
        if matches {
            self.event_scroll_to_bottom = true;
        }
        if self.events.len() > THING_EVENT_CAP {
            let excess = self.events.len() - THING_EVENT_CAP;
            let removed: Vec<ThingEventEntry> = self.events.drain(0..excess).collect();
            if let Some(selected) = self.event_selected {
                let removed_matching = removed
                    .iter()
                    .filter(|event| self.event_matches(event))
                    .count();
                if selected < removed_matching {
                    self.event_selected = None;
                } else {
                    self.event_selected = Some(selected - removed_matching);
                }
            }
        }
    }

    fn event_matches(&self, event: &ThingEventEntry) -> bool {
        self.event_type_filter.is_none_or(|kind| kind == event.kind)
            && self
                .event_thing_filter
                .as_deref()
                .is_none_or(|thing| thing == event.thing)
    }

    pub fn thing_status(&self, id: &str) -> Option<&ThingStatusRow> {
        self.statuses.get(id)
    }

    /// Derives the shared, case-insensitive location catalog and thing counts.
    pub fn location_options(&self) -> Vec<LocationOption> {
        let mut locations_by_thing: BTreeMap<String, String> = BTreeMap::new();
        let mut seen_ids = BTreeSet::new();
        for entry in &self.things {
            if entry.invalid {
                continue;
            }
            let Some(id) = entry.id.clone() else {
                continue;
            };
            seen_ids.insert(id.clone());
            if let Some(location) = entry
                .location
                .as_deref()
                .map(str::trim)
                .filter(|location| !location.is_empty())
            {
                locations_by_thing.insert(id, location.to_string());
            }
        }
        for (id, info) in &self.infos {
            if seen_ids.contains(id) {
                continue;
            }
            if let Some(location) = info
                .location
                .as_deref()
                .map(str::trim)
                .filter(|location| !location.is_empty())
            {
                locations_by_thing.insert(id.clone(), location.to_string());
            }
        }
        let mut options: BTreeMap<String, LocationOption> = BTreeMap::new();
        for location in locations_by_thing.into_values() {
            let key = location.to_lowercase();
            options
                .entry(key.clone())
                .and_modify(|option| option.count += 1)
                .or_insert_with(|| LocationOption {
                    key,
                    label: location,
                    count: 1,
                });
        }
        let mut options: Vec<LocationOption> = options.into_values().collect();
        options.sort_by_key(|option| option.label.to_lowercase());
        options
    }

    /// Derives the shared, case-insensitive scope catalog and thing counts.
    pub fn scope_options(&self) -> Vec<ScopeOption> {
        let mut scopes_by_thing: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut seen_ids = BTreeSet::new();
        for entry in &self.things {
            if entry.invalid {
                continue;
            }
            let Some(id) = entry.id.clone() else {
                continue;
            };
            seen_ids.insert(id.clone());
            if let Some(summary) = &entry.summary {
                scopes_by_thing.insert(id, summary.scopes.clone());
            }
        }
        for (id, info) in &self.infos {
            if seen_ids.contains(id) {
                continue;
            }
            scopes_by_thing.insert(id.clone(), info.scopes.clone());
        }
        let mut options: BTreeMap<String, ScopeOption> = BTreeMap::new();
        for scopes in scopes_by_thing.into_values() {
            let mut seen = BTreeSet::new();
            for scope in scopes {
                let scope = scope.trim();
                if scope.is_empty() {
                    continue;
                }
                let key = scope.to_lowercase();
                if !seen.insert(key.clone()) {
                    continue;
                }
                options
                    .entry(key.clone())
                    .and_modify(|option| option.count += 1)
                    .or_insert_with(|| ScopeOption {
                        key,
                        label: scope.to_string(),
                        count: 1,
                    });
            }
        }
        let mut options: Vec<ScopeOption> = options.into_values().collect();
        options.sort_by_key(|option| option.label.to_lowercase());
        options
    }

    /// Drops filter selections whose scopes no longer exist on any thing.
    pub fn prune_selected_scopes(&mut self) {
        if self.selected_scopes.is_empty() {
            return;
        }
        let available: BTreeSet<String> = self
            .scope_options()
            .into_iter()
            .map(|option| option.key)
            .collect();
        self.selected_scopes.retain(|key| available.contains(key));
    }

    pub fn current_thing_id(&self) -> Option<String> {
        if let Some(ThingDetail::Valid(info)) = &self.detail {
            return Some(info.id.clone());
        }
        self.selected
            .as_ref()
            .filter(|key| !key.starts_with('#'))
            .cloned()
    }

    pub fn clear_selection_state(&mut self) {
        self.selected = None;
        self.detail = None;
        self.detail_tab = ThingDetailTab::default();
        self.detail_tab_button_ids = [None; 4];
        self.detail_header_focus_ids.clear();
        self.detail_header_first_focus_id = None;
        self.detail_header_last_focus_id = None;
        self.detail_content_first_focus_id = None;
        self.detail_pane_height = None;
        self.detail_pane_content = None;
        self.detail_loading = false;
        self.detail_error = None;
        self.delete_error = None;
        self.write_inputs.clear();
        self.write_errors.clear();
        self.action_inputs.clear();
        self.action_errors.clear();
        self.action_pending = None;
        self.log_open = false;
        self.log_records.clear();
        self.log_total = 0;
        self.log_loading = false;
        self.log_window_offset = 0;
        self.log_window_loading = false;
        self.log_error = None;
        self.log_filters = ThingLogFilters::default();
        self.log_from = None;
        self.log_selected = None;
        self.log_context = None;
        self.log_scroll_to_top = false;
        self.log_list_height = 0.0;
        self.log_visible_start = 0;
        self.log_visible_rows = 0;
        self.confirm_purge_log = None;
        self.latest_filter = ThingLatestFilter::default();
        self.latest_search.clear();
        self.latest_source = None;
        self.latest_property = None;
        self.latest_write_control_id = None;
        self.latest_primary_control_id = None;
        self.latest_scroll_to_pane_control = false;
        self.latest_list_height = 0.0;
    }

    pub fn clear_log_selection(&mut self) {
        self.log_selected = None;
        self.log_context = None;
    }

    pub fn clear_log(&mut self) {
        self.log_records.clear();
        self.log_total = 0;
        self.log_window_offset = 0;
        self.log_window_loading = false;
        self.clear_log_selection();
        self.log_loading = true;
        self.log_error = None;
    }

    pub fn close_log(&mut self) {
        self.log_open = false;
        self.log_loading = false;
        self.log_window_loading = false;
        self.clear_log_selection();
    }

    /// Applies the latest toolbar filters and returns matching property keys
    /// in deterministic order.
    pub fn filtered_latest_property_names(
        &self,
        info: &ThingInfo,
        latest: &BTreeMap<String, ThingLatestValue>,
    ) -> Vec<String> {
        let needle = self.latest_search.trim().to_ascii_lowercase();
        ordered_capability_names(&info.property_order, &info.properties)
            .into_iter()
            .filter(|name| {
                let Some(property) = info.properties.get(name) else {
                    return false;
                };
                if !needle.is_empty() {
                    let title = property
                        .title
                        .as_deref()
                        .unwrap_or(name.as_str())
                        .to_ascii_lowercase();
                    if !name.to_ascii_lowercase().contains(&needle) && !title.contains(&needle) {
                        return false;
                    }
                }
                let value = latest.get(name);
                let matches_filter = match self.latest_filter {
                    ThingLatestFilter::All => true,
                    ThingLatestFilter::Writable => property.ops.contains(&CodecOp::Write),
                    ThingLatestFilter::Readable => property.ops.contains(&CodecOp::Read),
                    ThingLatestFilter::History => property.history,
                    ThingLatestFilter::Missing => value.is_none(),
                };
                matches_filter
                    && self
                        .latest_source
                        .is_none_or(|source| value.is_some_and(|value| value.source == source))
            })
            .collect()
    }

    fn entry_state(&self, entry: &ThingListEntry) -> Option<ThingState> {
        entry
            .id
            .as_deref()
            .and_then(|id| self.thing_status(id))
            .and_then(|status| status.state)
    }

    pub fn filtered_entries(&self) -> Vec<&ThingListEntry> {
        let needle = self.search.trim().to_ascii_lowercase();
        let mut entries: Vec<&ThingListEntry> = self
            .things
            .iter()
            .filter(|entry| {
                if !self.list_filter.matches(entry, self.entry_state(entry)) {
                    return false;
                }
                if !self.selected_scopes.is_empty()
                    && !entry.summary.as_ref().is_some_and(|summary| {
                        summary.scopes.iter().any(|scope| {
                            let key = scope.trim().to_lowercase();
                            !key.is_empty() && self.selected_scopes.contains(&key)
                        })
                    })
                {
                    return false;
                }
                if needle.is_empty() {
                    return true;
                }
                let mut haystack = format!(
                    "{} {} {}",
                    entry.display_title(),
                    entry.id.as_deref().unwrap_or(""),
                    entry.location.as_deref().unwrap_or("")
                )
                .to_ascii_lowercase();
                for error in &entry.errors {
                    haystack.push(' ');
                    haystack.push_str(&error.to_ascii_lowercase());
                }
                if let Some(summary) = &entry.summary {
                    for value in summary
                        .scopes
                        .iter()
                        .chain(summary.networks.iter())
                        .chain(summary.properties.iter())
                        .chain(summary.actions.iter())
                        .chain(summary.events.iter())
                    {
                        haystack.push(' ');
                        haystack.push_str(&value.to_ascii_lowercase());
                    }
                }
                haystack.contains(&needle)
            })
            .collect();
        entries.sort_by(|left, right| self.compare_entries(left, right));
        entries
    }

    fn compare_entries(&self, left: &ThingListEntry, right: &ThingListEntry) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let by_title = |left: &ThingListEntry, right: &ThingListEntry| {
            left.display_title()
                .to_ascii_lowercase()
                .cmp(&right.display_title().to_ascii_lowercase())
                .then_with(|| left.key.cmp(&right.key))
        };
        match self.list_sort {
            ThingListSort::Title => by_title(left, right),
            ThingListSort::Id => left
                .id
                .as_deref()
                .unwrap_or(&left.key)
                .cmp(right.id.as_deref().unwrap_or(&right.key)),
            ThingListSort::Location => {
                let left_location = thing_location_key(left);
                let right_location = thing_location_key(right);
                match (left_location, right_location) {
                    (Some(left_location), Some(right_location)) => left_location
                        .to_ascii_lowercase()
                        .cmp(&right_location.to_ascii_lowercase())
                        .then_with(|| by_title(left, right)),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => by_title(left, right),
                }
            }
            ThingListSort::State => {
                let state_rank = |entry: &ThingListEntry| {
                    if entry.invalid {
                        3
                    } else {
                        match self.entry_state(entry) {
                            Some(ThingState::Ready) => 0,
                            Some(ThingState::Partial) => 1,
                            Some(ThingState::Unavailable) => 2,
                            None => 4,
                        }
                    }
                };
                state_rank(left)
                    .cmp(&state_rank(right))
                    .then_with(|| by_title(left, right))
            }
            ThingListSort::Properties => {
                let count = |entry: &ThingListEntry| {
                    entry
                        .summary
                        .as_ref()
                        .map_or(0, |summary| summary.properties.len())
                };
                count(right)
                    .cmp(&count(left))
                    .then_with(|| by_title(left, right))
            }
        }
    }

    pub fn event_thing_choices(&self) -> Vec<(String, String)> {
        let mut values = BTreeSet::new();
        for entry in &self.things {
            if let Some(id) = &entry.id {
                values.insert(id.clone());
            }
        }
        for event in &self.events {
            values.insert(event.thing.clone());
        }
        values.into_iter().map(|id| (id.clone(), id)).collect()
    }

    pub fn filtered_events(&self) -> Vec<ThingEventEntry> {
        let mut events: Vec<ThingEventEntry> = self
            .events
            .iter()
            .filter(|event| self.event_matches(event))
            .cloned()
            .collect();
        events.sort_by_key(|event| event.time);
        events
    }
}

// ---------------------------------------------------------------------------
// Value formatting and input validation
// ---------------------------------------------------------------------------

fn trim_decimal(mut text: String) -> String {
    if text.contains('.') {
        while text.ends_with('0') {
            text.pop();
        }
        if text.ends_with('.') {
            text.pop();
        }
    }
    if text == "-0" { "0".to_string() } else { text }
}

pub(crate) fn format_number(number: &serde_json::Number, precision: Option<u8>) -> String {
    let raw = number.to_string();
    if let Some(precision) = precision {
        if let Some(value) = number.as_f64() {
            return trim_decimal(format!("{:.*}", precision as usize, value));
        }
        return raw;
    }
    if raw.contains(['e', 'E']) {
        let Some(value) = number.as_f64() else {
            return raw;
        };
        if !value.is_finite() {
            return raw;
        }
        if value.fract() == 0.0 && value.abs() < 1.0e21 {
            return format!("{value:.0}");
        }
        return trim_decimal(format!("{value:.12}"));
    }
    if !number.is_i64()
        && !number.is_u64()
        && let Some(value) = number.as_f64()
        && value.is_finite()
        && value.fract() == 0.0
        && value.abs() < 9_007_199_254_740_992.0
    {
        return format!("{value:.0}");
    }
    raw
}

pub(crate) fn format_value(value: &Value, schema: Option<&ValueSchema>) -> String {
    match value {
        Value::Number(number) => format_number(number, schema.and_then(|schema| schema.precision)),
        Value::String(text) => text.clone(),
        Value::Bool(value) => value.to_string(),
        Value::Null => "—".to_string(),
        other => other.to_string(),
    }
}

pub(crate) fn display_property_value(
    value: &Value,
    schema: Option<&ValueSchema>,
    units: Option<&BTreeMap<String, UnitDef>>,
) -> String {
    let mut text = match schema {
        Some(schema) => schema
            .enum_labels
            .get(&enum_option_text(value))
            .cloned()
            .unwrap_or_else(|| format_value(value, Some(schema))),
        None => format_value(value, None),
    };
    if let Some(unit) = schema.and_then(|schema| schema.unit.as_deref()) {
        let symbol = units
            .and_then(|units| units.get(unit))
            .map(|definition| definition.symbol.as_str())
            .unwrap_or(unit);
        if !symbol.is_empty() && !text.ends_with(symbol) {
            text.push(' ');
            text.push_str(symbol);
        }
    }
    text
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SchemaInput {
    fields: BTreeMap<String, String>,
    baseline: BTreeMap<String, String>,
}

impl SchemaInput {
    pub fn from_schema(schema: &ValueSchema) -> Self {
        let mut input = Self::default();
        match schema.kind {
            SchemaType::Object => {
                for (name, field_schema) in &schema.properties {
                    input
                        .fields
                        .insert(name.clone(), default_field_text(field_schema));
                }
            }
            _ => {
                input
                    .fields
                    .insert(String::new(), default_field_text(schema));
            }
        }
        input.baseline = input.fields.clone();
        input
    }

    pub fn from_value(schema: &ValueSchema, value: &Value) -> Self {
        let mut input = Self::default();
        match schema.kind {
            SchemaType::Object => {
                let map = value.as_object();
                for (name, field_schema) in &schema.properties {
                    let text = map
                        .and_then(|map| map.get(name))
                        .map(|value| field_value_to_text(field_schema, value))
                        .unwrap_or_else(|| default_field_text(field_schema));
                    input.fields.insert(name.clone(), text);
                }
            }
            _ => {
                input
                    .fields
                    .insert(String::new(), field_value_to_text(schema, value));
            }
        }
        input.baseline = input.fields.clone();
        input
    }

    fn field_mut(&mut self, name: &str) -> &mut String {
        self.fields.entry(name.to_string()).or_default()
    }

    fn field_baseline(&self, name: &str) -> String {
        self.baseline.get(name).cloned().unwrap_or_default()
    }

    fn field_changed(&self, name: &str) -> bool {
        self.fields.get(name) != self.baseline.get(name)
    }

    fn reset_field(&mut self, name: &str) {
        let baseline = self.field_baseline(name);
        *self.field_mut(name) = baseline;
    }

    pub fn to_value(&self, schema: &ValueSchema) -> Result<Value, String> {
        let value = match schema.kind {
            SchemaType::Object => {
                let mut map = serde_json::Map::new();
                for (name, field_schema) in &schema.properties {
                    let text = self.fields.get(name).map(String::as_str).unwrap_or("");
                    let required = schema.required.contains(name);
                    if !required && text.trim().is_empty() {
                        continue;
                    }
                    let value = parse_field_text(field_schema, text)
                        .map_err(|error| format!("{name}: {error}"))?;
                    map.insert(name.clone(), value);
                }
                Value::Object(map)
            }
            _ => parse_field_text(
                schema,
                self.fields.get("").map(String::as_str).unwrap_or(""),
            )?,
        };
        hodeco_zwave::validate_value(schema, &value)?;
        Ok(value)
    }
}

fn default_integer(schema: &ValueSchema) -> i64 {
    let min = schema
        .minimum
        .map(|minimum| minimum.ceil() as i64)
        .unwrap_or(i64::MIN);
    let max = schema
        .maximum
        .map(|maximum| maximum.floor() as i64)
        .unwrap_or(i64::MAX);
    if min > 0 {
        min
    } else if max < 0 {
        max
    } else {
        0
    }
}

fn default_number(schema: &ValueSchema) -> f64 {
    let min = schema.minimum.unwrap_or(f64::NEG_INFINITY);
    let max = schema.maximum.unwrap_or(f64::INFINITY);
    if min > 0.0 {
        min
    } else if max < 0.0 {
        max
    } else {
        0.0
    }
}

fn default_field_text(schema: &ValueSchema) -> String {
    if let Some(first) = schema.enum_values.first() {
        return enum_option_text(first);
    }
    match schema.kind {
        SchemaType::Boolean => "false".to_string(),
        SchemaType::Integer => default_integer(schema).to_string(),
        SchemaType::Number => format_schema_bound(default_number(schema)),
        _ => String::new(),
    }
}

fn schema_unit_symbol<'a>(
    schema: &'a ValueSchema,
    units: &'a BTreeMap<String, UnitDef>,
) -> Option<&'a str> {
    let unit = schema.unit.as_deref()?;
    let symbol = units
        .get(unit)
        .map(|definition| definition.symbol.as_str())
        .unwrap_or(unit);
    (!symbol.is_empty()).then_some(symbol)
}

fn canonical_number_text(schema: &ValueSchema, value: f64) -> String {
    match serde_json::Number::from_f64(value) {
        Some(number) => format_value(&Value::Number(number), Some(schema)),
        None => value.to_string(),
    }
}

fn enum_option_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => format_value(other, None),
    }
}

fn enum_option_label(schema: &ValueSchema, value: &Value) -> String {
    crate::ui::params::enum_value_label(&schema.enum_labels, value)
}

fn enum_option_summary(schema: &ValueSchema, value: &Value) -> String {
    let raw = enum_option_text(value);
    match schema.enum_labels.get(&raw) {
        Some(label) if value.is_number() => format!("{raw} = {label}"),
        Some(label) => label.clone(),
        None => raw,
    }
}

fn field_value_to_text(schema: &ValueSchema, value: &Value) -> String {
    match schema.kind {
        SchemaType::Boolean => {
            if value.as_bool() == Some(true) {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        SchemaType::Number | SchemaType::Integer => format_value(value, Some(schema)),
        SchemaType::String => match value {
            Value::String(text) => text.clone(),
            other => format_value(other, Some(schema)),
        },
        SchemaType::Array => match value.as_array() {
            Some(items) => items
                .iter()
                .map(|item| field_value_to_text(schema.items.as_deref().unwrap_or(schema), item))
                .collect::<Vec<_>>()
                .join(", "),
            None => String::new(),
        },
        SchemaType::Object => serde_json::to_string(value).unwrap_or_default(),
    }
}

fn parse_field_text(schema: &ValueSchema, text: &str) -> Result<Value, String> {
    let trimmed = text.trim();
    if !schema.enum_values.is_empty() {
        if let Some(value) = schema
            .enum_values
            .iter()
            .find(|value| enum_option_text(value) == trimmed)
        {
            return Ok(value.clone());
        }
        if let Some(value) = schema
            .enum_values
            .iter()
            .find(|value| enum_option_text(value).eq_ignore_ascii_case(trimmed))
        {
            return Ok(value.clone());
        }
        if !schema.allow_custom {
            if trimmed.is_empty() {
                return Err("choose a value".to_string());
            }
            let options = schema
                .enum_values
                .iter()
                .take(8)
                .map(enum_option_text)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!("must be one of: {options}"));
        }
    }
    match schema.kind {
        SchemaType::Boolean => match trimmed.to_ascii_lowercase().as_str() {
            "true" | "1" | "on" | "yes" => Ok(Value::Bool(true)),
            "false" | "0" | "off" | "no" => Ok(Value::Bool(false)),
            "" => Err("choose true or false".to_string()),
            other => Err(format!("must be true or false (got '{other}')")),
        },
        SchemaType::Integer | SchemaType::Number => {
            if trimmed.is_empty() {
                return Err(if schema.kind == SchemaType::Integer {
                    "enter an integer"
                } else {
                    "enter a number"
                }
                .to_string());
            }
            if trimmed.contains(['e', 'E']) {
                return Err("use plain decimal notation, not exponent form".to_string());
            }
            let number: Value = serde_json::from_str(trimmed).map_err(|_| {
                if schema.kind == SchemaType::Integer {
                    "enter an integer".to_string()
                } else {
                    "enter a number".to_string()
                }
            })?;
            if !number.is_number() {
                return Err(if schema.kind == SchemaType::Integer {
                    "enter an integer"
                } else {
                    "enter a number"
                }
                .to_string());
            }
            if schema.kind == SchemaType::Integer
                && number.as_i64().is_none()
                && number.as_u64().is_none()
            {
                return Err("enter a whole number".to_string());
            }
            hodeco_zwave::validate_value(schema, &number)?;
            Ok(number)
        }
        SchemaType::String => {
            let value = Value::String(text.to_string());
            hodeco_zwave::validate_value(schema, &value)?;
            Ok(value)
        }
        SchemaType::Array => {
            if trimmed.is_empty() {
                let value = Value::Array(Vec::new());
                hodeco_zwave::validate_value(schema, &value)?;
                return Ok(value);
            }
            if trimmed.starts_with('[') {
                let value: Value = serde_json::from_str(trimmed)
                    .map_err(|error| format!("invalid array JSON: {error}"))?;
                hodeco_zwave::validate_value(schema, &value)?;
                return Ok(value);
            }
            let item_schema = schema
                .items
                .as_deref()
                .ok_or_else(|| "array schema has no item type".to_string())?;
            let mut values = Vec::new();
            for part in trimmed.split(',') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                values.push(parse_field_text(item_schema, part)?);
            }
            let value = Value::Array(values);
            hodeco_zwave::validate_value(schema, &value)?;
            Ok(value)
        }
        SchemaType::Object => {
            let value: Value = serde_json::from_str(trimmed)
                .map_err(|error| format!("invalid object JSON: {error}"))?;
            hodeco_zwave::validate_value(schema, &value)?;
            Ok(value)
        }
    }
}

fn format_schema_bound(value: f64) -> String {
    serde_json::Number::from_f64(value)
        .map(|number| format_number(&number, None))
        .unwrap_or_else(|| value.to_string())
}

fn schema_type_label(schema: &ValueSchema) -> String {
    match schema.kind {
        SchemaType::Number => "number".to_string(),
        SchemaType::Integer => "integer".to_string(),
        SchemaType::String => "string".to_string(),
        SchemaType::Boolean => "boolean".to_string(),
        SchemaType::Object => "object".to_string(),
        SchemaType::Array => match &schema.items {
            Some(items) => format!("array of {}", schema_type_label(items)),
            None => "array".to_string(),
        },
    }
}

fn schema_range_label(schema: &ValueSchema) -> Option<String> {
    match (schema.minimum, schema.maximum) {
        (Some(min), Some(max)) => Some(format!(
            "{}..{}",
            format_schema_bound(min),
            format_schema_bound(max)
        )),
        (Some(min), None) => Some(format!("min {}", format_schema_bound(min))),
        (None, Some(max)) => Some(format!("max {}", format_schema_bound(max))),
        (None, None) => None,
    }
}

fn unit_display(unit: &str, units: &BTreeMap<String, UnitDef>) -> String {
    match units.get(unit) {
        Some(definition) if !definition.symbol.is_empty() => {
            format!("{unit} ({})", definition.symbol)
        }
        _ => unit.to_string(),
    }
}

pub(crate) fn schema_description(
    schema: &ValueSchema,
    units: &BTreeMap<String, UnitDef>,
) -> String {
    let mut parts = vec![schema_type_label(schema)];
    if !schema.enum_values.is_empty() {
        let values = schema
            .enum_values
            .iter()
            .take(8)
            .map(|value| enum_option_summary(schema, value))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!(
            "one of: {values}{}{}",
            if schema.enum_values.len() > 8 {
                ", ..."
            } else {
                ""
            },
            if schema.allow_custom {
                " or a custom value"
            } else {
                ""
            }
        ));
    }
    if schema.kind == SchemaType::Array {
        if let Some(item) = schema.items.as_deref() {
            if let Some(unit) = &item.unit {
                parts.push(unit_display(unit, units));
            }
            if let Some(range) = schema_range_label(item) {
                parts.push(range);
            }
        }
        match (schema.min_items, schema.max_items) {
            (Some(min), Some(max)) => parts.push(format!("{min}..{max} items")),
            (Some(min), None) => parts.push(format!("at least {min} items")),
            (None, Some(max)) => parts.push(format!("at most {max} items")),
            (None, None) => {}
        }
    } else {
        if let Some(unit) = &schema.unit {
            parts.push(unit_display(unit, units));
        }
        if let Some(range) = schema_range_label(schema) {
            parts.push(range);
        }
        if let Some(precision) = schema.precision {
            parts.push(format!("precision {precision}"));
        }
    }
    if schema.kind == SchemaType::Object {
        for (name, field_schema) in &schema.properties {
            parts.push(format!(
                "{name}: {}",
                schema_field_hint(field_schema, units)
            ));
        }
        if !schema.required.is_empty() {
            parts.push(format!("required: {}", schema.required.join(", ")));
        }
    }
    parts.join(" · ")
}

fn schema_field_hint(schema: &ValueSchema, units: &BTreeMap<String, UnitDef>) -> String {
    let mut parts = vec![schema_type_label(schema)];
    if !schema.enum_values.is_empty() {
        if schema.enum_values.len() <= 8 {
            let values = schema
                .enum_values
                .iter()
                .map(|value| enum_option_summary(schema, value))
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("one of: {values}"));
        } else {
            parts.push(format!("one of {} values", schema.enum_values.len()));
        }
        if schema.allow_custom {
            parts.push("or a custom value".to_string());
        } else {
            return parts.join(" · ");
        }
    }
    if schema.kind == SchemaType::Array {
        if let Some(item) = schema.items.as_deref() {
            if let Some(unit) = &item.unit {
                parts.push(unit_display(unit, units));
            }
            if let Some(range) = schema_range_label(item) {
                parts.push(range);
            }
        }
        if let Some(max) = schema.max_items {
            parts.push(format!("up to {max} items"));
        }
    } else {
        if let Some(unit) = &schema.unit {
            parts.push(unit_display(unit, units));
        }
        if let Some(range) = schema_range_label(schema) {
            parts.push(range);
        }
        if let Some(precision) = schema.precision {
            parts.push(format!("precision {precision}"));
        }
    }
    parts.join(" · ")
}

fn schema_control_ui(
    ui: &mut Ui,
    palette: &crate::theme::Palette,
    id_salt: &str,
    schema: &ValueSchema,
    value: &mut String,
    units: &BTreeMap<String, UnitDef>,
) -> egui::Id {
    if !schema.enum_values.is_empty() {
        let current = value.trim().to_string();
        let selected_text = if current.is_empty() {
            "Select…".to_string()
        } else {
            schema
                .enum_values
                .iter()
                .find(|option| enum_option_text(option) == current)
                .map(|option| enum_option_summary(schema, option))
                .unwrap_or_else(|| {
                    if schema.allow_custom {
                        format!("Custom ({current})")
                    } else {
                        enum_option_label(schema, &Value::String(current.clone()))
                    }
                })
        };
        let mut selected_option = false;
        let response = egui::ComboBox::from_id_salt(("schema-enum", id_salt))
            .selected_text(selected_text)
            .width(180.0)
            .show_ui(ui, |ui| {
                for option in &schema.enum_values {
                    let raw = enum_option_text(option);
                    let text = enum_option_summary(schema, option);
                    if ui.selectable_label(current == raw, text).clicked() {
                        *value = raw;
                        selected_option = true;
                        ui.close();
                    }
                }
            })
            .response;
        if selected_option {
            // Keyboard activation does not close a ComboBox popup on its own;
            // return focus to the combo button so Tab navigation continues
            // from the write control.
            response.request_focus();
        }
        if schema.allow_custom
            && matches!(
                schema.kind,
                SchemaType::Integer | SchemaType::Number | SchemaType::String
            )
        {
            let custom_salt = format!("{id_salt}-custom");
            schema_scalar_control_ui(ui, palette, &custom_salt, schema, value, units);
        }
        widgets::scroll_on_focus(&response);
        return response.id;
    }
    schema_scalar_control_ui(ui, palette, id_salt, schema, value, units)
}

fn schema_scalar_control_ui(
    ui: &mut Ui,
    palette: &crate::theme::Palette,
    id_salt: &str,
    schema: &ValueSchema,
    value: &mut String,
    units: &BTreeMap<String, UnitDef>,
) -> egui::Id {
    match schema.kind {
        SchemaType::Boolean => {
            let current = if value.eq_ignore_ascii_case("true") {
                "true"
            } else {
                "false"
            };
            let mut selected_option = false;
            let response = egui::ComboBox::from_id_salt(("schema-bool", id_salt))
                .selected_text(current)
                .width(90.0)
                .show_ui(ui, |ui| {
                    for option in ["true", "false"] {
                        if ui.selectable_label(current == option, option).clicked() {
                            *value = option.to_string();
                            selected_option = true;
                            ui.close();
                        }
                    }
                })
                .response;
            if selected_option {
                response.request_focus();
            }
            widgets::scroll_on_focus(&response);
            response.id
        }
        SchemaType::Integer => {
            let min = schema
                .minimum
                .map(|minimum| minimum.ceil() as i64)
                .unwrap_or(i64::MIN);
            let max = schema
                .maximum
                .map(|maximum| maximum.floor() as i64)
                .unwrap_or(i64::MAX);
            let fallback = default_integer(schema);
            let parsed = value.trim().parse::<i64>().ok();
            let mut current = parsed.unwrap_or(fallback).clamp(min, max);
            let response = ui.add(
                egui::DragValue::new(&mut current)
                    .range(min..=max)
                    .speed(1.0),
            );
            if response.changed() || parsed != Some(current) {
                *value = current.to_string();
            }
            if let Some(symbol) = schema_unit_symbol(schema, units) {
                ui.label(RichText::new(symbol).color(palette.muted));
            }
            widgets::scroll_on_focus(&response);
            response.id
        }
        SchemaType::Number => {
            let min = schema.minimum.unwrap_or(f64::NEG_INFINITY);
            let max = schema.maximum.unwrap_or(f64::INFINITY);
            let fallback = default_number(schema);
            let parsed = value
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|parsed| parsed.is_finite());
            let mut current = parsed.unwrap_or(fallback).clamp(min, max);
            let mut drag = egui::DragValue::new(&mut current)
                .range(min..=max)
                .speed(if schema.precision.is_some() { 0.1 } else { 1.0 });
            if let Some(precision) = schema.precision {
                drag = drag.max_decimals(precision as usize);
            }
            let response = ui.add(drag);
            if response.changed() || parsed.is_none_or(|parsed| parsed != current) {
                *value = canonical_number_text(schema, current);
            }
            if let Some(symbol) = schema_unit_symbol(schema, units) {
                ui.label(RichText::new(symbol).color(palette.muted));
            }
            widgets::scroll_on_focus(&response);
            response.id
        }
        SchemaType::String => {
            let response = ui.add(
                egui::TextEdit::singleline(value)
                    .hint_text("text")
                    .desired_width(220.0),
            );
            widgets::scroll_on_focus(&response);
            response.id
        }
        SchemaType::Array => {
            let hint = match schema.items.as_deref().map(|item| item.kind) {
                Some(SchemaType::Integer) => "comma-separated integers".to_string(),
                Some(SchemaType::Number) => "comma-separated numbers".to_string(),
                Some(SchemaType::Boolean) => "comma-separated true/false".to_string(),
                Some(SchemaType::String) => "comma-separated text".to_string(),
                _ => "comma-separated values".to_string(),
            };
            let response = ui.add(
                egui::TextEdit::singleline(value)
                    .hint_text(hint)
                    .desired_width(240.0),
            );
            widgets::scroll_on_focus(&response);
            response.id
        }
        SchemaType::Object => {
            let response = ui.add(
                egui::TextEdit::singleline(value)
                    .hint_text("JSON object")
                    .desired_width(240.0),
            );
            widgets::scroll_on_focus(&response);
            response.id
        }
    }
}

pub(crate) fn schema_input_ui(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    palette: &crate::theme::Palette,
    id_salt: &str,
    schema: &ValueSchema,
    input: &mut SchemaInput,
    units: &BTreeMap<String, UnitDef>,
) -> egui::Id {
    let mut focus_id = None;
    if schema.kind == SchemaType::Object {
        egui::Grid::new(("schema-object-grid", id_salt))
            .num_columns(2)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                for (name, field_schema) in &schema.properties {
                    let required = schema.required.contains(name);
                    let label = if required {
                        format!("{name} *")
                    } else {
                        name.clone()
                    };
                    ui.label(RichText::new(label).color(palette.muted));
                    ui.horizontal_wrapped(|ui| {
                        let field_id = format!("{id_salt}-{name}");
                        let control_id = schema_control_ui(
                            ui,
                            palette,
                            &field_id,
                            field_schema,
                            input.field_mut(name),
                            units,
                        );
                        if focus_id.is_none() {
                            focus_id = Some(control_id);
                        }
                        ui.label(
                            RichText::new(schema_field_hint(field_schema, units))
                                .small()
                                .color(palette.muted),
                        );
                        let changed = input.field_changed(name);
                        let previous = input.field_baseline(name);
                        if fields::previous_hint(ui, theme, changed, previous) {
                            input.reset_field(name);
                        }
                    });
                    ui.end_row();
                }
            });
    } else {
        ui.horizontal_wrapped(|ui| {
            let control_id =
                schema_control_ui(ui, palette, id_salt, schema, input.field_mut(""), units);
            focus_id = Some(control_id);
            let changed = input.field_changed("");
            let previous = input.field_baseline("");
            if fields::previous_hint(ui, theme, changed, previous) {
                input.reset_field("");
            }
        });
    }
    focus_id.unwrap_or_else(|| ui.make_persistent_id(("schema-input", id_salt)))
}

/// Builds schema-backed input state from the current value and the loaded
/// previous value, so shared schema controls get typed editing plus the
/// standard `was:`/Reset behavior.
pub(crate) fn schema_input_from_values(
    schema: &ValueSchema,
    current: Option<&Value>,
    previous: Option<&Value>,
) -> SchemaInput {
    let current = match current {
        Some(value) if !value.is_null() && hodeco_zwave::validate_value(schema, value).is_ok() => {
            SchemaInput::from_value(schema, value)
        }
        _ => SchemaInput::from_schema(schema),
    };
    let previous = match previous {
        Some(value) if !value.is_null() && hodeco_zwave::validate_value(schema, value).is_ok() => {
            SchemaInput::from_value(schema, value)
        }
        _ => SchemaInput::from_schema(schema),
    };
    SchemaInput {
        fields: current.fields,
        baseline: previous.fields,
    }
}

/// Parses a condition/write text value with the same typed rules used by the
/// schema editor controls (allowing empty strings for string schemas).
/// Builds a default valid value for a schema, used when adding new typed
/// condition/write rows.
pub(crate) fn default_schema_value(schema: &ValueSchema) -> Value {
    SchemaInput::from_schema(schema)
        .to_value(schema)
        .unwrap_or_else(|_| default_field_text(schema).into())
}

// ---------------------------------------------------------------------------
// Small display helpers
// ---------------------------------------------------------------------------

fn thing_state_label(state: ThingState) -> &'static str {
    match state {
        ThingState::Ready => "Ready",
        ThingState::Partial => "Partial",
        ThingState::Unavailable => "Unavailable",
    }
}

fn thing_state_tone(state: ThingState) -> Tone {
    match state {
        ThingState::Ready => Tone::Success,
        ThingState::Partial => Tone::Warning,
        ThingState::Unavailable => Tone::Error,
    }
}

fn binding_state_label(state: hodeco_contract::domain::BindingState) -> &'static str {
    match state {
        hodeco_contract::domain::BindingState::Ready => "Ready",
        hodeco_contract::domain::BindingState::Unavailable => "Unavailable",
        hodeco_contract::domain::BindingState::Unresolved => "Unresolved",
    }
}

fn binding_state_tone(state: hodeco_contract::domain::BindingState) -> Tone {
    match state {
        hodeco_contract::domain::BindingState::Ready => Tone::Success,
        hodeco_contract::domain::BindingState::Unavailable => Tone::Error,
        hodeco_contract::domain::BindingState::Unresolved => Tone::Warning,
    }
}

fn codec_op_label(op: CodecOp) -> &'static str {
    match op {
        CodecOp::Read => "read",
        CodecOp::Write => "write",
        CodecOp::Observe => "observe",
    }
}

// ---------------------------------------------------------------------------
// Things list + detail
// ---------------------------------------------------------------------------

pub(crate) fn ui(app: &mut App, ui: &mut Ui) {
    if app.things.log_open {
        ui_log(app, ui);
        return;
    }
    if app.things.editor.is_some() {
        editor_ui(app, ui);
        return;
    }
    list_detail_ui(app, ui);
}

fn list_detail_ui(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let palette = app.palette();
    let ready = app.gateway.phase() == crate::client::Phase::Ready;
    let live = app.gateway.phase().is_live();
    let total = app.things.things.len();
    let invalid = app
        .things
        .things
        .iter()
        .filter(|entry| entry.invalid)
        .count();
    let subtitle = if total == 0 {
        "No things".to_string()
    } else if invalid > 0 {
        format!("{total} things – {invalid} invalid")
    } else {
        format!("{total} things")
    };
    let mut add_clicked = false;
    let mut header_focus = Vec::new();
    widgets::page_header(ui, theme, "Things", Some(&subtitle), |ui| {
        let refresh = ui.add_enabled(live, egui::Button::new("Refresh"));
        if live {
            header_focus.push(refresh.id);
        }
        if refresh.clicked() {
            app.refresh_things();
            app.refresh_networks();
        }
        let add = ui.add_enabled(ready, egui::Button::new("Add thing"));
        if ready {
            header_focus.push(add.id);
        }
        if add.clicked() {
            add_clicked = true;
        }
    });
    header_focus.reverse();
    widgets::record_focus_ids(ui, header_focus);
    if add_clicked {
        app.open_thing_editor_new();
    }

    if let Some(error) = &app.things.error {
        let message = error.clone();
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Could not load things",
            Some(&message),
            |ui| {
                let response = ui.button("Retry");
                widgets::record_focus_response(ui, &response);
                if response.clicked() {
                    app.refresh_things();
                }
            },
        );
    }

    app.things.prune_selected_scopes();
    let filtered_before_toolbar = if total == 0 {
        0
    } else {
        app.things.filtered_entries().len()
    };
    let filter_states: Vec<Option<ThingState>> = app
        .things
        .things
        .iter()
        .map(|entry| {
            entry
                .id
                .as_deref()
                .and_then(|id| app.things.thing_status(id))
                .and_then(|status| status.state)
        })
        .collect();
    let has_ready = app
        .things
        .things
        .iter()
        .zip(&filter_states)
        .any(|(entry, state)| !entry.invalid && *state == Some(ThingState::Ready));
    let has_partial = app
        .things
        .things
        .iter()
        .zip(&filter_states)
        .any(|(entry, state)| !entry.invalid && *state == Some(ThingState::Partial));
    let has_unavailable = app
        .things
        .things
        .iter()
        .zip(&filter_states)
        .any(|(entry, state)| !entry.invalid && *state == Some(ThingState::Unavailable));
    let filter_enabled = |filter: ThingListFilter| match filter {
        ThingListFilter::All => true,
        ThingListFilter::Invalid => invalid > 0,
        ThingListFilter::Ready => has_ready,
        ThingListFilter::Partial => has_partial,
        ThingListFilter::Unavailable => has_unavailable,
    };
    let list_id = widgets::list_focus_id(ui, "things-list");
    app.things.thing_list_focus_id = Some(list_id);
    let chain_enabled = app.focus_chain_enabled();
    let mut page_focus_ids = Vec::new();
    let mut search_id = None;
    let catalog_note = app
        .things
        .catalog
        .as_ref()
        .map(|catalog| {
            let codecs: usize = catalog
                .protocols
                .iter()
                .map(|protocol| protocol.codecs.len())
                .sum();
            format!("{codecs} codecs – {} units", catalog.units.len())
        })
        .unwrap_or_default();
    let group_keys = thing_group_keys(&app.things.things);
    let all_groups_collapsed = !group_keys.is_empty()
        && group_keys
            .iter()
            .all(|key| app.things.collapsed_locations.contains(key));
    ui.horizontal_wrapped(|ui| {
        let response = ui.add(
            egui::TextEdit::singleline(&mut app.things.search)
                .hint_text("Search things…")
                .desired_width(260.0),
        );
        search_id = Some(response.id);
        page_focus_ids.push(response.id);
        widgets::search_tab_to_list(ui, response.id, list_id);
        if app.things.loading {
            ui.spinner();
        }
        ui.add_space(2.0);
        for filter in ThingListFilter::ALL {
            let selected = app.things.list_filter == filter;
            let enabled = selected || filter_enabled(filter);
            let response =
                widgets::filter_chip_response(ui, theme, selected, enabled, filter.label());
            page_focus_ids.push(response.id);
            if response.clicked() {
                app.things.list_filter = filter;
            }
        }
        ui.add_space(4.0);
        ui.label(RichText::new("Sort").small().color(palette.muted));
        let sort_response = egui::ComboBox::from_id_salt("thing-list-sort")
            .selected_text(app.things.list_sort.label())
            .width(160.0)
            .show_ui(ui, |ui| {
                for sort in ThingListSort::ALL {
                    ui.selectable_value(&mut app.things.list_sort, sort, sort.label());
                }
            });
        page_focus_ids.push(sort_response.response.id);
        let group_response = ui.checkbox(&mut app.things.group_by_location, "Group by location");
        page_focus_ids.push(group_response.id);
        if app.things.group_by_location {
            let label = if all_groups_collapsed {
                "Expand all"
            } else {
                "Collapse all"
            };
            let response = ui
                .small_button(label)
                .on_hover_text(if all_groups_collapsed {
                    "Expand every location group"
                } else {
                    "Collapse every location group"
                });
            page_focus_ids.push(response.id);
            if response.clicked() {
                if all_groups_collapsed {
                    app.things.collapsed_locations.clear();
                } else {
                    app.things.collapsed_locations = group_keys.iter().cloned().collect();
                }
            }
        }
        ui.label(
            RichText::new(format!("{filtered_before_toolbar} of {total}"))
                .small()
                .color(palette.muted),
        );
        if !catalog_note.is_empty() {
            ui.label(RichText::new(catalog_note).small().color(palette.muted));
        }
    });
    ui.add_space(4.0);
    if total > 0 {
        page_focus_ids.extend(scope_filter_ui(app, ui));
        ui.add_space(4.0);
    }

    if total == 0 && app.things.loading {
        widgets::loading_state(ui, theme, "Loading things…");
        return;
    }
    if total == 0 {
        widgets::empty_state(
            ui,
            theme,
            "No things",
            "Add a thing definition to expose Z-Wave properties, actions, and events.",
        );
        return;
    }

    let entries: Vec<ThingListEntry> = app.things.filtered_entries().into_iter().cloned().collect();
    if app.things.selected.is_none()
        && let Some(first) = entries.first()
    {
        app.select_thing(first.key.clone(), first.id.clone());
    }
    let entry_states: Vec<Option<ThingState>> = entries
        .iter()
        .map(|entry| {
            entry
                .id
                .as_deref()
                .and_then(|id| app.things.thing_status(id))
                .and_then(|status| status.state)
        })
        .collect();
    let (thing_title_height, thing_secondary_height) = thing_list_text_metrics(ui);
    let thing_max_row_height =
        thing_list_row_height(thing_title_height, thing_secondary_height, true);
    let group_by_location = app.things.group_by_location;
    let rows = build_thing_list_rows(
        &entries,
        &entry_states,
        group_by_location,
        &app.things.collapsed_locations,
    );
    if !entries.is_empty() {
        page_focus_ids.push(list_id);
    }
    if chain_enabled {
        widgets::record_focus_ids(ui, page_focus_ids);
    }

    // Keyboard navigation works over the visible thing rows (collapsed
    // location groups are skipped). Do not steal arrow keys from focused
    // controls elsewhere on the page (search fields, dropdowns, property
    // list, and write inputs): only navigate when the page has no focused
    // widget or when the Thing list itself owns focus.
    let focused = ui.memory(|memory| memory.focused());
    let nav = if app.dialog.is_none() && (focused.is_none() || focused == Some(list_id)) {
        widgets::list_nav_global(ui)
    } else {
        None
    };
    let had_nav = nav.is_some();
    if let Some(nav) = nav {
        let visible: Vec<(String, Option<String>)> = rows
            .iter()
            .filter_map(|row| match row {
                ThingListViewRow::Thing { index } => {
                    Some((entries[*index].key.clone(), entries[*index].id.clone()))
                }
                ThingListViewRow::Group { .. } => None,
            })
            .collect();
        if !visible.is_empty() {
            let page = widgets::visible_page_rows(ui, thing_max_row_height, 0.0);
            let current = app
                .things
                .selected
                .as_deref()
                .and_then(|key| visible.iter().position(|(candidate, _)| candidate == key));
            let next = nav.apply(current, visible.len(), page);
            let (key, id) = visible[next].clone();
            if app.things.selected.as_deref() != Some(key.as_str()) {
                app.select_thing(key, id);
            }
        }
    }
    let selected_key = app.things.selected.clone();
    let selected_row = selected_key.as_deref().and_then(|key| {
        rows.iter().position(|row| match row {
            ThingListViewRow::Thing { index } => entries[*index].key == key,
            ThingListViewRow::Group { .. } => false,
        })
    });

    let mut clicked_row: Option<(String, Option<String>)> = None;
    let mut toggled_group: Option<String> = None;
    let body_height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.set_min_width(ui.available_width());
        ui.allocate_ui_with_layout(
            egui::vec2(LEFT_LIST_WIDTH, body_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                if entries.is_empty() {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("No things match the current search and filters.")
                            .color(palette.muted),
                    );
                } else {
                    let list_focus =
                        widgets::list_focus_with_id(ui, theme, list_id, had_nav, false, true);
                    if let Some(search_id) = search_id {
                        widgets::list_shift_tab_to_search(ui, list_focus.id, search_id);
                    }
                    if widgets::list_tab_pressed(ui, list_focus.id) {
                        ui.memory_mut(|memory| {
                            memory.stop_text_input();
                            memory.move_focus(egui::FocusDirection::None);
                        });
                        let target = app
                            .things
                            .detail_tab_button_ids
                            .get(app.things.detail_tab.index())
                            .copied()
                            .flatten()
                            .filter(|_| matches!(app.things.detail, Some(ThingDetail::Valid(_))));
                        if let Some(target) = target {
                            ui.memory_mut(|memory| memory.request_focus(target));
                        } else {
                            ui.memory_mut(|memory| {
                                memory.surrender_focus(list_focus.id);
                                memory.move_focus(egui::FocusDirection::Next);
                            });
                        }
                    }
                    let scroll_height = ui.available_height().max(120.0);
                    let mut table = TableBuilder::new(ui)
                        .id_salt("things-compact-list")
                        .striped(false)
                        .resizable(false)
                        .vscroll(true)
                        .sense(egui::Sense::CLICK)
                        .cell_layout(egui::Layout::top_down(egui::Align::Min))
                        .column(Column::remainder().at_least(LEFT_LIST_WIDTH - 28.0))
                        .max_scroll_height(scroll_height)
                        .auto_shrink([false, false]);
                    if had_nav && let Some(row_index) = selected_row {
                        table = table.scroll_to_row(row_index, None);
                    }
                    table.body(|body| {
                        let heights = rows.iter().map(|row| match row {
                            ThingListViewRow::Group { .. } => THING_GROUP_ROW_HEIGHT,
                            ThingListViewRow::Thing { index } => {
                                let entry = &entries[*index];
                                let has_pill = entry.invalid || entry_states[*index].is_some();
                                thing_list_row_height(
                                    thing_title_height,
                                    thing_secondary_height,
                                    has_pill,
                                )
                            }
                        });
                        body.heterogeneous_rows(heights, |mut row| {
                            let row_index = row.index();
                            match &rows[row_index] {
                                ThingListViewRow::Group {
                                    key,
                                    label,
                                    count,
                                    partial,
                                    unavailable,
                                    invalid,
                                    collapsed,
                                } => {
                                    row.col(|ui| {
                                        let response = thing_group_row(
                                            ui,
                                            theme,
                                            key,
                                            label,
                                            *count,
                                            *partial,
                                            *unavailable,
                                            *invalid,
                                            *collapsed,
                                        );
                                        if response.clicked() || widgets::row_clicked(&response) {
                                            toggled_group = Some(key.clone());
                                        }
                                    });
                                }
                                ThingListViewRow::Thing { index } => {
                                    let entry = &entries[*index];
                                    let state = entry_states[*index];
                                    let selected =
                                        selected_key.as_deref() == Some(entry.key.as_str());
                                    row.col(|ui| {
                                        let response = thing_compact_row(
                                            ui,
                                            theme,
                                            entry,
                                            selected,
                                            state,
                                            group_by_location,
                                            thing_title_height,
                                        );
                                        if response.clicked() || widgets::row_clicked(&response) {
                                            clicked_row =
                                                Some((entry.key.clone(), entry.id.clone()));
                                        }
                                    });
                                }
                            }
                        });
                    });
                }
            },
        );
        let clicked = clicked_row.take();
        if clicked.is_some() || toggled_group.is_some() {
            ui.memory_mut(|memory| memory.request_focus(list_id));
        }
        if let Some((key, id)) = clicked {
            app.select_thing(key, id);
        }
        ui.separator();
        let content_width = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(content_width, body_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_width(content_width);
                detail_ui(app, ui);
            },
        );
    });

    if let Some(key) = toggled_group
        && !app.things.collapsed_locations.remove(&key)
    {
        app.things.collapsed_locations.insert(key);
    }

    if let Some(thing_id) = app.things.confirm_delete.clone() {
        let detail = format!(
            "Delete thing '{thing_id}'? This cannot be undone. Its saved history log is removed too."
        );
        match widgets::confirm_modal(
            ui.ctx(),
            theme,
            "delete-thing",
            "Delete thing",
            &detail,
            "Delete thing",
        ) {
            Some(true) => app.delete_thing(&thing_id),
            Some(false) => app.things.confirm_delete = None,
            None => {}
        }
    }
}

fn matching_scopes<'a>(options: &'a [ScopeOption], search: &str) -> Vec<&'a ScopeOption> {
    let needle = search.trim().to_lowercase();
    options
        .iter()
        .filter(|option| needle.is_empty() || option.label.to_lowercase().contains(&needle))
        .collect()
}

fn scope_filter_ui(app: &mut App, ui: &mut Ui) -> Vec<egui::Id> {
    let theme = app.theme;
    let palette = app.palette();
    let options = app.things.scope_options();
    let mut remove = Vec::new();
    let mut focus_ids = Vec::new();

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Scopes:").size(13.5).color(palette.muted));
        // Match ComboBox's derived popup id so search text resets on close.
        let popup_id = ui
            .make_persistent_id(egui::IdSalt::new("thing-scope-filter"))
            .with("popup");
        let was_open = app.things.scope_filter_was_open;
        let search_before = app.things.scope_filter_search.clone();
        let combo_response = egui::ComboBox::from_id_salt("thing-scope-filter")
            .selected_text("Filter by scope…")
            .width(190.0)
            .height(SCOPE_PICKER_HEIGHT)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                ui.set_min_width(280.0);
                ui.set_max_width(320.0);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                let search = ui.add(
                    egui::TextEdit::singleline(&mut app.things.scope_filter_search)
                        .hint_text("Filter scopes…")
                        .char_limit(THING_SCOPE_MAX_LEN)
                        .desired_width(ui.available_width()),
                );
                if !was_open {
                    search.request_focus();
                }
                ui.separator();
                let search_changed = app.things.scope_filter_search != search_before;
                let visible = matching_scopes(&options, &app.things.scope_filter_search);
                let list = egui::ScrollArea::vertical()
                    .max_height(widgets::LIST_MAX_HEIGHT)
                    .min_scrolled_height(widgets::LIST_MAX_HEIGHT)
                    .auto_shrink([false, false]);
                let list = if !was_open || search_changed {
                    list.vertical_scroll_offset(0.0)
                } else {
                    list
                };
                list.show_focus_scroll(ui, |ui| {
                    if visible.is_empty() {
                        ui.label(
                            RichText::new(if options.is_empty() {
                                "No scopes yet."
                            } else {
                                "No scopes match."
                            })
                            .color(palette.muted),
                        );
                    } else {
                        for option in visible {
                            let mut checked = app.things.selected_scopes.contains(&option.key);
                            if ui
                                .checkbox(
                                    &mut checked,
                                    format!("{} ({})", option.label, option.count),
                                )
                                .changed()
                            {
                                if checked {
                                    app.things.selected_scopes.insert(option.key.clone());
                                } else {
                                    app.things.selected_scopes.remove(&option.key);
                                }
                            }
                        }
                    }
                });
            });
        focus_ids.push(combo_response.response.id);
        let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
        if was_open && !is_open {
            app.things.scope_filter_search.clear();
        }
        app.things.scope_filter_was_open = is_open;
        if !app.things.selected_scopes.is_empty() {
            let clear = ui.small_button("Clear");
            focus_ids.push(clear.id);
            if clear.clicked() {
                app.things.selected_scopes.clear();
            }
        }
        for option in &options {
            if app.things.selected_scopes.contains(&option.key) {
                let response = widgets::removable_chip_button_response(
                    ui,
                    theme,
                    &option.label,
                    widgets::Tone::Info,
                );
                focus_ids.push(response.id);
                if response.clicked() {
                    remove.push(option.key.clone());
                }
            }
        }
    });
    for key in remove {
        app.things.selected_scopes.remove(&key);
    }
    focus_ids
}

#[derive(Debug, Clone)]
enum ThingListViewRow {
    Group {
        key: String,
        label: String,
        count: usize,
        partial: usize,
        unavailable: usize,
        invalid: usize,
        collapsed: bool,
    },
    Thing {
        index: usize,
    },
}

fn thing_group_keys(entries: &[ThingListEntry]) -> Vec<String> {
    let keys: BTreeSet<String> = entries
        .iter()
        .map(|entry| thing_location_key(entry).unwrap_or("").to_string())
        .collect();
    keys.into_iter().collect()
}

fn build_thing_list_rows(
    entries: &[ThingListEntry],
    states: &[Option<ThingState>],
    group_by_location: bool,
    collapsed: &BTreeSet<String>,
) -> Vec<ThingListViewRow> {
    if !group_by_location {
        return (0..entries.len())
            .map(|index| ThingListViewRow::Thing { index })
            .collect();
    }
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        let key = thing_location_key(entry).unwrap_or("").to_string();
        groups.entry(key).or_default().push(index);
    }
    let mut keys: Vec<String> = groups.keys().cloned().collect();
    keys.sort_by(|left, right| {
        use std::cmp::Ordering;
        match (left.is_empty(), right.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => left
                .to_ascii_lowercase()
                .cmp(&right.to_ascii_lowercase())
                .then_with(|| left.cmp(right)),
        }
    });
    let mut rows = Vec::new();
    for key in keys {
        let indices = groups.remove(&key).unwrap_or_default();
        let mut partial = 0;
        let mut unavailable = 0;
        let mut invalid = 0;
        for &index in &indices {
            let entry = &entries[index];
            if entry.invalid {
                invalid += 1;
            } else {
                match states.get(index).copied().flatten() {
                    Some(ThingState::Partial) => partial += 1,
                    Some(ThingState::Unavailable) => unavailable += 1,
                    _ => {}
                }
            }
        }
        let label = if key.is_empty() {
            "No location".to_string()
        } else {
            key.clone()
        };
        let collapsed_group = collapsed.contains(&key);
        let count = indices.len();
        rows.push(ThingListViewRow::Group {
            key,
            label,
            count,
            partial,
            unavailable,
            invalid,
            collapsed: collapsed_group,
        });
        if !collapsed_group {
            for index in indices {
                rows.push(ThingListViewRow::Thing { index });
            }
        }
    }
    rows
}

fn paint_disclosure_triangle(ui: &mut Ui, collapsed: bool, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 12.0), egui::Sense::hover());
    let center = rect.center();
    let points = if collapsed {
        vec![
            center + egui::vec2(-2.0, -4.0),
            center + egui::vec2(3.5, 0.0),
            center + egui::vec2(-2.0, 4.0),
        ]
    } else {
        vec![
            center + egui::vec2(-4.0, -2.0),
            center + egui::vec2(4.0, -2.0),
            center + egui::vec2(0.0, 3.5),
        ]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
}

#[allow(clippy::too_many_arguments)]
fn thing_group_row(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    key: &str,
    label: &str,
    count: usize,
    partial: usize,
    unavailable: usize,
    invalid: usize,
    collapsed: bool,
) -> egui::Response {
    let palette = palette(theme);
    let cell_rect = ui.max_rect();
    let fill = if ui.rect_contains_pointer(cell_rect) {
        palette.faint.gamma_multiply(1.35)
    } else {
        palette.faint
    };
    ui.painter().rect_filled(cell_rect, 0.0, fill);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.horizontal(|ui| {
                paint_disclosure_triangle(ui, collapsed, palette.muted);
                if key.is_empty() {
                    ui.label(
                        RichText::new("No location")
                            .size(12.0)
                            .italics()
                            .color(palette.muted),
                    );
                } else {
                    ui.label(
                        RichText::new(label.to_uppercase())
                            .size(11.5)
                            .strong()
                            .color(palette.muted),
                    );
                }
                if partial > 0 {
                    ui.label(
                        RichText::new(format!("{partial} partial"))
                            .size(11.0)
                            .color(palette.amber),
                    );
                }
                if unavailable > 0 {
                    ui.label(
                        RichText::new(format!("{unavailable} unavailable"))
                            .size(11.0)
                            .color(palette.red),
                    );
                }
                if invalid > 0 {
                    ui.label(
                        RichText::new(format!("{invalid} invalid"))
                            .size(11.0)
                            .color(palette.red),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(count.to_string())
                            .size(11.5)
                            .color(palette.muted),
                    );
                });
            });
        });
    let id = ui.make_persistent_id(("thing-group-row", key));
    ui.interact(cell_rect, id, egui::Sense::CLICK)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn thing_list_text_metrics(ui: &mut Ui) -> (f32, f32) {
    let title = ui.fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(14.0)));
    let secondary = ui.fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(11.5)));
    (title, secondary)
}

fn thing_list_row_height(title_height: f32, secondary_height: f32, has_pill: bool) -> f32 {
    // Frame vertical margins (2 px top + 2 px bottom) plus one pixel of pill
    // stroke on both edges when a state pill is shown.
    let pill_extra = 2.0 + 2.0 + 1.0 + 1.0;
    let title_row_height = if has_pill {
        title_height + pill_extra
    } else {
        title_height
    };
    4.0 + title_row_height + 1.0 + secondary_height
}

#[allow(clippy::too_many_arguments)]
fn thing_compact_row(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    entry: &ThingListEntry,
    selected: bool,
    state: Option<ThingState>,
    group_by_location: bool,
    title_height: f32,
) -> egui::Response {
    let palette = palette(theme);
    let cell_rect = ui.max_rect();
    let fill = if selected {
        palette.accent.gamma_multiply(0.16)
    } else if ui.rect_contains_pointer(cell_rect) {
        palette.faint
    } else {
        palette.panel
    };
    ui.painter().rect_filled(cell_rect, 0.0, fill);
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.horizontal(|ui| {
                let dot_color = if entry.invalid {
                    palette.red
                } else {
                    match state {
                        Some(ThingState::Ready) => palette.green,
                        Some(ThingState::Partial) => palette.amber,
                        Some(ThingState::Unavailable) => palette.red,
                        None => palette.muted,
                    }
                };
                widgets::status_dot(ui, dot_color);
                ui.add_space(2.0);
                ui.vertical(|ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let has_pill = entry.invalid || state.is_some();
                        let title_width =
                            (ui.available_width() - if has_pill { 86.0 } else { 0.0 }).max(60.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(title_width, title_height),
                            egui::Layout::left_to_right(egui::Align::Center),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(entry.display_title()).size(14.0).strong(),
                                    )
                                    .truncate(),
                                );
                            },
                        );
                        if entry.invalid {
                            widgets::pill(ui, theme, "Invalid", Tone::Error);
                        } else if let Some(state) = state {
                            widgets::pill(
                                ui,
                                theme,
                                thing_state_label(state),
                                thing_state_tone(state),
                            );
                        }
                    });
                    if entry.invalid {
                        let first = entry
                            .errors
                            .first()
                            .cloned()
                            .unwrap_or_else(|| "Invalid definition".to_string());
                        let label = ui.add(
                            egui::Label::new(RichText::new(first).size(11.5).color(palette.red))
                                .truncate(),
                        );
                        if !entry.errors.is_empty() {
                            label.on_hover_text(entry.errors.join("\n"));
                        }
                    } else {
                        let mut parts = Vec::new();
                        if !group_by_location {
                            parts.push(
                                thing_location_key(entry)
                                    .unwrap_or("No location")
                                    .to_string(),
                            );
                        }
                        if let Some(summary) = &entry.summary {
                            if !summary.properties.is_empty() {
                                parts.push(format!("{} props", summary.properties.len()));
                            }
                            if !summary.actions.is_empty() {
                                parts.push(format!("{} actions", summary.actions.len()));
                            }
                            if !summary.events.is_empty() {
                                parts.push(format!("{} events", summary.events.len()));
                            }
                        }
                        if parts.is_empty() {
                            parts.push("No capabilities".to_string());
                        }
                        ui.add(
                            egui::Label::new(
                                RichText::new(parts.join(" · "))
                                    .size(11.5)
                                    .color(palette.muted),
                            )
                            .truncate(),
                        );
                    }
                });
            });
        });
    if selected {
        let bar = egui::Rect::from_min_size(cell_rect.min, egui::vec2(2.0, cell_rect.height()));
        ui.painter().rect_filled(bar, 0.0, palette.accent);
    }
    let id = ui.make_persistent_id(("thing-row", &entry.key));
    ui.interact(cell_rect, id, egui::Sense::CLICK)
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn detail_ui(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let palette = app.palette();
    let ready = app.gateway.phase() == crate::client::Phase::Ready;
    let selected_key = app.things.selected.clone();
    let Some(selected_key) = selected_key else {
        widgets::empty_state(
            ui,
            theme,
            "No thing selected",
            "Select a thing from the list to inspect its values and actions.",
        );
        return;
    };
    let entry = app
        .things
        .things
        .iter()
        .find(|entry| entry.key == selected_key)
        .cloned();

    if let Some(error) = app.things.detail_error.clone() {
        let id = entry.as_ref().and_then(|entry| entry.id.clone());
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Could not load thing",
            Some(&error),
            |ui| {
                let response = ui.button("Retry");
                widgets::record_focus_response(ui, &response);
                if let Some(id) = id
                    && response.clicked()
                {
                    app.fetch_thing_detail(id);
                }
            },
        );
    }

    if app.things.detail_loading && app.things.detail.is_none() {
        widgets::loading_state(ui, theme, "Loading thing…");
        return;
    }

    let Some(detail) = app.things.detail.clone() else {
        if let Some(entry) = entry {
            if entry.invalid && entry.id.is_none() {
                ui.label(RichText::new(entry.display_title()).size(18.0).strong());
                widgets::pill(ui, theme, "Invalid", Tone::Error);
                ui.add_space(4.0);
                for error in &entry.errors {
                    ui.label(RichText::new(error).color(palette.red));
                }
            } else {
                widgets::empty_state(
                    ui,
                    theme,
                    "Thing details",
                    "Select the thing again or refresh to load its definition.",
                );
            }
        }
        return;
    };

    match detail {
        ThingDetail::Invalid(invalid) => {
            let mut edit_clicked = false;
            let mut delete_clicked = false;
            let mut header_focus = Vec::new();
            ui.horizontal(|ui| {
                ui.label(RichText::new(&invalid.id).size(18.0).strong());
                widgets::pill(ui, theme, "Invalid", Tone::Error);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let delete = ui.add_enabled(ready, egui::Button::new("Delete"));
                    if ready {
                        header_focus.push(delete.id);
                    }
                    if delete.clicked() {
                        delete_clicked = true;
                    }
                    let edit = ui.add_enabled(ready, egui::Button::new("Edit definition JSON"));
                    if ready {
                        header_focus.push(edit.id);
                    }
                    if edit.clicked() {
                        edit_clicked = true;
                    }
                });
            });
            header_focus.reverse();
            widgets::record_focus_ids(ui, header_focus);
            let scroll_height = ui.available_height().max(120.0);
            egui::ScrollArea::vertical()
                .id_salt(("thing-invalid-scroll", &invalid.id))
                .max_height(scroll_height)
                .auto_shrink([false, false])
                .show_focus_scroll(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "This thing definition is not valid and cannot be used until fixed.",
                        )
                        .color(palette.muted),
                    );
                    if !invalid.errors.is_empty() {
                        ui.add_space(6.0);
                        widgets::control_group_fill(ui, "Validation errors", |ui| {
                            for error in &invalid.errors {
                                ui.label(RichText::new(error).color(palette.red));
                            }
                        });
                    }
                    ui.add_space(6.0);
                    widgets::control_group_fill(ui, "Raw definition", |ui| {
                        let text = serde_json::to_string_pretty(&invalid.definition)
                            .unwrap_or_else(|_| "{}".to_string());
                        egui::ScrollArea::vertical()
                            .id_salt(("invalid-thing-json", &invalid.id))
                            .max_height(360.0)
                            .auto_shrink([false, true])
                            .show_focus_scroll(ui, |ui| {
                                ui.label(RichText::new(text).monospace().size(13.0));
                            });
                    });
                });
            if edit_clicked {
                app.open_thing_editor_current();
            }
            if delete_clicked {
                app.things.confirm_delete = Some(invalid.id.clone());
            }
        }
        ThingDetail::Valid(info) => detail_valid_ui(app, ui, theme, ready, &info),
    }
}

pub(crate) fn thing_latest_list_focus_id(id: &str) -> egui::Id {
    egui::Id::unique(("thing-latest-list-focus", id))
}

pub(crate) fn thing_metadata_list_focus_id(id: &str) -> egui::Id {
    egui::Id::unique(("thing-metadata-list-focus", id))
}

fn detail_valid_ui(
    app: &mut App,
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    ready: bool,
    info: &ThingInfo,
) {
    let palette = palette(theme);
    let active_tab_index = app.things.detail_tab.index();
    let previous_tab_ids = app.things.detail_tab_button_ids;
    let previous_header_ids = app.things.detail_header_focus_ids.clone();
    let previous_content_first = app.things.detail_content_first_focus_id;
    let focused = ui.memory(|memory| memory.focused());
    if app.dialog.is_none()
        && !ui.ctx().any_popup_open()
        && let Some(focused_id) = focused
    {
        if let Some(index) = previous_tab_ids
            .iter()
            .position(|id| *id == Some(focused_id))
        {
            if index == active_tab_index {
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab)) {
                    ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                    if let Some(target) = app.things.detail_header_last_focus_id {
                        ui.memory_mut(|memory| memory.request_focus(target));
                    }
                } else if ui
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
                {
                    ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                    let target = previous_content_first.or(app.things.detail_header_first_focus_id);
                    if let Some(target) = target {
                        ui.memory_mut(|memory| memory.request_focus(target));
                    }
                }
            }
        } else if let Some(index) = previous_header_ids.iter().position(|id| *id == focused_id) {
            if ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab)) {
                ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                let target = if index > 0 {
                    previous_header_ids.get(index - 1).copied()
                } else {
                    previous_header_ids.last().copied()
                };
                if let Some(target) = target {
                    ui.memory_mut(|memory| memory.request_focus(target));
                }
            } else if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
            {
                ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
                let target = previous_header_ids
                    .get(index + 1)
                    .copied()
                    .or(previous_tab_ids[0]);
                if let Some(target) = target {
                    ui.memory_mut(|memory| memory.request_focus(target));
                }
            }
        } else if Some(focused_id) == previous_content_first
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab))
        {
            ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
            if let Some(target) = previous_tab_ids[active_tab_index] {
                ui.memory_mut(|memory| memory.request_focus(target));
            }
        }
    }

    let status = app.things.statuses.get(&info.id).cloned();
    let latest = app.things.latest.get(&info.id).cloned().unwrap_or_default();
    let units = app
        .things
        .catalog
        .as_ref()
        .map(|catalog| catalog.units.clone())
        .unwrap_or_default();
    let networks = app.networks.list.clone();
    let status_services = app.things.status_services.clone();
    let entry_state = app
        .things
        .things
        .iter()
        .find(|entry| entry.id.as_deref() == Some(info.id.as_str()))
        .and(status.as_ref())
        .and_then(|status| status.state);

    let mut edit_clicked = false;
    let mut log_clicked = false;
    let mut poll_all_clicked = false;
    let mut delete_clicked = false;
    let mut dismiss_delete_error = false;
    let mut invoke_request: Option<(String, Option<Value>)> = None;
    let mut header_focus_ids = Vec::new();

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&info.title).size(19.0).strong());
        ui.label(RichText::new(&info.id).small().color(palette.muted));
        if let Some(location) = &info.location
            && !location.trim().is_empty()
        {
            ui.label(RichText::new(format!("· {location}")).color(palette.muted));
        }
        if let Some(state) = entry_state {
            widgets::pill(ui, theme, thing_state_label(state), thing_state_tone(state));
        } else if let Some(entry) = app
            .things
            .things
            .iter()
            .find(|entry| entry.id.as_deref() == Some(info.id.as_str()))
            && entry.invalid
        {
            widgets::pill(ui, theme, "Invalid", Tone::Error);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let delete = ui
                .push_id("thing-header-delete", |ui| {
                    ui.add_enabled(ready, egui::Button::new("Delete"))
                        .on_hover_text("Remove this thing")
                })
                .inner;
            if delete.clicked() {
                delete_clicked = true;
            }
            let log = ui
                .push_id("thing-header-history-log", |ui| {
                    ui.add_enabled(ready, egui::Button::new("History log"))
                        .on_hover_text("Browse the saved property history log")
                })
                .inner;
            if log.clicked() {
                log_clicked = true;
            }
            let edit = ui
                .push_id("thing-header-edit", |ui| {
                    ui.add_enabled(ready, egui::Button::new("Edit"))
                        .on_hover_text("Edit the thing definition")
                })
                .inner;
            if edit.clicked() {
                edit_clicked = true;
            }
            let poll_all = ui
                .push_id("thing-header-poll-all", |ui| {
                    ui.add_enabled(ready, egui::Button::new("Poll all"))
                        .on_hover_text("Queue a poll for every readable property")
                })
                .inner;
            if poll_all.clicked() {
                poll_all_clicked = true;
            }
            if ready {
                header_focus_ids = vec![poll_all.id, edit.id, log.id, delete.id];
            }
        });
    });
    app.things.detail_header_focus_ids = header_focus_ids.clone();
    app.things.detail_header_first_focus_id = header_focus_ids.first().copied();
    app.things.detail_header_last_focus_id = header_focus_ids.last().copied();

    if let Some(error) = app.things.delete_error.clone() {
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Could not delete thing",
            Some(&error),
            |ui| {
                let response = ui.button("Dismiss");
                widgets::record_focus_response(ui, &response);
                if response.clicked() {
                    dismiss_delete_error = true;
                }
            },
        );
    }

    if !info.description.trim().is_empty() {
        let description = info.description.trim();
        ui.add(egui::Label::new(RichText::new(description).color(palette.muted)).truncate())
            .on_hover_text(description);
    }
    if !info.scopes.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Scopes")
                    .size(12.5)
                    .strong()
                    .color(palette.text),
            );
            for scope in &info.scopes {
                widgets::chip(ui, theme, scope, Tone::Neutral);
            }
        });
    }
    if let Some(history) = &info.history {
        let mut parts = Vec::new();
        if let Some(max_rows) = history.max_rows {
            parts.push(format!("{max_rows} rows"));
        }
        if let Some(max_bytes) = history.max_bytes {
            parts.push(format!(
                "{}",
                hodeco_contract::utils::Size::from_bytes(max_bytes)
            ));
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("History log")
                    .size(12.5)
                    .strong()
                    .color(palette.text),
            );
            ui.label(
                RichText::new(parts.join(" · "))
                    .small()
                    .color(palette.muted),
            );
        });
    }
    detail_bindings_ui(
        ui,
        theme,
        info,
        status.as_ref(),
        &status_services,
        networks.as_ref(),
    );

    ui.add_space(6.0);
    let mut tab_ids = [None; 4];
    ui.horizontal(|ui| {
        for tab in ThingDetailTab::ALL {
            let response = ui
                .push_id(("thing-detail-tab", tab.index()), |ui| {
                    ui.add(egui::Button::selectable(
                        app.things.detail_tab == tab,
                        tab.label(),
                    ))
                })
                .inner;
            tab_ids[tab.index()] = Some(response.id);
            if response.clicked() {
                ui.memory_mut(|memory| memory.request_focus(response.id));
                if app.things.detail_tab != tab {
                    app.things.detail_tab = tab;
                    app.things.latest_primary_control_id = None;
                    app.things.latest_scroll_to_pane_control = false;
                }
            }
        }
    });
    app.things.detail_tab_button_ids = tab_ids;
    ui.separator();

    let (content_focus_ids, content_first_focus) = match app.things.detail_tab {
        ThingDetailTab::Properties => {
            let ids = properties_tab_ui(
                app,
                ui,
                theme,
                ready,
                info,
                status.as_ref(),
                &latest,
                &units,
            );
            let first = ids.first().copied();
            (ids, first)
        }
        ThingDetailTab::Actions => {
            let ids = actions_tab_ui(app, ui, theme, ready, info, &units, &mut invoke_request);
            let first = ids.first().copied();
            (ids, first)
        }
        ThingDetailTab::Events => {
            events_tab_ui(ui, theme, info, &units);
            (Vec::new(), None)
        }
        ThingDetailTab::Metadata => {
            let ids = metadata_tab_ui(ui, theme, info);
            let first = ids.first().copied();
            (ids, first)
        }
    };
    app.things.detail_content_first_focus_id = content_first_focus;
    if app.focus_chain_enabled() {
        if let Some(id) = tab_ids[0] {
            widgets::record_focus_id(ui.ctx(), id);
        }
        if app.things.detail_tab == ThingDetailTab::Properties {
            widgets::record_focus_ids(ui, content_focus_ids.iter().copied());
        }
        if let Some(id) = tab_ids[1] {
            widgets::record_focus_id(ui.ctx(), id);
        }
        if app.things.detail_tab == ThingDetailTab::Actions {
            widgets::record_focus_ids(ui, content_focus_ids.iter().copied());
        }
        if let Some(id) = tab_ids[2] {
            widgets::record_focus_id(ui.ctx(), id);
        }
        if let Some(id) = tab_ids[3] {
            widgets::record_focus_id(ui.ctx(), id);
        }
        if app.things.detail_tab == ThingDetailTab::Metadata {
            widgets::record_focus_ids(ui, content_focus_ids.iter().copied());
        }
        widgets::record_focus_ids(ui, header_focus_ids.iter().copied());
    }

    if edit_clicked {
        app.open_thing_editor_current();
    }
    if log_clicked {
        app.open_thing_log(&info.id);
    }
    if poll_all_clicked {
        app.poll_thing(&info.id, Vec::new());
    }
    if let Some((action, input)) = invoke_request {
        app.invoke_thing_action(&info.id, &action, input);
    }
    if delete_clicked {
        app.things.confirm_delete = Some(info.id.clone());
    }
    if dismiss_delete_error {
        app.things.delete_error = None;
    }
}

fn detail_bindings_ui(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    info: &ThingInfo,
    status: Option<&ThingStatusRow>,
    status_services: &[hodeco_contract::domain::ServiceKey],
    networks: Option<&NetworksListResult>,
) {
    let palette = palette(theme);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new("Bindings")
                .size(12.5)
                .strong()
                .color(palette.text),
        );
        if info.bindings.is_empty() {
            ui.label(RichText::new("None").small().color(palette.muted));
        } else if status.is_none() {
            ui.label(
                RichText::new("No runtime status loaded.")
                    .small()
                    .color(palette.muted),
            );
        }
    });
    if info.bindings.is_empty() {
        return;
    }
    for (name, binding) in &info.bindings {
        let binding_status =
            status.and_then(|status| status.bindings.iter().find(|row| row.name == *name));
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(name).strong());
            let mut target = format!("network {}", binding.network);
            if let Some(node) = binding.node {
                target.push_str(&format!(" · node {node}"));
            }
            if let Some(endpoint) = binding.endpoint {
                target.push_str(&format!(" · endpoint {endpoint}"));
            }
            if let Some(eui64) = &binding.eui64 {
                target.push_str(&format!(" · {eui64}"));
            }
            ui.label(RichText::new(target).small().color(palette.muted));
            if let Some(binding_status) = binding_status {
                widgets::pill(
                    ui,
                    theme,
                    binding_state_label(binding_status.state),
                    binding_state_tone(binding_status.state),
                );
                if let Some(service_index) = binding_status.service
                    && let Some(service) = status_services.get(service_index)
                {
                    ui.label(
                        RichText::new(format!(
                            "{} · {}",
                            model::protocol_id_label(service.protocol),
                            service.entry
                        ))
                        .small()
                        .color(palette.muted),
                    );
                }
            }
            if let Some(network) = networks.and_then(|networks| {
                networks
                    .networks
                    .iter()
                    .find(|network| network.id == binding.network)
            }) {
                ui.label(
                    RichText::new(format!(
                        "network {}",
                        super::super::service_status_label(network.state)
                    ))
                    .small()
                    .color(palette.muted),
                );
            }
        });
    }
}

struct ThingLatestToolbarFocus {
    focus_ids: Vec<egui::Id>,
    back_id: Option<egui::Id>,
}

#[allow(clippy::too_many_arguments)]
fn properties_tab_ui(
    app: &mut App,
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    ready: bool,
    info: &ThingInfo,
    status: Option<&ThingStatusRow>,
    latest: &BTreeMap<String, ThingLatestValue>,
    units: &BTreeMap<String, UnitDef>,
) -> Vec<egui::Id> {
    let palette = palette(theme);
    let latest_list_id = thing_latest_list_focus_id(&info.id);
    let previous_primary_id = app.things.latest_primary_control_id;
    let focused_before = ui.memory(|memory| memory.focused());
    app.things.latest_write_control_id = None;
    app.things.latest_primary_control_id = None;

    let mut return_to_list = false;
    if let Some(primary_id) = previous_primary_id
        && ui.memory(|memory| memory.had_focus_last_frame(primary_id))
        && focused_before == Some(latest_list_id)
        && app.things.latest_property.is_some()
    {
        return_to_list = true;
    }
    if let Some(primary_id) = previous_primary_id
        && focused_before == Some(primary_id)
        && !ui.memory(|memory| memory.had_focus_last_frame(primary_id))
    {
        app.things.latest_scroll_to_pane_control = true;
    }
    if app.things.latest_property.is_some()
        && app.dialog.is_none()
        && !ui.ctx().any_popup_open()
        && ui.input(|input| input.key_pressed(egui::Key::Escape))
    {
        app.things.latest_property = None;
        app.things.latest_primary_control_id = None;
        app.things.latest_write_control_id = None;
        app.things.latest_scroll_to_pane_control = false;
        ui.memory_mut(|memory| {
            memory.stop_text_input();
            memory.move_focus(egui::FocusDirection::None);
            memory.request_focus(latest_list_id);
        });
    }
    if let Some(primary_id) = previous_primary_id
        && app.things.latest_property.is_some()
        && ui.memory(|memory| memory.has_focus(primary_id))
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab))
    {
        ui.memory_mut(|memory| {
            memory.stop_text_input();
            memory.move_focus(egui::FocusDirection::None);
            memory.request_focus(latest_list_id);
        });
        return_to_list = true;
    }

    let toolbar = thing_latest_toolbar(app, ui, theme, info, latest);
    let back_id = toolbar.back_id;
    let mut focus_ids = toolbar.focus_ids;
    let names = app.things.filtered_latest_property_names(info, latest);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!(
                "{} propert{}",
                names.len(),
                if names.len() == 1 { "y" } else { "ies" }
            ))
            .small()
            .color(palette.muted),
        );
        if app.things.latest_filter != ThingLatestFilter::All
            || app.things.latest_source.is_some()
            || !app.things.latest_search.trim().is_empty()
        {
            let clear = ui.small_button("Clear filters");
            focus_ids.push(clear.id);
            if clear.clicked() {
                app.things.latest_filter = ThingLatestFilter::All;
                app.things.latest_source = None;
                app.things.latest_search.clear();
            }
        }
    });
    if let Some(selected) = app.things.latest_property.as_deref()
        && !names.iter().any(|name| name == selected)
    {
        app.things.latest_property = None;
        app.things.latest_primary_control_id = None;
        app.things.latest_write_control_id = None;
        app.things.latest_scroll_to_pane_control = false;
    }
    ui.add_space(4.0);

    let page_rows =
        widgets::visible_page_rows(ui, THING_LATEST_ROW_HEIGHT, THING_LATEST_HEADER_HEIGHT);
    let list_focused = ui.memory(|memory| memory.focused()) == Some(latest_list_id);
    let list_hovered = ui.rect_contains_pointer(ui.available_rect_before_wrap());
    let mut keyboard_moved = None;
    if let Some(nav) = widgets::list_nav(ui, list_focused, list_hovered)
        && nav != ListNav::Activate
    {
        let current = app
            .things
            .latest_property
            .as_deref()
            .and_then(|selected| names.iter().position(|name| name == selected));
        let next = nav.apply(current, names.len(), page_rows);
        let name = names[next].clone();
        if app.things.latest_property.as_deref() != Some(name.as_str()) {
            app.things.latest_property = Some(name.clone());
            app.things.latest_primary_control_id = None;
            app.things.latest_scroll_to_pane_control = false;
        }
        keyboard_moved = Some(name);
    }

    let status_by_name: BTreeMap<&str, &hodeco_contract::api::things::ThingPropertyStatusRow> =
        status
            .map(|status| {
                status
                    .properties
                    .iter()
                    .map(|row| (row.name.as_str(), row))
                    .collect()
            })
            .unwrap_or_default();

    let available_height = ui.available_height().max(160.0);
    let splitter_height = 6.0;
    let had_pane = app
        .things
        .latest_property
        .as_deref()
        .and_then(|name| info.properties.get(name))
        .is_some();
    let max_pane_height = (available_height - 120.0 - splitter_height).max(120.0);
    let auto_height = app.things.latest_property.as_deref().and_then(|name| {
        app.things
            .detail_pane_content
            .as_ref()
            .filter(|(content_name, _)| content_name == name)
            .map(|(_, height)| *height)
    });
    let pane_height = had_pane.then(|| {
        app.things
            .detail_pane_height
            .or(auto_height)
            .unwrap_or(260.0)
            .clamp(120.0, max_pane_height)
    });
    let list_height = pane_height
        .map(|height| (available_height - height - splitter_height).max(80.0))
        .unwrap_or(available_height);
    let height_changed = (app.things.latest_list_height - list_height).abs() > 0.5;
    app.things.latest_list_height = list_height;

    let mut clicked_property: Option<String> = None;
    let mut clear_property = false;
    let mut focus_pane_after_render = false;
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        egui::vec2(width, list_height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_min_width(width);
            ui.set_max_height(list_height);
            if names.is_empty() {
                if info.properties.is_empty() {
                    ui.label(RichText::new("No properties.").color(palette.muted));
                } else {
                    ui.label(
                        RichText::new("No properties match the latest filters.")
                            .color(palette.muted),
                    );
                }
                return;
            }
            widgets::allow_text_selection(ui);
            if !names.is_empty() && !focus_ids.contains(&latest_list_id) {
                focus_ids.push(latest_list_id);
            }
            let table_rect = egui::Rect::from_min_size(
                ui.cursor().min,
                egui::vec2(ui.available_width(), list_height),
            );
            let _ = widgets::list_focus_with_rect(
                ui,
                theme,
                latest_list_id,
                table_rect,
                false,
                false,
                true,
            );
            if let Some(back_id) = back_id {
                widgets::list_shift_tab_to_search(ui, latest_list_id, back_id);
            }

            let selected_exists = app
                .things
                .latest_property
                .as_deref()
                .is_some_and(|selected| names.iter().any(|name| name == selected));
            if widgets::list_tab_pressed(ui, latest_list_id) {
                if selected_exists {
                    if let Some(primary_id) = previous_primary_id {
                        ui.memory_mut(|memory| {
                            memory.stop_text_input();
                            memory.move_focus(egui::FocusDirection::None);
                            memory.request_focus(primary_id);
                        });
                        app.things.latest_scroll_to_pane_control = true;
                    } else {
                        focus_pane_after_render = true;
                    }
                } else {
                    ui.memory_mut(|memory| {
                        memory.stop_text_input();
                        memory.surrender_focus(latest_list_id);
                        memory.move_focus(egui::FocusDirection::Next);
                    });
                }
            }

            let spacing = ui.spacing().item_spacing.x;
            let columns = thing_property_columns(ui.available_width());
            let show_ops = columns.contains(&ThingPropertyColumn::Ops);
            let layout_width = ui
                .available_width()
                .max(if show_ops { 770.0 } else { 690.0 });
            let widths = thing_property_column_widths(&columns, layout_width, spacing);
            let table_width = (widths.iter().sum::<f32>()
                + spacing * columns.len().saturating_sub(1) as f32)
                .max(layout_width);
            let selected_index = app
                .things
                .latest_property
                .as_deref()
                .and_then(|selected| names.iter().position(|name| name == selected));
            let scroll_to_selected = keyboard_moved.is_some() || return_to_list || height_changed;

            egui::ScrollArea::horizontal()
                .id_salt(("thing-latest-horizontal", &info.id))
                .max_height(list_height)
                .auto_shrink([false, true])
                .show_focus_scroll(ui, |ui| {
                    ui.set_min_width(table_width);
                    ui.set_min_height(list_height);
                    let body_height =
                        (list_height - THING_LATEST_HEADER_HEIGHT - ui.spacing().scroll.bar_width)
                            .max(60.0);
                    let mut table = TableBuilder::new(ui)
                        .id_salt("thing-latest-table-v3")
                        .striped(true)
                        .resizable(true)
                        .sense(egui::Sense::hover())
                        .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
                    for (column, width) in columns.iter().zip(widths) {
                        table = table.column(property_column_def(*column, width));
                    }
                    if scroll_to_selected && let Some(index) = selected_index {
                        table = table.scroll_to_row(index, None);
                    }
                    table
                        .min_scrolled_height(0.0)
                        .max_scroll_height(body_height)
                        .auto_shrink([false, false])
                        .header(THING_LATEST_HEADER_HEIGHT, |mut header| {
                            for column in &columns {
                                header.col(|ui| {
                                    ui.label(RichText::new(column.title()).strong());
                                });
                            }
                        })
                        .body(|body| {
                            body.rows(THING_LATEST_ROW_HEIGHT, names.len(), |mut row| {
                                let index = row.index();
                                let name = &names[index];
                                let Some(property) = info.properties.get(name) else {
                                    return;
                                };
                                let latest_value = latest.get(name);
                                let property_status = status_by_name.get(name.as_str()).copied();
                                let selected =
                                    app.things.latest_property.as_deref() == Some(name.as_str());
                                row.set_selected(selected);
                                for column in &columns {
                                    row.col(|ui| {
                                        property_cell_ui(
                                            ui,
                                            &palette,
                                            *column,
                                            name,
                                            property,
                                            latest_value,
                                            property_status,
                                            units,
                                        );
                                    });
                                }
                                let response = row.response();
                                if response.clicked() || widgets::row_clicked(&response) {
                                    if selected {
                                        clear_property = true;
                                    } else {
                                        clicked_property = Some(name.clone());
                                    }
                                }
                            });
                        });
                });
        },
    );

    if let Some(name) = clicked_property {
        app.things.latest_property = Some(name);
        app.things.latest_primary_control_id = None;
        app.things.latest_scroll_to_pane_control = false;
        ui.memory_mut(|memory| {
            memory.stop_text_input();
            memory.move_focus(egui::FocusDirection::None);
            memory.request_focus(latest_list_id);
        });
    }
    if clear_property {
        app.things.latest_property = None;
        app.things.latest_primary_control_id = None;
        app.things.latest_write_control_id = None;
        app.things.latest_scroll_to_pane_control = false;
        ui.memory_mut(|memory| {
            memory.stop_text_input();
            memory.move_focus(egui::FocusDirection::None);
            memory.request_focus(latest_list_id);
        });
    }

    let mut poll_property: Option<String> = None;
    let mut write_request: Option<(String, Value)> = None;
    let mut clear_selection = false;
    let selected_name = app
        .things
        .latest_property
        .clone()
        .filter(|name| info.properties.contains_key(name));
    let mut pane_primary_id = None;
    let mut pane_scrolled = false;

    if let Some(pane_height) = pane_height
        && let Some(selected_name) = selected_name.as_deref()
        && let Some(property) = info.properties.get(selected_name)
    {
        let (splitter_rect, splitter) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), splitter_height),
            egui::Sense::drag(),
        );
        let splitter = splitter.on_hover_text("Drag to resize; double-click to fit content");
        if splitter.hovered() || splitter.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        ui.painter().line_segment(
            [
                egui::pos2(splitter_rect.left(), splitter_rect.center().y),
                egui::pos2(splitter_rect.right(), splitter_rect.center().y),
            ],
            egui::Stroke::new(1.0, palette.border),
        );
        if splitter.double_clicked() {
            app.things.detail_pane_height = None;
            app.things.detail_pane_content = None;
        } else if splitter.dragged() {
            app.things.detail_pane_height =
                Some((pane_height - splitter.drag_delta().y).clamp(120.0, max_pane_height));
        }

        let property_label = property.title.as_deref().unwrap_or(selected_name);
        let latest_value = latest.get(selected_name);
        let property_status = status_by_name.get(selected_name).copied();
        let writable = property.ops.contains(&CodecOp::Write);
        let mut write_control_id = None;
        let mut write_button_id = None;
        let mut poll_button_id = None;
        let mut clear_button_id = None;
        let pane_width = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(pane_width, pane_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_width(pane_width);
                ui.set_max_height(pane_height);
                let pane_top = ui.cursor().min.y;
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(property_label).strong());
                    if property_label != selected_name {
                        ui.label(RichText::new(selected_name).small().color(palette.muted));
                    }
                    for op in &property.ops {
                        widgets::chip(ui, theme, codec_op_label(*op), Tone::Neutral);
                    }
                    if property.history {
                        widgets::chip(ui, theme, "history log", Tone::Info);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let clear = ui.small_button("Clear selection");
                        clear_button_id = Some(clear.id);
                        if clear.clicked() {
                            clear_selection = true;
                        }
                        let poll = ui
                            .add_enabled(ready, egui::Button::new("Poll").small())
                            .on_hover_text("Queue an immediate read of this property");
                        poll_button_id = Some(poll.id);
                        if poll.clicked() {
                            poll_property = Some(selected_name.to_string());
                        }
                    });
                });
                if let Some(description) = &property.description
                    && !description.trim().is_empty()
                {
                    ui.label(
                        RichText::new(description.trim())
                            .small()
                            .color(palette.muted),
                    );
                }
                ui.separator();
                let scroll_top = ui.cursor().min.y;
                let content_height = ui.available_height().max(60.0);
                let scroll_pane_pending = app.things.latest_scroll_to_pane_control;
                let scroll_output = egui::ScrollArea::vertical()
                    .id_salt(("thing-property-pane-scroll", &info.id, selected_name))
                    .max_height(content_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Value").size(13.5).color(palette.muted));
                            if let Some(value) = latest_value {
                                ui.label(
                                    RichText::new(display_property_value(
                                        &value.value,
                                        Some(&property.schema),
                                        Some(units),
                                    ))
                                    .strong(),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "{} / {}",
                                        model::format_datetime(value.time),
                                        value.source.label()
                                    ))
                                    .small()
                                    .color(palette.muted),
                                );
                            } else {
                                ui.label(RichText::new("No value yet").color(palette.muted));
                            }
                        });
                        ui.label(
                            RichText::new(format!(
                                "binding {} / codec {} / poll {} / {}",
                                property.binding,
                                property.codec,
                                format_poll_interval(property.poll),
                                schema_description(&property.schema, units)
                            ))
                            .small()
                            .color(palette.muted),
                        );
                        if let Some(property_status) = property_status {
                            let mut timing = Vec::new();
                            if let Some(observed) = property_status.last_observed {
                                timing.push(format!(
                                    "last observed {}",
                                    model::format_datetime(observed)
                                ));
                            }
                            if let Some(next) = property_status.next_poll {
                                timing.push(format!("next poll {}", model::format_datetime(next)));
                            }
                            if !timing.is_empty() {
                                ui.label(
                                    RichText::new(timing.join(" / "))
                                        .small()
                                        .color(palette.muted),
                                );
                            }
                            if let Some(error) = &property_status.last_error {
                                ui.label(
                                    RichText::new(format!("Last error: {error}"))
                                        .small()
                                        .color(palette.red),
                                );
                            }
                        }
                        if writable {
                            if !app.things.write_inputs.contains_key(selected_name) {
                                let initial = match latest_value {
                                    Some(value) => {
                                        SchemaInput::from_value(&property.schema, &value.value)
                                    }
                                    None => SchemaInput::from_schema(&property.schema),
                                };
                                app.things
                                    .write_inputs
                                    .insert(selected_name.to_string(), initial);
                            }
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new("Write value")
                                        .size(13.5)
                                        .strong()
                                        .color(palette.text),
                                );
                                ui.label(
                                    RichText::new(schema_description(&property.schema, units))
                                        .small()
                                        .color(palette.muted),
                                );
                            });
                            let mut write_clicked = false;
                            let mut local_error: Option<String> = None;
                            if let Some(input) = app.things.write_inputs.get_mut(selected_name) {
                                let control_id = schema_input_ui(
                                    ui,
                                    theme,
                                    &palette,
                                    &format!("thing-write-{}-{selected_name}", info.id),
                                    &property.schema,
                                    input,
                                    units,
                                );
                                write_control_id = Some(control_id);
                                ui.horizontal(|ui| {
                                    let write_button =
                                        ui.add_enabled(ready, egui::Button::new("Write").small());
                                    write_button_id = Some(write_button.id);
                                    if write_button.clicked() {
                                        write_clicked = true;
                                    }
                                });
                                if write_clicked {
                                    match input.to_value(&property.schema) {
                                        Ok(value) => {
                                            write_request =
                                                Some((selected_name.to_string(), value));
                                        }
                                        Err(error) => local_error = Some(error),
                                    }
                                }
                            }
                            if let Some(error) = local_error {
                                app.things
                                    .write_errors
                                    .insert(selected_name.to_string(), error);
                            }
                            if let Some(error) = app.things.write_errors.get(selected_name) {
                                ui.label(RichText::new(error).small().color(palette.red));
                            }
                        }
                        let scrolled_by_handoff = if scroll_pane_pending
                            && let Some(control_id) = write_control_id
                            && let Some(response) = ui.ctx().read_response(control_id)
                        {
                            ui.scroll_to_rect_animation(
                                response.rect,
                                Some(egui::Align::Center),
                                egui::style::ScrollAnimation::none(),
                            );
                            pane_scrolled = true;
                            true
                        } else {
                            false
                        };
                        if !scrolled_by_handoff {
                            widgets::scroll_focused_into_view(ui);
                        }
                    });
                if app.things.detail_pane_height.is_none() {
                    let desired = ((scroll_top - pane_top) + scroll_output.content_size.y + 8.0)
                        .clamp(120.0, max_pane_height);
                    app.things.detail_pane_content = Some((selected_name.to_string(), desired));
                }
            },
        );

        app.things.latest_write_control_id = write_control_id;
        pane_primary_id = if writable {
            write_control_id
        } else if ready {
            poll_button_id
        } else {
            clear_button_id
        };
        app.things.latest_primary_control_id = pane_primary_id;
        if writable {
            if let Some(id) = write_control_id {
                focus_ids.push(id);
            }
            if let Some(id) = write_button_id {
                focus_ids.push(id);
            }
        }
        if let Some(id) = poll_button_id {
            focus_ids.push(id);
        }
        if let Some(id) = clear_button_id {
            focus_ids.push(id);
        }
    }
    if pane_scrolled {
        app.things.latest_scroll_to_pane_control = false;
    }
    if focus_pane_after_render {
        if let Some(primary_id) = pane_primary_id {
            ui.memory_mut(|memory| {
                memory.stop_text_input();
                memory.move_focus(egui::FocusDirection::None);
                memory.request_focus(primary_id);
            });
            app.things.latest_scroll_to_pane_control = true;
        } else {
            ui.memory_mut(|memory| {
                memory.stop_text_input();
                memory.surrender_focus(latest_list_id);
                memory.move_focus(egui::FocusDirection::Next);
            });
        }
    }

    if clear_selection {
        app.things.latest_property = None;
        app.things.latest_primary_control_id = None;
        app.things.latest_write_control_id = None;
        app.things.latest_scroll_to_pane_control = false;
        ui.memory_mut(|memory| {
            memory.stop_text_input();
            memory.move_focus(egui::FocusDirection::None);
            memory.request_focus(latest_list_id);
        });
    }

    if let Some(property) = poll_property {
        app.poll_thing(&info.id, vec![property]);
    }
    if let Some((property, value)) = write_request {
        app.write_thing(&info.id, &property, value);
    }
    focus_ids
}

fn property_column_def(column: ThingPropertyColumn, width: f32) -> Column {
    Column::initial(width)
        .at_least(column.min_width())
        .clip(true)
}

#[allow(clippy::too_many_arguments)]
fn property_cell_ui(
    ui: &mut Ui,
    palette: &crate::theme::Palette,
    column: ThingPropertyColumn,
    name: &str,
    property: &hodeco_contract::api::things::ThingPropertyInfo,
    latest_value: Option<&ThingLatestValue>,
    property_status: Option<&hodeco_contract::api::things::ThingPropertyStatusRow>,
    units: &BTreeMap<String, UnitDef>,
) {
    match column {
        ThingPropertyColumn::Property => {
            let title = property.title.as_deref().unwrap_or(name);
            let full = if title != name {
                format!("{title}\n{name}")
            } else {
                title.to_string()
            };
            ui.vertical(|ui| {
                ui.add(egui::Label::new(RichText::new(title).strong()).truncate())
                    .on_hover_text(&full);
                if title != name {
                    ui.add(
                        egui::Label::new(RichText::new(name).small().color(palette.muted))
                            .truncate(),
                    )
                    .on_hover_text(&full);
                }
            });
        }
        ThingPropertyColumn::Value => {
            if let Some(value) = latest_value {
                let text =
                    display_property_value(&value.value, Some(&property.schema), Some(units));
                ui.add(egui::Label::new(text.clone()).truncate())
                    .on_hover_text(text);
            } else {
                ui.label(RichText::new("No value yet").color(palette.muted));
            }
        }
        ThingPropertyColumn::Source => {
            if let Some(value) = latest_value {
                let label = value.source.label();
                ui.add(
                    egui::Label::new(
                        RichText::new(label)
                            .color(crate::theme::source_color(Some(value.source), palette)),
                    )
                    .truncate(),
                )
                .on_hover_text(label);
            } else {
                ui.label(RichText::new("-").color(palette.muted));
            }
        }
        ThingPropertyColumn::Binding => {
            let binding = property_status
                .map(|status| status.binding.as_str())
                .unwrap_or(property.binding.as_str());
            ui.add(egui::Label::new(RichText::new(binding).small()).truncate())
                .on_hover_text(binding);
        }
        ThingPropertyColumn::Poll => {
            let poll = property_status
                .and_then(|status| status.poll)
                .or(property.poll);
            ui.label(RichText::new(format_poll_interval(poll)).small());
        }
        ThingPropertyColumn::LastObserved => {
            let observed = property_status
                .and_then(|status| status.last_observed)
                .or_else(|| latest_value.map(|value| value.time));
            let text = observed
                .map(model::format_datetime)
                .unwrap_or_else(|| "-".to_string());
            ui.add(egui::Label::new(RichText::new(&text).small()).truncate())
                .on_hover_text(text);
        }
        ThingPropertyColumn::NextPoll => {
            let text = property_status
                .and_then(|status| status.next_poll)
                .map(model::format_datetime)
                .unwrap_or_else(|| "-".to_string());
            ui.add(egui::Label::new(RichText::new(&text).small()).truncate())
                .on_hover_text(text);
        }
        ThingPropertyColumn::Error => {
            if let Some(error) = property_status.and_then(|status| status.last_error.as_deref()) {
                ui.add(
                    egui::Label::new(RichText::new(error).small().color(palette.red)).truncate(),
                )
                .on_hover_text(error);
            } else {
                ui.label(RichText::new("-").small().color(palette.muted));
            }
        }
        ThingPropertyColumn::Ops => {
            let ops: Vec<&str> = property.ops.iter().map(|op| codec_op_label(*op)).collect();
            let text = ops.join(", ");
            ui.add(egui::Label::new(RichText::new(&text).small()).truncate())
                .on_hover_text(text);
        }
    }
}

fn format_poll_interval(millis: Option<u64>) -> String {
    millis
        .map(|millis| HumanDuration::from_millis(millis).to_string())
        .unwrap_or_else(|| "manual".to_string())
}

fn metadata_tab_ui(ui: &mut Ui, theme: crate::theme::UiTheme, info: &ThingInfo) -> Vec<egui::Id> {
    let palette = palette(theme);
    if info.metadata.is_empty() {
        ui.label(RichText::new("No metadata.").color(palette.muted));
        return Vec::new();
    }
    widgets::allow_text_selection(ui);
    let count = info.metadata.len();
    ui.label(
        RichText::new(format!(
            "{count} metadata entr{}",
            if count == 1 { "y" } else { "ies" }
        ))
        .small()
        .color(palette.muted),
    );
    ui.add_space(4.0);
    let height = ui.available_height().max(120.0);
    let width = ui.available_width();
    let list_id = thing_metadata_list_focus_id(&info.id);
    let list_rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, height));
    let focus = widgets::list_focus_with_rect(ui, theme, list_id, list_rect, false, false, false);
    let list_hovered = ui.rect_contains_pointer(list_rect);
    let clicked_list = list_hovered && ui.input(|input| input.pointer.primary_clicked());
    if clicked_list {
        ui.memory_mut(|memory| memory.request_focus(list_id));
    }
    let page = ((height - 26.0).max(60.0) * 0.8).max(60.0);
    let scroll_delta = match widgets::list_nav(ui, focus.focused || clicked_list, list_hovered) {
        Some(ListNav::Up) => 36.0,
        Some(ListNav::Down) => -36.0,
        Some(ListNav::PageUp) => page,
        Some(ListNav::PageDown) => -page,
        Some(ListNav::Home) => 1.0e9,
        Some(ListNav::End) => -1.0e9,
        _ => 0.0,
    };
    let mut applied_scroll = false;
    egui::ScrollArea::horizontal()
        .id_salt("thing-metadata-horizontal")
        .max_height(height)
        .auto_shrink([false, true])
        .show_focus_scroll(ui, |ui| {
            ui.set_min_width(width);
            let table = TableBuilder::new(ui)
                .id_salt("thing-metadata-table")
                .striped(true)
                .resizable(true)
                .sense(egui::Sense::hover())
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(Column::initial(260.0).at_least(100.0).clip(true))
                .column(Column::remainder().at_least(180.0).clip(true));
            table
                .max_scroll_height((height - 26.0).max(60.0))
                .min_scrolled_height(0.0)
                .auto_shrink([false, false])
                .header(26.0, |mut header| {
                    header.col(|ui| {
                        ui.label(RichText::new("Key").strong());
                    });
                    header.col(|ui| {
                        ui.label(RichText::new("Value").strong());
                    });
                })
                .body(|body| {
                    body.rows(32.0, count, |mut row| {
                        let index = row.index();
                        let Some((key, value)) = info.metadata.get_index(index) else {
                            return;
                        };
                        row.col(|ui| {
                            if !applied_scroll && scroll_delta != 0.0 {
                                ui.scroll_with_delta(egui::vec2(0.0, scroll_delta));
                                applied_scroll = true;
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(key).monospace().color(palette.muted),
                                )
                                .truncate(),
                            )
                            .on_hover_text(key);
                        });
                        row.col(|ui| {
                            if value.is_empty() {
                                ui.label(RichText::new("(empty)").italics().color(palette.muted));
                            } else {
                                ui.add(egui::Label::new(RichText::new(value)).truncate())
                                    .on_hover_text(value);
                            }
                        });
                    });
                });
        });
    vec![list_id]
}

fn actions_tab_ui(
    app: &mut App,
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    ready: bool,
    info: &ThingInfo,
    units: &BTreeMap<String, UnitDef>,
    invoke_request: &mut Option<(String, Option<Value>)>,
) -> Vec<egui::Id> {
    let palette = palette(theme);
    if info.actions.is_empty() {
        ui.label(RichText::new("No actions.").color(palette.muted));
        return Vec::new();
    }
    let height = ui.available_height().max(120.0);
    let mut focus_ids = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt(("thing-actions-scroll", &info.id))
        .max_height(height)
        .auto_shrink([false, false])
        .show_focus_scroll(ui, |ui| {
            ui.set_min_width(ui.available_width());
            for name in ordered_capability_names(&info.action_order, &info.actions) {
                let Some(action) = info.actions.get(&name) else {
                    continue;
                };
                let title = action.title.as_deref().unwrap_or(name.as_str());
                widgets::control_group_fill(ui, title, |ui| {
                    focus_ids.extend(action_ui(
                        app,
                        ui,
                        theme,
                        ready,
                        &name,
                        action,
                        units,
                        invoke_request,
                    ));
                });
            }
        });
    focus_ids
}

struct EventFieldRow {
    field: Option<String>,
    required: bool,
    type_label: String,
    constraints: String,
}

fn event_field_type(schema: &ValueSchema) -> String {
    if !schema.enum_values.is_empty() {
        if schema.allow_custom {
            format!("{} enum or custom", schema_type_label(schema))
        } else {
            "enum".to_string()
        }
    } else {
        schema_type_label(schema)
    }
}

fn event_field_constraints(schema: &ValueSchema, units: &BTreeMap<String, UnitDef>) -> String {
    if !schema.enum_values.is_empty() {
        let values = schema
            .enum_values
            .iter()
            .take(8)
            .map(|value| enum_option_summary(schema, value))
            .collect::<Vec<_>>()
            .join(", ");
        let mut constraints = if schema.enum_values.len() > 8 {
            format!("{values}, ...")
        } else {
            values
        };
        if schema.allow_custom {
            constraints.push_str(&format!("; custom {}", schema_type_label(schema)));
        }
        return constraints;
    }
    let mut parts = Vec::new();
    if schema.kind == SchemaType::Array {
        if let Some(item) = schema.items.as_deref() {
            if !item.enum_values.is_empty() {
                let values = item
                    .enum_values
                    .iter()
                    .take(8)
                    .map(|value| enum_option_summary(item, value))
                    .collect::<Vec<_>>()
                    .join(", ");
                parts.push(values);
            }
            if let Some(unit) = &item.unit {
                parts.push(unit_display(unit, units));
            }
            if let Some(range) = schema_range_label(item) {
                parts.push(range);
            }
            if let Some(precision) = item.precision {
                parts.push(format!("precision {precision}"));
            }
        }
        match (schema.min_items, schema.max_items) {
            (Some(min), Some(max)) => parts.push(format!("{min}..{max} items")),
            (Some(min), None) => parts.push(format!("at least {min} items")),
            (None, Some(max)) => parts.push(format!("at most {max} items")),
            (None, None) => {}
        }
    } else {
        if let Some(unit) = &schema.unit {
            parts.push(unit_display(unit, units));
        }
        if let Some(range) = schema_range_label(schema) {
            parts.push(range);
        }
        if let Some(precision) = schema.precision {
            parts.push(format!("precision {precision}"));
        }
    }
    if parts.is_empty() {
        "-".to_string()
    } else {
        parts.join(" · ")
    }
}

fn event_data_rows(schema: &ValueSchema, units: &BTreeMap<String, UnitDef>) -> Vec<EventFieldRow> {
    if schema.kind == SchemaType::Object && !schema.properties.is_empty() {
        return schema
            .properties
            .iter()
            .map(|(name, field)| EventFieldRow {
                field: Some(name.clone()),
                required: schema.required.contains(name),
                type_label: event_field_type(field),
                constraints: event_field_constraints(field, units),
            })
            .collect();
    }
    vec![EventFieldRow {
        field: None,
        required: false,
        type_label: event_field_type(schema),
        constraints: event_field_constraints(schema, units),
    }]
}

fn event_table_cell(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            add(ui);
        },
    );
}

fn event_field_cell(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 18.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.set_max_width(width);
            add(ui);
        },
    );
}

fn events_tab_ui(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    info: &ThingInfo,
    units: &BTreeMap<String, UnitDef>,
) {
    let palette = palette(theme);
    if info.events.is_empty() {
        ui.label(RichText::new("No events.").color(palette.muted));
        return;
    }
    let height = ui.available_height().max(120.0);
    egui::ScrollArea::vertical()
        .id_salt(("thing-events-def-scroll", &info.id))
        .max_height(height)
        .auto_shrink([false, false])
        .show_focus_scroll(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let available = ui.available_width();
            let gap = 8.0;
            let event_width = (available * 0.23).clamp(150.0, 230.0);
            let binding_width = 80.0;
            let codec_width = 128.0;
            let fields_width =
                (available - event_width - binding_width - codec_width - gap * 3.0).max(200.0);
            let field_width = 92.0;
            let type_width = 82.0;
            let constraints_width =
                (fields_width - field_width - type_width - gap * 2.0).max(120.0);
            ui.spacing_mut().item_spacing.x = gap;
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.horizontal_top(|ui| {
                event_table_cell(ui, event_width, |ui| {
                    ui.label(RichText::new("Event").strong());
                });
                event_table_cell(ui, binding_width, |ui| {
                    ui.label(RichText::new("Binding").strong());
                });
                event_table_cell(ui, codec_width, |ui| {
                    ui.label(RichText::new("Codec").strong());
                });
                event_table_cell(ui, fields_width, |ui| {
                    ui.horizontal(|ui| {
                        event_field_cell(ui, field_width, |ui| {
                            ui.label(RichText::new("Field").strong());
                        });
                        event_field_cell(ui, type_width, |ui| {
                            ui.label(RichText::new("Type").strong());
                        });
                        event_field_cell(ui, constraints_width, |ui| {
                            ui.label(RichText::new("Constraints").strong());
                        });
                    });
                });
            });
            ui.add_space(2.0);
            ui.separator();
            for (event_index, name) in ordered_capability_names(&info.event_order, &info.events)
                .into_iter()
                .enumerate()
            {
                let Some(event) = info.events.get(&name) else {
                    continue;
                };
                if event_index > 0 {
                    ui.add_space(4.0);
                }
                let title = event.title.as_deref().unwrap_or(name.as_str());
                let fields = event
                    .data
                    .as_ref()
                    .map(|data| event_data_rows(data, units))
                    .unwrap_or_default();
                ui.horizontal_top(|ui| {
                    event_table_cell(ui, event_width, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(title).strong());
                            if title != name {
                                ui.label(RichText::new(&name).small().color(palette.muted));
                            }
                        });
                        if let Some(description) = event
                            .description
                            .as_deref()
                            .map(str::trim)
                            .filter(|description| !description.is_empty())
                        {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(description).small().color(palette.muted),
                                )
                                .truncate(),
                            )
                            .on_hover_text(description);
                        }
                    });
                    event_table_cell(ui, binding_width, |ui| {
                        ui.add(egui::Label::new(RichText::new(&event.binding).small()).truncate())
                            .on_hover_text(&event.binding);
                    });
                    event_table_cell(ui, codec_width, |ui| {
                        ui.add(egui::Label::new(RichText::new(&event.codec).small()).truncate())
                            .on_hover_text(&event.codec);
                    });
                    event_table_cell(ui, fields_width, |ui| {
                        for (field_index, field_row) in fields.iter().enumerate() {
                            if field_index > 0 {
                                ui.add_space(2.0);
                            }
                            ui.horizontal(|ui| {
                                event_field_cell(ui, field_width, |ui| {
                                    let text = match &field_row.field {
                                        Some(name) if field_row.required => format!("{name} *"),
                                        Some(name) => name.clone(),
                                        None => "value".to_string(),
                                    };
                                    ui.label(RichText::new(&text).strong().size(13.0));
                                });
                                event_field_cell(ui, type_width, |ui| {
                                    ui.label(RichText::new(&field_row.type_label).small());
                                });
                                event_field_cell(ui, constraints_width, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&field_row.constraints).small(),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&field_row.constraints);
                                });
                            });
                        }
                    });
                });
            }
        });
}

fn thing_latest_toolbar(
    app: &mut App,
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    info: &ThingInfo,
    latest: &BTreeMap<String, ThingLatestValue>,
) -> ThingLatestToolbarFocus {
    let mut focus_ids = Vec::new();
    let mut back_id = None;
    let has_writable = info
        .properties
        .values()
        .any(|property| property.ops.contains(&CodecOp::Write));
    let has_readable = info
        .properties
        .values()
        .any(|property| property.ops.contains(&CodecOp::Read));
    let has_history = info.properties.values().any(|property| property.history);
    let has_missing = info
        .properties
        .keys()
        .any(|name| !latest.contains_key(name));
    ui.horizontal_wrapped(|ui| {
        ui.label("Filter");
        for filter in ThingLatestFilter::ALL {
            let selected = app.things.latest_filter == filter;
            let enabled = selected
                || match filter {
                    ThingLatestFilter::All => true,
                    ThingLatestFilter::Writable => has_writable,
                    ThingLatestFilter::Readable => has_readable,
                    ThingLatestFilter::History => has_history,
                    ThingLatestFilter::Missing => has_missing,
                };
            let response =
                widgets::filter_chip_response(ui, theme, selected, enabled, filter.label());
            if selected || enabled {
                focus_ids.push(response.id);
            }
            if response.clicked() {
                app.things.latest_filter = filter;
            }
        }
        ui.add_space(8.0);
        ui.label("Search");
        let response = ui.add(
            egui::TextEdit::singleline(&mut app.things.latest_search)
                .hint_text("property key or title")
                .desired_width(170.0),
        );
        focus_ids.push(response.id);
        ui.add_space(8.0);
        ui.label("Source");
        let current_source = app.things.latest_source;
        let mut source = current_source;
        let source_response = egui::ComboBox::from_id_salt("thing-latest-source")
            .selected_text(source.map(StateSource::label).unwrap_or("Any"))
            .show_ui(ui, |ui| {
                if ui.selectable_label(source.is_none(), "Any").clicked() {
                    source = None;
                }
                for candidate in StateSource::ALL {
                    if ui
                        .selectable_label(source == Some(candidate), candidate.label())
                        .clicked()
                    {
                        source = Some(candidate);
                    }
                }
            });
        back_id = Some(source_response.response.id);
        if let Some(id) = back_id {
            focus_ids.push(id);
        }
        if source != current_source {
            app.things.latest_source = source;
        }
    });
    ThingLatestToolbarFocus { focus_ids, back_id }
}

#[allow(clippy::too_many_arguments)]
fn action_ui(
    app: &mut App,
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    ready: bool,
    name: &str,
    action: &ThingActionInfo,
    units: &BTreeMap<String, UnitDef>,
    invoke_request: &mut Option<(String, Option<Value>)>,
) -> Vec<egui::Id> {
    let palette = palette(theme);
    let pending = app.things.action_pending.as_deref() == Some(name);
    let mut focus_ids = Vec::new();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(name).small().color(palette.muted));
        ui.label(
            RichText::new(format!(
                "binding {} · codec {}",
                action.binding, action.codec
            ))
            .small()
            .color(palette.muted),
        );
        if pending {
            ui.spinner();
        }
    });
    if let Some(description) = &action.description
        && !description.trim().is_empty()
    {
        ui.label(RichText::new(description).small().color(palette.muted));
    }

    let mut local_error: Option<String> = None;
    let mut parsed_input: Option<Option<Value>> = None;
    if let Some(schema) = &action.input {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Input").size(13.5).color(palette.muted));
            ui.label(
                RichText::new(schema_description(schema, units))
                    .small()
                    .color(palette.muted),
            );
        });
        if !app.things.action_inputs.contains_key(name) {
            app.things
                .action_inputs
                .insert(name.to_string(), SchemaInput::from_schema(schema));
        }
        if let Some(input) = app.things.action_inputs.get_mut(name) {
            let control_id = schema_input_ui(
                ui,
                theme,
                &palette,
                &format!("thing-action-{name}"),
                schema,
                input,
                units,
            );
            focus_ids.push(control_id);
            let invoke = ui.add_enabled(ready && !pending, egui::Button::new("Invoke").small());
            if ready && !pending {
                focus_ids.push(invoke.id);
            }
            if invoke.clicked() {
                match input.to_value(schema) {
                    Ok(value) => parsed_input = Some(Some(value)),
                    Err(error) => local_error = Some(error),
                }
            }
        }
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Takes no input.")
                    .small()
                    .color(palette.muted),
            );
            let response = ui.add_enabled(ready && !pending, egui::Button::new("Invoke").small());
            if ready && !pending {
                focus_ids.push(response.id);
            }
            if response.clicked() {
                parsed_input = Some(None);
            }
        });
    }
    if let Some(input) = parsed_input {
        app.things.action_errors.remove(name);
        *invoke_request = Some((name.to_string(), input));
    }
    if let Some(error) = local_error {
        app.things.action_errors.insert(name.to_string(), error);
    }
    if let Some(error) = app.things.action_errors.get(name) {
        ui.label(RichText::new(error).small().color(palette.red));
    }
    focus_ids
}

// ---------------------------------------------------------------------------
// Raw JSON editor
// ---------------------------------------------------------------------------

fn codec_catalog_choices(
    catalog: Option<&ThingsCatalogResult>,
    kind: CodecKind,
) -> Vec<(String, String)> {
    let mut choices = Vec::new();
    if let Some(catalog) = catalog {
        for protocol in &catalog.protocols {
            for codec in &protocol.codecs {
                if codec.kind == kind {
                    choices.push((codec.id.clone(), codec.title.clone()));
                }
            }
        }
    }
    choices
}

fn unique_map_key(existing: impl Iterator<Item = String>, prefix: &str) -> String {
    let existing: BTreeSet<String> = existing.collect();
    for index in 1.. {
        let key = format!("{prefix}-{index}");
        if !existing.contains(&key) {
            return key;
        }
    }
    format!("{prefix}-1")
}

fn sanitize_capability_key(base: &str, fallback: &str) -> String {
    let mut key = String::new();
    for character in base.chars() {
        if character.is_ascii_alphanumeric() {
            key.push(character.to_ascii_lowercase());
        } else if !key.is_empty() && !key.ends_with('_') {
            key.push('_');
        }
    }
    let mut key = key.trim_matches('_').to_string();
    if key.is_empty() {
        key = fallback.to_string();
    }
    if !key
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_lowercase())
    {
        key = format!("{fallback}_{key}");
    }
    key.truncate(THING_CAPABILITY_KEY_MAX_LEN);
    key
}

fn unique_capability_key(base: &str, existing: impl Iterator<Item = String>) -> String {
    let base = if hodeco_contract::domain::is_valid_capability_key(base) {
        let mut base = base.to_string();
        base.truncate(THING_CAPABILITY_KEY_MAX_LEN);
        base
    } else {
        sanitize_capability_key(base, "property")
    };
    let existing: BTreeSet<String> = existing.collect();
    if !existing.contains(&base) {
        return base;
    }
    for index in 2.. {
        let suffix = format!("_{index}");
        let max_stem = THING_CAPABILITY_KEY_MAX_LEN.saturating_sub(suffix.len());
        let stem = base[..base.len().min(max_stem)].trim_end_matches('_');
        let candidate = format!("{stem}{suffix}");
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

fn draft_capability_keys(draft: &ThingDefinition) -> BTreeSet<String> {
    draft
        .properties
        .keys()
        .chain(draft.actions.keys())
        .chain(draft.events.keys())
        .cloned()
        .collect()
}

fn network_choices(networks: Option<&NetworksListResult>) -> Vec<(String, String)> {
    let Some(networks) = networks else {
        return Vec::new();
    };
    networks
        .networks
        .iter()
        .map(|row| {
            let protocol = networks
                .services
                .get(row.service)
                .map(|service| service.protocol);
            let kind = match protocol {
                Some(1) => "Z-Wave",
                Some(2) => "ZigBee",
                _ => "network",
            };
            (row.id.clone(), format!("{} ({kind})", row.id))
        })
        .collect()
}

fn paint_down_triangle(ui: &mut Ui, rect: egui::Rect, color: egui::Color32) {
    let center = rect.center();
    let points = vec![
        center + egui::vec2(-4.0, -2.0),
        center + egui::vec2(4.0, -2.0),
        center + egui::vec2(0.0, 3.5),
    ];
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
}

fn location_editor(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    options: &[LocationOption],
    location_text: &mut String,
) {
    let colors = palette(theme);
    let border = ui.visuals().widgets.inactive.bg_stroke;
    let editable_bg = ui.visuals().extreme_bg_color;
    let hover_bg = ui.visuals().widgets.hovered.bg_fill;
    let width = 420.0;
    let control = egui::Frame::new()
        .fill(editable_bg)
        .stroke(border)
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.horizontal(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(location_text)
                        .frame(egui::Frame::NONE)
                        .hint_text("Choose or enter location")
                        .char_limit(THING_LOCATION_MAX_LEN)
                        .desired_width(width - 42.0),
                );
                widgets::scroll_on_focus(&response);
                let (arrow_rect, arrow_response) = ui.allocate_exact_size(
                    egui::vec2(24.0, ui.spacing().interact_size.y),
                    egui::Sense::click(),
                );
                let arrow_response = arrow_response.on_hover_cursor(egui::CursorIcon::PointingHand);
                if ui.rect_contains_pointer(arrow_rect) {
                    ui.painter().rect_filled(arrow_rect, 2.0, hover_bg);
                }
                paint_down_triangle(ui, arrow_rect, colors.muted);
                arrow_response
            })
            .inner
        });
    let arrow_response = control.inner;
    let popup_id = arrow_response.id.with("popup");
    let was_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    egui::Popup::menu(&arrow_response).width(width).show(|ui| {
        ui.set_min_width(width - 16.0);
        ui.set_max_width(width - 16.0);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        let list = egui::ScrollArea::vertical()
            .max_height(widgets::LIST_MAX_HEIGHT)
            .min_scrolled_height(widgets::LIST_MAX_HEIGHT)
            .auto_shrink([false, false]);
        let list = if was_open {
            list
        } else {
            list.vertical_scroll_offset(0.0)
        };
        list.show_focus_scroll(ui, |ui| {
            if options.is_empty() {
                ui.label(
                    RichText::new("No existing locations yet — type to create one.")
                        .small()
                        .color(colors.muted),
                );
            } else {
                for option in options {
                    let selected = location_text.trim().eq_ignore_ascii_case(&option.label);
                    let text = if option.count > 0 {
                        format!("{} ({})", option.label, option.count)
                    } else {
                        option.label.clone()
                    };
                    if ui.selectable_label(selected, text).clicked() {
                        *location_text = option.label.clone();
                        egui::Popup::close_id(ui.ctx(), popup_id);
                    }
                }
            }
        });
    });
}

fn scopes_editor(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    shared_options: &[ScopeOption],
    scopes: &mut Vec<String>,
    search: &mut String,
    picker_was_open: &mut bool,
) {
    let colors = palette(theme);
    let mut options = shared_options.to_vec();
    for scope in scopes.iter() {
        let scope = scope.trim();
        if scope.is_empty() {
            continue;
        }
        let key = scope.to_lowercase();
        if !options.iter().any(|option| option.key == key) {
            options.push(ScopeOption {
                key,
                label: scope.to_string(),
                count: 0,
            });
        }
    }
    options.sort_by_key(|option| option.label.to_lowercase());

    ui.set_width(420.0);
    ui.horizontal(|ui| {
        let popup_id = ui
            .make_persistent_id(egui::IdSalt::new("thing-scope-picker"))
            .with("popup");
        let was_open = *picker_was_open;
        let search_before = search.clone();
        egui::ComboBox::from_id_salt("thing-scope-picker")
            .selected_text("Add scope…")
            .width(180.0)
            .height(360.0)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                ui.set_min_width(300.0);
                ui.set_max_width(340.0);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                let search_response = ui.add(
                    egui::TextEdit::singleline(search)
                        .hint_text("Search or create…")
                        .char_limit(THING_SCOPE_MAX_LEN)
                        .desired_width(ui.available_width()),
                );
                if !was_open {
                    search_response.request_focus();
                }
                ui.separator();

                let query = search.trim().to_string();
                let needle = query.to_lowercase();
                let exact = options
                    .iter()
                    .any(|option| option.label.to_lowercase() == needle);
                let row_height = ui.spacing().interact_size.y;
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), row_height),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if !query.is_empty() && !exact {
                            let error = if query.chars().count() > THING_SCOPE_MAX_LEN {
                                Some("Scope is too long.")
                            } else if !is_valid_thing_scope(&query) {
                                Some("Use lowercase letters, digits, '_' or '-'.")
                            } else if scopes.len() >= THING_SCOPE_MAX_COUNT {
                                Some("Maximum number of scopes reached.")
                            } else {
                                None
                            };
                            if let Some(error) = error {
                                ui.label(RichText::new(error).small().color(colors.red));
                            } else if ui.button(format!("Create \"{query}\"")).clicked() {
                                scopes.push(query.clone());
                                search.clear();
                            }
                        } else if query.is_empty() {
                            ui.label(
                                RichText::new("Type to search or create…")
                                    .small()
                                    .color(colors.muted),
                            );
                        }
                    },
                );

                let search_changed = *search != search_before;
                let needle = search.trim().to_lowercase();
                let visible: Vec<&ScopeOption> = options
                    .iter()
                    .filter(|option| {
                        needle.is_empty() || option.label.to_lowercase().contains(&needle)
                    })
                    .collect();
                let list = egui::ScrollArea::vertical()
                    .max_height(widgets::LIST_MAX_HEIGHT)
                    .min_scrolled_height(widgets::LIST_MAX_HEIGHT)
                    .auto_shrink([false, false]);
                let list = if !was_open || search_changed {
                    list.vertical_scroll_offset(0.0)
                } else {
                    list
                };
                list.show_focus_scroll(ui, |ui| {
                    if visible.is_empty() {
                        ui.label(
                            RichText::new(if options.is_empty() {
                                "No scopes yet."
                            } else {
                                "No scopes match."
                            })
                            .color(colors.muted),
                        );
                    } else {
                        for option in visible {
                            let mut checked = scopes
                                .iter()
                                .any(|scope| scope.trim().eq_ignore_ascii_case(&option.label));
                            let text = if option.count > 0 {
                                format!("{} ({})", option.label, option.count)
                            } else {
                                option.label.clone()
                            };
                            if ui.checkbox(&mut checked, text).changed() {
                                if checked {
                                    if !scopes.iter().any(|scope| {
                                        scope.trim().eq_ignore_ascii_case(&option.label)
                                    }) {
                                        scopes.push(option.label.clone());
                                    }
                                } else {
                                    scopes.retain(|scope| {
                                        !scope.trim().eq_ignore_ascii_case(&option.label)
                                    });
                                }
                            }
                        }
                    }
                });
            });
        let is_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
        if was_open && !is_open {
            search.clear();
        }
        *picker_was_open = is_open;
    });

    let mut scopes_sorted: Vec<String> = scopes
        .iter()
        .map(|scope| scope.trim().to_string())
        .filter(|scope| !scope.is_empty())
        .collect();
    if scopes_sorted.is_empty() {
        ui.label(RichText::new("No scopes.").small().color(colors.muted));
    } else {
        scopes_sorted.sort_by_key(|scope| scope.to_lowercase());
        let mut remove = None;
        egui::Frame::new()
            .fill(colors.panel)
            .stroke(egui::Stroke::new(1.0, colors.border))
            .corner_radius(4)
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.set_min_width(400.0);
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .auto_shrink([false, true])
                    .show_focus_scroll(ui, |ui| {
                        for scope in &scopes_sorted {
                            ui.horizontal(|ui| {
                                ui.label(scope);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Remove").clicked() {
                                            remove = Some(scope.clone());
                                        }
                                    },
                                );
                            });
                        }
                    });
            });
        if let Some(scope) = remove {
            scopes.retain(|candidate| !candidate.trim().eq_ignore_ascii_case(&scope));
        }
    }
}

fn param_fallback_value(def: &ParamDef) -> Option<Value> {
    if let Some(first) = def.enum_values.first() {
        return Some(first.clone());
    }
    match def.kind {
        ParamType::Bool => Some(Value::Bool(false)),
        ParamType::Int => Some(Value::from(
            def.min.as_ref().and_then(Value::as_i64).unwrap_or(0),
        )),
        ParamType::Uint => Some(Value::from(
            def.min.as_ref().and_then(Value::as_u64).unwrap_or(0),
        )),
        ParamType::String | ParamType::FileMode => Some(Value::String(String::new())),
        _ => None,
    }
}

fn reset_params_for_codec(params: &mut BTreeMap<String, Value>, def: Option<&CodecDef>) {
    params.clear();
    if let Some(def) = def {
        for param in &def.params {
            if param.required
                && let Some(value) = param
                    .default
                    .clone()
                    .or_else(|| param_fallback_value(param))
            {
                params.insert(param.name.clone(), value);
            }
        }
    }
}

fn apply_param_edit(
    params: &mut BTreeMap<String, Value>,
    def: &ParamDef,
    value: Option<Value>,
    previous_params: &BTreeMap<String, Value>,
) {
    let Some(value) = value else {
        params.remove(&def.name);
        return;
    };
    let previous_raw = previous_params.get(&def.name).cloned();
    let previous_effective = previous_raw
        .clone()
        .or_else(|| def.default.clone())
        .or_else(|| param_fallback_value(def));
    if previous_raw.is_none()
        && (previous_effective.as_ref() == Some(&value) || def.default.as_ref() == Some(&value))
    {
        params.remove(&def.name);
        return;
    }
    params.insert(def.name.clone(), value);
}

fn param_editor_row(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    id_prefix: &str,
    def: &ParamDef,
    params: &mut BTreeMap<String, Value>,
    previous_params: &BTreeMap<String, Value>,
) {
    let colors = palette(theme);
    if def.required
        && !params.contains_key(&def.name)
        && let Some(fallback) = def.default.clone().or_else(|| param_fallback_value(def))
    {
        params.insert(def.name.clone(), fallback);
    }
    let previous_raw = previous_params.get(&def.name).cloned();
    let previous_effective = previous_raw
        .clone()
        .or_else(|| def.default.clone())
        .or_else(|| param_fallback_value(def));
    let current = params
        .get(&def.name)
        .cloned()
        .or_else(|| def.default.clone())
        .or_else(|| param_fallback_value(def));
    let label = if def.required {
        format!("{} *", def.name)
    } else {
        def.name.clone()
    };
    let mut changed = false;
    let mut new_value = current.clone();
    ui.horizontal(|ui| {
        widgets::field_label(ui, theme, &label);
        if !def.enum_values.is_empty() {
            let mut selected = current.clone();
            let previous_selected = previous_effective.clone();
            changed = fields::with_reset(
                ui,
                theme,
                &mut selected,
                Some(&previous_selected),
                |value| {
                    value
                        .as_ref()
                        .map(|value| crate::ui::params::enum_label(def, value))
                        .unwrap_or_else(|| "(not set)".to_string())
                },
                |ui, selected| {
                    let selected_text = selected
                        .as_ref()
                        .map(|value| crate::ui::params::enum_label(def, value))
                        .unwrap_or_else(|| "Select…".to_string());
                    egui::ComboBox::from_id_salt(("thing-param-enum", id_prefix, &def.name))
                        .selected_text(selected_text)
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for option in &def.enum_values {
                                let text = crate::ui::params::enum_label(def, option);
                                if ui
                                    .selectable_label(selected.as_ref() == Some(option), text)
                                    .clicked()
                                {
                                    *selected = Some(option.clone());
                                }
                            }
                        });
                    if def.allow_custom {
                        match def.kind {
                            ParamType::Uint => {
                                let minimum = def.min.as_ref().and_then(Value::as_u64).unwrap_or(0);
                                let maximum =
                                    def.max.as_ref().and_then(Value::as_u64).unwrap_or(u64::MAX);
                                let mut custom = selected
                                    .as_ref()
                                    .and_then(Value::as_u64)
                                    .unwrap_or(minimum)
                                    .clamp(minimum, maximum);
                                let response = ui.add(
                                    egui::DragValue::new(&mut custom)
                                        .range(minimum..=maximum)
                                        .speed(1.0),
                                );
                                widgets::record_auto_focus_response(ui, &response);
                                widgets::scroll_on_focus(&response);
                                if response.changed() {
                                    *selected = Some(Value::from(custom));
                                }
                            }
                            ParamType::Int => {
                                let minimum =
                                    def.min.as_ref().and_then(Value::as_i64).unwrap_or(i64::MIN);
                                let maximum =
                                    def.max.as_ref().and_then(Value::as_i64).unwrap_or(i64::MAX);
                                let mut custom = selected
                                    .as_ref()
                                    .and_then(Value::as_i64)
                                    .unwrap_or(minimum)
                                    .clamp(minimum, maximum);
                                let response = ui.add(
                                    egui::DragValue::new(&mut custom)
                                        .range(minimum..=maximum)
                                        .speed(1.0),
                                );
                                widgets::record_auto_focus_response(ui, &response);
                                widgets::scroll_on_focus(&response);
                                if response.changed() {
                                    *selected = Some(Value::from(custom));
                                }
                            }
                            ParamType::String => {
                                let mut custom = selected
                                    .as_ref()
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut custom)
                                        .hint_text("custom")
                                        .desired_width(120.0),
                                );
                                widgets::record_auto_focus_response(ui, &response);
                                widgets::scroll_on_focus(&response);
                                if response.changed() {
                                    *selected = Some(Value::String(custom));
                                }
                            }
                            _ => {}
                        }
                    }
                },
            );
            new_value = selected;
        } else {
            match def.kind {
                ParamType::Bool => {
                    let mut value = current.as_ref().and_then(Value::as_bool).unwrap_or(false);
                    let previous = previous_effective
                        .as_ref()
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    changed =
                        fields::checkbox_with_hover(ui, theme, &mut value, "", previous, None);
                    new_value = Some(Value::Bool(value));
                }
                ParamType::Uint => {
                    let minimum = def.min.as_ref().and_then(Value::as_u64).unwrap_or(0);
                    let maximum = def.max.as_ref().and_then(Value::as_u64).unwrap_or(u64::MAX);
                    let mut value = current
                        .as_ref()
                        .and_then(Value::as_u64)
                        .unwrap_or(minimum)
                        .clamp(minimum, maximum);
                    let previous = previous_effective
                        .as_ref()
                        .and_then(Value::as_u64)
                        .unwrap_or(value);
                    changed =
                        fields::drag_u64(ui, theme, &mut value, previous, minimum..=maximum, 1.0);
                    new_value = Some(Value::from(value));
                }
                ParamType::Int => {
                    let minimum = def.min.as_ref().and_then(Value::as_i64).unwrap_or(i64::MIN);
                    let maximum = def.max.as_ref().and_then(Value::as_i64).unwrap_or(i64::MAX);
                    let mut value = current
                        .as_ref()
                        .and_then(Value::as_i64)
                        .unwrap_or(minimum)
                        .clamp(minimum, maximum);
                    let previous = previous_effective
                        .as_ref()
                        .and_then(Value::as_i64)
                        .unwrap_or(value);
                    changed =
                        fields::drag_i64(ui, theme, &mut value, previous, minimum..=maximum, 1.0);
                    new_value = Some(Value::from(value));
                }
                ParamType::String | ParamType::FileMode => {
                    let mut value = current
                        .as_ref()
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let previous = previous_effective
                        .as_ref()
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    changed = fields::text(ui, theme, &mut value, &previous, "", 260.0);
                    new_value = Some(Value::String(value));
                }
                _ => {
                    ui.label(
                        RichText::new("This parameter type is editable from the JSON editor.")
                            .small()
                            .color(colors.muted),
                    );
                }
            }
        }
    });
    if changed {
        apply_param_edit(params, def, new_value, previous_params);
    }
    let mut notes = Vec::new();
    if let Some(description) = &def.description
        && !description.trim().is_empty()
    {
        notes.push(description.clone());
    }
    if !def.required
        && let Some(default) = &def.default
    {
        notes.push(format!(
            "Default: {}.",
            crate::ui::params::enum_label(def, default)
        ));
    }
    if !notes.is_empty() {
        ui.label(RichText::new(notes.join(" ")).small().color(colors.muted));
    }
    ui.add_space(2.0);
}

fn configuration_value_range(params: &BTreeMap<String, Value>) -> (i64, i64) {
    let size = params
        .get("size")
        .and_then(Value::as_u64)
        .filter(|size| matches!(size, 1 | 2 | 4))
        .unwrap_or(1) as u32;
    let signed = params
        .get("signed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let bits = size * 8;
    if signed {
        let bound = 1i64 << (bits - 1);
        (-bound, bound - 1)
    } else {
        (0, (1i64 << bits) - 1)
    }
}

fn parse_configuration_options(value: &Value) -> Option<BTreeMap<i64, String>> {
    let object = value.as_object()?;
    let mut options = BTreeMap::new();
    for (key, label) in object {
        let key = key.parse::<i64>().ok()?;
        let label = label.as_str()?;
        options.insert(key, label.to_string());
    }
    Some(options)
}

fn configuration_options_value(options: &BTreeMap<i64, String>) -> Value {
    let mut object = serde_json::Map::new();
    for (key, label) in options {
        object.insert(key.to_string(), Value::String(label.clone()));
    }
    Value::Object(object)
}

fn format_configuration_options(options: &Option<BTreeMap<i64, String>>) -> String {
    match options {
        None => "Integer".to_string(),
        Some(options) if options.is_empty() => "Enum options (no values)".to_string(),
        Some(options) => configuration_options_value(options).to_string(),
    }
}

fn next_configuration_option_key(existing: &BTreeSet<i64>, min: i64, max: i64) -> Option<i64> {
    if existing.is_empty() {
        return Some(0.clamp(min, max));
    }
    if let Some(max_key) = existing.iter().next_back().copied()
        && let Some(candidate) = max_key.checked_add(1)
        && candidate >= min
        && candidate <= max
        && !existing.contains(&candidate)
    {
        return Some(candidate);
    }
    let mut key = min;
    loop {
        if !existing.contains(&key) {
            return Some(key);
        }
        if key == max {
            return None;
        }
        key = key.checked_add(1)?;
    }
}

fn configuration_enum_hint(editor: &ThingEditor, property: &ThingPropertyDefinition) -> bool {
    if property.codec != "configuration" {
        return false;
    }
    let Some(parameter) = property
        .params
        .get("parameter")
        .and_then(Value::as_u64)
        .and_then(|value| u16::try_from(value).ok())
    else {
        return false;
    };
    let Some(probe) = editor.node_probe.as_ref() else {
        return false;
    };
    let binding_matches = editor
        .draft
        .as_ref()
        .and_then(|draft| draft.bindings.get(&property.binding))
        .is_some_and(|binding| probe.matches_binding(&property.binding, binding));
    binding_matches
        && probe
            .config_parameters
            .get(&parameter)
            .is_some_and(|info| info.is_enum())
}

fn configuration_options_editor(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    id_prefix: &str,
    params: &mut BTreeMap<String, Value>,
    previous_params: &BTreeMap<String, Value>,
    enum_hint: bool,
) {
    let colors = palette(theme);
    let (min, max) = configuration_value_range(params);
    let previous_options = previous_params
        .get("options")
        .and_then(parse_configuration_options);
    let raw_options = params.get("options");
    let invalid_options =
        raw_options.is_some_and(|value| parse_configuration_options(value).is_none());
    let mut options =
        raw_options.map(|value| parse_configuration_options(value).unwrap_or_default());
    let previous_snapshot = previous_options.clone();
    let mut changed = false;
    ui.horizontal(|ui| {
        widgets::field_label(ui, theme, "Value type");
        changed |= fields::with_reset(
            ui,
            theme,
            &mut options,
            Some(&previous_snapshot),
            format_configuration_options,
            |ui, options| {
                let mode = options.is_some();
                let mut next_mode = mode;
                egui::ComboBox::from_id_salt(("thing-config-value-type", id_prefix))
                    .selected_text(if mode { "Enum options" } else { "Integer" })
                    .width(140.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut next_mode, false, "Integer");
                        ui.selectable_value(&mut next_mode, true, "Enum options");
                    });
                if next_mode != mode {
                    *options = if next_mode {
                        let key =
                            next_configuration_option_key(&BTreeSet::new(), min, max).unwrap_or(0);
                        Some(BTreeMap::from([(key, format!("Option {key}"))]))
                    } else {
                        None
                    };
                }
            },
        );
    });
    let before_rows = options.clone();
    if let Some(mut map) = options.take() {
        if invalid_options {
            ui.label(
                RichText::new("Options must be a JSON object mapping integer values to labels.")
                    .small()
                    .color(colors.red),
            );
        }
        if map.is_empty() {
            ui.label(
                RichText::new("No options yet. Add at least one value.")
                    .small()
                    .color(colors.muted),
            );
        }
        let mut rows: Vec<(i64, String)> = map
            .iter()
            .map(|(key, label)| (*key, label.clone()))
            .collect();
        let mut keys: BTreeSet<i64> = rows.iter().map(|(key, _)| *key).collect();
        let previous_map = previous_options.as_ref();
        let mut duplicate = false;
        let mut remove_last = false;
        let mut index = 0;
        while index < rows.len() {
            let original_key = rows[index].0;
            let mut key = original_key;
            let mut label = rows[index].1.clone();
            let previous_key = original_key;
            let previous_label = previous_map
                .and_then(|previous| previous.get(&original_key))
                .map(String::as_str);
            let mut remove_row = false;
            ui.horizontal(|ui| {
                widgets::field_label(ui, theme, "Value");
                let key_changed = fields::drag_i64(
                    ui,
                    theme,
                    &mut key,
                    previous_key,
                    min.min(original_key)..=max.max(original_key),
                    1.0,
                );
                if key_changed && key != original_key {
                    if keys.contains(&key) {
                        duplicate = true;
                        key = original_key;
                    } else {
                        keys.remove(&original_key);
                        keys.insert(key);
                        rows[index].0 = key;
                    }
                }
                widgets::field_label(ui, theme, "Label");
                fields::text_opt(ui, theme, &mut label, previous_label, "Label", 180.0);
                rows[index].1 = label;
                if ui.small_button("Remove").clicked() {
                    remove_row = true;
                }
            });
            if remove_row {
                rows.remove(index);
                keys.remove(&original_key);
                if rows.is_empty() {
                    remove_last = true;
                }
                continue;
            }
            index += 1;
        }
        if duplicate {
            ui.label(
                RichText::new("Option values must be unique.")
                    .small()
                    .color(colors.red),
            );
        }
        if let Some(next) = next_configuration_option_key(&keys, min, max) {
            if ui.button("Add option").clicked() {
                let label = format!("Option {next}");
                rows.push((next, label));
                keys.insert(next);
            }
        } else {
            ui.add_enabled(false, egui::Button::new("Add option"))
                .on_disabled_hover_text("All values in the configured range are listed.");
        }
        if !remove_last {
            map.clear();
            map.extend(rows);
            options = Some(map);
        }
    }
    if options != before_rows {
        changed = true;
    }
    if changed {
        match &options {
            Some(options) => {
                params.insert("options".to_string(), configuration_options_value(options));
            }
            None => {
                params.remove("options");
            }
        }
    }
    if enum_hint && !params.contains_key("options") {
        ui.label(
            RichText::new(
                "Node info reports this configuration parameter as enumerated. Choose Enum options and enter the option labels from the device documentation.",
            )
            .small()
            .color(colors.amber),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn codec_params_ui(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    catalog: Option<&ThingsCatalogResult>,
    codec_id: &str,
    kind: CodecKind,
    id_prefix: &str,
    params: &mut BTreeMap<String, Value>,
    previous_params: &BTreeMap<String, Value>,
    configuration_enum_hint: bool,
) {
    let colors = palette(theme);
    let Some(def) = codec_definition(catalog, codec_id, kind) else {
        if codec_id.trim().is_empty() {
            ui.label(
                RichText::new("Choose a codec to configure parameters and view its schema.")
                    .small()
                    .color(colors.muted),
            );
        } else {
            ui.label(
                RichText::new(format!("Unknown codec '{codec_id}'."))
                    .small()
                    .color(colors.red),
            );
        }
        return;
    };
    ui.label(
        RichText::new(format!("{} — {}", def.title, def.description))
            .small()
            .color(colors.muted),
    );
    let configuration = kind == CodecKind::Property
        && codec_id == "configuration"
        && def.params.iter().any(|param| param.name == "options");
    if def.params.is_empty() {
        ui.label(
            RichText::new("This codec has no parameters.")
                .small()
                .color(colors.muted),
        );
    } else {
        for param in &def.params {
            if configuration && param.name == "options" {
                continue;
            }
            param_editor_row(ui, theme, id_prefix, param, params, previous_params);
        }
        if configuration {
            configuration_options_editor(
                ui,
                theme,
                id_prefix,
                params,
                previous_params,
                configuration_enum_hint,
            );
        }
    }
    let units = catalog
        .map(|catalog| catalog.units.clone())
        .unwrap_or_default();
    match hodeco_zwave::resolve_codec(codec_id, params, kind) {
        Ok(resolved) => {
            let text = match (kind, resolved.schema) {
                (CodecKind::Property, Some(schema)) => {
                    format!("Value: {}", schema_description(&schema, &units))
                }
                (CodecKind::Property, None) => "Value: no schema".to_string(),
                (CodecKind::Action, Some(schema)) => {
                    format!("Input: {}", schema_description(&schema, &units))
                }
                (CodecKind::Action, None) => "Input: none".to_string(),
                (CodecKind::Event, Some(schema)) => {
                    format!("Data: {}", schema_description(&schema, &units))
                }
                (CodecKind::Event, None) => "Data: none".to_string(),
            };
            ui.label(RichText::new(text).small().color(colors.muted));
        }
        Err(error) => {
            ui.label(RichText::new(error).small().color(colors.red));
        }
    }
}

fn network_service_map(networks: Option<&NetworksListResult>) -> BTreeMap<String, ServiceRef> {
    let Some(networks) = networks else {
        return BTreeMap::new();
    };
    networks
        .networks
        .iter()
        .filter_map(|row| {
            networks
                .services
                .get(row.service)
                .map(|service| (row.id.clone(), ServiceRef::from(service)))
        })
        .collect()
}

fn network_protocol_map(networks: Option<&NetworksListResult>) -> BTreeMap<String, Option<u16>> {
    let Some(networks) = networks else {
        return BTreeMap::new();
    };
    networks
        .networks
        .iter()
        .map(|row| {
            (
                row.id.clone(),
                networks
                    .services
                    .get(row.service)
                    .map(|service| service.protocol),
            )
        })
        .collect()
}

fn apply_binding_network_change(
    binding: &mut ThingBindingDefinition,
    network: &str,
    protocols: &BTreeMap<String, Option<u16>>,
) {
    binding.network = network.to_string();
    match protocols.get(network).copied().flatten() {
        Some(1) => {
            binding.eui64 = None;
            if binding.node.is_none() {
                binding.node = Some(1);
            }
        }
        Some(2) => {
            binding.node = None;
        }
        _ => {}
    }
}

struct ThingEditorContext<'a> {
    catalog: Option<&'a ThingsCatalogResult>,
    network_items: &'a [(String, String)],
    network_protocols: &'a BTreeMap<String, Option<u16>>,
    network_services: &'a BTreeMap<String, ServiceRef>,
    location_options: &'a [LocationOption],
    scope_options: &'a [ScopeOption],
    ready: bool,
}

fn thing_nav_has_actions(nav: &ThingNav) -> bool {
    matches!(
        nav,
        ThingNav::Binding(_) | ThingNav::Property(_) | ThingNav::Action(_) | ThingNav::Event(_)
    )
}

fn thing_nav_tree(ui: &mut Ui, editor: &mut ThingEditor) {
    let Some(draft) = editor.draft.as_ref() else {
        return;
    };
    let bindings: Vec<(String, String)> = draft
        .bindings
        .iter()
        .map(|(name, binding)| (name.clone(), binding.network.clone()))
        .collect();
    let properties: Vec<(String, String)> =
        ordered_capability_names(&draft.property_order, &draft.properties)
            .into_iter()
            .map(|name| {
                let codec = draft
                    .properties
                    .get(&name)
                    .map(|property| property.codec.clone())
                    .unwrap_or_default();
                (name, codec)
            })
            .collect();
    let actions: Vec<(String, String)> =
        ordered_capability_names(&draft.action_order, &draft.actions)
            .into_iter()
            .map(|name| {
                let codec = draft
                    .actions
                    .get(&name)
                    .map(|action| action.codec.clone())
                    .unwrap_or_default();
                (name, codec)
            })
            .collect();
    let events: Vec<(String, String)> = ordered_capability_names(&draft.event_order, &draft.events)
        .into_iter()
        .map(|name| {
            let codec = draft
                .events
                .get(&name)
                .map(|event| event.codec.clone())
                .unwrap_or_default();
            (name, codec)
        })
        .collect();
    let metadata_items: Vec<(String, String)> = editor
        .metadata_rows
        .iter()
        .filter_map(|row| {
            let key = row.key.trim();
            (!key.is_empty()).then(|| (key.to_string(), row.value.clone()))
        })
        .collect();

    let mut clicked = None;
    let mut reveal = editor.reveal_nav;
    for section in ThingSection::ALL {
        let nav = ThingNav::Section(section);
        let metadata_count = editor
            .metadata_rows
            .iter()
            .filter(|row| !(row.key.trim().is_empty() && row.value.is_empty()))
            .count();
        let (count, open) = match section {
            ThingSection::Bindings => (Some(bindings.len()), editor.expanded_bindings),
            ThingSection::Properties => (Some(properties.len()), editor.expanded_properties),
            ThingSection::Actions => (Some(actions.len()), editor.expanded_actions),
            ThingSection::Events => (Some(events.len()), editor.expanded_events),
            ThingSection::Metadata => (Some(metadata_count), editor.expanded_metadata),
            ThingSection::General | ThingSection::History => (None, false),
        };
        let response = widgets::nav_section(
            ui,
            0,
            section.label(),
            count,
            open,
            editor.nav == nav,
            section.label(),
        );
        if response.selected {
            clicked = Some(nav.clone());
        }
        if response.toggled {
            match section {
                ThingSection::Bindings => editor.expanded_bindings = !editor.expanded_bindings,
                ThingSection::Properties => {
                    editor.expanded_properties = !editor.expanded_properties
                }
                ThingSection::Actions => editor.expanded_actions = !editor.expanded_actions,
                ThingSection::Events => editor.expanded_events = !editor.expanded_events,
                ThingSection::Metadata => editor.expanded_metadata = !editor.expanded_metadata,
                ThingSection::General | ThingSection::History => {}
            }
        }
        if reveal && editor.nav == nav {
            response.response.scroll_to_me(Some(egui::Align::Center));
            reveal = false;
        }
        let open_now = match section {
            ThingSection::Bindings => editor.expanded_bindings,
            ThingSection::Properties => editor.expanded_properties,
            ThingSection::Actions => editor.expanded_actions,
            ThingSection::Events => editor.expanded_events,
            ThingSection::Metadata => editor.expanded_metadata,
            ThingSection::General | ThingSection::History => false,
        };
        if !open_now {
            continue;
        }
        let items = match section {
            ThingSection::Bindings => &bindings,
            ThingSection::Properties => &properties,
            ThingSection::Actions => &actions,
            ThingSection::Events => &events,
            ThingSection::Metadata => &metadata_items,
            ThingSection::General | ThingSection::History => continue,
        };
        for (name, hint) in items {
            let item_nav = match section {
                ThingSection::Bindings => ThingNav::Binding(name.clone()),
                ThingSection::Properties => ThingNav::Property(name.clone()),
                ThingSection::Actions => ThingNav::Action(name.clone()),
                ThingSection::Events => ThingNav::Event(name.clone()),
                ThingSection::Metadata => ThingNav::Metadata(name.clone()),
                ThingSection::General | ThingSection::History => continue,
            };
            let label = if name.trim().is_empty() {
                section.label().to_string()
            } else {
                name.clone()
            };
            let row = widgets::nav_item(
                ui,
                1,
                &label,
                (!hint.is_empty()).then_some(hint.as_str()),
                editor.nav == item_nav,
                &format!("{label} · {hint}"),
            );
            if row.clicked() {
                clicked = Some(item_nav.clone());
            }
            if reveal && editor.nav == item_nav {
                row.scroll_to_me(Some(egui::Align::Center));
                reveal = false;
            }
        }
    }
    if let Some(nav) = clicked {
        if matches!(nav, ThingNav::Section(_)) {
            editor.nav = nav;
        } else {
            editor.select_nav(nav);
        }
    }
    editor.reveal_nav = false;
}

fn thing_detail_actions(ui: &mut Ui, editor: &mut ThingEditor, ctx: &ThingEditorContext<'_>) {
    match editor.nav.clone() {
        ThingNav::Binding(_) => {
            if ui.button("+ Add binding").clicked() {
                add_binding(editor, ctx);
            }
        }
        ThingNav::Property(key) => {
            if ui
                .button("+ Add property")
                .on_hover_text("Insert a property after this one")
                .clicked()
            {
                add_property(editor, ctx, Some(&key));
            }
        }
        ThingNav::Action(key) => {
            if ui
                .button("+ Add action")
                .on_hover_text("Insert an action after this one")
                .clicked()
            {
                add_action(editor, ctx, Some(&key));
            }
        }
        ThingNav::Event(key) => {
            if ui
                .button("+ Add event")
                .on_hover_text("Insert an event after this one")
                .clicked()
            {
                add_event(editor, ctx, Some(&key));
            }
        }
        ThingNav::Metadata(_) | ThingNav::Section(_) => {}
    }
}

fn add_binding(editor: &mut ThingEditor, ctx: &ThingEditorContext<'_>) {
    let Some(draft) = editor.draft.as_mut() else {
        return;
    };
    let key = unique_map_key(draft.bindings.keys().cloned(), "binding");
    let network = ctx
        .network_items
        .first()
        .map(|(id, _)| id.clone())
        .unwrap_or_else(|| "ZW".to_string());
    let protocol = ctx.network_protocols.get(&network).copied().flatten();
    draft.bindings.insert(
        key.clone(),
        ThingBindingDefinition {
            network,
            node: (protocol != Some(2)).then_some(1),
            eui64: None,
            endpoint: None,
        },
    );
    editor.select_nav(ThingNav::Binding(key));
}

fn add_property(editor: &mut ThingEditor, ctx: &ThingEditorContext<'_>, after: Option<&str>) {
    let Some(draft) = editor.draft.as_mut() else {
        return;
    };
    let key = unique_capability_key("property", draft_capability_keys(draft).into_iter());
    let mut names = ordered_capability_names(&draft.property_order, &draft.properties);
    if let Some(after) = after
        && let Some(index) = names.iter().position(|name| name == after)
    {
        names.insert(index + 1, key.clone());
    } else {
        names.push(key.clone());
    }
    let binding = draft.bindings.keys().next().cloned().unwrap_or_default();
    let codec = "multilevelSwitch".to_string();
    let mut params = BTreeMap::new();
    reset_params_for_codec(
        &mut params,
        codec_definition(ctx.catalog, &codec, CodecKind::Property),
    );
    draft.properties.insert(
        key.clone(),
        ThingPropertyDefinition {
            title: None,
            description: None,
            poll: None,
            history: false,
            binding,
            codec,
            params,
        },
    );
    draft.property_order = names;
    editor.poll_text.insert(key.clone(), "30 s".to_string());
    editor.select_nav(ThingNav::Property(key));
}

fn duplicate_property(editor: &mut ThingEditor, key: &str) -> Option<String> {
    let copy = editor.draft.as_ref()?.properties.get(key)?.clone();
    let new_key = {
        let draft = editor.draft.as_ref()?;
        unique_capability_key(
            &format!("{key}_copy"),
            draft_capability_keys(draft).into_iter(),
        )
    };
    {
        let draft = editor.draft.as_mut()?;
        let mut names = ordered_capability_names(&draft.property_order, &draft.properties);
        if let Some(index) = names.iter().position(|name| name == key) {
            names.insert(index + 1, new_key.clone());
        } else {
            names.push(new_key.clone());
        }
        draft.properties.insert(new_key.clone(), copy);
        draft.property_order = names;
    }
    {
        let poll = editor
            .poll_text
            .get(key)
            .cloned()
            .unwrap_or_else(|| "30 s".to_string());
        editor.poll_text.insert(new_key.clone(), poll);
        editor.select_nav(ThingNav::Property(new_key.clone()));
        Some(new_key)
    }
}

fn add_action(editor: &mut ThingEditor, ctx: &ThingEditorContext<'_>, after: Option<&str>) {
    let Some(draft) = editor.draft.as_mut() else {
        return;
    };
    let key = unique_capability_key("action", draft_capability_keys(draft).into_iter());
    let mut names = ordered_capability_names(&draft.action_order, &draft.actions);
    if let Some(after) = after
        && let Some(index) = names.iter().position(|name| name == after)
    {
        names.insert(index + 1, key.clone());
    } else {
        names.push(key.clone());
    }
    let binding = draft.bindings.keys().next().cloned().unwrap_or_default();
    let codec = "multilevelSwitchToggle".to_string();
    let mut params = BTreeMap::new();
    reset_params_for_codec(
        &mut params,
        codec_definition(ctx.catalog, &codec, CodecKind::Action),
    );
    draft.actions.insert(
        key.clone(),
        ThingActionDefinition {
            title: None,
            description: None,
            binding,
            codec,
            params,
        },
    );
    draft.action_order = names;
    editor.select_nav(ThingNav::Action(key));
}

fn add_event(editor: &mut ThingEditor, ctx: &ThingEditorContext<'_>, after: Option<&str>) {
    let Some(draft) = editor.draft.as_mut() else {
        return;
    };
    let key = unique_capability_key("event", draft_capability_keys(draft).into_iter());
    let mut names = ordered_capability_names(&draft.event_order, &draft.events);
    if let Some(after) = after
        && let Some(index) = names.iter().position(|name| name == after)
    {
        names.insert(index + 1, key.clone());
    } else {
        names.push(key.clone());
    }
    let binding = draft.bindings.keys().next().cloned().unwrap_or_default();
    let codec = "centralScene".to_string();
    let mut params = BTreeMap::new();
    reset_params_for_codec(
        &mut params,
        codec_definition(ctx.catalog, &codec, CodecKind::Event),
    );
    draft.events.insert(
        key.clone(),
        ThingEventDefinition {
            title: None,
            description: None,
            binding,
            codec,
            params,
        },
    );
    draft.event_order = names;
    editor.select_nav(ThingNav::Event(key));
}

fn replace_order_key(order: &mut [String], old: &str, new: &str) {
    if let Some(slot) = order.iter_mut().find(|name| name.as_str() == old) {
        *slot = new.to_string();
    }
}

fn move_capability_order<T>(
    order: &mut Vec<String>,
    map: &BTreeMap<String, T>,
    key: &str,
    delta: isize,
) {
    let mut names = ordered_capability_names(order, map);
    let Some(index) = names.iter().position(|name| name == key) else {
        return;
    };
    let Some(target) = index.checked_add_signed(delta) else {
        return;
    };
    if target >= names.len() {
        return;
    }
    names.swap(index, target);
    *order = names;
}

fn capability_identity(
    codec_id: &str,
    params: &BTreeMap<String, Value>,
) -> BTreeMap<String, Value> {
    let mut identity = BTreeMap::new();
    let parameter_default = |name: &str, fallback: Value| {
        hodeco_zwave::find_codec(codec_id)
            .and_then(|definition| definition.params.iter().find(|param| param.name == name))
            .and_then(|param| param.default.clone())
            .unwrap_or(fallback)
    };
    let value_or = |name: &str, fallback: Value| {
        params
            .get(name)
            .cloned()
            .unwrap_or_else(|| parameter_default(name, fallback))
    };
    match codec_id {
        "multilevelSensor" => {
            identity.insert(
                "sensorType".to_string(),
                value_or("sensorType", Value::from(1)),
            );
            identity.insert("scale".to_string(), value_or("scale", Value::from(0)));
        }
        "meter" => {
            identity.insert("type".to_string(), value_or("type", Value::from(1)));
            identity.insert("rateType".to_string(), value_or("rateType", Value::from(0)));
            identity.insert("scale".to_string(), value_or("scale", Value::from(0)));
        }
        "thermostatSetpoint" => {
            identity.insert(
                "setpointType".to_string(),
                value_or("setpointType", Value::String("heating".to_string())),
            );
            identity.insert(
                "unit".to_string(),
                value_or("unit", Value::String("celsius".to_string())),
            );
        }
        "configuration" => {
            if let Some(value) = params.get("parameter") {
                identity.insert("parameter".to_string(), value.clone());
            }
        }
        "association" | "associationGroupName" | "associationGroupCommands" => {
            identity.insert("group".to_string(), value_or("group", Value::from(1)));
        }
        _ => {}
    }
    identity
}

fn capability_exists(
    draft: &ThingDefinition,
    kind: CodecKind,
    binding: &str,
    codec_id: &str,
    params: &BTreeMap<String, Value>,
) -> bool {
    let identity = capability_identity(codec_id, params);
    match kind {
        CodecKind::Property => draft.properties.values().any(|property| {
            property.binding == binding
                && property.codec == codec_id
                && capability_identity(codec_id, &property.params) == identity
        }),
        CodecKind::Action => draft
            .actions
            .values()
            .any(|action| action.binding == binding && action.codec == codec_id),
        CodecKind::Event => draft
            .events
            .values()
            .any(|event| event.binding == binding && event.codec == codec_id),
    }
}

fn node_class_label(class: u8) -> String {
    hodeco_zwave::definitions::bundled()
        .command_class(class)
        .map(|definition| definition.name.to_string())
        .unwrap_or_else(|| format!("0x{class:02x}"))
}

struct CapabilityCandidate {
    kind: CodecKind,
    codec_id: &'static str,
    key: String,
    title: Option<String>,
    params: BTreeMap<String, Value>,
}

fn candidate_capabilities(info: &NodeInfo, probe: &ThingNodeProbe) -> Vec<CapabilityCandidate> {
    let mut candidates = Vec::new();
    let suggestions = node_info::suggested_capabilities(&info.supported_classes);
    for suggestion in suggestions {
        match (suggestion.kind, suggestion.codec_id) {
            (CodecKind::Property, "configuration") => {
                let parameters: Vec<u16> = if probe.config_parameters.is_empty() {
                    vec![1]
                } else {
                    probe.config_parameters.keys().copied().collect()
                };
                let multiple = parameters.len() > 1;
                for parameter in parameters {
                    let mut params = BTreeMap::new();
                    params.insert("parameter".to_string(), Value::from(parameter));
                    if let Some(metadata) = probe.config_parameters.get(&parameter) {
                        if matches!(metadata.size, 1 | 2 | 4) && metadata.size != 1 {
                            params.insert("size".to_string(), Value::from(metadata.size));
                        }
                        if metadata.is_signed() {
                            params.insert("signed".to_string(), Value::Bool(true));
                        }
                    }
                    let name = probe
                        .config_names
                        .get(&parameter)
                        .filter(|name| !name.trim().is_empty())
                        .cloned();
                    let key_base = match &name {
                        Some(name) => sanitize_capability_key(name, suggestion.key),
                        None if !multiple => suggestion.key.to_string(),
                        None => format!("{}_{}", suggestion.key, parameter),
                    };
                    candidates.push(CapabilityCandidate {
                        kind: CodecKind::Property,
                        codec_id: suggestion.codec_id,
                        key: key_base,
                        title: name,
                        params,
                    });
                }
            }
            (CodecKind::Property, "association")
            | (CodecKind::Property, "associationGroupName")
            | (CodecKind::Property, "associationGroupCommands") => {
                let groups: Vec<u8> = match probe.group_count {
                    Some(0) => Vec::new(),
                    Some(count) => (1..=count.min(NODE_PROBE_MAX_GROUPS as u8)).collect(),
                    None if !probe.group_names.is_empty() => {
                        probe.group_names.keys().copied().collect()
                    }
                    None => vec![1],
                };
                let multiple = groups.len() > 1;
                for group in groups {
                    let mut params = BTreeMap::new();
                    params.insert("group".to_string(), Value::from(group));
                    let name = probe
                        .group_names
                        .get(&group)
                        .filter(|name| !name.trim().is_empty())
                        .cloned();
                    let title = match suggestion.codec_id {
                        "association" | "associationGroupName" => name.clone(),
                        "associationGroupCommands" => name.map(|name| format!("{name} commands")),
                        _ => None,
                    };
                    let key_base = if multiple {
                        format!("{}_{}", suggestion.key, group)
                    } else {
                        suggestion.key.to_string()
                    };
                    candidates.push(CapabilityCandidate {
                        kind: CodecKind::Property,
                        codec_id: suggestion.codec_id,
                        key: key_base,
                        title,
                        params,
                    });
                }
            }
            _ => candidates.push(CapabilityCandidate {
                kind: suggestion.kind,
                codec_id: suggestion.codec_id,
                key: suggestion.key.to_string(),
                title: None,
                params: suggestion.params,
            }),
        }
    }
    candidates
}

fn fill_capabilities_from_node_info(
    editor: &mut ThingEditor,
    filter: Option<CodecKind>,
) -> Option<String> {
    let probe = editor.node_probe.clone()?;
    let info = probe.info.clone()?;
    let binding_ok = editor
        .draft
        .as_ref()
        .and_then(|draft| draft.bindings.get(&probe.binding))
        .is_some_and(|binding| probe.matches_binding(&probe.binding, binding));
    if !binding_ok {
        let message = "The binding address changed; request node info again.".to_string();
        if let Some(active) = editor.node_probe.as_mut() {
            active.fill_message = Some(message.clone());
        }
        return Some(message);
    }
    let candidates = candidate_capabilities(&info, &probe);
    let mut added_properties = 0usize;
    let mut added_actions = 0usize;
    let mut added_events = 0usize;
    let mut new_property_keys = Vec::new();
    {
        let draft = editor.draft.as_mut()?;
        let mut all_keys = draft_capability_keys(draft);
        let mut property_names = ordered_capability_names(&draft.property_order, &draft.properties);
        let mut action_names = ordered_capability_names(&draft.action_order, &draft.actions);
        let mut event_names = ordered_capability_names(&draft.event_order, &draft.events);
        for CapabilityCandidate {
            kind,
            codec_id,
            key: key_base,
            title,
            params,
        } in candidates
        {
            if filter.is_some_and(|filter| filter != kind) {
                continue;
            }
            if capability_exists(draft, kind, &probe.binding, codec_id, &params) {
                continue;
            }
            let key = unique_capability_key(&key_base, all_keys.iter().cloned());
            all_keys.insert(key.clone());
            match kind {
                CodecKind::Property => {
                    draft.properties.insert(
                        key.clone(),
                        ThingPropertyDefinition {
                            title,
                            description: None,
                            poll: None,
                            history: false,
                            binding: probe.binding.clone(),
                            codec: codec_id.to_string(),
                            params,
                        },
                    );
                    property_names.push(key.clone());
                    new_property_keys.push(key);
                    added_properties += 1;
                }
                CodecKind::Action => {
                    draft.actions.insert(
                        key.clone(),
                        ThingActionDefinition {
                            title,
                            description: None,
                            binding: probe.binding.clone(),
                            codec: codec_id.to_string(),
                            params,
                        },
                    );
                    action_names.push(key);
                    added_actions += 1;
                }
                CodecKind::Event => {
                    draft.events.insert(
                        key.clone(),
                        ThingEventDefinition {
                            title,
                            description: None,
                            binding: probe.binding.clone(),
                            codec: codec_id.to_string(),
                            params,
                        },
                    );
                    event_names.push(key);
                    added_events += 1;
                }
            }
        }
        if added_properties > 0 {
            draft.property_order = property_names;
        }
        if added_actions > 0 {
            draft.action_order = action_names;
        }
        if added_events > 0 {
            draft.event_order = event_names;
        }
    }
    for key in new_property_keys {
        editor
            .poll_text
            .entry(key)
            .or_insert_with(|| "30 s".to_string());
    }
    let mut parts = Vec::new();
    if added_properties > 0 {
        parts.push(format!(
            "{added_properties} propert{}",
            if added_properties == 1 { "y" } else { "ies" }
        ));
    }
    if added_actions > 0 {
        parts.push(format!(
            "{added_actions} action{}",
            if added_actions == 1 { "" } else { "s" }
        ));
    }
    if added_events > 0 {
        parts.push(format!(
            "{added_events} event{}",
            if added_events == 1 { "" } else { "s" }
        ));
    }
    let message = if parts.is_empty() {
        format!(
            "No new capabilities from node {} (already configured or not in the selected section).",
            probe.node
        )
    } else {
        format!("Added {} from node {}.", parts.join(", "), probe.node)
    };
    if let Some(active) = editor.node_probe.as_mut() {
        active.fill_message = Some(message.clone());
    }
    Some(message)
}

fn binding_node_info_ui(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
    key: &str,
    binding: &ThingBindingDefinition,
    protocol: Option<u16>,
) {
    let palette = palette(theme);
    let mut request = false;
    let mut fill_action: Option<Option<CodecKind>> = None;
    widgets::control_group_fill(ui, "Node information", |ui| match protocol {
        Some(1) => {
            let can_request = ctx.ready
                && binding.node.is_some()
                && ctx.network_services.contains_key(&binding.network);
            let probe = editor
                .node_probe
                .as_ref()
                .filter(|probe| probe.matches_binding(key, binding));
            if let Some(probe) = probe {
                if probe.active() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label(
                            RichText::new(probe.status_text())
                                .small()
                                .color(palette.muted),
                        );
                    });
                } else if let Some(error) = &probe.error {
                    ui.label(RichText::new(error).small().color(palette.red));
                }
                if let Some(info) = &probe.info {
                    ui.label(
                        RichText::new(format!(
                            "Node {} - Basic 0x{:02x}, Generic 0x{:02x}, Specific 0x{:02x}",
                            info.node_id,
                            info.basic_device_class,
                            info.generic_device_class,
                            info.specific_device_class
                        ))
                        .small()
                        .color(palette.muted),
                    );
                    let classes = if info.supported_classes.is_empty() {
                        "none".to_string()
                    } else {
                        info.supported_classes
                            .iter()
                            .map(|class| node_class_label(*class))
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    ui.label(
                        RichText::new(format!("Supported command classes: {classes}"))
                            .small()
                            .color(palette.muted),
                    );
                    if !probe.group_names.is_empty() {
                        let groups = probe
                            .group_names
                            .iter()
                            .map(|(group, name)| format!("{group}: {name}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        ui.label(
                            RichText::new(format!("Association groups: {groups}"))
                                .small()
                                .color(palette.muted),
                        );
                    }
                    if !probe.config_names.is_empty() {
                        let parameters = probe
                            .config_names
                            .iter()
                            .map(|(parameter, name)| {
                                let suffix = if probe
                                    .config_parameters
                                    .get(parameter)
                                    .is_some_and(|info| info.is_enum())
                                {
                                    " (enum)"
                                } else {
                                    ""
                                };
                                format!("{parameter}: {name}{suffix}")
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        ui.label(
                            RichText::new(format!("Configuration parameters: {parameters}"))
                                .small()
                                .color(palette.muted),
                        );
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("Fill properties").clicked() {
                            fill_action = Some(Some(CodecKind::Property));
                        }
                        if ui.small_button("Fill actions").clicked() {
                            fill_action = Some(Some(CodecKind::Action));
                        }
                        if ui.small_button("Fill events").clicked() {
                            fill_action = Some(Some(CodecKind::Event));
                        }
                        if ui.small_button("Fill all").clicked() {
                            fill_action = Some(None);
                        }
                    });
                }
                if let Some(notice) = &probe.notice {
                    ui.label(RichText::new(notice).small().color(palette.amber));
                }
                if let Some(message) = &probe.fill_message {
                    ui.label(RichText::new(message).small().color(palette.muted));
                }
            }
            let label = if probe.is_some_and(|probe| probe.error.is_some()) {
                "Request node info again"
            } else {
                "Request node info"
            };
            if ui
                .add_enabled(can_request, egui::Button::new(label))
                .on_hover_text(format!(
                    "Send ZW_REQUEST_NODE_INFO to node {} on {}",
                    binding.node.unwrap_or(1),
                    binding.network
                ))
                .on_disabled_hover_text(if !ctx.ready {
                    "Connect to the gateway before requesting node information."
                } else if binding.node.is_none() {
                    "Set a Z-Wave node ID first."
                } else {
                    "The binding network is not resolved to a Z-Wave service."
                })
                .clicked()
            {
                request = true;
            }
            ui.label(
                    RichText::new(
                        "Node info lists supported command classes. Group names and configuration parameter names are queried best-effort and depend on the device supporting those metadata commands; unsupported capabilities surface as poll errors later.",
                    )
                    .small()
                    .color(palette.muted),
                );
        }
        Some(2) => {
            ui.label(
                    RichText::new(
                        "ZigBee node info is not available yet: it requires ZDO Simple Descriptor queries (active endpoints, profile, device ID, input/output clusters) plus ZigBee Thing codecs, which are planned for a future release.",
                    )
                    .small()
                    .color(palette.muted),
                );
        }
        _ => {
            ui.label(
                RichText::new(
                    "Choose a resolved Z-Wave network and node to request node information.",
                )
                .small()
                .color(palette.muted),
            );
        }
    });
    if request && let Some(service) = ctx.network_services.get(&binding.network).cloned() {
        editor.node_probe = ThingNodeProbe::start(key, binding, service);
    }
    if let Some(filter) = fill_action {
        fill_capabilities_from_node_info(editor, filter);
    }
}

fn node_info_fill_controls(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
    kind: CodecKind,
) {
    let palette = palette(theme);
    let usable = editor.node_probe.as_ref().and_then(|probe| {
        let binding = editor.draft.as_ref()?.bindings.get(&probe.binding)?;
        probe
            .matches_binding(&probe.binding, binding)
            .then(|| (probe.binding.clone(), probe.node, probe.info.is_some()))
    });
    let mut fill = false;
    match usable {
        Some((binding, node, true)) => {
            ui.horizontal_wrapped(|ui| {
                let label = match kind {
                    CodecKind::Property => "Fill properties from node info",
                    CodecKind::Action => "Fill actions from node info",
                    CodecKind::Event => "Fill events from node info",
                };
                if ui
                    .button(label)
                    .on_hover_text(format!(
                        "Add capabilities supported by node {node} through binding '{binding}'"
                    ))
                    .clicked()
                {
                    fill = true;
                }
                if let Some(message) = editor
                    .node_probe
                    .as_ref()
                    .and_then(|probe| probe.fill_message.as_deref())
                {
                    ui.label(RichText::new(message).small().color(palette.muted));
                }
            });
        }
        Some((_, node, false)) => {
            ui.label(
                RichText::new(format!(
                    "Waiting for node {node} information before capabilities can be filled."
                ))
                .small()
                .color(palette.muted),
            );
        }
        None => {
            let has_zwave_binding = editor.draft.as_ref().is_some_and(|draft| {
                draft.bindings.values().any(|binding| {
                    ctx.network_protocols
                        .get(&binding.network)
                        .copied()
                        .flatten()
                        == Some(1)
                })
            });
            if has_zwave_binding {
                ui.label(
                    RichText::new(
                        "Request node info from a Z-Wave binding to fill capabilities from its supported command classes.",
                    )
                    .small()
                    .color(palette.muted),
                );
            }
        }
    }
    if fill {
        fill_capabilities_from_node_info(editor, Some(kind));
    }
}

fn thing_general_section(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
) {
    let ThingEditor {
        draft,
        baseline,
        location_text,
        scope_search,
        scope_picker_was_open,
        is_new,
        id_auto,
        ..
    } = editor;
    let Some(draft) = draft.as_mut() else {
        return;
    };
    let previous = baseline.clone();
    widgets::control_group_fill(ui, "Details", |ui| {
        egui::Grid::new("thing-general-grid")
            .num_columns(2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                widgets::field_label(ui, theme, "Title");
                widgets::field_with_note(
                    ui,
                    theme,
                    "Display title shown in the thing list.",
                    |ui| {
                        let previous_title = previous
                            .as_ref()
                            .map(|definition| definition.title.as_str())
                            .unwrap_or("");
                        let changed = fields::text(
                            ui,
                            theme,
                            &mut draft.title,
                            previous_title,
                            "",
                            420.0,
                        );
                        if changed && *is_new && *id_auto {
                            draft.id = id_from_name("thing", draft.title.trim());
                        }
                    },
                );
                ui.end_row();

                widgets::field_label(ui, theme, "ID");
                if *is_new {
                    widgets::field_with_note(
                        ui,
                        theme,
                        if *id_auto {
                            "Auto-generated from the title; edit to override."
                        } else {
                            "Custom ID; it cannot be changed after creation."
                        },
                        |ui| {
                            let previous_id = previous
                                .as_ref()
                                .map(|definition| definition.id.as_str())
                                .unwrap_or("");
                            let changed = fields::auto_text(
                                ui,
                                theme,
                                &mut draft.id,
                                previous_id,
                                "generated from the title",
                                180.0,
                                360.0,
                            );
                            if changed {
                                *id_auto = draft.id.trim().is_empty();
                            }
                        },
                    );
                } else {
                    ui.label(RichText::new(&draft.id).monospace());
                }
                ui.end_row();

                widgets::field_label(ui, theme, "Description");
                widgets::field_with_note(
                    ui,
                    theme,
                    "Optional notes; included in thing-list search.",
                    |ui| {
                        let previous_description = previous
                            .as_ref()
                            .map(|definition| definition.description.as_str())
                            .unwrap_or("");
                        fields::multiline(
                            ui,
                            theme,
                            &mut draft.description,
                            previous_description,
                            3,
                            420.0,
                        );
                    },
                );
                ui.end_row();

                widgets::field_label(ui, theme, "Location");
                widgets::field_with_note(
                    ui,
                    theme,
                    "Optional shared location. Type a new one or pick an existing one.",
                    |ui| {
                        location_editor(ui, theme, ctx.location_options, location_text);
                        let trimmed = location_text.trim();
                        draft.location =
                            (!trimmed.is_empty()).then(|| trimmed.to_string());
                        let previous_location = previous
                            .as_ref()
                            .and_then(|definition| definition.location.clone());
                        if fields::previous_hint(
                            ui,
                            theme,
                            draft.location != previous_location,
                            previous_location
                                .clone()
                                .unwrap_or_else(|| "No location".to_string()),
                        ) {
                            *location_text = previous_location.clone().unwrap_or_default();
                            draft.location = previous_location;
                        }
                    },
                );
                ui.end_row();

                widgets::field_label(ui, theme, "Scopes");
                widgets::field_with_note(
                    ui,
                    theme,
                    "Optional metadata scopes; used for thing-list filtering. Same rules as task labels.",
                    |ui| {
                        scopes_editor(
                            ui,
                            theme,
                            ctx.scope_options,
                            &mut draft.scopes,
                            scope_search,
                            scope_picker_was_open,
                        );
                        let previous_scopes = previous
                            .as_ref()
                            .map(|definition| {
                                definition
                                    .scopes
                                    .iter()
                                    .map(|scope| scope.trim())
                                    .filter(|scope| !scope.is_empty())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .unwrap_or_default();
                        let current_scopes = draft
                            .scopes
                            .iter()
                            .map(|scope| scope.trim())
                            .filter(|scope| !scope.is_empty())
                            .collect::<Vec<_>>()
                            .join(", ");
                        if fields::previous_hint(
                            ui,
                            theme,
                            current_scopes != previous_scopes,
                            if previous_scopes.is_empty() {
                                "No scopes".to_string()
                            } else {
                                previous_scopes
                            },
                        ) {
                            draft.scopes = previous
                                .as_ref()
                                .map(|definition| definition.scopes.clone())
                                .unwrap_or_default();
                        }
                    },
                );
                ui.end_row();
            });
    });
}

fn thing_metadata_section(ui: &mut Ui, theme: crate::theme::UiTheme, editor: &mut ThingEditor) {
    let palette = palette(theme);
    if editor.draft.is_none() {
        return;
    }
    let (row_errors, section_errors) = metadata_rows_validation_errors(&editor.metadata_rows);
    let baseline_metadata = editor
        .baseline
        .as_ref()
        .map(|definition| definition.metadata.clone())
        .unwrap_or_default();
    let baseline_signature: Vec<(String, String)> = baseline_metadata
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let metadata_changed = metadata_rows_signature(&editor.metadata_rows) != baseline_signature;
    let selected_key = match &editor.nav {
        ThingNav::Metadata(key) => Some(key.clone()),
        _ => None,
    };
    let scroll_to_selected = editor.metadata_scroll_pending;
    let mut scrolled_to_selected = false;
    let mut reset_clicked = false;
    let mut add_clicked = false;
    let mut remove_id = None;

    widgets::control_group_fill(ui, "Metadata", |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(
                    "Key/value pairs for external services such as Yandex or Alexa (names, localizations).",
                )
                .small()
                .color(palette.muted),
            );
            if metadata_changed {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("Reset metadata")
                        .on_hover_text("Restore the loaded metadata entries")
                        .clicked()
                    {
                        reset_clicked = true;
                    }
                });
            }
        });
        ui.add_space(4.0);

        if editor.metadata_rows.is_empty() {
            ui.label(
                RichText::new("No metadata entries.")
                    .small()
                    .color(palette.muted),
            );
        }

        for row in editor.metadata_rows.iter_mut() {
            let row_id = row.id;
            let row_error = row_errors.get(&row_id);
            let previous_key = row.baseline.as_ref().map(|(key, _)| key.as_str());
            let previous_value = row.baseline.as_ref().map(|(_, value)| value.as_str());
            let selected = selected_key.as_deref() == Some(row.key.trim());
            let stroke = if selected {
                egui::Stroke::new(1.0, palette.accent)
            } else {
                egui::Stroke::new(1.0, palette.border)
            };
            let frame_response = egui::Frame::new()
                .fill(palette.panel)
                .stroke(stroke)
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    let frame_width = ui.available_width().max(240.0);
                    ui.set_min_width(frame_width);
                    let spacing = ui.spacing().item_spacing.x;
                    let remove_width = 84.0;
                    let content_width = (frame_width - remove_width - spacing).max(180.0);
                    ui.horizontal_top(|ui| {
                        if ui
                            .add_sized(
                                [remove_width, ui.spacing().interact_size.y.max(20.0)],
                                egui::Button::new("Remove").small(),
                            )
                            .on_hover_text("Remove this metadata entry")
                            .clicked()
                        {
                            remove_id = Some(row_id);
                        }
                        ui.allocate_ui_with_layout(
                            egui::vec2(content_width, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_min_width(content_width);
                                ui.set_max_width(content_width);
                                let label_width = 48.0;
                                let field_width =
                                    (content_width - label_width - spacing).max(140.0);
                                let row_height = ui.spacing().interact_size.y.max(24.0);
                                ui.horizontal(|ui| {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(label_width, row_height),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_width(label_width);
                                            ui.set_max_width(label_width);
                                            widgets::field_label(ui, theme, "Key");
                                        },
                                    );
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(field_width, row_height),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_width(field_width);
                                            ui.set_max_width(field_width);
                                            fields::text_opt_fit(
                                                ui,
                                                theme,
                                                &mut row.key,
                                                previous_key,
                                                "e.g. alexa.name",
                                                field_width,
                                            );
                                        },
                                    );
                                });
                                ui.horizontal(|ui| {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(label_width, row_height),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_width(label_width);
                                            ui.set_max_width(label_width);
                                            widgets::field_label(ui, theme, "Value");
                                        },
                                    );
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(field_width, row_height),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_width(field_width);
                                            ui.set_max_width(field_width);
                                            fields::text_opt_fit(
                                                ui,
                                                theme,
                                                &mut row.value,
                                                previous_value,
                                                "e.g. Hallway dimmer",
                                                field_width,
                                            );
                                        },
                                    );
                                });
                                if let Some(error) = row_error {
                                    ui.label(RichText::new(error).small().color(palette.red));
                                }
                            },
                        );
                    });
                });
            if selected && scroll_to_selected {
                frame_response
                    .response
                    .scroll_to_me(Some(egui::Align::Center));
                scrolled_to_selected = true;
            }
            ui.add_space(4.0);
        }
        if scroll_to_selected && (scrolled_to_selected || selected_key.is_some()) {
            editor.metadata_scroll_pending = false;
        }

        for error in &section_errors {
            ui.label(RichText::new(error).small().color(palette.red));
        }

        let count = editor
            .metadata_rows
            .iter()
            .filter(|row| !(row.key.trim().is_empty() && row.value.is_empty()))
            .count();
        let at_limit = count >= MAX_THING_METADATA_KEYS;
        ui.horizontal(|ui| {
            let add = ui
                .add_enabled(!at_limit, egui::Button::new("+ Add entry"))
                .on_disabled_hover_text("Maximum number of metadata entries reached");
            if add.clicked() {
                add_clicked = true;
            }
            ui.label(
                RichText::new(format!("{count} / {MAX_THING_METADATA_KEYS} entries"))
                    .small()
                    .color(palette.muted),
            );
        });
    });

    if let Some(row_id) = remove_id {
        editor.metadata_rows.retain(|row| row.id != row_id);
    }
    if add_clicked
        && editor
            .metadata_rows
            .iter()
            .filter(|row| !(row.key.trim().is_empty() && row.value.is_empty()))
            .count()
            < MAX_THING_METADATA_KEYS
    {
        let id = editor.next_metadata_row_id;
        editor.next_metadata_row_id = editor.next_metadata_row_id.wrapping_add(1);
        editor.metadata_rows.push(ThingMetadataRow {
            id,
            key: String::new(),
            value: String::new(),
            baseline: None,
        });
    }
    if reset_clicked {
        editor.metadata_rows = metadata_rows_from_map(
            &baseline_metadata,
            Some(&baseline_metadata),
            &mut editor.next_metadata_row_id,
        );
    }
    if let Some(draft) = editor.draft.as_mut() {
        draft.metadata = metadata_rows_to_map(&editor.metadata_rows);
    }
}

fn thing_history_section(ui: &mut Ui, theme: crate::theme::UiTheme, editor: &mut ThingEditor) {
    let palette = palette(theme);
    let ThingEditor {
        draft,
        baseline,
        history_size_text,
        invalid_fields,
        ..
    } = editor;
    let Some(draft) = draft.as_mut() else {
        return;
    };
    let previous_definition = baseline.as_ref();
    widgets::control_group_fill(ui, "History log", |ui| {
        let previous_history =
            previous_definition.and_then(|definition| definition.history.clone());
        let previous_enabled = previous_history.is_some();
        let mut enabled = draft.history.is_some();
        let mut reset_block = false;
        ui.horizontal(|ui| {
            let toggled = ui
                .checkbox(&mut enabled, "Custom history log limits")
                .changed();
            if fields::previous_hint(
                ui,
                theme,
                enabled != previous_enabled,
                if previous_enabled {
                    "Enabled"
                } else {
                    "Disabled"
                },
            ) {
                draft.history = previous_history.clone();
                enabled = previous_enabled;
                reset_block = true;
            } else if toggled {
                draft.history = enabled.then_some(ThingHistoryDefinition {
                    max_bytes: None,
                    max_rows: None,
                });
            }
        });
        if reset_block {
            *history_size_text = previous_history
                .as_ref()
                .and_then(|history| history.max_bytes)
                .map(format_size_bytes)
                .unwrap_or_else(|| "10 MiB".to_string());
            invalid_fields.remove("history:size");
        }
        if let Some(history) = &mut draft.history {
            let previous_rows = previous_history.as_ref().and_then(|h| h.max_rows);
            let mut rows_enabled = history.max_rows.is_some();
            let mut rows = history.max_rows.unwrap_or(10_000);
            ui.horizontal(|ui| {
                widgets::field_label(ui, theme, "Max rows");
                if fields::optional_number(
                    ui,
                    theme,
                    &mut rows_enabled,
                    &mut rows,
                    previous_rows,
                    "Limit rows",
                    1..=10_000_000,
                    1.0,
                    None,
                ) {
                    history.max_rows = rows_enabled.then_some(rows);
                }
            });
            let previous_size = previous_history
                .as_ref()
                .and_then(|h| h.max_bytes)
                .map(format_size_bytes);
            let mut size_enabled = history.max_bytes.is_some();
            ui.horizontal(|ui| {
                widgets::field_label(ui, theme, "Max size");
                if fields::optional_size(
                    ui,
                    theme,
                    &mut size_enabled,
                    history_size_text,
                    previous_size.as_deref(),
                    "Limit size",
                    "10 MiB",
                    1,
                    None,
                ) {
                    if size_enabled {
                        match hodeco_contract::utils::Size::from_str(history_size_text.trim()) {
                            Ok(size) => {
                                history.max_bytes = Some(size.as_bytes());
                                invalid_fields.remove("history:size");
                            }
                            Err(_) => {
                                invalid_fields.insert("history:size".to_string());
                            }
                        }
                    } else {
                        history.max_bytes = None;
                        invalid_fields.remove("history:size");
                    }
                }
            });
            if invalid_fields.contains("history:size") {
                ui.label(
                    RichText::new("Max size must be a valid size such as 10 MiB.")
                        .small()
                        .color(palette.red),
                );
            }
            ui.label(
                RichText::new(
                    "Defaults are 10 MiB and 10,000 rows. The limits block is optional; it requires at least one property with Save to history log enabled.",
                )
                .small()
                .color(palette.muted),
            );
        } else {
            ui.label(
                RichText::new(
                    "No history log limits block. A property with Save to history log enabled uses the default limits.",
                )
                .small()
                .color(palette.muted),
            );
        }
    });
}

fn thing_bindings_overview(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
) {
    let palette = palette(theme);
    let count = editor
        .draft
        .as_ref()
        .map(|draft| draft.bindings.len())
        .unwrap_or(0);
    ui.label(
        RichText::new(
            "Bindings map this thing to a network and device address. Z-Wave uses a node ID; ZigBee uses an EUI-64 address. Add a binding before adding capabilities.",
        )
        .small()
        .color(palette.muted),
    );
    ui.add_space(6.0);
    if ui.button("+ Add binding").clicked() {
        add_binding(editor, ctx);
    }
    ui.add_space(4.0);
    if count == 0 {
        widgets::empty_state(
            ui,
            theme,
            "No bindings yet",
            "Add a binding to connect this thing to a network.",
        );
    } else {
        ui.label(
            RichText::new(format!(
                "{count} binding(s) — select one in the tree to edit it."
            ))
            .small()
            .color(palette.muted),
        );
    }
}

fn thing_capability_overview(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
    kind: CodecKind,
) {
    let palette = palette(theme);
    let (label, singular, description) = match kind {
        CodecKind::Property => (
            "Properties",
            "property",
            "Properties expose typed values, optional polling, and optional per-property history log.",
        ),
        CodecKind::Action => (
            "Actions",
            "action",
            "Actions invoke device codecs with a typed input schema or no input.",
        ),
        CodecKind::Event => (
            "Events",
            "event",
            "Events subscribe to decoded device notifications; their data schema is defined by the codec.",
        ),
    };
    let count = editor
        .draft
        .as_ref()
        .map(|draft| match kind {
            CodecKind::Property => draft.properties.len(),
            CodecKind::Action => draft.actions.len(),
            CodecKind::Event => draft.events.len(),
        })
        .unwrap_or(0);
    ui.label(RichText::new(description).small().color(palette.muted));
    ui.add_space(6.0);
    let add_label = match kind {
        CodecKind::Property => "+ Add property",
        CodecKind::Action => "+ Add action",
        CodecKind::Event => "+ Add event",
    };
    if ui.button(add_label).clicked() {
        match kind {
            CodecKind::Property => add_property(editor, ctx, None),
            CodecKind::Action => add_action(editor, ctx, None),
            CodecKind::Event => add_event(editor, ctx, None),
        }
    }
    node_info_fill_controls(ui, theme, editor, ctx, kind);
    ui.add_space(4.0);
    if count == 0 {
        widgets::empty_state(
            ui,
            theme,
            &format!("No {label} yet"),
            &format!("Add a {singular} to this thing."),
        );
    } else {
        ui.label(
            RichText::new(format!(
                "{count} {label} — select one in the tree to edit or reorder it."
            ))
            .small()
            .color(palette.muted),
        );
    }
}

fn thing_binding_detail(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
    key: &str,
) {
    let palette = palette(theme);
    let Some(mut binding) = editor
        .draft
        .as_ref()
        .and_then(|draft| draft.bindings.get(key))
        .cloned()
    else {
        return;
    };
    let baseline_key = editor.baseline_key(1, key);
    let previous_binding = editor
        .baseline
        .as_ref()
        .and_then(|draft| draft.bindings.get(&baseline_key))
        .cloned();
    let mut rename_key: Option<String> = None;
    let mut remove = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("Binding {key}")).strong());
        if ui.small_button("Remove binding").clicked() {
            remove = true;
        }
    });
    ui.add_space(4.0);
    widgets::control_group_fill(ui, "Binding", |ui| {
        egui::Grid::new("thing-binding-grid")
            .num_columns(2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                widgets::field_label(ui, theme, "Name");
                let mut name = key.to_string();
                if fields::text(ui, theme, &mut name, &baseline_key, "", 160.0) {
                    let name = name.trim();
                    if !name.is_empty()
                        && name != key
                        && !editor
                            .draft
                            .as_ref()
                            .is_some_and(|draft| draft.bindings.contains_key(name))
                    {
                        rename_key = Some(name.to_string());
                    }
                }
                ui.end_row();

                widgets::field_label(ui, theme, "Network");
                let previous_network = previous_binding
                    .as_ref()
                    .map(|binding| binding.network.clone());
                let old_network = binding.network.clone();
                let mut network = binding.network.clone();
                fields::with_reset(
                    ui,
                    theme,
                    &mut network,
                    previous_network.as_ref(),
                    |network| network.clone(),
                    |ui, network| {
                        let selected_text = if let Some((_, label)) =
                            ctx.network_items.iter().find(|(id, _)| id == network)
                        {
                            label.clone()
                        } else if network.is_empty() {
                            "Select network".to_string()
                        } else {
                            format!("{} (unresolved)", network)
                        };
                        let mut choice = (!network.is_empty()).then(|| network.clone());
                        widgets::searchable_combo(
                            ui,
                            "thing-binding-network",
                            selected_text,
                            200.0,
                            &mut choice,
                            ComboOptions {
                                any_label: None,
                                emphasize: &[],
                            },
                            ctx.network_items,
                        );
                        if let Some(id) = choice {
                            *network = id;
                        }
                    },
                );
                if network != old_network {
                    apply_binding_network_change(&mut binding, &network, ctx.network_protocols);
                }
                ui.end_row();

                let protocol = ctx
                    .network_protocols
                    .get(&binding.network)
                    .copied()
                    .flatten();
                let show_eui64 =
                    protocol == Some(2) || (protocol.is_none() && binding.eui64.is_some());
                let show_node =
                    protocol == Some(1) || (protocol.is_none() && binding.node.is_some());
                if protocol == Some(1) {
                    ui.label(RichText::new("Z-Wave address").color(palette.muted));
                    ui.label(
                        RichText::new("Node and optional endpoint")
                            .small()
                            .color(palette.muted),
                    );
                    ui.end_row();
                } else if protocol == Some(2) {
                    ui.label(RichText::new("ZigBee address").color(palette.muted));
                    ui.label(
                        RichText::new("16-digit hex EUI-64 and endpoint")
                            .small()
                            .color(palette.muted),
                    );
                    ui.end_row();
                } else if binding.network.trim().is_empty() {
                    ui.label(RichText::new("Address").color(palette.muted));
                    ui.label(
                        RichText::new("Choose a network first.")
                            .small()
                            .color(palette.muted),
                    );
                    ui.end_row();
                } else if !show_eui64 && !show_node {
                    ui.label(RichText::new("Address").color(palette.muted));
                    ui.label(
                        RichText::new("Unknown network; add the service to edit the address.")
                            .small()
                            .color(palette.amber),
                    );
                    ui.end_row();
                }

                if show_node {
                    let previous_node = previous_binding
                        .as_ref()
                        .and_then(|binding| binding.node)
                        .or(Some(1));
                    let mut has_node = binding.node.is_some();
                    let mut node = binding.node.unwrap_or(1);
                    ui.label(RichText::new("Node").color(palette.muted));
                    ui.vertical(|ui| {
                        if fields::optional_number(
                            ui,
                            theme,
                            &mut has_node,
                            &mut node,
                            previous_node,
                            "Node",
                            1..=232,
                            1.0,
                            None,
                        ) {
                            binding.node = has_node.then_some(node);
                        }
                        widgets::field_note(ui, theme, "Z-Wave node ID (1..232).");
                    });
                    ui.end_row();
                }
                if show_eui64 {
                    let previous_eui64 = previous_binding
                        .as_ref()
                        .and_then(|binding| binding.eui64.clone())
                        .unwrap_or_default();
                    let mut eui64 = binding.eui64.clone().unwrap_or_default();
                    ui.label(RichText::new("EUI-64").color(palette.muted));
                    ui.vertical(|ui| {
                        if fields::text(
                            ui,
                            theme,
                            &mut eui64,
                            &previous_eui64,
                            "16 hex digits, e.g. 0x00124b0024c16f5a",
                            260.0,
                        ) {
                            binding.eui64 =
                                (!eui64.trim().is_empty()).then(|| eui64.trim().to_string());
                        }
                        widgets::field_note(ui, theme, "ZigBee IEEE address (16 hex digits).");
                    });
                    ui.end_row();
                }
                if show_node || show_eui64 {
                    let endpoint_range = if protocol == Some(2) {
                        1..=240
                    } else {
                        0..=127
                    };
                    let endpoint_default = if protocol == Some(2) { 1 } else { 0 };
                    let previous_endpoint = previous_binding
                        .as_ref()
                        .and_then(|binding| binding.endpoint);
                    let mut has_endpoint = binding.endpoint.is_some();
                    let mut endpoint = binding.endpoint.unwrap_or(endpoint_default);
                    ui.label(RichText::new("Endpoint").color(palette.muted));
                    ui.vertical(|ui| {
                        if fields::optional_number(
                            ui,
                            theme,
                            &mut has_endpoint,
                            &mut endpoint,
                            previous_endpoint,
                            "Endpoint",
                            endpoint_range,
                            1.0,
                            None,
                        ) {
                            binding.endpoint = has_endpoint.then_some(endpoint);
                        }
                        widgets::field_note(ui, theme, "Optional protocol endpoint override.");
                    });
                    ui.end_row();
                }
            });
    });

    let protocol = ctx
        .network_protocols
        .get(&binding.network)
        .copied()
        .flatten();
    binding_node_info_ui(ui, theme, editor, ctx, key, &binding, protocol);

    if remove {
        if let Some(draft) = editor.draft.as_mut() {
            draft.bindings.remove(key);
        }
        editor.forget_baseline_key(1, key);
        if editor
            .node_probe
            .as_ref()
            .is_some_and(|probe| probe.binding == key)
        {
            editor.node_probe = None;
        }
        editor.select_nav(ThingNav::Section(ThingSection::Bindings));
        return;
    }
    if let Some(new_key) = rename_key {
        if let Some(draft) = editor.draft.as_mut()
            && let Some(removed) = draft.bindings.remove(key)
        {
            draft.bindings.insert(new_key.clone(), removed);
            for property in draft.properties.values_mut() {
                if property.binding == key {
                    property.binding = new_key.clone();
                }
            }
            for action in draft.actions.values_mut() {
                if action.binding == key {
                    action.binding = new_key.clone();
                }
            }
            for event in draft.events.values_mut() {
                if event.binding == key {
                    event.binding = new_key.clone();
                }
            }
        }
        editor.record_rename(1, key, &new_key);
        if let Some(probe) = editor.node_probe.as_mut()
            && probe.binding == key
        {
            probe.binding = new_key.clone();
        }
        editor.rename_nav(ThingNav::Binding(new_key));
        return;
    }
    if let Some(draft) = editor.draft.as_mut() {
        draft.bindings.insert(key.to_string(), binding);
    }
}

fn thing_property_detail(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
    key: &str,
) {
    let palette = palette(theme);
    let Some(mut property) = editor
        .draft
        .as_ref()
        .and_then(|draft| draft.properties.get(key))
        .cloned()
    else {
        return;
    };
    let baseline_key = editor.baseline_key(2, key);
    let previous_property = editor
        .baseline
        .as_ref()
        .and_then(|draft| draft.properties.get(&baseline_key))
        .cloned();
    let item_prefix = format!("property:{}", editor.nav_scroll_revision);
    let names = editor
        .draft
        .as_ref()
        .map(|draft| ordered_capability_names(&draft.property_order, &draft.properties))
        .unwrap_or_default();
    let index = names.iter().position(|name| name == key).unwrap_or(0);
    let previous_params = previous_property
        .as_ref()
        .filter(|previous| previous.codec == property.codec)
        .map(|previous| previous.params.clone())
        .unwrap_or_default();
    let binding_items: Vec<(String, String)> = editor
        .draft
        .as_ref()
        .map(|draft| {
            draft
                .bindings
                .keys()
                .map(|name| (name.clone(), name.clone()))
                .collect()
        })
        .unwrap_or_default();
    let codec_items = codec_catalog_choices(ctx.catalog, CodecKind::Property);
    let mut key_text = key.to_string();
    let mut rename_key: Option<String> = None;
    let mut remove = false;
    let mut duplicate = false;
    let mut move_delta = 0isize;

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("Property {key}")).strong());
        if ui
            .add_enabled(index > 0, egui::Button::new("Up").small())
            .on_hover_text("Move this property earlier")
            .clicked()
        {
            move_delta = -1;
        }
        if ui
            .add_enabled(index + 1 < names.len(), egui::Button::new("Down").small())
            .on_hover_text("Move this property later")
            .clicked()
        {
            move_delta = 1;
        }
        if ui
            .small_button("Duplicate")
            .on_hover_text("Create a copy of this property after it")
            .clicked()
        {
            duplicate = true;
        }
        if ui.small_button("Remove").clicked() {
            remove = true;
        }
    });
    ui.add_space(4.0);

    widgets::control_group_fill(ui, "Details", |ui| {
        egui::Grid::new("thing-property-grid")
            .num_columns(2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                widgets::field_label(ui, theme, "Key");
                widgets::field_with_note(
                    ui,
                    theme,
                    "Unique capability key: lowercase start, letters, digits, or underscore.",
                    |ui| {
                        if fields::text(ui, theme, &mut key_text, &baseline_key, "", 160.0) {
                            let name = key_text.trim();
                            if !name.is_empty()
                                && name != key
                                && !editor.draft.as_ref().is_some_and(|draft| {
                                    draft.properties.contains_key(name)
                                        || draft.actions.contains_key(name)
                                        || draft.events.contains_key(name)
                                })
                            {
                                rename_key = Some(name.to_string());
                            }
                        }
                    },
                );
                ui.end_row();

                widgets::field_label(ui, theme, "Title");
                let previous_title = previous_property
                    .as_ref()
                    .and_then(|property| property.title.clone())
                    .unwrap_or_default();
                let mut title = property.title.clone().unwrap_or_default();
                widgets::field_with_note(ui, theme, "Optional label.", |ui| {
                    if fields::text(ui, theme, &mut title, &previous_title, "", 320.0) {
                        property.title = (!title.trim().is_empty()).then(|| title.clone());
                    }
                });
                ui.end_row();

                widgets::field_label(ui, theme, "Description");
                let previous_description = previous_property
                    .as_ref()
                    .and_then(|property| property.description.clone())
                    .unwrap_or_default();
                let mut description = property.description.clone().unwrap_or_default();
                widgets::field_with_note(ui, theme, "Optional description.", |ui| {
                    if fields::text(
                        ui,
                        theme,
                        &mut description,
                        &previous_description,
                        "",
                        420.0,
                    ) {
                        property.description =
                            (!description.trim().is_empty()).then(|| description.clone());
                    }
                });
                ui.end_row();

                widgets::field_label(ui, theme, "Binding");
                let previous_binding = previous_property
                    .as_ref()
                    .map(|property| property.binding.clone());
                let mut binding_choice = property.binding.clone();
                fields::with_reset(
                    ui,
                    theme,
                    &mut binding_choice,
                    previous_binding.as_ref(),
                    |binding| binding.clone(),
                    |ui, binding| {
                        let mut choice = (!binding.is_empty()).then(|| binding.clone());
                        widgets::searchable_combo(
                            ui,
                            "thing-property-binding",
                            if binding.is_empty() {
                                "Select binding".to_string()
                            } else {
                                binding.clone()
                            },
                            180.0,
                            &mut choice,
                            ComboOptions {
                                any_label: None,
                                emphasize: &[],
                            },
                            &binding_items,
                        );
                        if let Some(id) = choice {
                            *binding = id;
                        }
                    },
                );
                property.binding = binding_choice;
                ui.end_row();

                widgets::field_label(ui, theme, "Codec");
                let previous_codec = previous_property
                    .as_ref()
                    .map(|property| property.codec.clone());
                let old_codec = property.codec.clone();
                let mut codec_choice = property.codec.clone();
                fields::with_reset(
                    ui,
                    theme,
                    &mut codec_choice,
                    previous_codec.as_ref(),
                    |codec| codec.clone(),
                    |ui, codec| {
                        let mut choice = (!codec.is_empty()).then(|| codec.clone());
                        widgets::searchable_combo(
                            ui,
                            "thing-property-codec",
                            if codec.is_empty() {
                                "Select codec".to_string()
                            } else {
                                codec.clone()
                            },
                            190.0,
                            &mut choice,
                            ComboOptions {
                                any_label: None,
                                emphasize: &[],
                            },
                            &codec_items,
                        );
                        if let Some(id) = choice {
                            *codec = id;
                        }
                    },
                );
                property.codec = codec_choice;
                if property.codec != old_codec {
                    reset_params_for_codec(
                        &mut property.params,
                        codec_definition(ctx.catalog, &property.codec, CodecKind::Property),
                    );
                }
                ui.end_row();
            });
    });

    widgets::control_group_fill(ui, "Polling & history log", |ui| {
        let previous_poll = previous_property
            .as_ref()
            .and_then(|property| property.poll);
        let previous_poll_text = previous_poll.map(format_duration_ms);
        let poll_text = editor
            .poll_text
            .entry(key.to_string())
            .or_insert_with(|| format_duration_ms(property.poll.unwrap_or(30_000)));
        let mut poll_enabled = property.poll.is_some();
        let poll_key = format!("poll:{key}");
        if fields::optional_duration(
            ui,
            theme,
            &mut poll_enabled,
            poll_text,
            previous_poll_text.as_deref(),
            "Poll",
            "30 s",
            std::time::Duration::from_millis(100),
            true,
            None,
        ) {
            if poll_enabled {
                match HumanDuration::from_str(poll_text.trim()) {
                    Ok(duration) => {
                        property.poll =
                            Some(duration.as_std().as_millis().clamp(100, 86_400_000) as u64);
                        editor.invalid_fields.remove(&poll_key);
                    }
                    Err(_) => {
                        editor.invalid_fields.insert(poll_key.clone());
                    }
                }
            } else {
                property.poll = None;
                editor.invalid_fields.remove(&poll_key);
            }
        }
        if editor.invalid_fields.contains(&poll_key) {
            ui.label(
                RichText::new("Poll must be a valid duration such as 30 s.")
                    .small()
                    .color(palette.red),
            );
        }
        let previous_history = previous_property
            .as_ref()
            .is_some_and(|property| property.history);
        let mut history = property.history;
        if fields::checkbox_with_hover(
            ui,
            theme,
            &mut history,
            "Save to history log",
            previous_history,
            Some("Append this property's records to the thing's segmented history log"),
        ) {
            property.history = history;
        }
        ui.label(
            RichText::new(
                "Polling is optional; leave unchecked for listen-only or manual polling.",
            )
            .small()
            .color(palette.muted),
        );
    });

    let configuration_enum_hint = configuration_enum_hint(editor, &property);
    widgets::control_group_fill(ui, "Codec & parameters", |ui| {
        codec_params_ui(
            ui,
            theme,
            ctx.catalog,
            &property.codec,
            CodecKind::Property,
            &item_prefix,
            &mut property.params,
            &previous_params,
            configuration_enum_hint,
        );
    });

    if duplicate {
        if let Some(draft) = editor.draft.as_mut() {
            draft.properties.insert(key.to_string(), property);
        }
        duplicate_property(editor, key);
        return;
    }
    if remove {
        let next_nav = if names.len() > 1 {
            let neighbor = if index + 1 < names.len() {
                names[index + 1].clone()
            } else {
                names[index - 1].clone()
            };
            ThingNav::Property(neighbor)
        } else {
            ThingNav::Section(ThingSection::Properties)
        };
        if let Some(draft) = editor.draft.as_mut() {
            draft.properties.remove(key);
            draft.property_order.retain(|name| name != key);
        }
        editor.poll_text.remove(key);
        editor.invalid_fields.remove(&format!("poll:{key}"));
        editor.forget_baseline_key(2, key);
        editor.select_nav(next_nav);
        return;
    }
    if move_delta != 0
        && let Some(draft) = editor.draft.as_mut()
    {
        move_capability_order(
            &mut draft.property_order,
            &draft.properties,
            key,
            move_delta,
        );
    }
    if let Some(new_key) = rename_key {
        if let Some(draft) = editor.draft.as_mut()
            && let Some(removed) = draft.properties.remove(key)
        {
            draft.properties.insert(new_key.clone(), removed);
            replace_order_key(&mut draft.property_order, key, &new_key);
        }
        if let Some(text) = editor.poll_text.remove(key) {
            editor.poll_text.insert(new_key.clone(), text);
        }
        let old_poll_key = format!("poll:{key}");
        if editor.invalid_fields.remove(&old_poll_key) {
            editor.invalid_fields.insert(format!("poll:{new_key}"));
        }
        editor.record_rename(2, key, &new_key);
        editor.rename_nav(ThingNav::Property(new_key));
        return;
    }
    if let Some(draft) = editor.draft.as_mut() {
        draft.properties.insert(key.to_string(), property);
    }
}

fn thing_action_detail(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
    key: &str,
) {
    let Some(mut action) = editor
        .draft
        .as_ref()
        .and_then(|draft| draft.actions.get(key))
        .cloned()
    else {
        return;
    };
    let baseline_key = editor.baseline_key(3, key);
    let previous_action = editor
        .baseline
        .as_ref()
        .and_then(|draft| draft.actions.get(&baseline_key))
        .cloned();
    let item_prefix = format!("action:{}", editor.nav_scroll_revision);
    let names = editor
        .draft
        .as_ref()
        .map(|draft| ordered_capability_names(&draft.action_order, &draft.actions))
        .unwrap_or_default();
    let index = names.iter().position(|name| name == key).unwrap_or(0);
    let previous_params = previous_action
        .as_ref()
        .filter(|previous| previous.codec == action.codec)
        .map(|previous| previous.params.clone())
        .unwrap_or_default();
    let binding_items: Vec<(String, String)> = editor
        .draft
        .as_ref()
        .map(|draft| {
            draft
                .bindings
                .keys()
                .map(|name| (name.clone(), name.clone()))
                .collect()
        })
        .unwrap_or_default();
    let codec_items = codec_catalog_choices(ctx.catalog, CodecKind::Action);
    let mut key_text = key.to_string();
    let mut rename_key: Option<String> = None;
    let mut remove = false;
    let mut move_delta = 0isize;

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("Action {key}")).strong());
        if ui
            .add_enabled(index > 0, egui::Button::new("Up").small())
            .on_hover_text("Move this action earlier")
            .clicked()
        {
            move_delta = -1;
        }
        if ui
            .add_enabled(index + 1 < names.len(), egui::Button::new("Down").small())
            .on_hover_text("Move this action later")
            .clicked()
        {
            move_delta = 1;
        }
        if ui.small_button("Remove").clicked() {
            remove = true;
        }
    });
    ui.add_space(4.0);

    widgets::control_group_fill(ui, "Details", |ui| {
        egui::Grid::new("thing-action-grid")
            .num_columns(2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                widgets::field_label(ui, theme, "Key");
                widgets::field_with_note(
                    ui,
                    theme,
                    "Unique capability key: lowercase start, letters, digits, or underscore.",
                    |ui| {
                        if fields::text(ui, theme, &mut key_text, &baseline_key, "", 160.0) {
                            let name = key_text.trim();
                            if !name.is_empty()
                                && name != key
                                && !editor.draft.as_ref().is_some_and(|draft| {
                                    draft.properties.contains_key(name)
                                        || draft.actions.contains_key(name)
                                        || draft.events.contains_key(name)
                                })
                            {
                                rename_key = Some(name.to_string());
                            }
                        }
                    },
                );
                ui.end_row();

                widgets::field_label(ui, theme, "Title");
                let previous_title = previous_action
                    .as_ref()
                    .and_then(|action| action.title.clone())
                    .unwrap_or_default();
                let mut title = action.title.clone().unwrap_or_default();
                widgets::field_with_note(ui, theme, "Optional label.", |ui| {
                    if fields::text(ui, theme, &mut title, &previous_title, "", 320.0) {
                        action.title = (!title.trim().is_empty()).then(|| title.clone());
                    }
                });
                ui.end_row();

                widgets::field_label(ui, theme, "Description");
                let previous_description = previous_action
                    .as_ref()
                    .and_then(|action| action.description.clone())
                    .unwrap_or_default();
                let mut description = action.description.clone().unwrap_or_default();
                widgets::field_with_note(ui, theme, "Optional description.", |ui| {
                    if fields::text(
                        ui,
                        theme,
                        &mut description,
                        &previous_description,
                        "",
                        420.0,
                    ) {
                        action.description =
                            (!description.trim().is_empty()).then(|| description.clone());
                    }
                });
                ui.end_row();

                widgets::field_label(ui, theme, "Binding");
                let previous_binding = previous_action
                    .as_ref()
                    .map(|action| action.binding.clone());
                let mut binding_choice = action.binding.clone();
                fields::with_reset(
                    ui,
                    theme,
                    &mut binding_choice,
                    previous_binding.as_ref(),
                    |binding| binding.clone(),
                    |ui, binding| {
                        let mut choice = (!binding.is_empty()).then(|| binding.clone());
                        widgets::searchable_combo(
                            ui,
                            "thing-action-binding",
                            if binding.is_empty() {
                                "Select binding".to_string()
                            } else {
                                binding.clone()
                            },
                            180.0,
                            &mut choice,
                            ComboOptions {
                                any_label: None,
                                emphasize: &[],
                            },
                            &binding_items,
                        );
                        if let Some(id) = choice {
                            *binding = id;
                        }
                    },
                );
                action.binding = binding_choice;
                ui.end_row();

                widgets::field_label(ui, theme, "Codec");
                let previous_codec = previous_action.as_ref().map(|action| action.codec.clone());
                let old_codec = action.codec.clone();
                let mut codec_choice = action.codec.clone();
                fields::with_reset(
                    ui,
                    theme,
                    &mut codec_choice,
                    previous_codec.as_ref(),
                    |codec| codec.clone(),
                    |ui, codec| {
                        let mut choice = (!codec.is_empty()).then(|| codec.clone());
                        widgets::searchable_combo(
                            ui,
                            "thing-action-codec",
                            if codec.is_empty() {
                                "Select action codec".to_string()
                            } else {
                                codec.clone()
                            },
                            190.0,
                            &mut choice,
                            ComboOptions {
                                any_label: None,
                                emphasize: &[],
                            },
                            &codec_items,
                        );
                        if let Some(id) = choice {
                            *codec = id;
                        }
                    },
                );
                action.codec = codec_choice;
                if action.codec != old_codec {
                    reset_params_for_codec(
                        &mut action.params,
                        codec_definition(ctx.catalog, &action.codec, CodecKind::Action),
                    );
                }
                ui.end_row();
            });
    });

    widgets::control_group_fill(ui, "Codec & parameters", |ui| {
        codec_params_ui(
            ui,
            theme,
            ctx.catalog,
            &action.codec,
            CodecKind::Action,
            &item_prefix,
            &mut action.params,
            &previous_params,
            false,
        );
    });

    if remove {
        let next_nav = if names.len() > 1 {
            let neighbor = if index + 1 < names.len() {
                names[index + 1].clone()
            } else {
                names[index - 1].clone()
            };
            ThingNav::Action(neighbor)
        } else {
            ThingNav::Section(ThingSection::Actions)
        };
        if let Some(draft) = editor.draft.as_mut() {
            draft.actions.remove(key);
            draft.action_order.retain(|name| name != key);
        }
        editor.forget_baseline_key(3, key);
        editor.select_nav(next_nav);
        return;
    }
    if move_delta != 0
        && let Some(draft) = editor.draft.as_mut()
    {
        move_capability_order(&mut draft.action_order, &draft.actions, key, move_delta);
    }
    if let Some(new_key) = rename_key {
        if let Some(draft) = editor.draft.as_mut()
            && let Some(removed) = draft.actions.remove(key)
        {
            draft.actions.insert(new_key.clone(), removed);
            replace_order_key(&mut draft.action_order, key, &new_key);
        }
        editor.record_rename(3, key, &new_key);
        editor.rename_nav(ThingNav::Action(new_key));
        return;
    }
    if let Some(draft) = editor.draft.as_mut() {
        draft.actions.insert(key.to_string(), action);
    }
}

fn thing_event_detail(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
    key: &str,
) {
    let Some(mut event) = editor
        .draft
        .as_ref()
        .and_then(|draft| draft.events.get(key))
        .cloned()
    else {
        return;
    };
    let baseline_key = editor.baseline_key(4, key);
    let previous_event = editor
        .baseline
        .as_ref()
        .and_then(|draft| draft.events.get(&baseline_key))
        .cloned();
    let item_prefix = format!("event:{}", editor.nav_scroll_revision);
    let names = editor
        .draft
        .as_ref()
        .map(|draft| ordered_capability_names(&draft.event_order, &draft.events))
        .unwrap_or_default();
    let index = names.iter().position(|name| name == key).unwrap_or(0);
    let previous_params = previous_event
        .as_ref()
        .filter(|previous| previous.codec == event.codec)
        .map(|previous| previous.params.clone())
        .unwrap_or_default();
    let binding_items: Vec<(String, String)> = editor
        .draft
        .as_ref()
        .map(|draft| {
            draft
                .bindings
                .keys()
                .map(|name| (name.clone(), name.clone()))
                .collect()
        })
        .unwrap_or_default();
    let codec_items = codec_catalog_choices(ctx.catalog, CodecKind::Event);
    let mut key_text = key.to_string();
    let mut rename_key: Option<String> = None;
    let mut remove = false;
    let mut move_delta = 0isize;

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("Event {key}")).strong());
        if ui
            .add_enabled(index > 0, egui::Button::new("Up").small())
            .on_hover_text("Move this event earlier")
            .clicked()
        {
            move_delta = -1;
        }
        if ui
            .add_enabled(index + 1 < names.len(), egui::Button::new("Down").small())
            .on_hover_text("Move this event later")
            .clicked()
        {
            move_delta = 1;
        }
        if ui.small_button("Remove").clicked() {
            remove = true;
        }
    });
    ui.add_space(4.0);

    widgets::control_group_fill(ui, "Details", |ui| {
        egui::Grid::new("thing-event-grid")
            .num_columns(2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                widgets::field_label(ui, theme, "Key");
                widgets::field_with_note(
                    ui,
                    theme,
                    "Unique capability key: lowercase start, letters, digits, or underscore.",
                    |ui| {
                        if fields::text(ui, theme, &mut key_text, &baseline_key, "", 160.0) {
                            let name = key_text.trim();
                            if !name.is_empty()
                                && name != key
                                && !editor.draft.as_ref().is_some_and(|draft| {
                                    draft.properties.contains_key(name)
                                        || draft.actions.contains_key(name)
                                        || draft.events.contains_key(name)
                                })
                            {
                                rename_key = Some(name.to_string());
                            }
                        }
                    },
                );
                ui.end_row();

                widgets::field_label(ui, theme, "Title");
                let previous_title = previous_event
                    .as_ref()
                    .and_then(|event| event.title.clone())
                    .unwrap_or_default();
                let mut title = event.title.clone().unwrap_or_default();
                widgets::field_with_note(ui, theme, "Optional label.", |ui| {
                    if fields::text(ui, theme, &mut title, &previous_title, "", 320.0) {
                        event.title = (!title.trim().is_empty()).then(|| title.clone());
                    }
                });
                ui.end_row();

                widgets::field_label(ui, theme, "Description");
                let previous_description = previous_event
                    .as_ref()
                    .and_then(|event| event.description.clone())
                    .unwrap_or_default();
                let mut description = event.description.clone().unwrap_or_default();
                widgets::field_with_note(ui, theme, "Optional description.", |ui| {
                    if fields::text(
                        ui,
                        theme,
                        &mut description,
                        &previous_description,
                        "",
                        420.0,
                    ) {
                        event.description =
                            (!description.trim().is_empty()).then(|| description.clone());
                    }
                });
                ui.end_row();

                widgets::field_label(ui, theme, "Binding");
                let previous_binding = previous_event.as_ref().map(|event| event.binding.clone());
                let mut binding_choice = event.binding.clone();
                fields::with_reset(
                    ui,
                    theme,
                    &mut binding_choice,
                    previous_binding.as_ref(),
                    |binding| binding.clone(),
                    |ui, binding| {
                        let mut choice = (!binding.is_empty()).then(|| binding.clone());
                        widgets::searchable_combo(
                            ui,
                            "thing-event-binding",
                            if binding.is_empty() {
                                "Select binding".to_string()
                            } else {
                                binding.clone()
                            },
                            180.0,
                            &mut choice,
                            ComboOptions {
                                any_label: None,
                                emphasize: &[],
                            },
                            &binding_items,
                        );
                        if let Some(id) = choice {
                            *binding = id;
                        }
                    },
                );
                event.binding = binding_choice;
                ui.end_row();

                widgets::field_label(ui, theme, "Codec");
                let previous_codec = previous_event.as_ref().map(|event| event.codec.clone());
                let old_codec = event.codec.clone();
                let mut codec_choice = event.codec.clone();
                fields::with_reset(
                    ui,
                    theme,
                    &mut codec_choice,
                    previous_codec.as_ref(),
                    |codec| codec.clone(),
                    |ui, codec| {
                        let mut choice = (!codec.is_empty()).then(|| codec.clone());
                        widgets::searchable_combo(
                            ui,
                            "thing-event-codec",
                            if codec.is_empty() {
                                "Select event codec".to_string()
                            } else {
                                codec.clone()
                            },
                            190.0,
                            &mut choice,
                            ComboOptions {
                                any_label: None,
                                emphasize: &[],
                            },
                            &codec_items,
                        );
                        if let Some(id) = choice {
                            *codec = id;
                        }
                    },
                );
                event.codec = codec_choice;
                if event.codec != old_codec {
                    reset_params_for_codec(
                        &mut event.params,
                        codec_definition(ctx.catalog, &event.codec, CodecKind::Event),
                    );
                }
                ui.end_row();
            });
    });

    widgets::control_group_fill(ui, "Codec & event data", |ui| {
        codec_params_ui(
            ui,
            theme,
            ctx.catalog,
            &event.codec,
            CodecKind::Event,
            &item_prefix,
            &mut event.params,
            &previous_params,
            false,
        );
    });

    if remove {
        let next_nav = if names.len() > 1 {
            let neighbor = if index + 1 < names.len() {
                names[index + 1].clone()
            } else {
                names[index - 1].clone()
            };
            ThingNav::Event(neighbor)
        } else {
            ThingNav::Section(ThingSection::Events)
        };
        if let Some(draft) = editor.draft.as_mut() {
            draft.events.remove(key);
            draft.event_order.retain(|name| name != key);
        }
        editor.forget_baseline_key(4, key);
        editor.select_nav(next_nav);
        return;
    }
    if move_delta != 0
        && let Some(draft) = editor.draft.as_mut()
    {
        move_capability_order(&mut draft.event_order, &draft.events, key, move_delta);
    }
    if let Some(new_key) = rename_key {
        if let Some(draft) = editor.draft.as_mut()
            && let Some(removed) = draft.events.remove(key)
        {
            draft.events.insert(new_key.clone(), removed);
            replace_order_key(&mut draft.event_order, key, &new_key);
        }
        editor.record_rename(4, key, &new_key);
        editor.rename_nav(ThingNav::Event(new_key));
        return;
    }
    if let Some(draft) = editor.draft.as_mut() {
        draft.events.insert(key.to_string(), event);
    }
}

fn thing_detail_content(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    editor: &mut ThingEditor,
    ctx: &ThingEditorContext<'_>,
) {
    match editor.nav.clone() {
        ThingNav::Section(ThingSection::General) => thing_general_section(ui, theme, editor, ctx),
        ThingNav::Section(ThingSection::Bindings) => {
            thing_bindings_overview(ui, theme, editor, ctx)
        }
        ThingNav::Section(ThingSection::Properties) => {
            thing_capability_overview(ui, theme, editor, ctx, CodecKind::Property)
        }
        ThingNav::Section(ThingSection::Actions) => {
            thing_capability_overview(ui, theme, editor, ctx, CodecKind::Action)
        }
        ThingNav::Section(ThingSection::Events) => {
            thing_capability_overview(ui, theme, editor, ctx, CodecKind::Event)
        }
        ThingNav::Section(ThingSection::Metadata) => thing_metadata_section(ui, theme, editor),
        ThingNav::Section(ThingSection::History) => thing_history_section(ui, theme, editor),
        ThingNav::Binding(key) => thing_binding_detail(ui, theme, editor, ctx, &key),
        ThingNav::Property(key) => thing_property_detail(ui, theme, editor, ctx, &key),
        ThingNav::Action(key) => thing_action_detail(ui, theme, editor, ctx, &key),
        ThingNav::Event(key) => thing_event_detail(ui, theme, editor, ctx, &key),
        ThingNav::Metadata(_) => thing_metadata_section(ui, theme, editor),
    }
}

fn editor_ui(app: &mut App, ui: &mut Ui) {
    let palette = app.palette();
    let theme = app.theme;
    let ready = app.gateway.phase() == crate::client::Phase::Ready;
    let Some(mut editor) = app.things.editor.take() else {
        return;
    };
    let validation = editor.parse();
    let validation_error = validation.as_ref().err().cloned();
    let header_error = validation_error
        .clone()
        .or_else(|| editor.editor_error.clone())
        .or_else(|| editor.error.clone());
    let mut keep = true;
    let mut close = false;
    let mut discard = false;
    let mut save = false;
    let dirty = editor.is_dirty();

    ui.horizontal(|ui| {
        if ui
            .add_enabled(!editor.saving, egui::Button::new("< Things"))
            .on_hover_text("Close the editor; unsaved changes are protected")
            .clicked()
        {
            if dirty {
                editor.error =
                    Some("Save or discard the changes before leaving the editor.".to_string());
            } else {
                close = true;
            }
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(if editor.is_new {
                "New thing"
            } else {
                "Edit thing"
            })
            .size(18.0)
            .strong(),
        );
        if !editor.is_new
            && let Some(draft) = &editor.draft
        {
            ui.label(RichText::new(&draft.id).small().color(palette.muted));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(dirty && !editor.saving, egui::Button::new("Discard"))
                .clicked()
            {
                discard = true;
            }
            ui.add_space(6.0);
            if ui
                .add_enabled(
                    ready && !editor.saving && validation_error.is_none(),
                    egui::Button::new("Save"),
                )
                .on_disabled_hover_text("Fix the validation error before saving")
                .clicked()
            {
                save = true;
            }
            ui.add_space(6.0);
            let toggle_label = if editor.raw_mode {
                "Form editor"
            } else {
                "Edit JSON"
            };
            if ui
                .add_enabled(
                    editor.draft.is_some() || editor.raw_mode,
                    egui::Button::new(toggle_label),
                )
                .clicked()
            {
                if editor.raw_mode {
                    match editor.sync_draft_from_raw() {
                        Ok(()) => editor.editor_error = None,
                        Err(error) => editor.editor_error = Some(error),
                    }
                } else {
                    editor.sync_raw_from_draft();
                    editor.raw_mode = true;
                    editor.invalid_fields.clear();
                }
            }
            if let Some(error) = &header_error {
                ui.add_space(12.0);
                ui.add(
                    egui::Label::new(RichText::new(error).color(palette.red).size(13.5)).truncate(),
                )
                .on_hover_text(error);
            }
        });
    });
    ui.separator();
    if !editor.validation_errors.is_empty() {
        widgets::banner(
            ui,
            app.theme,
            Tone::Error,
            "Loaded definition is invalid",
            Some(&editor.validation_errors.join(" · ")),
            |_ui| {},
        );
    }

    if editor.raw_mode || editor.draft.is_none() {
        let codecs: usize = app
            .things
            .catalog
            .as_ref()
            .map(|catalog| {
                catalog
                    .protocols
                    .iter()
                    .map(|protocol| protocol.codecs.len())
                    .sum()
            })
            .unwrap_or(0);
        ui.label(
            RichText::new(format!(
                "Edit the ThingDefinition JSON. {codecs} catalog codec(s) are available; Save calls things.add for new things and things.update for existing ones."
            ))
            .small()
            .color(palette.muted),
        );
        ui.add_space(4.0);
        let height = (ui.available_height() - 8.0).max(240.0);
        egui::ScrollArea::vertical()
            .id_salt("thing-editor-scroll")
            .auto_shrink([false, false])
            .show_focus_scroll(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut editor.text)
                        .font(egui::TextStyle::Monospace)
                        .code_editor()
                        .desired_rows(24)
                        .desired_width(f32::INFINITY)
                        .min_size(egui::vec2(ui.available_width(), height)),
                );
            });
    } else {
        let catalog = app.things.catalog.clone();
        let network_items = network_choices(app.networks.list.as_ref());
        let network_protocols = network_protocol_map(app.networks.list.as_ref());
        let network_services = network_service_map(app.networks.list.as_ref());
        let location_options = app.things.location_options();
        let scope_options = app.things.scope_options();
        let ctx = ThingEditorContext {
            catalog: catalog.as_ref(),
            network_items: &network_items,
            network_protocols: &network_protocols,
            network_services: &network_services,
            location_options: &location_options,
            scope_options: &scope_options,
            ready,
        };
        if let Some(probe) = editor.node_probe.as_mut() {
            probe.tick(Instant::now());
        }
        editor.reconcile_nav();
        ui.horizontal_top(|ui| {
            ui.set_min_width(ui.available_width());
            let nav_height = ui.available_height();
            ui.allocate_ui_with_layout(
                egui::vec2(THING_EDITOR_NAV_WIDTH, nav_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("thing-editor-nav")
                        .auto_shrink([false, false])
                        .show_focus_scroll(ui, |ui| {
                            thing_nav_tree(ui, &mut editor);
                        });
                },
            );
            ui.separator();
            let content_height = ui.available_height();
            let content_width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(content_width, content_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    if thing_nav_has_actions(&editor.nav) {
                        thing_detail_actions(ui, &mut editor, &ctx);
                        ui.separator();
                    }
                    let scroll_height = ui.available_height();
                    let nav_key = editor.nav_scroll_revision;
                    egui::ScrollArea::vertical()
                        .id_salt(("thing-editor-scroll", nav_key))
                        .max_height(scroll_height)
                        .auto_shrink([false, false])
                        .show_focus_scroll(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            thing_detail_content(ui, theme, &mut editor, &ctx);
                        });
                },
            );
        });
    }
    let mut pending_probe_send = None;
    if let Some(probe) = editor.node_probe.as_mut()
        && let Some(frame) = probe.pending_send.take()
    {
        probe.awaiting_since = Some(Instant::now());
        pending_probe_send = Some((probe.service.clone(), frame));
    }
    if let Some((service, frame)) = pending_probe_send {
        app.send_service_payload(&service, frame, None);
    }

    if close || discard {
        keep = false;
    }
    if save && let Ok(definition) = editor.parse() {
        editor.error = None;
        editor.editor_error = None;
        editor.validation_errors.clear();
        editor.saving = true;
        let is_new = editor.is_new;
        app.things.editor = Some(editor);
        app.save_thing(definition, is_new);
        return;
    }
    if keep {
        app.things.editor = Some(editor);
    } else {
        app.things.editor = None;
    }
}

// ---------------------------------------------------------------------------
// Thing log
// ---------------------------------------------------------------------------

fn thing_log_at(
    record_offset: u64,
    records: &[ThingLogRecord],
    index: usize,
) -> Option<&ThingLogRecord> {
    index
        .checked_sub(record_offset as usize)
        .and_then(|local| records.get(local))
}

fn ui_log(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let palette = app.palette();
    let Some(thing_id) = app.things.current_thing_id() else {
        app.close_thing_log();
        return;
    };
    let info = match &app.things.detail {
        Some(ThingDetail::Valid(info)) => Some(info.clone()),
        _ => None,
    };
    let title = info
        .as_ref()
        .map(|info| info.title.clone())
        .or_else(|| {
            app.things
                .things
                .iter()
                .find(|entry| entry.id.as_deref() == Some(thing_id.as_str()))
                .map(|entry| entry.display_title().to_string())
        })
        .unwrap_or_else(|| thing_id.clone());
    if app.dialog.is_none()
        && !ui.ctx().any_popup_open()
        && ui.input(|input| input.key_pressed(egui::Key::Escape))
    {
        app.things.clear_log_selection();
    }
    let total = usize::try_from(app.things.log_total).unwrap_or(usize::MAX);
    let mut back = false;
    let mut refresh = false;
    let mut purge = false;
    ui.horizontal(|ui| {
        if ui
            .add(egui::Button::new("<- Thing"))
            .on_hover_text("Back to thing details")
            .clicked()
        {
            back = true;
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Thing history log").size(18.0).strong());
        ui.label(RichText::new(&title).color(palette.muted));
        ui.label(RichText::new(&thing_id).small().color(palette.muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Close").clicked() {
                back = true;
            }
            ui.add_space(12.0);
            if ui
                .add_enabled(!app.things.log_loading, egui::Button::new("Refresh"))
                .clicked()
            {
                refresh = true;
            }
            ui.add_space(6.0);
            if ui
                .add_enabled(
                    !app.things.log_loading,
                    egui::Button::new("Purge history log"),
                )
                .on_hover_text("Delete saved records for this thing")
                .clicked()
            {
                purge = true;
            }
            ui.add_space(12.0);
            ui.label(
                RichText::new(if total == 0 {
                    "No records".to_string()
                } else {
                    format!("{total} records")
                })
                .small()
                .color(palette.muted),
            );
        });
    });
    if back {
        app.close_thing_log();
        return;
    }
    if refresh {
        app.refresh_thing_log();
    }
    if purge {
        app.things.confirm_purge_log = Some(thing_id.clone());
    }

    if let Some(error) = app.things.log_error.clone() {
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Could not load thing records",
            Some(&error),
            |ui| {
                if ui.button("Retry").clicked() {
                    app.refresh_thing_log();
                }
            },
        );
    }

    if let Some(purge_id) = app.things.confirm_purge_log.clone() {
        let detail = format!("Delete the saved property history log for thing '{purge_id}'?");
        match widgets::confirm_modal(
            ui.ctx(),
            theme,
            "purge-thing-log",
            "Purge thing history log",
            &detail,
            "Purge history log",
        ) {
            Some(true) => app.purge_thing_log(&purge_id),
            Some(false) => app.things.confirm_purge_log = None,
            None => {}
        }
    }

    thing_log_toolbar(app, ui, info.as_ref());
    ui.add_space(4.0);

    let units = app
        .things
        .catalog
        .as_ref()
        .map(|catalog| catalog.units.clone())
        .unwrap_or_default();
    let schemas: BTreeMap<String, ValueSchema> = info
        .as_ref()
        .map(|info| {
            info.properties
                .iter()
                .map(|(name, property)| (name.clone(), property.schema.clone()))
                .collect()
        })
        .unwrap_or_default();
    thing_log_context(app, ui, &schemas, &units);

    if app.things.log_records.is_empty() && total == 0 {
        if app.things.log_loading || app.things.log_window_loading {
            widgets::loading_state(ui, theme, "Loading thing records.");
        } else {
            widgets::empty_state(
                ui,
                theme,
                "No thing records",
                "Property changes and polls appear here when the history log is enabled for at least one property.",
            );
        }
        return;
    }

    egui::CentralPanel::default().show(ui, |ui| {
        let page = if app.things.log_visible_rows > 0 {
            app.things.log_visible_rows
        } else {
            widgets::visible_page_rows(ui, 42.0, 28.0)
        };
        let (mut selected, nav) = list::list_selection(
            ui,
            theme,
            "thing-log-list",
            app.things.log_selected,
            total,
            app.things.log_visible_start as usize,
            page,
            app.dialog.is_none(),
        );
        widgets::allow_text_selection(ui);
        let offset = app.things.log_window_offset;
        let records = app.things.log_records.clone();
        if let Some(index) = selected
            && thing_log_at(offset, &records, index).is_none()
        {
            app.request_thing_log_window(index as u64);
        }
        let mut clicked_selection = None;
        let mut selected_record = None;
        let mut first_visible = None;
        let mut last_visible = None;
        let mut open_message: Option<Uuid> = None;
        let list_height = ui.available_height();
        let height_changed = (app.things.log_list_height - list_height).abs() > 0.5;
        app.things.log_list_height = list_height;
        egui::ScrollArea::horizontal()
            .id_salt("thing-log-horizontal")
            .auto_shrink([false, true])
            .show_focus_scroll(ui, |ui| {
                ui.set_min_width(THING_LOG_MIN_WIDTH);
                let mut table = TableBuilder::new(ui)
                    .id_salt("thing-log-table")
                    .striped(true)
                    .resizable(true)
                    .sense(egui::Sense::hover())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(Column::initial(160.0).at_least(130.0))
                    .column(Column::initial(160.0).at_least(110.0))
                    .column(Column::initial(180.0).at_least(120.0))
                    .column(Column::initial(110.0).at_least(90.0))
                    .column(Column::remainder().at_least(260.0).clip(true));
                if app.things.log_scroll_to_top {
                    table = table.scroll_to_row(0, Some(egui::Align::TOP));
                } else if (nav.is_some() || height_changed)
                    && let Some(index) = selected
                {
                    table = table.scroll_to_row(index, None);
                }
                app.things.log_scroll_to_top = false;
                table
                    .header(28.0, |mut header| {
                        for title in ["Time", "Property", "Value", "Source", "Message ID"] {
                            header.col(|ui| {
                                ui.label(RichText::new(title).strong());
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(42.0, total, |mut row| {
                            let index = row.index();
                            if first_visible.is_none() {
                                first_visible = Some(index);
                            }
                            last_visible = Some(index);
                            let Some(record) = thing_log_at(offset, &records, index) else {
                                row.col(|ui| {
                                    ui.label(
                                        RichText::new("Loading.").small().color(palette.muted),
                                    );
                                });
                                for _ in 1..5 {
                                    row.col(|_| {});
                                }
                                return;
                            };
                            row.set_selected(selected == Some(index));
                            row.col(|ui| {
                                ui.label(
                                    RichText::new(model::format_datetime(record.time)).small(),
                                );
                            });
                            row.col(|ui| {
                                let label = info
                                    .as_ref()
                                    .and_then(|info| info.properties.get(&record.property))
                                    .and_then(|property| property.title.clone())
                                    .map(|title| format!("{title} ({})", record.property))
                                    .unwrap_or_else(|| record.property.clone());
                                ui.add(egui::Label::new(label.clone()).truncate())
                                    .on_hover_text(label);
                            });
                            row.col(|ui| {
                                let text = display_property_value(
                                    &record.value,
                                    schemas.get(&record.property),
                                    Some(&units),
                                );
                                ui.add(egui::Label::new(text.clone()).truncate())
                                    .on_hover_text(text);
                            });
                            row.col(|ui| {
                                ui.label(RichText::new(record.source.label()).color(
                                    crate::theme::source_color(Some(record.source), &palette),
                                ));
                            });
                            row.col(|ui| {
                                if let Some(message_id) = record.message_id {
                                    if ui
                                        .link(
                                            RichText::new(message_id.to_string())
                                                .monospace()
                                                .small(),
                                        )
                                        .on_hover_text("Show this message in the Messages list")
                                        .clicked()
                                    {
                                        open_message = Some(message_id);
                                    }
                                } else {
                                    ui.label(RichText::new("-").color(palette.muted));
                                }
                            });
                            let response = row.response();
                            if response.clicked() || widgets::row_clicked(&response) {
                                clicked_selection = Some(index);
                            }
                        });
                    });
            });

        if let (Some(first), Some(last)) = (first_visible, last_visible) {
            let window_start = app.things.log_window_offset;
            let window_end = window_start + app.things.log_records.len() as u64;
            let first = first as u64;
            let last = last as u64;
            if app.things.log_records.is_empty() || first < window_start || last >= window_end {
                let target = if first < window_start { first } else { last };
                app.request_thing_log_window(target);
            }
        }
        app.things.log_visible_start = first_visible.unwrap_or(0) as u64;
        app.things.log_visible_rows = match (first_visible, last_visible) {
            (Some(first), Some(last)) => last.saturating_sub(first).saturating_add(1),
            _ => 0,
        };

        if let Some(index) = clicked_selection {
            if app.things.log_selected == Some(index) {
                app.things.log_selected = None;
                app.things.log_context = None;
            } else {
                selected = Some(index);
                app.things.log_selected = selected;
                app.things.log_context = thing_log_at(offset, &records, index).cloned();
            }
        } else if nav.is_some() {
            app.things.log_selected = selected;
        }
        if let Some(nav) = nav
            && nav == ListNav::Activate
            && let Some(index) = selected
            && let Some(record) = thing_log_at(offset, &records, index)
        {
            selected_record = Some(record.clone());
        }
        if let Some(record) = selected_record {
            app.things.log_context = Some(record);
        } else if let Some(index) = app.things.log_selected
            && let Some(record) = thing_log_at(offset, &records, index)
        {
            app.things.log_context = Some(record.clone());
        }
        if let Some(id) = open_message {
            app.locate_message(id);
        }
    });
}

fn thing_log_toolbar(app: &mut App, ui: &mut Ui, info: Option<&ThingInfo>) {
    let palette = app.palette();
    let mut property_choices = Vec::new();
    let mut names = Vec::new();
    if let Some(info) = info {
        names.extend(ordered_capability_names(
            &info.property_order,
            &info.properties,
        ));
    }
    for record in &app.things.log_records {
        if !names.contains(&record.property) {
            names.push(record.property.clone());
        }
    }
    for name in names {
        let label = info
            .and_then(|info| info.properties.get(&name))
            .and_then(|property| property.title.clone())
            .map(|title| format!("{title} ({name})"))
            .unwrap_or_else(|| name.clone());
        property_choices.push((name, label));
    }
    ui.horizontal_wrapped(|ui| {
        ui.label("Property");
        let current_property = app.things.log_filters.property.clone();
        let selected_text = current_property
            .as_ref()
            .and_then(|property| {
                property_choices
                    .iter()
                    .find(|(value, _)| value == property)
                    .map(|(_, label)| label.clone())
            })
            .unwrap_or_else(|| "All properties".to_string());
        let mut property = current_property.clone();
        widgets::searchable_combo(
            ui,
            "thing-log-property",
            selected_text,
            240.0,
            &mut property,
            ComboOptions {
                any_label: Some("All properties"),
                emphasize: &[],
            },
            &property_choices,
        );
        let property_changed = property != current_property;
        app.things.log_filters.property = property;

        ui.label("Period");
        let period_changed = widgets::period_combo(
            ui,
            "thing-log-period",
            &mut app.things.log_filters.period_hours,
        );

        ui.label("Source");
        let current_source = app.things.log_filters.source;
        let mut source = current_source;
        egui::ComboBox::from_id_salt("thing-log-source")
            .selected_text(source.map(StateSource::label).unwrap_or("Any"))
            .show_ui(ui, |ui| {
                if ui.selectable_label(source.is_none(), "Any").clicked() {
                    source = None;
                }
                for candidate in StateSource::ALL {
                    if ui
                        .selectable_label(source == Some(candidate), candidate.label())
                        .clicked()
                    {
                        source = Some(candidate);
                    }
                }
            });
        let source_changed = source != current_source;
        app.things.log_filters.source = source;

        if app.things.log_loading || app.things.log_window_loading {
            ui.spinner();
        }
        if property_changed || period_changed || source_changed {
            app.refresh_thing_log();
        } else if app.things.log_filters.property.is_some()
            || app.things.log_filters.source.is_some()
            || app.things.log_filters.period_hours != 24
        {
            ui.label(
                RichText::new("Filtered view")
                    .size(13.5)
                    .color(palette.muted),
            );
        }
    });
}

fn thing_log_context(
    app: &mut App,
    ui: &mut Ui,
    schemas: &BTreeMap<String, ValueSchema>,
    units: &BTreeMap<String, UnitDef>,
) {
    let Some(record) = app.things.log_context.clone() else {
        return;
    };
    let theme = app.theme;
    let palette = app.palette();
    let mut close = false;
    let mut open_original = None;
    let max_height = (ui.available_height() - 160.0).max(140.0);
    let value = display_property_value(&record.value, schemas.get(&record.property), Some(units));
    let record_json = serde_json::to_string_pretty(&record).unwrap_or_default();
    egui::Panel::bottom("hodeco-thing-log-context")
        .resizable(true)
        .default_size(230.0)
        .min_size(140.0)
        .max_size(max_height)
        .show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} / {} / {}",
                        record.thing,
                        record.property,
                        record.source.label()
                    ))
                    .strong(),
                );
                ui.separator();
                ui.label(RichText::new(model::format_datetime(record.time)).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    if ui
                        .add_enabled(
                            record.message_id.is_some(),
                            egui::Button::new("Show in Messages"),
                        )
                        .clicked()
                    {
                        open_original = record.message_id;
                    }
                    if ui.button("Copy value").clicked() {
                        ui.ctx().copy_text(value.clone());
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Record ID").size(13.5).color(palette.muted));
                ui.label(RichText::new(record.id.to_string()).monospace().size(14.0));
                ui.separator();
                ui.label(RichText::new("Message ID").size(13.5).color(palette.muted));
                if let Some(message_id) = record.message_id {
                    if ui
                        .link(RichText::new(message_id.to_string()).monospace().size(14.0))
                        .on_hover_text("Show this message in the Messages list")
                        .clicked()
                    {
                        open_original = Some(message_id);
                    }
                } else {
                    ui.label(RichText::new("-").color(palette.muted));
                }
            });
            ui.separator();
            let width = ui.available_width();
            egui::ScrollArea::both()
                .id_salt("thing-log-context-scroll")
                .auto_shrink([false, false])
                .show_focus_scroll(ui, |ui| {
                    ui.set_max_width(width);
                    egui::Grid::new("thing-log-context-grid")
                        .num_columns(2)
                        .spacing([18.0, 5.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Thing").size(13.5).color(palette.muted));
                            ui.label(&record.thing);
                            ui.end_row();
                            ui.label(RichText::new("Property").size(13.5).color(palette.muted));
                            ui.label(&record.property);
                            ui.end_row();
                            ui.label(RichText::new("Value").size(13.5).color(palette.muted));
                            ui.label(RichText::new(&value).strong());
                            ui.end_row();
                            ui.label(RichText::new("Source").size(13.5).color(palette.muted));
                            ui.label(
                                RichText::new(record.source.label()).color(
                                    crate::theme::source_color(Some(record.source), &palette),
                                ),
                            );
                            ui.end_row();
                            ui.label(RichText::new("Time").size(13.5).color(palette.muted));
                            ui.label(model::format_datetime(record.time));
                            ui.end_row();
                        });
                    ui.add_space(6.0);
                    widgets::copy_field(ui, theme, "Record JSON", &record_json, true);
                });
        });
    if close {
        app.things.clear_log_selection();
    }
    if let Some(id) = open_original {
        app.locate_message(id);
    }
}

// ---------------------------------------------------------------------------
// Live events
// ---------------------------------------------------------------------------

pub(crate) fn ui_events(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let palette = app.palette();
    if app.dialog.is_none()
        && !ui.ctx().any_popup_open()
        && ui.input(|input| input.key_pressed(egui::Key::Escape))
    {
        app.things.event_selected = None;
    }
    let total = app.things.events.len();
    let filtered = app.things.filtered_events();
    let visible = filtered.len();
    let subtitle =
        if app.things.event_thing_filter.is_some() || app.things.event_type_filter.is_some() {
            format!("{visible} of {total} events")
        } else {
            format!("{total} events")
        };
    let mut clear = false;
    widgets::page_header(ui, theme, "Thing events", Some(&subtitle), |ui| {
        let has_events = !app.things.events.is_empty();
        let response = ui.add_enabled(has_events, egui::Button::new("Clear"));
        if has_events {
            widgets::record_focus_response(ui, &response);
        }
        if response.clicked() {
            clear = true;
        }
    });
    if clear {
        app.things.events.clear();
        app.things.event_selected = None;
        app.things.event_at_bottom = true;
        app.things.event_scroll_to_bottom = true;
        app.things.event_visible_rows = 0;
        app.things.event_visible_start = 0;
    }

    let thing_choices = app.things.event_thing_choices();
    let previous_thing = app.things.event_thing_filter.clone();
    let previous_type = app.things.event_type_filter;
    ui.horizontal_wrapped(|ui| {
        ui.label("Thing");
        let current_thing = app.things.event_thing_filter.clone();
        let thing_text = current_thing
            .clone()
            .unwrap_or_else(|| "All things".to_string());
        let mut thing_choice = current_thing.clone();
        widgets::searchable_combo(
            ui,
            "thing-event-thing-filter",
            thing_text,
            220.0,
            &mut thing_choice,
            ComboOptions {
                any_label: Some("All things"),
                emphasize: &[],
            },
            &thing_choices,
        );
        if thing_choice != current_thing {
            app.things.event_thing_filter = thing_choice;
        }

        ui.add_space(12.0);
        ui.label("Type");
        let current_type = app.things.event_type_filter;
        let type_text = current_type
            .map(ThingEventKind::label)
            .unwrap_or("All types");
        let type_response = egui::ComboBox::from_id_salt("thing-event-type-filter")
            .selected_text(type_text)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(current_type.is_none(), "All types")
                    .clicked()
                {
                    app.things.event_type_filter = None;
                }
                for kind in ThingEventKind::ALL {
                    if ui
                        .selectable_label(current_type == Some(kind), kind.label())
                        .clicked()
                    {
                        app.things.event_type_filter = Some(kind);
                    }
                }
            });
        widgets::record_focus_response(ui, &type_response.response);
        ui.add_space(8.0);
        ui.label(
            RichText::new("Live notifications are kept in memory for this connection.")
                .small()
                .color(palette.muted),
        );
    });
    if app.things.event_thing_filter != previous_thing
        || app.things.event_type_filter != previous_type
    {
        app.things.event_selected = None;
        app.things.event_at_bottom = true;
        app.things.event_scroll_to_bottom = true;
        app.things.event_visible_rows = 0;
        app.things.event_visible_start = 0;
    }
    ui.add_space(6.0);

    let events = app.things.filtered_events();
    if events.is_empty() {
        let (title, detail) = if total == 0 {
            (
                "No thing events yet",
                "Property changes, thing events, and status changes appear here as they arrive.",
            )
        } else {
            (
                "No events match the current filter",
                "Change the thing or type filter to see more events.",
            )
        };
        widgets::empty_state(ui, theme, title, detail);
        return;
    }

    widgets::suspend_focus_chain(ui.ctx());
    thing_event_context(app, ui);
    widgets::resume_focus_chain(ui.ctx());

    let mut event_row_focus = Vec::new();
    egui::CentralPanel::default().show(ui, |ui| {
        let table_height =
            (ui.available_height() - 28.0 - ui.spacing().scroll.bar_width).max(120.0);
        let page = if app.things.event_visible_rows > 0 {
            app.things.event_visible_rows
        } else {
            ((table_height / (42.0 + ui.spacing().item_spacing.y))
                .floor()
                .max(1.0)) as usize
        };
        let (mut selected, nav) = list::list_selection(
            ui,
            theme,
            "thing-events-list",
            app.things.event_selected,
            events.len(),
            0,
            page,
            app.dialog.is_none(),
        );
        widgets::allow_text_selection(ui);
        let mut clicked_selection = None;
        let mut first_visible = None;
        let mut last_visible = None;
        let mut open_message: Option<Uuid> = None;
        // Like the message and history lists, auto-follow new events only
        // while no event is selected; a selected row must stay put when new
        // events arrive at the bottom. Request the scroll once per new event
        // and skip it entirely when the rows already fit in the viewport, so a
        // short list's last row does not get re-scrolled every frame.
        let follow_bottom = app.things.event_selected.is_none()
            && (app.things.event_visible_rows == 0 || app.things.event_at_bottom);
        let row_stride = 42.0 + ui.spacing().item_spacing.y;
        let content_fits = events.len() as f32 * row_stride <= table_height;
        let scroll_to_bottom = follow_bottom
            && !content_fits
            && (app.things.event_visible_rows == 0 || app.things.event_scroll_to_bottom);
        app.things.event_scroll_to_bottom = false;
        app.things.event_list_height = ui.available_height();

        let width = ui.available_width().max(320.0);
        let time_width = (width * 0.17).clamp(112.0, 150.0);
        let type_width = (width * 0.14).clamp(126.0, 140.0);
        let thing_width = (width * 0.13).clamp(88.0, 145.0);
        let name_width = (width * 0.10).clamp(64.0, 115.0);
        let details_width = (width * 0.20).clamp(110.0, 280.0);

        let mut table = TableBuilder::new(ui)
            .id_salt("thing-events-table")
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::hover())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(time_width).clip(true))
            .column(Column::initial(type_width).clip(true))
            .column(Column::initial(thing_width).clip(true))
            .column(Column::initial(name_width).clip(true))
            .column(Column::initial(details_width).clip(true))
            // Take the remaining width and keep the full UUID link readable.
            .column(Column::remainder().at_least(250.0).clip(true));
        if nav.is_some()
            && let Some(index) = selected
        {
            table = table.scroll_to_row(index, None);
        } else if scroll_to_bottom && !events.is_empty() {
            table = table.scroll_to_row(events.len() - 1, Some(egui::Align::BOTTOM));
        }
        table
            .max_scroll_height(table_height)
            .header(28.0, |mut header| {
                for title in [
                    "Time",
                    "Type",
                    "Thing",
                    "Name",
                    "Details",
                    "Source / Message ID",
                ] {
                    header.col(|ui| {
                        ui.label(RichText::new(title).strong());
                    });
                }
            })
            .body(|body| {
                body.rows(42.0, events.len(), |mut row| {
                    let index = row.index();
                    if first_visible.is_none() {
                        first_visible = Some(index);
                    }
                    last_visible = Some(index);
                    let event = &events[index];
                    row.set_selected(selected == Some(index));
                    row.col(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(model::format_datetime(event.time)).small(),
                            )
                            .truncate(),
                        )
                        .on_hover_text(model::format_datetime(event.time));
                    });
                    row.col(|ui| {
                        widgets::chip(ui, theme, event.kind.label(), event.kind.tone());
                    });
                    row.col(|ui| {
                        ui.add(egui::Label::new(event.thing.clone()).truncate())
                            .on_hover_text(&event.thing);
                    });
                    row.col(|ui| {
                        ui.add(egui::Label::new(event.name.to_string()).truncate())
                            .on_hover_text(&event.name);
                    });
                    row.col(|ui| {
                        ui.add(egui::Label::new(event.detail.clone()).truncate())
                            .on_hover_text(&event.detail);
                    });
                    row.col(|ui| {
                        if let Some(source) = event.source {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(source.label())
                                        .color(crate::theme::source_color(Some(source), &palette)),
                                )
                                .truncate(),
                            );
                        } else if let Some(message_id) = event.message_id {
                            let full = message_id.to_string();
                            let link = ui
                                .link(RichText::new(&full).monospace().small())
                                .on_hover_text(format!(
                                    "Message {full} — click to show it in the Messages list"
                                ));
                            event_row_focus.push((index, link.id));
                            if link.clicked() {
                                open_message = Some(message_id);
                            }
                        } else {
                            ui.label(RichText::new("-").color(palette.muted));
                        }
                    });
                    let response = row.response();
                    if response.clicked() || widgets::row_clicked(&response) {
                        clicked_selection = Some(index);
                    }
                });
            });
        app.things.event_visible_start = first_visible.unwrap_or(0) as u64;
        app.things.event_visible_rows = match (first_visible, last_visible) {
            (Some(first), Some(last)) => last.saturating_sub(first).saturating_add(1),
            _ => 0,
        };
        app.things.event_at_bottom = events.is_empty()
            || last_visible.is_some_and(|last| last.saturating_add(1) >= events.len());
        if let Some(index) = clicked_selection {
            if app.things.event_selected == Some(index) {
                app.things.event_selected = None;
            } else {
                selected = Some(index);
                app.things.event_selected = selected;
            }
        } else if nav.is_some() {
            app.things.event_selected = selected;
        }
        if let Some(id) = open_message {
            app.locate_message(id);
        }
    });
    widgets::record_row_focus_controls(ui, app.things.event_selected, &event_row_focus);
    widgets::append_deferred_focus_chains(ui.ctx());
}

fn thing_event_context(app: &mut App, ui: &mut Ui) {
    let Some(index) = app.things.event_selected else {
        return;
    };
    let events = app.things.filtered_events();
    let Some(event) = events.get(index).cloned() else {
        app.things.event_selected = None;
        return;
    };
    let theme = app.theme;
    let palette = app.palette();
    let mut close = false;
    let mut open_original = None;
    let mut event_json_value = serde_json::json!({
        "time": event.time,
        "kind": event.kind.label(),
        "thing": event.thing,
        "name": event.name,
        "detail": event.detail,
        "source": event.source,
        "messageId": event.message_id,
    });
    if let Some(data) = &event.data {
        event_json_value["data"] = data.clone();
    }
    let event_json = serde_json::to_string_pretty(&event_json_value).unwrap_or_default();
    let max_height = (ui.available_height() - 160.0).max(140.0);
    egui::Panel::bottom("hodeco-thing-event-context")
        .resizable(true)
        .default_size(210.0)
        .min_size(140.0)
        .max_size(max_height)
        .show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                widgets::chip(ui, theme, event.kind.label(), event.kind.tone());
                ui.label(RichText::new(&event.thing).strong());
                ui.label(RichText::new(event.name.to_string()).monospace());
                ui.separator();
                ui.label(RichText::new(model::format_datetime(event.time)).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut right_focus = Vec::new();
                    let close_response = ui.button("Close");
                    right_focus.push(close_response.id);
                    if close_response.clicked() {
                        close = true;
                    }
                    let show_enabled = event.message_id.is_some();
                    let show_response =
                        ui.add_enabled(show_enabled, egui::Button::new("Show in Messages"));
                    if show_enabled {
                        right_focus.push(show_response.id);
                    }
                    if show_response.clicked() {
                        open_original = event.message_id;
                    }
                    let copy = ui.button("Copy details");
                    right_focus.push(copy.id);
                    if copy.clicked() {
                        ui.ctx().copy_text(event.detail.clone());
                    }
                    right_focus.reverse();
                    widgets::record_focus_ids(ui, right_focus);
                });
            });
            ui.separator();
            let width = ui.available_width();
            egui::ScrollArea::both()
                .id_salt("thing-event-context-scroll")
                .auto_shrink([false, false])
                .show_focus_scroll(ui, |ui| {
                    ui.set_max_width(width);
                    egui::Grid::new("thing-event-context-grid")
                        .num_columns(2)
                        .spacing([18.0, 5.0])
                        .show(ui, |ui| {
                            ui.label(RichText::new("Thing").size(13.5).color(palette.muted));
                            ui.label(&event.thing);
                            ui.end_row();
                            ui.label(RichText::new("Name").size(13.5).color(palette.muted));
                            ui.label(event.name.to_string());
                            ui.end_row();
                            ui.label(RichText::new("Details").size(13.5).color(palette.muted));
                            ui.label(&event.detail);
                            ui.end_row();
                            if let Some(source) = event.source {
                                ui.label(RichText::new("Source").size(13.5).color(palette.muted));
                                ui.label(
                                    RichText::new(source.label())
                                        .color(crate::theme::source_color(Some(source), &palette)),
                                );
                                ui.end_row();
                            }
                            if let Some(message_id) = event.message_id {
                                ui.label(
                                    RichText::new("Message ID").size(13.5).color(palette.muted),
                                );
                                let link = ui
                                    .link(RichText::new(message_id.to_string()).monospace())
                                    .on_hover_text("Show this message in the Messages list");
                                widgets::record_focus_response(ui, &link);
                                if link.clicked() {
                                    open_original = Some(message_id);
                                }
                                ui.end_row();
                            }
                        });
                    ui.add_space(6.0);
                    widgets::copy_field(ui, theme, "Event JSON", &event_json, true);
                });
        });
    if close {
        app.things.event_selected = None;
    }
    if let Some(id) = open_original {
        app.locate_message(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_contract::api::things::{InvalidThingRow, ThingPropertyInfo};
    use hodeco_contract::domain::unit_defs;
    use serde_json::json;

    #[test]
    fn formats_numbers_without_exponent_or_float_artifacts() {
        assert_eq!(format_value(&json!(64), None), "64");
        assert_eq!(format_value(&json!(64.0), None), "64");
        let temperature = ValueSchema::number().with_precision(1);
        assert_eq!(format_value(&json!(21.5), Some(&temperature)), "21.5");
        assert_eq!(format_value(&json!(21.0), Some(&temperature)), "21");
        assert_eq!(
            format_value(&json!(0.30000000000000004), Some(&temperature)),
            "0.3"
        );
        assert_eq!(format_value(&json!(0.0000001), None), "0.0000001");
    }

    #[test]
    fn formats_event_data_as_readable_fields() {
        assert_eq!(
            format_event_data(&json!({"scene": 2, "key": "pressed"})),
            "key: pressed, scene: 2"
        );
        assert_eq!(
            format_event_data(&json!({"active": true, "count": 3})),
            "active: true, count: 3"
        );
        assert_eq!(format_event_data(&json!("plain")), "plain");
    }

    #[test]
    fn formats_value_with_unit_symbol_from_catalog() {
        let units = unit_defs();
        let schema = ValueSchema::number().with_unit("celsius").with_precision(1);
        assert_eq!(
            display_property_value(&json!(21.5), Some(&schema), Some(&units)),
            "21.5 °C"
        );
        let integer_schema = ValueSchema::integer().with_unit("percent");
        assert_eq!(
            display_property_value(&json!(75), Some(&integer_schema), Some(&units)),
            "75 %"
        );
    }

    #[test]
    fn displays_resolved_enum_labels_for_configuration_values() {
        let params = BTreeMap::from([
            ("parameter".to_string(), json!(14)),
            (
                "options".to_string(),
                json!({"0": "White", "1": "Red", "2": "Green"}),
            ),
        ]);
        let schema = hodeco_zwave::resolve_codec("configuration", &params, CodecKind::Property)
            .unwrap()
            .schema
            .unwrap();
        assert_eq!(
            display_property_value(&json!(2), Some(&schema), None),
            "Green"
        );
        assert_eq!(display_property_value(&json!(9), Some(&schema), None), "9");
    }

    #[test]
    fn thing_editor_validates_json_and_binding_references() {
        let mut editor = ThingEditor::new_add();
        editor.raw_mode = true;
        editor.text = r#"{"title":""}"#.to_string();
        assert!(editor.parse().is_err());

        editor.text = r#"{
            "id": "test",
            "title": "Test",
            "properties": {
                "level": {
                    "binding": "missing",
                    "codec": "multilevelSwitch"
                }
            }
        }"#
        .to_string();
        let error = editor.parse().unwrap_err();
        assert!(error.contains("unknown binding"), "{error}");

        editor.text = r#"{
            "id": "test",
            "title": "Test",
            "bindings": {
                "main": {"network": "ZW", "node": 3}
            },
            "properties": {
                "level": {
                    "binding": "main",
                    "codec": "multilevelSwitch"
                }
            }
        }"#
        .to_string();
        let definition = editor.parse().unwrap();
        assert_eq!(definition.id, "test");
        assert!(definition.properties.contains_key("level"));
    }

    #[test]
    fn invalid_rows_get_stable_keys_and_display_titles() {
        let row = ThingListRow::Invalid(InvalidThingRow {
            id: Some("broken".to_string()),
            title: Some("Broken thing".to_string()),
            valid: false,
            errors: vec!["bad binding".to_string()],
            index: None,
        });
        let entry = ThingListEntry::from_row(row);
        assert_eq!(entry.key, "broken");
        assert!(entry.invalid);
        assert_eq!(entry.display_title(), "Broken thing");

        let row = ThingListRow::Invalid(InvalidThingRow {
            id: None,
            title: None,
            valid: false,
            errors: vec!["missing id".to_string()],
            index: Some(1),
        });
        let entry = ThingListEntry::from_row(row);
        assert_eq!(entry.key, "#invalid-1");
        assert_eq!(entry.display_title(), "Invalid thing #2");
    }

    #[test]
    fn event_ring_buffer_is_capped_and_filters_work() {
        let mut ui = ThingsUi::default();
        for index in 0..(THING_EVENT_CAP + 25) {
            ui.record_event(ThingEventEntry {
                time: chrono::Utc::now(),
                kind: if index % 2 == 0 {
                    ThingEventKind::PropertyChanged
                } else {
                    ThingEventKind::Event
                },
                thing: if index % 3 == 0 {
                    "hallway-dimmer".to_string()
                } else {
                    "office-sensor".to_string()
                },
                name: format!("name-{index}"),
                detail: String::new(),
                data: None,
                source: None,
                message_id: None,
            });
        }
        assert_eq!(ui.events.len(), THING_EVENT_CAP);
        assert_eq!(ui.filtered_events().len(), THING_EVENT_CAP);
        assert_eq!(
            ui.filtered_events()
                .first()
                .map(|event| event.name.as_str()),
            Some("name-25")
        );
        assert_eq!(
            ui.filtered_events().last().map(|event| event.name.as_str()),
            Some(format!("name-{}", THING_EVENT_CAP + 24).as_str())
        );
        ui.event_thing_filter = Some("hallway-dimmer".to_string());
        assert!(
            ui.filtered_events()
                .iter()
                .all(|event| event.thing == "hallway-dimmer")
        );
        ui.event_type_filter = Some(ThingEventKind::Event);
        assert!(
            ui.filtered_events()
                .iter()
                .all(|event| event.kind == ThingEventKind::Event)
        );
    }

    #[test]
    fn valid_row_conversion_keeps_summary_fields() {
        let row = ThingListRow::Valid(ThingSummary {
            id: "hallway-dimmer".to_string(),
            title: "Hallway dimmer".to_string(),
            location: Some("Hallway".to_string()),
            scopes: vec!["lighting".to_string()],
            metadata: Default::default(),
            networks: vec!["ZW".to_string()],
            properties: vec!["level".to_string()],
            actions: vec!["toggle".to_string()],
            events: Vec::new(),
        });
        let entry = ThingListEntry::from_row(row);
        assert_eq!(entry.key, "hallway-dimmer");
        assert!(!entry.invalid);
        assert_eq!(entry.summary.unwrap().properties, vec!["level"]);
    }

    fn property_info(name: &str, ops: Vec<CodecOp>, history: bool) -> ThingPropertyInfo {
        ThingPropertyInfo {
            title: Some(name.to_string()),
            description: None,
            poll: Some(30_000),
            history,
            binding: "main".to_string(),
            codec: "multilevelSwitch".to_string(),
            params: BTreeMap::new(),
            schema: ValueSchema::integer().with_min(0.0).with_max(99.0),
            ops,
        }
    }

    #[test]
    fn thing_form_editor_validates_params_report_and_history() {
        let mut editor = ThingEditor::new_add();
        {
            let draft = editor.draft.as_mut().expect("form draft");
            draft.id = "hallway-lamp".to_string();
            draft.title = "Hallway lamp".to_string();
            draft.bindings.insert(
                "main".to_string(),
                ThingBindingDefinition {
                    network: "ZW".to_string(),
                    node: Some(3),
                    eui64: None,
                    endpoint: None,
                },
            );
            draft.properties.insert(
                "level".to_string(),
                ThingPropertyDefinition {
                    title: Some("Level".to_string()),
                    description: None,
                    poll: Some(30_000),
                    history: true,
                    binding: "main".to_string(),
                    codec: "multilevelSwitch".to_string(),
                    params: BTreeMap::new(),
                },
            );
            draft.history = Some(ThingHistoryDefinition {
                max_bytes: Some(10 * 1024 * 1024),
                max_rows: Some(5_000),
            });
            draft.scopes = vec!["home".to_string(), "lighting".to_string()];
        }
        editor.draft.as_mut().unwrap().scopes = vec!["Home".to_string()];
        assert!(editor.parse().unwrap_err().contains("lowercase"));
        editor.draft.as_mut().unwrap().scopes = vec!["home".to_string(), "home".to_string()];
        assert!(editor.parse().unwrap_err().contains("duplicate"));
        editor.draft.as_mut().unwrap().scopes = vec!["home".to_string(), "lighting".to_string()];
        editor.invalid_fields.insert("history:size".to_string());
        assert!(editor.parse().unwrap_err().contains("invalid values"));
        editor.invalid_fields.clear();
        let parsed = editor.parse().expect("valid definition");
        assert_eq!(parsed.scopes, vec!["home", "lighting"]);
        assert!(parsed.properties["level"].history);
        assert_eq!(
            parsed.history.as_ref().and_then(|h| h.max_rows),
            Some(5_000)
        );

        editor.sync_raw_from_draft();
        editor.raw_mode = true;
        editor.sync_draft_from_raw().expect("JSON round trip");
        assert!(!editor.raw_mode);
        let round_tripped = editor.parse().expect("round tripped definition");
        assert_eq!(round_tripped.properties["level"].codec, "multilevelSwitch");
        assert_eq!(round_tripped.properties["level"].poll, Some(30_000));
    }

    #[test]
    fn thing_editor_tracks_dirty_state_and_applies_saved_updates() {
        let definition = ThingDefinition {
            id: "lamp".to_string(),
            title: "Lamp".to_string(),
            bindings: BTreeMap::from([(
                "main".to_string(),
                ThingBindingDefinition {
                    network: "ZW".to_string(),
                    node: Some(3),
                    eui64: None,
                    endpoint: None,
                },
            )]),
            ..ThingDefinition::default()
        };
        let mut editor =
            ThingEditor::from_draft(Some("lamp".to_string()), false, definition.clone(), false);
        assert!(!editor.is_dirty());
        editor.nav = ThingNav::Binding("main".to_string());
        editor.nav_scroll_revision = 9;
        editor.expanded_bindings = false;
        editor.expanded_actions = false;
        editor.reveal_nav = true;
        editor.draft.as_mut().unwrap().title = "Changed".to_string();
        assert!(editor.is_dirty());
        editor.apply_saved(definition);
        assert!(!editor.is_dirty());
        assert_eq!(editor.draft.as_ref().unwrap().title, "Lamp");
        assert_eq!(editor.nav, ThingNav::Binding("main".to_string()));
        assert_eq!(editor.nav_scroll_revision, 9);
        assert!(!editor.expanded_bindings);
        assert!(!editor.expanded_actions);
        assert!(editor.reveal_nav);
        editor.raw_mode = true;
        editor.text.push_str("\n// edited");
        assert!(editor.is_dirty());
    }

    #[test]
    fn thing_editor_metadata_rows_validate_and_round_trip() {
        let definition = ThingDefinition {
            id: "lamp".to_string(),
            title: "Lamp".to_string(),
            metadata: ThingMetadata::from([
                ("alexa.name".to_string(), "Lamp".to_string()),
                ("empty".to_string(), String::new()),
            ]),
            ..ThingDefinition::default()
        };
        let mut editor =
            ThingEditor::from_draft(Some("lamp".to_string()), false, definition, false);
        assert_eq!(editor.metadata_rows.len(), 2);
        assert!(!editor.is_dirty());

        let blank_id = editor.next_metadata_row_id;
        editor.next_metadata_row_id += 1;
        editor.metadata_rows.push(ThingMetadataRow {
            id: blank_id,
            key: String::new(),
            value: String::new(),
            baseline: None,
        });
        assert!(!editor.is_dirty(), "blank rows are ignored");
        assert_eq!(editor.parse().unwrap().metadata.len(), 2);

        let new_id = editor.next_metadata_row_id;
        editor.next_metadata_row_id += 1;
        editor.metadata_rows.push(ThingMetadataRow {
            id: new_id,
            key: " yandex.name ".to_string(),
            value: String::new(),
            baseline: None,
        });
        assert!(editor.is_dirty());
        let parsed = editor.parse().expect("trimmed metadata key");
        assert_eq!(
            parsed.metadata.get("yandex.name").map(String::as_str),
            Some("")
        );
        assert_eq!(parsed.metadata.len(), 3);
        assert_eq!(
            parsed.metadata.keys().cloned().collect::<Vec<_>>(),
            vec!["alexa.name", "empty", "yandex.name"],
            "metadata order must follow the editor row order"
        );

        let orphan_id = editor.next_metadata_row_id;
        editor.next_metadata_row_id += 1;
        editor.metadata_rows.push(ThingMetadataRow {
            id: orphan_id,
            key: String::new(),
            value: "orphan".to_string(),
            baseline: None,
        });
        assert!(editor.parse().unwrap_err().contains("Key is required"));
        editor.metadata_rows.retain(|row| row.id != orphan_id);

        let duplicate_id = editor.next_metadata_row_id;
        editor.next_metadata_row_id += 1;
        editor.metadata_rows.push(ThingMetadataRow {
            id: duplicate_id,
            key: "alexa.name".to_string(),
            value: "Other".to_string(),
            baseline: None,
        });
        assert!(editor.parse().unwrap_err().contains("Duplicate key"));
        editor.metadata_rows.retain(|row| row.id != duplicate_id);

        editor.sync_raw_from_draft();
        assert!(editor.text.contains("\"yandex.name\""), "{}", editor.text);
        editor.raw_mode = true;
        editor
            .sync_draft_from_raw()
            .expect("JSON metadata round trip");
        let round_tripped = editor.parse().expect("round tripped definition");
        assert_eq!(round_tripped.metadata.len(), 3);
        assert_eq!(
            round_tripped
                .metadata
                .get("yandex.name")
                .map(String::as_str),
            Some("")
        );
        assert_eq!(editor.metadata_rows.len(), 3);

        editor.raw_mode = true;
        editor.text = r#"{
            "id": "lamp",
            "title": "Lamp",
            "metadata": {
                "z.key": "1",
                "a.key": "2",
                "m.key": "3"
            }
        }"#
        .to_string();
        editor
            .sync_draft_from_raw()
            .expect("manual JSON metadata order");
        assert_eq!(
            editor
                .metadata_rows
                .iter()
                .map(|row| row.key.as_str())
                .collect::<Vec<_>>(),
            vec!["z.key", "a.key", "m.key"],
            "manually entered JSON order must survive loading into the editor"
        );
        assert_eq!(
            editor
                .parse()
                .expect("parsed definition")
                .metadata
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["z.key", "a.key", "m.key"]
        );
    }

    #[test]
    fn invalid_thing_editor_opens_raw_fallback_when_shape_is_unparseable() {
        let invalid = InvalidThingInfo {
            id: "broken".to_string(),
            valid: false,
            errors: vec!["bad bindings".to_string()],
            definition: json!({
                "id": "broken",
                "title": "Broken",
                "bindings": "not-an-object"
            }),
        };
        let editor = ThingEditor::edit_invalid("broken", &invalid);
        assert!(editor.raw_mode);
        assert!(editor.draft.is_none());
        assert!(editor.parse().is_err());
        assert!(editor.text.contains("not-an-object"));
    }

    #[test]
    fn latest_filters_sources_and_columns_follow_the_toolbar() {
        let mut properties = BTreeMap::new();
        for index in 0..25 {
            let name = format!("p{index:02}");
            let ops = match index % 3 {
                0 => vec![CodecOp::Read, CodecOp::Write, CodecOp::Observe],
                1 => vec![CodecOp::Read, CodecOp::Observe],
                _ => vec![CodecOp::Observe],
            };
            properties.insert(name.clone(), property_info(&name, ops, index % 4 == 0));
        }
        properties.insert(
            "temperature".to_string(),
            ThingPropertyInfo {
                title: Some("Temperature".to_string()),
                ..property_info("temperature", vec![CodecOp::Read, CodecOp::Observe], true)
            },
        );
        let info = ThingInfo {
            id: "sensor".to_string(),
            title: "Sensor".to_string(),
            description: String::new(),
            location: None,
            scopes: Vec::new(),
            metadata: Default::default(),
            history: None,
            bindings: BTreeMap::new(),
            properties,
            actions: BTreeMap::new(),
            events: BTreeMap::new(),
            property_order: Vec::new(),
            action_order: Vec::new(),
            event_order: Vec::new(),
        };
        let mut latest = BTreeMap::new();
        for index in (0..25).step_by(2) {
            latest.insert(
                format!("p{index:02}"),
                ThingLatestValue {
                    value: json!(index),
                    time: chrono::Utc::now(),
                    source: if index % 4 == 0 {
                        StateSource::Polled
                    } else {
                        StateSource::Optimistic
                    },
                },
            );
        }
        let mut ui = ThingsUi::default();
        assert_eq!(ui.filtered_latest_property_names(&info, &latest).len(), 26);
        let wide = thing_property_columns(1000.0);
        assert_eq!(wide.last(), Some(&ThingPropertyColumn::Ops));
        let narrow = thing_property_columns(600.0);
        assert!(!narrow.contains(&ThingPropertyColumn::Ops));
        assert_eq!(wide[..narrow.len()], narrow[..]);

        ui.latest_filter = ThingLatestFilter::Writable;
        assert!(
            ui.filtered_latest_property_names(&info, &latest)
                .iter()
                .all(|name| info.properties[name].ops.contains(&CodecOp::Write))
        );
        ui.latest_filter = ThingLatestFilter::Missing;
        assert!(
            ui.filtered_latest_property_names(&info, &latest)
                .iter()
                .all(|name| !latest.contains_key(name))
        );
        ui.latest_filter = ThingLatestFilter::All;
        ui.latest_source = Some(StateSource::Optimistic);
        let optimistic = ui.filtered_latest_property_names(&info, &latest);
        assert!(!optimistic.is_empty());
        assert!(
            optimistic
                .iter()
                .all(|name| latest[name].source == StateSource::Optimistic)
        );
        ui.latest_source = None;
        ui.latest_search = "temp".to_string();
        assert_eq!(
            ui.filtered_latest_property_names(&info, &latest),
            vec!["temperature".to_string()]
        );
        ui.latest_search = "p0".to_string();
        let searched = ui.filtered_latest_property_names(&info, &latest);
        assert!(searched.iter().all(|name| name.contains("p0")));
    }

    #[test]
    fn property_column_widths_fill_space_and_grow_name_and_source() {
        let default_columns = thing_property_columns(812.0);
        assert!(default_columns.contains(&ThingPropertyColumn::Ops));
        let default_widths = thing_property_column_widths(&default_columns, 812.0, 8.0);
        let default_total: f32 =
            default_widths.iter().sum::<f32>() + 8.0 * (default_columns.len() - 1) as f32;
        assert!(
            (default_total - 812.0).abs() < 0.01,
            "default property columns must fit the default pane: total={default_total}"
        );
        let width_of = |columns: &[ThingPropertyColumn], widths: &[f32], column| {
            widths[columns
                .iter()
                .position(|candidate| *candidate == column)
                .unwrap()]
        };
        assert!(
            width_of(
                &default_columns,
                &default_widths,
                ThingPropertyColumn::Property
            ) >= 160.0
        );
        assert!(
            width_of(
                &default_columns,
                &default_widths,
                ThingPropertyColumn::Source
            ) >= 72.0,
            "Source must fit labels such as Unsolicited without resizing"
        );
        assert!(
            width_of(
                &default_columns,
                &default_widths,
                ThingPropertyColumn::LastObserved
            ) >= 123.0
        );
        assert!(
            width_of(
                &default_columns,
                &default_widths,
                ThingPropertyColumn::NextPoll
            ) >= 123.0
        );

        let wide_columns = thing_property_columns(1400.0);
        let wide_widths = thing_property_column_widths(&wide_columns, 1400.0, 8.0);
        let wide_total: f32 =
            wide_widths.iter().sum::<f32>() + 8.0 * (wide_columns.len() - 1) as f32;
        assert!((wide_total - 1400.0).abs() < 0.01);
        let wide_property = width_of(&wide_columns, &wide_widths, ThingPropertyColumn::Property);
        let wide_source = width_of(&wide_columns, &wide_widths, ThingPropertyColumn::Source);
        let wide_error = width_of(&wide_columns, &wide_widths, ThingPropertyColumn::Error);
        let wide_ops = width_of(&wide_columns, &wide_widths, ThingPropertyColumn::Ops);
        assert!(
            wide_property > 166.0 + 100.0,
            "extra table width must grow the property name column: {wide_property}"
        );
        assert!(
            wide_source > 74.0 + 30.0,
            "extra table width must grow the Source column: {wide_source}"
        );
        assert!(
            wide_error >= 200.0,
            "the Error column must fit typical error messages once space allows: {wide_error}"
        );
        assert!(
            wide_error < 320.0,
            "the Error column must not soak up all extra width: {wide_error}"
        );
        assert!(
            wide_ops >= 136.0,
            "the Ops column must fit 'read, write, observe' once space allows: {wide_ops}"
        );
        assert_eq!(
            width_of(
                &wide_columns,
                &wide_widths,
                ThingPropertyColumn::LastObserved
            ),
            126.0,
            "timestamp columns keep their compact fixed width"
        );

        // Ops is filled before the remaining space is split with Property, so
        // the last column is readable well before the table gets huge.
        let medium_columns = thing_property_columns(1000.0);
        let medium_widths = thing_property_column_widths(&medium_columns, 1000.0, 8.0);
        let medium_ops = width_of(&medium_columns, &medium_widths, ThingPropertyColumn::Ops);
        let medium_property = width_of(
            &medium_columns,
            &medium_widths,
            ThingPropertyColumn::Property,
        );
        assert!(
            medium_ops >= 136.0,
            "Ops must be readable before Property takes unlimited extra space: {medium_ops}"
        );
        assert!(
            medium_property <= 220.0,
            "Property must reach its readable width before Ops is squeezed: {medium_property}"
        );
    }

    #[test]
    fn schema_input_parses_typed_values_and_explains_units() {
        let units = unit_defs();
        let level = ValueSchema::integer()
            .with_min(0.0)
            .with_max(99.0)
            .with_unit("percent");
        let description = schema_description(&level, &units);
        assert!(description.contains("integer"), "{description}");
        assert!(description.contains("percent (%)"), "{description}");
        assert!(description.contains("0..99"), "{description}");

        let mut input = SchemaInput::from_schema(&level);
        assert_eq!(input.to_value(&level).unwrap(), json!(0));
        assert!(!input.field_changed(""));
        *input.field_mut("") = "50".to_string();
        assert!(input.field_changed(""));
        assert_eq!(input.field_baseline(""), "0");
        input.reset_field("");
        assert!(!input.field_changed(""));
        assert_eq!(input.to_value(&level).unwrap(), json!(0));
        *input.field_mut("") = "50".to_string();
        assert_eq!(input.to_value(&level).unwrap(), json!(50));
        *input.field_mut("") = "100".to_string();
        assert!(input.to_value(&level).is_err());
        *input.field_mut("") = "5.5".to_string();
        assert!(input.to_value(&level).is_err());

        // Signed configuration parameters cover negative values in their
        // schema, but the write control should start at 0 rather than the
        // schema minimum (for example -128 for a signed one-byte integer).
        let signed_byte = ValueSchema::integer().with_min(-128.0).with_max(127.0);
        let signed_input = SchemaInput::from_schema(&signed_byte);
        assert_eq!(signed_input.field_baseline(""), "0");
        assert_eq!(signed_input.to_value(&signed_byte).unwrap(), json!(0));

        let negative_only = ValueSchema::integer().with_min(-10.0).with_max(-1.0);
        assert_eq!(
            SchemaInput::from_schema(&negative_only)
                .to_value(&negative_only)
                .unwrap(),
            json!(-1)
        );
        let positive_only = ValueSchema::integer().with_min(5.0).with_max(10.0);
        assert_eq!(
            SchemaInput::from_schema(&positive_only)
                .to_value(&positive_only)
                .unwrap(),
            json!(5)
        );
        let signed_number = ValueSchema::number().with_min(-1.5).with_max(2.5);
        assert_eq!(
            SchemaInput::from_schema(&signed_number)
                .to_value(&signed_number)
                .unwrap(),
            json!(0)
        );
        let positive_number = ValueSchema::number().with_min(0.25).with_max(1.5);
        assert_eq!(
            SchemaInput::from_schema(&positive_number)
                .to_value(&positive_number)
                .unwrap(),
            json!(0.25)
        );

        let flagged = ValueSchema::boolean();
        let mut flag = SchemaInput::from_schema(&flagged);
        assert_eq!(flag.to_value(&flagged).unwrap(), json!(false));
        *flag.field_mut("") = "true".to_string();
        assert_eq!(flag.to_value(&flagged).unwrap(), json!(true));
        *flag.field_mut("") = "maybe".to_string();
        assert!(flag.to_value(&flagged).is_err());

        let custom_enum = ValueSchema::integer()
            .with_min(0.0)
            .with_max(255.0)
            .with_enum([json!(1), json!(5)])
            .with_allow_custom(true);
        let description = schema_description(&custom_enum, &units);
        assert!(description.contains("or a custom value"), "{description}");
        let mut custom_input = SchemaInput::from_schema(&custom_enum);
        assert_eq!(custom_input.to_value(&custom_enum).unwrap(), json!(1));
        *custom_input.field_mut("") = "99".to_string();
        assert_eq!(custom_input.to_value(&custom_enum).unwrap(), json!(99));
        *custom_input.field_mut("") = "256".to_string();
        assert!(custom_input.to_value(&custom_enum).is_err());

        let mode = ValueSchema::string().with_enum([json!("heat"), json!("cool")]);
        let mut mode_input = SchemaInput::from_schema(&mode);
        assert_eq!(mode_input.to_value(&mode).unwrap(), json!("heat"));
        *mode_input.field_mut("") = "cool".to_string();
        assert_eq!(mode_input.to_value(&mode).unwrap(), json!("cool"));
        *mode_input.field_mut("") = "dry".to_string();
        assert!(mode_input.to_value(&mode).is_err());

        let clock = ValueSchema {
            kind: SchemaType::Object,
            properties: BTreeMap::from([
                (
                    "weekday".to_string(),
                    ValueSchema::string().with_enum([json!("monday"), json!("tuesday")]),
                ),
                (
                    "hour".to_string(),
                    ValueSchema::integer().with_min(0.0).with_max(23.0),
                ),
                (
                    "minute".to_string(),
                    ValueSchema::integer().with_min(0.0).with_max(59.0),
                ),
            ]),
            required: vec!["weekday".into(), "hour".into(), "minute".into()],
            ..ValueSchema::new(SchemaType::Object)
        };
        let mut clock_input = SchemaInput::from_schema(&clock);
        *clock_input.field_mut("hour") = "12".to_string();
        *clock_input.field_mut("minute") = "30".to_string();
        assert_eq!(
            clock_input.to_value(&clock).unwrap(),
            json!({"weekday": "monday", "hour": 12, "minute": 30})
        );
        let prefilled = SchemaInput::from_value(
            &clock,
            &json!({"weekday": "tuesday", "hour": 8, "minute": 5}),
        );
        assert_eq!(
            prefilled.to_value(&clock).unwrap(),
            json!({"weekday": "tuesday", "hour": 8, "minute": 5})
        );

        let nodes = ValueSchema::integer()
            .with_min(1.0)
            .with_max(232.0)
            .array_of();
        let mut nodes_input = SchemaInput::from_value(&nodes, &json!([4, 7]));
        assert_eq!(nodes_input.to_value(&nodes).unwrap(), json!([4, 7]));
        *nodes_input.field_mut("") = "2, 9".to_string();
        assert_eq!(nodes_input.to_value(&nodes).unwrap(), json!([2, 9]));
        *nodes_input.field_mut("") = "0, 9".to_string();
        assert!(nodes_input.to_value(&nodes).is_err());
    }

    #[test]
    fn location_options_merge_case_insensitively_and_count_things() {
        let summary = |id: &str, location: Option<&str>| {
            ThingListRow::Valid(ThingSummary {
                id: id.to_string(),
                title: id.to_string(),
                location: location.map(str::to_string),
                scopes: Vec::new(),
                metadata: Default::default(),
                networks: vec!["ZW".to_string()],
                properties: Vec::new(),
                actions: Vec::new(),
                events: Vec::new(),
            })
        };
        let ui = ThingsUi {
            things: vec![
                ThingListEntry::from_row(summary("a", Some("Hallway"))),
                ThingListEntry::from_row(summary("b", Some(" hallway "))),
                ThingListEntry::from_row(summary("c", Some("Kitchen"))),
                ThingListEntry::from_row(summary("d", None)),
                ThingListEntry::from_row(ThingListRow::Invalid(InvalidThingRow {
                    id: Some("broken".to_string()),
                    title: Some("Broken".to_string()),
                    valid: false,
                    errors: vec!["bad binding".to_string()],
                    index: None,
                })),
            ],
            ..Default::default()
        };
        let options = ui.location_options();
        assert_eq!(
            options,
            vec![
                LocationOption {
                    key: "hallway".to_string(),
                    label: "Hallway".to_string(),
                    count: 2,
                },
                LocationOption {
                    key: "kitchen".to_string(),
                    label: "Kitchen".to_string(),
                    count: 1,
                },
            ]
        );
    }

    #[test]
    fn codec_param_editing_uses_required_defaults_and_preserves_implicit_defaults() {
        let catalog = hodeco_contract::api::things::ThingsCatalogResult {
            units: unit_defs(),
            protocols: vec![hodeco_contract::api::things::ProtocolCodecs {
                protocol: 1,
                codecs: hodeco_zwave::codec_defs().to_vec(),
            }],
        };
        let def = codec_definition(Some(&catalog), "meter", CodecKind::Property).unwrap();
        let mut params = BTreeMap::new();
        reset_params_for_codec(&mut params, Some(def));
        assert!(!params.contains_key("type"));
        assert_eq!(params.get("scale"), Some(&json!(0)));
        assert!(!params.contains_key("rateType"));
        let previous = params.clone();
        let scale = def
            .params
            .iter()
            .find(|param| param.name == "scale")
            .unwrap();
        apply_param_edit(&mut params, scale, Some(json!(2)), &previous);
        assert_eq!(params.get("scale"), Some(&json!(2)));
        apply_param_edit(&mut params, scale, Some(json!(0)), &previous);
        assert_eq!(params.get("scale"), Some(&json!(0)));
        let rate = def
            .params
            .iter()
            .find(|param| param.name == "rateType")
            .unwrap();
        let previous_implicit = BTreeMap::new();
        apply_param_edit(&mut params, rate, Some(json!(1)), &previous_implicit);
        assert_eq!(params.get("rateType"), Some(&json!(1)));
        apply_param_edit(&mut params, rate, Some(json!(0)), &previous_implicit);
        assert!(!params.contains_key("rateType"));
    }

    #[test]
    fn scope_options_merge_case_insensitively_and_count_things() {
        let summary = |id: &str, scopes: &[&str]| {
            ThingListRow::Valid(ThingSummary {
                id: id.to_string(),
                title: id.to_string(),
                location: None,
                scopes: scopes.iter().map(|scope| (*scope).to_string()).collect(),
                metadata: Default::default(),
                networks: vec!["ZW".to_string()],
                properties: Vec::new(),
                actions: Vec::new(),
                events: Vec::new(),
            })
        };
        let ui = ThingsUi {
            things: vec![
                ThingListEntry::from_row(summary("a", &["home", "lighting"])),
                ThingListEntry::from_row(summary("b", &["home", "climate"])),
                ThingListEntry::from_row(summary("c", &["home", "home"])),
            ],
            ..Default::default()
        };
        let options = ui.scope_options();
        assert_eq!(
            options,
            vec![
                ScopeOption {
                    key: "climate".to_string(),
                    label: "climate".to_string(),
                    count: 1,
                },
                ScopeOption {
                    key: "home".to_string(),
                    label: "home".to_string(),
                    count: 3,
                },
                ScopeOption {
                    key: "lighting".to_string(),
                    label: "lighting".to_string(),
                    count: 1,
                },
            ]
        );
    }

    #[test]
    fn configuration_options_editor_helpers_keep_integer_keys_in_range() {
        let parsed = parse_configuration_options(&json!({
            "2": "Economy",
            "1": "Fast",
        }))
        .expect("valid options");
        assert_eq!(
            parsed
                .iter()
                .map(|(key, label)| (*key, label.clone()))
                .collect::<Vec<_>>(),
            vec![(1, "Fast".to_string()), (2, "Economy".to_string())]
        );
        assert_eq!(
            configuration_options_value(&parsed),
            json!({"1": "Fast", "2": "Economy"})
        );
        assert!(
            parse_configuration_options(&json!({"x": "Bad"})).is_none(),
            "non-integer keys are invalid"
        );
        assert!(
            parse_configuration_options(&json!({"1": 2})).is_none(),
            "non-string labels are invalid"
        );
        assert_eq!(format_configuration_options(&None), "Integer");
        assert_eq!(
            format_configuration_options(&Some(BTreeMap::from([(1, "Fast".to_string())]))),
            "{\"1\":\"Fast\"}"
        );
        assert_eq!(
            configuration_value_range(&BTreeMap::from([("size".to_string(), json!(2))])),
            (0, 65_535)
        );
        assert_eq!(
            configuration_value_range(&BTreeMap::from([
                ("size".to_string(), json!(2)),
                ("signed".to_string(), json!(true)),
            ])),
            (-32_768, 32_767)
        );
        assert_eq!(
            next_configuration_option_key(&BTreeSet::from([0, 1]), 0, 3),
            Some(2)
        );
        assert_eq!(
            next_configuration_option_key(&BTreeSet::from([0, 1, 3]), 0, 3),
            Some(2)
        );
        assert_eq!(
            next_configuration_option_key(&BTreeSet::from([0, 1, 2, 3]), 0, 3),
            None
        );
        assert_eq!(
            next_configuration_option_key(&BTreeSet::from([-128, 127]), -128, 127),
            Some(-127)
        );
    }

    #[test]
    fn configuration_enum_options_show_labels_and_limit_values() {
        let params = BTreeMap::from([
            ("parameter".to_string(), json!(14)),
            ("signed".to_string(), json!(true)),
            (
                "options".to_string(),
                json!({"0": "White", "1": "Red", "2": "Green"}),
            ),
        ]);
        let resolved =
            hodeco_zwave::resolve_codec("configuration", &params, CodecKind::Property).unwrap();
        let schema = resolved.schema.unwrap();
        let units = unit_defs();
        assert_eq!(
            enum_option_label(&schema, &json!(1)),
            "  1  Red",
            "picker labels keep numeric alignment"
        );
        let description = schema_description(&schema, &units);
        assert!(description.contains("0 = White"), "{description}");
        assert!(description.contains("2 = Green"), "{description}");
        assert!(!description.contains("-128"), "{description}");
        let input = SchemaInput::from_schema(&schema);
        assert_eq!(input.field_baseline(""), "0");
        assert_eq!(input.to_value(&schema).unwrap(), json!(0));
        let mut input = input;
        *input.field_mut("") = "2".to_string();
        assert_eq!(input.to_value(&schema).unwrap(), json!(2));
        *input.field_mut("") = "3".to_string();
        assert!(input.to_value(&schema).is_err());
    }

    #[test]
    fn schema_description_mentions_type_unit_and_limits() {
        let schema = ValueSchema {
            kind: SchemaType::Number,
            unit: Some("percent".to_string()),
            minimum: Some(0.0),
            maximum: Some(99.0),
            ..ValueSchema::new(SchemaType::Number)
        };
        let units = unit_defs();
        let description = schema_description(&schema, &units);
        assert!(description.contains("number"), "{description}");
        assert!(description.contains("percent (%)"), "{description}");
        assert!(description.contains("0..99"), "{description}");

        let scene = hodeco_zwave::resolve_codec("centralScene", &BTreeMap::new(), CodecKind::Event)
            .unwrap()
            .schema
            .unwrap();
        let description = schema_description(&scene, &units);
        assert!(description.contains("scene: integer"), "{description}");
        assert!(description.contains("1..255"), "{description}");
        assert!(description.contains("key: string"), "{description}");
        assert!(description.contains("pressed2"), "{description}");
        assert!(
            description.contains("required: scene, key"),
            "{description}"
        );
    }

    #[test]
    fn thing_list_filters_sorts_and_groups_with_empty_location_last() {
        let summary = |id: &str, title: &str, location: Option<&str>, properties: usize| {
            ThingListRow::Valid(ThingSummary {
                id: id.to_string(),
                title: title.to_string(),
                location: location.map(str::to_string),
                scopes: Vec::new(),
                metadata: Default::default(),
                networks: vec!["ZW".to_string()],
                properties: (0..properties).map(|i| format!("p{i}")).collect(),
                actions: Vec::new(),
                events: Vec::new(),
            })
        };
        let status = |id: &str, state: ThingState| ThingStatusRow {
            id: id.to_string(),
            valid: Some(true),
            state: Some(state),
            bindings: Vec::new(),
            properties: Vec::new(),
        };
        let mut ui = ThingsUi {
            things: vec![
                ThingListEntry::from_row(summary("a", "Alpha", Some("Kitchen"), 1)),
                ThingListEntry::from_row(summary("b", "Bravo", None, 3)),
                ThingListEntry::from_row(summary("c", "Charlie", Some("Hallway"), 2)),
                ThingListEntry::from_row(ThingListRow::Invalid(InvalidThingRow {
                    id: Some("broken".to_string()),
                    title: Some("Broken".to_string()),
                    valid: false,
                    errors: vec!["bad binding".to_string()],
                    index: None,
                })),
            ],
            ..Default::default()
        };
        ui.statuses
            .insert("a".to_string(), status("a", ThingState::Unavailable));
        ui.statuses
            .insert("b".to_string(), status("b", ThingState::Partial));
        ui.statuses
            .insert("c".to_string(), status("c", ThingState::Ready));

        let keys = |ui: &ThingsUi| {
            ui.filtered_entries()
                .iter()
                .map(|entry| entry.key.clone())
                .collect::<Vec<_>>()
        };
        ui.list_filter = ThingListFilter::Partial;
        assert_eq!(keys(&ui), vec!["b"]);
        ui.list_filter = ThingListFilter::Invalid;
        assert_eq!(keys(&ui), vec!["broken"]);
        ui.list_filter = ThingListFilter::Unavailable;
        assert_eq!(keys(&ui), vec!["a"]);
        ui.list_filter = ThingListFilter::All;

        ui.list_sort = ThingListSort::Location;
        assert_eq!(keys(&ui), vec!["c", "a", "b", "broken"]);
        ui.list_sort = ThingListSort::Properties;
        assert_eq!(keys(&ui), vec!["b", "c", "a", "broken"]);
        ui.list_sort = ThingListSort::State;
        assert_eq!(keys(&ui), vec!["c", "b", "a", "broken"]);

        ui.list_sort = ThingListSort::Title;
        ui.search = "kitchen".to_string();
        assert_eq!(keys(&ui), vec!["a"]);
        ui.search.clear();

        let entries: Vec<ThingListEntry> = ui.filtered_entries().into_iter().cloned().collect();
        let states: Vec<Option<ThingState>> =
            entries.iter().map(|entry| ui.entry_state(entry)).collect();
        let rows = build_thing_list_rows(&entries, &states, false, &BTreeSet::new());
        assert_eq!(rows.len(), 4);
        assert!(
            rows.iter()
                .all(|row| matches!(row, ThingListViewRow::Thing { .. }))
        );

        let rows = build_thing_list_rows(&entries, &states, true, &BTreeSet::new());
        assert!(matches!(
            &rows[0],
            ThingListViewRow::Group { label, count: 1, partial: 0, unavailable: 0, invalid: 0, .. }
                if label == "Hallway"
        ));
        let no_location = rows
            .iter()
            .find_map(|row| match row {
                ThingListViewRow::Group {
                    key,
                    label,
                    count,
                    invalid,
                    partial,
                    collapsed,
                    ..
                } if key.is_empty() => Some((label, *count, *invalid, *partial, *collapsed)),
                _ => None,
            })
            .expect("No location group");
        assert_eq!(no_location, (&"No location".to_string(), 2, 1, 1, false));
        assert!(matches!(
            rows.last(),
            Some(ThingListViewRow::Thing { index }) if entries[*index].key == "broken"
        ));
        let collapsed = BTreeSet::from([String::new()]);
        let rows = build_thing_list_rows(&entries, &states, true, &collapsed);
        assert!(matches!(
            rows.last(),
            Some(ThingListViewRow::Group { key, collapsed: true, .. }) if key.is_empty()
        ));
    }
    #[test]
    fn thing_list_filters_by_selected_scopes_and_prunes_stale_scopes() {
        let summary = |id: &str, title: &str, scopes: &[&str]| {
            ThingListRow::Valid(ThingSummary {
                id: id.to_string(),
                title: title.to_string(),
                location: None,
                scopes: scopes.iter().map(|scope| (*scope).to_string()).collect(),
                metadata: Default::default(),
                networks: vec!["ZW".to_string()],
                properties: Vec::new(),
                actions: Vec::new(),
                events: Vec::new(),
            })
        };
        let status = |id: &str, state: ThingState| ThingStatusRow {
            id: id.to_string(),
            valid: Some(true),
            state: Some(state),
            bindings: Vec::new(),
            properties: Vec::new(),
        };
        let mut ui = ThingsUi {
            things: vec![
                ThingListEntry::from_row(summary("a", "Alpha", &["home", "lighting"])),
                ThingListEntry::from_row(summary("b", "Bravo", &["Home", "climate"])),
                ThingListEntry::from_row(summary("c", "Charlie", &["work"])),
                ThingListEntry::from_row(ThingListRow::Invalid(InvalidThingRow {
                    id: Some("broken".to_string()),
                    title: Some("Broken".to_string()),
                    valid: false,
                    errors: vec!["bad binding".to_string()],
                    index: None,
                })),
            ],
            ..Default::default()
        };
        ui.statuses
            .insert("a".to_string(), status("a", ThingState::Ready));
        ui.statuses
            .insert("b".to_string(), status("b", ThingState::Partial));
        ui.statuses
            .insert("c".to_string(), status("c", ThingState::Ready));

        let keys = |ui: &ThingsUi| {
            ui.filtered_entries()
                .iter()
                .map(|entry| entry.key.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(keys(&ui), vec!["a", "b", "broken", "c"]);
        ui.selected_scopes.insert("home".to_string());
        assert_eq!(
            keys(&ui),
            vec!["a", "b"],
            "scope filtering is case-insensitive and hides invalid things"
        );
        ui.selected_scopes.insert("work".to_string());
        assert_eq!(
            keys(&ui),
            vec!["a", "b", "c"],
            "multiple selected scopes use OR semantics"
        );
        ui.search = "alpha".to_string();
        assert_eq!(
            keys(&ui),
            vec!["a"],
            "scope filtering combines with search using AND"
        );
        ui.search.clear();
        ui.list_filter = ThingListFilter::Partial;
        assert_eq!(
            keys(&ui),
            vec!["b"],
            "scope filtering combines with the state filter using AND"
        );
        ui.list_filter = ThingListFilter::All;
        ui.selected_scopes.insert("missing".to_string());
        ui.prune_selected_scopes();
        assert_eq!(
            ui.selected_scopes,
            BTreeSet::from(["home".to_string(), "work".to_string()])
        );
        ui.selected_scopes.clear();
        assert_eq!(keys(&ui), vec!["a", "b", "broken", "c"]);
    }

    fn test_binding(node: u8) -> ThingBindingDefinition {
        ThingBindingDefinition {
            network: "ZW".to_string(),
            node: Some(node),
            eui64: None,
            endpoint: None,
        }
    }

    fn test_editor_with_binding(node: u8) -> ThingEditor {
        let definition = ThingDefinition {
            id: "test".to_string(),
            title: "Test".to_string(),
            bindings: BTreeMap::from([("main".to_string(), test_binding(node))]),
            ..ThingDefinition::default()
        };
        ThingEditor::from_draft(Some("test".to_string()), false, definition, false)
    }

    #[test]
    fn duplicate_property_clones_definition_with_unique_key() {
        let mut editor = test_editor_with_binding(3);
        let draft = editor.draft.as_mut().unwrap();
        draft.properties.insert(
            "configuration".to_string(),
            ThingPropertyDefinition {
                title: Some("Configuration".to_string()),
                description: Some("Parameter 1".to_string()),
                poll: Some(15_000),
                history: true,
                binding: "main".to_string(),
                codec: "configuration".to_string(),
                params: BTreeMap::from([("parameter".to_string(), json!(1))]),
            },
        );
        draft.property_order = vec!["configuration".to_string()];
        editor
            .poll_text
            .insert("configuration".to_string(), "15 s".to_string());

        let copy_key = duplicate_property(&mut editor, "configuration").expect("copy");
        assert_eq!(copy_key, "configuration_copy");
        let draft = editor.draft.as_ref().unwrap();
        assert_eq!(
            draft.property_order,
            vec!["configuration", "configuration_copy"]
        );
        let copy = &draft.properties[&copy_key];
        assert_eq!(copy.params.get("parameter"), Some(&json!(1)));
        assert_eq!(copy.poll, Some(15_000));
        assert!(copy.history);
        assert_eq!(
            editor.poll_text.get(&copy_key).map(String::as_str),
            Some("15 s")
        );
        assert_eq!(editor.nav, ThingNav::Property(copy_key.clone()));

        let second = duplicate_property(&mut editor, "configuration").expect("second copy");
        assert_eq!(second, "configuration_copy_2");
    }

    #[test]
    fn fill_from_node_info_adds_named_capabilities_and_skips_duplicates() {
        let mut editor = test_editor_with_binding(3);
        let binding = test_binding(3);
        let service = ServiceRef::Alias {
            alias: "ZW".to_string(),
        };
        let mut probe = ThingNodeProbe::start("main", &binding, service).expect("probe");
        probe.info = Some(NodeInfo {
            node_id: 3,
            basic_device_class: 0x04,
            generic_device_class: 0x11,
            specific_device_class: 0x06,
            supported_classes: vec![0x25, 0x26, 0x59, 0x5B, 0x70, 0x85],
            controlled_classes: Vec::new(),
        });
        probe.group_count = Some(2);
        probe.group_names = BTreeMap::from([
            (1, "Lifeline".to_string()),
            (2, "Scene controls".to_string()),
        ]);
        probe.config_parameters = BTreeMap::from([
            (
                1,
                ConfigurationParameterInfo {
                    parameter: 1,
                    size: 1,
                    format: 1,
                    read_only: false,
                    altering_capabilities: false,
                    next_parameter: 2,
                },
            ),
            (
                2,
                ConfigurationParameterInfo {
                    parameter: 2,
                    size: 2,
                    format: 0,
                    read_only: false,
                    altering_capabilities: false,
                    next_parameter: 0,
                },
            ),
        ]);
        probe.config_names = BTreeMap::from([
            (1, "Dimming speed".to_string()),
            (2, "Minimum level".to_string()),
        ]);
        editor.node_probe = Some(probe);

        let message = fill_capabilities_from_node_info(&mut editor, None).expect("fill");
        assert!(message.contains("10 properties"), "{message}");
        assert!(message.contains("2 actions"), "{message}");
        assert!(message.contains("1 event"), "{message}");
        let draft = editor.draft.as_ref().unwrap();
        assert_eq!(draft.properties.len(), 10);
        assert_eq!(draft.actions.len(), 2);
        assert_eq!(draft.events.len(), 1);
        assert!(draft.properties.contains_key("on"));
        assert!(draft.properties.contains_key("level"));
        let dimming = &draft.properties["dimming_speed"];
        assert_eq!(dimming.title.as_deref(), Some("Dimming speed"));
        assert_eq!(dimming.codec, "configuration");
        assert_eq!(dimming.params.get("parameter"), Some(&json!(1)));
        let minimum = &draft.properties["minimum_level"];
        assert_eq!(minimum.params.get("size"), Some(&json!(2)));
        assert_eq!(minimum.params.get("signed"), Some(&json!(true)));
        assert_eq!(
            draft.properties["nodes_1"].title.as_deref(),
            Some("Lifeline")
        );
        assert_eq!(
            draft.properties["nodes_1"].params.get("group"),
            Some(&json!(1))
        );
        assert_eq!(
            draft.properties["groupCommands_2"].title.as_deref(),
            Some("Scene controls commands")
        );
        assert!(draft.actions.contains_key("setLevel"));
        assert!(draft.actions.contains_key("toggle"));
        assert!(draft.events.contains_key("scene"));
        assert_eq!(draft.property_order.len(), 10);
        assert!(editor.poll_text.contains_key("dimming_speed"));

        let message = fill_capabilities_from_node_info(&mut editor, None).expect("refill");
        assert!(message.contains("No new capabilities"), "{message}");
        let draft = editor.draft.as_ref().unwrap();
        assert_eq!(draft.properties.len(), 10);
    }

    #[test]
    fn node_probe_discovers_classes_groups_and_parameters() {
        let binding = test_binding(3);
        let service = ServiceRef::Alias {
            alias: "ZW".to_string(),
        };
        let mut probe = ThingNodeProbe::start("main", &binding, service).expect("probe");
        let first = probe.pending_send.clone().expect("node info request");
        assert_eq!(node_info::parse_request_node_info_node(&first), Some(3));

        let handler = |source: u8, data: &[u8]| {
            let mut body = vec![0x04, 0x00, source, data.len() as u8];
            body.extend_from_slice(data);
            hodeco_zwave::framing::request(&body)
        };
        let update =
            hodeco_zwave::framing::request(&[0x49, 0x84, 3, 6, 0x04, 0x11, 0x06, 0x85, 0x59, 0x70]);
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&update);
        let info = probe.info.as_ref().expect("node info");
        assert_eq!(info.supported_classes, vec![0x85, 0x59, 0x70]);
        assert!(probe.pending_send.is_some());
        let (nodes, command) =
            hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap()).expect("send");
        assert_eq!(nodes, vec![3]);
        assert_eq!((command.command_class, command.command), (0x85, 0x05));

        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(3, &[0x85, 0x06, 2]));
        let (_, command) =
            hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap()).expect("name1");
        assert_eq!(
            (command.command_class, command.command, command.params),
            (0x59, 0x01, vec![1])
        );
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(
            3,
            &[
                0x59, 0x02, 1, 8, b'L', b'i', b'f', b'e', b'l', b'i', b'n', b'e',
            ],
        ));
        let (_, command) =
            hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap()).expect("name2");
        assert_eq!(command.params, vec![2]);
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(3, &[0x59, 0x02, 2, 0]));
        let (_, command) = hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap())
            .expect("properties1");
        assert_eq!((command.command_class, command.command), (0x70, 0x0E));
        assert_eq!(command.params, vec![0, 1]);

        let mut report1 = vec![0x70, 0x0F, 0, 1, 1 | (1 << 3), 0, 10, 1, 0, 2];
        report1.push(0);
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(3, &report1));
        let (_, command) = hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap())
            .expect("properties2");
        assert_eq!(command.params, vec![0, 2]);

        let mut report2 = vec![0x70, 0x0F, 0, 2, 1 | (1 << 3), 0, 10, 1, 0, 0];
        report2.push(0);
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(3, &report2));
        let (_, command) = hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap())
            .expect("config name1");
        assert_eq!((command.command_class, command.command), (0x70, 0x0A));
        assert_eq!(command.params, vec![0, 1]);
        let mut name1 = vec![0x70, 0x0B, 0, 1, 0];
        name1.extend_from_slice(b"Dimming speed");
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(3, &name1));
        let (_, command) = hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap())
            .expect("config name2");
        assert_eq!(command.params, vec![0, 2]);
        let mut name2 = vec![0x70, 0x0B, 0, 2, 0];
        name2.extend_from_slice(b"Minimum level");
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(3, &name2));

        assert!(probe.pending_send.is_none());
        assert!(!probe.active());
        assert_eq!(
            probe.group_names.get(&1).map(String::as_str),
            Some("Lifeline")
        );
        assert_eq!(probe.config_parameters.len(), 2);
        assert_eq!(probe.config_parameters[&2].next_parameter, 0);
        assert_eq!(
            probe.config_names.get(&2).map(String::as_str),
            Some("Minimum level")
        );
    }
    #[test]
    fn fill_ignores_invalid_zero_size_configuration_metadata() {
        let mut editor = test_editor_with_binding(115);
        let binding = test_binding(115);
        let service = ServiceRef::Alias {
            alias: "zw".to_string(),
        };
        let mut probe = ThingNodeProbe::start("main", &binding, service).expect("probe");
        probe.info = Some(NodeInfo {
            node_id: 115,
            basic_device_class: 0x04,
            generic_device_class: 0x11,
            specific_device_class: 0x00,
            supported_classes: vec![0x26, 0x5B, 0x70, 0x85],
            controlled_classes: Vec::new(),
        });
        probe.group_count = Some(2);
        probe.group_names = BTreeMap::from([(1, "Lifeline".to_string())]);
        probe.config_parameters = BTreeMap::from([(
            1,
            ConfigurationParameterInfo {
                parameter: 1,
                size: 0,
                format: 0,
                read_only: false,
                altering_capabilities: false,
                next_parameter: 3,
            },
        )]);
        editor.node_probe = Some(probe);

        let message =
            fill_capabilities_from_node_info(&mut editor, Some(CodecKind::Property)).expect("fill");
        assert!(message.contains("properties"), "{message}");
        let draft = editor.draft.as_ref().unwrap();
        let configuration = &draft.properties["configuration"];
        assert_eq!(configuration.params.get("parameter"), Some(&json!(1)));
        assert!(!configuration.params.contains_key("size"));
        assert!(draft.events.is_empty(), "filtered fill must skip events");
    }

    #[test]
    fn node_probe_continues_real_node_115_after_zero_size_parameter() {
        let binding = test_binding(115);
        let service = ServiceRef::Alias {
            alias: "zw".to_string(),
        };
        let mut probe = ThingNodeProbe::start("main", &binding, service).expect("probe");
        let handler = |source: u8, data: &[u8]| {
            let mut body = vec![0x04, 0x00, source, data.len() as u8];
            body.extend_from_slice(data);
            hodeco_zwave::framing::request(&body)
        };
        // Captured from a real node 115 ZW_REQUEST_NODE_INFO response.
        let update = hodeco_zwave::framing::request(&[
            0x49, 0x84, 0x73, 0x13, 0x04, 0x11, 0x00, 0x5e, 0x85, 0x59, 0x5a, 0x7a, 0x87, 0x72,
            0x8e, 0x73, 0x9f, 0x6c, 0x55, 0x86, 0x26, 0x70, 0x5b,
        ]);
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&update);
        assert_eq!(
            probe
                .info
                .as_ref()
                .map(|info| info.supported_classes.as_slice()),
            Some(
                &[
                    0x5e, 0x85, 0x59, 0x5a, 0x7a, 0x87, 0x72, 0x8e, 0x73, 0x9f, 0x6c, 0x55, 0x86,
                    0x26, 0x70, 0x5b
                ][..]
            )
        );

        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(115, &[0x85, 0x06, 2]));
        let (_, command) =
            hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap()).expect("group 1");
        assert_eq!(
            (command.command_class, command.command, command.params),
            (0x59, 0x01, vec![1])
        );
        let mut name1 = vec![0x59, 0x02, 1, 8];
        name1.extend_from_slice(b"Lifeline");
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(115, &name1));
        let mut name2 = vec![0x59, 0x02, 2, 10];
        name2.extend_from_slice(b"On/Off/Dim");
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(115, &name2));
        let (_, command) =
            hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap()).expect("config 1");
        assert_eq!((command.command_class, command.command), (0x70, 0x0E));
        assert_eq!(command.params, vec![0, 1]);

        // Real node 115 parameter 1 report: size 0, nextParameterNumber 3.
        probe.awaiting_since = Some(Instant::now());
        probe.handle_message(&handler(115, &[0x70, 0x0F, 0, 1, 0, 0, 3, 2]));
        let (_, command) =
            hodeco_zwave::outgoing_command(probe.pending_send.as_ref().unwrap()).expect("config 3");
        assert_eq!((command.command_class, command.command), (0x70, 0x0E));
        assert_eq!(command.params, vec![0, 3]);
        assert_eq!(
            probe.group_names.get(&2).map(String::as_str),
            Some("On/Off/Dim")
        );

        let mut editor = test_editor_with_binding(115);
        editor.node_probe = Some(probe);
        let message = fill_capabilities_from_node_info(&mut editor, None).expect("fill");
        assert!(message.contains("properties"), "{message}");
        let draft = editor.draft.as_ref().unwrap();
        for key in [
            "level",
            "indicator",
            "configuration",
            "nodes_1",
            "nodes_2",
            "groupCommands_2",
        ] {
            assert!(
                draft.properties.contains_key(key),
                "missing {key}: {:?}",
                draft.properties.keys().collect::<Vec<_>>()
            );
        }
        assert!(
            !draft.properties["configuration"]
                .params
                .contains_key("size")
        );
        assert_eq!(
            draft.properties["nodes_1"].title.as_deref(),
            Some("Lifeline")
        );
        assert_eq!(
            draft.properties["groupCommands_2"].title.as_deref(),
            Some("On/Off/Dim commands")
        );
        assert!(draft.actions.contains_key("setLevel"));
        assert!(draft.actions.contains_key("toggle"));
        assert!(draft.events.contains_key("scene"));
    }
    #[test]
    fn latest_property_order_follows_configuration_order() {
        let mut properties = BTreeMap::new();
        for name in ["alpha", "middle", "zeta"] {
            properties.insert(
                name.to_string(),
                property_info(name, vec![CodecOp::Read], false),
            );
        }
        let info = ThingInfo {
            id: "ordered".to_string(),
            title: "Ordered".to_string(),
            description: String::new(),
            location: None,
            scopes: Vec::new(),
            metadata: Default::default(),
            history: None,
            bindings: BTreeMap::new(),
            properties,
            actions: BTreeMap::new(),
            events: BTreeMap::new(),
            property_order: vec!["zeta".to_string(), "alpha".to_string()],
            action_order: Vec::new(),
            event_order: Vec::new(),
        };
        let ui = ThingsUi::default();
        let latest = BTreeMap::new();
        assert_eq!(
            ui.filtered_latest_property_names(&info, &latest),
            vec![
                "zeta".to_string(),
                "alpha".to_string(),
                "middle".to_string()
            ]
        );
    }
}
