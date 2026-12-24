//! Thing catalog loading, validation, and compilation helpers.

use hodeco_contract::config::ServiceConfig;
use hodeco_contract::domain::{CodecKind, ThingDefinition};
pub mod runtime;
pub mod service;

#[derive(Debug, Clone, PartialEq)]
pub struct InvalidThingEntry {
    /// Zero-based position in the `things.yaml` list.
    pub index: usize,
    pub id: Option<String>,
    pub title: Option<String>,
    pub errors: Vec<String>,
    /// Raw entry converted to JSON for API `things.get` / editor fallback.
    pub raw_json: serde_json::Value,
    /// Original YAML value preserved on file writes.
    pub raw_yaml: serde_yaml_ng::Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThingCatalog {
    pub valid: Vec<ThingDefinition>,
    pub invalid: Vec<InvalidThingEntry>,
}

/// Public state collector ID for a Thing's generated collector.
pub fn collector_id(thing_id: &str) -> String {
    format!("things/{thing_id}")
}

/// State runtime point key for one compiled Thing property.
pub fn property_point_key(
    thing_id: &str,
    property: &crate::states::CompiledThingProperty,
) -> crate::states::PointKey {
    crate::states::PointKey::new(
        &collector_id(thing_id),
        &property.target_id,
        &property.target_id,
        &property.device,
    )
}

/// Effective network identifier: alias when present, otherwise canonical
/// `protocol/transport/entry`.
pub fn network_id(service: &ServiceConfig) -> String {
    if let Some(alias) = &service.alias {
        return alias.clone();
    }
    canonical_network_id(service)
}

fn canonical_network_id(service: &ServiceConfig) -> String {
    format!(
        "{}/{}/{}",
        hodeco_contract::catalog::protocol_name(service.protocol).unwrap_or("unknown"),
        hodeco_contract::catalog::transport_name(service.transport).unwrap_or("unknown"),
        service.entry
    )
}

pub fn network_service<'a>(services: &'a [ServiceConfig], id: &str) -> Option<&'a ServiceConfig> {
    services.iter().find(|service| network_id(service) == id)
}

/// Resolves an effective network ID (alias or canonical key) through the live
/// service registry. Returns `None` for unresolved networks.
pub fn resolve_network(
    registry: &crate::services::registry::ServiceRegistry,
    network: &str,
) -> Option<hodeco_contract::domain::ServiceKey> {
    let alias = hodeco_contract::domain::ServiceRef::Alias {
        alias: network.to_string(),
    };
    if let Ok(key) = registry.resolve(&alias) {
        return Some(key);
    }
    let mut parts = network.splitn(3, '/');
    let protocol = hodeco_contract::catalog::protocol_id(parts.next()?)?;
    let transport = hodeco_contract::catalog::transport_id(parts.next()?)?;
    let entry = parts.next()?.to_string();
    let key_ref = hodeco_contract::domain::ServiceRef::Key {
        protocol,
        transport,
        entry,
    };
    registry.resolve(&key_ref).ok()
}

pub fn parse_things_text(text: &str, services: &[ServiceConfig]) -> Result<ThingCatalog, String> {
    let raw: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(text).map_err(|error| error.to_string())?;
    parse_things_value(raw, services)
}

