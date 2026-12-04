//! Directed invitations to a group Chat (draft-atwood-jmap-chat-00
//! §Invitations, §ChatMember `membership`, §Chat/set "Updating a Chat",
//! jmap-chat-spec 84e91a4).
//!
//! Oracle: "An owner who is invited sees the group as a Chat in which their
//! own ChatMember entry ... has `membership` `"invited"` ... The owner
//! accepts with the `acceptInvitation` patch key of `Chat/set`, and
//! declines by destroying the Chat with `Chat/set` destroy ... while the
//! invitation stands it rejects a `Message/set` create in the Chat with a
//! `forbidden` SetError." §Chat/set: `acceptInvitation` (Boolean) "whose
//! only accepted value is `true` ... the owner's `membership` becomes
//! absent ... A server MUST reject the key with a `forbidden` SetError for
//! any other Chat". §ChatMember: "A client treats a value it does not
//! recognize as `"invited"`".

mod common;

use common::{ACCOUNT_ID, MemoryBackend};
use jmap_chat_server::{handle_chat_get, handle_chat_set, message};
use jmap_server::HandlerOutput;
use jmap_types::Id;
use serde_json::{Value, json};

const GROUP: &str = "g1";
const DIRECT: &str = "d1";

fn backend(owner_membership: Option<&str>) -> MemoryBackend<()> {
    let backend = MemoryBackend::<()>::default();
    backend.register_account(&Id::from(ACCOUNT_ID));
    backend.insert_object_for_test(
        "ChatContact",
        ACCOUNT_ID,
        "bob",
        json!({
            "id": "bob", "identity": "bob@example.com", "login": "bob",
            "firstSeenAt": "2026-01-01T00:00:00Z", "lastSeenAt": "2026-01-01T00:00:00Z",
            "blocked": false,
        }),
    );
    let mut owner = json!({
        "id": ACCOUNT_ID, "role": "member", "joinedAt": "2026-01-01T00:00:00Z",
        "invitedBy": "bob",
    });
    if let Some(m) = owner_membership {
        owner["membership"] = json!(m);
    }
    backend.insert_object_for_test(
        "Chat",
        ACCOUNT_ID,
        GROUP,
        json!({
            "id": GROUP, "kind": "group", "createdAt": "2026-01-01T00:00:00Z",
            "unreadCount": 0, "name": "g",
            "members": [
                owner,
                { "id": "bob", "role": "admin", "joinedAt": "2026-01-01T00:00:00Z" },
            ],
        }),
    );
    backend.insert_object_for_test(
        "Chat",
        ACCOUNT_ID,
        DIRECT,
        json!({
            "id": DIRECT, "kind": "direct", "contactId": "bob",
            "createdAt": "2026-01-01T00:00:00Z", "unreadCount": 0,
        }),
    );
    backend
}

async fn set(backend: &MemoryBackend<()>, args: Value) -> Value {
    let mut args = args;
    args["accountId"] = json!(ACCOUNT_ID);
    let HandlerOutput { primary, .. } =
        handle_chat_set(backend, &(), &std::collections::BTreeMap::new(), args, &[])
            .await
            .expect("Chat/set");
    primary
}

async fn get(backend: &MemoryBackend<()>, id: &str) -> Value {
    let HandlerOutput { primary, .. } = handle_chat_get(
        backend,
        &(),
        json!({ "accountId": ACCOUNT_ID, "ids": [id] }),
        &[],
    )
    .await
    .expect("Chat/get");
    primary["list"][0].clone()
}

async fn send(backend: &MemoryBackend<()>, chat: &str) -> Value {
    let HandlerOutput { primary, .. } = message::handle_message_set(
        backend,
        &(),
        &Default::default(),
        json!({
            "accountId": ACCOUNT_ID,
            "create": { "k1": {
                "chatId": chat, "body": "hi", "bodyType": "text/plain",
                "sentAt": "2026-01-02T00:00:00Z",
            } },
        }),
        &[],
    )
    .await
    .expect("Message/set");
    primary
}

#[tokio::test]
async fn invited_owner_cannot_send_until_accepting() {
    let backend = backend(Some("invited"));
    let resp = send(&backend, GROUP).await;
    assert_eq!(resp["notCreated"]["k1"]["type"], "forbidden", "{resp}");

    let resp = set(
        &backend,
        json!({ "update": { GROUP: { "acceptInvitation": true } } }),
    )
    .await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
    let chat = get(&backend, GROUP).await;
    let owner = &chat["members"][0];
    assert_eq!(owner["id"], json!(ACCOUNT_ID), "{chat}");
    assert!(owner.get("membership").is_none(), "{chat}");
    assert_eq!(owner["invitedBy"], json!("bob"), "{chat}");
    assert_eq!(chat["members"][1]["role"], json!("admin"), "{chat}");

    let resp = send(&backend, GROUP).await;
    assert!(resp["created"]["k1"].is_object(), "{resp}");
}

/// A `membership` the server does not recognize reads as `"invited"`: the
/// owner cannot send, and may accept.
#[tokio::test]
async fn unknown_membership_reads_as_invited() {
    let backend = backend(Some("knocked"));
    let resp = send(&backend, GROUP).await;
    assert_eq!(resp["notCreated"]["k1"]["type"], "forbidden", "{resp}");
    let resp = set(
        &backend,
        json!({ "update": { GROUP: { "acceptInvitation": true } } }),
    )
    .await;
    assert!(resp["notUpdated"].is_null(), "{resp}");
}

/// `acceptInvitation` on a Chat the owner is not invited to, or on a
/// Chat that is not a group, is `forbidden`; a value other than `true` is
/// `invalidProperties`.
#[tokio::test]
async fn accept_invitation_refusals() {
    let joined = backend(None);
    for chat in [GROUP, DIRECT] {
        let resp = set(
            &joined,
            json!({ "update": { chat: { "acceptInvitation": true } } }),
        )
        .await;
        assert_eq!(
            resp["notUpdated"][chat]["type"], "forbidden",
            "{chat}: {resp}"
        );
    }
    let invited = backend(Some("invited"));
    for value in [json!(false), json!("true"), Value::Null] {
        let resp = set(
            &invited,
            json!({ "update": { GROUP: { "acceptInvitation": value } } }),
        )
        .await;
        assert_eq!(
            resp["notUpdated"][GROUP],
            json!({ "type": "invalidProperties", "properties": ["acceptInvitation"] }),
            "{value}: {resp}"
        );
    }
    assert_eq!(
        get(&invited, GROUP).await["members"][0]["membership"],
        json!("invited")
    );
}

/// Declining is `Chat/set` destroy.
#[tokio::test]
async fn decline_is_destroy() {
    let backend = backend(Some("invited"));
    let resp = set(&backend, json!({ "destroy": [GROUP] })).await;
    assert_eq!(resp["destroyed"], json!([GROUP]), "{resp}");
}
