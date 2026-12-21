//! Best-effort reconstruction of editable Z-Wave frame conditions from the
//! protocol-neutral payload expressions stored in task and message filters.

use crate::model;
use hodeco_codec::hex;
use hodeco_contract::domain::{PayloadExpr, PayloadGroup, PayloadLeaf, PayloadOffset, PayloadOp};
use hodeco_zwave::definitions::{self, FieldType};
use hodeco_zwave::filter::{CommandFieldMatch, FilterSpec, Includes, ZwaveFrameKind};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct RecognizedFrame {
    pub spec: FilterSpec,
    pub summary: String,
    /// The exact byte matches this interpretation produces, for comparison.
    pub preview: String,
}

/// Recognizes one AND-shaped condition. OR branches are recognized one at a
/// time by the caller.
pub(crate) fn recognize(expression: &PayloadExpr) -> Vec<RecognizedFrame> {
    let Some(coverage) = coverage(expression) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    let mut seen = BTreeSet::new();
    for frame in frame_candidates(&coverage) {
        for spec in candidates_for(frame, &coverage) {
            if !equivalent(&spec, &coverage) {
                continue;
            }
            let summary = summary(&spec);
            if seen.insert(summary.clone()) {
                let preview = spec
                    .conditions()
                    .map(|conditions| hodeco_zwave::filter::format_conditions(&conditions))
                    .unwrap_or_default();
                candidates.push(RecognizedFrame {
                    spec,
                    summary,
                    preview,
                });
            }
        }
    }
    candidates.sort_by(|left, right| {
        left.summary
            .contains("raw data")
            .cmp(&right.summary.contains("raw data"))
            .then_with(|| left.summary.cmp(&right.summary))
    });
    candidates
}

fn coverage(expression: &PayloadExpr) -> Option<BTreeMap<u32, u8>> {
    let mut map = BTreeMap::new();
    collect_coverage(expression, &mut map)?;
    Some(map)
}

/// Formats the stored byte matches as contiguous `@offset: bytes` runs.
pub(crate) fn matched_preview(expression: &PayloadExpr) -> String {
    let Some(map) = coverage(expression) else {
        return String::new();
    };
    let mut groups: Vec<(u32, Vec<u8>)> = Vec::new();
    for (offset, byte) in map {
        match groups.last_mut() {
            Some((start, bytes)) if start.saturating_add(bytes.len() as u32) == offset => {
                bytes.push(byte);
            }
            _ => groups.push((offset, vec![byte])),
        }
    }
    groups
        .iter()
        .map(|(offset, bytes)| format!("@{offset}: {}", hex::spaced_hex(bytes)))
        .collect::<Vec<_>>()
        .join("  ")
}

fn collect_coverage(expression: &PayloadExpr, map: &mut BTreeMap<u32, u8>) -> Option<()> {
    match expression {
        PayloadExpr::Leaf(leaf) => insert_leaf(map, leaf),
        PayloadExpr::Group(PayloadGroup {
            op: PayloadOp::And,
            neg: false,
            args,
        }) => {
            for arg in args {
                collect_coverage(arg, map)?;
            }
            Some(())
        }
        _ => None,
    }
}

fn insert_leaf(map: &mut BTreeMap<u32, u8>, leaf: &PayloadLeaf) -> Option<()> {
    if leaf.neg || leaf.bytes.as_slice().is_empty() {
        return None;
    }
    if leaf
        .mask
        .as_ref()
        .is_some_and(|mask| !mask.as_slice().is_empty())
    {
        return None;
    }
    let PayloadOffset::At(offset) = leaf.offset else {
        return None;
    };
    for (index, byte) in leaf.bytes.as_slice().iter().enumerate() {
        let offset = offset.checked_add(u32::try_from(index).ok()?)?;
        if map.insert(offset, *byte).is_some() {
            return None;
        }
    }
    Some(())
}

fn frame_candidates(coverage: &BTreeMap<u32, u8>) -> Vec<ZwaveFrameKind> {
    ZwaveFrameKind::ALL
        .into_iter()
        .filter(|frame| {
            if let Some(control) = frame.control_id() {
                coverage.len() == 1 && coverage.get(&0) == Some(&control)
            } else {
                coverage.get(&2) == frame.frame_type().as_ref()
                    && coverage.get(&3) == frame.serial_command().as_ref()
            }
        })
        .collect()
}

