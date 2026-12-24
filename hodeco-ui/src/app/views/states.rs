//! States tab: collector list/editor, latest values, record log, and a
//! message-like context pane for raw state records.

use super::super::{App, MessageView};
use super::{builder, messages};
use crate::model;
use crate::theme::palette;
use crate::ui::fields;
use crate::ui::list;
use crate::ui::widgets::ScrollAreaFocusExt as _;
use crate::ui::widgets::{self, ComboOptions, ListNav, Tone};

use egui::{RichText, Ui};
use egui_extras::{Column, TableBuilder};
use hodeco_contract::domain::{
    Message, MessageState, ServiceInfo, ServiceRef, StateDefinition, StateInfo, StateLatestPoint,
    StateProbe, StateRecord, StateRequest, StateResponse, StateSource, StateTarget,
    StateZWaveCommand, StateZWaveResponse,
};
use hodeco_contract::utils::{Base64Bytes, HumanDuration, Size};
use hodeco_zwave::definitions;
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::time::Duration;

const MAX_FIELD_WIDTH: f32 = 760.0;
const NAV_WIDTH: f32 = 240.0;
/// Enough width for every Latest column, including the final Action column.
const STATE_LATEST_MIN_WIDTH: f32 = 930.0;
/// Keeps the collector Actions column visible at the default window width.
const STATE_COLLECTORS_MIN_WIDTH: f32 = 1190.0;
/// The State log keeps a wide, resizable Summary column and scrolls on narrow
/// windows instead of hiding the last column.
const STATE_LOG_MIN_WIDTH: f32 = 1160.0;

