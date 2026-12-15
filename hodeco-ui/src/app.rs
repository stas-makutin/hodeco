//! Application shell, shared state, and gateway event reduction.
//!
//! Views live in `app/views` and only read this state or call the small action
//! helpers below. All transport work is owned by [`Gateway`]; the UI never
//! speaks HTTP.

mod views;

use crate::client::endpoint;
use crate::client::{
    Gateway, GatewayEvent, MessagePageKind, Phase, RequestTag, RunPageKind, StateLogPageKind,
    TaskHistoryPageKind, Wake,
};
use crate::model::{
    self, EXPECTED_API_VERSION, MESSAGE_NOTIFICATION_BATCH, MESSAGE_STATES, MESSAGE_WINDOW_ROWS,
    STATE_LOG_WINDOW_ROWS,
};
use crate::startup::Startup;
use crate::theme::{UiTheme, palette};
use crate::ui::widgets::{self, Toast, Tone};
use chrono::{DateTime, NaiveDate, Utc};
use eframe::Frame;
use egui::{Align, Context, Layout, Margin, RichText, Ui};
use hodeco_codec::definitions::{
    Endian, FieldDef, FieldFormat, FieldRole, FieldType, FilterSlot, LayoutField,
};
use hodeco_codec::filter;
use hodeco_codec::zigbee;
use hodeco_contract::api::models::{
    CommandDefinition as ApiCommandDefinition, StateDefinition as ApiStateDefinition,
    TaskDefinition as ApiTaskDefinition, TaskRun as ApiTaskRun,
};
use hodeco_contract::api::notifications::Notification;
use hodeco_contract::api::payloads::{
    CommandsListResult, ConfigUpdateResult, DiscoveryStartResult, MessagesFindResult,
    MessagesListResult, ProtocolsCatalogResult, SchedulesListResult, SchedulesPreviewResult,
    SchedulesSolarPreviewResult, ServerInfoResult, ServicesListResult, ServicesSendResult,
    StatesFindRecordResult, StatesLatestResult, StatesListResult, StatesLogResult,
    StatesPollResult, TasksFireResult, TasksHistoryResult, TasksListResult, TasksRunFeedResult,
};
use hodeco_contract::api::{ApiError, ErrorCode, Method};
use hodeco_contract::catalog::{ProtocolId, TransportId};
use hodeco_contract::config::Config;
use hodeco_contract::domain::{
    ActionKind, CommandDefinition, DiscoveryInfo, DiscoveryState, Location, Message,
    MessageDirection, MessageOrder, MessageState, ParamDef, ParamValues, PayloadExpr,
    PayloadOffset, PayloadOp, ProtocolInfo, RunSummary, ScheduleDefinition, ServiceInfo,
    ServiceRef, ServiceState, StateDefinition, TaskDefinition, TransportInfo,
};
use hodeco_contract::utils::{Base64Bytes, HumanDuration};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;
use web_time::Instant;

use views::builder::{BuilderDialog, new_builder, new_message_builder, new_task_message_builder};

// ---------------------------------------------------------------------------
// Navigation and shared UI state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tab {
    Services,
    Messages,
    Tasks,
    States,
    Configuration,
    Server,
    Console,
}