fn parse_things_value(
    raw: serde_yaml_ng::Value,
    services: &[ServiceConfig],
) -> Result<ThingCatalog, String> {
    let mut catalog = ThingCatalog::default();
    let root = match raw {
        serde_yaml_ng::Value::Null => return Ok(catalog),
        serde_yaml_ng::Value::Mapping(map) => map,
        _ => return Err("things.yaml must be a mapping with a 'things' list".into()),
    };
    for key in root.keys() {
        if key.as_str() != Some("things") {
            return Err(format!(
                "things.yaml contains unknown top-level field '{}'",
                key.as_str().unwrap_or("<non-string>")
            ));
        }
    }
    let entries = match root.get(serde_yaml_ng::Value::String("things".into())) {
        None | Some(serde_yaml_ng::Value::Null) => Vec::new(),
        Some(serde_yaml_ng::Value::Sequence(items)) => items.clone(),
        Some(_) => return Err("things.yaml 'things' must be a list".into()),
    };
    let mut id_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for entry in &entries {
        if let Some(id) = entry
            .as_mapping()
            .and_then(|map| map.get(serde_yaml_ng::Value::String("id".into())))
            .and_then(serde_yaml_ng::Value::as_str)
        {
            *id_counts.entry(id.to_string()).or_default() += 1;
        }
    }
    for (index, entry) in entries.into_iter().enumerate() {
        let raw_json = yaml_to_json(&entry);
        let id = entry
            .as_mapping()
            .and_then(|map| map.get(serde_yaml_ng::Value::String("id".into())))
            .and_then(serde_yaml_ng::Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        let title = entry
            .as_mapping()
            .and_then(|map| map.get(serde_yaml_ng::Value::String("title".into())))
            .and_then(serde_yaml_ng::Value::as_str)
            .map(str::to_string);
        let parsed: Result<ThingDefinition, _> = serde_yaml_ng::from_value(entry.clone());
        match parsed {
            Ok(definition) => {
                let mut errors = validate_thing_definition(&definition, services, true);
                if id_counts.get(&definition.id).copied().unwrap_or(0) > 1 {
                    errors.push(format!("duplicate thing id '{}'", definition.id));
                }
                if errors.is_empty() {
                    catalog.valid.push(definition);
                } else {
                    catalog.invalid.push(InvalidThingEntry {
                        index,
                        id: definition_id_or(&definition.id, id),
                        title: title.or_else(|| Some(definition.title.clone())),
                        errors: errors
                            .into_iter()
                            .map(|e| format!("things[{index}]: {e}"))
                            .collect(),
                        raw_json,
                        raw_yaml: entry,
                    });
                }
            }
            Err(error) => catalog.invalid.push(InvalidThingEntry {
                index,
                id: id.clone(),
                title,
                errors: vec![format!("things[{index}]: {error}")],
                raw_json,
                raw_yaml: entry,
            }),
        }
    }
    Ok(catalog)
}

fn definition_id_or(parsed: &str, raw: Option<String>) -> Option<String> {
    if parsed.is_empty() {
        raw
    } else {
        Some(parsed.to_string())
    }
}

fn yaml_to_json(value: &serde_yaml_ng::Value) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or(serde_json::Value::Null)
}