fn field_width(ui: &Ui) -> f32 {
    ui.available_width().clamp(240.0, MAX_FIELD_WIDTH)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateLogFilters {
    pub devices: Vec<String>,
    pub source: Option<StateSource>,
    pub period_hours: u32,
}

impl Default for StateLogFilters {
    fn default() -> Self {
        Self {
            devices: Vec::new(),
            source: None,
            period_hours: 24,
        }
    }
}

impl StateLogFilters {
    pub fn matches(
        &self,
        record: &StateRecord,
        from: Option<chrono::DateTime<chrono::Utc>>,
    ) -> bool {
        (self.devices.is_empty() || self.devices.contains(&record.device))
            && self.source.is_none_or(|source| source == record.source)
            && from.is_none_or(|from| record.time >= from)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum StateLatestKind {
    #[default]
    All,
    States,
    Things,
}

impl StateLatestKind {
    pub const ALL: [Self; 3] = [Self::All, Self::States, Self::Things];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::States => "States only",
            Self::Things => "Things only",
        }
    }

    pub fn matches(self, state_id: &str) -> bool {
        match self {
            Self::All => true,
            Self::States => !is_thing_collector_id(state_id),
            Self::Things => is_thing_collector_id(state_id),
        }
    }
}

pub(crate) fn is_thing_collector_id(state_id: &str) -> bool {
    state_id
        .strip_prefix("things/")
        .is_some_and(|thing_id| !thing_id.is_empty())
}

pub(crate) fn latest_visible_indices(
    points: &[StateLatestPoint],
    kind: StateLatestKind,
    state_filter: Option<&str>,
) -> Vec<usize> {
    points
        .iter()
        .enumerate()
        .filter_map(|(index, point)| {
            (kind.matches(&point.state_id)
                && state_filter.is_none_or(|state_id| point.state_id == state_id))
            .then_some(index)
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct StatesUi {
    pub states: Vec<StateInfo>,
    pub loading: bool,
    pub error: Option<String>,
    pub collectors_selected: Option<usize>,
    pub editor: Option<StateEditor>,
    pub confirm_delete: Option<String>,
    pub latest: Vec<StateLatestPoint>,
    pub latest_loading: bool,
    pub latest_error: Option<String>,
    pub latest_generation: u64,
    pub latest_kind: StateLatestKind,
    pub latest_state_filter: Option<String>,
    pub latest_selected: Option<usize>,
    /// Body height of the latest table in the last frame.
    pub latest_list_height: f32,
    pub log_open: bool,
    pub log: Vec<StateRecord>,
    pub log_total: u64,
    pub log_loading: bool,
    pub log_window_offset: u64,
    pub log_window_loading: bool,
    pub log_error: Option<String>,
    pub log_generation: u64,
    pub log_state_filter: Option<String>,
    pub log_filters: StateLogFilters,
    /// Period lower bound frozen until the next explicit refresh/filter change.
    pub log_from: Option<chrono::DateTime<chrono::Utc>>,
    pub log_selected: Option<usize>,
    pub log_scroll_to_top: bool,
    /// Body height of the log table in the last frame.
    pub log_list_height: f32,
    /// First row rendered in the log table in the last frame.
    pub log_visible_start: u64,
    /// Rows visible in the log table in the last frame.
    pub log_visible_rows: usize,
    pub confirm_purge_log: Option<String>,
    pub context: Option<StateRecord>,
    pub view: MessageView,
    pub text_encoding: model::TextEncoding,
}

impl StatesUi {
    pub fn clear_latest(&mut self) {
        self.latest.clear();
        self.latest_selected = None;
        self.latest_loading = true;
        self.latest_error = None;
    }

    pub fn clear_log_selection(&mut self) {
        self.log_selected = None;
        self.context = None;
    }

    pub fn clear_log(&mut self) {
        self.log.clear();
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateSection {
    General,
    Targets,
    History,
}

impl StateSection {
    const ALL: [Self; 3] = [Self::General, Self::Targets, Self::History];

    const fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Targets => "Targets & probes",
            Self::History => "History log",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::General => 0,
            Self::Targets => 1,
            Self::History => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateNav {
    Section(StateSection),
    Target(usize),
    Probe { target: usize, probe: usize },
}

impl StateNav {
    const fn scroll_key(self) -> (u8, usize, usize) {
        match self {
            Self::Section(section) => (0, section.index(), 0),
            Self::Target(index) => (1, index, 0),
            Self::Probe { target, probe } => (2, target, probe),
        }
    }
}

#[derive(Debug, Clone)]
pub struct StateEditor {
    pub draft: StateDefinition,
    pub original: Option<StateDefinition>,
    initial: StateDefinition,
    pub is_new: bool,
    pub id_auto: bool,
    nav: StateNav,
    targets_expanded: bool,
    target_expanded: Vec<bool>,
    reveal_nav: bool,
    pub saving: bool,
    pub error: Option<String>,
    pub confirm_delete: bool,
    history_enabled: bool,
    history_rows: u32,
    history_size: String,
    target_intervals: Vec<String>,
    target_addresses: Vec<String>,
    target_id_auto: Vec<bool>,
    probe_id_auto: Vec<Vec<bool>>,
    params: BTreeMap<String, String>,
    command_fields: BTreeMap<String, BTreeMap<String, builder::SerialFieldState>>,
    update_matcher: BTreeMap<String, UpdateMatcher>,
    scroll_update: Option<(usize, usize, usize)>,
    copy_probes: Option<CopyProbesDialog>,
}

#[derive(Debug, Clone)]
struct CopyProbesDialog {
    target_index: usize,
    filter: String,
}

#[derive(Debug, Clone)]
enum UpdateMatcher {
    /// Field checkboxes driven by the Z-Wave command layout.
    Fields(BTreeSet<String>),
    /// Exact byte prefix for commands without a field layout or legacy configs.
    Raw,
}

impl Default for UpdateMatcher {
    fn default() -> Self {
        Self::Fields(BTreeSet::new())
    }
}

impl StateEditor {
    /// Refreshes service labels after the service list is loaded or changed.
    pub(crate) fn normalize_services(&mut self, services: &[ServiceInfo]) {
        model::normalize_state_services(services, &mut self.draft);
        if let Some(original) = &mut self.original {
            model::normalize_state_services(services, original);
        }
        model::normalize_state_services(services, &mut self.initial);
    }

    pub fn new(draft: StateDefinition, is_new: bool) -> Self {
        let history_enabled = draft.history.max_rows > 0;
        let history_rows = if history_enabled {
            draft.history.max_rows
        } else {
            hodeco_contract::domain::DEFAULT_STATE_HISTORY_ROWS
        };
        let history_size = draft.history.max_size.to_string();
        let target_intervals = draft
            .targets
            .iter()
            .map(|target| {
                target
                    .interval
                    .map(|value| value.to_string())
                    .unwrap_or_default()
            })
            .collect();
        let target_addresses = draft
            .targets
            .iter()
            .map(|target| target.addresses.join(", "))
            .collect();
        let target_count = draft.targets.len();
        let probe_id_auto = draft
            .targets
            .iter()
            .map(|target| vec![is_new; target.probes.len()])
            .collect();
        let update_matcher = draft
            .targets
            .iter()
            .enumerate()
            .flat_map(|(target_index, target)| {
                target
                    .probes
                    .iter()
                    .enumerate()
                    .flat_map(move |(probe_index, probe)| {
                        probe
                            .updates
                            .iter()
                            .enumerate()
                            .map(move |(update_index, update)| {
                                (
                                    update_key(target_index, probe_index, update_index),
                                    default_update_matcher(update),
                                )
                            })
                    })
            })
            .collect();
        Self {
            initial: draft.clone(),
            original: if is_new { None } else { Some(draft.clone()) },
            draft,
            is_new,
            id_auto: is_new,
            nav: StateNav::Section(StateSection::General),
            targets_expanded: true,
            target_expanded: vec![true; target_count],
            reveal_nav: false,
            saving: false,
            error: None,
            confirm_delete: false,
            history_enabled,
            history_rows,
            history_size,
            target_intervals,
            target_addresses,
            target_id_auto: vec![is_new; target_count],
            probe_id_auto,
            params: BTreeMap::new(),
            command_fields: BTreeMap::new(),
            update_matcher,
            scroll_update: None,
            copy_probes: None,
        }
    }

    pub(crate) fn select_target(&mut self, index: usize) {
        if index < self.draft.targets.len() {
            self.nav = StateNav::Target(index);
            self.targets_expanded = true;
            self.reveal_nav = true;
        }
    }

    pub(crate) fn select_probe(&mut self, target: usize, probe: usize) {
        if self
            .draft
            .targets
            .get(target)
            .is_some_and(|target| probe < target.probes.len())
        {
            self.nav = StateNav::Probe { target, probe };
            self.targets_expanded = true;
            if let Some(expanded) = self.target_expanded.get_mut(target) {
                *expanded = true;
            }
            self.reveal_nav = true;
        }
    }

    fn push_target(&mut self, target: StateTarget) {
        self.target_intervals.push(
            target
                .interval
                .map(|value| value.to_string())
                .unwrap_or_default(),
        );
        self.target_addresses.push(target.addresses.join(", "));
        self.target_id_auto.push(true);
        self.probe_id_auto.push(vec![true; target.probes.len()]);
        self.target_expanded.push(true);
        self.draft.targets.push(target);
        let index = self.draft.targets.len() - 1;
        self.select_target(index);
    }

    fn insert_target_after(&mut self, index: usize, target: StateTarget) {
        let position = (index + 1).min(self.draft.targets.len());
        self.target_intervals.insert(
            position,
            target
                .interval
                .map(|value| value.to_string())
                .unwrap_or_default(),
        );
        self.target_addresses
            .insert(position, target.addresses.join(", "));
        self.target_id_auto.insert(position, true);
        self.probe_id_auto
            .insert(position, vec![true; target.probes.len()]);
        self.target_expanded.insert(position, true);
        self.draft.targets.insert(position, target);
        self.select_target(position);
    }

    fn insert_probe_after(&mut self, target_index: usize, index: usize, probe: StateProbe) {
        let Some(target) = self.draft.targets.get_mut(target_index) else {
            return;
        };
        let position = (index + 1).min(target.probes.len());
        target.probes.insert(position, probe);
        if let Some(auto) = self.probe_id_auto.get_mut(target_index) {
            auto.insert(position, true);
        }
        if let Some(expanded) = self.target_expanded.get_mut(target_index) {
            *expanded = true;
        }
        self.select_probe(target_index, position);
    }

    fn remove_target_at(&mut self, index: usize) {
        if index >= self.draft.targets.len() {
            return;
        }
        self.draft.targets.remove(index);
        if index < self.target_intervals.len() {
            self.target_intervals.remove(index);
        }
        if index < self.target_addresses.len() {
            self.target_addresses.remove(index);
        }
        if index < self.target_id_auto.len() {
            self.target_id_auto.remove(index);
        }
        if index < self.probe_id_auto.len() {
            self.probe_id_auto.remove(index);
        }
        if index < self.target_expanded.len() {
            self.target_expanded.remove(index);
        }
        // Text and field caches are keyed by target/probe/update indices, so
        // rebuild them from the draft after a structural removal.
        self.params.clear();
        self.command_fields.clear();
        self.update_matcher.clear();
        self.scroll_update = None;
        self.after_remove_target(index);
    }

    fn remove_probe_at(&mut self, target_index: usize, probe_index: usize) {
        let Some(target) = self.draft.targets.get_mut(target_index) else {
            return;
        };
        if probe_index >= target.probes.len() {
            return;
        }
        target.probes.remove(probe_index);
        if let Some(auto) = self.probe_id_auto.get_mut(target_index)
            && probe_index < auto.len()
        {
            auto.remove(probe_index);
        }
        self.params.clear();
        self.command_fields.clear();
        self.update_matcher.clear();
        self.scroll_update = None;
        self.after_remove_probe(target_index, probe_index);
    }

    fn select_nav_if_changed(&mut self, nav: StateNav) {
        if self.nav != nav {
            self.nav = nav;
            self.reveal_nav = true;
            match nav {
                StateNav::Target(_) => self.targets_expanded = true,
                StateNav::Probe { target, .. } => {
                    self.targets_expanded = true;
                    if let Some(expanded) = self.target_expanded.get_mut(target) {
                        *expanded = true;
                    }
                }
                StateNav::Section(_) => {}
            }
        }
    }

    fn after_remove_target(&mut self, index: usize) {
        let len = self.draft.targets.len();
        let nav = match self.nav {
            StateNav::Target(selected) if selected == index => {
                if index < len {
                    StateNav::Target(index)
                } else if index > 0 {
                    StateNav::Target(index - 1)
                } else {
                    StateNav::Section(StateSection::Targets)
                }
            }
            StateNav::Target(selected) if selected > index => StateNav::Target(selected - 1),
            StateNav::Probe { target, .. } if target == index => {
                if index < len {
                    StateNav::Target(index)
                } else if index > 0 {
                    StateNav::Target(index - 1)
                } else {
                    StateNav::Section(StateSection::Targets)
                }
            }
            StateNav::Probe { target, probe } if target > index => StateNav::Probe {
                target: target - 1,
                probe,
            },
            nav => nav,
        };
        self.select_nav_if_changed(nav);
    }

    fn after_remove_probe(&mut self, target_index: usize, probe_index: usize) {
        let len = self
            .draft
            .targets
            .get(target_index)
            .map_or(0, |target| target.probes.len());
        let nav = match self.nav {
            StateNav::Probe { target, probe } if target == target_index && probe == probe_index => {
                if probe_index < len {
                    StateNav::Probe {
                        target: target_index,
                        probe: probe_index,
                    }
                } else if probe_index > 0 {
                    StateNav::Probe {
                        target: target_index,
                        probe: probe_index - 1,
                    }
                } else {
                    StateNav::Target(target_index)
                }
            }
            StateNav::Probe { target, probe } if target == target_index && probe > probe_index => {
                StateNav::Probe {
                    target: target_index,
                    probe: probe - 1,
                }
            }
            nav => nav,
        };
        self.select_nav_if_changed(nav);
    }

    fn reconcile_nav(&mut self) {
        let target_count = self.draft.targets.len();
        self.nav = match self.nav {
            StateNav::Target(index) if index < target_count => StateNav::Target(index),
            StateNav::Target(_) => StateNav::Section(StateSection::Targets),
            StateNav::Probe { target, probe } if target < target_count => {
                if probe < self.draft.targets[target].probes.len() {
                    StateNav::Probe { target, probe }
                } else {
                    StateNav::Target(target)
                }
            }
            StateNav::Probe { .. } => StateNav::Section(StateSection::Targets),
            nav => nav,
        };
    }

    pub fn is_dirty(&self) -> bool {
        let original = self.original.as_ref().unwrap_or(&self.initial);
        original != &self.draft
    }

    fn set_history_enabled(&mut self, enabled: bool) {
        if self.history_enabled == enabled {
            return;
        }
        self.history_enabled = enabled;
        if enabled {
            self.draft.history.max_rows = if self.history_rows > 0 {
                self.history_rows
            } else {
                hodeco_contract::domain::DEFAULT_STATE_HISTORY_ROWS
            };
            if self
                .history_size
                .trim()
                .parse::<Size>()
                .map_or(true, |size| size.as_bytes() == 0)
            {
                self.history_size = self.draft.history.max_size.to_string();
            }
        } else {
            if self.draft.history.max_rows > 0 {
                self.history_rows = self.draft.history.max_rows;
            }
            self.draft.history.max_rows = 0;
        }
    }

    /// Applies the server-normalized definition after a successful update and
    /// keeps the editor open, matching the task editor.
    pub fn apply_saved(&mut self, saved: StateDefinition) {
        self.draft = saved;
        self.original = Some(self.draft.clone());
        self.is_new = false;
        self.id_auto = false;
        self.saving = false;
        self.error = None;
        self.history_enabled = self.draft.history.max_rows > 0;
        self.history_rows = if self.history_enabled {
            self.draft.history.max_rows
        } else {
            hodeco_contract::domain::DEFAULT_STATE_HISTORY_ROWS
        };
        self.history_size = self.draft.history.max_size.to_string();
        self.target_intervals = self
            .draft
            .targets
            .iter()
            .map(|target| {
                target
                    .interval
                    .map(|value| value.to_string())
                    .unwrap_or_default()
            })
            .collect();
        self.target_addresses = self
            .draft
            .targets
            .iter()
            .map(|target| target.addresses.join(", "))
            .collect();
        self.target_id_auto.resize(self.draft.targets.len(), false);
        self.probe_id_auto
            .resize_with(self.draft.targets.len(), Vec::new);
        self.target_expanded.resize(self.draft.targets.len(), true);
        for (index, target) in self.draft.targets.iter().enumerate() {
            self.probe_id_auto[index].resize(target.probes.len(), false);
        }
        self.reconcile_nav();
    }

    fn sync_text_fields(&mut self) {
        while self.target_intervals.len() < self.draft.targets.len() {
            let index = self.target_intervals.len();
            let target = &self.draft.targets[index];
            self.target_intervals.push(
                target
                    .interval
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
            );
            self.target_addresses.push(target.addresses.join(", "));
            self.target_id_auto.push(true);
            self.probe_id_auto.push(vec![true; target.probes.len()]);
            self.target_expanded.push(true);
        }
        self.target_intervals.truncate(self.draft.targets.len());
        self.target_addresses.truncate(self.draft.targets.len());
        self.target_id_auto.truncate(self.draft.targets.len());
        self.probe_id_auto.truncate(self.draft.targets.len());
        self.target_expanded.truncate(self.draft.targets.len());
        for (target_index, target) in self.draft.targets.iter().enumerate() {
            while self.probe_id_auto[target_index].len() < target.probes.len() {
                self.probe_id_auto[target_index].push(true);
            }
            self.probe_id_auto[target_index].truncate(target.probes.len());
            for (probe_index, probe) in target.probes.iter().enumerate() {
                if let Some(request) = &probe.request {
                    let key = request_key(target_index, probe_index);
                    self.params
                        .entry(key.clone())
                        .or_insert_with(|| request_hex(request));
                    let fields_key = format!("fields:{key}");
                    if !self.command_fields.contains_key(&fields_key)
                        && let Some(states) = decode_request_fields(request)
                    {
                        self.command_fields.insert(fields_key, states);
                    }
                }
                for (response_index, response) in probe.responses.iter().enumerate() {
                    self.params
                        .entry(response_key(target_index, probe_index, response_index))
                        .or_insert_with(|| response_hex(response));
                }
                for (update_index, update) in probe.updates.iter().enumerate() {
                    let key = update_key(target_index, probe_index, update_index);
                    self.params
                        .entry(key.clone())
                        .or_insert_with(|| request_hex(update));
                    self.update_matcher
                        .entry(key.clone())
                        .or_insert_with(|| default_update_matcher(update));
                    let fields_key = format!("fields:{key}");
                    if !self.command_fields.contains_key(&fields_key)
                        && let Some(states) = decode_request_fields(update)
                    {
                        self.command_fields.insert(fields_key, states);
                    }
                }
            }
        }
    }

    fn validate_text_fields(&self) -> Result<(), String> {
        if self.history_enabled {
            let size = Size::from_str(self.history_size.trim())
                .map_err(|_| "History log size must be a size such as 10 MiB.".to_string())?;
            if size.as_bytes() < 1024 {
                return Err("History log size must be at least 1 KiB.".to_string());
            }
        }
        for (index, text) in self.target_intervals.iter().enumerate() {
            if index >= self.draft.targets.len() {
                break;
            }
            if !text.trim().is_empty() && HumanDuration::from_str(text).is_err() {
                return Err(format!(
                    "Target {} has an invalid poll interval.",
                    index + 1
                ));
            }
        }
        Ok(())
    }

    fn apply_history_text(&mut self) -> Result<(), String> {
        self.validate_text_fields()?;
        if self.history_enabled {
            self.draft.history.max_size = Size::from_str(self.history_size.trim())
                .map_err(|_| "History log size must be a size such as 10 MiB.".to_string())?;
            if self.draft.history.max_rows == 0 {
                self.draft.history.max_rows = if self.history_rows > 0 {
                    self.history_rows
                } else {
                    hodeco_contract::domain::DEFAULT_STATE_HISTORY_ROWS
                };
            }
        } else {
            self.draft.history.max_rows = 0;
        }
        for (index, text) in self.target_intervals.iter().enumerate() {
            let Some(target) = self.draft.targets.get_mut(index) else {
                continue;
            };
            target.interval =
                if text.trim().is_empty() {
                    None
                } else {
                    Some(HumanDuration::from_str(text).map_err(|_| {
                        format!("Target {} has an invalid poll interval.", index + 1)
                    })?)
                };
        }
        Ok(())
    }
}

fn request_key(target: usize, probe: usize) -> String {
    format!("request:{target}:{probe}")
}

fn response_key(target: usize, probe: usize, response: usize) -> String {
    format!("response:{target}:{probe}:{response}")
}

fn update_key(target: usize, probe: usize, write: usize) -> String {
    format!("update:{target}:{probe}:{write}")
}

fn request_hex(request: &StateRequest) -> String {
    match request {
        StateRequest::ZWave(command) => hodeco_codec::hex::spaced_hex(command.params.as_slice()),
    }
}

fn default_update_matcher(update: &StateRequest) -> UpdateMatcher {
    let StateRequest::ZWave(command) = update;
    if command.params.is_empty() {
        return UpdateMatcher::Fields(BTreeSet::new());
    }
    let definitions = definitions::bundled();
    let Some(definition) = definitions.command(command.command_class, command.command) else {
        return UpdateMatcher::Raw;
    };
    if definition.fields.is_empty() {
        return UpdateMatcher::Raw;
    }
    if !command.mask.is_empty() {
        return UpdateMatcher::Fields(builder::selected_match_fields(
            definition.fields,
            command.mask.as_slice(),
            command.params.len(),
        ));
    }
    if let Some(states) = builder::decode_fields(definition.fields, command.params.as_slice())
        && builder::encode_fields(definition.fields, &states)
            .is_ok_and(|bytes| bytes.as_slice() == command.params.as_slice())
    {
        return UpdateMatcher::Fields(
            builder::matchable_fields(definition.fields, &[])
                .into_iter()
                .collect(),
        );
    }
    UpdateMatcher::Raw
}

fn decode_request_fields(
    request: &StateRequest,
) -> Option<BTreeMap<String, builder::SerialFieldState>> {
    let StateRequest::ZWave(command) = request;
    decode_command_fields(
        command.command_class,
        command.command,
        command.params.as_slice(),
    )
}

fn decode_command_fields(
    command_class: u8,
    command: u8,
    params: &[u8],
) -> Option<BTreeMap<String, builder::SerialFieldState>> {
    if params.is_empty() {
        return None;
    }
    let definitions = definitions::bundled();
    let definition = definitions.command(command_class, command)?;
    if definition.fields.is_empty() {
        return None;
    }
    builder::decode_fields(definition.fields, params)
}

fn response_hex(response: &StateResponse) -> String {
    match response {
        StateResponse::ZWave(command) => command
            .params
            .as_ref()
            .map(|params| hodeco_codec::hex::spaced_hex(params.as_slice()))
            .unwrap_or_default(),
    }
}

pub(crate) fn ui_collectors(app: &mut App, ui: &mut Ui) {
    if app.states.editor.is_some() {
        editor_ui(app, ui);
        return;
    }

    let theme = app.theme;
    let palette = app.palette();
    let ready = app.gateway.phase() == crate::client::Phase::Ready;
    let total = app.states.states.len();
    let errors: u32 = app.states.states.iter().map(|info| info.error_count).sum();
    let probes: u32 = app.states.states.iter().map(|info| info.point_count).sum();
    let subtitle = if total == 0 {
        "No collectors".to_string()
    } else {
        format!("{total} collectors · {probes} probes · {errors} errors")
    };
    let mut header_focus = Vec::new();
    widgets::page_header(ui, theme, "State collectors", Some(&subtitle), |ui| {
        let add = ui.button("Add state");
        header_focus.push(add.id);
        if add.clicked() {
            app.open_state_editor(None);
        }
        let refresh = ui.button("Refresh");
        header_focus.push(refresh.id);
        if refresh.clicked() {
            app.refresh_states();
        }
    });
    header_focus.reverse();
    widgets::record_focus_ids(ui, header_focus);

    if let Some(error) = &app.states.error {
        let message = error.clone();
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Could not load state collectors",
            Some(&message),
            |ui| {
                let response = ui.button("Retry");
                widgets::record_focus_response(ui, &response);
                if response.clicked() {
                    app.refresh_states();
                }
            },
        );
    }

    let rows = &app.states.states;
    let len = rows.len();
    let page = widgets::visible_page_rows(ui, 44.0, 28.0);
    let (mut selected, nav) = list::list_selection(
        ui,
        theme,
        "state-collectors-list",
        app.states.collectors_selected,
        len,
        0,
        page,
        app.dialog.is_none(),
    );
    let mut clicked_selection = None;
    let mut row_focus = Vec::new();
    let mut activate = None;
    let mut open_edit = None;
    let mut open_latest = None;
    let mut open_log = None;
    let mut poll_state = None;
    let mut delete_state = None;
    let mut toggle_enabled = None;

    if len == 0 {
        if app.states.loading {
            widgets::loading_state(ui, theme, "Loading state collectors…");
        } else {
            widgets::empty_state(
                ui,
                theme,
                "No state collectors",
                "Create a collector to poll device state in the background.",
            );
        }
    } else {
        widgets::allow_text_selection(ui);
        egui::ScrollArea::horizontal()
            .id_salt("state-collectors-horizontal")
            .auto_shrink([false, true])
            .show_focus_scroll(ui, |ui| {
                ui.set_min_width(STATE_COLLECTORS_MIN_WIDTH);
                let mut table = TableBuilder::new(ui)
                    .id_salt("state-collectors-table")
                    .striped(true)
                    .resizable(true)
                    .sense(egui::Sense::hover())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(Column::initial(170.0).at_least(140.0).clip(true))
                    .column(Column::initial(70.0).at_least(60.0))
                    .column(Column::initial(80.0).at_least(70.0))
                    .column(Column::initial(80.0).at_least(70.0))
                    .column(Column::initial(80.0).at_least(70.0))
                    .column(Column::initial(150.0).at_least(120.0))
                    .column(Column::initial(150.0).at_least(120.0))
                    .column(Column::remainder().at_least(260.0));
                if nav.is_some()
                    && let Some(index) = selected
                {
                    table = table.scroll_to_row(index, None);
                }
                table
                    .header(28.0, |mut header| {
                        for title in [
                            "Name / ID",
                            "Enabled",
                            "Targets",
                            "Probes",
                            "Errors",
                            "Last observed",
                            "Next poll",
                            "Actions",
                        ] {
                            header.col(|ui| {
                                let response = ui.label(RichText::new(title).strong());
                                if title == "Probes" {
                                    response.on_hover_text(
                                        "Runtime probes: each target address × probe definition is one probe.",
                                    );
                                }
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(44.0, len, |mut row| {
                            let index = row.index();
                            let info = &rows[index];
                            let state = &info.state;
                            row.set_selected(selected == Some(index));
                            row.col(|ui| {
                                ui.vertical(|ui| {
                                    let name = if state.enabled {
                                        RichText::new(&state.name).strong()
                                    } else {
                                        RichText::new(&state.name).strong().color(palette.muted)
                                    };
                                    ui.add(egui::Label::new(name).truncate())
                                        .on_hover_text(&state.name);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&state.id).small().color(palette.muted),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&state.id);
                                });
                            });
                            row.col(|ui| {
                                let mut enabled = state.enabled;
                                let response = ui
                                    .add_enabled(ready, egui::Checkbox::without_text(&mut enabled))
                                    .on_hover_text("Enable or disable this collector");
                                if ready {
                                    row_focus.push((index, response.id));
                                }
                                if response.changed() {
                                    toggle_enabled = Some((state.clone(), enabled));
                                }
                            });
                            row.col(|ui| {
                                ui.label(state.targets.len().to_string());
                            });
                            row.col(|ui| {
                                ui.label(info.point_count.to_string());
                            });
                            row.col(|ui| {
                                if info.error_count == 0 {
                                    ui.label("—");
                                } else {
                                    ui.colored_label(palette.red, info.error_count.to_string());
                                }
                            });
                            row.col(|ui| {
                                if let Some(observed) = info.last_observed {
                                    ui.label(
                                        RichText::new(model::format_datetime(observed)).small(),
                                    );
                                } else {
                                    ui.label(RichText::new("—").color(palette.muted));
                                }
                            });
                            row.col(|ui| {
                                if let Some(next) = info.next_poll {
                                    ui.label(RichText::new(model::format_datetime(next)).small());
                                } else {
                                    ui.label(RichText::new("—").color(palette.muted));
                                }
                            });
                            row.col(|ui| {
                                ui.horizontal(|ui| {
                                    let edit = ui.add(egui::Button::new("Edit").small());
                                    row_focus.push((index, edit.id));
                                    if edit.clicked() {
                                        open_edit = Some(state.clone());
                                    }
                                    let latest = ui
                                        .add(egui::Button::new("Latest").small())
                                        .on_hover_text("Show current values");
                                    row_focus.push((index, latest.id));
                                    if latest.clicked() {
                                        open_latest = Some(state.id.clone());
                                    }
                                    let log = ui
                                        .add(egui::Button::new("History log").small())
                                        .on_hover_text("Browse the history log");
                                    row_focus.push((index, log.id));
                                    if log.clicked() {
                                        open_log = Some(state.id.clone());
                                    }
                                    let poll = ui
                                        .add_enabled(
                                            state.enabled,
                                            egui::Button::new("Poll").small(),
                                        )
                                        .on_hover_text("Queue an immediate refresh");
                                    if state.enabled {
                                        row_focus.push((index, poll.id));
                                    }
                                    if poll.clicked() {
                                        poll_state = Some(state.id.clone());
                                    }
                                    let delete = ui.add(egui::Button::new("Delete").small());
                                    row_focus.push((index, delete.id));
                                    if delete.clicked() {
                                        delete_state = Some(state.id.clone());
                                    }
                                });
                            });
                            let response = row.response();
                            if response.clicked() || widgets::row_clicked(&response) {
                                clicked_selection = Some(index);
                            }
                            if response.double_clicked() || widgets::row_double_clicked(&response) {
                                open_edit = Some(state.clone());
                            }
                        });
                    });
            });
    }

    if let Some(index) = clicked_selection {
        selected = Some(index);
        app.states.collectors_selected = Some(index);
    }
    if let Some(nav) = nav {
        if nav == ListNav::Activate
            && let Some(info) = selected.and_then(|index| rows.get(index))
        {
            activate = Some(info.state.clone());
        }
        app.states.collectors_selected = selected;
    } else {
        app.states.collectors_selected = selected;
    }
    widgets::record_row_focus_controls(ui, app.states.collectors_selected, &row_focus);
    if let Some((state, enabled)) = toggle_enabled {
        app.set_state_enabled(&state, enabled);
    }
    if let Some(state) = activate {
        app.open_state_editor(Some(state));
    }
    if let Some(state) = open_edit {
        app.open_state_editor(Some(state));
    }
    if let Some(id) = open_latest {
        app.open_states_latest(&id);
    }
    if let Some(id) = open_log {
        app.open_state_log(&id);
    }
    if let Some(id) = poll_state {
        app.poll_state(&id);
    }
    if let Some(id) = delete_state {
        app.states.confirm_delete = Some(id);
    }

    if let Some(id) = app.states.confirm_delete.clone() {
        let detail = format!("Delete state '{id}' and its saved history log?");
        match widgets::confirm_modal(
            ui.ctx(),
            theme,
            "delete-state",
            "Delete state",
            &detail,
            "Delete state",
        ) {
            Some(true) => app.delete_state(&id),
            Some(false) => app.states.confirm_delete = None,
            None => {}
        }
    }
}

fn editor_ui(app: &mut App, ui: &mut Ui) {
    let Some(mut editor) = app.states.editor.take() else {
        return;
    };
    editor.sync_text_fields();
    editor.reconcile_nav();
    let theme = app.theme;
    let palette = app.palette();
    let ready = app.gateway.phase() == crate::client::Phase::Ready;
    let mut keep = true;
    let mut save = false;
    let mut close = false;
    let mut discard = false;
    let validation_error = editor.validate_text_fields().err();
    let header_error = validation_error.clone().or_else(|| editor.error.clone());
    let close_blocked = validation_error.is_some() || (editor.error.is_some() && editor.is_dirty());

    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                !editor.saving && !close_blocked,
                egui::Button::new("← States"),
            )
            .on_disabled_hover_text(
                "Resolve the error before leaving; use Discard to close without saving",
            )
            .clicked()
        {
            close = true;
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(if editor.is_new {
                "New state collector"
            } else {
                "Edit state collector"
            })
            .size(18.0)
            .strong(),
        );
        if !editor.is_new {
            ui.label(RichText::new(&editor.draft.id).small().color(palette.muted));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(!editor.saving && !close_blocked, egui::Button::new("Close"))
                .on_hover_text("Close the editor; unsaved changes are protected")
                .on_disabled_hover_text(
                    "Resolve the error before closing; use Discard to leave without saving",
                )
                .clicked()
            {
                close = true;
            }
            ui.add_space(18.0);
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
            ui.add_space(4.0);
            if ui
                .add_enabled(editor.is_dirty(), egui::Button::new("Discard"))
                .clicked()
            {
                discard = true;
            }
            ui.add_space(8.0);
            if !editor.is_new
                && ui
                    .add_enabled(
                        ready,
                        egui::Button::new(RichText::new("Delete state").color(palette.red)),
                    )
                    .clicked()
            {
                editor.confirm_delete = true;
            }
            if let Some(error) = &header_error {
                ui.add_space(12.0);
                ui.add(egui::Label::new(RichText::new(error).color(palette.red).size(13.5)).wrap())
                    .on_hover_text(error);
            }
        });
    });
    ui.separator();

    let nav_key = editor.nav.scroll_key();
    ui.horizontal_top(|ui| {
        ui.set_min_width(ui.available_width());
        let nav_height = ui.available_height();
        ui.allocate_ui_with_layout(
            egui::vec2(NAV_WIDTH, nav_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("state-editor-nav")
                    .auto_shrink([false, false])
                    .show_focus_scroll(ui, |ui| {
                        state_nav_tree(ui, &mut editor);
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
                if state_nav_has_actions(editor.nav) {
                    state_detail_actions(app, ui, &mut editor);
                    ui.separator();
                }
                let scroll_height = ui.available_height();
                egui::ScrollArea::vertical()
                    .id_salt(("state-editor-scroll", nav_key))
                    .max_height(scroll_height)
                    .auto_shrink([false, false])
                    .show_focus_scroll(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        match editor.nav {
                            StateNav::Section(StateSection::General) => {
                                general_section(app, ui, &mut editor)
                            }
                            StateNav::Section(StateSection::Targets) => {
                                targets_overview(app, ui, &mut editor)
                            }
                            StateNav::Target(index) => target_detail(app, ui, &mut editor, index),
                            StateNav::Probe { target, probe } => {
                                probe_detail(app, ui, &mut editor, target, probe)
                            }
                            StateNav::Section(StateSection::History) => {
                                history_section(app, ui, &mut editor)
                            }
                        }
                    });
            },
        );
    });

    if editor.copy_probes.is_some()
        && let Some((target, probe)) = copy_probes_dialog(
            app,
            ui,
            &mut editor.draft,
            &mut editor.probe_id_auto,
            &mut editor.copy_probes,
        )
    {
        editor.select_probe(target, probe);
    }

    if editor.confirm_delete {
        let detail = format!(
            "Delete state '{}'? The saved history log is removed too.",
            editor.draft.id
        );
        match widgets::confirm_modal(
            ui.ctx(),
            theme,
            "delete-state-editor",
            "Delete state",
            &detail,
            "Delete state",
        ) {
            Some(true) => {
                editor.confirm_delete = false;
                let id = editor.draft.id.clone();
                app.delete_state(&id);
            }
            Some(false) => editor.confirm_delete = false,
            None => {}
        }
    }
    if close {
        if editor.is_dirty() {
            editor.error =
                Some("Save or discard the changes before leaving the editor.".to_string());
        } else {
            keep = false;
        }
    }
    if discard {
        keep = false;
    }
    if save {
        match editor.apply_history_text() {
            Ok(()) => {
                editor.error = None;
                editor.saving = true;
                let draft = editor.draft.clone();
                let is_new = editor.is_new;
                app.states.editor = Some(editor);
                app.save_state(draft, is_new);
                return;
            }
            Err(error) => editor.error = Some(error),
        }
    }
    if keep {
        app.states.editor = Some(editor);
    }
}

fn general_section(app: &mut App, ui: &mut Ui, editor: &mut StateEditor) {
    let theme = app.theme;
    let previous = editor
        .original
        .clone()
        .unwrap_or_else(|| editor.initial.clone());
    widgets::control_group_fill(ui, "Details", |ui| {
        egui::Grid::new("state-general-grid")
            .num_columns(2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                widgets::field_label(ui, theme, "Name");
                widgets::field_with_note(
                    ui,
                    theme,
                    "Display name shown in the collector list.",
                    |ui| {
                        let changed = fields::text(
                            ui,
                            theme,
                            &mut editor.draft.name,
                            &previous.name,
                            "Dashboard states",
                            field_width(ui),
                        );
                        if changed && editor.is_new && editor.id_auto {
                            editor.draft.id = hodeco_contract::utils::id_from_name(
                                "state",
                                editor.draft.name.trim(),
                            );
                        }
                    },
                );
                ui.end_row();
                widgets::field_label(ui, theme, "ID");
                widgets::field_with_note(
                    ui,
                    theme,
                    if editor.is_new {
                        "ASCII slug; generated from the name when left empty."
                    } else {
                        "The ID cannot be changed after creation."
                    },
                    |ui| {
                        if editor.is_new {
                            let changed = fields::auto_text(
                                ui,
                                theme,
                                &mut editor.draft.id,
                                &previous.id,
                                "generated from the name",
                                180.0,
                                360.0,
                            );
                            if changed {
                                editor.id_auto = editor.draft.id.trim().is_empty();
                            }
                        } else {
                            ui.label(RichText::new(&editor.draft.id).monospace());
                        }
                    },
                );
                ui.end_row();
                widgets::field_label(ui, theme, "Description");
                widgets::field_with_note(ui, theme, "Optional notes for operators.", |ui| {
                    fields::multiline(
                        ui,
                        theme,
                        &mut editor.draft.description,
                        &previous.description,
                        3,
                        field_width(ui),
                    );
                });
                ui.end_row();
                widgets::field_label(ui, theme, "Enabled");
                widgets::field_with_note(
                    ui,
                    theme,
                    "Disabled collectors keep their state and history log but stop polling.",
                    |ui| {
                        fields::checkbox(
                            ui,
                            theme,
                            &mut editor.draft.enabled,
                            "Enabled",
                            previous.enabled,
                        );
                    },
                );
                ui.end_row();
            });
    });
}

fn state_nav_tree(ui: &mut Ui, editor: &mut StateEditor) {
    let targets: Vec<(String, Vec<(String, String)>)> = editor
        .draft
        .targets
        .iter()
        .enumerate()
        .map(|(target_index, target)| {
            let label = if target.name.trim().is_empty() {
                format!("Target {}", target_index + 1)
            } else {
                target.name.trim().to_string()
            };
            let probes = target
                .probes
                .iter()
                .enumerate()
                .map(|(probe_index, probe)| {
                    let label = if probe.name.trim().is_empty() {
                        format!("Probe {}", probe_index + 1)
                    } else {
                        probe.name.trim().to_string()
                    };
                    let hint = if probe.request.is_some() {
                        "polling"
                    } else {
                        "listen-only"
                    };
                    (label, hint.to_string())
                })
                .collect();
            (label, probes)
        })
        .collect();
    let target_count = targets.len();
    let probe_count: usize = targets.iter().map(|(_, probes)| probes.len()).sum();

    let mut clicked = None;
    let mut reveal = editor.reveal_nav;
    for section in StateSection::ALL {
        let nav = StateNav::Section(section);
        let (count, open, tooltip) = match section {
            StateSection::Targets => (
                Some(target_count),
                editor.targets_expanded,
                format!("{target_count} target(s), {probe_count} probe(s)"),
            ),
            StateSection::General | StateSection::History => {
                (None, false, section.label().to_string())
            }
        };
        let response = widgets::nav_section(
            ui,
            0,
            section.label(),
            count,
            open,
            editor.nav == nav,
            &tooltip,
        );
        if response.selected {
            clicked = Some(nav);
        }
        if response.toggled {
            editor.targets_expanded = !editor.targets_expanded;
        }
        if reveal && editor.nav == nav {
            response.response.scroll_to_me(Some(egui::Align::Center));
            reveal = false;
        }
        if section != StateSection::Targets || !editor.targets_expanded {
            continue;
        }

        for (target_index, (label, probes)) in targets.iter().enumerate() {
            let target_nav = StateNav::Target(target_index);
            let open = editor
                .target_expanded
                .get(target_index)
                .copied()
                .unwrap_or(true);
            let target_tooltip = format!("{label} · {} probe(s)", probes.len());
            let response = widgets::nav_section(
                ui,
                1,
                label,
                Some(probes.len()),
                open,
                editor.nav == target_nav,
                &target_tooltip,
            );
            if response.selected {
                clicked = Some(target_nav);
            }
            if response.toggled
                && let Some(expanded) = editor.target_expanded.get_mut(target_index)
            {
                *expanded = !*expanded;
            }
            if reveal && editor.nav == target_nav {
                response.response.scroll_to_me(Some(egui::Align::Center));
                reveal = false;
            }

            let open_now = editor
                .target_expanded
                .get(target_index)
                .copied()
                .unwrap_or(false);
            if !open_now {
                continue;
            }
            for (probe_index, (probe_label, hint)) in probes.iter().enumerate() {
                let probe_nav = StateNav::Probe {
                    target: target_index,
                    probe: probe_index,
                };
                let row = widgets::nav_item(
                    ui,
                    2,
                    probe_label,
                    Some(hint),
                    editor.nav == probe_nav,
                    &format!("{probe_label} · {hint}"),
                );
                if row.clicked() {
                    clicked = Some(probe_nav);
                }
                if reveal && editor.nav == probe_nav {
                    row.scroll_to_me(Some(egui::Align::Center));
                    reveal = false;
                }
            }
        }
    }
    if let Some(nav) = clicked {
        editor.nav = nav;
    }
    editor.reveal_nav = false;
}

fn state_nav_has_actions(nav: StateNav) -> bool {
    matches!(nav, StateNav::Target(_) | StateNav::Probe { .. })
}

fn state_detail_actions(app: &App, ui: &mut Ui, editor: &mut StateEditor) {
    let (target_index, probe_index) = match editor.nav {
        StateNav::Target(target) => (target, None),
        StateNav::Probe { target, probe } => (target, Some(probe)),
        StateNav::Section(_) => return,
    };
    ui.horizontal(|ui| {
        if ui
            .button("+ Add target")
            .on_hover_text(if probe_index.is_some() {
                "Insert a target after this target"
            } else {
                "Insert a target after this one"
            })
            .clicked()
        {
            let mut target = default_target(app);
            target.name = unique_name(
                "New target",
                editor
                    .draft
                    .targets
                    .iter()
                    .map(|target| target.name.as_str()),
            );
            target.id = unique_target_id(&target.name, &editor.draft.targets);
            editor.insert_target_after(target_index, target);
        }
        if ui
            .button("+ Add probe")
            .on_hover_text(if probe_index.is_some() {
                "Insert a probe after this one"
            } else {
                "Add a probe to this target"
            })
            .clicked()
        {
            let after = probe_index.unwrap_or_else(|| {
                editor
                    .draft
                    .targets
                    .get(target_index)
                    .map_or(0, |target| target.probes.len())
            });
            let Some(target) = editor.draft.targets.get(target_index) else {
                return;
            };
            let mut probe = default_probe();
            probe.name = unique_name(
                "New probe",
                target.probes.iter().map(|probe| probe.name.as_str()),
            );
            probe.id = unique_probe_id(&probe.name, &target.probes);
            editor.insert_probe_after(target_index, after, probe);
        }
    });
}

fn targets_overview(app: &mut App, ui: &mut Ui, editor: &mut StateEditor) {
    let theme = app.theme;
    let palette = app.palette();
    let target_count = editor.draft.targets.len();
    let probe_count: usize = editor
        .draft
        .targets
        .iter()
        .map(|target| target.probes.len())
        .sum();
    ui.label(
        RichText::new(
            "Targets group nodes that share a service and poll interval. Each probe defines one state value collected from every target address.",
        )
        .small()
        .color(palette.muted),
    );
    ui.add_space(6.0);
    if ui.button("+ Add target").clicked() {
        let mut target = default_target(app);
        target.name = unique_name(
            "New target",
            editor
                .draft
                .targets
                .iter()
                .map(|target| target.name.as_str()),
        );
        target.id = unique_target_id(&target.name, &editor.draft.targets);
        editor.push_target(target);
    }
    ui.add_space(4.0);
    if target_count == 0 {
        widgets::empty_state(
            ui,
            theme,
            "No targets yet",
            "Add a target to start collecting state from a service.",
        );
    } else {
        ui.label(
            RichText::new(format!(
                "{target_count} target(s), {probe_count} probe(s) — select one in the tree to edit it."
            ))
            .small()
            .color(palette.muted),
        );
    }
}

fn target_detail(app: &mut App, ui: &mut Ui, editor: &mut StateEditor, selected_index: usize) {
    let theme = app.theme;
    let palette = app.palette();
    let current_state_id = editor.draft.id.clone();
    let previous_targets = editor
        .original
        .as_ref()
        .unwrap_or(&editor.initial)
        .targets
        .clone();
    let mut remove_target = false;
    let mut open_copy = false;
    {
        let StateEditor {
            draft,
            target_intervals,
            target_addresses,
            target_id_auto,
            ..
        } = editor;
        for (target_index, target) in draft
            .targets
            .iter_mut()
            .enumerate()
            .skip(selected_index)
            .take(1)
        {
            let previous_target = previous_targets
                .iter()
                .find(|candidate| candidate.id == target.id)
                .or_else(|| previous_targets.get(target_index))
                .cloned();
            let target_title = if target.name.trim().is_empty() {
                format!("Target {}", target_index + 1)
            } else {
                format!("Target {}: {}", target_index + 1, target.name)
            };
            widgets::control_group_fill(ui, &target_title, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Remove target").clicked() {
                        remove_target = true;
                    }
                });
                egui::Grid::new(("state-target-grid", target_index))
                    .num_columns(2)
                    .spacing([18.0, 4.0])
                    .show(ui, |ui| {
                        widgets::field_label(ui, theme, "Name");
                        let changed = fields::text_opt(
                            ui,
                            theme,
                            &mut target.name,
                            previous_target.as_ref().map(|target| target.name.as_str()),
                            "Binary switches",
                            field_width(ui),
                        );
                        if changed && target_id_auto[target_index] {
                            target.id = hodeco_contract::utils::id_from_name(
                                "target",
                                target.name.trim(),
                            );
                        }
                        ui.end_row();
                        widgets::field_label(ui, theme, "ID");
                        let changed = fields::auto_text_opt(
                            ui,
                            theme,
                            &mut target.id,
                            previous_target.as_ref().map(|target| target.id.as_str()),
                            "generated from the name",
                            160.0,
                            360.0,
                        );
                        if changed {
                            target_id_auto[target_index] = target.id.trim().is_empty();
                        }
                        ui.end_row();
                        widgets::field_label(ui, theme, "Service");
                        service_picker(
                            app,
                            ui,
                            theme,
                            target_index,
                            &mut target.service,
                            previous_target.as_ref().map(|target| &target.service),
                        );
                        ui.end_row();
                        widgets::field_label(ui, theme, "Nodes");
                        ui.vertical(|ui| {
                            let known = messages::zwave_known_nodes(
                                app,
                                std::slice::from_ref(&target.service),
                            );
                            ui.horizontal(|ui| {
                                let width = (field_width(ui) - 170.0).max(180.0);
                                let previous_addresses = previous_target
                                    .as_ref()
                                    .map(|target| target.addresses.join(", "));
                                let mut addresses = target_addresses[target_index].clone();
                                fields::with_reset(
                                    ui,
                                    theme,
                                    &mut addresses,
                                    previous_addresses.as_ref(),
                                    |addresses| addresses.clone(),
                                    |ui, addresses| {
                                        let response = ui.add(
                                            egui::TextEdit::singleline(addresses)
                                                .hint_text("5, 6, 7")
                                                .desired_width(width),
                                        );
                                        widgets::scroll_on_focus(&response);
                                        builder::node_picker(
                                            ui,
                                            &format!("state-node-picker-{target_index}"),
                                            &known,
                                            addresses,
                                            true,
                                        );
                                    },
                                );
                                target_addresses[target_index] = addresses.clone();
                                target.addresses = addresses
                                    .split([',', ' ', ';'])
                                    .filter(|part| !part.is_empty())
                                    .map(str::to_string)
                                    .collect();
                            });
                            if known.is_empty() {
                                ui.label(
                                    RichText::new(
                                        "No known nodes for this service. Enter decimal node IDs.",
                                    )
                                    .small()
                                    .color(palette.muted),
                                );
                            }
                        });
                        ui.end_row();
                        widgets::field_label(ui, theme, "Poll interval");
                        ui.vertical(|ui| {
                            let previous_interval = match previous_target.as_ref() {
                                Some(target) => Some(
                                    target
                                        .interval
                                        .map(|interval| interval.to_string())
                                        .unwrap_or_default(),
                                ),
                                None => {
                                    Some(HumanDuration::from_std(Duration::from_secs(15)).to_string())
                                }
                            };
                            let mut interval_text = target_intervals[target_index].clone();
                            let changed = fields::with_reset(
                                ui,
                                theme,
                                &mut interval_text,
                                previous_interval.as_ref(),
                                |interval| interval.clone(),
                                |ui, interval| {
                                    widgets::duration_editor(
                                        ui,
                                        interval,
                                        Duration::from_secs(1),
                                    );
                                },
                            );
                            if changed {
                                target_intervals[target_index] = interval_text;
                                target.interval = if target_intervals[target_index]
                                    .trim()
                                    .is_empty()
                                {
                                    None
                                } else {
                                    HumanDuration::from_str(&target_intervals[target_index]).ok()
                                };
                            }
                            ui.label(
                                RichText::new(
                                    "One node per interval. A target with N polling nodes refreshes \
                                     each node about every N × interval. Leave empty for listen-only targets.",
                                )
                                .small()
                                .color(palette.muted),
                            );
                        });
                        ui.end_row();
                        widgets::field_label(ui, theme, "Optimistic updates");
                        let previous_deprioritize = previous_target
                            .as_ref()
                            .is_some_and(|target| target.deprioritize_on_update);
                        fields::checkbox_with_hover(
                            ui,
                            theme,
                            &mut target.deprioritize_on_update,
                            "Treat updates as expected responses",
                            previous_deprioritize,
                            Some(
                                "A matching outgoing command refreshes the probe and moves the node to the end of the target's poll queue, just like an incoming report.",
                            ),
                        );
                        ui.end_row();
                    });

                ui.add_space(6.0);
                let probe_count = target.probes.len();
                ui.label(RichText::new(format!("Probes ({probe_count})")).strong());
                ui.label(
                    RichText::new("Select a probe in the tree to edit it.")
                        .small()
                        .color(palette.muted),
                );
                ui.horizontal(|ui| {
                    let can_copy = has_copyable_probe_source(app, &current_state_id, &target.id);
                    if ui
                        .add_enabled(can_copy, egui::Button::new("Copy probes…"))
                        .on_hover_text("Append all probes from another collector target")
                        .clicked()
                    {
                        open_copy = true;
                    }
                });
            });
        }
    }
    if open_copy {
        editor.copy_probes = Some(CopyProbesDialog {
            target_index: selected_index,
            filter: String::new(),
        });
    }
    if remove_target {
        editor.remove_target_at(selected_index);
    }
}

