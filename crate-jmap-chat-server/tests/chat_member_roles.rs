//! Extensible `ChatMember` roles in `Chat/set` (draft-atwood-jmap-chat-00
//! §`ChatMember` `role` and §Chat/set "Updating a Chat", jmap-chat-spec
//! 93bb84b).
//!
//! Oracle: "Every server accepts `"admin"` and `"member"` as the `role`
//! value in `addMembers` and `updateMemberRoles` entries. A server MUST
//! reject a value it does not support for that Chat with an
//! `invalidProperties` SetError"; "A server stores a value it does not
//! recognize, from another server or system, as it received it"; and
//! `"owner"`: "A server that recognizes it treats it as `"admin"` wherever
//! this document or a companion requires that role."

mod common;

use common::{ACCOUNT_ID, MemoryBackend};
use jmap_chat_server::{handle_chat_get, handle_chat_set};
use jmap_chat_types::ChatMemberRole;
use jmap_server::HandlerOutput;
use jmap_types::Id;
use serde_json::{Value, json};

const CHAT: &str = "g1";

/// A group Chat in which the owner has `owner_role`, `bob` is a member and
/// `carol` holds `carol_role`, which another system set.
fn backend(roles: &[ChatMemberRole], owner_role: &str, carol_role: &str) -> MemoryBackend<()> {
    let backend = MemoryBackend::<()>::default().with_member_roles(roles.iter().cloned());
    backend.register_account(&Id::from(ACCOUNT_ID));
    for id in ["bob", "carol", "dave"] {
        backend.insert_object_for_test(
            "ChatContact",
            ACCOUNT_ID,
            id,
            json!({
                "id": id, "identity": format!("{id}@example.com"),
                "login": id, "firstSeenAt": "2026-01-01T00:00:00Z",
                "lastSeenAt": "2026-01-01T00:00:00Z", "blocked": false,
            }),
        );
    }
    backend.insert_object_for_test(
        "Chat",
        ACCOUNT_ID,
        CHAT,
        json!({
            "id": CHAT, "kind": "group", "createdAt": "2026-01-01T00:00:00Z",
            "unreadCount": 0, "name": "g",
            "members": [
                { "id": ACCOUNT_ID, "role": owner_role, "joinedAt": "2026-01-01T00:00:00Z" },
                { "id": "bob", "role": "member", "joinedAt": "2026-01-01T00:00:00Z" },
                { "id": "carol", "role": carol_role, "joinedAt": "2026-01-01T00:00:00Z" },
            ],
        }),
    );
    backend
}

async fn update(backend: &MemoryBackend<()>, patch: Value) -> Value {
    let HandlerOutput { primary, .. } = handle_chat_set(
        backend,
        &(),
        &std::collections::BTreeMap::new(),
        json!({ "accountId": ACCOUNT_ID, "update": { CHAT: patch } }),
        &[],
    )
    .await
    .expect("Chat/set");
    primary
}

async fn members(backend: &MemoryBackend<()>) -> Value {
    let HandlerOutput { primary, .. } = handle_chat_get(
        backend,
        &(),
        json!({ "accountId": ACCOUNT_ID, "ids": [CHAT] }),
        &[],
    )
    .await
    .expect("Chat/get");
    primary["list"][0]["members"].clone()
}

/// A backend that supports `"moderator"` accepts it in `updateMemberRoles`
/// and `addMembers`; one that does not refuses it.
#[tokio::test]
async fn supported_role_is_accepted_unsupported_refused() {
    let with = backend(&[ChatMemberRole::Moderator], "admin", "member");
    let resp = update(
        &with,
        json!({ "updateMemberRoles": [{ "id": "bob", "role": "moderator" }] }),
    )
    .await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    let resp = update(
        &with,
        json!({ "addMembers": [{ "id": "dave", "role": "moderator" }] }),
    )
    .await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    let m = members(&with).await;
    assert_eq!(m[1]["role"], json!("moderator"), "{m}");
    assert_eq!(m[3]["role"], json!("moderator"), "{m}");

    let without = backend(&[], "admin", "member");
    for patch in [
        json!({ "updateMemberRoles": [{ "id": "bob", "role": "moderator" }] }),
        json!({ "addMembers": [{ "id": "dave", "role": "owner" }] }),
    ] {
        let resp = update(&without, patch.clone()).await;
        assert_eq!(
            resp["notUpdated"][CHAT]["type"], "invalidProperties",
            "{patch}: {resp}"
        );
    }
}

/// An owner whose role is `"owner"` has admin authority: they may rename
/// the group and change roles.
#[tokio::test]
async fn owner_role_has_admin_authority() {
    let backend = backend(&[], "owner", "member");
    let resp = update(&backend, json!({ "name": "renamed" })).await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    let resp = update(
        &backend,
        json!({ "updateMemberRoles": [{ "id": "bob", "role": "admin" }] }),
    )
    .await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
}

/// An owner holding a role the server does not recognize has no admin
/// authority; a role another system set for someone else is kept as
/// received through an unrelated change.
#[tokio::test]
async fn unknown_role_has_no_authority_and_is_kept() {
    let unknown = backend(&[], "superuser", "moderator:junior");
    let resp = update(&unknown, json!({ "name": "renamed" })).await;
    assert_eq!(resp["notUpdated"][CHAT]["type"], "forbidden", "{resp}");

    let admin = backend(&[], "admin", "moderator:junior");
    let resp = update(&admin, json!({ "removeMembers": ["bob"] })).await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    let m = members(&admin).await;
    assert_eq!(m[1]["role"], json!("moderator:junior"), "{m}");
}
