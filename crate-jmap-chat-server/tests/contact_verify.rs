//! `ChatContact/set` verification: `verified` with `verifiedComparisonCode`,
//! and `devices/<id>/verified` with `devices/<id>/verifiedFingerprint`.
//!
//! Oracle: draft-atwood-jmap-chat-00 (jmap-chat-spec 026bcc0)
//! §ChatContact/set: "`update` supports: ..., `verified` with
//! `verifiedComparisonCode`, and, for a device in `devices`,
//! `devices/<id>/verified` with `devices/<id>/verifiedFingerprint`. A patch
//! that sets any other property of a device, adds or removes a device, or
//! names a device not in `devices` is rejected with an `invalidProperties`
//! SetError naming the path." §Verifying a Contact: the echo is "equal
//! octet for octet to the `comparisonCode` the server would now return",
//! and "The server MUST reject the update with an `invalidProperties`
//! SetError naming `verifiedComparisonCode` when that property is absent
//! or not equal"; a code whose `comparisonCodeCovers` is `"owner"` "is
//! rejected with an `invalidProperties` SetError naming `verified`"; on a
//! `"changed"` contact a matching code "first accepts the identity the
//! contact now presents ... Devices presenting the accepted identity are
//! then `"verified"`, and any still presenting the earlier one become
//! `"changed"`"; "Setting `verified` to `false` ... needs no
//! `verifiedComparisonCode`". §ChatContactDevice: `verifiedComparisonCode`
//! and `verifiedFingerprint` are write-only: "The server does not store it
//! and never returns it."
//!
//! The contacts are seeded with `insert_object_for_test`, since nothing in
//! the reference backend computes codes or trust: the stored values stand
//! for what an end-to-end layer reported. The backend advertises
//! `urn:ietf:params:jmap:chat:trust` and every request names it in
//! `using`; `contact_trust_capability.rs` covers the capability's absence.

mod common;

use common::{ACCOUNT_ID, MemoryBackend};
use jmap_chat_server::{handle_contact_get, handle_contact_set};
use jmap_chat_types::{ChatTrustCapability, JMAP_CHAT_TRUST_URI, JMAP_CHAT_URI, OwnIdentity};
use jmap_server::HandlerOutput;
use jmap_types::Id;
use serde_json::{Value, json};

const CODE: &str = "01234 56789 01234 56789";
const FP1: &str = "11111 22222 33333";
const FP2: &str = "44444 55555 66666";

/// A request's `using`, naming the trust capability.
fn using() -> Vec<String> {
    vec![JMAP_CHAT_URI.to_owned(), JMAP_CHAT_TRUST_URI.to_owned()]
}

fn backend_with(contact: Value) -> MemoryBackend<()> {
    let backend = MemoryBackend::<()>::default()
        .with_trust_capability(ChatTrustCapability::new(OwnIdentity::default()));
    backend.register_account(&Id::from(ACCOUNT_ID));
    backend.insert_object_for_test("ChatContact", ACCOUNT_ID, "ct1", contact);
    backend
}

/// A contact whose code covers both sides, with two devices that the
/// credential binds by a means the owner can compare and has not.
fn pinned_contact(covers: &str) -> Value {
    json!({
        "id": "ct1",
        "identity": "did:webvh:QmScid:alice.example",
        "login": "alice@alice.example",
        "firstSeenAt": "2026-01-01T00:00:00Z",
        "lastSeenAt": "2026-01-01T00:00:00Z",
        "blocked": false,
        "comparisonCode": CODE,
        "comparisonCodeCovers": covers,
        "trust": "unverified",
        "devices": {
            "d1": { "fingerprint": FP1, "trust": "unverified" },
            "d2": { "fingerprint": FP2, "trust": "unverified" },
        },
    })
}

async fn update(backend: &MemoryBackend<()>, patch: Value) -> Value {
    let HandlerOutput { primary: resp, .. } = handle_contact_set(
        backend,
        &(),
        json!({ "accountId": ACCOUNT_ID, "update": { "ct1": patch } }),
        &using(),
    )
    .await
    .expect("ChatContact/set");
    resp
}