fn probe_detail(
    app: &mut App,
    ui: &mut Ui,
    editor: &mut StateEditor,
    target_index: usize,
    probe_index: usize,
) {
    let previous_state = editor
        .original
        .clone()
        .unwrap_or_else(|| editor.initial.clone());
    let current_target_id = editor
        .draft
        .targets
        .get(target_index)
        .map(|target| target.id.clone());
    let previous_probe = previous_state
        .targets
        .iter()
        .find(|target| Some(&target.id) == current_target_id.as_ref())
        .or_else(|| previous_state.targets.get(target_index))
        .and_then(|target| target.probes.get(probe_index))
        .cloned();
    let collector_history_enabled = editor.draft.history.max_rows > 0;
    let mut remove_probe = None;
    {
        let StateEditor {
            draft,
            probe_id_auto,
            params,
            command_fields,
            update_matcher,
            scroll_update,
            ..
        } = editor;
        let Some(target) = draft.targets.get(target_index) else {
            return;
        };
        let known_nodes = messages::zwave_known_nodes(app, std::slice::from_ref(&target.service));
        let Some(target) = draft.targets.get_mut(target_index) else {
            return;
        };
        let Some(probe) = target.probes.get_mut(probe_index) else {
            return;
        };
        probe_editor(
            app,
            ui,
            target_index,
            probe_index,
            probe,
            previous_probe,
            &mut probe_id_auto[target_index][probe_index],
            &known_nodes,
            params,
            command_fields,
            update_matcher,
            scroll_update,
            collector_history_enabled,
            &mut remove_probe,
        );
    }
    if remove_probe.is_some() {
        editor.remove_probe_at(target_index, probe_index);
    }
}

