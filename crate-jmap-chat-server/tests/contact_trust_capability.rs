//! The `urn:ietf:params:jmap:chat:trust` gate on the identity and trust
//! properties, and the backend's own writes of them.
//!
//! Oracle: draft-atwood-jmap-chat-00 (jmap-chat-spec 643e8c0) §The
//! urn:ietf:params:jmap:chat:trust Capability: "The properties this
//! section defines on ChatContact ... and on Message ..., and the
//! `ChatContact/set` patches that set them ..., belong to this capability.
//! A server returns them, and accepts those patches, only for an account
//! that has the capability and in a request whose `using` names it ...
//! Otherwise it omits them, and rejects a patch naming one with an
//! `invalidProperties` SetError." §Verification Methods: when a method a
//! scheme defines completes, "the server records the result as if the
//! owner had confirmed the corresponding static value: it sets the
//! contact's `verified` when the method verified the contact's identity".
//!
//! The stored records are hand-written from §ChatContact Properties and
//! §Message Properties and seeded with `insert_object_for_test`.

mod common;

use common::{ACCOUNT_ID, MemoryBackend};
use jmap_chat_server::{ChatStore, handle_contact_get, handle_contact_set, message};
use jmap_chat_types::{ChatContact, ChatTrustCapability, JMAP_CHAT_TRUST_URI, JMAP_CHAT_URI};
use jmap_chat_types::{OwnIdentity, Trust};
use jmap_server::HandlerOutput;
use jmap_types::{Id, PatchObject};
use serde_json::{Value, json};

const CODE: &str = "01234 56789 01234 56789";
const FP1: &str = "11111 22222 33333";

/// The `ChatContact` properties of the capability, as returned.
const CONTACT_TRUST: &[&str] = &[
    "comparisonCode",
    "comparisonCodeCovers",
    "trust",
    "verified",
    "devices",
];

fn with_trust() -> Vec<String> {
    vec![JMAP_CHAT_URI.to_owned(), JMAP_CHAT_TRUST_URI.to_owned()]
}

fn without_trust() -> Vec<String> {
    vec![JMAP_CHAT_URI.to_owned()]
}

fn contact() -> Value {
    json!({
        "id": "ct1",
        "identity": "did:webvh:QmScid:alice.example",
        "login": "alice@alice.example",
        "firstSeenAt": "2026-01-01T00:00:00Z",
        "lastSeenAt": "2026-01-01T00:00:00Z",
        "blocked": false,
        "comparisonCode": CODE,
        "comparisonCodeCovers": "both",
        "trust": "unverified",
        "verified": false,
        "devices": { "d1": { "fingerprint": FP1, "trust": "unverified" } },
    })
}

fn inbound_message() -> Value {
    json!({
        "id": "m1",
        "senderMsgId": "peer-msg-1",
        "senderId": "ct1",
        "senderDeviceId": "d1",
        "senderTrust": "unverified",
        "chatId": "chat1",
        "body": "b",
        "bodyType": "text/plain",
        "attachments": [],
        "mentions": [],
        "broadcastMentions": [],
        "actions": [],
        "reactions": {},
        "sentAt": "2026-01-01T00:00:00Z",
        "receivedAt": "2026-01-01T00:00:01Z",
        "deliveryState": "delivered"
    })
}

/// A backend holding `contact()`, a direct Chat with it and
/// `inbound_message()`, advertising the trust capability when `trust`.
fn backend(trust: bool) -> MemoryBackend<()> {
    let mut backend = MemoryBackend::<()>::default();
    if trust {
        backend = backend.with_trust_capability(ChatTrustCapability::new(OwnIdentity::default()));
    }
    backend.register_account(&Id::from(ACCOUNT_ID));
    backend.insert_object_for_test("ChatContact", ACCOUNT_ID, "ct1", contact());
    backend.insert_object_for_test(
        "Chat",
        ACCOUNT_ID,
        "chat1",
        json!({
            "id": "chat1",
            "kind": "direct",
            "contactId": "ct1",
            "createdAt": "2026-01-01T00:00:00Z",
            "unreadCount": 0,
            "pinnedMessageIds": [],
        }),
    );
    backend.insert_object_for_test("Message", ACCOUNT_ID, "m1", inbound_message());
    backend
}

async fn get_contact(backend: &MemoryBackend<()>, using: &[String]) -> Value {
    let HandlerOutput { primary, .. } = handle_contact_get(
        backend,
        &(),
        json!({ "accountId": ACCOUNT_ID, "ids": ["ct1"] }),
        using,
    )
    .await
    .expect("ChatContact/get");
    primary["list"][0].clone()
}