impl Tab {
    pub const ALL: [Self; 7] = [
        Self::Services,
        Self::Messages,
        Self::Tasks,
        Self::States,
        Self::Configuration,
        Self::Server,
        Self::Console,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Services => "Services",
            Self::Messages => "Messages",
            Self::Tasks => "Tasks",
            Self::States => "States",
            Self::Configuration => "Configuration",
            Self::Server => "Server",
            Self::Console => "Console",
        }
    }

    pub fn shortcut(self) -> egui::Key {
        match self {
            Self::Services => egui::Key::Num1,
            Self::Messages => egui::Key::Num2,
            Self::Tasks => egui::Key::Num3,
            Self::States => egui::Key::Num4,
            Self::Configuration => egui::Key::Num5,
            Self::Server => egui::Key::Num6,
            Self::Console => egui::Key::Num7,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServicesTab {
    Services,
    Discovery,
}

impl ServicesTab {
    pub const ALL: [Self; 2] = [Self::Services, Self::Discovery];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Services => "Services",
            Self::Discovery => "Discovery",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TasksTab {
    Tasks,
    Schedules,
    Commands,
    Runs,
}

impl TasksTab {
    pub const ALL: [Self; 4] = [Self::Tasks, Self::Schedules, Self::Commands, Self::Runs];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Tasks => "Tasks",
            Self::Schedules => "Schedules",
            Self::Commands => "Commands",
            Self::Runs => "Runs",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatesTab {
    Collectors,
    Latest,
}

impl StatesTab {
    pub const ALL: [Self; 2] = [Self::Collectors, Self::Latest];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Collectors => "Collectors",
            Self::Latest => "Latest",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MessageView {
    #[default]
    Summary,
    Hex,
    Parsed,
    Json,
}

impl MessageView {
    pub const ALL: [Self; 4] = [Self::Summary, Self::Hex, Self::Parsed, Self::Json];

    pub fn label(self) -> &'static str {
        match self {
            Self::Summary => "Summary",
            Self::Hex => "Hex",
            Self::Parsed => "Parsed",
            Self::Json => "JSON",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MessageFilters {
    pub states: Vec<MessageState>,
    pub directions: Vec<MessageDirection>,
    pub protocols: Vec<ProtocolId>,
    pub transports: Vec<TransportId>,
    pub services: Vec<ServiceRef>,
    pub payload_conditions: Vec<PayloadCondition>,
}

impl MessageFilters {
    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
            && self.directions.is_empty()
            && self.protocols.is_empty()
            && self.transports.is_empty()
            && self.services.is_empty()
            && self
                .payload_conditions
                .iter()
                .all(|condition| !condition.enabled)
    }

    /// Number of active selected filter values. Each selected value is also
    /// shown as its own chip; each enabled payload condition is one chip.
    pub fn count(&self) -> usize {
        self.states.len()
            + self.directions.len()
            + self.protocols.len()
            + self.transports.len()
            + self.services.len()
            + self
                .payload_conditions
                .iter()
                .filter(|condition| condition.enabled)
                .count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawLeafDraft {
    pub anywhere: bool,
    pub offset: String,
    pub bytes: String,
    pub mask: String,
}

impl Default for RawLeafDraft {
    fn default() -> Self {
        Self {
            anywhere: false,
            offset: "0".to_string(),
            bytes: String::new(),
            mask: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawConditionDraft {
    pub leaves: Vec<RawLeafDraft>,
}

impl RawConditionDraft {
    pub fn new() -> Self {
        Self {
            leaves: vec![RawLeafDraft::default()],
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ZigbeeFieldMatch {
    pub enabled: bool,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ZigbeeConditionDraft {
    pub command: Option<u16>,
    pub network: String,
    pub group: String,
    pub cluster: String,
    pub endpoint: String,
    pub params: String,
    pub zcl_general: bool,
    pub zcl_command: Option<u8>,
    pub zcl_direction_to_client: bool,
    pub zcl_disable_default_response: bool,
    pub zcl_manufacturer: String,
    pub zcl_payload: String,
    pub zcl_fields: BTreeMap<String, ZigbeeFieldMatch>,
    pub ezsp_fields: BTreeMap<String, ZigbeeFieldMatch>,
    pub ezsp_response: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ZigbeeFieldOffset {
    offset: usize,
    width: usize,
    endian: Endian,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ZigbeeOffsets {
    network: Option<ZigbeeFieldOffset>,
    group: Option<ZigbeeFieldOffset>,
    cluster: Option<ZigbeeFieldOffset>,
    endpoint: Option<ZigbeeFieldOffset>,
    zcl: Option<usize>,
}

impl ZigbeeConditionDraft {
    fn offsets(&self) -> ZigbeeOffsets {
        let Some(command) = self.command else {
            return ZigbeeOffsets::default();
        };
        let definitions = zigbee::current();
        let slot_field = |slot| {
            definitions
                .field_layout_by_filter_slot(command, slot)
                .and_then(|(offset, field)| {
                    let width = field.length.or_else(|| field.kind.fixed_width())?;
                    Some(ZigbeeFieldOffset {
                        offset,
                        width,
                        endian: field.endian,
                    })
                })
        };
        ZigbeeOffsets {
            network: slot_field(FilterSlot::Network),
            group: slot_field(FilterSlot::Group),
            cluster: slot_field(FilterSlot::Cluster),
            endpoint: slot_field(FilterSlot::Endpoint),
            zcl: definitions
                .field_layout_by_filter_slot(command, FilterSlot::Payload)
                .map(|(offset, _)| offset),
        }
    }

    pub(crate) fn extra_field_candidates(&self) -> Vec<FieldDef> {
        let Some(command_id) = self.command else {
            return Vec::new();
        };
        let definitions = zigbee::current();
        let Some(command) = definitions.command(command_id) else {
            return Vec::new();
        };
        let layout = if command.incoming_only || command.fields.is_empty() || self.ezsp_response {
            &command.response_fields
        } else {
            &command.fields
        };
        let mut fields = Vec::new();
        for field in layout.iter().filter_map(LayoutField::field) {
            if field.derived
                || field.remaining
                || field.length_from.is_some()
                || field.count_from.is_some()
                || field.filter_slot.is_some()
                || field.role == FieldRole::Length
                || definitions.field_offset(command_id, &field.name).is_none()
            {
                continue;
            }
            if fields
                .iter()
                .any(|existing: &FieldDef| existing.name == field.name)
            {
                continue;
            }
            fields.push(field.clone());
        }
        fields
    }

    fn extra_field_def(&self, name: &str) -> Option<FieldDef> {
        self.extra_field_candidates()
            .into_iter()
            .find(|field| field.name == name)
    }

    pub(crate) fn supports_network(&self) -> bool {
        self.offsets().network.is_some()
    }

    pub(crate) fn supports_group(&self) -> bool {
        self.offsets().group.is_some()
    }

    pub(crate) fn supports_cluster(&self) -> bool {
        self.offsets().cluster.is_some()
    }

    pub(crate) fn supports_endpoint(&self) -> bool {
        self.offsets().endpoint.is_some()
    }

    pub(crate) fn supports_zcl(&self) -> bool {
        self.offsets().zcl.is_some()
    }

    pub fn summary(&self) -> String {
        let command = self
            .command
            .and_then(|id| {
                zigbee::current()
                    .command(id)
                    .map(|command| command.name.clone())
            })
            .unwrap_or_else(|| "any command".to_string());
        let mut parts = vec![format!("ZigBee: {command}")];
        if let Some(network) = parse_hex_u16(&self.network) {
            parts.push(format!("node 0x{network:04x}"));
        }
        if let Some(group) = parse_hex_u16(&self.group) {
            parts.push(format!("group 0x{group:04x}"));
        }
        if let Some(cluster) = parse_hex_u16(&self.cluster) {
            parts.push(format!("cluster 0x{cluster:04x}"));
        }
        if let Some(endpoint) = parse_hex_u8(&self.endpoint) {
            parts.push(format!("endpoint {endpoint}"));
        }
        if !self.params.trim().is_empty() {
            parts.push("EZSP parameters".to_string());
        }
        if self.zcl_general {
            let command = self
                .zcl_command
                .and_then(zigbee::zcl_general_command_name)
                .map(|name| format!(" · {name}"))
                .unwrap_or_default();
            parts.push(format!("ZCL general{command}"));
        } else if let Some(command) = self.zcl_command {
            let definitions = zigbee::current();
            let label = parse_hex_u16(&self.cluster)
                .and_then(|id| definitions.cluster(id))
                .and_then(|cluster| {
                    cluster
                        .commands
                        .iter()
                        .find(|item| item.id == command)
                        .map(|item| format!("{} · {}", cluster.name, item.name))
                })
                .unwrap_or_else(|| format!("ZCL command 0x{command:02x}"));
            parts.push(label);
        }
        let enabled_fields = self
            .zcl_fields
            .values()
            .filter(|field| field.enabled)
            .count();
        if enabled_fields > 0 {
            parts.push(format!("{enabled_fields} ZCL field(s)"));
        }
        let enabled_ezsp_fields = self
            .ezsp_fields
            .values()
            .filter(|field| field.enabled)
            .count();
        if enabled_ezsp_fields > 0 {
            parts.push(format!("{enabled_ezsp_fields} EZSP field(s)"));
        }
        if !self.zcl_payload.trim().is_empty() {
            parts.push("ZCL payload".to_string());
        }
        parts.join(" · ")
    }

    pub fn to_expr(&self) -> Result<PayloadExpr, String> {
        let offsets = self.offsets();
        let mut leaves = Vec::new();
        if let Some(command) = self.command {
            leaves.push(PayloadExpr::leaf(
                PayloadOffset::At(3),
                command.to_le_bytes().to_vec(),
            ));
        }
        if !self.network.trim().is_empty() {
            let Some(field) = offsets.network else {
                return Err("network address is not available for this command".to_string());
            };
            let value = parse_hex_value(&self.network, field.width)
                .ok_or_else(|| "network address must be a 16-bit hex value".to_string())?;
            leaves.push(semantic_leaf(field, value, "network address")?);
        }
        if !self.group.trim().is_empty() {
            let Some(field) = offsets.group else {
                return Err("group ID is not available for this command".to_string());
            };
            let value = parse_hex_value(&self.group, field.width)
                .ok_or_else(|| "group ID must be a 16-bit hex value".to_string())?;
            leaves.push(semantic_leaf(field, value, "group ID")?);
        }
        if !self.cluster.trim().is_empty() {
            let Some(field) = offsets.cluster else {
                return Err("cluster ID is not available for this command".to_string());
            };
            let value = parse_hex_value(&self.cluster, field.width)
                .ok_or_else(|| "cluster must be a 16-bit hex value".to_string())?;
            leaves.push(semantic_leaf(field, value, "cluster ID")?);
        }
        if !self.endpoint.trim().is_empty() {
            let Some(field) = offsets.endpoint else {
                return Err("endpoint is not available for this command".to_string());
            };
            let value = parse_hex_value(&self.endpoint, field.width)
                .ok_or_else(|| "endpoint must be an 8-bit value".to_string())?;
            leaves.push(semantic_leaf(field, value, "endpoint")?);
        }
        if !self.params.trim().is_empty() {
            let bytes = hodeco_codec::parse_hex(&self.params)
                .map_err(|error| format!("invalid parameters: {error}"))?;
            if !bytes.is_empty() {
                leaves.push(PayloadExpr::leaf(
                    PayloadOffset::At(zigbee::EZSP_HEADER_LEN as u32),
                    bytes,
                ));
            }
        }
        for (name, field_match) in &self.ezsp_fields {
            if !field_match.enabled {
                continue;
            }
            let Some(command) = self.command else {
                return Err("EZSP field matching requires a command".to_string());
            };
            let field = self
                .extra_field_def(name)
                .ok_or_else(|| format!("unknown EZSP field '{name}'"))?;
            let offset = zigbee::field_offset(command, name)
                .ok_or_else(|| format!("{} has no fixed frame offset", field.label))?;
            let bytes = encode_field_match_value(&field, &field_match.value)?;
            if let Some(width) = field.length.or_else(|| field.kind.fixed_width())
                && bytes.len() != width
            {
                return Err(format!(
                    "{} must be {width} byte(s), got {}",
                    field.label,
                    bytes.len()
                ));
            }
            leaves.push(PayloadExpr::leaf(PayloadOffset::At(offset as u32), bytes));
        }
        leaves.extend(self.zcl_leaves(offsets.zcl)?);
        if leaves.is_empty() {
            return Err("select at least one field to match".to_string());
        }
        Ok(PayloadExpr::and(leaves))
    }

    fn zcl_leaves(&self, zcl_offset: Option<usize>) -> Result<Vec<PayloadExpr>, String> {
        let typed = self.zcl_fields.values().any(|field| field.enabled);
        let raw = self.zcl_payload.trim();
        let has_command = self.zcl_general || self.zcl_command.is_some();
        if !typed && !has_command && raw.is_empty() {
            return Ok(Vec::new());
        }
        let Some(zcl_offset) = zcl_offset else {
            return Err("this EZSP command has no fixed ZCL message-contents field".to_string());
        };
        if !has_command {
            if typed {
                return Err("select a ZCL command before matching typed fields".to_string());
            }
            let bytes = hodeco_codec::parse_hex(raw)
                .map_err(|error| format!("invalid ZCL payload: {error}"))?;
            return Ok(vec![PayloadExpr::leaf(
                PayloadOffset::At(zcl_offset as u32),
                bytes,
            )]);
        }
        if self.zcl_general && self.zcl_command.is_none() {
            return Err("select a general ZCL command".to_string());
        }
        let definitions = zigbee::current();
        let zcl_frame = &definitions.zcl_frame;
        let manufacturer = self.zcl_manufacturer_value()?;
        let mut frame_control = if self.zcl_general {
            zcl_frame.general_frame_type
        } else {
            zcl_frame.cluster_frame_type
        };
        if self.zcl_direction_to_client {
            frame_control |= zcl_frame.direction_to_client_bit;
        }
        if self.zcl_disable_default_response {
            frame_control |= zcl_frame.disable_default_response_bit;
        }
        if manufacturer.is_some() {
            frame_control |= zcl_frame.manufacturer_specific_bit;
        }
        let mut leaves = vec![PayloadExpr::masked_leaf(
            PayloadOffset::At(zcl_offset as u32),
            vec![frame_control],
            vec![zcl_frame.frame_control_mask],
        )];
        let mut cursor = zcl_offset + 1;
        if let Some(manufacturer) = manufacturer {
            let bytes = zcl_frame
                .manufacturer_code_endian
                .encode_unsigned(u64::from(manufacturer), zcl_frame.manufacturer_code_length);
            leaves.push(PayloadExpr::leaf(PayloadOffset::At(cursor as u32), bytes));
            cursor += zcl_frame.manufacturer_code_length;
        }
        cursor += 1; // ZCL sequence is intentionally wildcard.
        let command_id = self
            .zcl_command
            .ok_or_else(|| "select a ZCL command".to_string())?;
        if self.zcl_general {
            let command = definitions
                .general_command(command_id)
                .ok_or_else(|| format!("general ZCL command 0x{command_id:02x} is not defined"))?;
            if !command.direction.matches(self.zcl_direction_to_client) {
                return Err(
                    "the selected general ZCL command does not support this direction".to_string(),
                );
            }
        }
        leaves.push(PayloadExpr::leaf(
            PayloadOffset::At(cursor as u32),
            vec![command_id],
        ));
        cursor += 1;
        let mut payload_end = cursor;
        if typed {
            if self.zcl_general {
                return Err(
                    "general ZCL commands use the raw payload field, not typed fields".to_string(),
                );
            }
            let cluster_id = parse_hex_u16(&self.cluster)
                .ok_or_else(|| "cluster must be set for typed ZCL fields".to_string())?;
            let command = definitions
                .cluster(cluster_id)
                .and_then(|cluster| {
                    cluster
                        .commands
                        .iter()
                        .find(|command| command.id == command_id)
                        .cloned()
                })
                .ok_or_else(|| {
                    format!(
                        "ZCL command 0x{command_id:02x} is not defined for cluster 0x{cluster_id:04x}"
                    )
                })?;
            let layout = if self.zcl_direction_to_client {
                &command.response_fields
            } else {
                &command.fields
            };
            let spans = zcl_field_spans(layout).ok_or_else(|| {
                "this ZCL command has variable-length fields; use the raw ZCL payload".to_string()
            })?;
            for (name, field_match) in &self.zcl_fields {
                if !field_match.enabled {
                    continue;
                }
                let (field, offset, width) = spans
                    .iter()
                    .find(|(field, _, _)| field.name == *name)
                    .ok_or_else(|| format!("unknown ZCL field '{name}'"))?;
                let bytes = encode_field_match_value(field, &field_match.value)?;
                if bytes.len() != *width {
                    return Err(format!(
                        "{} must be {} byte(s), got {}",
                        field.label,
                        width,
                        bytes.len()
                    ));
                }
                leaves.push(PayloadExpr::leaf(
                    PayloadOffset::At((cursor + offset) as u32),
                    bytes,
                ));
                payload_end = payload_end.max(cursor + offset + width);
            }
        }
        if !raw.is_empty() {
            let bytes = hodeco_codec::parse_hex(raw)
                .map_err(|error| format!("invalid ZCL payload: {error}"))?;
            leaves.push(PayloadExpr::leaf(
                PayloadOffset::At(payload_end as u32),
                bytes,
            ));
        }
        Ok(leaves)
    }

    fn zcl_manufacturer_value(&self) -> Result<Option<u16>, String> {
        let text = self.zcl_manufacturer.trim();
        if text.is_empty() {
            return Ok(None);
        }
        let value = parse_match_number(text)
            .filter(|value| *value <= u64::from(u16::MAX))
            .ok_or_else(|| "ZCL manufacturer code must be 0-65535 or 0x0000-0xffff".to_string())?;
        Ok(Some(value as u16))
    }

    pub fn leaf_count(&self) -> usize {
        usize::from(self.command.is_some())
            + usize::from(!self.network.trim().is_empty())
            + usize::from(!self.group.trim().is_empty())
            + usize::from(!self.cluster.trim().is_empty())
            + usize::from(!self.endpoint.trim().is_empty())
            + usize::from(!self.params.trim().is_empty())
            + self
                .ezsp_fields
                .values()
                .filter(|field| field.enabled)
                .count()
            + self.zcl_leaf_count()
    }

    fn zcl_leaf_count(&self) -> usize {
        let typed = self
            .zcl_fields
            .values()
            .filter(|field| field.enabled)
            .count();
        let raw = self.zcl_payload.trim();
        let has_command = self.zcl_general || self.zcl_command.is_some();
        if typed == 0 && !has_command && raw.is_empty() {
            return 0;
        }
        if !has_command {
            return usize::from(!raw.is_empty());
        }
        usize::from(true) // frame control
            + usize::from(!self.zcl_manufacturer.trim().is_empty())
            + usize::from(self.zcl_command.is_some())
            + typed
            + usize::from(!raw.is_empty())
    }

    pub fn byte_count(&self) -> usize {
        let offsets = self.offsets();
        let mut bytes = 0;
        if self.command.is_some() {
            bytes += 2;
        }
        if !self.network.trim().is_empty() {
            bytes += offsets.network.map(|field| field.width).unwrap_or(0);
        }
        if !self.group.trim().is_empty() {
            bytes += offsets.group.map(|field| field.width).unwrap_or(0);
        }
        if !self.cluster.trim().is_empty() {
            bytes += offsets.cluster.map(|field| field.width).unwrap_or(0);
        }
        if !self.endpoint.trim().is_empty() {
            bytes += offsets.endpoint.map(|field| field.width).unwrap_or(0);
        }
        bytes += hodeco_codec::parse_hex(&self.params)
            .map(|bytes| bytes.len())
            .unwrap_or(0);
        for (name, field_match) in &self.ezsp_fields {
            if field_match.enabled
                && let Some(field) = self.extra_field_def(name)
            {
                bytes += encode_field_match_value(&field, &field_match.value)
                    .map(|bytes| bytes.len())
                    .unwrap_or(0);
            }
        }
        bytes + self.zcl_byte_count()
    }

    fn zcl_byte_count(&self) -> usize {
        let typed = self
            .zcl_fields
            .values()
            .filter(|field| field.enabled)
            .count();
        let raw = self.zcl_payload.trim();
        let has_command = self.zcl_general || self.zcl_command.is_some();
        if typed == 0 && !has_command && raw.is_empty() {
            return 0;
        }
        if !has_command {
            return hodeco_codec::parse_hex(raw)
                .map(|bytes| bytes.len())
                .unwrap_or(0);
        }
        1 + usize::from(!self.zcl_manufacturer.trim().is_empty()) * 2
            + usize::from(self.zcl_command.is_some())
            + typed
            + hodeco_codec::parse_hex(raw)
                .map(|bytes| bytes.len())
                .unwrap_or(0)
    }

    pub fn max_leaf_bytes(&self) -> usize {
        let offsets = self.offsets();
        let mut max = usize::from(self.command.is_some()) * 2;
        max = max.max(
            usize::from(!self.network.trim().is_empty())
                * offsets.network.map(|field| field.width).unwrap_or(0),
        );
        max = max.max(
            usize::from(!self.group.trim().is_empty())
                * offsets.group.map(|field| field.width).unwrap_or(0),
        );
        max = max.max(
            usize::from(!self.cluster.trim().is_empty())
                * offsets.cluster.map(|field| field.width).unwrap_or(0),
        );
        max = max.max(
            usize::from(!self.endpoint.trim().is_empty())
                * offsets.endpoint.map(|field| field.width).unwrap_or(0),
        );
        max = max.max(
            hodeco_codec::parse_hex(&self.params)
                .map(|bytes| bytes.len())
                .unwrap_or(0),
        );
        for (name, field_match) in &self.ezsp_fields {
            if field_match.enabled
                && let Some(field) = self.extra_field_def(name)
            {
                max = max.max(
                    encode_field_match_value(&field, &field_match.value)
                        .map(|bytes| bytes.len())
                        .unwrap_or(0),
                );
            }
        }
        max.max(
            hodeco_codec::parse_hex(self.zcl_payload.trim())
                .map(|bytes| bytes.len())
                .unwrap_or(0),
        )
        .max(2)
    }
}

fn parse_match_number(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(&hex.replace(' ', ""), 16).ok()
    } else {
        text.replace([' ', ','], "").parse::<u64>().ok()
    }
}

fn parse_field_number(field: &FieldDef, text: &str) -> Option<u64> {
    if field.format == FieldFormat::Hex {
        let text = text
            .trim()
            .trim_start_matches("0x")
            .replace([' ', ':', '-', '_'], "");
        if text.is_empty() {
            return None;
        }
        u64::from_str_radix(&text, 16).ok()
    } else {
        parse_match_number(text)
    }
}

pub(crate) fn zcl_field_spans(layout: &[LayoutField]) -> Option<Vec<(FieldDef, usize, usize)>> {
    let mut spans = Vec::new();
    let mut cursor = 0;
    for item in layout {
        let LayoutField::Field(field) = item else {
            return None;
        };
        if field.derived {
            continue;
        }
        if field.remaining || field.length_from.is_some() || field.count_from.is_some() {
            break;
        }
        let width = field.length.or_else(|| field.kind.fixed_width())?;
        spans.push((field.as_ref().clone(), cursor, width));
        cursor += width;
    }
    Some(spans)
}

fn encode_field_match_value(field: &FieldDef, text: &str) -> Result<Vec<u8>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(format!("{} is empty", field.label));
    }
    let named_value = || {
        field
            .values
            .iter()
            .find(|value| value.name.eq_ignore_ascii_case(text))
            .map(|value| u64::from(value.value))
    };
    match field.kind {
        FieldType::Bool => Ok(vec![u8::from(matches!(
            text.to_ascii_lowercase().as_str(),
            "1" | "on" | "true" | "yes"
        ))]),
        FieldType::Enum | FieldType::Flags | FieldType::Uint8 => {
            let value = named_value()
                .or_else(|| parse_field_number(field, text))
                .filter(|value| *value <= u64::from(u8::MAX))
                .ok_or_else(|| format!("{} is not a valid 8-bit value", field.label))?;
            Ok(vec![value as u8])
        }
        FieldType::Duration | FieldType::TxOptions | FieldType::CallbackId | FieldType::Node => {
            let value = named_value()
                .or_else(|| parse_field_number(field, text))
                .filter(|value| *value <= u64::from(u8::MAX))
                .ok_or_else(|| format!("{} is not a valid 8-bit value", field.label))?;
            Ok(vec![value as u8])
        }
        FieldType::NodeList => Err(format!("{} cannot be matched as one field", field.label)),
        FieldType::Uint16 => {
            let value = named_value()
                .or_else(|| parse_field_number(field, text))
                .filter(|value| *value <= u64::from(u16::MAX))
                .ok_or_else(|| format!("{} is not a valid 16-bit value", field.label))?;
            Ok(field.endian.encode_unsigned(value, 2))
        }
        FieldType::Uint32 => {
            let value = named_value()
                .or_else(|| parse_field_number(field, text))
                .filter(|value| *value <= u64::from(u32::MAX))
                .ok_or_else(|| format!("{} is not a valid 32-bit value", field.label))?;
            Ok(field.endian.encode_unsigned(value, 4))
        }
        FieldType::Int => {
            let value = text
                .parse::<i64>()
                .map_err(|_| format!("{} is not a signed integer", field.label))?;
            let width = field
                .length
                .or_else(|| field.kind.fixed_width())
                .ok_or_else(|| format!("{} has no fixed width", field.label))?;
            if !matches!(width, 1 | 2 | 4) {
                return Err(format!("{} has an unsupported width", field.label));
            }
            Ok(field.endian.encode_signed(value, width))
        }
        FieldType::Uint => {
            let value = parse_field_number(field, text)
                .ok_or_else(|| format!("{} is not an unsigned integer", field.label))?;
            let width = field
                .length
                .ok_or_else(|| format!("{} has no fixed width", field.label))?;
            Ok(field.endian.encode_unsigned(value, width))
        }
        FieldType::Hex | FieldType::CommandClassData => hodeco_codec::parse_hex(text)
            .map_err(|error| format!("invalid {}: {error}", field.label)),
        FieldType::Text => Ok(text.as_bytes().to_vec()),
    }
}

pub(crate) fn parse_hex_u16(text: &str) -> Option<u16> {
    let text = text
        .trim()
        .trim_start_matches("0x")
        .replace([' ', ':', '-'], "");
    if text.is_empty() {
        return None;
    }
    u16::from_str_radix(&text, 16).ok()
}

fn parse_hex_value(text: &str, width: usize) -> Option<u64> {
    let text = text
        .trim()
        .trim_start_matches("0x")
        .replace([' ', ':', '-'], "");
    if text.is_empty() {
        return None;
    }
    let value = u64::from_str_radix(&text, 16).ok()?;
    if width > 0 && width < 8 && value >= (1u64 << (width * 8)) {
        return None;
    }
    Some(value)
}

fn semantic_leaf(field: ZigbeeFieldOffset, value: u64, label: &str) -> Result<PayloadExpr, String> {
    if field.width == 0 || field.width > 8 {
        return Err(format!("{label} has an unsupported width"));
    }
    let max = if field.width >= 8 {
        u64::MAX
    } else {
        (1u64 << (field.width * 8)) - 1
    };
    if value > max {
        return Err(format!("{label} does not fit in {} byte(s)", field.width));
    }
    Ok(PayloadExpr::leaf(
        PayloadOffset::At(field.offset as u32),
        field.endian.encode_unsigned(value, field.width),
    ))
}

pub(crate) fn parse_hex_u8(text: &str) -> Option<u8> {
    let text = text
        .trim()
        .trim_start_matches("0x")
        .replace([' ', ':', '-'], "");
    if text.is_empty() {
        return None;
    }
    u8::from_str_radix(&text, 16).ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayloadConditionDraft {
    Frame(filter::FilterSpec),
    Zigbee(ZigbeeConditionDraft),
    Raw(RawConditionDraft),
}

/// One payload condition card in a filter or search-options draft. Disabled
/// cards stay in the editor but do not contribute to the compiled expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadCondition {
    pub enabled: bool,
    pub draft: PayloadConditionDraft,
}

impl PayloadCondition {
    pub fn new(draft: PayloadConditionDraft) -> Self {
        Self {
            enabled: true,
            draft,
        }
    }
}

impl PayloadConditionDraft {
    pub fn summary(&self) -> String {
        match self {
            Self::Frame(spec) => spec.summary(),
            Self::Zigbee(spec) => spec.summary(),
            Self::Raw(raw) => {
                if raw.leaves.is_empty() {
                    "Raw bytes: no leaves".to_string()
                } else {
                    format!(
                        "Raw bytes: {} match sequence{}",
                        raw.leaves.len(),
                        if raw.leaves.len() == 1 { "" } else { "s" }
                    )
                }
            }
        }
    }

    pub fn to_expr(&self) -> Result<PayloadExpr, String> {
        let expression = match self {
            Self::Frame(spec) => model::to_payload_expr(spec).map_err(|error| error.to_string())?,
            Self::Zigbee(spec) => spec.to_expr()?,
            Self::Raw(raw) => {
                if raw.leaves.is_empty() {
                    return Err("a raw condition needs at least one leaf".to_string());
                }
                let mut args = Vec::with_capacity(raw.leaves.len());
                for (index, leaf) in raw.leaves.iter().enumerate() {
                    args.push(leaf.to_expr(index)?);
                }
                PayloadExpr::and(args)
            }
        };
        expression
            .validate()
            .map_err(|error| format!("payload condition: {error}"))?;
        Ok(expression)
    }

    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Frame(spec) => spec
                .conditions()
                .map(|conditions| {
                    conditions
                        .iter()
                        .map(|condition| condition.leaves.len())
                        .sum()
                })
                .unwrap_or(0),
            Self::Zigbee(spec) => spec.leaf_count(),
            Self::Raw(raw) => raw.leaves.len(),
        }
    }

    pub fn byte_count(&self) -> usize {
        match self {
            Self::Frame(spec) => spec
                .conditions()
                .map(|conditions| {
                    conditions
                        .iter()
                        .flat_map(|condition| &condition.leaves)
                        .map(|leaf| leaf.bytes.len())
                        .sum()
                })
                .unwrap_or(0),
            Self::Zigbee(spec) => spec.byte_count(),
            Self::Raw(raw) => raw.leaves.iter().map(RawLeafDraft::byte_count).sum(),
        }
    }

    pub fn max_leaf_bytes(&self) -> usize {
        match self {
            Self::Frame(spec) => spec
                .conditions()
                .map(|conditions| {
                    conditions
                        .iter()
                        .flat_map(|condition| &condition.leaves)
                        .map(|leaf| leaf.bytes.len())
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0),
            Self::Zigbee(spec) => spec.max_leaf_bytes(),
            Self::Raw(raw) => raw
                .leaves
                .iter()
                .map(|leaf| {
                    hodeco_codec::parse_hex(&leaf.bytes)
                        .map(|bytes| bytes.len())
                        .unwrap_or(0)
                })
                .max()
                .unwrap_or(0),
        }
    }
}

impl RawLeafDraft {
    pub fn to_expr(&self, index: usize) -> Result<PayloadExpr, String> {
        let bytes = hodeco_codec::parse_hex(&self.bytes)
            .map_err(|error| format!("leaf {} bytes: {error}", index + 1))?;
        if bytes.is_empty() {
            return Err(format!("leaf {} needs bytes", index + 1));
        }
        let offset = if self.anywhere {
            PayloadOffset::anywhere()
        } else {
            let offset = self.offset.trim();
            let offset = if offset.is_empty() {
                0
            } else {
                offset.parse::<u32>().map_err(|_| {
                    format!("leaf {} offset must be a non-negative number", index + 1)
                })?
            };
            PayloadOffset::at(offset)
        };
        let mask = self.mask.trim();
        if mask.is_empty() {
            Ok(PayloadExpr::leaf(offset, bytes))
        } else {
            let mask = hodeco_codec::parse_hex(mask)
                .map_err(|error| format!("leaf {} mask: {error}", index + 1))?;
            Ok(PayloadExpr::masked_leaf(offset, bytes, mask))
        }
    }

    pub fn byte_count(&self) -> usize {
        hodeco_codec::parse_hex(&self.bytes)
            .map(|bytes| bytes.len())
            .unwrap_or(0)
            + hodeco_codec::parse_hex(&self.mask)
                .map(|mask| mask.len())
                .unwrap_or(0)
    }

    /// Effective preview using `??` for wildcard mask bytes.
    pub fn preview(&self) -> Result<String, String> {
        let bytes = hodeco_codec::parse_hex(&self.bytes).map_err(|error| error.to_string())?;
        if bytes.is_empty() {
            return Err("bytes are required".to_string());
        }
        let mask = hodeco_codec::parse_hex(&self.mask).map_err(|error| error.to_string())?;
        let length = if mask.is_empty() {
            bytes.len()
        } else {
            mask.len().min(bytes.len())
        };
        let preview = bytes
            .iter()
            .zip(mask.iter().chain(std::iter::repeat(&0xff)))
            .take(length)
            .map(|(byte, mask)| {
                if *mask == 0 {
                    "??".to_string()
                } else {
                    format!("{byte:02x}")
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let anchor = if self.anywhere {
            "anywhere".to_string()
        } else {
            format!("@{}", self.offset.trim())
        };
        Ok(format!("{anchor}: {preview}"))
    }

    pub fn warnings(&self) -> Vec<String> {
        let bytes = hodeco_codec::parse_hex(&self.bytes).unwrap_or_default();
        let mask = hodeco_codec::parse_hex(&self.mask).unwrap_or_default();
        let mut warnings = Vec::new();
        if !mask.is_empty() && mask.len() < bytes.len() {
            warnings.push(format!(
                "mask is shorter than bytes: only the first {} byte(s) are compared",
                mask.len()
            ));
        }
        if !mask.is_empty() && mask.len() > bytes.len() {
            warnings.push(format!(
                "mask is longer than bytes: {} extra mask byte(s) are ignored",
                mask.len() - bytes.len()
            ));
        }
        warnings
    }
}

#[derive(Debug, Clone, Default)]
pub struct FilterDraft {
    pub states: Vec<MessageState>,
    pub directions: Vec<MessageDirection>,
    pub protocols: Vec<ProtocolId>,
    pub transports: Vec<TransportId>,
    pub services: Vec<ServiceRef>,
    pub service_query: String,
    pub payload_conditions: Vec<PayloadCondition>,
    pub error: Option<String>,
}

impl FilterDraft {
    fn from_filters(filters: &MessageFilters) -> Self {
        Self {
            states: filters.states.clone(),
            directions: filters.directions.clone(),
            protocols: filters.protocols.clone(),
            transports: filters.transports.clone(),
            services: filters.services.clone(),
            service_query: String::new(),
            payload_conditions: filters.payload_conditions.clone(),
            error: None,
        }
    }

    pub fn to_filters(&self) -> Result<MessageFilters, String> {
        let filters = MessageFilters {
            states: self.states.clone(),
            directions: self.directions.clone(),
            protocols: self.protocols.clone(),
            transports: self.transports.clone(),
            services: self.services.clone(),
            payload_conditions: self.payload_conditions.clone(),
        };
        filters.payload_expr()?;
        Ok(filters)
    }

    pub fn payload_expr(&self) -> Result<Option<PayloadExpr>, String> {
        let mut conditions = Vec::new();
        for condition in self
            .payload_conditions
            .iter()
            .filter(|condition| condition.enabled)
        {
            let expression = condition.draft.to_expr()?;
            match expression {
                PayloadExpr::Group(group) if group.op == PayloadOp::Or && !group.neg => {
                    conditions.extend(group.args);
                }
                other => conditions.push(other),
            }
        }
        let expression = match conditions.len() {
            0 => None,
            1 => conditions.pop(),
            _ => Some(PayloadExpr::or(conditions)),
        };
        if let Some(expression) = &expression {
            expression
                .validate()
                .map_err(|error| format!("payload expression: {error}"))?;
        }
        Ok(expression)
    }

    pub fn leaf_count(&self) -> usize {
        self.payload_conditions
            .iter()
            .filter(|condition| condition.enabled)
            .map(|condition| condition.draft.leaf_count())
            .sum()
    }

    pub fn byte_count(&self) -> usize {
        self.payload_conditions
            .iter()
            .filter(|condition| condition.enabled)
            .map(|condition| condition.draft.byte_count())
            .sum()
    }

    pub fn exceeds_limits(&self) -> bool {
        self.leaf_count() > hodeco_contract::domain::MAX_PAYLOAD_LEAVES
            || self.byte_count() > hodeco_contract::domain::MAX_PAYLOAD_TOTAL_BYTES
            || self
                .payload_conditions
                .iter()
                .filter(|condition| condition.enabled)
                .any(|condition| {
                    condition.draft.max_leaf_bytes()
                        > hodeco_contract::domain::MAX_PAYLOAD_LEAF_BYTES
                })
    }
}

impl MessageFilters {
    pub fn payload_expr(&self) -> Result<Option<PayloadExpr>, String> {
        let draft = FilterDraft {
            payload_conditions: self.payload_conditions.clone(),
            ..FilterDraft::default()
        };
        draft.payload_expr()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchDirection {
    Next,
    Previous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingNotification {
    New,
    StateChanged,
}

#[derive(Debug, Clone)]
pub struct MessageNotice {
    pub tone: Tone,
    pub title: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MessagesUi {
    /// Loaded window in oldest-first display order.
    pub messages: Vec<Message>,
    /// Matching rows after filters and timestamp bounds.
    pub total: u64,
    pub store_total: u64,
    pub loading: bool,
    pub locating: Option<Uuid>,
    pub notice: Option<MessageNotice>,
    pub selected: Option<Uuid>,
    pub selected_message: Option<Message>,
    /// Absolute oldest-first row of the list cursor. It is valid independently
    /// of the loaded window: the table can scroll to and highlight this row
    /// while its message is still being fetched. `selected` resolves to the
    /// message ID once the cursor row is loaded.
    pub cursor_row: Option<u64>,
    pub view: MessageView,
    pub text_encoding: model::TextEncoding,
    pub search: String,
    pub search_mode: model::PayloadMode,
    pub search_error: Option<String>,
    pub search_status: Option<String>,
    pub searching: bool,
    pub search_generation: u64,
    pub search_direction: SearchDirection,
    pub search_from_selection: bool,
    pub list_generation: u64,
    pub error: Option<String>,
    pub filters: MessageFilters,
    pub draft: FilterDraft,
    pub options: MessageFilters,
    pub options_draft: FilterDraft,
    pub pending_notifications: HashMap<Uuid, PendingNotification>,
    pub notification_due_at: Option<Instant>,
    pub batch_in_flight: Vec<Uuid>,
    pub batch_in_flight_state_ids: HashSet<Uuid>,
    pub scroll_to_bottom: bool,
    pub scroll_to_top: bool,
    pub scroll_to_selected: bool,
    /// Body height of the message table in the last frame. Used to keep the
    /// selected row visible when a detail pane or window resize shrinks it.
    pub list_height: f32,
    /// First row rendered in the last frame.
    pub visible_start: u64,
    /// Number of rows rendered in the last frame.
    pub visible_rows: usize,
    /// Absolute oldest-first index of the first loaded row when the list is
    /// virtualized over the full unfiltered store.
    pub window_offset: u64,
    pub window_loading: bool,
    /// The list is the keyboard navigation target. This is intentionally
    /// logical rather than egui's widget focus: context-panel controls may own
    /// widget focus while the arrow keys still drive the message list.
    pub list_keyboard: bool,
    pub at_bottom: bool,
}

impl Default for MessagesUi {
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            total: 0,
            store_total: 0,
            loading: true,
            locating: None,
            notice: None,
            selected: None,
            selected_message: None,
            cursor_row: None,
            view: MessageView::Summary,
            text_encoding: model::TextEncoding::Ascii,
            search: String::new(),
            search_mode: model::PayloadMode::Ascii,
            search_error: None,
            search_status: None,
            searching: false,
            search_generation: 0,
            search_direction: SearchDirection::Next,
            search_from_selection: false,
            list_generation: 0,
            error: None,
            filters: MessageFilters::default(),
            draft: FilterDraft::default(),
            options: MessageFilters::default(),
            options_draft: FilterDraft::default(),
            pending_notifications: HashMap::new(),
            notification_due_at: None,
            batch_in_flight: Vec::new(),
            batch_in_flight_state_ids: HashSet::new(),
            scroll_to_bottom: false,
            scroll_to_top: false,
            scroll_to_selected: false,
            list_height: 0.0,
            visible_start: 0,
            visible_rows: 10,
            window_offset: 0,
            window_loading: false,
            list_keyboard: false,
            at_bottom: true,
        }
    }
}

impl MessagesUi {
    pub fn selected_message(&self) -> Option<&Message> {
        self.selected_message.as_ref()
    }

    pub fn message_by_id(&self, id: Uuid) -> Option<&Message> {
        self.messages.iter().find(|message| message.id == id)
    }

    pub fn selected_row(&self) -> Option<usize> {
        if let Some(row) = self.cursor_row {
            return usize::try_from(row)
                .ok()
                .filter(|row| (*row as u64) < self.total);
        }
        self.selected
            .and_then(|id| self.messages.iter().position(|message| message.id == id))
            .map(|local| self.window_offset as usize + local)
    }

    /// Resolves the list cursor to a message ID once that row is loaded.
    /// Returns true when the cursor row became the selected message.
    pub fn resolve_cursor_selection(&mut self) -> bool {
        let Some(row) = self.cursor_row else {
            return false;
        };
        if row >= self.total {
            self.cursor_row = None;
            return false;
        }
        let Some(row) = usize::try_from(row).ok() else {
            self.cursor_row = None;
            return false;
        };
        let Some(message) = self.message_at_global(row).cloned() else {
            return false;
        };
        let changed = self.selected != Some(message.id);
        self.selected = Some(message.id);
        self.selected_message = Some(message);
        if changed {
            self.scroll_to_selected = true;
            self.invalidate_search();
        }
        changed
    }

    /// Re-anchors the cursor to the selected message when both are present in
    /// the loaded window. An unresolved cursor is kept so a pending jump is not
    /// lost when a notification batch arrives before its window loads.
    pub fn sync_cursor_to_selection(&mut self) {
        let Some(selected) = self.selected else {
            return;
        };
        if let Some(row) = self
            .messages
            .iter()
            .position(|message| message.id == selected)
            .and_then(|local| {
                u64::try_from(local)
                    .ok()
                    .map(|local| self.window_offset.saturating_add(local))
            })
        {
            self.cursor_row = Some(row);
        }
    }

    pub fn message_at_global(&self, index: usize) -> Option<&Message> {
        let local = index.checked_sub(self.window_offset as usize)?;
        self.messages.get(local)
    }

    pub fn replace_window(
        &mut self,
        offset: u64,
        messages: Vec<Message>,
        total: u64,
        store_total: u64,
    ) {
        self.messages = sorted_unique(messages);
        self.window_offset = offset;
        self.total = total;
        self.store_total = store_total;
        self.loading = false;
        self.window_loading = false;
        if let Some(selected) = self.selected
            && let Some(message) = self.message_by_id(selected)
        {
            self.selected_message = Some(message.clone());
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected = None;
        self.selected_message = None;
        self.cursor_row = None;
        self.scroll_to_selected = false;
    }

    pub fn invalidate_search(&mut self) {
        self.search_generation = self.search_generation.wrapping_add(1);
        self.searching = false;
        self.search_status = None;
    }

    pub fn reset(&mut self) {
        let generation = self.list_generation.wrapping_add(1);
        let search_generation = self.search_generation.wrapping_add(1);
        let filters = self.filters.clone();
        let draft = self.draft.clone();
        let options = self.options.clone();
        let options_draft = self.options_draft.clone();
        let search = self.search.clone();
        let search_mode = self.search_mode;
        let view = self.view;
        let text_encoding = self.text_encoding;
        let list_keyboard = self.list_keyboard;
        *self = Self {
            list_generation: generation,
            search_generation,
            filters,
            draft,
            options,
            options_draft,
            search,
            search_mode,
            view,
            text_encoding,
            list_keyboard,
            ..Self::default()
        };
    }

    pub fn upsert_messages(&mut self, messages: &[Message]) {
        for message in messages {
            // A pending message receives its final timestamp on completion, so
            // an existing row can move. Remove and reinsert in timestamp order.
            self.messages.retain(|existing| existing.id != message.id);
            let index = self
                .messages
                .partition_point(|existing| existing.time <= message.time);
            self.messages.insert(index, message.clone());
        }
        self.refresh_selected_message();
    }

    /// Updates rows already present in the loaded window without inserting
    /// newly arriving rows. Used while scrolled away from the bottom so the
    /// window stays contiguous.
    pub fn update_existing_messages(&mut self, messages: &[Message]) {
        for message in messages {
            let Some(position) = self
                .messages
                .iter()
                .position(|existing| existing.id == message.id)
            else {
                continue;
            };
            self.messages.remove(position);
            let index = self
                .messages
                .partition_point(|existing| existing.time <= message.time);
            self.messages.insert(index, message.clone());
        }
        self.refresh_selected_message();
    }

    fn refresh_selected_message(&mut self) {
        if let Some(selected) = self.selected
            && let Some(message) = self.message_by_id(selected)
        {
            self.selected_message = Some(message.clone());
            self.sync_cursor_to_selection();
        }
    }

    pub fn remove_ids(&mut self, ids: &[Uuid]) {
        let removed: HashSet<Uuid> = ids.iter().copied().collect();
        self.messages
            .retain(|message| !removed.contains(&message.id));
        if self.selected.is_some_and(|id| removed.contains(&id)) {
            self.clear_selection();
        } else if self.selected.is_some() {
            self.sync_cursor_to_selection();
        } else {
            // Removing rows shifts absolute indices, so drop an unresolved target.
            self.cursor_row = None;
        }
    }

    /// Drops rows trimmed from the server history without removing rows that
    /// are still retained (late finalized messages may sort before `before`).
    pub fn retain_from(&mut self, before: DateTime<Utc>) {
        self.messages.retain(|message| message.time >= before);
        if self
            .selected_message
            .as_ref()
            .is_some_and(|message| message.time < before)
        {
            self.clear_selection();
        } else if self.selected.is_some() {
            self.sync_cursor_to_selection();
        } else {
            // Trimming shifts absolute indices, so drop an unresolved target.
            self.cursor_row = None;
        }
    }
}

fn sorted_unique(mut messages: Vec<Message>) -> Vec<Message> {
    messages.sort_by_key(|message| message.time);
    messages.dedup_by_key(|message| message.id);
    messages
}

#[derive(Debug, Clone)]
pub struct DiscoveryHistoryEntry {
    pub info: DiscoveryInfo,
    pub seen_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
pub struct DiscoveryUi {
    pub protocol: ProtocolId,
    pub transport: TransportId,
    pub editor: Option<crate::ui::params::ParamEditor>,
    pub editor_key: Option<(ProtocolId, TransportId)>,
    pub current: Option<DiscoveryInfo>,
    pub history: Vec<DiscoveryHistoryEntry>,
    /// History entry being shown; `None` follows `current` and live updates.
    pub viewing: Option<Uuid>,
    pub starting: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ConsoleOutcome {
    Pending,
    Success(Value),
    Error(ApiError),
    Timeout,
    LocalError(String),
}

#[derive(Debug, Clone)]
pub struct ConsoleEntry {
    pub id: u64,
    pub time: DateTime<Utc>,
    pub method: String,
    pub params: String,
    pub outcome: ConsoleOutcome,
}

#[derive(Debug, Clone)]
pub struct ConsoleUi {
    pub method: String,
    pub params: String,
    pub entries: Vec<ConsoleEntry>,
    pub pending: bool,
    pub next_id: u64,
    /// Newly added history entry that should be expanded and scrolled to.
    pub expand_id: Option<u64>,
    pub error: Option<String>,
}

impl Default for ConsoleUi {
    fn default() -> Self {
        Self {
            method: "server.info".to_string(),
            params: "{}".to_string(),
            entries: Vec::new(),
            pending: false,
            next_id: 1,
            expand_id: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToastEntry {
    pub toast: Toast,
    pub created: Instant,
}

// ---------------------------------------------------------------------------
// Dialog state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ConnectDialog {
    pub endpoint: String,
    pub demo: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AddServiceDialog {
    pub alias: String,
    pub protocol: ProtocolId,
    pub transport: TransportId,
    pub entry: String,
    pub editor: Option<crate::ui::params::ParamEditor>,
    pub editor_key: Option<(ProtocolId, TransportId)>,
    pub error: Option<String>,
    pub pending: bool,
}

#[derive(Debug, Clone)]
pub struct EditAliasDialog {
    pub service: ServiceRef,
    pub label: String,
    pub alias: String,
    pub error: Option<String>,
    pub pending: bool,
}

#[derive(Debug, Clone)]
pub struct ServiceParamsDialog {
    pub service: ServiceInfo,
    pub editor: Option<crate::ui::params::ParamEditor>,
    pub editor_key: Option<(ProtocolId, TransportId)>,
    pub pending: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MessageDialog {
    pub id: Uuid,
    pub message: Option<Message>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterDialogMode {
    Filters,
    SearchOptions,
}

#[derive(Debug, Clone)]
pub struct ConditionEditor {
    /// `None` while adding a new condition.
    pub index: Option<usize>,
    pub draft: PayloadConditionDraft,
    pub error: Option<String>,
    /// Set when the user asked to turn raw bytes into a protocol frame and
    /// more than one equivalent interpretation exists.
    pub recognition: Option<RecognitionDialog>,
}

#[derive(Debug, Clone)]
pub struct RecognitionDialog {
    pub candidates: Vec<views::recognize::RecognizedFrame>,
    /// Byte matches that every candidate reproduces.
    pub matched: String,
    /// Index into `candidates`; `candidates.len()` means "keep raw bytes".
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub struct MessageFiltersDialog {
    pub mode: FilterDialogMode,
    pub editor: Option<ConditionEditor>,
    /// Editor opened by a message action is promoted on the next frame so the
    /// filter dialog is already established as the outer modal first.
    pub pending_editor: Option<Box<ConditionEditor>>,
}

#[derive(Debug, Clone)]
pub enum Dialog {
    Connect(ConnectDialog),
    AddService(AddServiceDialog),
    EditAlias(EditAliasDialog),
    ConfirmRemove(ServiceInfo),
    ConfirmRestart,
    ServiceStatus { service: ServiceRef },
    ServiceParams(ServiceParamsDialog),
    ConfigDirty,
    Message(MessageDialog),
    MessageFilters(MessageFiltersDialog),
    Builder(Box<BuilderDialog>),
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

pub struct App {
    pub(crate) gateway: Gateway,
    pub(crate) wake: Wake,
    pub(crate) theme: UiTheme,
    applied_theme: Option<UiTheme>,
    pub(crate) tab: Tab,
    pub(crate) services_tab: ServicesTab,
    pub(crate) tasks_tab: TasksTab,
    pub(crate) states_tab: StatesTab,

    pub(crate) server: Option<ServerInfoResult>,
    pub(crate) protocols: Vec<ProtocolInfo>,
    pub(crate) transports: Vec<TransportInfo>,
    pub(crate) services: Vec<ServiceInfo>,
    pub(crate) config: Option<Config>,

    pub(crate) messages: MessagesUi,
    pub(crate) discovery: DiscoveryUi,
    pub(crate) tasks: views::tasks::TasksUi,
    pub(crate) schedules: views::schedules::SchedulesUi,
    pub(crate) commands: views::commands::CommandsUi,
    pub(crate) runs: views::runs::RunsUi,
    pub(crate) states: views::states::StatesUi,
    pub(crate) console: ConsoleUi,
    pub(crate) config_ui: views::config_ui::ConfigUi,
    pub(crate) protocol_params: HashMap<(ProtocolId, TransportId), Vec<ParamDef>>,
    pub(crate) protocol_params_errors: HashMap<(ProtocolId, TransportId), String>,
    catalog_params: HashMap<(ProtocolId, TransportId), Vec<ParamDef>>,

    pub(crate) dialog: Option<Dialog>,
    pub(crate) pending_tab: Option<Tab>,
    pub(crate) toasts: Vec<ToastEntry>,

    pub(crate) last_error: Option<String>,
    pub(crate) last_loaded: Option<DateTime<Utc>>,
    pub(crate) protocol_mismatch: bool,
    pub(crate) stale: bool,
    pub(crate) restarting: bool,

    pub(crate) now: DateTime<Utc>,
    discovery_poll_at: Option<Instant>,
    latest_poll_at: Option<Instant>,
    visibility_generation: u64,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, startup: Startup) -> Self {
        let theme = UiTheme::Dark;
        theme.apply(&cc.egui_ctx);
        #[cfg(not(target_arch = "wasm32"))]
        crate::theme::install_native_fallback_fonts(&cc.egui_ctx);

        let ctx = cc.egui_ctx.clone();
        crate::visibility::install(ctx.clone());
        let wake: Wake = Arc::new(move || ctx.request_repaint());

        let mut gateway = Gateway::new(startup.endpoint.clone(), startup.demo);
        gateway.start(Instant::now());

        Self {
            gateway,
            wake,
            theme,
            applied_theme: Some(theme),
            tab: Tab::Services,
            services_tab: ServicesTab::Services,
            tasks_tab: TasksTab::Tasks,
            states_tab: StatesTab::Collectors,
            server: None,
            protocols: Vec::new(),
            transports: Vec::new(),
            services: Vec::new(),
            config: None,
            messages: MessagesUi::default(),
            discovery: DiscoveryUi::default(),
            tasks: views::tasks::TasksUi::default(),
            schedules: views::schedules::SchedulesUi::default(),
            commands: views::commands::CommandsUi::default(),
            runs: views::runs::RunsUi::default(),
            states: views::states::StatesUi::default(),
            console: ConsoleUi::default(),
            config_ui: views::config_ui::ConfigUi::default(),
            protocol_params: HashMap::new(),
            protocol_params_errors: HashMap::new(),
            catalog_params: HashMap::new(),
            dialog: None,
            pending_tab: None,
            toasts: Vec::new(),
            last_error: None,
            last_loaded: None,
            protocol_mismatch: false,
            stale: false,
            restarting: false,
            now: Utc::now(),
            discovery_poll_at: None,
            latest_poll_at: None,
            visibility_generation: crate::visibility::visible_generation(),
        }
    }

    // -- small helpers -----------------------------------------------------

    pub(crate) fn palette(&self) -> crate::theme::Palette {
        palette(self.theme)
    }

    pub(crate) fn toast(&mut self, tone: Tone, text: impl Into<String>) {
        self.toasts.push(ToastEntry {
            toast: Toast {
                text: text.into(),
                tone,
            },
            created: Instant::now(),
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub(crate) fn rpc(&mut self, tag: RequestTag, method: Method, params: Value) -> bool {
        match self.gateway.request(tag, method, params, Instant::now()) {
            Ok(()) => true,
            Err(error) => {
                self.toast(Tone::Error, error);
                false
            }
        }
    }

    pub(crate) fn open_connect_dialog(&mut self) {
        self.dialog = Some(Dialog::Connect(ConnectDialog {
            endpoint: if self.gateway.is_demo() {
                String::new()
            } else {
                self.gateway.endpoint().to_string()
            },
            demo: self.gateway.is_demo(),
            error: None,
        }));
    }

    pub(crate) fn open_add_service(
        &mut self,
        protocol: ProtocolId,
        transport: TransportId,
        entry: impl Into<String>,
    ) {
        self.dialog = Some(Dialog::AddService(AddServiceDialog {
            alias: String::new(),
            protocol,
            transport,
            entry: entry.into(),
            editor: None,
            editor_key: None,
            error: None,
            pending: false,
        }));
    }

    pub(crate) fn open_builder(&mut self, service: Option<ServiceRef>) {
        self.dialog = Some(Dialog::Builder(Box::new(new_builder(
            service,
            &self.services,
            &self.protocols,
        ))));
    }

    pub(crate) fn open_message_builder(&mut self, message: &Message) {
        self.dialog = Some(Dialog::Builder(Box::new(new_message_builder(
            Some(message.service.clone()),
            &self.services,
            &self.protocols,
            &message.payload,
        ))));
    }

    pub(crate) fn open_task_message_builder(
        &mut self,
        service: Option<ServiceRef>,
        action_index: usize,
        payload: Base64Bytes,
        ttl: Option<HumanDuration>,
    ) {
        self.dialog = Some(Dialog::Builder(Box::new(new_task_message_builder(
            service,
            &self.services,
            &self.protocols,
            action_index,
            &payload,
            ttl,
        ))));
    }

    pub(crate) fn set_task_action_message(
        &mut self,
        action_index: usize,
        service: ServiceRef,
        payload: Base64Bytes,
        ttl: Option<HumanDuration>,
    ) -> bool {
        let Some(editor) = self.tasks.editor.as_mut() else {
            return false;
        };
        let Some(action) = editor.draft.actions.get_mut(action_index) else {
            return false;
        };
        let ActionKind::Message(message) = &mut action.kind else {
            return false;
        };
        message.message.service = service;
        message.message.payload = payload;
        message.message.ttl = ttl;
        true
    }

    pub(crate) fn open_message(&mut self, id: Uuid) {
        let message = self.messages.message_by_id(id).cloned().or_else(|| {
            self.messages
                .selected_message()
                .filter(|message| message.id == id)
                .cloned()
        });
        let loading = message.is_none();
        self.dialog = Some(Dialog::Message(MessageDialog {
            id,
            message,
            loading,
            error: None,
        }));
        if loading {
            self.fetch_message(id);
        }
    }

    /// Switches to Messages and locates a message by ID. No lookup happens until
    /// this is called; if the message is already loaded there is no RPC.
    pub(crate) fn locate_message(&mut self, id: Uuid) {
        self.request_tab(Tab::Messages);
        if self.tab != Tab::Messages {
            return;
        }
        self.messages.notice = None;
        self.messages.search_status = None;
        self.messages.search_error = None;
        self.messages.invalidate_search();
        if let Some(message) = self.messages.message_by_id(id).cloned() {
            self.messages.selected = Some(id);
            self.messages.selected_message = Some(message);
            self.messages.sync_cursor_to_selection();
            self.messages.scroll_to_selected = true;
            self.messages.scroll_to_top = false;
            self.messages.list_keyboard = true;
            return;
        }
        self.messages.locating = Some(id);
        if !self.send_locate_find(id, false) {
            self.messages.locating = None;
            self.messages.notice = Some(MessageNotice {
                tone: Tone::Error,
                title: "Could not locate message".to_string(),
                detail: Some("The gateway is not connected.".to_string()),
            });
        }
    }

    fn send_locate_find(&mut self, id: Uuid, retried: bool) -> bool {
        let payload = match self.messages.filters.payload_expr() {
            Ok(payload) => payload,
            Err(error) => {
                self.messages.search_error = Some(error);
                return false;
            }
        };
        let mut params = match self.message_find_params(
            &self.messages.filters,
            payload.as_ref(),
            None,
            None,
            MessageOrder::OldestFirst,
        ) {
            Ok(params) => params,
            Err(error) => {
                self.messages.search_error = Some(error);
                return false;
            }
        };
        if let Some(object) = params.as_object_mut() {
            object.insert("id".to_string(), json!(id));
        }
        self.rpc(
            RequestTag::MessageLocateFind { id, retried },
            Method::MessagesFind,
            params,
        )
    }

    fn finish_message_locate(&mut self, message: Message, index: Option<u64>) {
        self.messages.search_error = None;
        self.messages.search_status = None;
        if self.messages.message_by_id(message.id).is_some() {
            self.messages.selected = Some(message.id);
            self.messages.selected_message = Some(message);
            self.messages.sync_cursor_to_selection();
            self.messages.scroll_to_selected = true;
            self.messages.scroll_to_top = false;
            self.messages.list_keyboard = true;
            return;
        }
        self.messages.selected = Some(message.id);
        self.messages.selected_message = Some(message);
        self.messages.cursor_row = index;
        self.messages.scroll_to_selected = true;
        self.messages.scroll_to_top = false;
        self.messages.list_keyboard = true;
        if let Some(index) = index {
            self.messages.total = self.messages.total.max(index.saturating_add(1));
            let page = u64::from(MESSAGE_WINDOW_ROWS);
            let offset = index
                .saturating_sub(page / 2)
                .min(self.messages.total.saturating_sub(page));
            self.request_message_page(MessagePageKind::Window(offset));
        } else {
            self.request_message_anchor(
                self.messages
                    .selected_message()
                    .cloned()
                    .expect("linked message is set"),
            );
        }
    }

    fn finish_message_locate_error(&mut self, error: ApiError) {
        self.messages.search_error = None;
        self.messages.search_status = None;
        if error.code == ErrorCode::MessageNotFound {
            self.messages.clear_selection();
            self.messages.notice = Some(MessageNotice {
                tone: Tone::Warning,
                title: "Message not found".to_string(),
                detail: Some(
                    "It may have been trimmed from message history. Showing the oldest messages."
                        .to_string(),
                ),
            });
            self.request_message_window(0);
        } else {
            self.messages.notice = Some(MessageNotice {
                tone: Tone::Error,
                title: "Could not locate message".to_string(),
                detail: Some(api_error_label(&error)),
            });
        }
    }

    pub(crate) fn fetch_message(&mut self, id: Uuid) {
        if let Some(Dialog::Message(dialog)) = &mut self.dialog {
            dialog.loading = true;
            dialog.error = None;
        }
        if !self.rpc(
            RequestTag::MessageGet { id },
            Method::MessagesGet,
            json!({"id": id}),
        ) && let Some(Dialog::Message(dialog)) = &mut self.dialog
        {
            dialog.loading = false;
            dialog.error = Some("not connected to the gateway".to_string());
        }
    }

    fn update_message_dialog(&mut self, message: &Message) {
        let Some(Dialog::Message(dialog)) = &mut self.dialog else {
            return;
        };
        if dialog.id == message.id {
            dialog.message = Some(message.clone());
            dialog.loading = false;
            dialog.error = None;
        }
    }

    fn finish_message_fetch(&mut self, id: Uuid, result: Result<Message, String>) {
        let Some(Dialog::Message(dialog)) = &mut self.dialog else {
            return;
        };
        if dialog.id != id {
            return;
        }
        dialog.loading = false;
        match result {
            Ok(message) => {
                dialog.message = Some(message);
                dialog.error = None;
            }
            Err(error) => dialog.error = Some(error),
        }
    }

    pub(crate) fn open_message_filters(&mut self) {
        self.messages.draft = FilterDraft::from_filters(&self.messages.filters);
        self.dialog = Some(Dialog::MessageFilters(MessageFiltersDialog {
            mode: FilterDialogMode::Filters,
            editor: None,
            pending_editor: None,
        }));
    }

    pub(crate) fn open_search_options(&mut self) {
        self.messages.options_draft = FilterDraft::from_filters(&self.messages.options);
        self.dialog = Some(Dialog::MessageFilters(MessageFiltersDialog {
            mode: FilterDialogMode::SearchOptions,
            editor: None,
            pending_editor: None,
        }));
    }

    pub(crate) fn add_message_filter_condition(
        &mut self,
        message: &Message,
        mode: FilterDialogMode,
    ) {
        let Some(mut editor) = views::messages::condition_from_message(self, message) else {
            return;
        };
        let draft = match mode {
            FilterDialogMode::Filters => {
                self.open_message_filters();
                &mut self.messages.draft
            }
            FilterDialogMode::SearchOptions => {
                self.open_search_options();
                &mut self.messages.options_draft
            }
        };
        let index = draft.payload_conditions.len();
        draft
            .payload_conditions
            .push(PayloadCondition::new(editor.draft.clone()));
        editor.index = Some(index);
        if let Some(Dialog::MessageFilters(dialog)) = &mut self.dialog {
            // egui leaves the order of two newly shown modals undefined. Show
            // the filter dialog alone first, then promote the editor next frame
            // so it is reliably painted on top.
            dialog.pending_editor = Some(Box::new(editor));
        }
    }

    pub(crate) fn open_service_status(&mut self, service: &ServiceInfo) {
        self.dialog = Some(Dialog::ServiceStatus {
            service: model::service_ref(service),
        });
    }

    pub(crate) fn open_service_params(&mut self, service: &ServiceInfo) {
        self.ensure_protocol_params(service.protocol, service.transport);
        self.dialog = Some(Dialog::ServiceParams(ServiceParamsDialog {
            service: service.clone(),
            editor: None,
            editor_key: None,
            pending: false,
            error: None,
        }));
    }

    pub(crate) fn open_edit_alias(&mut self, service: &ServiceInfo) {
        self.dialog = Some(Dialog::EditAlias(EditAliasDialog {
            service: model::service_ref(service),
            label: model::service_key_label(service),
            alias: service.alias.clone().unwrap_or_default(),
            error: None,
            pending: false,
        }));
    }

    // -- actions -----------------------------------------------------------

    pub(crate) fn refresh_services(&mut self) {
        self.rpc(RequestTag::ServiceList, Method::ServicesList, json!({}));
    }

    fn apply_service_definitions(
        &mut self,
        definitions: Vec<hodeco_contract::api::models::ServiceDefinition>,
    ) {
        self.services = definitions
            .into_iter()
            .map(model::service_info_from_definition)
            .collect();
        self.normalize_definition_services();
        self.refresh_service_statuses();
    }

    /// Replaces composite service keys with aliases in loaded definitions so
    /// the task and state editors show the current readable service form.
    fn normalize_definition_services(&mut self) {
        let services = self.services.clone();
        for info in &mut self.tasks.tasks {
            model::normalize_task_services(&services, &mut info.task);
        }
        for info in &mut self.states.states {
            model::normalize_state_services(&services, &mut info.state);
        }
        if let Some(editor) = self.tasks.editor.as_mut() {
            editor.normalize_services(&services);
        }
        if let Some(editor) = self.states.editor.as_mut() {
            editor.normalize_services(&services);
        }
    }

    fn refresh_service_statuses(&mut self) {
        let services: Vec<ServiceRef> = self.services.iter().map(model::service_ref).collect();
        for service in services {
            self.rpc(
                RequestTag::ServiceStatus {
                    service: service.clone(),
                },
                Method::ServicesStatus,
                json!({ "service": service }),
            );
        }
    }

    fn refresh_state_statuses(&mut self) {
        let state_ids: Vec<String> = self
            .states
            .states
            .iter()
            .map(|info| info.state.id.clone())
            .collect();
        if state_ids.is_empty() {
            return;
        }
        self.rpc(
            RequestTag::StateStatus,
            Method::StatesStatus,
            json!({ "stateIds": state_ids }),
        );
    }

    fn refresh_task_statuses(&mut self) {
        let task_ids: Vec<String> = self
            .tasks
            .tasks
            .iter()
            .map(|info| info.task.id.clone())
            .collect();
        if task_ids.is_empty() {
            return;
        }
        self.rpc(
            RequestTag::TaskStatus,
            Method::TasksStatus,
            json!({ "taskIds": task_ids }),
        );
    }

    fn refresh_schedule_statuses(&mut self) {
        let schedule_ids: Vec<String> = self
            .schedules
            .schedules
            .iter()
            .map(|info| info.schedule.id.clone())
            .collect();
        if schedule_ids.is_empty() {
            return;
        }
        self.rpc(
            RequestTag::ScheduleStatus,
            Method::SchedulesStatus,
            json!({ "scheduleIds": schedule_ids }),
        );
    }

    fn refresh_command_statuses(&mut self) {
        let command_ids: Vec<String> = self
            .commands
            .commands
            .iter()
            .map(|info| info.command.id.clone())
            .collect();
        if command_ids.is_empty() {
            return;
        }
        self.rpc(
            RequestTag::CommandStatus,
            Method::CommandsStatus,
            json!({ "commandIds": command_ids }),
        );
    }

    pub(crate) fn refresh_config(&mut self) {
        self.rpc(RequestTag::Config, Method::ConfigGet, json!({}));
    }

    pub(crate) fn save_config_draft(&mut self) {
        if self.config_ui.saving {
            return;
        }
        let config = match self.config_ui.build() {
            Ok(config) => config,
            Err(error) => {
                self.config_ui.error = Some(error);
                return;
            }
        };
        self.config_ui.error = None;
        self.config_ui.saving = true;
        if !self.rpc(
            RequestTag::ConfigUpdate,
            Method::ConfigUpdate,
            json!({"config": config}),
        ) {
            self.config_ui.saving = false;
            self.config_ui.error = Some("the gateway is not connected".to_string());
        }
    }

    pub(crate) fn discard_config_draft(&mut self) {
        match self.config.clone() {
            Some(config) => self.config_ui.load(&config),
            None => {
                self.config_ui.draft = None;
                self.config_ui.dirty = false;
            }
        }
        self.config_ui.saving = false;
        self.config_ui.saved = false;
        self.config_ui.restart_required.clear();
        self.config_ui.error = None;
    }

    // -- automation actions ------------------------------------------------

    pub(crate) fn request_tasks_tab(&mut self, tab: TasksTab) {
        if tab == self.tasks_tab {
            return;
        }
        if self.tasks_tab == TasksTab::Tasks && self.tasks.editor_dirty() {
            if let Some(editor) = self.tasks.editor.as_mut() {
                editor.error =
                    Some("Save or discard the task changes before leaving the editor.".to_string());
            }
            return;
        }
        if self.tasks_tab == TasksTab::Schedules
            && self
                .schedules
                .editor
                .as_ref()
                .is_some_and(|editor| editor.is_dirty())
        {
            if let Some(editor) = self.schedules.editor.as_mut() {
                editor.error = Some(
                    "Save or discard the schedule changes before leaving the editor.".to_string(),
                );
            }
            return;
        }
        self.tasks_tab = tab;
        if tab == TasksTab::Runs && self.runs.runs.is_empty() && !self.runs.loading {
            self.refresh_runs();
        }
    }

    pub(crate) fn open_state_editor(&mut self, state: Option<StateDefinition>) {
        let (mut state, is_new) = match state {
            Some(state) => (state, false),
            None => {
                let mut state = StateDefinition {
                    name: "New state".to_string(),
                    ..StateDefinition::default()
                };
                state.id = hodeco_contract::utils::id_from_name("state", &state.name);
                (state, true)
            }
        };
        model::normalize_state_services(&self.services, &mut state);
        self.states.editor = Some(views::states::StateEditor::new(state, is_new));
    }

    pub(crate) fn request_states_tab(&mut self, tab: StatesTab) {
        if tab == self.states_tab {
            return;
        }
        if self.states_tab == StatesTab::Collectors
            && self
                .states
                .editor
                .as_ref()
                .is_some_and(views::states::StateEditor::is_dirty)
        {
            if let Some(editor) = self.states.editor.as_mut() {
                editor.error = Some(
                    "Save or discard the state changes before leaving the editor.".to_string(),
                );
            }
            return;
        }
        if self.states_tab == StatesTab::Collectors && tab != StatesTab::Collectors {
            self.states.close_log();
        }
        self.states.editor = None;
        self.states_tab = tab;
        if tab == StatesTab::Latest {
            self.refresh_states_latest();
            self.latest_poll_at = Some(Instant::now() + Duration::from_secs(1));
        } else {
            self.latest_poll_at = None;
        }
    }

    pub(crate) fn open_states_latest(&mut self, state_id: &str) {
        self.states.latest_state_filter = Some(state_id.to_string());
        self.states_tab = StatesTab::Latest;
        self.refresh_states_latest();
        self.latest_poll_at = Some(Instant::now() + Duration::from_secs(1));
    }

    pub(crate) fn open_state_log(&mut self, state_id: &str) {
        if self.states.log_state_filter.as_deref() != Some(state_id) {
            self.states.log_filters.devices.clear();
        }
        self.states_tab = StatesTab::Collectors;
        self.states.log_state_filter = Some(state_id.to_string());
        self.states.log_open = true;
        self.states.clear_log();
        self.refresh_states_log();
    }

    pub(crate) fn close_state_log(&mut self) {
        self.states.close_log();
    }

    /// Opens the collector log and locates one state record by ID. The first
    /// attempt uses the active log filters; if the record is hidden by them,
    /// a second attempt clears the filters and retries.
    pub(crate) fn locate_state_record(&mut self, state_id: &str, record_id: Uuid) {
        self.states_tab = StatesTab::Collectors;
        if self.states.log_state_filter.as_deref() != Some(state_id) {
            self.states.log_filters.devices.clear();
        }
        self.states.log_state_filter = Some(state_id.to_string());
        self.states.log_open = true;
        self.states.log_generation = self.states.log_generation.wrapping_add(1);
        self.states.log_from = self.state_log_from();
        self.states.log.clear();
        self.states.log_total = 0;
        self.states.log_window_offset = 0;
        self.states.log_loading = false;
        self.states.log_window_loading = false;
        self.states.log_error = None;
        self.states.log_selected = None;
        self.states.context = None;
        self.request_state_record_find(state_id, record_id, false);
    }

    fn request_state_record_find(&mut self, state_id: &str, record_id: Uuid, retried: bool) {
        if retried {
            self.states.log_filters.devices.clear();
            self.states.log_filters.source = None;
            self.states.log_filters.period_hours = 0;
            self.states.log_from = None;
        }
        let generation = self.states.log_generation;
        let mut params = json!({
            "id": record_id,
            "stateIds": [state_id],
            "order": MessageOrder::NewestFirst,
        });
        if !retried {
            if let Some(from) = self.states.log_from {
                params["from"] = json!(from);
            }
            if !self.states.log_filters.devices.is_empty() {
                params["devices"] = json!(self.states.log_filters.devices);
            }
            if let Some(source) = self.states.log_filters.source {
                params["sources"] = json!([source]);
            }
        }
        if !self.rpc(
            RequestTag::StateFindRecord {
                generation,
                state_id: state_id.to_string(),
                record_id,
                retried,
            },
            Method::StatesFindRecord,
            params,
        ) {
            self.states.log_error = Some("not connected to the gateway".to_string());
        }
    }

    pub(crate) fn refresh_states(&mut self) {
        if self.rpc(RequestTag::StatesList, Method::StatesList, json!({})) {
            self.states.loading = true;
            self.states.error = None;
        }
    }

    pub(crate) fn save_state(&mut self, state: StateDefinition, is_new: bool) -> bool {
        let params = json!(&ApiStateDefinition::from(&state));
        let method = if is_new {
            Method::StatesAdd
        } else {
            Method::StatesUpdate
        };
        let tag = if is_new {
            RequestTag::StateAdd
        } else {
            RequestTag::StateUpdate
        };
        let sent = self.rpc(tag, method, params);
        if !sent && let Some(editor) = self.states.editor.as_mut() {
            editor.saving = false;
            editor.error = Some("the gateway is not connected".to_string());
        }
        sent
    }

    pub(crate) fn set_state_enabled(&mut self, state: &StateDefinition, enabled: bool) {
        let mut updated = state.clone();
        updated.enabled = enabled;
        if self.rpc(
            RequestTag::StateUpdate,
            Method::StatesUpdate,
            json!(&ApiStateDefinition::from(&updated)),
        ) {
            self.refresh_states();
        }
    }

    pub(crate) fn delete_state(&mut self, state_id: &str) {
        if self.rpc(
            RequestTag::StateRemove {
                state_id: state_id.to_string(),
            },
            Method::StatesRemove,
            json!({ "id": state_id }),
        ) {
            self.states.confirm_delete = None;
        }
    }

    pub(crate) fn poll_state(&mut self, state_id: &str) {
        self.rpc(
            RequestTag::StatePoll,
            Method::StatesPoll,
            json!({ "id": state_id }),
        );
    }

    pub(crate) fn poll_state_point(
        &mut self,
        state_id: &str,
        target_id: &str,
        probe_id: &str,
        device: &str,
    ) {
        self.rpc(
            RequestTag::StatePoll,
            Method::StatesPoll,
            json!({
                "id": state_id,
                "targetIds": [target_id],
                "probeIds": [probe_id],
                "devices": [device],
            }),
        );
    }

    pub(crate) fn purge_state_log(&mut self, state_id: &str) {
        if self.rpc(
            RequestTag::StatePurgeLog {
                state_id: state_id.to_string(),
            },
            Method::StatesPurgeLog,
            json!({ "id": state_id }),
        ) {
            self.states.confirm_purge_log = None;
        }
    }

    pub(crate) fn refresh_states_latest(&mut self) {
        self.request_states_latest(true);
    }

    fn refresh_states_latest_silent(&mut self) {
        self.request_states_latest(false);
    }

    fn request_states_latest(&mut self, clear: bool) {
        self.states.latest_generation = self.states.latest_generation.wrapping_add(1);
        let generation = self.states.latest_generation;
        let mut params = json!({});
        if let Some(state_id) = &self.states.latest_state_filter {
            params["stateIds"] = json!([state_id]);
        }
        if self.rpc(
            RequestTag::StateLatest { generation },
            Method::StatesLatest,
            params,
        ) && clear
        {
            self.states.clear_latest();
        }
    }

    pub(crate) fn refresh_states_log(&mut self) {
        if self.states.log_open {
            self.request_states_log_page(StateLogPageKind::Refresh);
        }
    }

    fn state_log_from(&self) -> Option<DateTime<Utc>> {
        let hours = self.states.log_filters.period_hours;
        (hours > 0).then(|| Utc::now() - chrono::TimeDelta::hours(i64::from(hours)))
    }

    fn request_states_log_page(&mut self, kind: StateLogPageKind) {
        let Some(state_id) = self.states.log_state_filter.clone() else {
            return;
        };
        if !self.states.log_open {
            return;
        }
        if kind == StateLogPageKind::Refresh {
            self.states.log_generation = self.states.log_generation.wrapping_add(1);
            self.states.log_from = self.state_log_from();
            self.states.clear_log();
            self.states.log_scroll_to_top = true;
        } else {
            if self.states.log_loading || self.states.log_window_loading {
                return;
            }
            self.states.log_window_loading = true;
        }
        let generation = self.states.log_generation;
        let (order, offset) = match kind {
            StateLogPageKind::Refresh => (MessageOrder::NewestFirst, 0),
            StateLogPageKind::Window(offset) => (MessageOrder::NewestFirst, offset),
        };
        let mut params = json!({ "limit": STATE_LOG_WINDOW_ROWS, "order": order, "offset": offset, "stateIds": [state_id] });
        if let Some(from) = self.states.log_from {
            params["from"] = json!(from);
        }
        if !self.states.log_filters.devices.is_empty() {
            params["devices"] = json!(self.states.log_filters.devices);
        }
        if let Some(source) = self.states.log_filters.source {
            params["sources"] = json!([source]);
        }
        if !self.rpc(
            RequestTag::StateLog { generation, kind },
            Method::StatesLog,
            params,
        ) {
            self.states.log_loading = false;
            self.states.log_window_loading = false;
            self.states.log_error = Some("not connected to the gateway".to_string());
        }
    }

    pub(crate) fn request_states_log_window(&mut self, row: u64) {
        if !self.states.log_open || self.states.log_loading || self.states.log_window_loading {
            return;
        }
        let total = self.states.log_total;
        if total == 0 {
            return;
        }
        let page = u64::from(STATE_LOG_WINDOW_ROWS);
        let offset = row.saturating_sub(page / 2).min(total.saturating_sub(page));
        self.request_states_log_page(StateLogPageKind::Window(offset));
    }

    pub(crate) fn refresh_tasks(&mut self) {
        if self.rpc(RequestTag::TasksList, Method::TasksList, json!({})) {
            self.tasks.loading = true;
            self.tasks.error = None;
        }
    }

    pub(crate) fn refresh_schedules(&mut self) {
        if self.rpc(RequestTag::SchedulesList, Method::SchedulesList, json!({})) {
            self.schedules.loading = true;
            self.schedules.error = None;
        }
    }

    pub(crate) fn refresh_commands(&mut self) {
        if self.rpc(RequestTag::CommandsList, Method::CommandsList, json!({})) {
            self.commands.loading = true;
            self.commands.error = None;
        }
    }

    pub(crate) fn open_task_editor(&mut self, task: Option<TaskDefinition>) {
        let (mut task, is_new) = match task {
            Some(task) => (task, false),
            None => {
                let mut task = TaskDefinition {
                    name: "New task".to_string(),
                    ..TaskDefinition::default()
                };
                task.id = hodeco_contract::utils::id_from_name("task", &task.name);
                (task, true)
            }
        };
        model::normalize_task_services(&self.services, &mut task);
        self.tasks.editor = Some(views::tasks::TaskEditor::new(task, is_new));
    }

    pub(crate) fn save_task(&mut self, task: TaskDefinition, is_new: bool) -> bool {
        let params = json!(&ApiTaskDefinition::from(&task));
        let method = if is_new {
            Method::TasksAdd
        } else {
            Method::TasksUpdate
        };
        let tag = if is_new {
            RequestTag::TaskAdd
        } else {
            RequestTag::TaskUpdate
        };
        self.rpc(tag, method, params)
    }

    pub(crate) fn set_task_enabled(&mut self, task: &TaskDefinition, enabled: bool) {
        let mut updated = task.clone();
        updated.enabled = enabled;
        if self.rpc(
            RequestTag::TaskUpdate,
            Method::TasksUpdate,
            json!(&ApiTaskDefinition::from(&updated)),
        ) {
            self.refresh_tasks();
        }
    }

    pub(crate) fn delete_task(&mut self, task_id: &str) {
        if self.rpc(
            RequestTag::TaskRemove {
                task_id: task_id.to_string(),
            },
            Method::TasksRemove,
            json!({ "id": task_id }),
        ) {
            self.tasks.confirm_delete = None;
        }
    }

    pub(crate) fn fire_task(&mut self, task: &TaskDefinition) {
        self.fire_task_with_payload(&task.id, (None, serde_json::Map::new()));
    }

    pub(crate) fn fire_task_with_payload(
        &mut self,
        task_id: &str,
        (payload, metadata): (Option<Base64Bytes>, serde_json::Map<String, Value>),
    ) {
        self.tasks.firing = true;
        let params = json!({
            "taskId": task_id,
            "payload": payload,
            "metadata": metadata,
        });
        if !self.rpc(RequestTag::TaskFire, Method::TasksFire, params) {
            self.tasks.firing = false;
        }
    }

    pub(crate) fn cancel_task_run(&mut self, task_id: &str, run_id: Uuid) {
        if !self.runs.cancelling.insert(run_id) {
            return;
        }
        if !self.rpc(
            RequestTag::TaskCancel {
                task_id: task_id.to_string(),
                run_id,
            },
            Method::TasksCancelRun,
            json!({ "taskId": task_id, "runId": run_id }),
        ) {
            self.runs.cancelling.remove(&run_id);
        }
    }

    pub(crate) fn purge_task_history(&mut self, task_id: &str) {
        self.rpc(
            RequestTag::TaskPurgeHistory {
                task_id: task_id.to_string(),
            },
            Method::TasksPurgeHistory,
            json!({ "id": task_id }),
        );
    }

    pub(crate) fn open_schedule_editor(&mut self, schedule: Option<ScheduleDefinition>) {
        let (schedule, is_new) = match schedule {
            Some(schedule) => (schedule, false),
            None => (
                ScheduleDefinition {
                    name: "New schedule".to_string(),
                    at: hodeco_contract::domain::OneOrMany::One(
                        hodeco_contract::domain::AtSpec::Text("09:00".to_string()),
                    ),
                    ..ScheduleDefinition::default()
                },
                true,
            ),
        };
        let fallback_timezone = self
            .schedules
            .defaults_timezone
            .clone()
            .or_else(|| self.schedules.system_timezone.clone());
        self.schedules.editor = Some(views::schedules::ScheduleEditor::new(
            schedule,
            is_new,
            fallback_timezone,
        ));
    }

    pub(crate) fn save_schedule(&mut self, schedule: ScheduleDefinition, is_new: bool) -> bool {
        let params = json!(&schedule);
        let method = if is_new {
            Method::SchedulesAdd
        } else {
            Method::SchedulesUpdate
        };
        let tag = if is_new {
            RequestTag::ScheduleAdd
        } else {
            RequestTag::ScheduleUpdate
        };
        self.rpc(tag, method, params)
    }

    pub(crate) fn delete_schedule(&mut self, schedule_id: &str) {
        if self.rpc(
            RequestTag::ScheduleRemove {
                schedule_id: schedule_id.to_string(),
            },
            Method::SchedulesRemove,
            json!({ "id": schedule_id }),
        ) {
            self.schedules.confirm_delete = None;
        }
    }

    pub(crate) fn open_schedule_defaults(&mut self) {
        self.schedules.defaults_editor = Some(views::schedules::ScheduleDefaultsEditor::new(
            self.schedules.defaults_location,
            self.schedules.defaults_timezone.clone(),
        ));
    }

    pub(crate) fn open_location_dialog(&mut self, target: views::schedules::LocationTarget) {
        let (location, timezone) = match target {
            views::schedules::LocationTarget::Defaults => {
                let editor = self.schedules.defaults_editor.as_ref();
                let location = editor
                    .and_then(|editor| {
                        views::schedules::parse_location(&editor.location)
                            .ok()
                            .flatten()
                    })
                    .or(self.schedules.defaults_location);
                let timezone = editor
                    .filter(|editor| editor.timezone_custom)
                    .map(|editor| editor.timezone.trim().to_string())
                    .unwrap_or_default();
                (location, timezone)
            }
            views::schedules::LocationTarget::Schedule
            | views::schedules::LocationTarget::ScheduleDefault => {
                let editor = self.schedules.editor.as_ref();
                let location = editor
                    .and_then(|editor| {
                        views::schedules::parse_location(&editor.location)
                            .ok()
                            .flatten()
                    })
                    .or(self.schedules.defaults_location);
                let timezone = editor
                    .filter(|editor| editor.timezone_custom)
                    .map(|editor| editor.timezone.trim().to_string())
                    .filter(|timezone| !timezone.is_empty())
                    .or_else(|| self.schedules.defaults_timezone.clone())
                    .unwrap_or_default();
                (location, timezone)
            }
        };
        self.schedules.location_dialog = Some(views::schedules::LocationDialog::new(
            target, location, timezone,
        ));
    }

    pub(crate) fn preview_solar(
        &mut self,
        location: Location,
        date: NaiveDate,
        timezone: String,
        generation: u64,
    ) -> bool {
        let mut params = json!({
            "location": location,
            "date": date.format("%Y-%m-%d").to_string(),
        });
        if !timezone.trim().is_empty() {
            params["timezone"] = json!(timezone.trim());
        }
        self.rpc(
            RequestTag::SolarPreview { generation },
            Method::SchedulesSolarPreview,
            params,
        )
    }

    pub(crate) fn save_schedule_defaults(
        &mut self,
        location: Option<Location>,
        timezone: Option<String>,
    ) -> bool {
        self.rpc(
            RequestTag::ScheduleSetDefaults,
            Method::SchedulesSetDefaults,
            json!({ "location": location, "timezone": timezone }),
        )
    }

    pub(crate) fn preview_schedule(
        &mut self,
        schedule: &ScheduleDefinition,
        generation: u64,
    ) -> bool {
        let params = json!({ "schedule": schedule, "limit": 20 });
        self.rpc(
            RequestTag::SchedulePreview { generation },
            Method::SchedulesPreview,
            params,
        )
    }

    pub(crate) fn open_command_editor(&mut self, command: Option<CommandDefinition>) {
        let (command, is_new, used_by) = match command {
            Some(command) => {
                let used_by = self
                    .commands
                    .commands
                    .iter()
                    .find(|info| info.command.id == command.id)
                    .map(|info| info.used_by.clone())
                    .unwrap_or_default();
                (command, false, used_by)
            }
            None => (
                CommandDefinition {
                    name: "New command".to_string(),
                    ..CommandDefinition::default()
                },
                true,
                Vec::new(),
            ),
        };
        self.commands.editor = Some(views::commands::CommandEditor::new(
            command, is_new, used_by,
        ));
    }

    pub(crate) fn save_command(&mut self, command: CommandDefinition, is_new: bool) -> bool {
        let params = json!(&ApiCommandDefinition::from(&command));
        let method = if is_new {
            Method::CommandsAdd
        } else {
            Method::CommandsUpdate
        };
        let tag = if is_new {
            RequestTag::CommandAdd
        } else {
            RequestTag::CommandUpdate
        };
        self.rpc(tag, method, params)
    }

    pub(crate) fn delete_command(&mut self, command_id: &str) {
        if self.rpc(
            RequestTag::CommandRemove {
                command_id: command_id.to_string(),
            },
            Method::CommandsRemove,
            json!({ "id": command_id }),
        ) {
            self.commands.confirm_delete = None;
        }
    }

    pub(crate) fn refresh_runs(&mut self) {
        self.request_run_feed(RunPageKind::Refresh);
    }

    pub(crate) fn load_older_runs(&mut self) {
        self.request_run_feed(RunPageKind::Older);
    }

    pub(crate) fn load_newer_runs(&mut self) {
        self.request_run_feed(RunPageKind::Newer);
    }

    fn request_run_feed(&mut self, kind: RunPageKind) {
        if !views::runs::run_page_request_allowed(
            kind,
            self.runs.loading,
            self.runs.loading_older,
            self.runs.loading_newer,
            &self.runs.older_next,
            &self.runs.newer_next,
        ) {
            return;
        }
        self.runs.generation = self.runs.generation.wrapping_add(1);
        let generation = self.runs.generation;
        let params = views::runs::run_feed_params(self, kind);
        let params = serde_json::to_value(params).unwrap_or_else(|_| json!({}));
        if self.rpc(
            RequestTag::TaskRunFeed { generation, kind },
            Method::TasksRunFeed,
            params,
        ) {
            match kind {
                RunPageKind::Refresh => {
                    self.runs.loading = true;
                    self.runs.older_next = None;
                    self.runs.newer_next = None;
                    self.runs.scroll_to_bottom =
                        self.runs.selected.is_none() && self.runs.selected_running.is_none();
                }
                RunPageKind::Older => self.runs.loading_older = true,
                RunPageKind::Newer => self.runs.loading_newer = true,
            }
            self.runs.error = None;
        } else {
            self.runs.loading = false;
            self.runs.loading_older = false;
            self.runs.loading_newer = false;
            self.runs.error = Some("The gateway is not connected.".to_string());
        }
    }

    fn apply_run_feed_page(&mut self, kind: RunPageKind, page: TasksRunFeedResult) {
        let runs = model::run_summaries(page.runs, &page.tasks, &page.triggers);
        let next = page.next;
        for run in &runs {
            self.runs.running.retain(|running| running.id != run.id);
        }
        let cap = views::runs::RUN_LIST_CAP;

        match kind {
            RunPageKind::Refresh => {
                self.runs.runs = views::runs::sorted_runs(runs);
                self.runs.older_next = next;
                self.runs.newer_next = None;
                self.runs.scroll_anchor = None;
                self.runs.scroll_to_bottom =
                    self.runs.selected.is_none() && self.runs.selected_running.is_none();
                self.runs.at_bottom = true;
            }
            RunPageKind::Older => {
                self.runs.scroll_anchor = self.runs.runs.first().map(|run| run.id);
                views::runs::window_prepend_older(
                    &mut self.runs.runs,
                    &mut self.runs.newer_next,
                    runs,
                    cap,
                );
                self.runs.older_next = next;
            }
            RunPageKind::Newer => {
                views::runs::window_append_newer(
                    &mut self.runs.runs,
                    &mut self.runs.older_next,
                    runs,
                    cap,
                );
                self.runs.newer_next = next;
                if self.runs.selected.is_none() {
                    self.runs.scroll_to_bottom = true;
                }
            }
        }

        if !self.runs.pending_feed.is_empty() || !self.runs.pending_dropped.is_empty() {
            let mut merged = std::mem::take(&mut self.runs.runs);
            merged.extend(std::mem::take(&mut self.runs.pending_feed));
            self.runs.runs = views::runs::sorted_runs(merged);
            if !self.runs.pending_dropped.is_empty() {
                let dropped = std::mem::take(&mut self.runs.pending_dropped);
                self.runs.runs.retain(|run| !dropped.contains(&run.id));
            }
            views::runs::window_append_newer(
                &mut self.runs.runs,
                &mut self.runs.older_next,
                Vec::new(),
                cap,
            );
        }

        self.runs.selected_index = self.runs.selected.as_ref().and_then(|(task, run)| {
            self.runs
                .runs
                .iter()
                .position(|candidate| candidate.task_id == *task && candidate.id == *run)
        });
        if self.runs.selected.is_some() && self.runs.selected_index.is_none() {
            views::runs::clear_run_selection(self);
        }
        self.runs.error = None;
    }

    pub(crate) fn select_run(&mut self, task_id: &str, run_id: Uuid) {
        self.runs.selected = Some((task_id.to_string(), run_id));
        self.runs.selected_running = None;
        self.runs.selected_index = self
            .runs
            .runs
            .iter()
            .position(|run| run.task_id == task_id && run.id == run_id);
        self.runs.detail = None;
        self.runs.detail_loading = true;
        self.runs.detail_error = None;
        if !self.rpc(
            RequestTag::TaskRunGet {
                task_id: task_id.to_string(),
                run_id,
            },
            Method::TasksGetRun,
            json!({ "taskId": task_id, "runId": run_id }),
        ) {
            self.runs.detail_loading = false;
            self.runs.detail_error = Some("The gateway is not connected.".to_string());
        }
    }

    /// Opens a child or parent run from a run-detail link. Running runs are
    /// selected directly; completed runs are fetched through the Runs view.
    pub(crate) fn open_run(&mut self, task_id: &str, run_id: Uuid) {
        self.tasks.history = None;
        self.tab = Tab::Tasks;
        self.tasks_tab = TasksTab::Runs;
        if self.runs.running.iter().any(|run| run.id == run_id) {
            self.runs.selected = None;
            self.runs.selected_running = Some(run_id);
            self.runs.selected_index = None;
            self.runs.detail = None;
            self.runs.detail_loading = false;
            self.runs.detail_error = None;
            return;
        }
        self.select_run(task_id, run_id);
    }

    pub(crate) fn open_task_history(&mut self, task_id: &str) {
        let (name, triggers) = self
            .tasks
            .tasks
            .iter()
            .find(|info| info.task.id == task_id)
            .map(|info| {
                (
                    info.task.name.clone(),
                    info.task
                        .triggers
                        .iter()
                        .map(|trigger| (trigger.id().to_string(), trigger.kind()))
                        .collect(),
                )
            })
            .unwrap_or_else(|| (task_id.to_string(), Vec::new()));
        let mut history =
            views::task_history::TaskHistoryUi::new(task_id.to_string(), name, triggers);
        views::task_history::request_page(self, &mut history, TaskHistoryPageKind::Refresh);
        self.tasks.history = Some(history);
    }

    pub(crate) fn request_tab(&mut self, tab: Tab) {
        if tab == self.tab {
            return;
        }
        if self.tab == Tab::Configuration {
            let dirty = match (&self.config, self.config_ui.draft.as_mut()) {
                (Some(config), Some(draft)) => draft.differs_from(config),
                _ => false,
            };
            self.config_ui.dirty = dirty;
            if dirty {
                self.pending_tab = Some(tab);
                self.dialog = Some(Dialog::ConfigDirty);
                return;
            }
        }
        if self.tab == Tab::Tasks && tab != Tab::Tasks {
            if self.tasks_tab == TasksTab::Tasks && self.tasks.editor_dirty() {
                if let Some(editor) = self.tasks.editor.as_mut() {
                    editor.error = Some(
                        "Save or discard the task changes before leaving the editor.".to_string(),
                    );
                }
                return;
            }
            if self.tasks_tab == TasksTab::Schedules
                && self
                    .schedules
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.is_dirty())
            {
                if let Some(editor) = self.schedules.editor.as_mut() {
                    editor.error = Some(
                        "Save or discard the schedule changes before leaving the editor."
                            .to_string(),
                    );
                }
                return;
            }
        }
        if self.tab == Tab::States
            && tab != Tab::States
            && self
                .states
                .editor
                .as_ref()
                .is_some_and(|editor| editor.is_dirty())
        {
            if let Some(editor) = self.states.editor.as_mut() {
                editor.error = Some(
                    "Save or discard the state changes before leaving the editor.".to_string(),
                );
            }
            return;
        }
        if self.tab == Tab::Messages && tab != Tab::Messages {
            self.messages.list_keyboard = false;
        }
        self.tab = tab;
    }

    pub(crate) fn ensure_protocol_params(&mut self, protocol: ProtocolId, transport: TransportId) {
        let key = (protocol, transport);
        if self.protocol_params.contains_key(&key) || self.protocol_params_errors.contains_key(&key)
        {
            return;
        }
        match self.catalog_params.get(&key) {
            Some(params) => {
                self.protocol_params.insert(key, params.clone());
            }
            None => {
                self.protocol_params_errors.insert(
                    key,
                    "No parameter definitions are available for this protocol and transport."
                        .to_string(),
                );
            }
        }
    }

    pub(crate) fn refresh_server(&mut self) {
        self.rpc(RequestTag::ServerInfo, Method::ServerInfo, json!({}));
        self.rpc(
            RequestTag::ProtocolCatalog,
            Method::ProtocolsCatalog,
            json!({}),
        );
    }

    pub(crate) fn refresh_messages(&mut self) {
        self.messages.notice = None;
        self.request_message_page(MessagePageKind::Refresh);
    }

    pub(crate) fn message_search_text_changed(&mut self) {
        self.messages.search_error = None;
        self.messages.notice = None;
        self.messages.invalidate_search();
    }

    pub(crate) fn message_search_mode_changed(&mut self) {
        self.messages.search_error = None;
        self.messages.invalidate_search();
    }

    /// Invalidates the local list and loads its first filtered page.
    fn reload_message_list(&mut self) {
        self.messages.list_generation = self.messages.list_generation.wrapping_add(1);
        self.messages.messages.clear();
        self.messages.total = 0;
        self.messages.window_loading = false;
        self.messages.window_offset = 0;
        self.messages.loading = true;
        self.messages.error = None;
        self.messages.notice = None;
        self.messages.clear_selection();
        self.messages.invalidate_search();
        let in_flight = std::mem::take(&mut self.messages.batch_in_flight);
        let in_flight_state = std::mem::take(&mut self.messages.batch_in_flight_state_ids);
        for id in in_flight {
            let kind = if in_flight_state.contains(&id) {
                PendingNotification::StateChanged
            } else {
                PendingNotification::New
            };
            self.messages
                .pending_notifications
                .entry(id)
                .or_insert(kind);
        }
        self.messages.notification_due_at = (!self.messages.pending_notifications.is_empty())
            .then(|| Instant::now() + Duration::from_millis(200));
        self.request_message_page(MessagePageKind::Refresh);
    }

    #[allow(clippy::too_many_arguments)]
    fn message_list_params(
        &self,
        filters: &MessageFilters,
        payload: Option<&PayloadExpr>,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
        limit: u32,
        ids: &[Uuid],
        offset: u64,
    ) -> Result<Value, String> {
        let mut params = self.message_filter_params(filters, payload, from, until, order);
        params.insert("limit".to_string(), json!(limit));
        params.insert("offset".to_string(), json!(offset));
        if !ids.is_empty() {
            params.insert("ids".to_string(), json!(ids));
        }
        Ok(Value::Object(params))
    }

    fn message_find_params(
        &self,
        filters: &MessageFilters,
        payload: Option<&PayloadExpr>,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
    ) -> Result<Value, String> {
        Ok(Value::Object(self.message_filter_params(
            filters, payload, from, until, order,
        )))
    }

    fn message_filter_params(
        &self,
        filters: &MessageFilters,
        payload: Option<&PayloadExpr>,
        from: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        order: MessageOrder,
    ) -> serde_json::Map<String, Value> {
        let mut params = serde_json::Map::new();
        if let Some(from) = from {
            params.insert("from".to_string(), json!(from));
        }
        if let Some(until) = until {
            params.insert("until".to_string(), json!(until));
        }
        params.insert("order".to_string(), json!(order));
        if !filters.states.is_empty() {
            params.insert("states".to_string(), json!(filters.states));
        }
        if !filters.directions.is_empty() {
            params.insert("directions".to_string(), json!(filters.directions));
        }
        if !filters.protocols.is_empty() {
            params.insert("protocols".to_string(), json!(filters.protocols));
        }
        if !filters.transports.is_empty() {
            params.insert("transports".to_string(), json!(filters.transports));
        }
        if !filters.services.is_empty() {
            params.insert("services".to_string(), json!(filters.services));
        }
        if let Some(payload) = payload {
            params.insert("payload".to_string(), json!(payload));
        }
        params
    }

    fn request_message_page(&mut self, kind: MessagePageKind) {
        if kind == MessagePageKind::Refresh {
            self.messages.list_generation = self.messages.list_generation.wrapping_add(1);
            self.messages.loading = true;
            self.messages.window_loading = false;
            // A reload replaces the window and must not resolve an old jump.
            self.messages.cursor_row = None;
            if !self.messages.batch_in_flight.is_empty() {
                let ids = std::mem::take(&mut self.messages.batch_in_flight);
                let state_ids = std::mem::take(&mut self.messages.batch_in_flight_state_ids);
                self.requeue_batch_parts(ids, state_ids);
            }
        }
        let generation = self.messages.list_generation;
        let (order, offset) = match kind {
            MessagePageKind::Refresh => {
                self.messages.scroll_to_bottom = self.messages.selected.is_none();
                self.messages.scroll_to_top = false;
                (MessageOrder::NewestFirst, 0)
            }
            MessagePageKind::Window(offset) => {
                if self.messages.window_loading {
                    return;
                }
                self.messages.window_loading = true;
                (MessageOrder::OldestFirst, offset)
            }
        };
        let payload = match self.messages.filters.payload_expr() {
            Ok(payload) => payload,
            Err(error) => {
                self.messages.loading = false;
                self.messages.window_loading = false;
                self.messages.error = Some(error);
                return;
            }
        };
        let params = match self.message_list_params(
            &self.messages.filters,
            payload.as_ref(),
            None,
            None,
            order,
            MESSAGE_WINDOW_ROWS,
            &[],
            offset,
        ) {
            Ok(params) => params,
            Err(error) => {
                self.messages.loading = false;
                self.messages.window_loading = false;
                self.messages.error = Some(error);
                return;
            }
        };
        if !self.rpc(
            RequestTag::MessagesPage { generation, kind },
            Method::MessagesList,
            params,
        ) {
            self.messages.loading = false;
            self.messages.window_loading = false;
            self.messages.error = Some("not connected to the gateway".to_string());
        }
    }

    /// Loads a window centered on `row`.
    fn request_message_window(&mut self, row: u64) {
        if self.messages.loading || self.messages.window_loading {
            return;
        }
        let total = self.messages.total;
        if total == 0 {
            return;
        }
        let page = u64::from(MESSAGE_WINDOW_ROWS);
        let half = page / 2;
        let max_offset = total.saturating_sub(page);
        let offset = row.saturating_sub(half).min(max_offset);
        self.request_message_page(MessagePageKind::Window(offset));
    }

    fn apply_message_page(&mut self, kind: MessagePageKind, result: MessagesListResult) {
        let total = result.total;
        let store_total = result.store_total;
        let messages = model::messages_from_rows(result.messages, &result.services);
        match kind {
            MessagePageKind::Refresh => {
                let selected = self.messages.selected;
                let offset = total.saturating_sub(messages.len() as u64);
                self.messages
                    .replace_window(offset, messages, total, store_total);
                if selected.is_some_and(|id| self.messages.message_by_id(id).is_some()) {
                    self.messages.selected = selected;
                    self.messages.selected_message =
                        selected.and_then(|id| self.messages.message_by_id(id).cloned());
                    self.messages.sync_cursor_to_selection();
                    self.messages.scroll_to_selected = true;
                } else {
                    self.messages.clear_selection();
                    self.messages.scroll_to_bottom = true;
                }
                self.messages.at_bottom = true;
            }
            MessagePageKind::Window(offset) => {
                self.messages
                    .replace_window(offset, messages, total, store_total);
            }
        }
        self.messages.error = None;
    }

    pub(crate) fn apply_filters(&mut self) {
        self.messages.draft.error = None;
        let filters = match self.messages.draft.to_filters() {
            Ok(filters) => filters,
            Err(error) => {
                self.messages.draft.error = Some(error);
                return;
            }
        };
        self.messages.filters = filters;
        self.reload_message_list();
    }

    pub(crate) fn clear_filters(&mut self) {
        self.messages.filters = MessageFilters::default();
        self.messages.draft = FilterDraft::default();
        self.reload_message_list();
    }

    /// Applies a metadata-chip edit without touching the payload conditions.
    pub(crate) fn filters_changed(&mut self) {
        self.messages.draft = FilterDraft::from_filters(&self.messages.filters);
        self.reload_message_list();
    }

    pub(crate) fn apply_search_options(&mut self) {
        self.messages.options_draft.error = None;
        let options = match self.messages.options_draft.to_filters() {
            Ok(options) => options,
            Err(error) => {
                self.messages.options_draft.error = Some(error);
                return;
            }
        };
        self.messages.options = options;
        self.messages.options_draft = FilterDraft::from_filters(&self.messages.options);
        self.messages.invalidate_search();
    }

    pub(crate) fn clear_search_options(&mut self) {
        self.messages.options = MessageFilters::default();
        self.messages.options_draft = FilterDraft::default();
        self.messages.invalidate_search();
    }

    pub(crate) fn search_for_payload(&mut self, payload: Vec<u8>) {
        self.messages.search = hodeco_codec::hex::spaced_hex(&payload);
        self.messages.search_mode = model::PayloadMode::Binary;
        self.messages.search_error = None;
        self.messages.invalidate_search();
        self.tab = Tab::Messages;
        self.find_message(SearchDirection::Next);
    }

    pub(crate) fn find_message(&mut self, direction: SearchDirection) {
        self.messages.search_error = None;
        let query = match self.text_search_expression() {
            Ok(query) => query,
            Err(error) => {
                self.messages.search_error = Some(error);
                self.messages.searching = false;
                return;
            }
        };
        let options = match self.messages.options.payload_expr() {
            Ok(options) => options,
            Err(error) => {
                self.messages.search_error = Some(error);
                self.messages.searching = false;
                return;
            }
        };
        if query.is_none() && self.messages.options.is_empty() {
            self.messages.search_status =
                Some("Enter search text or set search options.".to_string());
            self.messages.searching = false;
            return;
        }
        let filters = match combined_search_filters(
            &self.messages.filters,
            &self.messages.options,
            &self.services,
        ) {
            Ok(filters) => filters,
            Err(conflict) => {
                self.messages.searching = false;
                self.messages.search_status = Some(conflict);
                return;
            }
        };
        let filter_payload = match filters.payload_expr() {
            Ok(payload) => payload,
            Err(error) => {
                self.messages.search_error = Some(error);
                self.messages.searching = false;
                return;
            }
        };
        let combined_payload = model::and_payloads(
            [filter_payload, options, query]
                .into_iter()
                .flatten()
                .collect(),
        );
        if let Some(payload) = &combined_payload
            && let Err(error) = payload.validate()
        {
            self.messages.search_error = Some(format!("search predicate: {error}"));
            self.messages.searching = false;
            return;
        }
        let (from, until, order) = match (self.messages.selected_message(), direction) {
            (Some(message), SearchDirection::Next) => (
                message
                    .time
                    .checked_add_signed(chrono::TimeDelta::nanoseconds(1)),
                None,
                MessageOrder::OldestFirst,
            ),
            (Some(message), SearchDirection::Previous) => {
                (None, Some(message.time), MessageOrder::NewestFirst)
            }
            (None, SearchDirection::Next) => (None, None, MessageOrder::OldestFirst),
            (None, SearchDirection::Previous) => (None, None, MessageOrder::NewestFirst),
        };
        self.messages.search_from_selection = self.messages.selected_message().is_some();
        self.messages.search_direction = direction;
        self.messages.search_generation = self.messages.search_generation.wrapping_add(1);
        let generation = self.messages.search_generation;
        self.messages.searching = true;
        self.messages.search_status = None;
        let params =
            match self.message_find_params(&filters, combined_payload.as_ref(), from, until, order)
            {
                Ok(params) => params,
                Err(error) => {
                    self.messages.searching = false;
                    self.messages.search_error = Some(error);
                    return;
                }
            };
        if !self.rpc(
            RequestTag::MessageFind { generation },
            Method::MessagesFind,
            params,
        ) {
            self.messages.searching = false;
            self.messages.search_error = Some("not connected to the gateway".to_string());
        }
    }

    fn text_search_expression(&self) -> Result<Option<PayloadExpr>, String> {
        let query = self.messages.search.trim();
        if query.is_empty() {
            return Ok(None);
        }
        let bytes = self
            .messages
            .search_mode
            .encode(query)
            .map_err(|error| error.to_string())?;
        if bytes.is_empty() {
            return Ok(None);
        }
        Ok(Some(PayloadExpr::anywhere(bytes)))
    }

    fn apply_search_result(&mut self, result: MessagesFindResult) {
        let Some(hit) = result.message else {
            self.messages.searching = false;
            self.messages.search_status = Some(no_match_message(
                self.messages.search_from_selection,
                self.messages.search_direction,
            ));
            return;
        };
        self.messages.selected = Some(hit.id);
        self.messages.selected_message = Some(hit.clone());
        self.messages.scroll_to_selected = true;
        if self.messages.message_by_id(hit.id).is_some() {
            self.messages.searching = false;
            self.messages.search_status = None;
            self.messages.upsert_messages(&[hit]);
        } else {
            // `messages.find` reports the index among the search predicates,
            // not among the current list filters. Drop any stale cursor so the
            // first visible row is not selected before the anchor arrives.
            self.messages.cursor_row = None;
            self.request_message_anchor(hit);
        }
    }

    fn request_message_anchor(&mut self, hit: Message) {
        self.messages.list_generation = self.messages.list_generation.wrapping_add(1);
        self.messages.loading = true;
        self.messages.window_loading = false;
        let payload = match self.messages.filters.payload_expr() {
            Ok(payload) => payload,
            Err(error) => {
                self.messages.loading = false;
                self.messages.searching = false;
                self.messages.search_status = Some(error);
                return;
            }
        };
        let until = hit
            .time
            .checked_add_signed(chrono::TimeDelta::nanoseconds(1))
            .unwrap_or(hit.time);
        let params = match self.message_list_params(
            &self.messages.filters,
            payload.as_ref(),
            None,
            Some(until),
            MessageOrder::NewestFirst,
            MESSAGE_WINDOW_ROWS,
            &[],
            0,
        ) {
            Ok(params) => params,
            Err(error) => {
                self.messages.loading = false;
                self.messages.searching = false;
                self.messages.search_status = Some(error);
                return;
            }
        };
        let generation = self.messages.list_generation;
        if !self.rpc(
            RequestTag::MessageAnchor {
                list_generation: generation,
                search_generation: self.messages.search_generation,
                hit: hit.id,
            },
            Method::MessagesList,
            params,
        ) {
            self.messages.loading = false;
            self.messages.searching = false;
            self.messages.search_status = Some("not connected to the gateway".to_string());
        }
    }

    fn apply_message_anchor(&mut self, hit: Uuid, result: MessagesListResult) {
        let messages = model::messages_from_rows(result.messages, &result.services);
        if !messages.iter().any(|message| message.id == hit) {
            self.messages.loading = false;
            self.messages.searching = false;
            self.messages.search_status = None;
            self.messages.clear_selection();
            self.messages.notice = Some(MessageNotice {
                tone: Tone::Warning,
                title: "Message not found".to_string(),
                detail: Some("It may have been trimmed from message history.".to_string()),
            });
            return;
        }
        // The anchor request is newest-first and ends at the hit, so its
        // bounded total gives the absolute offset of this window. Keep the
        // full filtered total; the anchor must not truncate the list.
        let bounded_total = result.total;
        let offset = bounded_total.saturating_sub(messages.len() as u64);
        let total = self
            .messages
            .total
            .max(bounded_total)
            .max(offset.saturating_add(messages.len() as u64));
        self.messages
            .replace_window(offset, messages, total, result.store_total);
        self.messages.selected = Some(hit);
        let selected_message = self.messages.message_by_id(hit).cloned();
        self.messages.selected_message = selected_message;
        self.messages.sync_cursor_to_selection();
        self.messages.scroll_to_selected = true;
        self.messages.searching = false;
        self.messages.search_status = None;
    }

    fn queue_message_notification(&mut self, id: Uuid, kind: PendingNotification, now: Instant) {
        self.messages
            .pending_notifications
            .entry(id)
            .and_modify(|existing| {
                if kind == PendingNotification::StateChanged {
                    *existing = PendingNotification::StateChanged;
                }
            })
            .or_insert(kind);
        let due = now + Duration::from_millis(100);
        self.messages.notification_due_at = Some(
            self.messages
                .notification_due_at
                .map_or(due, |current| current.min(due)),
        );
    }

    fn flush_notification_batch(&mut self, now: Instant) {
        if self.messages.loading || !self.messages.batch_in_flight.is_empty() {
            return;
        }
        let Some(due) = self.messages.notification_due_at else {
            return;
        };
        if now < due {
            return;
        }
        let mut ids = Vec::new();
        let mut state_ids = HashSet::new();
        let pending = std::mem::take(&mut self.messages.pending_notifications);
        for (id, kind) in pending {
            if ids.len() >= MESSAGE_NOTIFICATION_BATCH as usize {
                self.messages.pending_notifications.insert(id, kind);
                continue;
            }
            if kind == PendingNotification::StateChanged {
                state_ids.insert(id);
            }
            ids.push(id);
        }
        if ids.is_empty() {
            self.messages.notification_due_at = None;
            return;
        }
        self.messages.batch_in_flight = ids.clone();
        self.messages.batch_in_flight_state_ids = state_ids;
        self.messages.notification_due_at = None;
        let payload = match self.messages.filters.payload_expr() {
            Ok(payload) => payload,
            Err(error) => {
                self.messages.error = Some(error);
                self.requeue_batch(ids);
                return;
            }
        };
        let params = match self.message_list_params(
            &self.messages.filters,
            payload.as_ref(),
            None,
            None,
            MessageOrder::OldestFirst,
            MESSAGE_NOTIFICATION_BATCH,
            &ids,
            0,
        ) {
            Ok(params) => params,
            Err(error) => {
                self.messages.error = Some(error);
                self.requeue_batch(ids);
                return;
            }
        };
        let generation = self.messages.list_generation;
        if !self.rpc(
            RequestTag::MessageBatch { generation },
            Method::MessagesList,
            params,
        ) {
            self.requeue_batch(ids);
        }
    }

    fn requeue_batch(&mut self, ids: Vec<Uuid>) {
        let state_ids = self.messages.batch_in_flight_state_ids.clone();
        self.requeue_batch_parts(ids, state_ids);
    }

    fn requeue_batch_parts(&mut self, ids: Vec<Uuid>, state_ids: HashSet<Uuid>) {
        for id in ids {
            let kind = if state_ids.contains(&id) {
                PendingNotification::StateChanged
            } else {
                PendingNotification::New
            };
            self.messages
                .pending_notifications
                .entry(id)
                .and_modify(|existing| {
                    if kind == PendingNotification::StateChanged {
                        *existing = kind;
                    }
                })
                .or_insert(kind);
        }
        self.messages.batch_in_flight.clear();
        self.messages.batch_in_flight_state_ids.clear();
        self.messages.notification_due_at = Some(Instant::now() + Duration::from_millis(200));
    }

    fn apply_notification_batch(&mut self, result: MessagesListResult) {
        let messages = model::messages_from_rows(result.messages, &result.services);
        let returned: HashSet<Uuid> = messages.iter().map(|message| message.id).collect();
        let was_at_bottom = self.messages.at_bottom;
        let missing: Vec<Uuid> = self
            .messages
            .batch_in_flight_state_ids
            .iter()
            .copied()
            .filter(|id| !returned.contains(id))
            .collect();
        if !missing.is_empty() {
            self.messages.remove_ids(&missing);
        }
        if was_at_bottom {
            let pin_to_bottom = self.messages.selected.is_none();
            self.messages.upsert_messages(&messages);
            let window = MESSAGE_WINDOW_ROWS as usize;
            if self.messages.messages.len() > window {
                let excess = self.messages.messages.len() - window;
                self.messages.messages.drain(0..excess);
            }
            self.messages.window_offset = result
                .total
                .saturating_sub(self.messages.messages.len() as u64);
            if pin_to_bottom {
                self.messages.scroll_to_bottom = true;
            }
        } else {
            // New rows are outside the loaded window; keep the window
            // contiguous and let the total grow. State updates can change a
            // row's final timestamp, so update and reorder only rows that are
            // already loaded.
            self.messages.update_existing_messages(&messages);
        }
        // Never let a notification batch report a total smaller than the rows
        // already loaded in the window. Older gateways counted only the batch
        // IDs, which collapsed the virtualized list to one row.
        self.messages.total = result.total.max(
            self.messages
                .window_offset
                .saturating_add(self.messages.messages.len() as u64),
        );
        self.messages.store_total = result.store_total;
        self.messages.batch_in_flight.clear();
        self.messages.batch_in_flight_state_ids.clear();
        if self.messages.selected.is_some() {
            self.messages.sync_cursor_to_selection();
        }
        if !was_at_bottom && !missing.is_empty() {
            self.messages.window_loading = false;
            let row = self.messages.window_offset;
            self.request_message_window(row);
        }
        if !self.messages.pending_notifications.is_empty() {
            self.messages.notification_due_at = Some(Instant::now());
        }
    }

    pub(crate) fn poll_message_requests(&mut self, now: Instant) {
        self.flush_notification_batch(now);
    }
    pub(crate) fn send_service_payload(
        &mut self,
        service: &ServiceRef,
        payload: Vec<u8>,
        ttl: Option<HumanDuration>,
    ) {
        let mut params = json!({
            "service": service,
            "payload": Base64Bytes::from(payload),
        });
        if let Some(ttl) = ttl {
            params["ttl"] = json!(ttl.as_std().as_millis() as u64);
        }
        self.rpc(RequestTag::ServiceSend, Method::ServicesSend, params);
    }

    pub(crate) fn send_console_request(&mut self) {
        let method_name = self.console.method.trim().to_string();
        let method = match method_name.parse::<Method>() {
            Ok(method) => method,
            Err(error) => {
                self.console.error = Some(error.message.clone());
                return;
            }
        };
        let params: Value = match parse_console_params(&self.console.params) {
            Ok(params) => params,
            Err(error) => {
                self.console.error = Some(error);
                return;
            }
        };
        let id = self.console.next_id;
        self.console.next_id += 1;
        self.console.entries.push(ConsoleEntry {
            id,
            time: Utc::now(),
            method: method_name,
            params: self.console.params.clone(),
            outcome: ConsoleOutcome::Pending,
        });
        self.console.pending = true;
        self.console.expand_id = Some(id);
        self.console.error = None;
        if !self.rpc(RequestTag::RawConsole, method, params) {
            self.console.pending = false;
            self.finish_console(ConsoleOutcome::LocalError("not connected".to_string()));
        }
    }

    fn finish_console(&mut self, outcome: ConsoleOutcome) {
        if let Some(entry) = self
            .console
            .entries
            .iter_mut()
            .rev()
            .find(|entry| matches!(entry.outcome, ConsoleOutcome::Pending))
        {
            entry.outcome = outcome;
        }
    }

    pub(crate) fn start_discovery(&mut self) {
        if self.discovery.protocol == 0 || self.discovery.transport == 0 {
            self.discovery.error =
                Some("select a protocol and transport before starting discovery".to_string());
            return;
        }
        let params = match self.discovery.editor.as_mut() {
            Some(editor) => match editor.collect() {
                Ok(params) => params,
                Err(errors) => {
                    self.discovery.error = Some(errors.join("; "));
                    return;
                }
            },
            None => ParamValues::new(),
        };
        self.discovery.starting = true;
        self.discovery.error = None;
        self.discovery.viewing = None;
        let params = json!({
            "protocol": self.discovery.protocol,
            "transport": self.discovery.transport,
            "params": params,
        });
        if !self.rpc(RequestTag::DiscoveryStart, Method::DiscoveryStart, params) {
            self.discovery.starting = false;
        }
    }

    pub(crate) fn cancel_discovery(&mut self) {
        let Some(discovery) = &self.discovery.current else {
            return;
        };
        if discovery.state != DiscoveryState::Running {
            return;
        }
        let id = discovery.id;
        self.rpc(
            RequestTag::DiscoveryCancel,
            Method::DiscoveryCancel,
            json!({"id": id}),
        );
    }

    pub(crate) fn add_service(
        &mut self,
        dialog: &AddServiceDialog,
        service_params: ParamValues,
    ) -> bool {
        let alias = dialog.alias.trim();
        let mut params = json!({
            "protocol": dialog.protocol,
            "transport": dialog.transport,
            "entry": dialog.entry.trim(),
        });
        if !alias.is_empty() {
            params["alias"] = json!(alias);
        }
        if !service_params.is_empty() {
            params["params"] = json!(service_params);
        }
        self.rpc(RequestTag::ServiceAdd, Method::ServicesAdd, params)
    }

    pub(crate) fn save_alias(&mut self, dialog: &EditAliasDialog) -> bool {
        let alias = dialog.alias.trim();
        let alias = (!alias.is_empty()).then_some(alias);
        self.rpc(
            RequestTag::ServiceAlias,
            Method::ServicesAlias,
            json!({"service": dialog.service, "alias": alias}),
        )
    }

    pub(crate) fn restart_server(&mut self) {
        if self.rpc(RequestTag::RawConsole, Method::SystemRestart, json!({})) {
            self.restarting = true;
            self.toast(
                Tone::Info,
                "Restart requested; waiting for the gateway to return.",
            );
        }
    }

    pub(crate) fn connect(&mut self, endpoint: &str, demo: bool) -> Result<(), String> {
        let endpoint = if demo {
            endpoint.trim().to_string()
        } else {
            endpoint::normalize(endpoint).map_err(|error| error.to_string())?
        };
        self.reset_data();
        self.gateway.reconnect(endpoint, demo, Instant::now());
        self.dialog = None;
        self.toast(
            Tone::Info,
            if demo {
                "Starting demo mode with fixture data."
            } else {
                "Connecting to the gateway."
            },
        );
        Ok(())
    }

    fn reset_data(&mut self) {
        // Everything below belongs to the current gateway endpoint. Keeping any
        // of it while switching endpoints can leak stale catalogs, editors, or
        // selected records into the new connection.
        self.server = None;
        self.protocols.clear();
        self.transports.clear();
        self.services.clear();
        self.config = None;
        self.config_ui = views::config_ui::ConfigUi::default();
        self.messages = MessagesUi::default();
        self.discovery = DiscoveryUi::default();
        self.tasks = views::tasks::TasksUi::default();
        self.schedules = views::schedules::SchedulesUi::default();
        self.commands = views::commands::CommandsUi::default();
        self.runs = views::runs::RunsUi::default();
        self.states = views::states::StatesUi::default();
        self.console = ConsoleUi::default();
        self.protocol_params.clear();
        self.protocol_params_errors.clear();
        self.catalog_params.clear();
        self.pending_tab = None;
        self.toasts.clear();
        self.last_error = None;
        self.last_loaded = None;
        self.protocol_mismatch = false;
        self.stale = false;
        self.restarting = false;
        self.discovery_poll_at = None;
        self.latest_poll_at = None;
    }

    fn upsert_discovery(&mut self, discovery: DiscoveryInfo) {
        if let Some(existing) = self
            .discovery
            .history
            .iter_mut()
            .find(|existing| existing.info.id == discovery.id)
        {
            existing.info = discovery.clone();
            existing.seen_at = Utc::now();
        } else {
            self.discovery.history.push(DiscoveryHistoryEntry {
                info: discovery.clone(),
                seen_at: Utc::now(),
            });
            if self.discovery.history.len() > 20 {
                self.discovery.history.remove(0);
            }
        }
        self.discovery.current = Some(discovery.clone());
        let running = discovery.state == DiscoveryState::Running;
        self.discovery.starting = running;
        self.discovery_poll_at = running.then(|| Instant::now() + Duration::from_secs(1));
        if running {
            self.discovery.error = None;
        }
    }

    fn ensure_selection_defaults(&mut self) {
        if !self
            .protocols
            .iter()
            .any(|protocol| protocol.id == self.discovery.protocol)
        {
            self.discovery.protocol = self
                .protocols
                .first()
                .map(|protocol| protocol.id)
                .unwrap_or_default();
        }
        let supported =
            model::supported_transports(&self.protocols, self.discovery.protocol, &self.transports);
        if !supported
            .iter()
            .any(|transport| transport.id == self.discovery.transport)
        {
            self.discovery.transport = supported
                .first()
                .map(|transport| transport.id)
                .unwrap_or_default();
        }
    }

    // -- browser tab visibility --------------------------------------------

    fn check_visibility(&mut self, now: Instant) {
        let generation = crate::visibility::visible_generation();
        if generation == self.visibility_generation {
            return;
        }
        self.visibility_generation = generation;
        self.resume_from_visibility(now);
    }

    /// Background tabs can lose their socket without delivering a close event.
    /// Replace it immediately and clear volatile state so the normal bootstrap
    /// plus a full refresh cannot silently miss notifications.
    fn resume_from_visibility(&mut self, now: Instant) {
        if self.gateway.is_demo() {
            return;
        }
        self.gateway.reconnect_now(now);
        self.reset_after_disconnect(
            "the browser tab became active again".to_string(),
            Vec::new(),
        );
    }

    fn reset_after_disconnect(&mut self, reason: String, unknown_mutations: Vec<RequestTag>) {
        self.last_error = Some(reason);
        self.stale = self.last_loaded.is_some();
        self.messages.reset();
        self.messages.loading = false;
        self.tasks.tasks.clear();
        self.tasks.loading = false;
        self.tasks.error = None;
        self.tasks.selected = None;
        self.tasks.history = None;
        self.schedules.schedules.clear();
        self.schedules.loading = false;
        self.schedules.error = None;
        self.schedules.selected = None;
        self.commands.commands.clear();
        self.commands.loading = false;
        self.commands.error = None;
        self.commands.selected = None;
        self.runs.runs.clear();
        self.runs.running.clear();
        self.runs.loading = false;
        self.runs.loading_older = false;
        self.runs.loading_newer = false;
        self.runs.older_next = None;
        self.runs.newer_next = None;
        self.runs.at_bottom = true;
        self.runs.scroll_to_bottom = false;
        self.runs.scroll_anchor = None;
        self.runs.detail = None;
        self.runs.selected = None;
        self.runs.selected_running = None;
        self.runs.selected_index = None;
        self.runs.cancelling.clear();
        self.runs.pending_new = 0;
        self.runs.pending_feed.clear();
        self.runs.pending_dropped.clear();
        if let Some(Dialog::Message(dialog)) = &mut self.dialog
            && dialog.loading
        {
            dialog.loading = false;
            dialog.error = Some("connection lost before the message was loaded".to_string());
        }
        self.discovery_poll_at = None;
        self.console.pending = false;
        self.protocol_params_errors.clear();
        self.config_ui.saving = false;
        self.finish_console(ConsoleOutcome::Timeout);
        if !unknown_mutations.is_empty() {
            let labels: Vec<String> = unknown_mutations.iter().map(tag_label).collect();
            self.toast(
                Tone::Warning,
                format!(
                    "Connection lost while waiting for {}. The outcome is unknown; data will be reloaded after reconnect.",
                    labels.join(", ")
                ),
            );
        }
    }

    // -- event reduction ---------------------------------------------------

    fn reduce(&mut self, event: GatewayEvent, now: Instant) {
        match event {
            GatewayEvent::Connected => {
                self.messages.reset();
            }
            GatewayEvent::Synced => {
                self.last_loaded = Some(Utc::now());
                self.stale = false;
                if self.restarting {
                    self.restarting = false;
                    self.config_ui.restart_required.clear();
                    self.config_ui.saved = false;
                    self.toast(Tone::Success, "The gateway is back online.");
                }
                self.request_message_page(MessagePageKind::Refresh);
                self.refresh_runs();
                if self.states_tab == StatesTab::Latest {
                    self.refresh_states_latest();
                }
                self.refresh_states_log();
                if self
                    .discovery
                    .current
                    .as_ref()
                    .is_some_and(|discovery| discovery.state == DiscoveryState::Running)
                {
                    self.discovery_poll_at = Some(now);
                    self.rpc(RequestTag::DiscoveryGet, Method::DiscoveryGet, json!({}));
                }
                self.ensure_selection_defaults();
            }
            GatewayEvent::Disconnected {
                reason,
                unknown_mutations,
            } => self.reset_after_disconnect(reason, unknown_mutations),
            GatewayEvent::Response { tag, result } => self.handle_response(tag, result),
            GatewayEvent::ErrorResponse { tag, error } => self.handle_error(tag, error),
            GatewayEvent::Timeout { tag } => self.handle_timeout(tag),
            GatewayEvent::Notification(notification) => self.handle_notification(notification),
            GatewayEvent::BadMessage(text) => {
                log::warn!("{text}");
                self.toast(Tone::Warning, text);
            }
        }
    }

    fn handle_response(&mut self, tag: RequestTag, result: Value) {
        match tag {
            RequestTag::Subscribe => {}
            RequestTag::ServerInfo => match parse_result::<ServerInfoResult>(result) {
                Ok(server) => {
                    self.protocol_mismatch = server.api_version != EXPECTED_API_VERSION;
                    self.server = Some(server);
                }
                Err(error) => self.toast(Tone::Error, error),
            },
            RequestTag::ProtocolCatalog => match parse_result::<ProtocolsCatalogResult>(result) {
                Ok(catalog) => {
                    let (protocols, transports, params) = model::catalog_to_infos(catalog);
                    self.protocols = protocols;
                    self.transports = transports;
                    self.catalog_params = params;
                    self.protocol_params.clear();
                    self.protocol_params_errors.clear();
                    self.ensure_selection_defaults();
                }
                Err(error) => self.toast(Tone::Error, error),
            },
            RequestTag::Config => match parse_result::<Config>(result) {
                Ok(config) => {
                    if !self.config_ui.dirty {
                        self.config_ui.load(&config);
                    }
                    self.config = Some(config);
                }
                Err(error) => self.toast(Tone::Error, error),
            },
            RequestTag::ConfigUpdate => match parse_result::<ConfigUpdateResult>(result) {
                Ok(update) => {
                    let saved = self.config_ui.build().ok();
                    if let Some(config) = &saved {
                        self.config = Some(config.clone());
                        self.config_ui.apply_saved(config, update.restart_required);
                    } else {
                        self.config_ui.saving = false;
                        self.refresh_config();
                    }
                    if matches!(&self.dialog, Some(Dialog::ConfigDirty)) {
                        self.dialog = None;
                    }
                    if let Some(tab) = self.pending_tab.take() {
                        if self.tab == Tab::Messages && tab != Tab::Messages {
                            self.messages.list_keyboard = false;
                        }
                        self.tab = tab;
                    }
                    self.toast(Tone::Success, "Configuration saved.");
                }
                Err(error) => {
                    self.config_ui.saving = false;
                    self.config_ui.error = Some(error.clone());
                    if !matches!(&self.dialog, Some(Dialog::ConfigDirty)) {
                        self.toast(Tone::Error, error);
                    }
                }
            },
            RequestTag::ServiceList => match parse_result::<ServicesListResult>(result) {
                Ok(list) => self.apply_service_definitions(list.services),
                Err(error) => self.toast(Tone::Error, error),
            },
            RequestTag::StatesList => match parse_result::<StatesListResult>(result) {
                Ok(list) => {
                    self.states.loading = false;
                    self.states.error = None;
                    self.states.states = list
                        .states
                        .into_iter()
                        .filter_map(|row| model::state_info_from_row(row, &list.services))
                        .collect();
                    self.normalize_definition_services();
                    self.states
                        .states
                        .sort_by(|left, right| left.state.name.cmp(&right.state.name));
                    self.refresh_state_statuses();
                }
                Err(error) => {
                    self.states.loading = false;
                    self.states.error = Some(error);
                }
            },
            RequestTag::StateStatus => {
                match parse_result::<hodeco_contract::api::payloads::StatesStatusResult>(result) {
                    Ok(statuses) => {
                        for status in statuses.states {
                            if let Some(info) = self
                                .states
                                .states
                                .iter_mut()
                                .find(|info| info.state.id == status.id)
                            {
                                model::apply_state_status(info, &status);
                            }
                        }
                    }
                    Err(error) => self.toast(Tone::Error, error),
                }
            }
            RequestTag::StateAdd => {
                self.states.editor = None;
                self.refresh_states();
                self.toast(Tone::Success, "State collector created.");
            }
            RequestTag::StateUpdate => {
                if let Some(editor) = self.states.editor.as_mut() {
                    let saved = editor.draft.clone();
                    editor.apply_saved(saved);
                }
                self.refresh_states();
                self.toast(Tone::Success, "State collector saved.");
            }
            RequestTag::StateRemove { state_id } => {
                self.states.states.retain(|info| info.state.id != state_id);
                self.states
                    .latest
                    .retain(|point| point.state_id != state_id);
                self.states.log.retain(|record| record.state_id != state_id);
                if self
                    .states
                    .context
                    .as_ref()
                    .is_some_and(|record| record.state_id == state_id)
                {
                    self.states.context = None;
                }
                self.states.editor = None;
                self.states.collectors_selected = None;
                self.states.latest_selected = None;
                self.states.log_selected = None;
                if self.states.latest_state_filter.as_deref() == Some(state_id.as_str()) {
                    self.states.latest_state_filter = None;
                }
                if self.states.log_state_filter.as_deref() == Some(state_id.as_str()) {
                    self.states.log_state_filter = None;
                    self.states.close_log();
                }
                if self.states.confirm_purge_log.as_deref() == Some(state_id.as_str()) {
                    self.states.confirm_purge_log = None;
                }
                self.toast(Tone::Success, "State collector deleted.");
            }
            RequestTag::StateLatest { generation } => {
                if generation == self.states.latest_generation {
                    match parse_result::<StatesLatestResult>(result) {
                        Ok(latest) => {
                            self.states.latest_loading = false;
                            self.states.latest_error = None;
                            self.states.latest = model::state_latest_points(latest);
                            self.states.latest_selected = self
                                .states
                                .latest_selected
                                .filter(|index| *index < self.states.latest.len());
                        }
                        Err(error) => {
                            self.states.latest_loading = false;
                            self.states.latest_error = Some(error);
                        }
                    }
                }
            }
            RequestTag::StateLog { generation, kind } => {
                if generation == self.states.log_generation {
                    self.states.log_loading = false;
                    self.states.log_window_loading = false;
                    match parse_result::<StatesLogResult>(result) {
                        Ok(log) => {
                            self.states.log_error = None;
                            self.states.log_total = log.total;
                            match kind {
                                StateLogPageKind::Refresh => {
                                    self.states.log_window_offset = 0;
                                }
                                StateLogPageKind::Window(offset) => {
                                    self.states.log_window_offset = offset;
                                }
                            }
                            self.states.log = log
                                .records
                                .into_iter()
                                .filter_map(|row| {
                                    model::state_record_from_log_row(
                                        row,
                                        &log.states,
                                        &log.services,
                                        &log.probes,
                                    )
                                })
                                .collect();
                        }
                        Err(error) => {
                            self.states.log_error = Some(error);
                        }
                    }
                }
            }
            RequestTag::StateFindRecord {
                generation,
                state_id,
                record_id,
                retried,
            } => {
                if generation == self.states.log_generation {
                    match parse_result::<StatesFindRecordResult>(result) {
                        Ok(found) => {
                            let found_row =
                                found.record.zip(found.index).and_then(|(row, index)| {
                                    model::state_record_from_log_row(
                                        row,
                                        &found.states,
                                        &found.services,
                                        &found.probes,
                                    )
                                    .map(|record| (record, index))
                                });
                            if let Some((record, index)) = found_row {
                                self.states.log_total = found.total;
                                self.states.log.clear();
                                self.states.log_window_offset = 0;
                                self.states.log_loading = false;
                                self.states.log_window_loading = false;
                                self.states.log_error = None;
                                self.states.log_selected = Some(index as usize);
                                self.states.context = Some(record);
                                self.request_states_log_window(index);
                            } else if !retried {
                                self.request_state_record_find(&state_id, record_id, true);
                            } else {
                                self.open_state_log(&state_id);
                                self.toast(Tone::Warning, "State record is no longer retained.");
                            }
                        }
                        Err(error) => self.states.log_error = Some(error),
                    }
                }
            }
            RequestTag::StatePoll => match parse_result::<StatesPollResult>(result) {
                Ok(result) => {
                    self.toast(
                        Tone::Info,
                        format!("{} state probe(s) queued.", result.queued),
                    );
                }
                Err(error) => self.toast(Tone::Error, error),
            },
            RequestTag::StatePurgeLog { state_id } => {
                self.states
                    .latest
                    .retain(|point| point.state_id != state_id);
                self.states.latest_selected = None;
                self.states.log.retain(|record| record.state_id != state_id);
                self.states.context = None;
                self.states.log_selected = None;
                self.toast(Tone::Success, "State log purged.");
                if self.states.log_state_filter.as_deref() == Some(state_id.as_str()) {
                    self.refresh_states_log();
                }
            }
            RequestTag::TasksList => match parse_result::<TasksListResult>(result) {
                Ok(list) => {
                    self.tasks.loading = false;
                    self.tasks.error = None;
                    self.tasks.tasks = list
                        .tasks
                        .into_iter()
                        .map(|row| model::task_info_from_row(row, &list.services))
                        .collect();
                    self.normalize_definition_services();
                    self.tasks
                        .tasks
                        .sort_by(|left, right| left.task.name.cmp(&right.task.name));
                    self.refresh_task_statuses();
                    if self.gateway.is_demo() {
                        let running: Vec<String> = self
                            .tasks
                            .tasks
                            .iter()
                            .filter(|info| info.running)
                            .map(|info| info.task.id.clone())
                            .collect();
                        for task_id in running {
                            if self.runs.running.iter().any(|run| run.task_id == task_id) {
                                continue;
                            }
                            self.runs.running.push(views::runs::RunningRun {
                                id: self
                                    .tasks
                                    .task(&task_id)
                                    .and_then(|info| info.running_run_id)
                                    .unwrap_or_else(Uuid::new_v4),
                                task_id,
                                trigger: hodeco_contract::domain::TriggerRef {
                                    id: "demo".to_string(),
                                    kind: hodeco_contract::domain::TriggerType::Manual,
                                },
                                started_at: Utc::now(),
                                delayed_until: None,
                            });
                        }
                    }
                }
                Err(error) => {
                    self.tasks.loading = false;
                    self.tasks.error = Some(error);
                }
            },
            RequestTag::TaskStatus => {
                match parse_result::<hodeco_contract::api::payloads::TasksStatusResult>(result) {
                    Ok(statuses) => {
                        for status in statuses.tasks {
                            if let Some(info) = self
                                .tasks
                                .tasks
                                .iter_mut()
                                .find(|info| info.task.id == status.id)
                            {
                                model::apply_task_status(info, &status);
                            }
                        }
                    }
                    Err(error) => self.toast(Tone::Error, error),
                }
            }
            RequestTag::TaskAdd => {
                self.tasks.editor = None;
                self.refresh_tasks();
                self.toast(Tone::Success, "Task created.");
            }
            RequestTag::TaskUpdate => {
                if let Some(editor) = self.tasks.editor.as_mut() {
                    editor.saving = false;
                    editor.original = Some(editor.draft.clone());
                    editor.sync_action_delays();
                    editor.error = None;
                }
                self.refresh_tasks();
                self.toast(Tone::Success, "Task saved.");
            }
            RequestTag::TaskRemove { task_id } => {
                self.tasks.tasks.retain(|info| info.task.id != task_id);
                if self
                    .tasks
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.draft.id == task_id)
                {
                    self.tasks.editor = None;
                }
                self.tasks.confirm_delete = None;
                if self.runs.filter_task.as_deref() == Some(task_id.as_str()) {
                    self.runs.filter_task = None;
                    self.refresh_runs();
                }
                self.toast(Tone::Success, "Task deleted.");
            }
            RequestTag::TaskFire => {
                self.tasks.firing = false;
                match parse_result::<TasksFireResult>(result) {
                    Ok(_) => {
                        if let Some(editor) = self.tasks.editor.as_mut() {
                            editor.run_now = None;
                        }
                        self.toast(Tone::Success, "Task started.");
                    }
                    Err(error) => {
                        if let Some(editor) = self.tasks.editor.as_mut()
                            && let Some(dialog) = editor.run_now.as_mut()
                        {
                            dialog.sending = false;
                            dialog.error = Some(error.clone());
                        }
                        self.toast(Tone::Error, error);
                    }
                }
            }
            RequestTag::TaskCancel { run_id, .. } => {
                self.runs.cancelling.remove(&run_id);
                self.toast(Tone::Success, "Cancellation requested.");
            }
            RequestTag::TaskPurgeHistory { .. } => {
                self.refresh_tasks();
                self.refresh_runs();
                self.toast(Tone::Success, "Task history purged.");
            }
            RequestTag::TaskRunFeed { generation, kind } => {
                if generation != self.runs.generation {
                    return;
                }
                self.runs.loading = false;
                self.runs.loading_older = false;
                self.runs.loading_newer = false;
                match parse_result::<TasksRunFeedResult>(result) {
                    Ok(page) => self.apply_run_feed_page(kind, page),
                    Err(error) => self.runs.error = Some(error),
                }
            }
            RequestTag::TaskHistoryPage { generation, kind } => {
                let Some(dialog) = &mut self.tasks.history else {
                    return;
                };
                if generation != dialog.generation {
                    return;
                }
                dialog.loading = false;
                dialog.window_loading = false;
                match parse_result::<TasksHistoryResult>(result) {
                    Ok(page) => {
                        let runs = model::run_summaries(page.runs, &page.tasks, &page.triggers);
                        dialog.total = page.total;
                        match kind {
                            TaskHistoryPageKind::Refresh => {
                                dialog.window_offset = page.total.saturating_sub(runs.len() as u64);
                                dialog.runs = views::runs::sorted_runs(runs);
                                dialog.scroll_to_bottom = dialog.selected.is_none();
                            }
                            TaskHistoryPageKind::Window(offset) => {
                                dialog.window_offset = offset;
                                dialog.runs = views::runs::sorted_runs(runs);
                            }
                        }
                        if dialog
                            .selected
                            .is_some_and(|id| !dialog.runs.iter().any(|run| run.id == id))
                        {
                            dialog.selected = None;
                            dialog.detail = None;
                        }
                        dialog.error = None;
                    }
                    Err(error) => dialog.error = Some(error),
                }
            }
            RequestTag::TaskHistoryRunGet { task_id, run_id } => {
                let Some(dialog) = &mut self.tasks.history else {
                    return;
                };
                if dialog.task_id != task_id || dialog.selected != Some(run_id) {
                    return;
                }
                dialog.detail_loading = false;
                match parse_result::<ApiTaskRun>(result) {
                    Ok(result) => {
                        dialog.detail = Some(model::api_task_run_to_domain(result));
                        dialog.detail_error = None;
                    }
                    Err(error) => dialog.detail_error = Some(error),
                }
            }
            RequestTag::TaskRunGet { task_id, run_id } => {
                if !self
                    .runs
                    .selected
                    .as_ref()
                    .is_some_and(|(task, run)| task == &task_id && *run == run_id)
                {
                    return;
                }
                self.runs.detail_loading = false;
                match parse_result::<ApiTaskRun>(result) {
                    Ok(fetched) => {
                        self.runs.detail = Some(model::api_task_run_to_domain(fetched));
                        self.runs.detail_error = None;
                    }
                    Err(error) => self.runs.detail_error = Some(error),
                }
            }
            RequestTag::SchedulesList => match parse_result::<SchedulesListResult>(result) {
                Ok(list) => {
                    self.schedules.loading = false;
                    self.schedules.error = None;
                    self.schedules.schedules = list
                        .schedules
                        .into_iter()
                        .map(model::schedule_info_from_definition)
                        .collect();
                    self.schedules.defaults_location = list.defaults.location;
                    self.schedules.defaults_timezone = list.defaults.timezone;
                    self.schedules.system_timezone = list.defaults.system_timezone;
                    self.schedules
                        .schedules
                        .sort_by(|left, right| left.schedule.name.cmp(&right.schedule.name));
                    self.refresh_schedule_statuses();
                }
                Err(error) => {
                    self.schedules.loading = false;
                    self.schedules.error = Some(error);
                }
            },
            RequestTag::ScheduleStatus => {
                match parse_result::<hodeco_contract::api::payloads::SchedulesStatusResult>(result)
                {
                    Ok(statuses) => {
                        for status in statuses.schedules {
                            if let Some(info) = self
                                .schedules
                                .schedules
                                .iter_mut()
                                .find(|info| info.schedule.id == status.id)
                            {
                                model::apply_schedule_status(info, &status);
                            }
                        }
                    }
                    Err(error) => self.toast(Tone::Error, error),
                }
            }
            RequestTag::ScheduleAdd => {
                self.schedules.editor = None;
                self.refresh_schedules();
                self.toast(Tone::Success, "Schedule created.");
            }
            RequestTag::ScheduleUpdate => {
                if let Some(editor) = self.schedules.editor.as_mut() {
                    editor.saving = false;
                    editor.original = Some(editor.draft.clone());
                    editor.error = None;
                }
                self.refresh_schedules();
                self.refresh_tasks();
                self.toast(Tone::Success, "Schedule saved.");
            }
            RequestTag::ScheduleRemove { schedule_id } => {
                self.schedules
                    .schedules
                    .retain(|info| info.schedule.id != schedule_id);
                if self
                    .schedules
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.draft.id == schedule_id)
                {
                    self.schedules.editor = None;
                }
                self.schedules.confirm_delete = None;
                self.refresh_tasks();
                self.toast(Tone::Success, "Schedule deleted.");
            }
            RequestTag::SchedulePreview { generation } => {
                if let Some(editor) = self.schedules.editor.as_mut()
                    && editor.preview_generation == generation
                {
                    editor.previewing = false;
                    match parse_result::<SchedulesPreviewResult>(result) {
                        Ok(preview) => {
                            editor.preview = preview.occurrences;
                            editor.preview_error = None;
                        }
                        Err(error) => {
                            editor.preview.clear();
                            editor.preview_error = Some(error);
                        }
                    }
                }
            }
            RequestTag::ScheduleSetDefaults => {
                self.schedules.defaults_editor = None;
                self.toast(Tone::Success, "Schedule defaults saved.");
                self.refresh_schedules();
                self.refresh_tasks();
            }
            RequestTag::SolarPreview { generation } => {
                if let Some(dialog) = self.schedules.location_dialog.as_mut()
                    && dialog.preview_generation == generation
                {
                    dialog.previewing = false;
                    match parse_result::<SchedulesSolarPreviewResult>(result) {
                        Ok(preview) => {
                            dialog.preview = Some(preview);
                            dialog.preview_error = None;
                        }
                        Err(error) => dialog.preview_error = Some(error),
                    }
                }
            }
            RequestTag::CommandsList => match parse_result::<CommandsListResult>(result) {
                Ok(list) => {
                    self.commands.loading = false;
                    self.commands.error = None;
                    self.commands.commands = list
                        .commands
                        .into_iter()
                        .map(|definition| {
                            model::command_info_from_definition(model::api_command_definition(
                                definition,
                            ))
                        })
                        .collect();
                    self.commands
                        .commands
                        .sort_by(|left, right| left.command.name.cmp(&right.command.name));
                    self.refresh_command_statuses();
                }
                Err(error) => {
                    self.commands.loading = false;
                    self.commands.error = Some(error);
                }
            },
            RequestTag::CommandStatus => {
                match parse_result::<hodeco_contract::api::payloads::CommandsStatusResult>(result) {
                    Ok(statuses) => {
                        for status in statuses.commands {
                            if let Some(info) = self
                                .commands
                                .commands
                                .iter_mut()
                                .find(|info| info.command.id == status.id)
                            {
                                model::apply_command_status(info, &status);
                            }
                        }
                    }
                    Err(error) => self.toast(Tone::Error, error),
                }
            }
            RequestTag::CommandAdd => {
                self.commands.editor = None;
                self.refresh_commands();
                self.toast(Tone::Success, "Command created.");
            }
            RequestTag::CommandUpdate => {
                if let Some(editor) = self.commands.editor.as_mut() {
                    editor.saving = false;
                    editor.is_new = false;
                    editor.id_auto = false;
                    editor.error = None;
                }
                self.refresh_commands();
                self.refresh_tasks();
                self.toast(Tone::Success, "Command saved.");
            }
            RequestTag::CommandRemove { command_id } => {
                self.commands
                    .commands
                    .retain(|info| info.command.id != command_id);
                if self
                    .commands
                    .editor
                    .as_ref()
                    .is_some_and(|editor| editor.draft.id == command_id)
                {
                    self.commands.editor = None;
                }
                self.commands.confirm_delete = None;
                self.refresh_tasks();
                self.toast(Tone::Success, "Command deleted.");
            }
            RequestTag::MessagesPage { generation, kind } => {
                if generation != self.messages.list_generation {
                    return;
                }
                match parse_result::<MessagesListResult>(result) {
                    Ok(page) => self.apply_message_page(kind, page),
                    Err(error) => {
                        self.messages.loading = false;

                        self.messages.window_loading = false;
                        self.messages.error = Some(error);
                    }
                }
            }
            RequestTag::MessageFind { generation } => {
                if generation != self.messages.search_generation {
                    return;
                }
                match parse_result::<MessagesFindResult>(result) {
                    Ok(page) => self.apply_search_result(page),
                    Err(error) => {
                        self.messages.searching = false;
                        self.messages.search_error = Some(error);
                    }
                }
            }
            RequestTag::MessageBatch { generation } => {
                if generation != self.messages.list_generation {
                    return;
                }
                match parse_result::<MessagesListResult>(result) {
                    Ok(page) => self.apply_notification_batch(page),
                    Err(error) => {
                        let ids = std::mem::take(&mut self.messages.batch_in_flight);
                        self.messages.batch_in_flight_state_ids.clear();
                        self.messages.error = Some(error);
                        self.requeue_batch(ids);
                    }
                }
            }
            RequestTag::MessageAnchor {
                list_generation,
                search_generation,
                hit,
            } => {
                if list_generation != self.messages.list_generation
                    || search_generation != self.messages.search_generation
                {
                    return;
                }
                match parse_result::<MessagesListResult>(result) {
                    Ok(page) => self.apply_message_anchor(hit, page),
                    Err(error) => {
                        self.messages.loading = false;
                        self.messages.searching = false;
                        self.messages.search_error = Some(error);
                    }
                }
            }
            RequestTag::MessageGet { id } => {
                let result = parse_result::<Message>(result);
                self.finish_message_fetch(id, result);
            }
            RequestTag::MessageLocateFind { id, retried } => {
                if self.messages.locating != Some(id) {
                    return;
                }
                match parse_result::<MessagesFindResult>(result) {
                    Ok(found) => match found.message {
                        Some(message) => {
                            self.messages.locating = None;
                            self.finish_message_locate(message, found.index);
                        }
                        None if !retried => {
                            let had_filters = self.messages.filters != MessageFilters::default();
                            self.messages.filters = MessageFilters::default();
                            self.messages.draft = FilterDraft::default();
                            self.messages.search.clear();
                            self.messages.invalidate_search();
                            if had_filters {
                                self.messages.notice = Some(MessageNotice {
                                    tone: Tone::Info,
                                    title: "Message filters cleared".to_string(),
                                    detail: Some(
                                        "Filters were reset so the linked message can be shown."
                                            .to_string(),
                                    ),
                                });
                            }
                            if !self.send_locate_find(id, true) {
                                self.messages.locating = None;
                            }
                        }
                        None => {
                            self.messages.locating = None;
                            self.messages.clear_selection();
                            self.messages.notice = Some(MessageNotice {
                                tone: Tone::Warning,
                                title: "Message not found".to_string(),
                                detail: Some(
                                    "It may have been trimmed from message history. Showing the oldest messages."
                                        .to_string(),
                                ),
                            });
                            self.request_message_window(0);
                        }
                    },
                    Err(error) => {
                        self.messages.locating = None;
                        self.messages.notice = Some(MessageNotice {
                            tone: Tone::Error,
                            title: "Could not locate message".to_string(),
                            detail: Some(error),
                        });
                    }
                }
            }
            RequestTag::ServiceAdd => {
                self.dialog = None;
                self.refresh_services();
                self.refresh_config();
                self.toast(Tone::Success, "Service added.");
            }
            RequestTag::ServiceRemove => {
                self.refresh_services();
                self.refresh_config();
                self.toast(Tone::Success, "Service removed.");
            }
            RequestTag::ServiceAlias => {
                self.dialog = None;
                self.refresh_services();
                self.refresh_config();
                self.toast(Tone::Success, "Alias updated.");
            }
            RequestTag::ServiceStatus { service } => {
                match parse_result::<hodeco_contract::domain::ServiceStatus>(result) {
                    Ok(status) => {
                        if let Some(service) = model::find_service_mut(&mut self.services, &service)
                        {
                            service.status = status;
                        }
                    }
                    Err(error) => self.toast(Tone::Error, error),
                }
            }
            RequestTag::ServiceParams { .. } => {
                if matches!(&self.dialog, Some(Dialog::ServiceParams(_))) {
                    self.dialog = None;
                }
                self.refresh_services();
                self.refresh_config();
                self.toast(Tone::Success, "Service parameters updated.");
            }
            RequestTag::ServiceSend => match parse_result::<ServicesSendResult>(result) {
                Ok(sent) => {
                    self.toast(
                        Tone::Success,
                        format!("Message {} queued for sending.", model::short_id(sent.id)),
                    );
                }
                Err(error) => self.toast(Tone::Error, error),
            },
            RequestTag::DiscoveryStart => match parse_result::<DiscoveryStartResult>(result) {
                Ok(started) => {
                    self.discovery.starting = true;
                    self.discovery.error = None;
                    self.discovery_poll_at = Some(Instant::now());
                    log::debug!("started discovery {}", started.id);
                }
                Err(error) => {
                    self.discovery.starting = false;
                    self.discovery.error = Some(error);
                }
            },
            RequestTag::DiscoveryGet => match parse_result::<DiscoveryInfo>(result) {
                Ok(found) => self.upsert_discovery(found),
                Err(error) => {
                    self.discovery.error = Some(error);
                    self.discovery_poll_at = None;
                }
            },
            RequestTag::DiscoveryCancel => {
                self.discovery.starting = false;
                self.toast(Tone::Info, "Discovery cancelled.");
            }
            RequestTag::RawConsole => {
                self.console.pending = false;
                self.finish_console(ConsoleOutcome::Success(result));
            }
        }
    }

    fn handle_error(&mut self, tag: RequestTag, error: ApiError) {
        match &tag {
            RequestTag::MessagesPage { generation, .. }
                if *generation == self.messages.list_generation =>
            {
                self.messages.loading = false;

                self.messages.window_loading = false;
                self.messages.error = Some(error.message.clone());
            }
            RequestTag::MessageFind { generation }
                if *generation == self.messages.search_generation =>
            {
                self.messages.searching = false;
                self.messages.search_error = Some(error.message.clone());
            }
            RequestTag::MessageBatch { generation }
                if *generation == self.messages.list_generation =>
            {
                let ids = std::mem::take(&mut self.messages.batch_in_flight);
                let state_ids = std::mem::take(&mut self.messages.batch_in_flight_state_ids);
                self.messages.error = Some(error.message.clone());
                self.requeue_batch_parts(ids, state_ids);
            }
            RequestTag::MessageAnchor {
                list_generation,
                search_generation,
                ..
            } if *list_generation == self.messages.list_generation
                && *search_generation == self.messages.search_generation =>
            {
                self.messages.loading = false;
                self.messages.searching = false;
                self.messages.search_error = Some(error.message.clone());
            }
            RequestTag::MessageGet { id } => {
                self.finish_message_fetch(*id, Err(error.message.clone()));
            }
            RequestTag::MessageLocateFind { id, .. } => {
                if self.messages.locating == Some(*id) {
                    self.messages.locating = None;
                    self.finish_message_locate_error(error);
                }
            }
            RequestTag::MessagesPage { .. }
            | RequestTag::MessageFind { .. }
            | RequestTag::MessageBatch { .. }
            | RequestTag::MessageAnchor { .. } => (),
            RequestTag::ConfigUpdate => {
                self.config_ui.saving = false;
                self.config_ui.error = Some(error.message.clone());
                if !matches!(&self.dialog, Some(Dialog::ConfigDirty)) {
                    self.toast(Tone::Error, error.message);
                }
            }
            RequestTag::ServiceParams { .. } => {
                if let Some(Dialog::ServiceParams(dialog)) = &mut self.dialog {
                    dialog.pending = false;
                    dialog.error = Some(error.message.clone());
                } else {
                    self.toast(Tone::Error, error.message);
                }
            }
            RequestTag::ServiceAdd => {
                if let Some(Dialog::AddService(dialog)) = &mut self.dialog {
                    dialog.pending = false;
                    dialog.error = Some(error.message.clone());
                } else {
                    self.toast(Tone::Error, error.message);
                }
            }
            RequestTag::ServiceAlias => {
                if let Some(Dialog::EditAlias(dialog)) = &mut self.dialog {
                    dialog.pending = false;
                    dialog.error = Some(error.message.clone());
                } else {
                    self.toast(Tone::Error, error.message);
                }
            }
            RequestTag::DiscoveryStart | RequestTag::DiscoveryGet => {
                self.discovery.starting = false;
                self.discovery.error = Some(error.message.clone());
                self.discovery_poll_at = None;
            }
            RequestTag::RawConsole => {
                self.console.pending = false;
                self.console.error = Some(error.message.clone());
                self.finish_console(ConsoleOutcome::Error(error));
            }
            RequestTag::ServiceSend => self.toast(Tone::Error, error.message),
            RequestTag::StatesList => {
                self.states.loading = false;
                self.states.error = Some(error.message.clone());
            }
            RequestTag::StateAdd | RequestTag::StateUpdate => {
                if let Some(editor) = self.states.editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(error.message.clone());
                }
                self.toast(Tone::Error, error.message);
            }
            RequestTag::StateLatest { generation }
                if *generation == self.states.latest_generation =>
            {
                self.states.latest_loading = false;
                self.states.latest_error = Some(error.message.clone());
            }
            RequestTag::StateLog { generation, .. }
                if *generation == self.states.log_generation =>
            {
                self.states.log_loading = false;
                self.states.log_window_loading = false;
                self.states.log_error = Some(error.message.clone());
            }
            RequestTag::StateFindRecord { generation, .. }
                if *generation == self.states.log_generation =>
            {
                self.states.log_error = Some(error.message.clone());
            }
            RequestTag::StateRemove { .. }
            | RequestTag::StatePoll
            | RequestTag::StatePurgeLog { .. } => self.toast(Tone::Error, error.message),
            RequestTag::StateLatest { .. }
            | RequestTag::StateLog { .. }
            | RequestTag::StateFindRecord { .. } => {}
            RequestTag::TasksList => {
                self.tasks.loading = false;
                self.tasks.error = Some(error.message.clone());
            }
            RequestTag::TaskAdd | RequestTag::TaskUpdate => {
                if let Some(editor) = self.tasks.editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(error.message.clone());
                }
                self.toast(Tone::Error, error.message);
            }
            RequestTag::TaskFire => {
                self.tasks.firing = false;
                if let Some(editor) = self.tasks.editor.as_mut()
                    && let Some(dialog) = editor.run_now.as_mut()
                {
                    dialog.sending = false;
                    dialog.error = Some(error.message.clone());
                }
                self.toast(Tone::Error, error.message);
            }
            RequestTag::TaskCancel { run_id, .. } => {
                self.runs.cancelling.remove(run_id);
                self.toast(Tone::Error, error.message.clone());
            }
            RequestTag::TaskRunFeed { generation, .. } if *generation == self.runs.generation => {
                self.runs.loading = false;
                self.runs.loading_older = false;
                self.runs.loading_newer = false;
                self.runs.error = Some(error.message.clone());
            }
            RequestTag::TaskHistoryPage { generation, .. } => {
                let Some(dialog) = &mut self.tasks.history else {
                    return;
                };
                if *generation != dialog.generation {
                    return;
                }
                dialog.loading = false;
                dialog.window_loading = false;
                dialog.error = Some(error.message.clone());
            }
            RequestTag::TaskHistoryRunGet { task_id, run_id } => {
                let Some(dialog) = &mut self.tasks.history else {
                    return;
                };
                if dialog.task_id != *task_id || dialog.selected != Some(*run_id) {
                    return;
                }
                dialog.detail_loading = false;
                dialog.detail_error = Some(error.message.clone());
            }
            RequestTag::TaskRunGet { task_id, run_id } => {
                if self
                    .runs
                    .selected
                    .as_ref()
                    .is_some_and(|(task, run)| task == task_id && run == run_id)
                {
                    self.runs.detail_loading = false;
                    self.runs.detail_error = Some(error.message.clone());
                }
            }
            RequestTag::SchedulesList => {
                self.schedules.loading = false;
                self.schedules.error = Some(error.message.clone());
            }
            RequestTag::ScheduleAdd | RequestTag::ScheduleUpdate => {
                if let Some(editor) = self.schedules.editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(error.message.clone());
                }
                self.toast(Tone::Error, error.message);
            }
            RequestTag::ScheduleSetDefaults => {
                if let Some(editor) = self.schedules.defaults_editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(error.message.clone());
                }
                self.toast(Tone::Error, error.message);
            }
            RequestTag::SolarPreview { generation } => {
                if let Some(dialog) = self.schedules.location_dialog.as_mut()
                    && dialog.preview_generation == *generation
                {
                    dialog.previewing = false;
                    dialog.preview_error = Some(error.message.clone());
                }
            }
            RequestTag::SchedulePreview { generation } => {
                if let Some(editor) = self.schedules.editor.as_mut()
                    && editor.preview_generation == *generation
                {
                    editor.previewing = false;
                    editor.preview_error = Some(error.message.clone());
                }
            }
            RequestTag::CommandsList => {
                self.commands.loading = false;
                self.commands.error = Some(error.message.clone());
            }
            RequestTag::CommandAdd | RequestTag::CommandUpdate => {
                if let Some(editor) = self.commands.editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(error.message.clone());
                }
                self.toast(Tone::Error, error.message);
            }
            _ => self.toast(Tone::Error, api_error_label(&error)),
        }
    }

    fn handle_timeout(&mut self, tag: RequestTag) {
        let label = tag_label(&tag);
        match &tag {
            RequestTag::MessagesPage { generation, .. }
                if *generation == self.messages.list_generation =>
            {
                self.messages.loading = false;

                self.messages.window_loading = false;
                self.messages.error = Some(format!("{label} timed out"));
            }
            RequestTag::MessageFind { generation }
                if *generation == self.messages.search_generation =>
            {
                self.messages.searching = false;
                self.messages.search_error = Some(format!("{label} timed out"));
            }
            RequestTag::MessageBatch { generation }
                if *generation == self.messages.list_generation =>
            {
                let ids = std::mem::take(&mut self.messages.batch_in_flight);
                let state_ids = std::mem::take(&mut self.messages.batch_in_flight_state_ids);
                self.messages.error = Some(format!("{label} timed out"));
                self.requeue_batch_parts(ids, state_ids);
            }
            RequestTag::MessageAnchor {
                list_generation,
                search_generation,
                ..
            } if *list_generation == self.messages.list_generation
                && *search_generation == self.messages.search_generation =>
            {
                self.messages.loading = false;
                self.messages.searching = false;
                self.messages.search_error = Some(format!("{label} timed out"));
            }
            RequestTag::MessageGet { id } => {
                self.finish_message_fetch(*id, Err(format!("{label} timed out")));
            }
            RequestTag::MessageLocateFind { id, .. } => {
                if self.messages.locating == Some(*id) {
                    self.messages.locating = None;
                    self.messages.notice = Some(MessageNotice {
                        tone: Tone::Error,
                        title: "Could not locate message".to_string(),
                        detail: Some(format!("{label} timed out")),
                    });
                }
            }
            RequestTag::MessagesPage { .. }
            | RequestTag::MessageFind { .. }
            | RequestTag::MessageBatch { .. }
            | RequestTag::MessageAnchor { .. } => (),
            RequestTag::ConfigUpdate => {
                self.config_ui.saving = false;
                self.config_ui.error = Some(format!("{label} timed out; the outcome is unknown"));
                self.refresh_config();
            }
            RequestTag::ServiceParams { .. } => {
                if let Some(Dialog::ServiceParams(dialog)) = &mut self.dialog {
                    dialog.pending = false;
                    dialog.error = Some(format!("{label} timed out; the outcome is unknown"));
                }
                self.refresh_services();
                self.refresh_config();
            }
            RequestTag::ServiceAdd => {
                if let Some(Dialog::AddService(dialog)) = &mut self.dialog {
                    dialog.pending = false;
                    dialog.error = Some(format!("{label} timed out; the outcome is unknown"));
                }
                self.refresh_services();
            }
            RequestTag::ServiceAlias => {
                if let Some(Dialog::EditAlias(dialog)) = &mut self.dialog {
                    dialog.pending = false;
                    dialog.error = Some(format!("{label} timed out; the outcome is unknown"));
                }
                self.refresh_services();
            }
            RequestTag::RawConsole => {
                self.console.pending = false;
                self.console.error = Some(format!("{label} timed out"));
                self.finish_console(ConsoleOutcome::Timeout);
            }
            RequestTag::DiscoveryStart | RequestTag::DiscoveryGet => {
                self.discovery.starting = false;
                self.discovery.error = Some(format!("{label} timed out"));
                self.discovery_poll_at = None;
            }
            RequestTag::StatesList => {
                self.states.loading = false;
                self.states.error = Some(format!("{label} timed out"));
            }
            RequestTag::StateAdd | RequestTag::StateUpdate => {
                if let Some(editor) = self.states.editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(format!("{label} timed out"));
                }
            }
            RequestTag::StateLatest { generation }
                if *generation == self.states.latest_generation =>
            {
                self.states.latest_loading = false;
                self.states.latest_error = Some(format!("{label} timed out"));
            }
            RequestTag::StateLog { generation, .. }
                if *generation == self.states.log_generation =>
            {
                self.states.log_loading = false;
                self.states.log_window_loading = false;
                self.states.log_error = Some(format!("{label} timed out"));
            }
            RequestTag::StateFindRecord { generation, .. }
                if *generation == self.states.log_generation =>
            {
                self.states.log_error = Some(format!("{label} timed out"));
            }
            RequestTag::StateRemove { .. }
            | RequestTag::StatePoll
            | RequestTag::StatePurgeLog { .. } => {
                self.toast(Tone::Warning, format!("{label} timed out"));
            }
            RequestTag::StateLatest { .. }
            | RequestTag::StateLog { .. }
            | RequestTag::StateFindRecord { .. } => {}
            RequestTag::TasksList => {
                self.tasks.loading = false;
                self.tasks.error = Some(format!("{label} timed out"));
            }
            RequestTag::TaskAdd | RequestTag::TaskUpdate => {
                if let Some(editor) = self.tasks.editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(format!("{label} timed out"));
                }
            }
            RequestTag::TaskFire => {
                self.tasks.firing = false;
                if let Some(editor) = self.tasks.editor.as_mut()
                    && let Some(dialog) = editor.run_now.as_mut()
                {
                    dialog.sending = false;
                    dialog.error = Some(format!("{label} timed out"));
                }
            }
            RequestTag::TaskCancel { run_id, .. } => {
                self.runs.cancelling.remove(run_id);
                self.toast(Tone::Error, format!("{label} timed out"));
            }
            RequestTag::TaskRunFeed { generation, .. } if *generation == self.runs.generation => {
                self.runs.loading = false;
                self.runs.loading_older = false;
                self.runs.loading_newer = false;
                self.runs.error = Some(format!("{label} timed out"));
            }
            RequestTag::TaskHistoryPage { generation, .. } => {
                let Some(dialog) = &mut self.tasks.history else {
                    return;
                };
                if *generation != dialog.generation {
                    return;
                }
                dialog.loading = false;
                dialog.window_loading = false;
                dialog.error = Some(format!("{label} timed out"));
            }
            RequestTag::TaskHistoryRunGet { task_id, run_id } => {
                let Some(dialog) = &mut self.tasks.history else {
                    return;
                };
                if dialog.task_id != *task_id || dialog.selected != Some(*run_id) {
                    return;
                }
                dialog.detail_loading = false;
                dialog.detail_error = Some(format!("{label} timed out"));
            }
            RequestTag::TaskRunGet { task_id, run_id } => {
                if self
                    .runs
                    .selected
                    .as_ref()
                    .is_some_and(|(task, run)| task == task_id && run == run_id)
                {
                    self.runs.detail_loading = false;
                    self.runs.detail_error = Some(format!("{label} timed out"));
                }
            }
            RequestTag::SchedulesList => {
                self.schedules.loading = false;
                self.schedules.error = Some(format!("{label} timed out"));
            }
            RequestTag::ScheduleAdd | RequestTag::ScheduleUpdate => {
                if let Some(editor) = self.schedules.editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(format!("{label} timed out"));
                }
            }
            RequestTag::ScheduleSetDefaults => {
                if let Some(editor) = self.schedules.defaults_editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(format!("{label} timed out"));
                }
            }
            RequestTag::SolarPreview { generation } => {
                if let Some(dialog) = self.schedules.location_dialog.as_mut()
                    && dialog.preview_generation == *generation
                {
                    dialog.previewing = false;
                    dialog.preview_error = Some(format!("{label} timed out"));
                }
            }
            RequestTag::SchedulePreview { generation } => {
                if let Some(editor) = self.schedules.editor.as_mut()
                    && editor.preview_generation == *generation
                {
                    editor.previewing = false;
                    editor.preview_error = Some(format!("{label} timed out"));
                }
            }
            RequestTag::CommandsList => {
                self.commands.loading = false;
                self.commands.error = Some(format!("{label} timed out"));
            }
            RequestTag::CommandAdd | RequestTag::CommandUpdate => {
                if let Some(editor) = self.commands.editor.as_mut() {
                    editor.saving = false;
                    editor.error = Some(format!("{label} timed out"));
                }
            }
            _ => {}
        }
        self.toast(Tone::Warning, format!("{label} timed out."));
        if tag.is_mutation() {
            self.toast(
                Tone::Warning,
                "The mutation outcome is unknown; data will be reloaded.",
            );
        }
    }

    fn handle_notification(&mut self, notification: Notification) {
        match notification {
            Notification::MessageNew(update) => {
                self.update_message_dialog(&update);
                // The batched list request sets the authoritative totals. Waiting
                // for it also keeps `at_bottom` true so new rows auto-follow.
                self.queue_message_notification(
                    update.id,
                    PendingNotification::New,
                    Instant::now(),
                );
            }
            Notification::MessageTrimmed(update) => {
                let dropped = self.messages.store_total.saturating_sub(update.store_total);
                self.messages.window_offset = self.messages.window_offset.saturating_sub(dropped);
                self.messages.total = self.messages.total.saturating_sub(dropped);
                self.messages.retain_from(update.before);
                self.messages.store_total = update.store_total;
                self.messages.window_loading = false;
                let row = self.messages.window_offset;
                self.request_message_window(row);
            }
            Notification::MessageStateChanged(update) => {
                self.queue_message_notification(
                    update.id,
                    PendingNotification::StateChanged,
                    Instant::now(),
                );
            }
            Notification::StateRecordNew(record) => {
                if let Some(point) = self.states.latest.iter_mut().find(|point| {
                    point.state_id == record.state_id
                        && point.target_id == record.target_id
                        && point.probe_id == record.probe_id
                        && point.device == record.device
                }) {
                    point.record = Some(record.clone());
                    point.last_error = None;
                }
                let history_enabled = self
                    .states
                    .states
                    .iter()
                    .find(|info| info.state.id == record.state_id)
                    .is_some_and(|info| info.state.history.max_rows > 0);
                let log_matches = self.states.log_open
                    && history_enabled
                    && self.states.log_state_filter.as_deref() == Some(record.state_id.as_str())
                    && self
                        .states
                        .log_filters
                        .matches(&record, self.states.log_from);
                if log_matches {
                    self.states.log_total = self.states.log_total.saturating_add(1);
                    if self.states.log_window_offset == 0 {
                        self.states.log.insert(0, record);
                        self.states.log.truncate(STATE_LOG_WINDOW_ROWS as usize);
                        self.states.log_scroll_to_top = true;
                    } else {
                        self.states.log_window_offset =
                            self.states.log_window_offset.saturating_add(1);
                    }
                    self.states.log_selected = None;
                }
            }
            Notification::StateTrimmed(update) => {
                let log_matches = self.states.log_open
                    && self.states.log_state_filter.as_deref() == Some(update.state_id.as_str());
                if log_matches {
                    self.states.log.retain(|record| {
                        record.state_id != update.state_id || record.time >= update.before
                    });
                    if self.states.context.as_ref().is_some_and(|record| {
                        record.state_id == update.state_id && record.time < update.before
                    }) {
                        self.states.context = None;
                        self.states.log_selected = None;
                        self.states.latest_selected = None;
                    }
                    self.states.log_window_loading = false;
                    let row = self.states.log_window_offset;
                    self.request_states_log_window(row);
                }
            }
            Notification::ServiceStateChanged(update) => {
                let reference = ServiceRef::from(&update.service);
                if let Some(service) = model::find_service_mut(&mut self.services, &reference) {
                    service.status = update.status;
                    if self
                        .dialog
                        .as_ref()
                        .is_some_and(|dialog| matches!(dialog, Dialog::ServiceParams(_)))
                    {
                        self.refresh_services();
                    }
                } else {
                    self.refresh_services();
                }
            }
            Notification::DiscoveryStarted(update) => {
                self.discovery.starting = true;
                self.discovery.error = None;
                self.upsert_discovery(update);
            }
            Notification::TaskRunStarted(update) => {
                if let Some(info) = self
                    .tasks
                    .tasks
                    .iter_mut()
                    .find(|info| info.task.id == update.task_id)
                {
                    info.running = true;
                    info.running_run_id = Some(update.id);
                }
                self.runs.running.retain(|run| run.id != update.id);
                self.runs.running.insert(
                    0,
                    views::runs::RunningRun {
                        id: update.id,
                        task_id: update.task_id.clone(),
                        trigger: update.trigger.clone(),
                        started_at: update.started_at,
                        delayed_until: update.delayed_until,
                    },
                );
                if self.runs.at_bottom
                    && self.runs.selected.is_none()
                    && self.runs.selected_running.is_none()
                {
                    self.runs.scroll_anchor = None;
                    self.runs.scroll_to_bottom = true;
                }
            }
            Notification::TaskRunFinished(update) => {
                let summary = RunSummary {
                    id: update.id,
                    task_id: update.task_id.clone(),
                    time: update.time,
                    started_at: update.started_at,
                    delayed_until: update.delayed_until,
                    finished_at: update.finished_at,
                    trigger: update.trigger.clone(),
                    outcome: update.outcome,
                    action_count: update.action_count,
                    next_count: update.next_count,
                    error: update.error.clone(),
                };
                let task_id = summary.task_id.clone();
                let run_id = summary.id;
                let demo_cancelled = self.gateway.is_demo()
                    && summary.outcome == hodeco_contract::domain::RunOutcome::Cancelled;
                self.runs.running.retain(|run| run.id != run_id);
                self.runs.cancelling.remove(&run_id);
                if let Some(info) = self
                    .tasks
                    .tasks
                    .iter_mut()
                    .find(|info| info.task.id == task_id)
                {
                    info.running = false;
                    info.running_run_id = None;
                    if !demo_cancelled {
                        info.last_run = Some(summary.clone());
                    }
                }
                if !demo_cancelled && self.runs.filter_matches(&summary) {
                    if self.runs.loading {
                        self.runs.pending_feed.push(summary.clone());
                    }
                    self.runs.runs.retain(|run| run.id != run_id);
                    let index = self
                        .runs
                        .runs
                        .partition_point(|run| run.time <= summary.time);
                    self.runs.runs.insert(index, summary);
                    let cap = views::runs::RUN_LIST_CAP;
                    views::runs::window_append_newer(
                        &mut self.runs.runs,
                        &mut self.runs.older_next,
                        Vec::new(),
                        cap,
                    );
                    let was_selected_running = self.runs.selected_running == Some(run_id);
                    if self.runs.at_bottom
                        && self.runs.selected.is_none()
                        && (self.runs.selected_running.is_none() || was_selected_running)
                    {
                        self.runs.scroll_anchor = None;
                        self.runs.scroll_to_bottom = true;
                    } else {
                        self.runs.pending_new += 1;
                    }
                }
                if demo_cancelled {
                    if self.runs.selected_running == Some(run_id)
                        || self
                            .runs
                            .selected
                            .as_ref()
                            .is_some_and(|(task, run)| task == &task_id && *run == run_id)
                    {
                        views::runs::clear_run_selection(self);
                    }
                } else if self.runs.selected_running == Some(run_id) {
                    self.runs.selected_running = None;
                    self.select_run(&task_id, run_id);
                } else if self
                    .runs
                    .selected
                    .as_ref()
                    .is_some_and(|(task, run)| task == &task_id && *run == run_id)
                {
                    self.select_run(&task_id, run_id);
                }
                self.refresh_tasks();
            }
            Notification::TaskRunDropped(update) => {
                let dropped: std::collections::HashSet<Uuid> = update.ids.iter().copied().collect();
                self.runs.runs.retain(|run| !dropped.contains(&run.id));
                self.runs
                    .pending_feed
                    .retain(|run| !dropped.contains(&run.id));
                views::runs::window_repair_bounds(
                    &self.runs.runs,
                    &mut self.runs.older_next,
                    &mut self.runs.newer_next,
                );
                if self
                    .runs
                    .selected
                    .as_ref()
                    .is_some_and(|(_, run)| dropped.contains(run))
                {
                    views::runs::clear_run_selection(self);
                }
                if self.runs.loading || self.runs.loading_older || self.runs.loading_newer {
                    self.runs.pending_dropped.extend(dropped);
                }
                self.runs.selected_index = self.runs.selected.as_ref().and_then(|(task, run)| {
                    self.runs
                        .runs
                        .iter()
                        .position(|candidate| candidate.task_id == *task && candidate.id == *run)
                });
            }
            Notification::DiscoveryFinished(update) => {
                let state = update.state;
                self.upsert_discovery(update);
                match state {
                    DiscoveryState::Failed => self.toast(Tone::Error, "Discovery failed."),
                    DiscoveryState::Cancelled => {}
                    _ => self.toast(Tone::Success, "Discovery finished."),
                }
            }
        }
    }

    // -- shell -------------------------------------------------------------

    fn apply_theme_if_needed(&mut self, ctx: &Context) {
        if self.applied_theme != Some(self.theme) {
            self.theme.apply(ctx);
            self.applied_theme = Some(self.theme);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &Context) {
        let pressed = ctx.input(|input| {
            Tab::ALL
                .into_iter()
                .find(|tab| input.modifiers.command && input.key_pressed(tab.shortcut()))
        });
        if let Some(tab) = pressed {
            self.request_tab(tab);
        }
    }

    fn ui_top_bar(&mut self, ui: &mut Ui) {
        let theme = self.theme;
        let palette = palette(theme);
        egui::Frame::new()
            .fill(palette.panel)
            .inner_margin(Margin::symmetric(12, 7))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("hodeco")
                            .size(20.0)
                            .strong()
                            .color(palette.green),
                    );
                    ui.add_space(10.0);
                    for tab in Tab::ALL {
                        if ui
                            .add(egui::Button::selectable(self.tab == tab, tab.label()))
                            .clicked()
                        {
                            self.request_tab(tab);
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let theme_label = match self.theme {
                            UiTheme::Dark => "Light",
                            UiTheme::Light => "Dark",
                        };
                        if ui
                            .button(theme_label)
                            .on_hover_text("Switch theme")
                            .clicked()
                        {
                            self.theme = self.theme.other();
                        }
                        let color = crate::theme::phase_color(self.theme, self.gateway.phase());
                        let label = if self.gateway.is_demo() {
                            format!("Demo | {}", self.gateway.phase().label())
                        } else {
                            self.gateway.phase().label().to_string()
                        };
                        let response = ui
                            .horizontal(|ui| {
                                widgets::status_dot(ui, color);
                                ui.selectable_label(false, RichText::new(label).color(color))
                            })
                            .inner;
                        if response.clicked() {
                            self.open_connect_dialog();
                        }
                        response.on_hover_text("Change connection");
                    });
                });
            });
    }

    fn ui_banners(&mut self, ui: &mut Ui) {
        let theme = self.theme;
        if self.restarting {
            widgets::banner(
                ui,
                theme,
                Tone::Warning,
                "Restarting",
                Some("Waiting for the gateway to come back. The UI will reconnect automatically."),
                |_ui| {},
            );
        }
        match self.gateway.phase() {
            Phase::Connecting => {
                widgets::banner(
                    ui,
                    theme,
                    Tone::Info,
                    "Connecting",
                    Some(self.gateway.endpoint()),
                    |_ui| {},
                );
            }
            Phase::Syncing => {
                widgets::banner(
                    ui,
                    theme,
                    Tone::Info,
                    "Loading",
                    Some(
                        "Subscribed to updates; loading catalogs, services, configuration, and messages.",
                    ),
                    |_ui| {},
                );
            }
            Phase::Backoff => {
                let reason = self
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "connection lost".to_string());
                widgets::banner(
                    ui,
                    theme,
                    Tone::Error,
                    "Reconnecting",
                    Some(&format!(
                        "{reason}. Retrying automatically; data shown may be stale."
                    )),
                    |ui| {
                        if ui.button("Retry now").clicked() {
                            self.gateway.retry_now(Instant::now());
                        }
                        if ui.button("Change endpoint").clicked() {
                            self.open_connect_dialog();
                        }
                        #[cfg(target_arch = "wasm32")]
                        if ui
                            .button("Reload page")
                            .on_hover_text("Reload the browser app if reconnecting keeps failing")
                            .clicked()
                        {
                            crate::visibility::reload_page();
                        }
                    },
                );
            }
            Phase::Disconnected => {
                widgets::banner(
                    ui,
                    theme,
                    Tone::Warning,
                    "Disconnected",
                    Some("The UI is not connected to a gateway."),
                    |ui| {
                        if ui.button("Retry now").clicked() {
                            self.gateway.retry_now(Instant::now());
                        }
                        if ui.button("Change endpoint").clicked() {
                            self.open_connect_dialog();
                        }
                        #[cfg(target_arch = "wasm32")]
                        if ui
                            .button("Reload page")
                            .on_hover_text("Reload the browser app if reconnecting keeps failing")
                            .clicked()
                        {
                            crate::visibility::reload_page();
                        }
                    },
                );
            }
            Phase::Ready => {}
        }
        if self.protocol_mismatch {
            let versions = self
                .server
                .as_ref()
                .map(|server| server.api_version.as_str())
                .unwrap_or("unknown");
            widgets::banner(
                ui,
                theme,
                Tone::Error,
                "API version mismatch",
                Some(&format!(
                    "The gateway speaks API {versions}; this UI expects {EXPECTED_API_VERSION}. Some operations may fail."
                )),
                |_ui| {},
            );
        }
        if self.stale && !matches!(self.gateway.phase(), Phase::Backoff | Phase::Disconnected) {
            widgets::banner(
                ui,
                theme,
                Tone::Warning,
                "Stale data",
                Some(
                    "The connection was lost or changed. Data shown may be stale until loading finishes.",
                ),
                |ui| {
                    if ui.button("Refresh all").clicked() {
                        self.refresh_services();
                        self.refresh_config();
                        self.refresh_messages();
                    }
                },
            );
        }
    }

    fn ui_dialogs(&mut self, ctx: &Context) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut keep_open = true;
        views::dialogs::show(self, ctx, &mut dialog, &mut keep_open);
        // A handler may have opened a different dialog while this one was shown.
        if self.dialog.is_none() {
            self.dialog = keep_open.then_some(dialog);
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &Context, _frame: &mut Frame) {
        let now = Instant::now();
        self.now = Utc::now();
        self.check_visibility(now);

        let events = self.gateway.poll(now, &self.wake);
        for event in events {
            self.reduce(event, now);
        }

        if self.gateway.phase() == Phase::Ready
            && let Some(at) = self.discovery_poll_at
            && now >= at
        {
            if let Some(discovery) = &self.discovery.current
                && discovery.state == DiscoveryState::Running
            {
                let id = discovery.id;
                self.discovery_poll_at = Some(now + Duration::from_secs(1));
                self.rpc(
                    RequestTag::DiscoveryGet,
                    Method::DiscoveryGet,
                    json!({"id": id}),
                );
            } else {
                self.discovery_poll_at = None;
            }
        }

        if self.gateway.phase() == Phase::Ready && self.states_tab == StatesTab::Latest {
            if self.latest_poll_at.is_none() {
                self.latest_poll_at = Some(now + Duration::from_secs(1));
            }
            if self.latest_poll_at.is_some_and(|at| now >= at) {
                self.latest_poll_at = Some(now + Duration::from_secs(1));
                if !self.states.latest_loading {
                    self.refresh_states_latest_silent();
                }
            }
        } else {
            self.latest_poll_at = None;
        }

        self.toasts
            .retain(|entry| now.saturating_duration_since(entry.created) < Duration::from_secs(7));

        let mut delay = self
            .gateway
            .next_repaint(now)
            .unwrap_or(Duration::from_secs(1))
            .min(Duration::from_secs(1));
        if let Some(due) = self.messages.notification_due_at {
            delay = delay.min(due.saturating_duration_since(now));
        }
        ctx.request_repaint_after(delay);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut Frame) {
        #[cfg(target_arch = "wasm32")]
        crate::FIND_SHORTCUT_ACTIVE.store(
            self.tab == Tab::Messages && self.dialog.is_none(),
            std::sync::atomic::Ordering::Relaxed,
        );
        self.apply_theme_if_needed(ui.ctx());
        self.handle_shortcuts(ui.ctx());
        self.poll_message_requests(Instant::now());

        egui::Panel::top("hodeco-topbar").show(ui, |ui| self.ui_top_bar(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            self.ui_banners(ui);
            match self.tab {
                Tab::Services => self.ui_services_area(ui),
                Tab::Messages => self.ui_messages(ui),
                Tab::Tasks => self.ui_tasks_area(ui),
                Tab::States => self.ui_states_area(ui),
                Tab::Configuration => self.ui_configuration(ui),
                Tab::Server => self.ui_server(ui),
                Tab::Console => self.ui_console(ui),
            }
        });

        self.ui_dialogs(ui.ctx());
        let toasts: Vec<Toast> = self
            .toasts
            .iter()
            .map(|entry| entry.toast.clone())
            .collect();
        widgets::show_toasts(ui.ctx(), self.theme, &toasts);
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn intersect_values<T: PartialEq + Clone>(left: &[T], right: &[T]) -> (Vec<T>, bool) {
    if left.is_empty() {
        return (right.to_vec(), false);
    }
    if right.is_empty() {
        return (left.to_vec(), false);
    }
    let intersection: Vec<T> = left
        .iter()
        .filter(|value| right.contains(value))
        .cloned()
        .collect();
    let conflict = intersection.is_empty();
    (intersection, conflict)
}

fn intersect_services(
    left: &[ServiceRef],
    right: &[ServiceRef],
    services: &[ServiceInfo],
) -> (Vec<ServiceRef>, bool) {
    if left.is_empty() {
        return (right.to_vec(), false);
    }
    if right.is_empty() {
        return (left.to_vec(), false);
    }
    let intersection: Vec<ServiceRef> = left
        .iter()
        .filter(|value| {
            right
                .iter()
                .any(|candidate| model::refs_match(services, value, candidate))
        })
        .cloned()
        .collect();
    let conflict = intersection.is_empty();
    (intersection, conflict)
}

fn combined_search_filters(
    filters: &MessageFilters,
    options: &MessageFilters,
    services: &[ServiceInfo],
) -> Result<MessageFilters, String> {
    let (states, state_conflict) = intersect_values(&filters.states, &options.states);
    let (directions, direction_conflict) =
        intersect_values(&filters.directions, &options.directions);
    let (protocols, protocol_conflict) = intersect_values(&filters.protocols, &options.protocols);
    let (transports, transport_conflict) =
        intersect_values(&filters.transports, &options.transports);
    let (services, service_conflict) =
        intersect_services(&filters.services, &options.services, services);
    if state_conflict
        || direction_conflict
        || protocol_conflict
        || transport_conflict
        || service_conflict
    {
        return Err(
            "No message can match both the current Filters and the search Options.".to_string(),
        );
    }
    Ok(MessageFilters {
        states,
        directions,
        protocols,
        transports,
        services,
        payload_conditions: filters.payload_conditions.clone(),
    })
}

fn no_match_message(from_selection: bool, direction: SearchDirection) -> String {
    if !from_selection {
        return "No match in the filtered messages.".to_string();
    }
    match direction {
        SearchDirection::Next => {
            "No match after the current message. Clear the selection to search from the beginning."
                .to_string()
        }
        SearchDirection::Previous => {
            "No match before the current message. Clear the selection to search from the end."
                .to_string()
        }
    }
}

fn parse_console_params(text: &str) -> Result<Value, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_str(text) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(_) => Err("params must be a JSON object".to_string()),
        Err(error) => Err(format!("invalid JSON: {error}")),
    }
}

fn parse_result<T: DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("invalid response payload: {error}"))
}

pub(crate) fn tag_label(tag: &RequestTag) -> String {
    match tag {
        RequestTag::Subscribe => "subscription".to_string(),
        RequestTag::MessageFind { .. } => "messages.find".to_string(),
        RequestTag::MessageBatch { .. } => "messages.list (notifications)".to_string(),
        RequestTag::MessageAnchor { .. } => "messages.list (anchor)".to_string(),
        RequestTag::RawConsole => "console request".to_string(),
        other => other.method().as_str().to_string(),
    }
}

pub(crate) fn api_error_label(error: &ApiError) -> String {
    format!("{}: {}", error.code.as_str(), error.message)
}

pub(crate) fn service_status_label(state: ServiceState) -> &'static str {
    match state {
        ServiceState::Stopped => "Stopped",
        ServiceState::Starting => "Starting",
        ServiceState::Running => "Running",
        ServiceState::Error => "Error",
    }
}

pub(crate) fn message_states() -> &'static [MessageState] {
    &MESSAGE_STATES
}

#[cfg(test)]
mod tests {
    use super::*;
    use hodeco_codec::filter::{Includes, SerialFrameType, ZwaveFrameKind};

    fn message(index: u8) -> Message {
        Message {
            id: Uuid::new_v4(),
            time: Utc::now(),
            service: ServiceRef::Alias {
                alias: "ZW".to_string(),
            },
            state: MessageState::Incoming,
            payload: Base64Bytes::from(vec![index]),
        }
    }

    #[test]
    fn windows_keep_oldest_first_order_and_absolute_positions() {
        let mut messages = MessagesUi::default();
        let first = message(1);
        let second = message(2);
        messages.replace_window(0, vec![second.clone(), first.clone()], 20, 20);
        assert_eq!(
            messages
                .messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![first.id, second.id]
        );
        assert_eq!(messages.total, 20);
        assert_eq!(messages.store_total, 20);

        let page: Vec<Message> = (0..50).map(message).collect();
        messages.replace_window(100, page.clone(), 200, 200);
        assert_eq!(messages.window_offset, 100);
        messages.selected = Some(page[10].id);
        assert_eq!(messages.selected_row(), Some(110));
        assert_eq!(
            messages.message_at_global(110).map(|message| message.id),
            Some(page[10].id)
        );
        assert!(messages.message_at_global(99).is_none());
        assert!(messages.message_at_global(150).is_none());
    }

    #[test]
    fn cursor_row_scrolls_before_its_window_loads_and_resolves_after() {
        let mut messages = MessagesUi::default();
        let page: Vec<Message> = (0..50).map(message).collect();
        messages.replace_window(950, page.clone(), 1000, 1000);

        messages.cursor_row = Some(960);
        assert_eq!(
            messages.selected_row(),
            Some(960),
            "the table must scroll to a cursor row before it is loaded"
        );

        assert!(messages.resolve_cursor_selection());
        assert_eq!(messages.selected, Some(page[10].id));
        assert_eq!(messages.cursor_row, Some(960));
        assert_eq!(messages.selected_row(), Some(960));
    }

    #[test]
    fn cursor_row_stays_until_its_window_loads() {
        let mut messages = MessagesUi::default();
        let page: Vec<Message> = (0..50).map(message).collect();
        messages.replace_window(950, page, 1000, 1000);

        messages.cursor_row = Some(100);
        assert!(!messages.resolve_cursor_selection());
        assert_eq!(messages.cursor_row, Some(100));
        assert_eq!(messages.selected_row(), Some(100));
    }

    #[test]
    fn cursor_row_is_independent_of_the_loaded_window() {
        let mut messages = MessagesUi::default();
        let page: Vec<Message> = (0..50).map(message).collect();
        messages.replace_window(0, page.clone(), 1000, 1000);

        messages.cursor_row = Some(10);
        assert!(messages.resolve_cursor_selection());
        assert_eq!(messages.selected, Some(page[10].id));

        // Move the data window far away. The cursor remains absolute, so the
        // next navigation step starts from row 10, not from the new window.
        messages.replace_window(900, vec![message(1)], 1000, 1000);
        assert_eq!(messages.selected_row(), Some(10));
        messages.cursor_row = Some(11);
        assert_eq!(messages.selected_row(), Some(11));
    }

    #[test]
    fn cursor_row_survives_sync_until_its_window_loads() {
        let mut messages = MessagesUi::default();
        let page: Vec<Message> = (0..10).map(message).collect();
        messages.replace_window(0, page, 1000, 1000);

        let hit = message(200);
        messages.selected = Some(hit.id);
        messages.cursor_row = Some(500);
        messages.sync_cursor_to_selection();
        assert_eq!(messages.cursor_row, Some(500));
    }

    #[test]
    fn upsert_reorders_a_message_whose_timestamp_changed() {
        let mut messages = MessagesUi::default();
        let first = message(1);
        let second = message(2);
        messages.replace_window(0, vec![first.clone(), second.clone()], 2, 2);
        messages.selected = Some(first.id);
        messages.selected_message = Some(first.clone());

        let mut finalized = first;
        finalized.time = second.time + chrono::TimeDelta::seconds(1);
        messages.upsert_messages(&[finalized.clone()]);

        assert_eq!(messages.messages.len(), 2);
        assert_eq!(messages.messages[0].id, second.id);
        assert_eq!(messages.messages[1].id, finalized.id);
        assert_eq!(messages.selected, Some(finalized.id));
    }

    #[test]
    fn updates_and_drops_messages_by_id() {
        let mut messages = MessagesUi::default();
        let first = message(1);
        let second = message(2);
        messages.replace_window(0, vec![first.clone(), second.clone()], 2, 2);
        messages.selected = Some(first.id);
        messages.selected_message = Some(first.clone());

        let mut updated = first.clone();
        updated.state = MessageState::Outgoing;
        messages.upsert_messages(&[updated.clone()]);
        assert_eq!(messages.selected_message.as_ref(), Some(&updated));

        messages.remove_ids(&[first.id]);
        assert_eq!(messages.messages.len(), 1);
        assert!(messages.selected.is_none());
    }

    #[test]
    fn retention_drops_rows_older_than_the_retained_window() {
        let mut messages = MessagesUi::default();
        let mut first = message(1);
        first.time = Utc::now() - chrono::TimeDelta::seconds(2);
        let mut second = message(2);
        second.time = Utc::now() - chrono::TimeDelta::seconds(1);
        let third = message(3);
        messages.replace_window(
            0,
            vec![first.clone(), second.clone(), third.clone()],
            3,
            120,
        );
        messages.selected = Some(first.id);
        messages.selected_message = Some(first.clone());

        messages.retain_from(second.time);
        assert_eq!(
            messages
                .messages
                .iter()
                .map(|message| message.id)
                .collect::<Vec<_>>(),
            vec![second.id, third.id]
        );
        assert!(messages.selected.is_none());
        assert!(messages.selected_message.is_none());
    }

    #[test]
    fn filter_drafts_compile_frame_and_raw_conditions() {
        let frame = filter::FilterSpec {
            frame: ZwaveFrameKind::SendData,
            nodes: vec![2],
            includes: Includes {
                node: true,
                frame_type: true,
                serial_command: true,
                ..Includes::default()
            },
            ..filter::FilterSpec::default()
        };
        let raw = RawConditionDraft {
            leaves: vec![RawLeafDraft {
                anywhere: true,
                bytes: "01 02".to_string(),
                mask: "ff".to_string(),
                ..RawLeafDraft::default()
            }],
        };
        let zigbee = ZigbeeConditionDraft {
            command: Some(zigbee::EZSP_PERMIT_JOINING),
            params: "b4".to_string(),
            ..ZigbeeConditionDraft::default()
        };
        let draft = FilterDraft {
            payload_conditions: vec![
                PayloadCondition::new(PayloadConditionDraft::Frame(frame)),
                PayloadCondition::new(PayloadConditionDraft::Raw(raw)),
                PayloadCondition::new(PayloadConditionDraft::Zigbee(zigbee)),
            ],
            ..FilterDraft::default()
        };
        let expression = draft.payload_expr().unwrap().expect("expression");
        assert!(expression.matches(&[0x01, 0x13, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]));
        assert!(expression.matches(&[9, 1, 2]));
        assert!(expression.matches(&[0, 0, 1, 0x22, 0, 0xb4]));
        assert_eq!(draft.leaf_count(), 4);
    }

    #[test]
    fn disabled_payload_conditions_are_excluded_but_preserved() {
        let raw = |bytes: &str| {
            PayloadCondition::new(PayloadConditionDraft::Raw(RawConditionDraft {
                leaves: vec![RawLeafDraft {
                    offset: "0".to_string(),
                    bytes: bytes.to_string(),
                    ..RawLeafDraft::default()
                }],
            }))
        };
        let enabled = raw("01 02");
        let mut disabled = raw("03 04");
        disabled.enabled = false;
        let draft = FilterDraft {
            payload_conditions: vec![enabled, disabled],
            ..FilterDraft::default()
        };
        let expression = draft.payload_expr().unwrap().expect("expression");
        assert!(expression.matches(&[0x01, 0x02]));
        assert!(!expression.matches(&[0x03, 0x04]));
        assert_eq!(draft.leaf_count(), 1);
        assert_eq!(draft.byte_count(), 2);

        let filters = draft.to_filters().unwrap();
        assert_eq!(filters.count(), 1);
        assert!(!filters.is_empty());
        let reopened = FilterDraft::from_filters(&filters);
        assert_eq!(reopened.payload_conditions.len(), 2);
        assert!(!reopened.payload_conditions[1].enabled);

        let mut inactive = filters.clone();
        inactive.payload_conditions[0].enabled = false;
        assert_eq!(inactive.count(), 0);
        assert!(inactive.is_empty());
        assert!(inactive.payload_expr().unwrap().is_none());
    }

    #[test]
    fn message_payload_conditions_use_the_message_protocol() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        let zwave = hodeco_codec::builder::build_send_data(5, &[0x25, 0x01, 0xff], 1, 7)
            .expect("Z-Wave frame");
        let zigbee = zigbee::build_request(1, zigbee::EZSP_PERMIT_JOINING, &[180]);
        let message = |service: &str, payload: Vec<u8>| Message {
            id: Uuid::new_v4(),
            time: Utc::now(),
            service: ServiceRef::Alias {
                alias: service.to_string(),
            },
            state: MessageState::Incoming,
            payload: Base64Bytes::from(payload),
        };

        let zwave_message = message("ZW", zwave.clone());
        let editor = views::messages::condition_from_message(&demo.app, &zwave_message)
            .expect("Z-Wave condition");
        assert!(editor.recognition.is_none());
        let PayloadConditionDraft::Frame(spec) = &editor.draft else {
            panic!("expected a Z-Wave frame condition");
        };
        assert!(spec.includes.sof);
        assert!(spec.includes.frame_length);
        assert!(spec.includes.frame_type);
        assert!(spec.includes.serial_command);
        assert!(spec.includes.node);
        assert!(spec.includes.derived_length);
        assert!(spec.includes.command_class);
        assert!(spec.includes.command);
        assert!(spec.includes.command_data);
        assert!(spec.includes.tx_options);
        assert!(spec.includes.callback_id);
        assert!(spec.includes.checksum);
        assert!(spec.command_fields.values().all(|field| field.enabled));
        assert!(editor.draft.to_expr().unwrap().matches(zwave.as_slice()));

        let response = hodeco_codec::zwave::response(&[0x15, 0x03]);
        let response_message = message("ZW", response.clone());
        let editor = views::messages::condition_from_message(&demo.app, &response_message)
            .expect("serial frame condition");
        let PayloadConditionDraft::Frame(spec) = &editor.draft else {
            panic!("expected a serial frame condition");
        };
        assert_eq!(spec.frame, ZwaveFrameKind::Serial);
        assert_eq!(spec.serial_command, Some(0x15));
        assert_eq!(spec.serial_frame_type, SerialFrameType::Response);
        assert!(spec.includes.command_data);
        assert!(editor.draft.to_expr().unwrap().matches(response.as_slice()));

        let request = hodeco_codec::zwave::request(&[0x5a]);
        let request_message = message("ZW", request.clone());
        let editor = views::messages::condition_from_message(&demo.app, &request_message)
            .expect("parameterless serial frame condition");
        let PayloadConditionDraft::Frame(spec) = &editor.draft else {
            panic!("expected a serial frame condition");
        };
        assert_eq!(spec.frame, ZwaveFrameKind::Serial);
        assert_eq!(spec.serial_command, Some(0x5a));
        assert_eq!(spec.serial_frame_type, SerialFrameType::Request);
        assert!(!spec.includes.command_data);
        assert!(!spec.includes.derived_length);
        assert!(editor.draft.to_expr().unwrap().matches(request.as_slice()));

        let zigbee_message = message("ZB", zigbee.clone());
        let editor = views::messages::condition_from_message(&demo.app, &zigbee_message)
            .expect("ZigBee condition");
        assert!(matches!(editor.draft, PayloadConditionDraft::Zigbee(_)));
        assert!(editor.draft.to_expr().unwrap().matches(zigbee.as_slice()));

        let raw_message = message("HTTP", vec![0xaa, 0xbb]);
        let editor = views::messages::condition_from_message(&demo.app, &raw_message)
            .expect("raw condition");
        assert!(matches!(editor.draft, PayloadConditionDraft::Raw(_)));
        assert!(editor.draft.to_expr().unwrap().matches(&[0xaa, 0xbb]));

        demo.app.messages.filters.protocols = vec![hodeco_contract::catalog::PROTOCOL_ZWAVE];
        demo.app
            .add_message_filter_condition(&zwave_message, FilterDialogMode::SearchOptions);
        let Some(Dialog::MessageFilters(dialog)) = &demo.app.dialog else {
            panic!("filter dialog did not open");
        };
        assert_eq!(dialog.mode, FilterDialogMode::SearchOptions);
        assert!(dialog.pending_editor.is_some());
        assert_eq!(
            demo.app.messages.options_draft.protocols,
            Vec::<hodeco_contract::catalog::ProtocolId>::new()
        );
    }

    #[test]
    fn use_payload_menu_opens_a_prefilled_frame_condition_editor() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::Messages;
        demo.wait_for_messages(1);
        let services = demo.app.services.clone();
        let message = demo
            .app
            .messages
            .messages
            .iter()
            .find(|message| {
                !message.payload.as_slice().is_empty()
                    && model::find_service(&services, &message.service).is_some_and(|service| {
                        service.protocol == hodeco_contract::catalog::PROTOCOL_ZWAVE
                    })
            })
            .cloned()
            .expect("demo Z-Wave message");
        demo.app.messages.selected = Some(message.id);
        demo.app.messages.selected_message = Some(message);

        let output = demo.run(Vec::new());
        let menu = text_rect(&output, "Use payload");
        demo.click(menu.center());
        let output = demo.run(Vec::new());
        let add_filter = text_rect(&output, "Add to filters…");
        demo.click(add_filter.center());
        let mut output = demo.run(Vec::new());
        for _ in 0..3 {
            if !text_rects(&output, "Z-Wave frame condition").is_empty() {
                break;
            }
            output = demo.run(Vec::new());
        }
        assert!(
            !text_rects(&output, "Z-Wave frame condition").is_empty(),
            "frame condition editor was not rendered; texts: {:?}",
            output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(shape) => Some(shape.galley.text().to_string()),
                    _ => None,
                })
                .filter(|text| text.contains("condition") || text.contains("filters"))
                .collect::<Vec<_>>()
        );

        let Some(Dialog::MessageFilters(dialog)) = &demo.app.dialog else {
            panic!("filter dialog did not open");
        };
        assert_eq!(dialog.mode, FilterDialogMode::Filters);
        let editor = dialog.editor.as_ref().expect("condition editor");
        assert_eq!(editor.index, Some(0));
        assert!(
            matches!(editor.draft, PayloadConditionDraft::Frame(_)),
            "expected prefilled frame editor, got {:?}",
            editor.draft
        );
        let Some(Dialog::MessageFilters(dialog)) = &demo.app.dialog else {
            panic!("filter dialog did not open");
        };
        assert_eq!(
            dialog.editor.as_ref().and_then(|editor| editor.index),
            Some(0)
        );
        assert_eq!(demo.app.messages.draft.payload_conditions.len(), 1);
        assert!(
            matches!(
                demo.app.messages.draft.payload_conditions[0].draft,
                PayloadConditionDraft::Frame(_)
            ),
            "the new frame condition entry was not added to the draft"
        );

        let save = text_rect(&output, "Save condition");
        demo.click(save.center());
        let _ = demo.run(Vec::new());
        let Some(Dialog::MessageFilters(dialog)) = &demo.app.dialog else {
            panic!("filter dialog closed after saving the condition");
        };
        assert!(dialog.editor.is_none());
        assert_eq!(demo.app.messages.draft.payload_conditions.len(), 1);
        assert!(
            matches!(
                demo.app.messages.draft.payload_conditions[0].draft,
                PayloadConditionDraft::Frame(_)
            ),
            "the frame condition entry was not kept after saving"
        );
    }

    #[test]
    fn zigbee_condition_capabilities_follow_the_command() {
        let mut draft = ZigbeeConditionDraft {
            command: Some(zigbee::EZSP_INCOMING_MESSAGE_HANDLER),
            ..ZigbeeConditionDraft::default()
        };
        assert!(draft.supports_network());
        assert!(draft.supports_group());
        assert!(draft.supports_cluster());
        assert!(draft.supports_endpoint());
        assert!(draft.supports_zcl());

        draft.command = Some(zigbee::EZSP_PERMIT_JOINING);
        assert!(!draft.supports_network());
        assert!(!draft.supports_group());
        assert!(!draft.supports_cluster());
        assert!(!draft.supports_endpoint());
        assert!(!draft.supports_zcl());

        draft.command = Some(zigbee::EZSP_SEND_BROADCAST);
        assert!(draft.supports_network());
        assert!(draft.supports_cluster());
        assert!(draft.supports_endpoint());
        assert!(draft.supports_zcl());

        draft.command = Some(zigbee::EZSP_SEND_MULTICAST);
        assert!(!draft.supports_network());
        assert!(draft.supports_cluster());
        assert!(draft.supports_endpoint());
        assert!(draft.supports_zcl());
    }

    #[test]
    fn zigbee_condition_matches_extra_ezsp_fields() {
        let mut fields = BTreeMap::new();
        fields.insert(
            "duration".to_string(),
            ZigbeeFieldMatch {
                enabled: true,
                value: "180".to_string(),
            },
        );
        let draft = ZigbeeConditionDraft {
            command: Some(zigbee::EZSP_PERMIT_JOINING),
            ezsp_fields: fields,
            ..ZigbeeConditionDraft::default()
        };
        let expression = draft.to_expr().unwrap();
        assert!(expression.matches(&zigbee::build_request(
            0,
            zigbee::EZSP_PERMIT_JOINING,
            &[180]
        )));
    }

    #[test]
    fn zigbee_extra_fields_follow_command_layout() {
        let draft = ZigbeeConditionDraft {
            command: Some(zigbee::EZSP_SEND_UNICAST),
            ..ZigbeeConditionDraft::default()
        };
        let names: Vec<String> = draft
            .extra_field_candidates()
            .into_iter()
            .map(|field| field.name)
            .collect();
        assert!(names.contains(&"profileId".to_string()));
        assert!(names.contains(&"apsOptions".to_string()));
        assert!(!names.contains(&"clusterId".to_string()));
        assert!(!names.contains(&"messageContents".to_string()));
        assert!(!names.contains(&"status".to_string()));

        let response_draft = ZigbeeConditionDraft {
            command: Some(zigbee::EZSP_SEND_UNICAST),
            ezsp_response: true,
            ..ZigbeeConditionDraft::default()
        };
        let names: Vec<String> = response_draft
            .extra_field_candidates()
            .into_iter()
            .map(|field| field.name)
            .collect();
        assert!(names.contains(&"status".to_string()));
        assert!(names.contains(&"sequence".to_string()));
        assert!(!names.contains(&"profileId".to_string()));

        let response_draft = ZigbeeConditionDraft {
            command: Some(zigbee::EZSP_NETWORK_STATE),
            ..ZigbeeConditionDraft::default()
        };
        let names: Vec<String> = response_draft
            .extra_field_candidates()
            .into_iter()
            .map(|field| field.name)
            .collect();
        assert_eq!(names, vec!["status".to_string()]);
    }

    #[test]
    fn zigbee_condition_matches_multicast_group() {
        let draft = ZigbeeConditionDraft {
            command: Some(zigbee::EZSP_SEND_MULTICAST),
            group: "0001".to_string(),
            cluster: "0006".to_string(),
            ..ZigbeeConditionDraft::default()
        };
        let expression = draft.to_expr().unwrap();
        let zcl = [0x01, 0x01, 0x01];
        let mut params = vec![
            0x04,
            0x01,
            0x06,
            0x00,
            0x01,
            0x01,
            0x00,
            0x00,
            0x01,
            0x00,
            0x01,
            0x01,
            0x01,
            0x01,
            zcl.len() as u8,
        ];
        params.extend(zcl);
        let frame = zigbee::build_request(4, zigbee::EZSP_SEND_MULTICAST, &params);
        assert!(expression.matches(&frame));
    }

    #[test]
    fn zigbee_condition_matches_typed_zcl_fields() {
        let mut zcl_fields = BTreeMap::new();
        zcl_fields.insert(
            "level".to_string(),
            ZigbeeFieldMatch {
                enabled: true,
                value: "128".to_string(),
            },
        );
        zcl_fields.insert(
            "transitionTime".to_string(),
            ZigbeeFieldMatch {
                enabled: true,
                value: "2".to_string(),
            },
        );
        let draft = ZigbeeConditionDraft {
            command: Some(zigbee::EZSP_SEND_UNICAST),
            network: "1234".to_string(),
            cluster: "0008".to_string(),
            endpoint: "01".to_string(),
            zcl_command: Some(0x00),
            zcl_fields,
            ..ZigbeeConditionDraft::default()
        };
        let expression = draft.to_expr().unwrap();
        let zcl = [0x01, 0x00, 0x00, 0x80, 0x02, 0x00];
        let mut params = vec![
            0x00,
            0x34,
            0x12,
            0x04,
            0x01,
            0x08,
            0x00,
            0x01,
            0x01,
            0x00,
            0x00,
            0x00,
            0x00,
            0x01,
            0x01,
            zcl.len() as u8,
        ];
        params.extend(zcl);
        let frame = zigbee::build_request(7, zigbee::EZSP_SEND_UNICAST, &params);
        assert!(expression.matches(&frame));

        let mut wrong = frame.clone();
        wrong[24] = 100;
        assert!(!expression.matches(&wrong));
    }

    #[test]
    fn zigbee_condition_matches_general_zcl_command() {
        let draft = ZigbeeConditionDraft {
            command: Some(zigbee::EZSP_SEND_UNICAST),
            network: "1234".to_string(),
            cluster: "0006".to_string(),
            endpoint: "01".to_string(),
            zcl_general: true,
            zcl_command: Some(0x0a),
            zcl_direction_to_client: true,
            zcl_payload: "00 01 00".to_string(),
            ..ZigbeeConditionDraft::default()
        };
        let expression = draft.to_expr().unwrap();
        let zcl = [0x08, 0x00, 0x0a, 0x00, 0x01, 0x00];
        let mut params = vec![
            0x00,
            0x34,
            0x12,
            0x04,
            0x01,
            0x06,
            0x00,
            0x01,
            0x01,
            0x00,
            0x00,
            0x00,
            0x00,
            0x01,
            0x01,
            zcl.len() as u8,
        ];
        params.extend(zcl);
        let frame = zigbee::build_request(7, zigbee::EZSP_SEND_UNICAST, &params);
        assert!(expression.matches(&frame));
        let wrong = ZigbeeConditionDraft {
            zcl_direction_to_client: false,
            ..draft
        };
        assert!(wrong.to_expr().is_err());
    }

    #[test]
    fn empty_console_params_mean_an_empty_object() {
        assert_eq!(parse_console_params("").unwrap(), json!({}));
        assert_eq!(parse_console_params("  \n ").unwrap(), json!({}));
        assert_eq!(
            parse_console_params(" {\"limit\": 1} ").unwrap(),
            json!({"limit": 1})
        );
        assert!(parse_console_params("[]").is_err());
        assert!(parse_console_params("{").is_err());
    }

    #[test]
    fn reconnect_reset_preserves_filters_and_search_text() {
        let mut messages = MessagesUi::default();
        messages.filters.states = vec![MessageState::Incoming];
        messages.options.protocols = vec![hodeco_contract::catalog::PROTOCOL_ZWAVE];
        messages.search = "hodeco".to_string();
        messages.search_mode = model::PayloadMode::Binary;
        messages.reset();
        assert_eq!(messages.filters.states, vec![MessageState::Incoming]);
        assert_eq!(
            messages.options.protocols,
            vec![hodeco_contract::catalog::PROTOCOL_ZWAVE]
        );
        assert_eq!(messages.search, "hodeco");
        assert_eq!(messages.search_mode, model::PayloadMode::Binary);
        assert!(messages.messages.is_empty());
        assert!(messages.loading);
    }

    #[test]
    fn metadata_intersection_and_no_match_messages() {
        let filters = MessageFilters {
            states: vec![MessageState::Incoming, MessageState::Outgoing],
            ..Default::default()
        };
        let options = MessageFilters {
            states: vec![MessageState::Incoming],
            ..Default::default()
        };
        let combined = combined_search_filters(&filters, &options, &[]).unwrap();
        assert_eq!(combined.states, vec![MessageState::Incoming]);

        let conflict = combined_search_filters(
            &filters,
            &MessageFilters {
                states: vec![MessageState::OutgoingTimedOut],
                ..Default::default()
            },
            &[],
        );
        assert!(conflict.is_err());
        assert!(no_match_message(true, SearchDirection::Next).contains("after"));
        assert!(no_match_message(true, SearchDirection::Previous).contains("before"));
        assert_eq!(
            no_match_message(false, SearchDirection::Next),
            "No match in the filtered messages."
        );
    }

    struct DemoUi {
        ctx: egui::Context,
        app: App,
        frame: Frame,
    }

    impl DemoUi {
        fn new() -> Self {
            let ctx = egui::Context::default();
            let creation = eframe::CreationContext::_new_kittest(ctx.clone());
            let app = App::new(
                &creation,
                Startup {
                    endpoint: String::new(),
                    demo: true,
                },
            );
            Self {
                ctx,
                app,
                frame: eframe::Frame::_new_kittest(),
            }
        }

        fn run(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            use eframe::App as _;

            self.app.logic(&self.ctx, &mut self.frame);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = self
                .ctx
                .run_ui(input, |ui| self.app.ui(ui, &mut self.frame));
            output.textures_delta.clear();
            output
        }

        fn click(&mut self, pos: egui::Pos2) {
            let _ = self.run(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ]);
            let _ = self.run(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }]);
        }

        fn wait_until_ready(&mut self) {
            for _ in 0..200 {
                let _ = self.run(Vec::new());
                if self.app.gateway.phase() == Phase::Ready
                    && !self.app.protocols.is_empty()
                    && !self.app.transports.is_empty()
                {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!(
                "demo gateway did not become ready: phase={:?}, protocols={}, transports={}",
                self.app.gateway.phase(),
                self.app.protocols.len(),
                self.app.transports.len()
            );
        }

        fn wait_for_params(&mut self, key: &(ProtocolId, TransportId)) {
            for _ in 0..50 {
                let _ = self.run(Vec::new());
                if self.app.protocol_params.contains_key(key)
                    || self.app.protocol_params_errors.contains_key(key)
                {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(
                self.app.protocol_params.contains_key(key),
                "parameter definitions did not load: {:?}",
                self.app.protocol_params_errors.get(key)
            );
        }

        fn wait_for_messages(&mut self, minimum: usize) {
            for _ in 0..100 {
                let _ = self.run(Vec::new());
                if !self.app.messages.loading && self.app.messages.messages.len() >= minimum {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!(
                "demo messages did not load: loading={}, len={}, minimum={minimum}",
                self.app.messages.loading,
                self.app.messages.messages.len()
            );
        }

        fn click_dialog_submit(&mut self) {
            let output = self.run(Vec::new());
            let mut buttons = text_rects(&output, "Add service");
            buttons.sort_by(|a, b| a.center().y.total_cmp(&b.center().y));
            let submit = buttons.last().expect("dialog submit button");
            self.click(submit.center());
        }

        /// Runs frames until `text` keeps the same position between two frames.
        fn stable_text_rect(&mut self, text: &str) -> egui::Rect {
            let mut previous = None;
            for _ in 0..40 {
                let output = self.run(Vec::new());
                let rect = text_rect(&output, text);
                if previous.is_some_and(|previous: egui::Rect| {
                    (previous.center() - rect.center()).length() < 0.1
                }) {
                    return rect;
                }
                previous = Some(rect);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            previous.expect("text was never painted")
        }

        /// Submits the open Add service dialog, waiting for its parameter
        /// definitions first, and asserts that the service appears.
        fn submit_add_service(&mut self, entry: &str) {
            let Some(Dialog::AddService(dialog)) = &mut self.app.dialog else {
                panic!("the Add service dialog is not open");
            };
            assert_eq!(dialog.entry, entry);
            let key = (dialog.protocol, dialog.transport);

            self.wait_for_params(&key);
            self.click_dialog_submit();

            for _ in 0..50 {
                let _ = self.run(Vec::new());
                if self
                    .app
                    .services
                    .iter()
                    .any(|service| service.entry == entry)
                {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("the service was not added; dialog = {:?}", self.app.dialog);
        }
    }

    fn text_rects(output: &egui::FullOutput, text: &str) -> Vec<egui::Rect> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(shape) if shape.galley.text() == text => {
                    Some(clipped.shape.visual_bounding_rect())
                }
                _ => None,
            })
            .collect()
    }

    fn text_rect(output: &egui::FullOutput, text: &str) -> egui::Rect {
        text_rects(output, text)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no text shape {text:?}"))
    }

    fn key_event(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }
    }

    #[test]
    fn returning_to_a_visible_tab_replaces_the_socket_and_clears_volatile_state() {
        let ctx = egui::Context::default();
        let creation = eframe::CreationContext::_new_kittest(ctx);
        let mut app = App::new(
            &creation,
            Startup {
                endpoint: "ws://127.0.0.1:1/api/ws".to_string(),
                demo: false,
            },
        );
        app.last_loaded = Some(Utc::now());
        app.messages.messages.push(message(1));
        app.messages.loading = true;

        app.resume_from_visibility(Instant::now());

        assert_eq!(app.gateway.phase(), Phase::Disconnected);
        assert_eq!(app.gateway.endpoint(), "ws://127.0.0.1:1/api/ws");
        assert!(app.messages.messages.is_empty());
        assert!(!app.messages.loading);
        assert!(app.stale);
        assert!(
            app.last_error
                .as_deref()
                .is_some_and(|reason| reason.contains("tab"))
        );
    }

    #[test]
    fn switching_endpoints_clears_gateway_scoped_state() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.messages.messages.push(message(1));
        demo.app.tasks.loading = true;
        demo.app.schedules.loading = true;
        demo.app.commands.loading = true;
        demo.app.runs.loading = true;
        demo.app.states.loading = true;
        demo.app.config_ui.error = Some("old gateway".to_string());
        demo.app.protocol_params.insert((1, 1), Vec::new());
        demo.app.catalog_params.insert((1, 1), Vec::new());
        demo.app.pending_tab = Some(Tab::Messages);

        demo.app.connect("", true).unwrap();

        assert!(demo.app.messages.messages.is_empty());
        assert!(!demo.app.tasks.loading);
        assert!(!demo.app.schedules.loading);
        assert!(!demo.app.commands.loading);
        assert!(!demo.app.runs.loading);
        assert!(!demo.app.states.loading);
        assert!(demo.app.config_ui.error.is_none());
        assert!(demo.app.protocol_params.is_empty());
        assert!(demo.app.catalog_params.is_empty());
        assert!(demo.app.pending_tab.is_none());
    }

    #[test]
    fn visibility_resume_keeps_demo_mode_untouched() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        let before = demo.app.messages.messages.clone();

        demo.app.resume_from_visibility(Instant::now());

        assert_eq!(demo.app.messages.messages, before);
        assert_ne!(demo.app.gateway.phase(), Phase::Disconnected);
    }

    #[test]
    fn home_scrolls_to_the_cursor_row_before_its_window_loads() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::Messages;
        demo.wait_for_messages(1);
        // Keep the key press from starting a real window request so the test
        // observes the frame where only the pending row exists.
        demo.app.messages.loading = true;
        demo.app.messages.total = 1000;
        demo.app.messages.store_total = 1000;
        demo.app.messages.window_offset = 950;
        demo.app.messages.messages = (0..50).map(message).collect();
        demo.app.messages.at_bottom = false;
        demo.app.messages.selected = demo.app.messages.messages.last().map(|message| message.id);
        demo.app.messages.selected_message = demo.app.messages.messages.last().cloned();
        demo.app.messages.scroll_to_selected = true;
        for _ in 0..20 {
            let _ = demo.run(Vec::new());
        }
        // Arm list keyboard navigation and clear any widget focus, as a user
        // would by clicking a row.
        demo.click(egui::pos2(60.0, 500.0));
        let _ = demo.run(Vec::new());

        let _ = demo.run(vec![key_event(egui::Key::Home)]);
        for _ in 0..20 {
            let _ = demo.run(Vec::new());
        }

        assert_eq!(demo.app.messages.cursor_row, Some(0));
        let output = demo.run(Vec::new());
        assert!(
            text_rects(&output, "Loading…").len() > 1,
            "Home did not scroll to the pending first row"
        );
    }

    #[test]
    fn send_again_opens_a_structured_builder_for_demo_send_data() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::Messages;
        demo.wait_for_messages(1);
        let message = demo
            .app
            .messages
            .messages
            .iter()
            .find(|message| message.payload.as_slice().get(3) == Some(&0x13))
            .cloned()
            .expect("demo send data message");
        demo.app.open_message_builder(&message);
        let Some(Dialog::Builder(builder)) = &demo.app.dialog else {
            panic!("send again did not open the builder");
        };
        assert_eq!(
            builder.operation,
            views::builder::BuilderOperation::SerialCommand(0x13)
        );
    }

    #[test]
    fn send_again_opens_the_builder_for_demo_reports_and_version() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::Messages;
        demo.wait_for_messages(1);
        let messages = demo.app.messages.messages.clone();
        let find = |command: u8| {
            messages
                .iter()
                .find(|message| message.payload.as_slice().get(3) == Some(&command))
                .cloned()
                .expect("demo message")
        };

        let version = find(0x15);
        demo.app.open_message_builder(&version);
        let Some(Dialog::Builder(builder)) = &demo.app.dialog else {
            panic!("version did not open the builder");
        };
        assert_eq!(
            builder.operation,
            views::builder::BuilderOperation::SerialCommand(0x15)
        );

        let report = find(0x04);
        demo.app.open_message_builder(&report);
        let Some(Dialog::Builder(builder)) = &demo.app.dialog else {
            panic!("report did not open the builder");
        };
        assert_eq!(
            builder.operation,
            views::builder::BuilderOperation::SerialCommand(0x13)
        );
    }

    #[test]
    fn search_selects_an_unloaded_message_without_truncating_the_list() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::Messages;
        demo.wait_for_messages(5);
        let all = demo.app.messages.messages.clone();
        assert!(all.len() > 4, "demo messages did not load");
        // Keep only the newest two rows loaded. The search target comes from
        // the older part, so the find result has to load an anchor window.
        let target = all[..all.len() - 2]
            .iter()
            .find(|candidate| {
                let needle = candidate.payload.as_slice();
                !needle.is_empty()
                    && needle.len() <= 64
                    && all.iter().all(|other| {
                        other.id == candidate.id
                            || !other
                                .payload
                                .as_slice()
                                .windows(needle.len())
                                .any(|window| window == needle)
                    })
            })
            .cloned()
            .expect("a unique demo payload");
        let total = demo.app.messages.total;
        let keep = all.len() - 2;
        demo.app.messages.messages = all[keep..].to_vec();
        demo.app.messages.window_offset = total.saturating_sub(2);
        demo.app.messages.total = total;
        demo.app.messages.store_total = total;
        demo.app.messages.clear_selection();
        demo.app.messages.search = hodeco_codec::hex::spaced_hex(target.payload.as_slice());
        demo.app.messages.search_mode = model::PayloadMode::Binary;

        demo.app.find_message(SearchDirection::Next);
        for _ in 0..200 {
            let _ = demo.run(Vec::new());
            if !demo.app.messages.searching
                && demo.app.messages.selected == Some(target.id)
                && demo.app.messages.message_by_id(target.id).is_some()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert_eq!(
            demo.app.messages.selected,
            Some(target.id),
            "search should select the unloaded target, not the first loaded row"
        );
        assert!(
            demo.app.messages.message_by_id(target.id).is_some(),
            "the anchor window should load the target"
        );
        let row = demo.app.messages.cursor_row.expect("search cursor row");
        assert_eq!(
            demo.app
                .messages
                .message_at_global(row as usize)
                .map(|message| message.id),
            Some(target.id),
            "the cursor must point at the search hit"
        );
        assert!(
            demo.app.messages.total >= total,
            "anchoring must keep the full list total"
        );
    }

    #[test]
    fn message_selection_stays_visible_when_the_detail_pane_opens() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::Messages;
        demo.wait_for_messages(1);
        let last = demo
            .app
            .messages
            .messages
            .last()
            .cloned()
            .expect("demo messages");
        demo.app.messages.selected = Some(last.id);
        demo.app.messages.selected_message = Some(last);
        for _ in 0..10 {
            let _ = demo.run(Vec::new());
        }
        let selected = demo.app.messages.selected_row().expect("selection");
        assert!(
            selected >= demo.app.messages.visible_start as usize,
            "selected row {selected} scrolled out of the visible range starting at {}",
            demo.app.messages.visible_start
        );
    }

    #[test]
    fn virtualized_message_table_fills_the_available_height() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::Messages;
        demo.app.messages.loading = false;
        demo.app.messages.window_loading = false;
        demo.app.messages.total = 1000;
        demo.app.messages.store_total = 1000;
        demo.app.messages.window_offset = 950;
        demo.app.messages.messages = vec![message(1)];
        demo.app.messages.at_bottom = false;
        demo.app.messages.scroll_to_bottom = false;
        demo.app.messages.scroll_to_selected = false;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut output = demo.ctx.run_ui(input, |ui| {
            use eframe::App as _;
            demo.app.ui(ui, &mut demo.frame);
        });
        output.textures_delta.clear();
        let loading = text_rects(&output, "Loading…");
        assert!(
            loading.len() > 1,
            "only {} virtualized loading row(s) were painted",
            loading.len()
        );
        let bottom = loading
            .iter()
            .map(|rect| rect.max.y)
            .fold(0.0_f32, f32::max);
        assert!(
            bottom > 760.0,
            "message table stops at y={bottom}, leaving the bottom of the 800 px window empty"
        );
    }

    #[test]
    fn notification_batch_total_never_hides_loaded_rows() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.messages.window_offset = 100;
        demo.app.messages.messages = vec![message(1), message(2), message(3)];
        demo.app.messages.at_bottom = true;
        demo.app.messages.total = 103;
        let latest = message(4);
        demo.app.apply_notification_batch(MessagesListResult {
            services: vec![hodeco_contract::domain::ServiceKey {
                protocol: hodeco_contract::catalog::PROTOCOL_ZWAVE,
                transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
                entry: "COM4".to_string(),
            }],
            messages: vec![hodeco_contract::api::rows::MessageRow {
                id: latest.id,
                time: latest.time,
                service: 0,
                state: latest.state,
                payload: latest.payload,
            }],
            total: 1,
            store_total: 104,
        });
        assert!(
            demo.app.messages.total >= 4,
            "a one-ID batch collapsed the list total to {}",
            demo.app.messages.total
        );
    }

    #[test]
    fn task_editor_tree_renders_one_action_detail() {
        let mut demo = DemoUi::new();
        let task = TaskDefinition {
            id: "tree-test".to_string(),
            name: "Tree test".to_string(),
            actions: vec![hodeco_contract::domain::TaskAction {
                id: "action-1".to_string(),
                kind: ActionKind::Command(hodeco_contract::domain::CommandAction {
                    command: "echo".to_string(),
                    args: Vec::new(),
                    output: hodeco_contract::domain::OutputMode::Ignore,
                }),
            }],
            ..TaskDefinition::default()
        };
        demo.app.tab = Tab::Tasks;
        demo.app.open_task_editor(Some(task));
        demo.app
            .tasks
            .editor
            .as_mut()
            .expect("task editor")
            .select_action(0);

        let output = demo.run(Vec::new());
        let action = text_rect(&output, "1. action-1");
        let triggers = text_rect(&output, "Triggers");
        assert!(
            action.left() > triggers.left() + 8.0,
            "action rows must be indented below section labels"
        );
        let add_action = text_rect(&output, "+ Add action");
        let action_card = text_rect(&output, "Action 1");
        assert!(
            add_action.bottom() < action_card.top(),
            "the add action bar must sit above the selected item"
        );
    }

    #[test]
    fn state_editor_tree_renders_target_and_probe_details() {
        use hodeco_contract::domain::{StateProbe, StateTarget};

        let mut demo = DemoUi::new();
        let state = StateDefinition {
            id: "tree-state".to_string(),
            name: "Tree state".to_string(),
            targets: vec![StateTarget {
                id: "t1".to_string(),
                name: "Kitchen".to_string(),
                service: ServiceRef::Alias {
                    alias: "ZW".to_string(),
                },
                addresses: vec!["5".to_string()],
                interval: Some(HumanDuration::from_std(Duration::from_secs(15))),
                deprioritize_on_update: false,
                probes: vec![StateProbe {
                    id: "p1".to_string(),
                    name: "Relay".to_string(),
                    request: None,
                    responses: Vec::new(),
                    updates: Vec::new(),
                }],
            }],
            ..StateDefinition::default()
        };
        demo.app.tab = Tab::States;
        demo.app.open_state_editor(Some(state));

        let output = demo.run(Vec::new());
        let targets = text_rect(&output, "Targets & probes");
        let history = text_rect(&output, "History");
        let kitchen = text_rect(&output, "Kitchen");
        let relay = text_rect(&output, "Relay");
        assert!(
            (targets.left() - history.left()).abs() <= 2.0,
            "section labels must share the same left edge: targets={targets:?} history={history:?}"
        );
        assert!(
            kitchen.left() > history.left() + 8.0,
            "targets must be indented below section labels"
        );
        assert!(
            relay.left() > kitchen.left() + 8.0,
            "probes must be indented below targets"
        );

        demo.app
            .states
            .editor
            .as_mut()
            .expect("state editor")
            .select_target(0);
        let output = demo.run(Vec::new());
        let add_target = text_rect(&output, "+ Add target");
        let remove_target = text_rect(&output, "Remove target");
        let _ = text_rect(&output, "+ Add probe");
        assert!(
            add_target.bottom() < remove_target.top(),
            "the add target bar must sit above the selected target"
        );

        demo.app
            .states
            .editor
            .as_mut()
            .expect("state editor")
            .select_probe(0, 0);
        let output = demo.run(Vec::new());
        let add_probe = text_rect(&output, "+ Add probe");
        let remove_probe = text_rect(&output, "Remove probe");
        let _ = text_rect(&output, "+ Add target");
        assert!(
            add_probe.bottom() < remove_probe.top(),
            "the add probe bar must sit above the selected probe"
        );
    }

    #[test]
    fn state_collectors_keep_the_action_column_visible() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::States;
        for _ in 0..100 {
            let _ = demo.run(Vec::new());
            if !demo.app.states.states.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            !demo.app.states.states.is_empty(),
            "demo state collectors did not load"
        );

        let output = demo.run(Vec::new());
        let action = text_rect(&output, "Actions");
        assert!(
            action.left() >= 0.0 && action.right() <= 1280.0,
            "the collector Actions column must be fully visible: {action:?}"
        );
        let delete = text_rects(&output, "Delete")
            .into_iter()
            .find(|rect| rect.right() <= 1280.0)
            .expect("a Delete action must be visible");
        assert!(
            delete.left() >= 0.0,
            "the Delete action must start inside the window: {delete:?}"
        );
    }

    #[test]
    fn state_latest_keeps_the_action_column_visible() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::States;
        demo.app.request_states_tab(StatesTab::Latest);
        for _ in 0..100 {
            let _ = demo.run(Vec::new());
            if !demo.app.states.latest.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            !demo.app.states.latest.is_empty(),
            "demo state values did not load"
        );

        let output = demo.run(Vec::new());
        let action = text_rect(&output, "Action");
        assert!(
            action.left() >= 0.0 && action.right() <= 1280.0,
            "the Action column must be fully visible: {action:?}"
        );
        let poll = text_rects(&output, "Poll")
            .into_iter()
            .find(|rect| rect.right() <= 1280.0)
            .expect("a Poll action must be visible");
        assert!(
            poll.left() >= 0.0,
            "the Poll action must start inside the window: {poll:?}"
        );
    }

    #[test]
    fn trigger_payload_filter_recognizes_only_on_demand() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        for _ in 0..40 {
            let _ = demo.run(Vec::new());
            if !demo.app.tasks.tasks.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let task = demo
            .app
            .tasks
            .tasks
            .iter()
            .find(|info| info.task.id == "porch-switch")
            .map(|info| info.task.clone())
            .expect("porch-switch demo task");
        let trigger_index = task
            .triggers
            .iter()
            .position(|trigger| {
                matches!(
                    trigger,
                    hodeco_contract::domain::TaskTrigger::Message(message)
                        if message.payload.is_some()
                )
            })
            .expect("the demo task should have a payload-filter trigger");
        demo.app.tab = Tab::Tasks;
        demo.app.open_task_editor(Some(task));
        demo.app
            .tasks
            .editor
            .as_mut()
            .expect("task editor")
            .select_trigger(trigger_index);

        let output = demo.run(Vec::new());
        let edit = text_rect(&output, "Edit filter…");
        demo.click(edit.center());
        let mut output = demo.run(Vec::new());
        let dialog = demo
            .app
            .tasks
            .editor
            .as_ref()
            .and_then(|editor| editor.payload_filter.as_ref())
            .expect("payload filter dialog");
        assert_eq!(
            dialog.draft.payload_conditions.len(),
            3,
            "the demo trigger should expose three byte-range conditions"
        );
        assert!(
            dialog
                .draft
                .payload_conditions
                .iter()
                .all(|condition| matches!(condition.draft, PayloadConditionDraft::Raw(_))),
            "opening the filter must keep every condition raw"
        );
        assert!(dialog.condition_editor.is_none());

        let mut recognize_buttons = text_rects(&output, "Recognize Z-Wave…");
        recognize_buttons.sort_by(|left, right| left.center().y.total_cmp(&right.center().y));
        demo.click(
            recognize_buttons
                .first()
                .expect("Recognize Z-Wave… button")
                .center(),
        );
        output = demo.run(Vec::new());
        let editor = demo
            .app
            .tasks
            .editor
            .as_ref()
            .and_then(|editor| editor.payload_filter.as_ref())
            .and_then(|dialog| dialog.condition_editor.as_ref())
            .expect("condition editor");
        let recognition = editor.recognition.as_ref().expect("recognition chooser");
        assert_eq!(recognition.candidates.len(), 2);
        assert!(!text_rects(&output, "Stored byte matches").is_empty());

        let use_selected = text_rect(&output, "Use selected");
        demo.click(use_selected.center());
        output = demo.run(Vec::new());
        let editor = demo
            .app
            .tasks
            .editor
            .as_ref()
            .and_then(|editor| editor.payload_filter.as_ref())
            .and_then(|dialog| dialog.condition_editor.as_ref())
            .expect("condition editor");
        assert!(editor.recognition.is_none());
        assert!(matches!(editor.draft, PayloadConditionDraft::Frame(_)));

        let save = text_rect(&output, "Save condition");
        demo.click(save.center());
        let _ = demo.run(Vec::new());
        let dialog = demo
            .app
            .tasks
            .editor
            .as_ref()
            .and_then(|editor| editor.payload_filter.as_ref())
            .expect("payload filter dialog");
        assert!(dialog.condition_editor.is_none());
        assert!(matches!(
            dialog
                .draft
                .payload_conditions
                .first()
                .map(|condition| &condition.draft),
            Some(PayloadConditionDraft::Frame(_))
        ));
    }

    #[test]
    fn zigbee_filter_falls_back_to_all_zigbee_services() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();

        let services = views::messages::zigbee_filter_services(&demo.app, &[]);
        assert!(!services.is_empty(), "no ZigBee service found");
        let keys: Vec<String> = services
            .iter()
            .flat_map(|service| model::entity_service_keys(&demo.app.services, service))
            .collect();
        let devices = views::messages::zigbee_known_devices(&keys);
        assert!(
            devices.iter().any(|(nwk, _, _)| *nwk == 0x1234),
            "known devices were empty: {devices:?}"
        );
    }

    #[test]
    fn zwave_filter_known_nodes_fall_back_to_all_zwave_services() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();

        let nodes = views::messages::zwave_known_nodes(&demo.app, &[]);
        assert!(
            nodes.iter().any(|(node, _)| *node == 3),
            "known nodes were empty: {nodes:?}"
        );
    }

    #[test]
    fn demo_services_add_service_opens_the_dialog() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();

        let output = demo.run(Vec::new());
        demo.click(text_rect(&output, "Add service").center());

        assert!(
            matches!(demo.app.dialog, Some(Dialog::AddService(_))),
            "the Add service dialog did not open"
        );

        let _ = demo.run(vec![egui::Event::PointerMoved(egui::pos2(4.0, 4.0))]);
        assert!(
            matches!(demo.app.dialog, Some(Dialog::AddService(_))),
            "the Add service dialog closed immediately"
        );
    }

    #[test]
    fn demo_services_add_service_dialog_adds_a_service() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();

        let output = demo.run(Vec::new());
        demo.click(text_rect(&output, "Add service").center());
        let Some(Dialog::AddService(dialog)) = &mut demo.app.dialog else {
            panic!("the Add service dialog did not open");
        };
        dialog.entry = "COM6".to_string();
        demo.submit_add_service("COM6");
    }

    #[test]
    fn demo_add_service_failure_is_visible_in_the_footer() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();

        let output = demo.run(Vec::new());
        demo.click(text_rect(&output, "Add service").center());
        let Some(Dialog::AddService(dialog)) = &mut demo.app.dialog else {
            panic!("the Add service dialog did not open");
        };
        // COM4 is already configured in the demo fixtures.
        dialog.entry = "COM4".to_string();
        let key = (dialog.protocol, dialog.transport);

        demo.wait_for_params(&key);
        let cancel_before = demo.stable_text_rect("Cancel");
        demo.click_dialog_submit();

        let mut previous = None;
        for _ in 0..80 {
            let output = demo.run(Vec::new());
            let Some(Dialog::AddService(dialog)) = &demo.app.dialog else {
                panic!("the Add service dialog closed after a failed add");
            };
            let Some(error) = &dialog.error else {
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
            };
            let cancel = text_rect(&output, "Cancel");
            let stable = previous.is_some_and(|previous: egui::Rect| {
                (previous.center() - cancel.center()).length() < 0.1
            });
            previous = Some(cancel);
            if !stable {
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
            }
            let footer_error = text_rects(&output, error).into_iter().find(|rect| {
                rect.top() < cancel.bottom()
                    && rect.bottom() > cancel.top()
                    && rect.right() <= cancel.left() + 1.0
            });
            assert!(
                footer_error.is_some(),
                "the add error was not painted beside the footer actions: {error:?}"
            );
            assert!(
                (cancel_before.center() - cancel.center()).length() < 1.0,
                "the footer actions moved when the error appeared: before={cancel_before:?} after={cancel:?}"
            );
            return;
        }
        panic!("the add error did not arrive");
    }

    fn drag_select(demo: &mut DemoUi, rect: egui::Rect) {
        let start = egui::pos2(rect.left() + 1.0, rect.center().y);
        let end = egui::pos2(rect.right() - 1.0, rect.center().y);
        let modifiers = egui::Modifiers::default();
        let _ = demo.run(vec![
            egui::Event::PointerMoved(start),
            egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            },
        ]);
        let _ = demo.run(vec![
            egui::Event::PointerMoved(end),
            egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            },
        ]);
        let _ = demo.run(Vec::new());
    }

    fn copy_text(output: &egui::FullOutput) -> Option<String> {
        output.platform_output.commands.iter().find_map(|command| {
            if let egui::OutputCommand::CopyText(text) = command {
                Some(text.clone())
            } else {
                None
            }
        })
    }

    #[test]
    fn message_table_and_context_text_supports_copy() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::Messages;

        let mut output = demo.run(Vec::new());
        for _ in 0..40 {
            if !demo.app.messages.messages.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            output = demo.run(Vec::new());
        }
        // Table labels are selectable and copy with Ctrl+C.
        let header_rect = text_rect(&output, "Time");
        drag_select(&mut demo, header_rect);
        let copy = demo.run(vec![egui::Event::Copy]);
        assert_eq!(copy_text(&copy).as_deref(), Some("Time"));

        // A plain click still selects the row even though the label consumed it.
        demo.click(egui::pos2(60.0, 500.0));
        let _ = demo.run(Vec::new());
        assert!(demo.app.messages.selected.is_some());

        // The bottom context pane supports the same drag-and-copy flow.
        let rect = text_rect(&demo.run(Vec::new()), "Message ID");
        drag_select(&mut demo, rect);
        let output = demo.run(vec![egui::Event::Copy]);
        assert_eq!(copy_text(&output).as_deref(), Some("Message ID"));
    }

    #[test]
    fn state_context_links_record_and_message_ids() {
        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.tab = Tab::States;
        demo.app.open_states_latest("dashboard");
        for _ in 0..40 {
            if !demo.app.states.latest.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            let _ = demo.run(Vec::new());
        }
        let record = demo
            .app
            .states
            .latest
            .iter()
            .filter_map(|point| point.record.clone())
            .find(|record| record.message_id.is_some())
            .expect("demo latest record with a linked message");
        let message_id = record.message_id.unwrap();
        demo.app.states.context = Some(record.clone());
        let output = demo.run(Vec::new());
        assert!(!text_rects(&output, "Record ID").is_empty());
        assert!(!text_rects(&output, "Message ID").is_empty());

        demo.click(text_rect(&output, &record.id.to_string()).center());
        for _ in 0..40 {
            let _ = demo.run(Vec::new());
            if demo.app.states.log_open
                && demo.app.states.context.as_ref().map(|current| current.id) == Some(record.id)
                && demo.app.states.log_selected.is_some()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(demo.app.states.log_open);
        assert_eq!(
            demo.app.states.context.as_ref().map(|record| record.id),
            Some(record.id)
        );
        assert!(demo.app.states.log_selected.is_some());

        let output = demo.run(Vec::new());
        demo.click(text_rect(&output, &message_id.to_string()).center());
        let _ = demo.run(Vec::new());
        assert_eq!(demo.app.tab, Tab::Messages);
    }

    #[test]
    fn demo_discovery_add_service_adds_the_discovered_entry() {
        use hodeco_contract::domain::DiscoveryEntry;

        let mut demo = DemoUi::new();
        demo.wait_until_ready();
        demo.app.services_tab = ServicesTab::Discovery;
        demo.app.discovery.protocol = hodeco_contract::catalog::PROTOCOL_ZIGBEE;
        demo.app.discovery.transport = hodeco_contract::catalog::TRANSPORT_SERIAL;
        demo.app.discovery.current = Some(DiscoveryInfo {
            id: Uuid::new_v4(),
            protocol: hodeco_contract::catalog::PROTOCOL_ZIGBEE,
            transport: hodeco_contract::catalog::TRANSPORT_SERIAL,
            state: DiscoveryState::Finished,
            error: None,
            entries: vec![DiscoveryEntry {
                entry: "COM8".to_string(),
                available: true,
                description: Some("Nortec HUSBZB-1 ZigBee Hub".to_string()),
                error: None,
            }],
        });

        let output = demo.run(Vec::new());
        demo.click(text_rect(&output, "Add service").center());
        let Some(Dialog::AddService(dialog)) = &demo.app.dialog else {
            panic!("the Add service dialog did not open");
        };
        assert_eq!(dialog.entry, "COM8");
        demo.submit_add_service("COM8");
    }
}