fn has_copyable_probe_source(app: &App, state_id: &str, target_id: &str) -> bool {
    app.states.states.iter().any(|info| {
        info.state.targets.iter().any(|target| {
            !target.probes.is_empty() && !(info.state.id == state_id && target.id == target_id)
        })
    })
}

fn copy_probes_dialog(
    app: &App,
    ui: &mut Ui,
    draft: &mut StateDefinition,
    probe_id_auto: &mut [Vec<bool>],
    copy_probes: &mut Option<CopyProbesDialog>,
) -> Option<(usize, usize)> {
    let mut dialog = copy_probes.take()?;
    let destination = draft.targets.get(dialog.target_index)?;
    let theme = app.theme;
    let palette = app.palette();
    let current_state_id = draft.id.clone();
    let current_target_id = destination.id.clone();
    let mut close = false;
    let mut chosen = None;
    let response = egui::Modal::new(egui::Id::unique("state-copy-probes"))
        .frame(widgets::modal_frame(theme))
        .show(ui.ctx(), |ui| {
            widgets::dialog_width(ui, 680.0);
            widgets::dialog_header(
                ui,
                theme,
                "Copy probes",
                Some("Append every probe from another collector target."),
            );
            widgets::dialog_body(ui, 620.0, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut dialog.filter)
                        .hint_text("Filter collectors, targets, or probes")
                        .desired_width(ui.available_width()),
                );
                ui.add_space(6.0);
                let needle = dialog.filter.trim().to_lowercase();
                let mut shown = false;
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .auto_shrink([false, false])
                    .show_focus_scroll(ui, |ui| {
                        for (state_index, info) in app.states.states.iter().enumerate() {
                            for (target_index, target) in info.state.targets.iter().enumerate() {
                                if target.probes.is_empty()
                                    || (info.state.id == current_state_id
                                        && target.id == current_target_id)
                                {
                                    continue;
                                }
                                let probe_names = target
                                    .probes
                                    .iter()
                                    .map(|probe| {
                                        if probe.name.trim().is_empty() {
                                            probe.id.as_str()
                                        } else {
                                            probe.name.as_str()
                                        }
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                let haystack =
                                    format!("{} {} {}", info.state.name, target.name, probe_names)
                                        .to_lowercase();
                                if !needle.is_empty() && !haystack.contains(&needle) {
                                    continue;
                                }
                                shown = true;
                                let label = format!(
                                    "{} / {}  ·  {} probe(s)",
                                    info.state.name,
                                    target.name,
                                    target.probes.len()
                                );
                                let response = ui.selectable_label(false, label);
                                let clicked = response.clicked();
                                if !probe_names.is_empty() {
                                    response.on_hover_text(&probe_names);
                                }
                                if clicked {
                                    chosen = Some((state_index, target_index));
                                }
                            }
                        }
                        if !shown {
                            ui.label(
                                RichText::new("No matching target with probes.")
                                    .small()
                                    .color(palette.muted),
                            );
                        }
                    });
            });
            widgets::dialog_footer(ui, theme, None, |ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
            false
        });
    if response.should_close() {
        close = true;
    }
    let mut appended = None;
    if let Some((state_index, target_index)) = chosen {
        if let Some(source) = app
            .states
            .states
            .get(state_index)
            .and_then(|info| info.state.targets.get(target_index))
            .cloned()
            && let Some(destination) = draft.targets.get_mut(dialog.target_index)
        {
            let first = destination.probes.len();
            for probe in source.probes {
                let name = unique_probe_name(&probe.name, &destination.probes);
                let id = unique_probe_id(&name, &destination.probes);
                destination.probes.push(StateProbe { id, name, ..probe });
                if let Some(auto) = probe_id_auto.get_mut(dialog.target_index) {
                    auto.push(true);
                }
            }
            if destination.probes.len() > first {
                appended = Some((dialog.target_index, first));
            }
        }
        close = true;
    }
    if !close {
        *copy_probes = Some(dialog);
    }
    appended
}

fn unique_name<'a>(base: &str, existing: impl Iterator<Item = &'a str>) -> String {
    let existing: Vec<&str> = existing.collect();
    if !existing.contains(&base) {
        return base.to_string();
    }
    for number in 2.. {
        let candidate = format!("{base} {number}");
        if !existing.contains(&candidate.as_str()) {
            return candidate;
        }
    }
    unreachable!()
}

fn unique_probe_name(base: &str, existing: &[StateProbe]) -> String {
    let base = base.trim();
    let base = if base.is_empty() {
        "Copied probe"
    } else {
        base
    };
    let first = format!("{base} copy");
    if !existing.iter().any(|probe| probe.name == first) {
        return first;
    }
    for number in 2.. {
        let candidate = format!("{base} copy {number}");
        if !existing.iter().any(|probe| probe.name == candidate) {
            return candidate;
        }
    }
    unreachable!()
}

fn unique_target_id(name: &str, existing: &[StateTarget]) -> String {
    let base = hodeco_contract::utils::id_from_name("target", name);
    if !existing.iter().any(|target| target.id == base) {
        return base;
    }
    for number in 2.. {
        let candidate = format!("{base}-{number}");
        if !existing.iter().any(|target| target.id == candidate) {
            return candidate;
        }
    }
    unreachable!()
}

fn unique_probe_id(name: &str, existing: &[StateProbe]) -> String {
    let base = hodeco_contract::utils::id_from_name("probe", name);
    if !existing.iter().any(|probe| probe.id == base) {
        return base;
    }
    for number in 2.. {
        let candidate = format!("{base}-{number}");
        if !existing.iter().any(|probe| probe.id == candidate) {
            return candidate;
        }
    }
    unreachable!()
}

