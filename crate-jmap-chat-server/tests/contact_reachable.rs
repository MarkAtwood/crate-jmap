//! `ChatContact.reachable` is server-set: `ChatContact/set` refuses it and
//! `ChatContact/get` returns it.
//!
//! Oracle: draft-atwood-jmap-chat-00 (jmap-chat-spec 97bf3ed) §ChatContact:
//! "`reachable` (Boolean, server-set)", and §ChatContact/set: "`create`
//! accepts only `identity`" and "`update` supports: `blocked`,
//! `displayName`". RFC 8620 §5.3: a server-set property "different to the
//! current value" is `invalidProperties`, with "a property called
//! `properties` with the list of invalid properties".
//!
//! A newly created ChatContact does not report `reachable` (optional since
//! jmap-chat-spec 643e8c0), so each update sends `true`, which differs
//! from the stored value and so is outside the
//! RFC 8620 §5.3 identical-value allowance.

mod common;

use common::{ACCOUNT_ID, MemoryBackend};
use jmap_chat_server::{handle_contact_get, handle_contact_set};
use jmap_server::HandlerOutput;
use jmap_types::Id;
use serde_json::{Value, json};

fn backend() -> MemoryBackend<()> {
    let backend = MemoryBackend::<()>::default();
    backend.register_account(&Id::from(ACCOUNT_ID));
    backend
}

async fn set(backend: &MemoryBackend<()>, args: Value) -> Value {
    let mut args = args;
    args["accountId"] = json!(ACCOUNT_ID);
    let HandlerOutput { primary: resp, .. } = handle_contact_set(backend, &(), args, &[])
        .await
        .expect("ChatContact/set");
    resp
}

async fn get_all(backend: &MemoryBackend<()>) -> Value {
    let HandlerOutput { primary: resp, .. } = handle_contact_get(
        backend,
        &(),
        json!({ "accountId": ACCOUNT_ID, "ids": null }),
        &[],
    )
    .await
    .expect("ChatContact/get");
    resp["list"].clone()
}

async fn create_alice(backend: &MemoryBackend<()>) -> String {
    let resp = set(
        backend,
        json!({ "create": { "k1": { "identity": "alice@example.com" } } }),
    )
    .await;
    resp["created"]["k1"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("create failed: {resp}"))
        .to_owned()
}

/// A create carrying `reachable` is refused, and nothing is recorded.
#[tokio::test]
async fn create_with_reachable_rejected() {
    let backend = backend();
    let resp = set(
        &backend,
        json!({ "create": { "k1": { "identity": "alice@example.com", "reachable": true } } }),
    )
    .await;
    assert!(resp["created"].is_null(), "{resp}");
    assert_eq!(
        resp["notCreated"]["k1"],
        json!({ "type": "invalidProperties", "properties": ["reachable"] }),
        "{resp}"
    );
    assert_eq!(get_all(&backend).await, json!([]));
}

/// An update carrying only `reachable` is refused with `invalidProperties`
/// naming it, and the property stays absent (unreported, which the draft
/// distinguishes from `false` since jmap-chat-spec 643e8c0).
#[tokio::test]
async fn update_of_reachable_alone_rejected() {
    let backend = backend();
    let id = create_alice(&backend).await;

    let resp = set(
        &backend,
        json!({ "update": { &id: { "reachable": true } } }),
    )
    .await;
    assert!(resp["updated"].is_null(), "{resp}");
    assert_eq!(
        resp["notUpdated"][&id],
        json!({ "type": "invalidProperties", "properties": ["reachable"] }),
        "{resp}"
    );
    assert!(get_all(&backend).await[0].get("reachable").is_none());
}

/// An update carrying `reachable` beside the client-settable `displayName`
/// is refused as a whole: neither property changes.
#[tokio::test]
async fn update_of_reachable_with_display_name_changes_nothing() {
    let backend = backend();
    let id = create_alice(&backend).await;

    let resp = set(
        &backend,
        json!({ "update": { &id: { "displayName": "Alice", "reachable": true } } }),
    )
    .await;
    assert!(resp["updated"].is_null(), "{resp}");
    assert_eq!(
        resp["notUpdated"][&id],
        json!({ "type": "invalidProperties", "properties": ["reachable"] }),
        "{resp}"
    );
    let list = get_all(&backend).await;
    assert!(list[0].get("reachable").is_none(), "{list}");
    assert!(list[0].get("displayName").is_none(), "{list}");
}

/// `ChatContact/get` returns `reachable` as the server stored it.
#[tokio::test]
async fn get_returns_reachable() {
    let backend = backend();
    backend.insert_object_for_test(
        "ChatContact",
        ACCOUNT_ID,
        "ct1",
        json!({
            "id": "ct1",
            "identity": "alice@example.com",
            "login": "alice@example.com",
            "firstSeenAt": "2026-01-01T00:00:00Z",
            "lastSeenAt": "2026-01-01T00:00:00Z",
            "blocked": false,
            "reachable": true,
        }),
    );
    let list = get_all(&backend).await;
    assert_eq!(list[0]["id"], json!("ct1"), "{list}");
    assert_eq!(list[0]["reachable"], json!(true), "{list}");
}