async fn stored(backend: &MemoryBackend<()>) -> Value {
    let HandlerOutput { primary: resp, .. } = handle_contact_get(
        backend,
        &(),
        json!({ "accountId": ACCOUNT_ID, "ids": ["ct1"] }),
        &using(),
    )
    .await
    .expect("ChatContact/get");
    resp["list"][0].clone()
}

fn refused(resp: &Value, properties: &[&str]) {
    assert!(resp["updated"].is_null(), "{resp}");
    assert_eq!(
        resp["notUpdated"]["ct1"],
        json!({ "type": "invalidProperties", "properties": properties }),
        "{resp}"
    );
}

/// A code that changed between the client's fetch and the owner's
/// confirmation is refused, naming the echo, and nothing changes.
#[tokio::test]
async fn stale_echo_is_refused_and_changes_nothing() {
    let backend = backend_with(pinned_contact("both"));
    let before = stored(&backend).await;
    let resp = update(
        &backend,
        json!({ "verified": true, "verifiedComparisonCode": "01234 56789 01234 56780" }),
    )
    .await;
    refused(&resp, &["verifiedComparisonCode"]);
    assert_eq!(stored(&backend).await, before);
}

/// The echo is compared octet for octet: the same digits without the
/// display form's spaces are a different value.
#[tokio::test]
async fn echo_without_display_spaces_is_refused() {
    let backend = backend_with(pinned_contact("both"));
    let resp = update(
        &backend,
        json!({ "verified": true, "verifiedComparisonCode": "01234567890123456789" }),
    )
    .await;
    refused(&resp, &["verifiedComparisonCode"]);
}

/// `verified: true` without `verifiedComparisonCode` is refused, naming
/// the missing echo.
#[tokio::test]
async fn missing_echo_is_refused() {
    let backend = backend_with(pinned_contact("both"));
    let resp = update(&backend, json!({ "verified": true })).await;
    refused(&resp, &["verifiedComparisonCode"]);
    assert_eq!(stored(&backend).await["verified"], json!(false));
}

/// A matching echo sets `verified`; the devices the code covers become
/// `"verified"` and so does the contact. `updated` carries the server-set
/// changes, and neither it nor `/get` returns the write-only echo.
#[tokio::test]
async fn matching_echo_verifies() {
    let backend = backend_with(pinned_contact("contact"));
    let resp = update(
        &backend,
        json!({ "verified": true, "verifiedComparisonCode": CODE }),
    )
    .await;
    let updated = &resp["updated"]["ct1"];
    assert_eq!(updated["verified"], json!(true), "{resp}");
    assert_eq!(updated["trust"], json!("verified"), "{resp}");
    assert!(updated.get("verifiedComparisonCode").is_none(), "{resp}");

    let c = stored(&backend).await;
    assert_eq!(c["verified"], json!(true), "{c}");
    assert_eq!(c["trust"], json!("verified"), "{c}");
    assert_eq!(c["devices"]["d1"]["trust"], json!("verified"), "{c}");
    assert_eq!(c["devices"]["d2"]["trust"], json!("verified"), "{c}");
    // A device verified through the code keeps its own `verified` false.
    assert_eq!(c["devices"]["d1"]["verified"], json!(false), "{c}");
    assert!(c.get("verifiedComparisonCode").is_none(), "{c}");
}

/// On a `"changed"` contact, a matching code over the identity the contact
/// now presents accepts it: the device presenting it becomes
/// `"verified"` and the one still presenting the earlier identity becomes
/// `"changed"`.
#[tokio::test]
async fn verifying_a_changed_contact_accepts_the_new_identity() {
    let mut contact = pinned_contact("both");
    contact["trust"] = json!("changed");
    contact["devices"]["d1"]["trust"] = json!("unverified");
    contact["devices"]["d2"]["trust"] = json!("changed");
    let backend = backend_with(contact);

    let resp = update(
        &backend,
        json!({ "verified": true, "verifiedComparisonCode": CODE }),
    )
    .await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    let c = stored(&backend).await;
    assert_eq!(c["verified"], json!(true), "{c}");
    assert_eq!(c["devices"]["d2"]["trust"], json!("verified"), "{c}");
    assert_eq!(c["devices"]["d1"]["trust"], json!("changed"), "{c}");
    assert_eq!(c["trust"], json!("changed"), "{c}");
}