#[allow(clippy::too_many_arguments)]
fn probe_editor(
    app: &App,
    ui: &mut Ui,
    target_index: usize,
    probe_index: usize,
    probe: &mut StateProbe,
    previous: Option<StateProbe>,
    id_auto: &mut bool,
    known_nodes: &[(u8, String)],
    params: &mut BTreeMap<String, String>,
    command_fields: &mut BTreeMap<String, BTreeMap<String, builder::SerialFieldState>>,
    update_matcher: &mut BTreeMap<String, UpdateMatcher>,
    scroll_update: &mut Option<(usize, usize, usize)>,
    collector_history_enabled: bool,
    remove_probe: &mut Option<usize>,
) {
    let theme = app.theme;
    let title = if probe.name.trim().is_empty() {
        format!("Probe {}", probe_index + 1)
    } else {
        format!("Probe {}: {}", probe_index + 1, probe.name)
    };
    widgets::control_group_fill(ui, &title, |ui| {
        ui.horizontal(|ui| {
            if ui.button("Remove probe").clicked() {
                *remove_probe = Some(probe_index);
            }
        });
        egui::Grid::new(("state-probe-grid", target_index, probe_index))
            .num_columns(2)
            .spacing([18.0, 4.0])
            .show(ui, |ui| {
                widgets::field_label(ui, theme, "Name");
                let changed = fields::text_opt(
                    ui,
                    theme,
                    &mut probe.name,
                    previous.as_ref().map(|probe| probe.name.as_str()),
                    "Switch state",
                    field_width(ui),
                );
                if changed && *id_auto {
                    probe.id = hodeco_contract::utils::id_from_name("probe", probe.name.trim());
                }
                ui.end_row();
                widgets::field_label(ui, theme, "ID");
                let changed = fields::auto_text_opt(
                    ui,
                    theme,
                    &mut probe.id,
                    previous.as_ref().map(|probe| probe.id.as_str()),
                    "generated from the name",
                    140.0,
                    320.0,
                );
                if changed {
                    *id_auto = probe.id.trim().is_empty();
                }
                ui.end_row();
                widgets::field_label(ui, theme, "History log");
                widgets::field_with_note(
                    ui,
                    theme,
                    if collector_history_enabled {
                        "Append this probe's records to the collector's history log."
                    } else {
                        "Collector history log is disabled; probe records are not saved until the history log is enabled."
                    },
                    |ui| {
                        ui.add_enabled_ui(collector_history_enabled, |ui| {
                            fields::checkbox_with_hover(
                                ui,
                                theme,
                                &mut probe.history,
                                "Save to history log",
                                previous.as_ref().map(|probe| probe.history).unwrap_or(true),
                                None,
                            );
                        });
                    },
                );
                ui.end_row();
            });

        let previous_request = match &previous {
            Some(probe) => probe.request.clone(),
            None => Some(default_request()),
        };
        let previous_enabled = previous_request.is_some();
        let mut has_request = probe.request.is_some();
        ui.horizontal(|ui| {
            let toggled = ui
                .checkbox(&mut has_request, "Poll with a request")
                .on_hover_text("Leave unchecked for a listen-only probe.")
                .changed();
            if fields::previous_hint(
                ui,
                theme,
                has_request != previous_enabled,
                if previous_enabled {
                    "Enabled"
                } else {
                    "Disabled"
                },
            ) {
                probe.request = previous_request.clone();
                has_request = previous_enabled;
            } else if toggled {
                probe.request = has_request.then(default_request);
            }
        });
        if let Some(request) = &mut probe.request {
            let previous_command = previous_request.as_ref().map(|request| {
                let StateRequest::ZWave(command) = request;
                command.clone()
            });
            request_editor(
                ui,
                theme,
                target_index,
                probe_index,
                None,
                "Request",
                request,
                previous_command.as_ref(),
                known_nodes,
                params,
                command_fields,
                None,
                None,
            );
        }

        ui.add_space(4.0);
        ui.label(RichText::new("Expected responses").strong());
        ui.label(
            RichText::new(
                "Any matching report can answer a poll. With no request, this probe is \
                 listen-only and only records unsolicited reports.",
            )
            .small()
            .color(palette(theme).muted),
        );
        let mut remove_response = None;
        for (response_index, response) in probe.responses.iter_mut().enumerate() {
            let previous_response = previous
                .as_ref()
                .and_then(|probe| probe.responses.get(response_index))
                .map(|response| {
                    let StateResponse::ZWave(response) = response;
                    response.clone()
                });
            response_editor(
                ui,
                theme,
                target_index,
                probe_index,
                response_index,
                response,
                previous_response.as_ref(),
                params,
                &mut remove_response,
            );
        }
        if let Some(index) = remove_response {
            probe.responses.remove(index);
            shift_indexed_keys(
                params,
                &format!("response:{target_index}:{probe_index}:"),
                index,
            );
        }
        if ui.button("Add response").clicked() {
            probe.responses.push(default_response());
        }

        ui.add_space(4.0);
        ui.label(RichText::new("Optimistic updates").strong());
        ui.label(
            RichText::new(
                "When a matching outgoing command succeeds, update this probe immediately. \
                 Check the fields that must match; with none checked, any value matches.",
            )
            .small()
            .color(palette(theme).muted),
        );
        let mut remove_update = None;
        for (update_index, update) in probe.updates.iter_mut().enumerate() {
            let key = update_key(target_index, probe_index, update_index);
            let matcher = update_matcher
                .entry(key)
                .or_insert_with(|| default_update_matcher(update));
            let previous_update = previous
                .as_ref()
                .and_then(|probe| probe.updates.get(update_index))
                .map(|update| {
                    let StateRequest::ZWave(command) = update;
                    command.clone()
                });
            let update_scope = ui.scope(|ui| {
                request_editor(
                    ui,
                    theme,
                    target_index,
                    probe_index,
                    Some(update_index),
                    &format!("Update {}", update_index + 1),
                    update,
                    previous_update.as_ref(),
                    known_nodes,
                    params,
                    command_fields,
                    Some(matcher),
                    Some(update_index),
                )
            });
            if update_scope.inner {
                remove_update = Some(update_index);
            }
            if *scroll_update == Some((target_index, probe_index, update_index)) {
                update_scope
                    .response
                    .scroll_to_me(Some(egui::Align::Center));
                *scroll_update = None;
            }
        }
        if let Some(index) = remove_update {
            probe.updates.remove(index);
            shift_indexed_keys(
                params,
                &format!("update:{target_index}:{probe_index}:"),
                index,
            );
            shift_indexed_keys(
                command_fields,
                &format!("fields:update:{target_index}:{probe_index}:"),
                index,
            );
            shift_indexed_keys(
                update_matcher,
                &format!("update:{target_index}:{probe_index}:"),
                index,
            );
        }
        if ui.button("Add update").clicked() {
            *scroll_update = Some((target_index, probe_index, probe.updates.len()));
            probe.updates.push(default_update());
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn request_editor(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    target_index: usize,
    probe_index: usize,
    update_index: Option<usize>,
    title: &str,
    request: &mut StateRequest,
    previous: Option<&StateZWaveCommand>,
    known_nodes: &[(u8, String)],
    params: &mut BTreeMap<String, String>,
    command_fields: &mut BTreeMap<String, BTreeMap<String, builder::SerialFieldState>>,
    update_matcher: Option<&mut UpdateMatcher>,
    remove_index: Option<usize>,
) -> bool {
    let initial = request_hex(request);
    let key = match update_index {
        Some(update) => update_key(target_index, probe_index, update),
        None => request_key(target_index, probe_index),
    };
    let text = params.entry(key.clone()).or_insert(initial);
    let previous_hex =
        previous.map(|command| hodeco_codec::hex::spaced_hex(command.params.as_slice()));
    let StateRequest::ZWave(command) = request;
    let mut remove = false;
    widgets::control_group_fill(ui, title, |ui| {
        if remove_index.is_some() {
            ui.horizontal(|ui| {
                if ui.button("Remove update").clicked() {
                    remove = true;
                }
            });
        }
        egui::Grid::new((
            "state-request-grid",
            target_index,
            probe_index,
            update_index,
        ))
        .num_columns(2)
        .spacing([18.0, 4.0])
        .show(ui, |ui| {
            widgets::field_label(ui, theme, "Endpoint");
            option_endpoint(
                ui,
                theme,
                &mut command.endpoint,
                previous.and_then(|command| command.endpoint),
            );
            ui.end_row();
            widgets::field_label(ui, theme, "Command class");
            let previous_class = command.command_class;
            command_class_picker(
                ui,
                theme,
                &format!("state-request-class-{target_index}-{probe_index}-{update_index:?}"),
                &mut command.command_class,
                previous.map(|command| command.command_class),
            );
            if command.command_class != previous_class {
                command.params = Base64Bytes::default();
                command.mask = Base64Bytes::default();
                text.clear();
                command_fields.remove(&format!("fields:{key}"));
                if let Some((command_id, _)) = command_items_for(command.command_class).first() {
                    command.command = *command_id;
                }
            }
            ui.end_row();
            widgets::field_label(ui, theme, "Command");
            let previous_command = command.command;
            command_picker(
                ui,
                theme,
                &format!("state-request-command-{target_index}-{probe_index}-{update_index:?}"),
                command.command_class,
                &mut command.command,
                previous.map(|command| command.command),
            );
            if command.command != previous_command {
                command.params = Base64Bytes::default();
                command.mask = Base64Bytes::default();
                text.clear();
                command_fields.remove(&format!("fields:{key}"));
            }
            ui.end_row();
        });
        if let Some(matcher) = update_matcher {
            update_match_editor(
                ui,
                theme,
                command,
                &key,
                text,
                previous_hex.as_deref(),
                command_fields,
                known_nodes,
                matcher,
            );
        } else {
            poll_parameters_editor(
                ui,
                theme,
                command,
                &key,
                text,
                previous_hex.as_deref(),
                command_fields,
                known_nodes,
            );
        }
    });
    remove
}

#[allow(clippy::too_many_arguments)]
fn poll_parameters_editor(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    command: &mut StateZWaveCommand,
    key: &str,
    text: &mut String,
    previous_hex: Option<&str>,
    command_fields: &mut BTreeMap<String, BTreeMap<String, builder::SerialFieldState>>,
    known_nodes: &[(u8, String)],
) {
    command.mask = Base64Bytes::default();
    ui.add_space(4.0);
    widgets::field_label(ui, theme, "Parameters");
    let definitions = definitions::bundled();
    let definition = definitions
        .command(command.command_class, command.command)
        .filter(|definition| !definition.fields.is_empty());
    if let Some(definition) = definition {
        let fields_key = format!("fields:{key}");
        let states = command_fields.entry(fields_key.clone()).or_default();
        builder::show_fields_grid(
            ui,
            palette(theme).muted,
            ("state-command-fields", fields_key.as_str()),
            definition.fields,
            states,
            &[],
            known_nodes,
        );
        if let Ok(bytes) = builder::encode_fields(definition.fields, states) {
            command.params = Base64Bytes::from(bytes);
        }
    } else {
        let previous_hex = previous_hex.map(str::to_string);
        let mut hex = text.clone();
        let changed = fields::with_reset(
            ui,
            theme,
            &mut hex,
            previous_hex.as_ref(),
            |hex| hex.clone(),
            |ui, hex| {
                widgets::hex_input(
                    ui,
                    hex,
                    "optional bytes after the command",
                    false,
                    1,
                    field_width(ui),
                );
            },
        );
        if changed {
            *text = hex;
            if let Ok(bytes) = hodeco_codec::parse_hex(text) {
                command.params = Base64Bytes::from(bytes);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn update_match_editor(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    command: &mut StateZWaveCommand,
    key: &str,
    text: &mut String,
    previous_hex: Option<&str>,
    command_fields: &mut BTreeMap<String, BTreeMap<String, builder::SerialFieldState>>,
    known_nodes: &[(u8, String)],
    matcher: &mut UpdateMatcher,
) {
    let definitions = definitions::bundled();
    let definition = definitions
        .command(command.command_class, command.command)
        .filter(|definition| !definition.fields.is_empty());

    if let Some(definition) = definition {
        let mut switch_to_raw = false;
        let mut rendered_fields = false;
        if let UpdateMatcher::Fields(selected) = matcher {
            rendered_fields = true;
            let available: BTreeSet<String> = builder::matchable_fields(definition.fields, &[])
                .into_iter()
                .collect();
            selected.retain(|name| available.contains(name));
            ui.add_space(4.0);
            widgets::field_label(ui, theme, "Fields to match");
            ui.horizontal(|ui| {
                if ui.small_button("Select all").clicked() {
                    selected.extend(builder::matchable_fields(definition.fields, &[]));
                }
                if ui.small_button("Clear").clicked() {
                    selected.clear();
                }
                if ui.small_button("Use exact bytes").clicked() {
                    switch_to_raw = true;
                }
            });
            ui.label(
                RichText::new(
                    "Checked fields are matched. Unchecked fields are ignored; \
                     with none checked, any value matches.",
                )
                .small()
                .color(palette(theme).muted),
            );
            let fields_key = format!("fields:{key}");
            let states = command_fields.entry(fields_key.clone()).or_default();
            builder::show_match_fields_grid(
                ui,
                palette(theme).muted,
                ("state-match-fields", fields_key.as_str()),
                definition.fields,
                states,
                &[],
                known_nodes,
                selected,
            );
            if selected.is_empty() {
                command.params = Base64Bytes::default();
                command.mask = Base64Bytes::default();
            } else if let Ok(bytes) = builder::encode_fields(definition.fields, states) {
                let mask = hodeco_zwave::filter::command_match_mask(
                    definition.fields,
                    selected,
                    bytes.len(),
                );
                command.params = Base64Bytes::from(bytes);
                command.mask = Base64Bytes::from(mask);
            } else {
                ui.label(
                    RichText::new("Fix the field values to build the match.")
                        .size(13.5)
                        .color(palette(theme).red),
                );
            }
        }
        if rendered_fields {
            if switch_to_raw {
                *matcher = UpdateMatcher::Raw;
                *text = hodeco_codec::hex::spaced_hex(command.params.as_slice());
                command.mask = Base64Bytes::default();
            }
            return;
        }

        if ui
            .small_button("Match fields…")
            .on_hover_text("Switch from exact bytes to the Z-Wave field checklist")
            .clicked()
        {
            *matcher = UpdateMatcher::Fields(BTreeSet::new());
            command.params = Base64Bytes::default();
            command.mask = Base64Bytes::default();
            text.clear();
            command_fields.remove(&format!("fields:{key}"));
            return;
        }
    }

    ui.add_space(4.0);
    widgets::field_label(ui, theme, "Exact bytes");
    ui.label(
        RichText::new(
            "Compare from the first command payload byte. Enter fewer bytes for a prefix.",
        )
        .small()
        .color(palette(theme).muted),
    );
    command.mask = Base64Bytes::default();
    let previous_hex = previous_hex.map(str::to_string);
    let mut hex = text.clone();
    let changed = fields::with_reset(
        ui,
        theme,
        &mut hex,
        previous_hex.as_ref(),
        |hex| hex.clone(),
        |ui, hex| {
            widgets::hex_input(
                ui,
                hex,
                "bytes after the command, for example 01 21",
                false,
                1,
                field_width(ui),
            );
        },
    );
    if changed {
        *text = hex;
        command.params = if text.trim().is_empty() {
            Base64Bytes::default()
        } else {
            hodeco_codec::parse_hex(text)
                .map(Base64Bytes::from)
                .unwrap_or_default()
        };
    }
}

fn shift_indexed_keys<V>(map: &mut BTreeMap<String, V>, prefix: &str, removed: usize) {
    let mut rebuilt = BTreeMap::new();
    for (key, value) in std::mem::take(map) {
        if let Some(rest) = key.strip_prefix(prefix)
            && let Ok(index) = rest.parse::<usize>()
        {
            if index == removed {
                continue;
            }
            let next = if index > removed { index - 1 } else { index };
            rebuilt.insert(format!("{prefix}{next}"), value);
        } else {
            rebuilt.insert(key, value);
        }
    }
    *map = rebuilt;
}

#[allow(clippy::too_many_arguments)]
fn response_editor(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    target_index: usize,
    probe_index: usize,
    response_index: usize,
    response: &mut StateResponse,
    previous: Option<&StateZWaveResponse>,
    params: &mut BTreeMap<String, String>,
    remove: &mut Option<usize>,
) {
    let initial = response_hex(response);
    let key = response_key(target_index, probe_index, response_index);
    let text = params.entry(key.clone()).or_insert(initial);
    let StateResponse::ZWave(command) = response;
    widgets::control_group_fill(ui, &format!("Response {}", response_index + 1), |ui| {
        ui.horizontal(|ui| {
            if ui.button("Remove response").clicked() {
                *remove = Some(response_index);
            }
        });
        egui::Grid::new((
            "state-response-grid",
            target_index,
            probe_index,
            response_index,
        ))
        .num_columns(2)
        .spacing([18.0, 4.0])
        .show(ui, |ui| {
            widgets::field_label(ui, theme, "Endpoint");
            option_endpoint(
                ui,
                theme,
                &mut command.endpoint,
                previous.and_then(|response| response.endpoint),
            );
            ui.end_row();
            widgets::field_label(ui, theme, "Command class");
            let previous_class = command.command_class;
            command_class_picker(
                ui,
                theme,
                &format!("state-response-class-{target_index}-{probe_index}-{response_index}"),
                &mut command.command_class,
                previous.map(|response| response.command_class),
            );
            if command.command_class != previous_class {
                command.params = None;
                text.clear();
                if let Some((command_id, _)) = command_items_for(command.command_class).first() {
                    command.command = *command_id;
                }
            }
            ui.end_row();
            widgets::field_label(ui, theme, "Command");
            let previous_command = command.command;
            command_picker(
                ui,
                theme,
                &format!("state-response-command-{target_index}-{probe_index}-{response_index}"),
                command.command_class,
                &mut command.command,
                previous.map(|response| response.command),
            );
            if command.command != previous_command {
                command.params = None;
                text.clear();
            }
            ui.end_row();
            widgets::field_label(ui, theme, "Parameters prefix");
            let previous_hex = previous.map(|response| {
                response
                    .params
                    .as_ref()
                    .map(|params| hodeco_codec::hex::spaced_hex(params.as_slice()))
                    .unwrap_or_default()
            });
            let mut hex = text.clone();
            let changed = fields::with_reset(
                ui,
                theme,
                &mut hex,
                previous_hex.as_ref(),
                |hex| hex.clone(),
                |ui, hex| {
                    widgets::hex_input(
                        ui,
                        hex,
                        "optional prefix after the command",
                        false,
                        1,
                        field_width(ui),
                    );
                },
            );
            if changed {
                *text = hex;
                if text.trim().is_empty() {
                    command.params = None;
                } else if let Ok(bytes) = hodeco_codec::parse_hex(text) {
                    command.params = Some(Base64Bytes::from(bytes));
                }
            }
            ui.end_row();
        });
    });
}

fn history_section(app: &mut App, ui: &mut Ui, editor: &mut StateEditor) {
    let theme = app.theme;
    let palette = app.palette();
    let previous = editor
        .original
        .as_ref()
        .map(|state| state.history.clone())
        .unwrap_or_else(|| editor.initial.history.clone());
    let previous_enabled = previous.max_rows > 0;
    let mut keep_history = editor.history_enabled;
    widgets::control_group_fill(ui, "History log", |ui| {
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut keep_history, "Enable history log")
                .on_hover_text("Save state records to this collector's history log")
                .changed()
            {
                editor.set_history_enabled(keep_history);
            }
            if fields::previous_hint(
                ui,
                theme,
                editor.history_enabled != previous_enabled,
                if previous_enabled {
                    "Enabled"
                } else {
                    "Disabled"
                },
            ) {
                editor.history_enabled = previous_enabled;
                keep_history = previous_enabled;
                editor.draft.history = previous.clone();
                editor.history_rows = if previous_enabled && previous.max_rows > 0 {
                    previous.max_rows
                } else {
                    hodeco_contract::domain::DEFAULT_STATE_HISTORY_ROWS
                };
                editor.history_size = previous.max_size.to_string();
            }
        });
        ui.indent("state-history-settings", |ui| {
            ui.add_enabled_ui(keep_history, |ui| {
                egui::Grid::new("state-history-grid")
                    .num_columns(2)
                    .spacing([18.0, 4.0])
                    .show(ui, |ui| {
                        widgets::field_label(ui, theme, "Max size");
                        widgets::field_with_note(
                            ui,
                            theme,
                            "History log size threshold; oldest records are dropped once storage exceeds it.",
                            |ui| {
                                let previous_size = if previous_enabled {
                                    previous.max_size.to_string()
                                } else {
                                    editor.history_size.clone()
                                };
                                let mut size_text = editor.history_size.clone();
                                let changed = fields::size(
                                    ui,
                                    theme,
                                    &mut size_text,
                                    &previous_size,
                                    1024,
                                );
                                if changed && keep_history {
                                    editor.history_size = size_text;
                                    if let Ok(value) = Size::from_str(editor.history_size.trim()) {
                                        editor.draft.history.max_size = value;
                                    }
                                }
                            },
                        );
                        ui.end_row();
                        widgets::field_label(ui, theme, "Max rows");
                        widgets::field_with_note(
                            ui,
                            theme,
                            "Maximum retained records for this collector.",
                            |ui| {
                                let previous_rows = if previous_enabled {
                                    previous.max_rows.max(1)
                                } else {
                                    editor.history_rows.max(1)
                                };
                                let mut rows = if keep_history {
                                    editor.draft.history.max_rows.max(1)
                                } else {
                                    editor.history_rows.max(1)
                                };
                                let changed = fields::drag_u32(
                                    ui,
                                    theme,
                                    &mut rows,
                                    previous_rows,
                                    1..=100_000,
                                    1.0,
                                );
                                if changed && keep_history {
                                    editor.draft.history.max_rows = rows;
                                    editor.history_rows = rows;
                                }
                            },
                        );
                        ui.end_row();
                    });
            });
        });
        if !keep_history {
            ui.label(
                RichText::new(
                    "Records are not saved to the history log; the current value is still kept and persisted in latest.bin.",
                )
                .small()
                .color(palette.muted),
            );
        } else {
            ui.label(
                RichText::new("Max size must be at least 1 KiB.")
                    .small()
                    .color(palette.muted),
            );
        }
        if ui.button("Reset limits to defaults").clicked() {
            editor.history_enabled = true;
            keep_history = true;
            editor.history_rows = hodeco_contract::domain::DEFAULT_STATE_HISTORY_ROWS;
            editor.draft.history.max_rows = hodeco_contract::domain::DEFAULT_STATE_HISTORY_ROWS;
            editor.history_size =
                Size::from_bytes(hodeco_contract::domain::DEFAULT_STATE_HISTORY_SIZE).to_string();
            editor.draft.history.max_size =
                Size::from_bytes(hodeco_contract::domain::DEFAULT_STATE_HISTORY_SIZE);
        }
    });
}

fn service_picker(
    app: &App,
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    target_index: usize,
    service: &mut ServiceRef,
    previous: Option<&ServiceRef>,
) {
    let choices: Vec<(ServiceRef, String)> = app
        .services
        .iter()
        .filter(|info| info.protocol == hodeco_contract::catalog::PROTOCOL_ZWAVE)
        .map(|info| {
            let label = match &info.alias {
                Some(alias) => format!("{alias}  ({})", model::service_key_label(info)),
                None => model::service_key_label(info),
            };
            (model::service_ref(info), label)
        })
        .collect();
    let previous = previous.cloned();
    let previous_label = previous
        .as_ref()
        .map(|reference| {
            choices
                .iter()
                .find(|(candidate, _)| model::refs_match(&app.services, candidate, reference))
                .map(|(_, label)| label.clone())
                .unwrap_or_else(|| model::service_ref_label(reference))
        })
        .unwrap_or_else(|| "Select a Z-Wave service".to_string());
    fields::with_reset(
        ui,
        theme,
        service,
        previous.as_ref(),
        |_| previous_label.clone(),
        |ui, service| {
            let selected_text = choices
                .iter()
                .find(|(candidate, _)| model::refs_match(&app.services, candidate, service))
                .map(|(_, label)| label.clone())
                .unwrap_or_else(|| "Select a Z-Wave service".to_string());
            let mut choice = None;
            egui::ComboBox::from_id_salt(("state-service-picker", target_index))
                .selected_text(selected_text)
                .width(field_width(ui))
                .show_ui(ui, |ui| {
                    for (reference, label) in &choices {
                        if ui
                            .selectable_label(
                                model::refs_match(&app.services, reference, service),
                                label,
                            )
                            .clicked()
                        {
                            choice = Some(reference.clone());
                        }
                    }
                });
            if let Some(reference) = choice {
                *service = reference;
            }
        },
    );
}

fn option_endpoint(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    endpoint: &mut Option<u8>,
    previous: Option<u8>,
) {
    let mut enabled = endpoint.is_some();
    let mut value = endpoint.unwrap_or(0);
    fields::optional_number(
        ui,
        theme,
        &mut enabled,
        &mut value,
        previous,
        "Use endpoint",
        0..=127,
        1.0,
        Some("Wrap the command in Multi Channel Command Encapsulation."),
    );
    *endpoint = enabled.then_some(value);
}

fn command_class_label(class: u8, items: &[(u8, String)]) -> String {
    items
        .iter()
        .find(|(id, _)| id == &class)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| format!("Unknown class (0x{class:02x})"))
}

fn command_class_picker(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    id: &str,
    class: &mut u8,
    previous: Option<u8>,
) {
    let items = command_class_items();

    fields::with_reset(
        ui,
        theme,
        class,
        previous.as_ref(),
        |class| command_class_label(*class, &items),
        |ui, class| {
            let selected = command_class_label(*class, &items);
            let mut choice = Some(*class);
            widgets::searchable_combo(
                ui,
                id,
                selected,
                field_width(ui),
                &mut choice,
                ComboOptions {
                    any_label: None,
                    emphasize: &[],
                },
                &items,
            );
            if let Some(selected_class) = choice {
                *class = selected_class;
            }
        },
    );
}

fn command_label(command: u8, items: &[(u8, String)]) -> String {
    items
        .iter()
        .find(|(id, _)| id == &command)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| format!("Unknown command (0x{command:02x})"))
}

fn command_picker(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    id: &str,
    class: u8,
    command: &mut u8,
    previous: Option<u8>,
) {
    let items = command_items_for(class);
    if items.is_empty() {
        let previous = previous.unwrap_or(*command);
        fields::drag_u8(ui, theme, command, previous, 0..=255, 1.0);
        return;
    }
    fields::with_reset(
        ui,
        theme,
        command,
        previous.as_ref(),
        |command| command_label(*command, &items),
        |ui, command| {
            let selected = command_label(*command, &items);
            let mut choice = *command;
            egui::ComboBox::from_id_salt(id)
                .selected_text(selected)
                .width(field_width(ui))
                .show_ui(ui, |ui| {
                    for (id, label) in &items {
                        if ui.selectable_label(*command == *id, label).clicked() {
                            choice = *id;
                        }
                    }
                });
            *command = choice;
        },
    );
}

fn command_class_items() -> Vec<(u8, String)> {
    model::command_class_choices()
}

fn command_items_for(class: u8) -> Vec<(u8, String)> {
    model::command_items_for(class)
}

pub(crate) fn ui_latest(app: &mut App, ui: &mut Ui) {
    let theme = app.theme;
    let palette = app.palette();
    let visible_before = latest_visible_indices(
        &app.states.latest,
        app.states.latest_kind,
        app.states.latest_state_filter.as_deref(),
    );
    let total = app.states.latest.len();
    let shown = visible_before.len();
    let errors = visible_before
        .iter()
        .filter(|index| app.states.latest[**index].last_error.is_some())
        .count();
    let subtitle = if total == 0 {
        "No values".to_string()
    } else if shown == total {
        format!("{total} probes · {errors} errors")
    } else {
        format!("{shown} of {total} probes · {errors} errors")
    };
    let poll_ids: Vec<String> = app
        .states
        .states
        .iter()
        .filter(|info| info.state.enabled)
        .map(|info| info.state.id.clone())
        .collect();
    let mut header_focus = Vec::new();
    widgets::page_header(ui, theme, "Latest state", Some(&subtitle), |ui| {
        let refresh = ui.button("Refresh");
        header_focus.push(refresh.id);
        if refresh.clicked() {
            app.refresh_states_latest();
        }
        let poll = ui.button("Poll now");
        header_focus.push(poll.id);
        if poll.clicked() {
            for id in &poll_ids {
                app.poll_state(id);
            }
        }
    });
    header_focus.reverse();
    widgets::record_focus_ids(ui, header_focus);

    if latest_toolbar(app, ui) {
        app.states.latest_selected = None;
        app.states.context = None;
    }
    if let Some(error) = &app.states.latest_error {
        let message = error.clone();
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Could not load latest state",
            Some(&message),
            |ui| {
                let response = ui.button("Retry");
                widgets::record_focus_response(ui, &response);
                if response.clicked() {
                    app.refresh_states_latest();
                }
            },
        );
    }
    widgets::suspend_focus_chain(ui.ctx());
    ui_context(app, ui, false);
    widgets::resume_focus_chain(ui.ctx());

    if app.states.latest.is_empty() {
        if app.states.latest_loading {
            widgets::loading_state(ui, theme, "Loading state values…");
        } else {
            widgets::empty_state(
                ui,
                theme,
                "No state values",
                "Poll a collector or wait for the next scheduled response.",
            );
        }
        widgets::append_deferred_focus_chains(ui.ctx());
        return;
    }
    let visible = latest_visible_indices(
        &app.states.latest,
        app.states.latest_kind,
        app.states.latest_state_filter.as_deref(),
    );
    if visible.is_empty() {
        widgets::empty_state(
            ui,
            theme,
            "No matching state values",
            "Adjust the Show or Collector filter to display probe values.",
        );
        widgets::append_deferred_focus_chains(ui.ctx());
        return;
    }

    let mut latest_row_focus: Vec<(usize, egui::Id)> = Vec::new();
    egui::CentralPanel::default().show(ui, |ui| {
        let len = visible.len();
        let page = widgets::visible_page_rows(ui, 42.0, 28.0);
        let (mut selected, nav) = list::list_selection(
            ui,
            theme,
            "state-latest-list",
            app.states.latest_selected.filter(|index| *index < len),
            len,
            0,
            page,
            app.dialog.is_none(),
        );
        widgets::allow_text_selection(ui);
        let mut clicked_selection = None;
        let mut poll_point: Option<(String, String, String, String)> = None;
        let mut selected_record = None;
        let list_height = ui.available_height();
        let height_changed = (app.states.latest_list_height - list_height).abs() > 0.5;
        app.states.latest_list_height = list_height;
        egui::ScrollArea::horizontal()
            .id_salt("state-latest-horizontal")
            .auto_shrink([false, true])
            .show_focus_scroll(ui, |ui| {
                ui.set_min_width(STATE_LATEST_MIN_WIDTH);
                let mut table = TableBuilder::new(ui)
                    .id_salt("state-latest-table")
                    .striped(true)
                    .resizable(true)
                    .sense(egui::Sense::hover())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(Column::initial(100.0).at_least(80.0).clip(true))
                    .column(Column::initial(100.0).at_least(80.0).clip(true))
                    .column(Column::initial(100.0).at_least(80.0).clip(true))
                    .column(Column::initial(105.0).at_least(90.0))
                    .column(Column::initial(85.0).at_least(70.0))
                    .column(Column::initial(70.0).at_least(60.0))
                    .column(Column::initial(125.0).at_least(110.0))
                    .column(Column::remainder().at_least(115.0).clip(true))
                    .column(Column::initial(65.0).at_least(60.0));
                if (nav.is_some() || height_changed)
                    && let Some(index) = selected
                {
                    table = table.scroll_to_row(index, None);
                }
                table
                    .header(28.0, |mut header| {
                        for title in [
                            "State",
                            "Target",
                            "Probe",
                            "Device",
                            "Source",
                            "Age",
                            "Next poll",
                            "Value",
                            "Action",
                        ] {
                            header.col(|ui| {
                                ui.label(RichText::new(title).strong());
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(42.0, len, |mut row| {
                            let index = row.index();
                            let point = &app.states.latest[visible[index]];
                            row.set_selected(selected == Some(index));
                            row.col(|ui| {
                                compact_label(ui, &point.state_id);
                            });
                            row.col(|ui| {
                                compact_label(ui, &point.target_id);
                            });
                            row.col(|ui| {
                                compact_label(ui, &point.probe_id);
                            });
                            row.col(|ui| {
                                state_device_cell(
                                    ui,
                                    &palette,
                                    &app.services,
                                    &app.things.infos,
                                    &point.service,
                                    &point.device,
                                );
                            });
                            row.col(|ui| {
                                let source = point.record.as_ref().map(|record| record.source);
                                ui.label(
                                    RichText::new(source_label(source))
                                        .color(crate::theme::source_color(source, &palette)),
                                );
                            });
                            row.col(|ui| {
                                if let Some(record) = &point.record {
                                    let age = (app.now - record.time).num_seconds().max(0) as u64;
                                    ui.label(model::format_age_seconds(age));
                                } else {
                                    ui.label(RichText::new("—").color(palette.muted));
                                }
                            });
                            row.col(|ui| {
                                if let Some(next) = point.next_poll {
                                    ui.label(RichText::new(model::format_datetime(next)).small());
                                } else {
                                    ui.label(RichText::new("—").color(palette.muted));
                                }
                            });
                            row.col(|ui| {
                                if let Some(record) = &point.record {
                                    let message = record_display_message(record);
                                    let summary = model::message_summary(&app.services, &message);
                                    ui.add(egui::Label::new(summary.clone()).truncate())
                                        .on_hover_text(summary);
                                } else {
                                    ui.label(RichText::new("No value").color(palette.muted));
                                }
                            });
                            row.col(|ui| {
                                let response = ui
                                    .add(egui::Button::new("Poll").small())
                                    .on_hover_text("Queue an immediate poll for this point");
                                latest_row_focus.push((index, response.id));
                                if response.clicked() {
                                    poll_point = Some((
                                        point.state_id.clone(),
                                        point.target_id.clone(),
                                        point.probe_id.clone(),
                                        point.device.clone(),
                                    ));
                                }
                            });
                            let response = row.response();
                            if response.clicked() || widgets::row_clicked(&response) {
                                clicked_selection = Some(index);
                            }
                        });
                    });
            });

        if let Some(index) = clicked_selection {
            if app.states.latest_selected == Some(index) {
                app.states.latest_selected = None;
                app.states.context = None;
            } else {
                selected = Some(index);
                app.states.latest_selected = selected;
            }
        } else if nav.is_some() {
            app.states.latest_selected = selected;
        }
        if let Some(nav) = nav
            && nav == ListNav::Activate
            && let Some(index) = selected
            && let Some(&point_index) = visible.get(index)
            && let Some(point) = app.states.latest.get(point_index)
        {
            selected_record = point.record.clone();
        }
        if let Some(record) = selected_record {
            app.states.context = Some(record);
        } else if let Some(index) = app.states.latest_selected
            && let Some(&point_index) = visible.get(index)
            && let Some(point) = app.states.latest.get(point_index)
        {
            app.states.context = point.record.clone();
        }
        if let Some((state_id, target_id, probe_id, device)) = poll_point {
            app.poll_state_point(&state_id, &target_id, &probe_id, &device);
        }
    });
    widgets::record_row_focus_controls(ui, app.states.latest_selected, &latest_row_focus);
    widgets::append_deferred_focus_chains(ui.ctx());
}

fn latest_collector_choices(app: &App) -> Vec<(String, String)> {
    let mut choices = Vec::new();
    let mut seen = BTreeSet::new();
    for info in &app.states.states {
        if seen.insert(info.state.id.clone()) {
            choices.push((info.state.id.clone(), info.state.name.to_string()));
        }
    }
    for point in &app.states.latest {
        if !is_thing_collector_id(&point.state_id) && seen.insert(point.state_id.clone()) {
            choices.push((point.state_id.clone(), point.state_id.clone()));
        }
    }
    let mut things = Vec::new();
    for entry in &app.things.things {
        let Some(thing_id) = entry.id.as_deref() else {
            continue;
        };
        if entry.invalid {
            continue;
        }
        let state_id = format!("things/{thing_id}");
        if !seen.insert(state_id.clone()) {
            continue;
        }
        let title = entry.display_title();
        let location = entry
            .location
            .as_deref()
            .map(str::trim)
            .filter(|location| !location.is_empty());
        let label = match (title == thing_id, location) {
            (true, _) => format!("Thing: {thing_id}"),
            (false, Some(location)) => format!("Thing: {title} ({location}) · {thing_id}"),
            (false, None) => format!("Thing: {title} · {thing_id}"),
        };
        things.push((state_id, label));
    }
    for (thing_id, info) in &app.things.infos {
        let state_id = format!("things/{thing_id}");
        if !seen.insert(state_id.clone()) {
            continue;
        }
        let title = info.title.trim();
        let label = if title.is_empty() || title == thing_id {
            format!("Thing: {thing_id}")
        } else {
            format!("Thing: {} · {thing_id}", model::thing_label(info))
        };
        things.push((state_id, label));
    }
    for point in &app.states.latest {
        let Some(thing_id) = point
            .state_id
            .strip_prefix("things/")
            .filter(|thing_id| !thing_id.is_empty())
        else {
            continue;
        };
        if !seen.insert(point.state_id.clone()) {
            continue;
        }
        things.push((point.state_id.clone(), format!("Thing: {thing_id}")));
    }
    things.sort_by(|left, right| {
        left.1
            .to_ascii_lowercase()
            .cmp(&right.1.to_ascii_lowercase())
    });
    choices.extend(things);
    choices
}

fn latest_toolbar(app: &mut App, ui: &mut Ui) -> bool {
    let mut changed = false;
    let mut refresh = false;
    ui.horizontal_wrapped(|ui| {
        ui.label("Show");
        let mut kind = app.states.latest_kind;
        for candidate in StateLatestKind::ALL {
            let response = widgets::filter_chip_response(
                ui,
                app.theme,
                app.states.latest_kind == candidate,
                true,
                candidate.label(),
            );
            widgets::record_focus_response(ui, &response);
            if response.clicked() {
                kind = candidate;
            }
        }
        if kind != app.states.latest_kind {
            app.states.latest_kind = kind;
            changed = true;
            if app
                .states
                .latest_state_filter
                .as_deref()
                .is_some_and(|state_id| !kind.matches(state_id))
            {
                app.states.latest_state_filter = None;
                refresh = true;
            }
        }

        ui.add_space(8.0);
        ui.label("Collector");
        let choices: Vec<(String, String)> = latest_collector_choices(app)
            .into_iter()
            .filter(|(state_id, _)| app.states.latest_kind.matches(state_id))
            .collect();
        let any_label = match app.states.latest_kind {
            StateLatestKind::All => "All collectors",
            StateLatestKind::States => "All states",
            StateLatestKind::Things => "All things",
        };
        let current = app.states.latest_state_filter.clone();
        let selected_text = current
            .as_ref()
            .and_then(|id| choices.iter().find(|(value, _)| value == id))
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| any_label.to_string());
        let mut choice = current.clone();
        widgets::searchable_combo(
            ui,
            "state-latest-filter",
            selected_text,
            300.0,
            &mut choice,
            ComboOptions {
                any_label: Some(any_label),
                emphasize: &[],
            },
            &choices,
        );
        if choice != current {
            app.states.latest_state_filter = choice;
            changed = true;
            refresh = true;
        }
        if app.states.latest_loading {
            ui.spinner();
        }
    });
    if refresh {
        app.refresh_states_latest();
    }
    changed
}

pub(crate) fn ui_log(app: &mut App, ui: &mut Ui) {
    let Some(state_id) = app.states.log_state_filter.clone() else {
        app.close_state_log();
        return;
    };
    let Some(state_name) = app
        .states
        .states
        .iter()
        .find(|info| info.state.id == state_id)
        .map(|info| info.state.name.to_string())
    else {
        app.close_state_log();
        return;
    };
    let theme = app.theme;
    let palette = app.palette();
    if app.dialog.is_none()
        && !ui.ctx().any_popup_open()
        && ui.input(|input| input.key_pressed(egui::Key::Escape))
    {
        app.states.clear_log_selection();
    }
    let total = usize::try_from(app.states.log_total).unwrap_or(usize::MAX);
    let mut back = false;
    ui.horizontal(|ui| {
        let back_response = ui
            .add(egui::Button::new("← Collectors"))
            .on_hover_text("Back to collectors");
        widgets::record_focus_response(ui, &back_response);
        if back_response.clicked() {
            back = true;
        }
        ui.add_space(8.0);
        ui.label(RichText::new("State history log").size(18.0).strong());
        ui.label(RichText::new(&state_name).color(palette.muted));
        ui.label(RichText::new(&state_id).small().color(palette.muted));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut right_focus = Vec::new();
            let close_response = ui.button("Close");
            right_focus.push(close_response.id);
            if close_response.clicked() {
                back = true;
            }
            ui.add_space(18.0);
            let refresh_response =
                ui.add_enabled(!app.states.log_loading, egui::Button::new("Refresh"));
            if !app.states.log_loading {
                right_focus.push(refresh_response.id);
            }
            if refresh_response.clicked() {
                app.refresh_states_log();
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
            right_focus.reverse();
            widgets::record_focus_ids(ui, right_focus);
        });
    });
    if back {
        app.close_state_log();
        return;
    }

    if let Some(error) = &app.states.log_error {
        let message = error.clone();
        widgets::banner(
            ui,
            theme,
            Tone::Error,
            "Could not load the state history log",
            Some(&message),
            |ui| {
                let response = ui.button("Retry");
                widgets::record_focus_response(ui, &response);
                if response.clicked() {
                    app.refresh_states_log();
                }
            },
        );
    }
    log_toolbar(app, ui);
    if let Some(state_id) = app.states.confirm_purge_log.clone() {
        let detail = format!(
            "Delete the saved history log for state '{state_id}'? The latest value is cleared too."
        );
        match widgets::confirm_modal(
            ui.ctx(),
            theme,
            "purge-state-log",
            "Purge state history log",
            &detail,
            "Purge history log",
        ) {
            Some(true) => app.purge_state_log(&state_id),
            Some(false) => app.states.confirm_purge_log = None,
            None => {}
        }
    }
    widgets::suspend_focus_chain(ui.ctx());
    ui_context(app, ui, true);
    widgets::resume_focus_chain(ui.ctx());

    if app.states.log.is_empty() && total == 0 {
        if app.states.log_loading || app.states.log_window_loading {
            widgets::loading_state(ui, theme, "Loading state history log...");
        } else {
            widgets::empty_state(
                ui,
                theme,
                "No history log records",
                "Collected responses appear here after a poll or report.",
            );
        }
        widgets::append_deferred_focus_chains(ui.ctx());
        return;
    }

    egui::CentralPanel::default().show(ui, |ui| {
        let page = if app.states.log_visible_rows > 0 {
            app.states.log_visible_rows
        } else {
            widgets::visible_page_rows(ui, 42.0, 28.0)
        };
        let (mut selected, nav) = list::list_selection(
            ui,
            theme,
            "state-log-list",
            app.states.log_selected,
            total,
            app.states.log_visible_start as usize,
            page,
            app.dialog.is_none(),
        );
        widgets::allow_text_selection(ui);
        if let Some(index) = selected
            && state_log_at(&app.states, index).is_none()
        {
            app.request_states_log_window(index as u64);
        }
        let mut clicked_selection = None;
        let mut selected_record = None;
        let mut first_visible = None;
        let mut last_visible = None;
        let list_height = ui.available_height();
        let height_changed = (app.states.log_list_height - list_height).abs() > 0.5;
        app.states.log_list_height = list_height;
        egui::ScrollArea::horizontal()
            .id_salt("state-log-horizontal")
            .auto_shrink([false, true])
            .show_focus_scroll(ui, |ui| {
                ui.set_min_width(STATE_LOG_MIN_WIDTH);
                let mut table = TableBuilder::new(ui)
                    .id_salt("state-log-table")
                    .striped(true)
                    .resizable(true)
                    .sense(egui::Sense::hover())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(Column::initial(160.0).at_least(130.0))
                    .column(Column::initial(120.0).at_least(90.0))
                    .column(Column::initial(120.0).at_least(90.0))
                    .column(Column::initial(120.0).at_least(90.0))
                    .column(Column::initial(150.0).at_least(100.0))
                    .column(Column::initial(100.0).at_least(80.0))
                    .column(Column::initial(70.0).at_least(60.0))
                    .column(Column::remainder().at_least(260.0).clip(true));
                if app.states.log_scroll_to_top {
                    table = table.scroll_to_row(0, Some(egui::Align::TOP));
                } else if (nav.is_some() || height_changed)
                    && let Some(index) = selected
                {
                    table = table.scroll_to_row(index, None);
                }
                app.states.log_scroll_to_top = false;
                table
                    .header(28.0, |mut header| {
                        for title in [
                            "Time", "State", "Target", "Probe", "Device", "Source", "Bytes",
                            "Summary",
                        ] {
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
                            let Some(record) = state_log_at(&app.states, index) else {
                                row.col(|ui| {
                                    ui.label(
                                        RichText::new("Loading…").small().color(palette.muted),
                                    );
                                });
                                for _ in 1..8 {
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
                                ui.label(&record.state_id);
                            });
                            row.col(|ui| {
                                ui.label(&record.target_id);
                            });
                            row.col(|ui| {
                                ui.label(&record.probe_id);
                            });
                            row.col(|ui| {
                                state_device_cell(
                                    ui,
                                    &palette,
                                    &app.services,
                                    &app.things.infos,
                                    &record.service,
                                    &record.device,
                                );
                            });
                            row.col(|ui| {
                                ui.label(RichText::new(source_label(Some(record.source))).color(
                                    crate::theme::source_color(Some(record.source), &palette),
                                ));
                            });
                            row.col(|ui| {
                                ui.label(record.payload.len().to_string());
                            });
                            row.col(|ui| {
                                let message = record_display_message(record);
                                let summary = model::message_summary(&app.services, &message);
                                ui.add(egui::Label::new(summary.clone()).truncate())
                                    .on_hover_text(summary);
                            });
                            let response = row.response();
                            if response.clicked() || widgets::row_clicked(&response) {
                                clicked_selection = Some(index);
                            }
                        });
                    });
            });

        if let (Some(first), Some(last)) = (first_visible, last_visible) {
            let window_start = app.states.log_window_offset;
            let window_end = window_start + app.states.log.len() as u64;
            let first = first as u64;
            let last = last as u64;
            if app.states.log.is_empty() || first < window_start || last >= window_end {
                let target = if first < window_start { first } else { last };
                app.request_states_log_window(target);
            }
        }

        app.states.log_visible_start = first_visible.unwrap_or(0) as u64;
        app.states.log_visible_rows = match (first_visible, last_visible) {
            (Some(first), Some(last)) => last.saturating_sub(first).saturating_add(1),
            _ => 0,
        };

        if let Some(index) = clicked_selection {
            if app.states.log_selected == Some(index) {
                app.states.log_selected = None;
                app.states.context = None;
            } else {
                selected = Some(index);
                app.states.log_selected = selected;
            }
        } else if nav.is_some() {
            app.states.log_selected = selected;
        }
        if let Some(nav) = nav
            && nav == ListNav::Activate
            && let Some(index) = selected
            && let Some(record) = state_log_at(&app.states, index)
        {
            selected_record = Some(record.clone());
        }
        if let Some(record) = selected_record {
            app.states.context = Some(record);
        } else if let Some(index) = app.states.log_selected
            && let Some(record) = state_log_at(&app.states, index)
        {
            app.states.context = Some(record.clone());
        }
    });
    widgets::append_deferred_focus_chains(ui.ctx());
}

fn log_device_choices(app: &App, state_id: &str) -> Vec<(String, String)> {
    let Some(info) = app
        .states
        .states
        .iter()
        .find(|info| info.state.id == state_id)
    else {
        return Vec::new();
    };
    let mut choices = BTreeMap::new();
    for target in &info.state.targets {
        let service = model::display_service(&app.services, &target.service);
        for address in &target.addresses {
            choices
                .entry(address.clone())
                .or_insert_with(|| format!("{address} · {service}"));
        }
    }
    choices.into_iter().collect()
}

fn log_toolbar(app: &mut App, ui: &mut Ui) {
    let state_id = app.states.log_state_filter.clone().unwrap_or_default();
    let device_items = log_device_choices(app, &state_id);
    ui.horizontal_wrapped(|ui| {
        ui.label("Device");
        let before_devices = app.states.log_filters.devices.clone();
        let selected_text = match app.states.log_filters.devices.as_slice() {
            [] => "Any".to_string(),
            [device] => device_items
                .iter()
                .find(|(value, _)| value == device)
                .map(|(_, label)| label.clone())
                .unwrap_or_else(|| device.clone()),
            devices => format!("{} devices", devices.len()),
        };
        widgets::searchable_multi_combo(
            ui,
            "state-log-device",
            selected_text,
            220.0,
            &mut app.states.log_filters.devices,
            &device_items,
        );
        let devices_changed = app.states.log_filters.devices != before_devices;

        ui.label("Period");
        let period_changed = widgets::period_combo(
            ui,
            "state-log-period",
            &mut app.states.log_filters.period_hours,
        );

        ui.label("Source");
        let current_source = app.states.log_filters.source;
        let mut source = current_source;
        let source_response = egui::ComboBox::from_id_salt("state-log-source")
            .selected_text(if current_source.is_some() {
                source_label(current_source)
            } else {
                "Any"
            })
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
        widgets::record_focus_response(ui, &source_response.response);
        let source_changed = source != current_source;
        app.states.log_filters.source = source;

        let purge = ui
            .button("Purge history log")
            .on_hover_text("Delete saved records for this collector");
        widgets::record_focus_response(ui, &purge);
        if purge.clicked() {
            app.states.confirm_purge_log = Some(state_id.clone());
        }
        if app.states.log_loading {
            ui.spinner();
        }
        if devices_changed || period_changed || source_changed {
            app.refresh_states_log();
        }
    });
}

fn ui_context(app: &mut App, ui: &mut Ui, record_in_log: bool) {
    let Some(record) = app.states.context.clone() else {
        return;
    };
    let theme = app.theme;
    let services = app.services.clone();
    let palette = app.palette();
    let mut close = false;
    let mut open_original = None;
    let mut open_record = None;
    let max_height = (ui.available_height() - 160.0).max(140.0);
    egui::Panel::bottom("hodeco-state-context")
        .resizable(true)
        .default_size(280.0)
        .min_size(140.0)
        .max_size(max_height)
        .show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let device = match state_device_label(
                    &services,
                    &app.things.infos,
                    &record.service,
                    &record.device,
                ) {
                    Some(name) => format!("node {} · {name}", record.device),
                    None => format!("node {}", record.device),
                };
                ui.label(
                    RichText::new(format!(
                        "{} · {} · {} · {device}",
                        record.state_id, record.target_id, record.probe_id
                    ))
                    .strong(),
                );
                ui.separator();
                ui.label(
                    RichText::new(source_label(Some(record.source)))
                        .color(crate::theme::source_color(Some(record.source), &palette)),
                );
                ui.label(RichText::new(model::format_datetime(record.time)).small());
                ui.separator();
                ui.label(RichText::new("View").size(13.5).color(palette.muted));
                let message = record_display_message(&record);
                let has_parser = model::message_has_parser(&services, &message);
                for view in MessageView::ALL {
                    if view == MessageView::Parsed && !has_parser {
                        continue;
                    }
                    let response = ui.add(egui::Button::selectable(
                        app.states.view == view,
                        view.label(),
                    ));
                    widgets::record_focus_response(ui, &response);
                    if response.clicked() {
                        ui.memory_mut(|memory| memory.request_focus(response.id));
                        app.states.view = view;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut right_focus = Vec::new();
                    let close_response = ui.button("Close");
                    right_focus.push(close_response.id);
                    if close_response.clicked() {
                        close = true;
                    }
                    let show_enabled = record.message_id.is_some();
                    let show_response =
                        ui.add_enabled(show_enabled, egui::Button::new("Show in Messages"));
                    if show_enabled {
                        right_focus.push(show_response.id);
                    }
                    if show_response.clicked() {
                        open_original = record.message_id;
                    }
                    let copy = ui.button("Copy payload");
                    right_focus.push(copy.id);
                    if copy.clicked() {
                        ui.ctx()
                            .copy_text(hodeco_codec::hex::spaced_hex(record.payload.as_slice()));
                    }
                    right_focus.reverse();
                    widgets::record_focus_ids(ui, right_focus);
                });
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Record ID").size(13.5).color(palette.muted));
                let record_label = RichText::new(record.id.to_string()).monospace().size(14.0);
                if record_in_log {
                    ui.label(record_label);
                } else {
                    let link = ui
                        .link(record_label)
                        .on_hover_text("Find and select this record in the state history log");
                    widgets::record_focus_response(ui, &link);
                    if link.clicked() {
                        open_record = Some(record.id);
                    }
                }
                ui.separator();
                ui.label(RichText::new("Message ID").size(13.5).color(palette.muted));
                if let Some(message_id) = record.message_id {
                    let link = ui
                        .link(RichText::new(message_id.to_string()).monospace().size(14.0))
                        .on_hover_text("Show this message in the Messages list");
                    widgets::record_focus_response(ui, &link);
                    if link.clicked() {
                        open_original = Some(message_id);
                    }
                } else {
                    ui.label(RichText::new("—").color(palette.muted));
                }
            });
            ui.separator();
            let width = ui.available_width();
            egui::ScrollArea::both()
                .id_salt("state-context-scroll")
                .auto_shrink([false, false])
                .show_focus_scroll(ui, |ui| {
                    ui.set_max_width(width);
                    let message = record_display_message(&record);
                    match app.states.view {
                        MessageView::Summary => state_record_summary(
                            ui,
                            theme,
                            &services,
                            &record,
                            &message,
                            &palette,
                        ),
                        MessageView::Json => {
                            ui.label(
                                RichText::new(
                                    "State record JSON. Use the Message ID link above for the linked message.",
                                )
                                .size(13.5)
                                .color(palette.muted),
                            );
                            let json = model::pretty_json(&record);
                            widgets::copy_field(ui, theme, "State record JSON", &json, true);
                        }
                        MessageView::Hex | MessageView::Parsed => {
                            if let Some(encoding) = messages::render_message(
                                ui,
                                theme,
                                &services,
                                &app.things.infos,
                                &message,
                                app.states.view,
                                app.states.text_encoding,
                            ) {
                                app.states.text_encoding = encoding;
                            }
                        }
                    }
                });
        });
    if close {
        app.states.context = None;
        app.states.latest_selected = None;
        app.states.log_selected = None;
    }
    if let Some(record_id) = open_record {
        app.locate_state_record(&record.state_id, record_id);
    }
    if let Some(id) = open_original {
        app.locate_message(id);
    }
}