fn candidates_for(frame: ZwaveFrameKind, coverage: &BTreeMap<u32, u8>) -> Vec<FilterSpec> {
    if frame.is_control() {
        return vec![FilterSpec {
            frame,
            ..FilterSpec::default()
        }];
    }
    match frame {
        ZwaveFrameKind::GetVersion => vec![fixed_spec(frame, coverage)],
        ZwaveFrameKind::SendDataCallback => vec![callback_spec(coverage)],
        ZwaveFrameKind::ApplicationCommandHandler => {
            data_frame_candidates(frame, coverage, coverage.get(&5).copied())
        }
        ZwaveFrameKind::SendData => {
            data_frame_candidates(frame, coverage, coverage.get(&4).copied())
        }
        ZwaveFrameKind::Broadcast => {
            if coverage.get(&4) != Some(&0xFF) {
                return Vec::new();
            }
            data_frame_candidates(frame, coverage, Some(0xFF))
        }
        ZwaveFrameKind::SendDataMulti => multi_candidates(coverage),
        ZwaveFrameKind::Ack
        | ZwaveFrameKind::Nak
        | ZwaveFrameKind::Can
        | ZwaveFrameKind::Serial => Vec::new(),
    }
}

fn fixed_spec(frame: ZwaveFrameKind, coverage: &BTreeMap<u32, u8>) -> FilterSpec {
    let checksum = match frame {
        ZwaveFrameKind::GetVersion => 4,
        _ => 0,
    };
    FilterSpec {
        frame,
        includes: Includes {
            sof: coverage.contains_key(&0),
            frame_length: coverage.contains_key(&1),
            frame_type: coverage.contains_key(&2),
            serial_command: coverage.contains_key(&3),
            checksum: coverage.contains_key(&checksum),
            ..Includes::default()
        },
        ..FilterSpec::default()
    }
}

fn callback_spec(coverage: &BTreeMap<u32, u8>) -> FilterSpec {
    FilterSpec {
        frame: ZwaveFrameKind::SendDataCallback,
        callback_id: coverage.get(&4).copied().unwrap_or(0),
        tx_status: coverage.get(&5).copied().unwrap_or(0),
        includes: Includes {
            sof: coverage.contains_key(&0),
            frame_length: coverage.contains_key(&1),
            frame_type: coverage.contains_key(&2),
            serial_command: coverage.contains_key(&3),
            callback_id: coverage.contains_key(&4),
            tx_status: coverage.contains_key(&5),
            checksum: coverage.contains_key(&6),
            ..Includes::default()
        },
        ..FilterSpec::default()
    }
}

fn data_frame_candidates(
    frame: ZwaveFrameKind,
    coverage: &BTreeMap<u32, u8>,
    node: Option<u8>,
) -> Vec<FilterSpec> {
    let is_ach = frame == ZwaveFrameKind::ApplicationCommandHandler;
    let length_offset = if is_ach { 6 } else { 5 };
    let payload_start = length_offset + 1;
    let fixed_length = if is_ach { 6 } else { 7 };
    let trailers = if is_ach { 0 } else { 2 };
    let lengths = candidate_lengths(
        coverage,
        payload_start,
        fixed_length,
        length_offset,
        trailers,
    );
    let mut specs = Vec::new();
    for length in lengths {
        for interpretation in [Interpretation::Raw, Interpretation::Typed] {
            if let Some(spec) = build_spec(
                frame,
                coverage,
                node.map(|node| vec![node]),
                node.is_some(),
                None,
                payload_start,
                length,
                Some(length_offset),
                interpretation,
            ) {
                specs.push(spec);
            }
        }
    }
    specs
}

