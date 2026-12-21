//! Packaging metadata checks that do not require a package manager.

use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct NfpmConfig {
    contents: Vec<NfpmContent>,
}

#[derive(Debug, Deserialize)]
struct NfpmContent {
    dst: String,
}

#[test]
fn package_does_not_install_entities_json() {
    let config: NfpmConfig =
        serde_yaml_ng::from_str(include_str!("../packaging/nfpm.yaml")).unwrap();

    let entries: Vec<&NfpmContent> = config
        .contents
        .iter()
        .filter(|entry| entry.dst.contains("entities.json"))
        .collect();

    assert!(
        entries.is_empty(),
        "entities.json was removed and must not be packaged"
    );
}

#[test]
fn packaging_configures_and_creates_thing_history_root() {
    let system = include_str!("../packaging/config.yaml");
    assert!(system.contains("/var/lib/hodeco/things"));
    let portable = include_str!("../packaging/portable-config.yaml");
    assert!(portable.contains("things:"));
    let postinstall = include_str!("../packaging/scripts/postinstall.sh");
    assert!(postinstall.contains("/var/lib/hodeco/things"));
}