fn state_record_summary(
    ui: &mut Ui,
    theme: crate::theme::UiTheme,
    services: &[ServiceInfo],
    record: &StateRecord,
    message: &Message,
    palette: &crate::theme::Palette,
) {
    ui.add_space(4.0);
    egui::Grid::new("state-record-summary-grid")
        .num_columns(2)
        .spacing([18.0, 5.0])
        .show(ui, |ui| {
            messages::summary_row(ui, palette, "Time", &model::format_datetime(record.time));
            messages::summary_row(ui, palette, "Source", source_label(Some(record.source)));
            messages::summary_row(
                ui,
                palette,
                "Service (display)",
                &model::display_service(services, &record.service),
            );
            messages::summary_row(
                ui,
                palette,
                "Service (composite)",
                &model::composite_key(&record.service),
            );
            messages::summary_row(ui, palette, "Device", &record.device);
            messages::summary_row(
                ui,
                palette,
                "Payload size",
                &format!("{} bytes", record.payload.len()),
            );
            messages::summary_row(
                ui,
                palette,
                "Decoded",
                &model::message_summary(services, message),
            );
        });
    ui.add_space(6.0);
    let preview = messages::payload_preview(record.payload.as_slice(), 128);
    widgets::copy_field(ui, theme, "Payload", &preview, record.payload.len() > 24);
}