async fn set_contact(backend: &MemoryBackend<()>, patch: Value, using: &[String]) -> Value {
    let HandlerOutput { primary, .. } = handle_contact_set(
        backend,
        &(),
        json!({ "accountId": ACCOUNT_ID, "update": { "ct1": patch } }),
        using,
    )
    .await
    .expect("ChatContact/set");
    primary
}

async fn get_message(backend: &MemoryBackend<()>, using: &[String]) -> Value {
    let HandlerOutput { primary, .. } = message::handle_message_get(
        backend,
        &(),
        json!({ "accountId": ACCOUNT_ID, "ids": ["m1"] }),
        using,
    )
    .await
    .expect("Message/get");
    primary["list"][0].clone()
}

fn assert_no_contact_trust(contact: &Value) {
    for p in CONTACT_TRUST {
        assert!(contact.get(*p).is_none(), "{p} returned: {contact}");
    }
}

/// An account without the capability: `/get` omits every trust property
/// even when the request names it.
#[tokio::test]
async fn without_capability_get_omits_trust_properties() {
    let backend = backend(false);
    let c = get_contact(&backend, &with_trust()).await;
    assert_eq!(c["id"], json!("ct1"));
    assert_no_contact_trust(&c);
    let m = get_message(&backend, &with_trust()).await;
    assert_eq!(m["id"], json!("m1"));
    assert!(m.get("senderDeviceId").is_none(), "{m}");
    assert!(m.get("senderTrust").is_none(), "{m}");
}

/// An account with the capability, in a request whose `using` does not
/// name it: the properties are omitted too.
#[tokio::test]
async fn capability_not_in_using_omits_trust_properties() {
    let backend = backend(true);
    assert_no_contact_trust(&get_contact(&backend, &without_trust()).await);
    let m = get_message(&backend, &without_trust()).await;
    assert!(m.get("senderDeviceId").is_none(), "{m}");
    assert!(m.get("senderTrust").is_none(), "{m}");
}

/// With the capability on the account and in `using`, they are returned.
#[tokio::test]
async fn capability_in_using_returns_trust_properties() {
    let backend = backend(true);
    let c = get_contact(&backend, &with_trust()).await;
    assert_eq!(c["comparisonCode"], json!(CODE));
    assert_eq!(c["trust"], json!("unverified"));
    assert_eq!(c["verified"], json!(false));
    assert_eq!(c["devices"]["d1"]["fingerprint"], json!(FP1));
    let m = get_message(&backend, &with_trust()).await;
    assert_eq!(m["senderDeviceId"], json!("d1"));
    assert_eq!(m["senderTrust"], json!("unverified"));
}

/// Without the capability every patch naming a trust property is refused
/// with `invalidProperties` naming each key, whatever its value, and the
/// record is unchanged.
#[tokio::test]
async fn without_capability_trust_patches_are_refused() {
    for (trust, using) in [(false, with_trust()), (true, without_trust())] {
        let backend = backend(trust);
        for (patch, named) in [
            (json!({ "verified": false }), vec!["verified"]),
            (
                json!({ "verified": true, "verifiedComparisonCode": CODE }),
                vec!["verified", "verifiedComparisonCode"],
            ),
            (
                json!({
                    "devices/d1/verified": true,
                    "devices/d1/verifiedFingerprint": FP1,
                }),
                vec!["devices/d1/verified", "devices/d1/verifiedFingerprint"],
            ),
            (json!({ "trust": "unverified" }), vec!["trust"]),
        ] {
            let resp = set_contact(&backend, patch.clone(), &using).await;
            assert!(resp["updated"].is_null(), "{patch}: {resp}");
            assert_eq!(
                resp["notUpdated"]["ct1"],
                json!({ "type": "invalidProperties", "properties": named }),
                "{patch}: {resp}"
            );
        }
        let backend_view = get_contact(&backend, &with_trust()).await;
        if trust {
            assert_eq!(backend_view["verified"], json!(false));
            assert_eq!(backend_view["devices"]["d1"]["trust"], json!("unverified"));
        }
    }
}