/// Validates a thing definition. When `load_mode` is true a missing network is
/// allowed (unresolved binding); API add/update pass `load_mode = false`.
pub fn validate_thing_definition(
    definition: &ThingDefinition,
    services: &[ServiceConfig],
    load_mode: bool,
) -> Vec<String> {
    let mut errors = Vec::new();
    if !hodeco_contract::utils::is_valid_id(&definition.id) {
        errors.push(format!(
            "id '{}' must match [a-z][a-z0-9_-]{{0,63}}",
            definition.id
        ));
    }
    if definition.title.trim().is_empty() {
        errors.push("title must not be empty".into());
    }
    if definition.description.len() > 4096 {
        errors.push("description is too long".into());
    }
    let mut scopes = std::collections::BTreeSet::new();
    if definition.scopes.len() > hodeco_contract::domain::MAX_THING_SCOPES {
        errors.push(format!(
            "at most {} scopes are allowed",
            hodeco_contract::domain::MAX_THING_SCOPES
        ));
    }
    for scope in &definition.scopes {
        if !hodeco_contract::domain::is_valid_scope_token(scope) {
            errors.push(format!("scope '{scope}' is not a lowercase token"));
        }
        if !scopes.insert(scope.to_lowercase()) {
            errors.push(format!("duplicate scope '{scope}'"));
        }
    }
    errors.extend(hodeco_contract::domain::validate_thing_metadata(
        &definition.metadata,
    ));

    let networks: std::collections::BTreeMap<String, u16> = services
        .iter()
        .map(|service| (network_id(service), service.protocol))
        .collect();

    // Bindings
    for (name, binding) in &definition.bindings {
        if !hodeco_contract::domain::is_valid_binding_name(name) {
            errors.push(format!("binding name '{name}' is not valid"));
        }
        if binding.network.trim().is_empty() {
            errors.push(format!("binding '{name}': network must not be empty"));
            continue;
        }
        let network_protocol = networks.get(&binding.network);
        let protocol = match network_protocol {
            Some(protocol) => Some(*protocol),
            None => {
                if !load_mode {
                    errors.push(format!(
                        "binding '{name}': unknown network '{}'",
                        binding.network
                    ));
                }
                None
            }
        };
        match protocol {
            Some(hodeco_contract::catalog::PROTOCOL_ZWAVE) => {
                if binding.eui64.is_some() {
                    errors.push(format!(
                        "binding '{name}': eui64 is not valid for a Z-Wave network"
                    ));
                }
                if let Some(node) = binding.node {
                    if !(1..=232).contains(&node) {
                        errors.push(format!("binding '{name}': node must be in 1..232"));
                    }
                } else {
                    errors.push(format!("binding '{name}': node is required"));
                }
                if let Some(endpoint) = binding.endpoint
                    && endpoint > 127
                {
                    errors.push(format!("binding '{name}': endpoint must be in 0..127"));
                }
            }
            Some(hodeco_contract::catalog::PROTOCOL_ZIGBEE) => {
                if binding.node.is_some() {
                    errors.push(format!(
                        "binding '{name}': node is not valid for a ZigBee network"
                    ));
                }
                match &binding.eui64 {
                    Some(eui64) if is_eui64(eui64) => {}
                    Some(_) => {
                        errors.push(format!("binding '{name}': eui64 must be 16 hex digits"))
                    }
                    None => errors.push(format!("binding '{name}': eui64 is required")),
                }
                if let Some(endpoint) = binding.endpoint
                    && !(1..=240).contains(&endpoint)
                {
                    errors.push(format!("binding '{name}': endpoint must be in 1..240"));
                }
            }
            Some(other) => errors.push(format!(
                "binding '{name}': protocol {other} is not supported by things"
            )),
            None => {
                // Missing network in load mode: still require a syntactically
                // valid address so the binding can be fixed later.
                match (&binding.node, &binding.eui64) {
                    (Some(_), Some(_)) => errors.push(format!(
                        "binding '{name}': node and eui64 cannot both be set"
                    )),
                    (None, None) => errors.push(format!(
                        "binding '{name}': an address (node or eui64) is required"
                    )),
                    (Some(node), None) => {
                        if !(1..=232).contains(node) {
                            errors.push(format!("binding '{name}': node must be in 1..232"));
                        }
                        if let Some(endpoint) = binding.endpoint
                            && endpoint > 127
                        {
                            errors.push(format!("binding '{name}': endpoint must be in 0..127"));
                        }
                    }
                    (None, Some(eui64)) => {
                        if !is_eui64(eui64) {
                            errors.push(format!("binding '{name}': eui64 must be 16 hex digits"));
                        }
                        if let Some(endpoint) = binding.endpoint
                            && !(1..=240).contains(&endpoint)
                        {
                            errors.push(format!("binding '{name}': endpoint must be in 1..240"));
                        }
                    }
                }
            }
        }
    }

    if definition.has_capabilities() && definition.bindings.is_empty() {
        errors.push("bindings are required when capabilities exist".into());
    }

    let mut capability_names = std::collections::BTreeSet::new();
    let mut has_history_property = false;
    for (name, property) in &definition.properties {
        check_capability_name(name, &mut capability_names, &mut errors);
        has_history_property |= property.history;
        validate_capability_common(
            "property",
            name,
            &property.binding,
            &property.codec,
            &property.params,
            CodecKind::Property,
            &definition.bindings,
            &networks,
            &mut errors,
        );
        if let Some(poll) = property.poll {
            if poll.as_std().is_zero() {
                errors.push(format!("property '{name}': poll must be greater than 0"));
            }
            if let Ok(resolved) =
                hodeco_zwave::resolve_codec(&property.codec, &property.params, CodecKind::Property)
                && !resolved
                    .def
                    .ops
                    .contains(&hodeco_contract::domain::CodecOp::Read)
            {
                errors.push(format!("property '{name}': poll requires a readable codec"));
            }
        }
    }
    for (name, action) in &definition.actions {
        check_capability_name(name, &mut capability_names, &mut errors);
        validate_capability_common(
            "action",
            name,
            &action.binding,
            &action.codec,
            &action.params,
            CodecKind::Action,
            &definition.bindings,
            &networks,
            &mut errors,
        );
    }
    for (name, event) in &definition.events {
        check_capability_name(name, &mut capability_names, &mut errors);
        validate_capability_common(
            "event",
            name,
            &event.binding,
            &event.codec,
            &event.params,
            CodecKind::Event,
            &definition.bindings,
            &networks,
            &mut errors,
        );
    }

    validate_capability_order(
        "propertyOrder",
        &definition.property_order,
        definition.properties.keys(),
        &mut errors,
    );
    validate_capability_order(
        "actionOrder",
        &definition.action_order,
        definition.actions.keys(),
        &mut errors,
    );
    validate_capability_order(
        "eventOrder",
        &definition.event_order,
        definition.events.keys(),
        &mut errors,
    );

    if definition.history.is_some() && !has_history_property {
        errors.push("history block is present but no property enables history".into());
    }
    if has_history_property {
        let history = definition.history.clone().unwrap_or_default();
        if history.max_rows == 0 {
            errors.push("history.maxRows must be greater than 0".into());
        }
        if history.max_size.as_bytes() == 0 {
            errors.push("history.maxSize must be greater than 0".into());
        }
    }
    errors
}