/// Builds a display-only message wrapper for decoding the record payload.
///
/// The ID is a nil placeholder when the record has no linked message; the state
/// pane renders the record ID and message ID separately.
fn record_display_message(record: &StateRecord) -> Message {
    Message {
        id: record.message_id.unwrap_or_else(uuid::Uuid::nil),
        time: record.time,
        service: record.service.clone(),
        state: match record.source {
            StateSource::Optimistic => MessageState::Outgoing,
            StateSource::Polled | StateSource::Unsolicited => MessageState::Incoming,
        },
        payload: record.payload.clone(),
    }
}

fn state_log_at(states: &StatesUi, index: usize) -> Option<&StateRecord> {
    index
        .checked_sub(states.log_window_offset as usize)
        .and_then(|local| states.log.get(local))
}

fn state_device_label(
    services: &[ServiceInfo],
    things: &BTreeMap<String, hodeco_contract::api::things::ThingInfo>,
    service: &ServiceRef,
    device: &str,
) -> Option<String> {
    let node = device.trim().parse::<u8>().ok()?;
    model::thing_for_zwave_node(things, services, service, node).map(model::thing_label)
}

fn compact_label(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(text);
}

fn state_device_cell(
    ui: &mut Ui,
    palette: &crate::theme::Palette,
    services: &[ServiceInfo],
    things: &BTreeMap<String, hodeco_contract::api::things::ThingInfo>,
    service: &ServiceRef,
    device: &str,
) {
    let Some(name) = state_device_label(services, things, service, device) else {
        ui.label(device);
        return;
    };
    ui.vertical(|ui| {
        ui.label(device);
        ui.add(
            egui::Label::new(RichText::new(name.clone()).small().color(palette.muted)).truncate(),
        )
        .on_hover_text(name);
    });
}

fn source_label(source: Option<StateSource>) -> &'static str {
    source.map(StateSource::label).unwrap_or("—")
}

fn default_target(app: &App) -> StateTarget {
    let service = app
        .services
        .iter()
        .find(|info| info.protocol == hodeco_contract::catalog::PROTOCOL_ZWAVE)
        .map(model::service_ref)
        .unwrap_or_else(|| ServiceRef::Alias {
            alias: String::new(),
        });
    StateTarget {
        id: hodeco_contract::utils::id_from_name("target", "New target"),
        name: "New target".to_string(),
        service,
        addresses: vec!["1".to_string()],
        interval: Some(HumanDuration::from_std(Duration::from_secs(15))),
        deprioritize_on_update: false,
        probes: Vec::new(),
    }
}

fn default_probe() -> StateProbe {
    StateProbe {
        id: hodeco_contract::utils::id_from_name("probe", "New probe"),
        name: "New probe".to_string(),
        history: true,
        // Match the Send message builder default: Basic.
        request: Some(StateRequest::ZWave(StateZWaveCommand {
            endpoint: None,
            command_class: 0x20,
            command: 0x02,
            params: Base64Bytes::default(),
            mask: Base64Bytes::default(),
        })),
        responses: vec![StateResponse::ZWave(StateZWaveResponse {
            endpoint: None,
            command_class: 0x20,
            command: 0x03,
            params: None,
        })],
        updates: Vec::new(),
    }
}