fn multi_candidates(coverage: &BTreeMap<u32, u8>) -> Vec<FilterSpec> {
    let Some(node_count) = coverage.get(&4).copied() else {
        return Vec::new();
    };
    if node_count == 0 || node_count > 232 {
        return Vec::new();
    }
    let node_count = usize::from(node_count);
    let node_start = 5;
    let length_offset = node_start + node_count;
    let payload_start = length_offset + 1;
    let covered_nodes: Vec<Option<u8>> = (0..node_count)
        .map(|index| {
            coverage
                .get(&u32::try_from(node_start + index).ok()?)
                .copied()
        })
        .collect();
    let include_nodes = covered_nodes.iter().any(Option::is_some);
    let nodes = if include_nodes {
        let Some(nodes) = covered_nodes.into_iter().collect::<Option<Vec<u8>>>() else {
            return Vec::new();
        };
        nodes
    } else {
        (1..=node_count)
            .map(|node| u8::try_from(node).ok())
            .collect::<Option<Vec<u8>>>()
            .unwrap_or_default()
    };
    let lengths = candidate_lengths(coverage, payload_start, 7 + node_count, length_offset, 2);
    let mut specs = Vec::new();
    for length in lengths {
        for interpretation in [Interpretation::Raw, Interpretation::Typed] {
            if let Some(spec) = build_spec(
                ZwaveFrameKind::SendDataMulti,
                coverage,
                Some(nodes.clone()),
                include_nodes,
                Some(4),
                payload_start,
                length,
                Some(length_offset),
                interpretation,
            ) {
                specs.push(spec);
            }
        }
    }
    specs
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Interpretation {
    Raw,
    Typed,
}

#[allow(clippy::too_many_arguments)]
fn build_spec(
    frame: ZwaveFrameKind,
    coverage: &BTreeMap<u32, u8>,
    nodes: Option<Vec<u8>>,
    include_nodes: bool,
    node_count_offset: Option<usize>,
    payload_start: usize,
    payload_length: usize,
    length_offset: Option<usize>,
    interpretation: Interpretation,
) -> Option<FilterSpec> {
    let checked = |offset: usize| u32::try_from(offset).ok();
    let class_offset = payload_start;
    let command_offset = payload_start + 1;
    let data_start = payload_start + 2;
    let command_class = coverage.get(&checked(class_offset)?).copied();
    let command = coverage.get(&checked(command_offset)?).copied();
    let include_cc = command_class.is_some();
    let include_command = command.is_some();
    let data_length = payload_length.saturating_sub(2);
    let include_data = match interpretation {
        Interpretation::Raw => {
            data_length > 0
                && (0..data_length).all(|index| {
                    u32::try_from(data_start + index)
                        .ok()
                        .is_some_and(|offset| coverage.contains_key(&offset))
                })
        }
        Interpretation::Typed => command_class.is_some() && command.is_some(),
    };
    let length_covered = length_offset
        .and_then(|offset| u32::try_from(offset).ok())
        .is_some_and(|offset| coverage.contains_key(&offset));
    let node_count_covered = node_count_offset
        .and_then(|offset| u32::try_from(offset).ok())
        .is_some_and(|offset| coverage.contains_key(&offset));
    let includes = Includes {
        sof: coverage.contains_key(&0),
        frame_length: coverage.contains_key(&1),
        frame_type: coverage.contains_key(&2),
        serial_command: coverage.contains_key(&3),
        node: include_nodes,
        derived_length: length_covered || node_count_covered,
        command_class: include_cc,
        command: include_command,
        command_data: false,
        tx_options: false,
        callback_id: false,
        rx_status: false,
        tx_status: false,
        checksum: false,
    };
    let mut spec = FilterSpec {
        frame,
        nodes: nodes.unwrap_or_default(),
        command_class,
        command,
        includes,
        ..FilterSpec::default()
    };
    match frame {
        ZwaveFrameKind::ApplicationCommandHandler => {
            spec.rx_status = coverage.get(&4).copied().unwrap_or(0);
            spec.includes.rx_status = coverage.contains_key(&4);
            let checksum = payload_start.checked_add(payload_length)?;
            spec.includes.checksum = coverage.contains_key(&checked(checksum)?);
        }
        ZwaveFrameKind::SendData | ZwaveFrameKind::Broadcast => {
            let tx_options = payload_start.checked_add(payload_length)?;
            let callback_id = tx_options.checked_add(1)?;
            let checksum = callback_id.checked_add(1)?;
            spec.tx_options = coverage.get(&checked(tx_options)?).copied().unwrap_or(0);
            spec.includes.tx_options = coverage.contains_key(&checked(tx_options)?);
            spec.callback_id = coverage.get(&checked(callback_id)?).copied().unwrap_or(0);
            spec.includes.callback_id = coverage.contains_key(&checked(callback_id)?);
            spec.includes.checksum = coverage.contains_key(&checked(checksum)?);
        }
        ZwaveFrameKind::SendDataMulti => {
            let tx_options = payload_start.checked_add(payload_length)?;
            let callback_id = tx_options.checked_add(1)?;
            let checksum = callback_id.checked_add(1)?;
            spec.tx_options = coverage.get(&checked(tx_options)?).copied().unwrap_or(0);
            spec.includes.tx_options = coverage.contains_key(&checked(tx_options)?);
            spec.callback_id = coverage.get(&checked(callback_id)?).copied().unwrap_or(0);
            spec.includes.callback_id = coverage.contains_key(&checked(callback_id)?);
            spec.includes.checksum = coverage.contains_key(&checked(checksum)?);
        }
        _ => return None,
    }
    if interpretation == Interpretation::Raw {
        if include_data {
            let bytes: Vec<u8> = (0..data_length)
                .map(|index| coverage.get(&checked(data_start + index)?).copied())
                .collect::<Option<Vec<u8>>>()?;
            spec.command_data_hex = hex::spaced_hex(&bytes);
            spec.command_data = bytes;
            spec.includes.command_data = true;
        }
    } else if command_class.is_some() && command.is_some() {
        let spans = spec.command_field_spans().ok()?;
        if spans.is_empty() {
            return None;
        }
        let prefix_len = spans
            .last()
            .map(|span| span.offset + span.width)
            .unwrap_or(0);
        if data_length < prefix_len {
            return None;
        }
        for span in &spans {
            let offsets: Vec<u32> = (span.offset..span.offset + span.width)
                .filter_map(|offset| checked(data_start + offset))
                .collect();
            if offsets.len() != span.width {
                return None;
            }
            let covered: Vec<Option<u8>> = offsets
                .iter()
                .map(|offset| coverage.get(offset).copied())
                .collect();
            let present = covered.iter().filter(|value| value.is_some()).count();
            if present == 0 {
                continue;
            }
            if present != offsets.len() {
                return None;
            }
            let bytes: Vec<u8> = covered.into_iter().collect::<Option<Vec<u8>>>()?;
            spec.command_fields.insert(
                span.field.name.to_string(),
                CommandFieldMatch {
                    enabled: true,
                    value: field_value(&span.field, &bytes)?,
                },
            );
        }
        let tail_offsets: Vec<u32> = (prefix_len..data_length)
            .filter_map(|offset| checked(data_start + offset))
            .collect();
        let tail_present = tail_offsets
            .iter()
            .filter(|offset| coverage.contains_key(offset))
            .count();
        if tail_present > 0 {
            if tail_present != tail_offsets.len() {
                return None;
            }
            let tail: Vec<u8> = tail_offsets
                .into_iter()
                .map(|offset| coverage.get(&offset).copied())
                .collect::<Option<Vec<u8>>>()?;
            spec.command_data_hex = hex::spaced_hex(&tail);
            spec.command_data = tail;
            spec.includes.command_data = true;
        }
    }
    Some(spec)
}

fn candidate_lengths(
    coverage: &BTreeMap<u32, u8>,
    payload_start: usize,
    fixed_length: usize,
    length_offset: usize,
    trailers: usize,
) -> Vec<usize> {
    let checked = |offset: usize| u32::try_from(offset).ok();
    if let Some(length) = checked(length_offset).and_then(|offset| coverage.get(&offset)) {
        return vec![usize::from(*length)];
    }
    let mut lengths = BTreeSet::new();
    if let Some(length) = coverage.get(&1).and_then(|length| {
        let length = usize::from(*length);
        length.checked_sub(fixed_length)
    }) {
        lengths.insert(length);
    }
    let payload_offsets: Vec<usize> = coverage
        .keys()
        .filter_map(|offset| usize::try_from(*offset).ok())
        .filter(|offset| *offset >= payload_start)
        .collect();
    if let Some(maximum) = payload_offsets.iter().max() {
        lengths.insert(maximum - payload_start + 1);
    }
    for offset in payload_offsets {
        for base in [payload_start + trailers, payload_start, payload_start + 1] {
            if let Some(length) = offset.checked_sub(base) {
                lengths.insert(length);
            }
        }
    }
    lengths
        .into_iter()
        .filter(|length| *length <= 255)
        .collect()
}

fn field_value(field: &definitions::FieldDef, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    match field.kind {
        FieldType::Bool => Some(if bytes[0] == 0 { "false" } else { "true" }.to_string()),
        FieldType::Int => Some(field.endian.read_signed(bytes).to_string()),
        FieldType::Hex | FieldType::CommandClassData => Some(hex::spaced_hex(bytes)),
        FieldType::Text => std::str::from_utf8(bytes).ok().map(str::to_string),
        FieldType::NodeList => Some(
            bytes
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        ),
        FieldType::Enum => {
            let value = field.endian.read_unsigned(bytes);
            Some(
                field
                    .values
                    .iter()
                    .find(|entry| u64::from(entry.value) == value)
                    .map(|entry| entry.name.to_string())
                    .unwrap_or_else(|| value.to_string()),
            )
        }
        FieldType::Node
        | FieldType::Uint8
        | FieldType::Uint16
        | FieldType::Uint32
        | FieldType::Flags
        | FieldType::Duration
        | FieldType::Uint
        | FieldType::TxOptions
        | FieldType::CallbackId => Some(field.endian.read_unsigned(bytes).to_string()),
    }
}

fn equivalent(spec: &FilterSpec, coverage: &BTreeMap<u32, u8>) -> bool {
    let Ok(expression) = model::to_payload_expr(spec) else {
        return false;
    };
    let branches = expression_branches(&expression);
    branches.len() == 1 && branches[0] == *coverage
}

fn expression_branches(expression: &PayloadExpr) -> Vec<BTreeMap<u32, u8>> {
    let conditions: &[PayloadExpr] = match expression {
        PayloadExpr::Group(PayloadGroup {
            op: PayloadOp::Or,
            neg: false,
            args,
        }) => args,
        _ => std::slice::from_ref(expression),
    };
    conditions.iter().filter_map(coverage).collect()
}

fn summary(spec: &FilterSpec) -> String {
    let definitions = definitions::bundled();
    let mut parts = vec![spec.frame.short_label()];
    if !spec.nodes.is_empty() {
        let nodes = spec
            .nodes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(if spec.nodes.len() == 1 {
            format!("node {nodes}")
        } else {
            format!("nodes {nodes}")
        });
    }
    if let Some(class) = spec.command_class {
        let label = definitions
            .command_class(class)
            .map(|class| class.name.to_string())
            .unwrap_or_else(|| format!("class 0x{class:02x}"));
        if let Some(command) = spec.command {
            let label = definitions
                .command(class, command)
                .map(|command| command.name.to_string())
                .unwrap_or_else(|| format!("{label} command 0x{command:02x}"));
            parts.push(label);
        } else {
            parts.push(label);
        }
    }
    for (name, field) in &spec.command_fields {
        if field.enabled {
            parts.push(format!("{name}={}", field.value));
        }
    }
    if spec.includes.command_data || !spec.command_data_hex.trim().is_empty() {
        let bytes = hodeco_codec::parse_hex(&spec.command_data_hex)
            .map(|bytes| bytes.len())
            .unwrap_or(spec.command_data.len());
        parts.push(format!("raw data {bytes} B"));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn condition(leaves: &[(u32, &[u8])]) -> PayloadExpr {
        PayloadExpr::and(
            leaves
                .iter()
                .map(|(offset, bytes)| {
                    PayloadExpr::leaf(PayloadOffset::At(*offset), bytes.to_vec())
                })
                .collect(),
        )
    }

    #[test]
    fn recognizes_switch_binary_report() {
        let expression = condition(&[
            (2, &[0x00, 0x04]),
            (5, &[5]),
            (7, &[0x25, 0x03]),
            (9, &[0x00]),
        ]);
        let candidates = recognize(&expression);
        assert_eq!(candidates.len(), 2, "{candidates:#?}");
        assert!(candidates.iter().any(|candidate| {
            candidate.spec.frame == ZwaveFrameKind::ApplicationCommandHandler
                && candidate.spec.nodes == vec![5]
                && candidate.spec.command_class == Some(0x25)
                && candidate.spec.command == Some(0x03)
                && candidate
                    .spec
                    .command_fields
                    .get("state")
                    .is_some_and(|field| field.value == "Off")
        }));
        assert!(candidates.iter().any(|candidate| {
            candidate.spec.includes.command_data && candidate.spec.command_data == vec![0x00]
        }));
        assert!(
            candidates
                .iter()
                .all(|candidate| candidate.preview.contains("@2: 00 04"))
        );
    }

    #[test]
    fn recognizes_header_only_frame_without_ambiguity() {
        let expression = condition(&[(2, &[0x00, 0x04]), (5, &[5]), (7, &[0x25, 0x03])]);
        let candidates = recognize(&expression);
        assert_eq!(candidates.len(), 1, "{candidates:#?}");
        assert_eq!(
            candidates[0].spec.frame,
            ZwaveFrameKind::ApplicationCommandHandler
        );
        assert_eq!(candidates[0].spec.nodes, vec![5]);
    }

    #[test]
    fn recognizes_send_data_layout() {
        let expression = condition(&[
            (2, &[0x00, 0x13]),
            (4, &[0x05]),
            (5, &[0x03]),
            (6, &[0x25, 0x01]),
            (8, &[0xff]),
            (9, &[0x01]),
            (10, &[0x01]),
        ]);
        let candidates = recognize(&expression);
        assert!(candidates.iter().any(|candidate| {
            candidate.spec.frame == ZwaveFrameKind::SendData
                && candidate.spec.nodes == vec![5]
                && candidate.spec.command_class == Some(0x25)
                && candidate.spec.command == Some(0x01)
                && candidate.spec.tx_options == 1
                && candidate.spec.callback_id == 1
                && candidate.spec.includes.command_data
        }));
    }

    #[test]
    fn recognizes_send_data_multi_layout() {
        let expression = condition(&[
            (2, &[0x00, 0x14]),
            (4, &[0x02]),
            (5, &[0x03, 0x04]),
            (7, &[0x03]),
            (8, &[0x25, 0x01]),
            (10, &[0xff]),
            (11, &[0x00]),
            (12, &[0x01]),
        ]);
        let candidates = recognize(&expression);
        assert!(candidates.iter().any(|candidate| {
            candidate.spec.frame == ZwaveFrameKind::SendDataMulti
                && candidate.spec.nodes == vec![3, 4]
                && candidate.spec.command_class == Some(0x25)
                && candidate.spec.command == Some(0x01)
        }));
    }

    #[test]
    fn recognizes_complete_application_frame_with_length_and_checksum() {
        let frame =
            hodeco_zwave::builder::build_request(0x04, &[0x00, 0x02, 0x03, 0x25, 0x03, 0xff])
                .expect("frame");
        let expression = PayloadExpr::leaf(PayloadOffset::At(0), frame);
        let candidates = recognize(&expression);
        assert!(candidates.iter().any(|candidate| {
            candidate.spec.frame == ZwaveFrameKind::ApplicationCommandHandler
                && candidate.spec.nodes == vec![2]
                && candidate.spec.includes.frame_length
                && candidate.spec.includes.checksum
        }));
    }

    #[test]
    fn recognizes_complete_send_data_frame_with_length_and_checksum() {
        let frame =
            hodeco_zwave::builder::build_send_data(5, &[0x25, 0x01, 0xff], 1, 1).expect("frame");
        let expression = PayloadExpr::leaf(PayloadOffset::At(0), frame);
        let candidates = recognize(&expression);
        assert!(candidates.iter().any(|candidate| {
            candidate.spec.frame == ZwaveFrameKind::SendData
                && candidate.spec.nodes == vec![5]
                && candidate.spec.tx_options == 1
                && candidate.spec.callback_id == 1
                && candidate.spec.includes.frame_length
                && candidate.spec.includes.checksum
        }));
    }

    #[test]
    fn keeps_masked_or_negated_conditions_raw() {
        let masked = PayloadExpr::masked_leaf(PayloadOffset::At(0), vec![0x01], vec![0xff]);
        assert!(recognize(&masked).is_empty());
        let negated = condition(&[(2, &[0x00])]).negated();
        assert!(recognize(&negated).is_empty());
    }
}