fn validate_capability_order<'a>(
    field: &str,
    order: &[String],
    keys: impl Iterator<Item = &'a String>,
    errors: &mut Vec<String>,
) {
    let keys: std::collections::BTreeSet<&str> = keys.map(String::as_str).collect();
    let mut seen = std::collections::BTreeSet::new();
    for name in order {
        if !seen.insert(name.as_str()) {
            errors.push(format!("{field} contains duplicate capability '{name}'"));
        }
        if !keys.contains(name.as_str()) {
            errors.push(format!("{field} references unknown capability '{name}'"));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_capability_common(
    kind_label: &str,
    name: &str,
    binding: &str,
    codec_id: &str,
    params: &std::collections::BTreeMap<String, serde_json::Value>,
    kind: CodecKind,
    bindings: &std::collections::BTreeMap<String, hodeco_contract::domain::ThingBinding>,
    networks: &std::collections::BTreeMap<String, u16>,
    errors: &mut Vec<String>,
) {
    if !bindings.contains_key(binding) {
        errors.push(format!(
            "{kind_label} '{name}': binding '{binding}' does not exist"
        ));
    }
    // Determine protocol from the capability's binding.
    let protocol = bindings
        .get(binding)
        .and_then(|binding| networks.get(&binding.network))
        .copied();
    if let Some(protocol) = protocol
        && protocol != hodeco_contract::catalog::PROTOCOL_ZWAVE
    {
        errors.push(format!(
            "{kind_label} '{name}': protocol {protocol} has no thing codecs"
        ));
        return;
    }
    if let Err(error) = hodeco_zwave::resolve_codec(codec_id, params, kind) {
        errors.push(format!("{kind_label} '{name}': {error}"));
    }
}

fn check_capability_name(
    name: &str,
    seen: &mut std::collections::BTreeSet<String>,
    errors: &mut Vec<String>,
) {
    if !hodeco_contract::domain::is_valid_capability_key(name) {
        errors.push(format!(
            "capability key '{name}' must match [a-z][a-zA-Z0-9_]{{0,63}}"
        ));
    }
    if !seen.insert(name.to_string()) {
        errors.push(format!("duplicate capability key '{name}'"));
    }
}

fn is_eui64(value: &str) -> bool {
    let text = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
        .unwrap_or(value);
    text.len() == 16 && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// Builds the `things.yaml` YAML value preserving invalid raw entries.
pub fn things_file_value(
    valid: impl IntoIterator<Item = ThingDefinition>,
    invalid: &[InvalidThingEntry],
) -> serde_yaml_ng::Value {
    use serde_yaml_ng::{Mapping, Value};
    let mut list = Vec::new();
    for definition in valid {
        if let Ok(value) = serde_yaml_ng::to_value(&definition) {
            list.push(value);
        }
    }
    for entry in invalid {
        list.push(entry.raw_yaml.clone());
    }
    let mut root = Mapping::new();
    root.insert(Value::String("things".into()), Value::Sequence(list));
    Value::Mapping(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unresolved_network_binding_is_valid_in_load_mode() {
        let yaml = r#"
things:
  - id: missing-network
    title: Missing network
    bindings:
      main: { network: AWAY, node: 3 }
    properties:
      level:
        binding: main
        codec: multilevelSwitch
"#;
        let catalog = parse_things_text(yaml, &[]).unwrap();
        assert_eq!(catalog.valid.len(), 1);
        assert!(catalog.invalid.is_empty());

        let definition = catalog.valid[0].clone();
        let errors = validate_thing_definition(&definition, &[], false);
        assert!(errors.iter().any(|error| error.contains("unknown network")));

        let yaml = r#"
things:
  - id: bad-address
    title: Bad address
    bindings:
      main: { network: AWAY, node: 0 }
"#;
        let catalog = parse_things_text(yaml, &[]).unwrap();
        assert!(catalog.valid.is_empty());
        assert_eq!(catalog.invalid.len(), 1);
    }

    #[test]
    fn capability_orders_validate_and_preserve_explicit_order() {
        let services = vec![ServiceConfig {
            alias: Some("ZW".into()),
            protocol: 1,
            transport: 1,
            entry: "COM4".into(),
            params: Default::default(),
        }];
        let yaml = r#"
things:
  - id: ordered
    title: Ordered
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      b: { binding: main, codec: onOff }
      a: { binding: main, codec: onOff }
    propertyOrder: [b, a]
"#;
        let catalog = parse_things_text(yaml, &services).unwrap();
        assert_eq!(catalog.valid.len(), 1);
        assert_eq!(catalog.valid[0].property_order, vec!["b", "a"]);
        let file = things_file_value(catalog.valid.clone(), &catalog.invalid);
        let text = serde_yaml_ng::to_string(&file).unwrap();
        assert!(text.contains("propertyOrder"), "{text}");

        let duplicate = yaml.replace("propertyOrder: [b, a]", "propertyOrder: [b, b]");
        let catalog = parse_things_text(&duplicate, &services).unwrap();
        assert!(catalog.valid.is_empty());
        assert!(
            catalog.invalid[0]
                .errors
                .iter()
                .any(|error| error.contains("duplicate capability"))
        );

        let unknown = yaml.replace("propertyOrder: [b, a]", "propertyOrder: [b, missing]");
        let catalog = parse_things_text(&unknown, &services).unwrap();
        assert!(catalog.valid.is_empty());
        assert!(
            catalog.invalid[0]
                .errors
                .iter()
                .any(|error| error.contains("unknown capability"))
        );
    }

    #[test]
    fn configuration_enum_options_load_and_resolve_from_yaml() {
        let services = vec![ServiceConfig {
            alias: Some("ZW".into()),
            protocol: 1,
            transport: 1,
            entry: "COM4".into(),
            params: Default::default(),
        }];
        let yaml = r#"
things:
  - id: enum-param
    title: Enum parameter
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      config_14:
        binding: main
        codec: configuration
        params:
          parameter: 14
          signed: true
          options:
            "0": White
            "1": Red
            "2": Green
"#;
        let catalog = parse_things_text(yaml, &services).unwrap();
        assert_eq!(catalog.valid.len(), 1, "{:?}", catalog.invalid);
        let info = hodeco_zwave::thing_info("enum-param", &catalog.valid[0]);
        let schema = &info.properties["config_14"].schema;
        assert_eq!(schema.enum_values.len(), 3);
        assert_eq!(schema.enum_labels.get("1").map(String::as_str), Some("Red"));
        assert_eq!(schema.minimum, Some(0.0));
        assert_eq!(schema.maximum, Some(2.0));

        let text = serde_yaml_ng::to_string(&things_file_value(catalog.valid, &[])).unwrap();
        let reparsed = parse_things_text(&text, &services).unwrap();
        assert_eq!(reparsed.valid.len(), 1, "{:?}", reparsed.invalid);
        assert_eq!(
            reparsed.valid[0].properties["config_14"]
                .params
                .get("options"),
            Some(&serde_json::json!({"0": "White", "1": "Red", "2": "Green"}))
        );
    }

    #[test]
    fn saved_things_omit_optional_defaults_but_keep_history_limits() {
        let services = vec![ServiceConfig {
            alias: Some("ZW".into()),
            protocol: 1,
            transport: 1,
            entry: "COM4".into(),
            params: Default::default(),
        }];
        let minimal = parse_things_text(
            r#"
things:
  - id: minimal
    title: Minimal
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      switch:
        binding: main
        codec: onOff
"#,
            &services,
        )
        .unwrap();
        let text = serde_yaml_ng::to_string(&things_file_value(minimal.valid, &[])).unwrap();
        for omitted in [
            "description:",
            "location:",
            "scopes:",
            "metadata:",
            "history:",
            "actions:",
            "events:",
            "params:",
            "poll:",
            "history: true",
            "endpoint:",
            "propertyOrder:",
            "actionOrder:",
            "eventOrder:",
        ] {
            assert!(!text.contains(omitted), "unexpected {omitted} in:\n{text}");
        }

        let logged = parse_things_text(
            r#"
things:
  - id: logged
    title: Logged
    bindings:
      main: { network: ZW, node: 4 }
    properties:
      level:
        binding: main
        codec: multilevelSwitch
        history: true
    history: {}
"#,
            &services,
        )
        .unwrap();
        let text = serde_yaml_ng::to_string(&things_file_value(logged.valid, &[])).unwrap();
        assert!(text.contains("history: true"), "{text}");
        assert!(text.contains("maxSize:"), "{text}");
        assert!(text.contains("maxRows:"), "{text}");
    }

    #[test]
    fn metadata_round_trips_and_is_validated() {
        let services = vec![ServiceConfig {
            alias: Some("ZW".into()),
            protocol: 1,
            transport: 1,
            entry: "COM4".into(),
            params: Default::default(),
        }];
        let catalog = parse_things_text(
            r#"
things:
  - id: lamp
    title: Lamp
    metadata:
      alexa.name: Hallway lamp
      empty.value: ""
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      switch:
        binding: main
        codec: onOff
"#,
            &services,
        )
        .unwrap();
        assert_eq!(catalog.valid.len(), 1, "{:?}", catalog.invalid);
        assert_eq!(
            catalog.valid[0]
                .metadata
                .get("alexa.name")
                .map(String::as_str),
            Some("Hallway lamp")
        );
        assert_eq!(
            catalog.valid[0]
                .metadata
                .get("empty.value")
                .map(String::as_str),
            Some("")
        );
        let text = serde_yaml_ng::to_string(&things_file_value(catalog.valid, &[])).unwrap();
        assert!(text.contains("metadata:"), "{text}");
        let reparsed = parse_things_text(&text, &services).unwrap();
        assert_eq!(reparsed.valid.len(), 1, "{:?}", reparsed.invalid);
        assert_eq!(
            reparsed.valid[0]
                .metadata
                .keys()
                .cloned()
                .collect::<Vec<_>>(),
            vec!["alexa.name", "empty.value"],
            "saved metadata must preserve entry order"
        );

        let invalid = parse_things_text(
            r#"
things:
  - id: bad-metadata
    title: Bad metadata
    metadata:
      " padded": value
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      switch:
        binding: main
        codec: onOff
"#,
            &services,
        )
        .unwrap();
        assert!(invalid.valid.is_empty());
        assert!(
            invalid.invalid[0]
                .errors
                .iter()
                .any(|error| error.contains("whitespace")),
            "{:?}",
            invalid.invalid[0].errors
        );
    }

    #[test]
    fn history_block_requires_history_property_and_positive_limits() {
        let services = vec![ServiceConfig {
            alias: Some("ZW".into()),
            protocol: 1,
            transport: 1,
            entry: "COM4".into(),
            params: Default::default(),
        }];
        let base = r#"
things:
  - id: lamp
    title: Lamp
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      level:
        binding: main
        codec: multilevelSwitch
        history: true
    history: {}
"#;
        let catalog = parse_things_text(base, &services).unwrap();
        assert_eq!(catalog.valid.len(), 1);
        let history = catalog.valid[0].effective_history().unwrap();
        assert_eq!(history.max_rows, 10_000);
        assert_eq!(history.max_size.as_bytes(), 10 * 1024 * 1024);

        let unused = base.replace("history: true", "history: false");
        let catalog = parse_things_text(&unused, &services).unwrap();
        assert!(catalog.valid.is_empty());
        assert!(
            catalog.invalid[0]
                .errors
                .iter()
                .any(|error| error.contains("no property enables history"))
        );

        let zero = base.replace("history: {}", "history: { maxRows: 0 }");
        let catalog = parse_things_text(&zero, &services).unwrap();
        assert!(catalog.valid.is_empty());
    }

    #[test]
    fn invalid_raw_entries_survive_file_serialization() {
        let yaml = r#"
things:
  - id: good
    title: Good
    bindings:
      main: { network: ZW, node: 3 }
  - id: bad
    title: Bad
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      level: { binding: main, codec: unknownCodec }
  - title: No id
    bindings:
      main: { network: ZW, node: 4 }
"#;
        let services = vec![ServiceConfig {
            alias: Some("ZW".into()),
            protocol: 1,
            transport: 1,
            entry: "COM4".into(),
            params: Default::default(),
        }];
        // The first entry is deliberately invalid in this test fixture.
        let yaml = yaml.replace("  - id: good", "  - id: good\n    bindings: {}\n    properties: { level: { binding: main, codec: onOff } }\n  - id: duplicate");
        let catalog = parse_things_text(&yaml, &services).unwrap();
        assert!(!catalog.invalid.is_empty());
        let file = things_file_value(catalog.valid.clone(), &catalog.invalid);
        let text = serde_yaml_ng::to_string(&file).unwrap();
        assert!(text.contains("No id"));
        assert!(text.contains("unknownCodec"));
        let reparsed = parse_things_text(&text, &services).unwrap();
        assert_eq!(reparsed.invalid.len(), catalog.invalid.len());
    }

    #[test]
    fn parses_valid_and_invalid_entries_tolerantly() {
        let services = vec![ServiceConfig {
            alias: Some("ZW".into()),
            protocol: 1,
            transport: 1,
            entry: "COM4".into(),
            params: Default::default(),
        }];
        let yaml = r#"
things:
  - id: good
    title: Good
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      level:
        poll: 30s
        binding: main
        codec: multilevelSwitch
  - id: bad
    title: Bad
    bindings:
      main: { network: ZW, node: 3 }
    properties:
      level:
        binding: main
        codec: nope
"#;
        let catalog = parse_things_text(yaml, &services).unwrap();
        assert_eq!(catalog.valid.len(), 1);
        assert_eq!(catalog.valid[0].id, "good");
        assert_eq!(catalog.invalid.len(), 1);
        assert_eq!(catalog.invalid[0].id.as_deref(), Some("bad"));
        assert!(catalog.invalid[0].errors[0].contains("codec"));
    }
}