/// Without the capability a patch of an ordinary property still applies,
/// and `updated` does not leak the trust properties the backend returns.
#[tokio::test]
async fn without_capability_other_patches_apply_and_report_no_trust() {
    let backend = backend(false);
    let resp = set_contact(&backend, json!({ "displayName": "Al" }), &with_trust()).await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    if let Some(updated) = resp["updated"]["ct1"].as_object() {
        let updated = Value::Object(updated.clone());
        assert_no_contact_trust(&updated);
    }
    assert_eq!(
        get_contact(&backend, &with_trust()).await["displayName"],
        json!("Al")
    );
}

/// `Message/set` without the capability refuses a patch naming
/// `senderTrust` or `senderDeviceId` with `invalidProperties`.
#[tokio::test]
async fn without_capability_message_trust_patch_is_refused() {
    let backend = backend(false);
    let HandlerOutput { primary: resp, .. } = message::handle_message_set(
        &backend,
        &(),
        &Default::default(),
        json!({
            "accountId": ACCOUNT_ID,
            "update": { "m1": { "senderTrust": "unverified" } },
        }),
        &with_trust(),
    )
    .await
    .expect("Message/set");
    assert_eq!(
        resp["notUpdated"]["m1"],
        json!({ "type": "invalidProperties", "properties": ["senderTrust"] }),
        "{resp}"
    );
}

/// A write that is not a verification recomputes nothing: the backend's
/// own `trust`, which its end-to-end layer computed, stands although every
/// device is `"verified"`. Before the fix, any `ChatContact` update
/// recomputed the summary from the devices and replaced it.
#[tokio::test]
async fn non_verification_write_keeps_backend_trust() {
    let backend = backend(true);
    backend.insert_object_for_test(
        "ChatContact",
        ACCOUNT_ID,
        "ct1",
        json!({
            "id": "ct1",
            "identity": "bob@example.com",
            "login": "bob@example.com",
            "firstSeenAt": "2026-01-01T00:00:00Z",
            "lastSeenAt": "2026-01-01T00:00:00Z",
            "blocked": false,
            "trust": "providerVouched",
            "devices": { "d1": { "trust": "verified", "verified": true } },
        }),
    );
    let resp = set_contact(&backend, json!({ "displayName": "Bob" }), &with_trust()).await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    assert_eq!(
        get_contact(&backend, &with_trust()).await["trust"],
        json!("providerVouched")
    );
}

/// The backend's own projection write of what its end-to-end layer
/// computed, `verified` included, is stored as given: no echo is asked
/// for and no trust is recomputed.
#[tokio::test]
async fn backend_projection_write_is_stored_as_given() {
    let backend = backend(true);
    let patch = json!({
        "verified": true,
        "trust": "changed",
        "devices": { "d1": { "fingerprint": FP1, "trust": "changed", "verified": false } },
    });
    let updated = ChatStore::update_object::<ChatContact>(
        &backend,
        &(),
        &Id::from(ACCOUNT_ID),
        &Id::from("ct1"),
        serde_json::from_value::<PatchObject>(patch).expect("patch"),
    )
    .await
    .expect("projection write");
    let stored = get_contact(&backend, &with_trust()).await;
    assert_eq!(stored["verified"], json!(true));
    assert_eq!(stored["trust"], json!("changed"));
    assert_eq!(stored["devices"]["d1"]["trust"], json!("changed"));
    if let Some(c) = updated {
        assert_eq!(c.trust, Some(Trust::Changed));
    }
}

/// A scheme-defined verification method completing: the server sets
/// `verified` without an echo (§Verification Methods), which only the
/// backend can write, since `ChatContact/set` refuses it. The devices the
/// contact's identity covers become `"verified"`, as for a confirmed code.
#[tokio::test]
async fn scheme_verification_without_echo_is_recorded() {
    let backend = backend(true);
    ChatStore::update_object::<ChatContact>(
        &backend,
        &(),
        &Id::from(ACCOUNT_ID),
        &Id::from("ct1"),
        serde_json::from_value::<PatchObject>(json!({ "verified": true })).expect("patch"),
    )
    .await
    .expect("scheme verification");
    let stored = get_contact(&backend, &with_trust()).await;
    assert_eq!(stored["verified"], json!(true));
    assert_eq!(stored["devices"]["d1"]["trust"], json!("verified"));
    assert_eq!(stored["trust"], json!("verified"));

    // The owner's own patch still needs the echo.
    let resp = set_contact(&backend, json!({ "verified": true }), &with_trust()).await;
    assert_eq!(
        resp["notUpdated"]["ct1"],
        json!({ "type": "invalidProperties", "properties": ["verifiedComparisonCode"] }),
        "{resp}"
    );
}
