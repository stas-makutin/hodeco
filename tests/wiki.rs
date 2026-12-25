//! Documentation coverage checks for the wiki API reference.

use hodeco_contract::api::ErrorCode;
use hodeco_contract::api::methods::Method;
use hodeco_contract::api::notifications::NotificationMethod;
use std::path::Path;

fn wiki_text() -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("wiki");
    let mut text = String::new();
    let mut entries: Vec<_> = std::fs::read_dir(&dir)
        .expect("wiki directory exists")
        .map(|entry| entry.expect("readable wiki entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    entries.sort();
    assert!(!entries.is_empty(), "wiki has markdown pages");
    for path in entries {
        text.push_str(
            &std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display())),
        );
        text.push('\n');
    }
    text
}

#[test]
fn wiki_documents_every_rpc_method() {
    let wiki = wiki_text();
    let missing: Vec<_> = Method::ALL
        .into_iter()
        .map(Method::as_str)
        .filter(|name| !wiki.contains(name))
        .collect();
    assert!(
        missing.is_empty(),
        "wiki is missing RPC methods: {}",
        missing.join(", ")
    );
}

#[test]
fn wiki_documents_every_notification() {
    let wiki = wiki_text();
    let missing: Vec<_> = NotificationMethod::ALL
        .into_iter()
        .map(NotificationMethod::as_str)
        .filter(|name| !wiki.contains(name))
        .collect();
    assert!(
        missing.is_empty(),
        "wiki is missing notifications: {}",
        missing.join(", ")
    );
}

#[test]
fn wiki_documents_every_error_code() {
    let wiki = wiki_text();
    let missing: Vec<_> = (1..=41)
        .map(|code| ErrorCode::try_from(code).expect("contiguous error codes"))
        .filter(|error| !wiki.contains(error.as_str()))
        .map(|error| error.as_str())
        .collect();
    assert!(
        missing.is_empty(),
        "wiki is missing error codes: {}",
        missing.join(", ")
    );
}