fn default_request() -> StateRequest {
    StateRequest::ZWave(StateZWaveCommand {
        endpoint: None,
        command_class: 0x20,
        command: 0x02,
        params: Base64Bytes::default(),
        mask: Base64Bytes::default(),
    })
}

fn default_update() -> StateRequest {
    StateRequest::ZWave(StateZWaveCommand {
        endpoint: None,
        command_class: 0x20,
        command: 0x01,
        params: Base64Bytes::default(),
        mask: Base64Bytes::default(),
    })
}

fn default_response() -> StateResponse {
    StateResponse::ZWave(StateZWaveResponse {
        endpoint: None,
        command_class: 0x20,
        command: 0x03,
        params: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeDelta, Utc};
    use uuid::Uuid;

    fn record(device: &str, source: StateSource, time: chrono::DateTime<Utc>) -> StateRecord {
        StateRecord {
            id: Uuid::new_v4(),
            time,
            state_id: "dashboard".to_string(),
            target_id: "switches".to_string(),
            probe_id: "switch".to_string(),
            device: device.to_string(),
            service: ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
            source,
            message_id: None,
            payload: vec![1, 2, 3].into(),
        }
    }

    fn latest_point(state_id: &str, target_id: &str, probe_id: &str) -> StateLatestPoint {
        StateLatestPoint {
            state_id: state_id.to_string(),
            target_id: target_id.to_string(),
            probe_id: probe_id.to_string(),
            device: "5".to_string(),
            service: ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
            record: None,
            next_poll: None,
            last_error: None,
        }
    }

    #[test]
    fn latest_kind_and_collector_filters_partition_states_and_things() {
        let points = vec![
            latest_point("dashboard", "switches", "switch"),
            latest_point("things/hallway-dimmer", "level", "level"),
            latest_point("things/office-sensor", "temperature", "temperature"),
        ];
        assert_eq!(
            latest_visible_indices(&points, StateLatestKind::All, None),
            vec![0, 1, 2]
        );
        assert_eq!(
            latest_visible_indices(&points, StateLatestKind::States, None),
            vec![0]
        );
        assert_eq!(
            latest_visible_indices(&points, StateLatestKind::Things, None),
            vec![1, 2]
        );
        assert_eq!(
            latest_visible_indices(&points, StateLatestKind::All, Some("things/hallway-dimmer")),
            vec![1]
        );
        assert_eq!(
            latest_visible_indices(
                &points,
                StateLatestKind::States,
                Some("things/hallway-dimmer")
            ),
            Vec::<usize>::new()
        );
        assert!(is_thing_collector_id("things/hallway-dimmer"));
        assert!(!is_thing_collector_id("things/"));
        assert!(!is_thing_collector_id("dashboard"));
    }

    #[test]
    fn log_filters_match_devices_sources_and_period() {
        let now = Utc::now();
        let mut filters = StateLogFilters::default();
        assert_eq!(filters.period_hours, 24);
        let polled = record("5", StateSource::Polled, now);
        assert!(filters.matches(&polled, Some(now - TimeDelta::hours(1))));
        assert!(!filters.matches(&polled, Some(now + TimeDelta::hours(1))));

        filters.devices = vec!["6".to_string()];
        assert!(!filters.matches(&polled, None));
        filters.devices = vec!["5".to_string(), "6".to_string()];
        assert!(filters.matches(&polled, None));

        filters.source = Some(StateSource::Unsolicited);
        assert!(!filters.matches(&polled, None));
        let unsolicited = record("5", StateSource::Unsolicited, now);
        assert!(filters.matches(&unsolicited, None));
    }

    fn definition() -> StateDefinition {
        StateDefinition {
            id: "dashboard".to_string(),
            name: "Dashboard".to_string(),
            targets: vec![StateTarget {
                id: "switches".to_string(),
                name: "Switches".to_string(),
                service: ServiceRef::Alias {
                    alias: "ZW".to_string(),
                },
                addresses: vec!["5".to_string(), "6".to_string()],
                interval: Some(HumanDuration::from_std(Duration::from_secs(15))),
                deprioritize_on_update: false,
                probes: vec![default_probe()],
            }],
            ..StateDefinition::default()
        }
    }

    #[test]
    fn device_label_resolves_gateway_thing_node() {
        use hodeco_contract::api::things::{ThingBindingDefinition, ThingInfo};
        let service = ServiceRef::Alias {
            alias: "ZW".to_string(),
        };
        let things = BTreeMap::from([(
            "lamp".to_string(),
            ThingInfo {
                id: "lamp".to_string(),
                title: "Office lamp".to_string(),
                description: String::new(),
                location: Some("Office".to_string()),
                scopes: Vec::new(),
                metadata: Default::default(),
                history: None,
                bindings: BTreeMap::from([(
                    "main".to_string(),
                    ThingBindingDefinition {
                        network: "ZW".to_string(),
                        node: Some(2),
                        eui64: None,
                        endpoint: None,
                    },
                )]),
                properties: Default::default(),
                actions: Default::default(),
                events: Default::default(),
                property_order: Vec::new(),
                action_order: Vec::new(),
                event_order: Vec::new(),
            },
        )]);
        assert_eq!(
            state_device_label(&[], &things, &service, "2").as_deref(),
            Some("Office lamp (Office)")
        );
        assert_eq!(state_device_label(&[], &things, &service, "200"), None);
        assert_eq!(
            state_device_label(&[], &things, &service, "not-a-node"),
            None
        );
    }

    #[test]
    fn new_editor_starts_clean_and_becomes_dirty() {
        let mut editor = StateEditor::new(definition(), true);
        assert!(!editor.is_dirty());
        editor.draft.name.push_str(" updated");
        assert!(editor.is_dirty());
    }

    #[test]
    fn apply_saved_updates_the_open_editor() {
        let mut editor = StateEditor::new(definition(), false);
        let mut saved = definition();
        saved.name = "Saved".to_string();
        saved.targets[0].interval = Some(HumanDuration::from_std(Duration::from_secs(30)));
        saved.targets[0].probes.push(default_probe());
        editor.draft.name = "unsaved".to_string();
        editor.saving = true;
        editor.error = Some("pending".to_string());

        editor.apply_saved(saved.clone());

        assert_eq!(editor.draft, saved);
        assert_eq!(editor.original.as_ref(), Some(&saved));
        assert!(!editor.is_dirty());
        assert!(!editor.saving);
        assert!(editor.error.is_none());
        assert!(!editor.is_new);
        assert_eq!(editor.target_intervals, vec!["30 s".to_string()]);
        assert_eq!(editor.target_id_auto, vec![false]);
        assert_eq!(editor.probe_id_auto, vec![vec![false, false]]);
    }

    #[test]
    fn target_update_as_response_toggle_marks_the_editor_dirty() {
        let mut editor = StateEditor::new(definition(), true);
        assert!(!editor.is_dirty());
        editor.draft.targets[0].deprioritize_on_update = true;
        assert!(editor.is_dirty());
    }

    #[test]
    fn editor_syncs_typed_text_fields() {
        let mut editor = StateEditor::new(definition(), false);
        editor.sync_text_fields();
        assert_eq!(editor.target_intervals, vec!["15 s".to_string()]);
        assert_eq!(editor.target_addresses, vec!["5, 6".to_string()]);
        assert!(editor.params.contains_key("request:0:0"));
        assert!(editor.params.contains_key("response:0:0:0"));
    }

    #[test]
    fn history_text_updates_the_draft() {
        let mut editor = StateEditor::new(definition(), false);
        editor.draft.history.max_rows = 250;
        editor.history_size = "2 MiB".to_string();
        editor.apply_history_text().unwrap();
        assert_eq!(editor.draft.history.max_rows, 250);
        assert_eq!(
            editor.draft.history.max_size,
            Size::from_bytes(2 * 1024 * 1024)
        );
    }

    #[test]
    fn history_disable_zeroes_rows() {
        let mut editor = StateEditor::new(definition(), false);
        editor.history_enabled = false;
        editor.apply_history_text().unwrap();
        assert_eq!(editor.draft.history.max_rows, 0);
        editor.history_enabled = true;
        editor.apply_history_text().unwrap();
        assert_eq!(
            editor.draft.history.max_rows,
            hodeco_contract::domain::DEFAULT_STATE_HISTORY_ROWS
        );
    }

    #[test]
    fn history_toggle_round_trip_restores_saved_limits_and_dirty_state() {
        let mut definition = definition();
        definition.history.max_rows = 250;
        definition.history.max_size = Size::from_bytes(2 * 1024 * 1024);
        let mut editor = StateEditor::new(definition, false);
        assert!(!editor.is_dirty());
        editor.set_history_enabled(false);
        assert_eq!(editor.draft.history.max_rows, 0);
        assert!(editor.is_dirty());
        editor.set_history_enabled(true);
        assert_eq!(editor.draft.history.max_rows, 250);
        assert_eq!(
            editor.draft.history.max_size,
            Size::from_bytes(2 * 1024 * 1024)
        );
        assert!(!editor.is_dirty());
    }

    #[test]
    fn optimistic_updates_pick_a_default_match_mode() {
        let mut editor = StateEditor::new(definition(), false);
        let probe = &mut editor.draft.targets[0].probes[0];
        probe.updates.push(StateRequest::ZWave(StateZWaveCommand {
            endpoint: None,
            command_class: 0x20,
            command: 0x01,
            params: Base64Bytes::default(),
            mask: Base64Bytes::default(),
        }));
        probe.updates.push(StateRequest::ZWave(StateZWaveCommand {
            endpoint: None,
            command_class: 0x20,
            command: 0x01,
            params: Base64Bytes::from(vec![0xff]),
            mask: Base64Bytes::default(),
        }));
        probe.updates.push(StateRequest::ZWave(StateZWaveCommand {
            endpoint: None,
            command_class: 0x2a,
            command: 0xfe,
            params: Base64Bytes::from(vec![0x01, 0x02]),
            mask: Base64Bytes::default(),
        }));
        editor.sync_text_fields();
        assert!(matches!(
            editor.update_matcher.get("update:0:0:0"),
            Some(UpdateMatcher::Fields(fields)) if fields.is_empty()
        ));
        assert!(matches!(
            editor.update_matcher.get("update:0:0:1"),
            Some(UpdateMatcher::Fields(fields)) if !fields.is_empty()
        ));
        assert!(matches!(
            editor.update_matcher.get("update:0:0:2"),
            Some(UpdateMatcher::Raw)
        ));
    }

    #[test]
    fn new_item_names_are_unique() {
        let existing = ["New target", "New target 2"];
        assert_eq!(
            unique_name("New target", existing.into_iter()),
            "New target 3"
        );
        assert_eq!(unique_name("New target", std::iter::empty()), "New target");
    }

    #[test]
    fn copied_probe_names_and_ids_are_unique() {
        let existing = vec![StateProbe {
            id: "switch".to_string(),
            name: "Switch".to_string(),
            ..default_probe()
        }];
        let name = unique_probe_name("Switch", &existing);
        assert_eq!(name, "Switch copy");
        let id = unique_probe_id(&name, &existing);
        assert_ne!(id, "switch");

        let second = StateProbe {
            id: id.clone(),
            name: name.clone(),
            ..default_probe()
        };
        let mut existing = existing;
        existing.push(second);
        assert_eq!(unique_probe_name("Switch", &existing), "Switch copy 2");
    }

    #[test]
    fn removing_an_update_shifts_keyed_state() {
        let mut map = BTreeMap::from([
            ("update:0:0:0".to_string(), "first".to_string()),
            ("update:0:0:1".to_string(), "second".to_string()),
            ("update:0:0:2".to_string(), "third".to_string()),
            ("request:0:0".to_string(), "request".to_string()),
        ]);
        shift_indexed_keys(&mut map, "update:0:0:", 1);
        assert_eq!(map.get("update:0:0:0"), Some(&"first".to_string()));
        assert_eq!(map.get("update:0:0:1"), Some(&"third".to_string()));
        assert!(!map.contains_key("update:0:0:2"));
        assert_eq!(map.get("request:0:0"), Some(&"request".to_string()));
    }

    fn nav_definition() -> StateDefinition {
        let mut definition = definition();
        definition.targets[0].probes.push(StateProbe {
            id: "power".to_string(),
            name: "Power".to_string(),
            ..default_probe()
        });
        definition.targets.push(StateTarget {
            id: "sensors".to_string(),
            name: "Sensors".to_string(),
            service: ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
            addresses: vec!["7".to_string()],
            interval: Some(HumanDuration::from_std(Duration::from_secs(30))),
            deprioritize_on_update: false,
            probes: vec![StateProbe {
                id: "temperature".to_string(),
                name: "Temperature".to_string(),
                ..default_probe()
            }],
        });
        definition
    }

    #[test]
    fn state_nav_tracks_added_targets_and_probes() {
        let mut editor = StateEditor::new(StateDefinition::default(), true);
        let target = definition().targets.into_iter().next().expect("target");
        editor.push_target(target);
        assert_eq!(editor.nav, StateNav::Target(0));
        assert_eq!(editor.target_expanded, vec![true]);
        assert_eq!(editor.target_intervals.len(), 1);

        let after = editor.draft.targets[0].probes.len();
        editor.insert_probe_after(0, after, default_probe());
        assert_eq!(
            editor.nav,
            StateNav::Probe {
                target: 0,
                probe: 1
            }
        );
        assert_eq!(editor.draft.targets[0].probes.len(), 2);
        assert_eq!(editor.probe_id_auto[0].len(), 2);
    }

    #[test]
    fn state_nav_follows_target_removal() {
        let mut editor = StateEditor::new(nav_definition(), false);
        editor.nav = StateNav::Probe {
            target: 0,
            probe: 1,
        };
        editor.remove_target_at(0);
        assert_eq!(editor.nav, StateNav::Target(0));
        assert_eq!(editor.target_expanded.len(), editor.draft.targets.len());

        let mut editor = StateEditor::new(nav_definition(), false);
        editor.nav = StateNav::Probe {
            target: 1,
            probe: 0,
        };
        editor.remove_target_at(0);
        assert_eq!(
            editor.nav,
            StateNav::Probe {
                target: 0,
                probe: 0
            }
        );

        let mut editor = StateEditor::new(definition(), false);
        editor.nav = StateNav::Target(0);
        editor.remove_target_at(0);
        assert_eq!(editor.nav, StateNav::Section(StateSection::Targets));
    }

    #[test]
    fn state_nav_follows_probe_removal() {
        let mut editor = StateEditor::new(nav_definition(), false);
        editor.nav = StateNav::Probe {
            target: 0,
            probe: 0,
        };
        editor.remove_probe_at(0, 0);
        assert_eq!(
            editor.nav,
            StateNav::Probe {
                target: 0,
                probe: 0
            }
        );

        let mut editor = StateEditor::new(nav_definition(), false);
        editor.nav = StateNav::Probe {
            target: 0,
            probe: 1,
        };
        editor.remove_probe_at(0, 1);
        assert_eq!(
            editor.nav,
            StateNav::Probe {
                target: 0,
                probe: 0
            }
        );

        let mut editor = StateEditor::new(definition(), false);
        editor.nav = StateNav::Probe {
            target: 0,
            probe: 0,
        };
        editor.remove_probe_at(0, 0);
        assert_eq!(editor.nav, StateNav::Target(0));
    }

    #[test]
    fn state_navigation_does_not_dirty_the_editor() {
        let mut editor = StateEditor::new(definition(), false);
        assert!(!editor.is_dirty());
        editor.targets_expanded = false;
        editor.target_expanded[0] = false;
        editor.nav = StateNav::Section(StateSection::Targets);
        assert!(!editor.is_dirty());
    }

    #[test]
    fn target_and_probe_insertion_keep_selection() {
        let mut editor = StateEditor::new(nav_definition(), false);
        let target = definition().targets.into_iter().next().expect("target");
        editor.insert_target_after(0, target);
        assert_eq!(editor.draft.targets.len(), 3);
        assert_eq!(editor.target_expanded.len(), 3);
        assert_eq!(editor.target_intervals.len(), 3);
        assert_eq!(editor.nav, StateNav::Target(1));

        editor.insert_probe_after(1, 0, default_probe());
        assert_eq!(
            editor.nav,
            StateNav::Probe {
                target: 1,
                probe: 1
            }
        );
        assert_eq!(editor.draft.targets[1].probes.len(), 2);
        assert_eq!(editor.probe_id_auto[1].len(), 2);
    }

    #[test]
    fn collapsing_the_tree_does_not_change_selection() {
        let mut editor = StateEditor::new(nav_definition(), false);
        editor.select_probe(0, 0);
        assert!(editor.target_expanded[0]);
        editor.target_expanded[0] = false;
        editor.reconcile_nav();
        assert_eq!(
            editor.nav,
            StateNav::Probe {
                target: 0,
                probe: 0
            }
        );
        assert!(!editor.target_expanded[0]);
    }

    #[test]
    fn state_nav_reconciles_stale_items() {
        let mut editor = StateEditor::new(nav_definition(), false);
        editor.nav = StateNav::Probe {
            target: 9,
            probe: 0,
        };
        editor.reconcile_nav();
        assert_eq!(editor.nav, StateNav::Section(StateSection::Targets));

        editor.nav = StateNav::Probe {
            target: 0,
            probe: 9,
        };
        editor.reconcile_nav();
        assert_eq!(editor.nav, StateNav::Target(0));
    }
}