/// When every device presents the new identity, accepting it leaves the
/// contact `"verified"`.
#[tokio::test]
async fn accepting_a_change_every_device_made_verifies_the_contact() {
    let mut contact = pinned_contact("both");
    contact["trust"] = json!("changed");
    contact["devices"]["d1"]["trust"] = json!("changed");
    contact["devices"]["d2"]["trust"] = json!("changed");
    let backend = backend_with(contact);

    let resp = update(
        &backend,
        json!({ "verified": true, "verifiedComparisonCode": CODE }),
    )
    .await;
    assert_eq!(resp["updated"]["ct1"]["trust"], json!("verified"), "{resp}");
}

/// A code covering only the owner verifies nothing about the contact, so
/// `verified: true` is refused naming `verified`, even with a matching
/// echo.
#[tokio::test]
async fn code_covering_only_the_owner_is_refused() {
    let backend = backend_with(pinned_contact("owner"));
    let resp = update(
        &backend,
        json!({ "verified": true, "verifiedComparisonCode": CODE }),
    )
    .await;
    refused(&resp, &["verified"]);
    assert_eq!(stored(&backend).await["verified"], json!(false));
}

/// "So is an update setting `verified` to `true` on a contact with no
/// `comparisonCode`."
#[tokio::test]
async fn contact_without_a_code_cannot_be_verified() {
    let mut contact = pinned_contact("both");
    let obj = contact.as_object_mut().expect("object");
    obj.remove("comparisonCode");
    obj.remove("comparisonCodeCovers");
    let backend = backend_with(contact);
    let resp = update(
        &backend,
        json!({ "verified": true, "verifiedComparisonCode": CODE }),
    )
    .await;
    refused(&resp, &["verified"]);
}

/// `verified: false` withdraws the confirmation and needs no echo.
#[tokio::test]
async fn withdrawing_needs_no_echo() {
    let mut contact = pinned_contact("both");
    contact["verified"] = json!(true);
    contact["trust"] = json!("verified");
    contact["devices"]["d1"]["trust"] = json!("verified");
    contact["devices"]["d2"]["trust"] = json!("verified");
    let backend = backend_with(contact);

    let resp = update(&backend, json!({ "verified": false })).await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    let c = stored(&backend).await;
    assert_eq!(c["verified"], json!(false), "{c}");
    assert_eq!(c["devices"]["d1"]["trust"], json!("unverified"), "{c}");
    assert_eq!(c["trust"], json!("unverified"), "{c}");
}

/// An echo without the `verified: true` it confirms is refused, naming
/// it: it is write-only and means nothing alone.
#[tokio::test]
async fn echo_without_verified_true_is_refused() {
    let backend = backend_with(pinned_contact("both"));
    let resp = update(&backend, json!({ "verifiedComparisonCode": CODE })).await;
    refused(&resp, &["verifiedComparisonCode"]);
    let resp = update(
        &backend,
        json!({ "verified": false, "verifiedComparisonCode": CODE }),
    )
    .await;
    refused(&resp, &["verifiedComparisonCode"]);
    let resp = update(&backend, json!({ "devices/d1/verifiedFingerprint": FP1 })).await;
    refused(&resp, &["devices/d1/verifiedFingerprint"]);
}

/// A `verified` that is not a Boolean, or an echo that is not a String,
/// is refused.
#[tokio::test]
async fn wrong_types_are_refused() {
    let backend = backend_with(pinned_contact("both"));
    let resp = update(
        &backend,
        json!({ "verified": "true", "verifiedComparisonCode": CODE }),
    )
    .await;
    refused(&resp, &["verified"]);
    let resp = update(
        &backend,
        json!({ "verified": true, "verifiedComparisonCode": 1234 }),
    )
    .await;
    refused(&resp, &["verifiedComparisonCode"]);
    let resp = update(&backend, json!({ "devices/d1/verified": null })).await;
    refused(&resp, &["devices/d1/verified"]);
}

/// A device verified by its fingerprint: the matching echo sets the
/// device's `verified` and makes it `"verified"`; the contact, with
/// another device unverified, is `"unverified"`. The echo is not stored.
#[tokio::test]
async fn matching_fingerprint_verifies_a_device() {
    let backend = backend_with(pinned_contact("both"));
    let resp = update(
        &backend,
        json!({ "devices/d1/verified": true, "devices/d1/verifiedFingerprint": FP1 }),
    )
    .await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    let c = stored(&backend).await;
    assert_eq!(c["devices"]["d1"]["verified"], json!(true), "{c}");
    assert_eq!(c["devices"]["d1"]["trust"], json!("verified"), "{c}");
    assert!(
        c["devices"]["d1"].get("verifiedFingerprint").is_none(),
        "{c}"
    );
    assert_eq!(c["devices"]["d2"]["trust"], json!("unverified"), "{c}");
    assert_eq!(c["trust"], json!("unverified"), "{c}");
    assert_eq!(c["verified"], json!(false), "{c}");
}

/// A stale fingerprint echo is refused naming its path; a missing one too.
#[tokio::test]
async fn stale_or_missing_fingerprint_is_refused() {
    let backend = backend_with(pinned_contact("both"));
    let before = stored(&backend).await;
    let resp = update(
        &backend,
        json!({ "devices/d1/verified": true, "devices/d1/verifiedFingerprint": FP2 }),
    )
    .await;
    refused(&resp, &["devices/d1/verifiedFingerprint"]);
    let resp = update(&backend, json!({ "devices/d1/verified": true })).await;
    refused(&resp, &["devices/d1/verifiedFingerprint"]);
    assert_eq!(stored(&backend).await, before);
}

/// "A device with no `fingerprint` cannot be verified, and the error names
/// `devices/<id>/verified`."
#[tokio::test]
async fn device_without_fingerprint_cannot_be_verified() {
    let mut contact = pinned_contact("both");
    contact["devices"]["d2"]
        .as_object_mut()
        .expect("device")
        .remove("fingerprint");
    let backend = backend_with(contact);
    let resp = update(
        &backend,
        json!({ "devices/d2/verified": true, "devices/d2/verifiedFingerprint": FP2 }),
    )
    .await;
    refused(&resp, &["devices/d2/verified"]);
}

/// A device not in `devices` is refused naming the path.
#[tokio::test]
async fn unknown_device_is_refused() {
    let backend = backend_with(pinned_contact("both"));
    let resp = update(
        &backend,
        json!({ "devices/d9/verified": true, "devices/d9/verifiedFingerprint": FP1 }),
    )
    .await;
    refused(
        &resp,
        &["devices/d9/verified", "devices/d9/verifiedFingerprint"],
    );
}

/// `isThisDevice` is server-set: a patch to it is refused like any other
/// device path a client may not set.
#[tokio::test]
async fn patch_to_is_this_device_is_refused() {
    let backend = backend_with(pinned_contact("both"));
    let resp = update(&backend, json!({ "devices/d1/isThisDevice": true })).await;
    refused(&resp, &["devices/d1/isThisDevice"]);
}

/// Every other device path is refused naming it, never dropped in silence:
/// a device's server-set properties, a whole device, and `devices` itself.
#[tokio::test]
async fn other_device_paths_are_refused() {
    let backend = backend_with(pinned_contact("both"));
    let before = stored(&backend).await;
    for key in [
        "devices/d1/trust",
        "devices/d1/fingerprint",
        "devices/d1",
        "devices",
    ] {
        let resp = update(&backend, json!({ key: "x" })).await;
        refused(&resp, &[key]);
    }
    // Beside a client-settable property, the whole update is refused.
    let resp = update(
        &backend,
        json!({ "displayName": "Alice", "devices/d1/trust": "verified" }),
    )
    .await;
    refused(&resp, &["devices/d1/trust"]);
    assert_eq!(stored(&backend).await, before);
}

/// `trust`, `comparisonCode` and `comparisonCodeCovers` are server-set: a
/// changed value is refused (RFC 8620 §5.3).
#[tokio::test]
async fn server_set_trust_properties_are_refused() {
    let backend = backend_with(pinned_contact("both"));
    let resp = update(&backend, json!({ "trust": "verified" })).await;
    refused(&resp, &["trust"]);
    let resp = update(&backend, json!({ "comparisonCode": "00000" })).await;
    refused(&resp, &["comparisonCode"]);
    let resp = update(&backend, json!({ "comparisonCodeCovers": "contact" })).await;
    refused(&resp, &["comparisonCodeCovers"]);
}
