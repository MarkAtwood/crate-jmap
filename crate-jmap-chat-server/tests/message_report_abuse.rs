//! `Message/reportAbuse` (draft-atwood-jmap-chat-00 §Message/reportAbuse,
//! jmap-chat-spec c4e592c).
//!
//! Oracle: §Errors: "The server MUST reject with an `invalidArguments`
//! method error a call that names no Message, a Message the account does
//! not have, Messages of more than one Chat, or a Message the owner sent."
//! §Request Arguments: "A server MUST NOT reject a report because it does
//! not recognize its reason." §Errors: "A server that has nobody to send
//! reports to answers every call with `status` `"refused"`", which is
//! what the reference backend, with nobody to send reports to, does.

mod common;

use std::sync::Arc;

use common::{ACCOUNT_ID, MemoryBackend};
use jmap_chat_server::{handle_message_report_abuse, register_chat_handlers};
use jmap_server::{Dispatcher, HandlerOutput};
use jmap_types::{Id, JmapRequest, State};
use serde_json::{Value, json};

fn message(id: &str, chat: &str, sender: &str) -> Value {
    json!({
        "id": id, "senderMsgId": format!("s-{id}"), "senderId": sender,
        "chatId": chat, "body": "b", "bodyType": "text/plain",
        "attachments": [], "mentions": [], "broadcastMentions": [],
        "actions": [], "reactions": {},
        "sentAt": "2026-01-01T00:00:00Z", "receivedAt": "2026-01-01T00:00:01Z",
        "deliveryState": "delivered"
    })
}

fn backend() -> MemoryBackend<()> {
    let backend = MemoryBackend::<()>::default();
    backend.register_account(&Id::from(ACCOUNT_ID));
    for (id, chat, sender) in [
        ("m1", "chat1", "ct1"),
        ("m2", "chat1", "ct1"),
        ("m3", "chat2", "ct1"),
        ("own", "chat1", ACCOUNT_ID),
    ] {
        backend.insert_object_for_test("Message", ACCOUNT_ID, id, message(id, chat, sender));
    }
    backend
}

async fn report(backend: &MemoryBackend<()>, args: Value) -> Result<Value, String> {
    handle_message_report_abuse(backend, &(), args)
        .await
        .map(|HandlerOutput { primary, .. }| primary)
        .map_err(|e| e.error_type.to_string())
}

#[tokio::test]
async fn refused_by_a_server_with_nobody_to_send_to() {
    let backend = backend();
    for reason in ["spam", "abuse", "abuse:harassment", "no-such-reason"] {
        let resp = report(
            &backend,
            json!({
                "accountId": ACCOUNT_ID, "messageIds": ["m1", "m2"],
                "reason": reason, "note": "n",
            }),
        )
        .await
        .expect("an unrecognized reason is not rejected");
        assert_eq!(
            resp,
            json!({ "accountId": ACCOUNT_ID, "status": "refused" }),
            "{reason}"
        );
    }
}

#[tokio::test]
async fn invalid_calls_are_invalid_arguments() {
    let backend = backend();
    for (args, why) in [
        (
            json!({ "messageIds": [], "reason": "spam" }),
            "names no Message",
        ),
        (
            json!({ "messageIds": ["m1", "nope"], "reason": "spam" }),
            "a Message the account does not have",
        ),
        (
            json!({ "messageIds": ["m1", "m3"], "reason": "spam" }),
            "Messages of more than one Chat",
        ),
        (
            json!({ "messageIds": ["m1", "own"], "reason": "spam" }),
            "a Message the owner sent",
        ),
        (json!({ "messageIds": ["m1"] }), "no reason"),
        (json!({ "reason": "spam" }), "no messageIds"),
        (
            json!({ "messageIds": ["m1"], "reason": 1 }),
            "reason not a String",
        ),
        (
            json!({ "messageIds": ["m1"], "reason": "spam", "note": 1 }),
            "note not a String",
        ),
    ] {
        let mut args = args;
        args["accountId"] = json!(ACCOUNT_ID);
        assert_eq!(
            report(&backend, args).await,
            Err("invalidArguments".to_owned()),
            "{why}"
        );
    }
}

#[tokio::test]
async fn unknown_account_is_account_not_found() {
    let backend = backend();
    assert_eq!(
        report(
            &backend,
            json!({ "accountId": "nobody", "messageIds": ["m1"], "reason": "spam" }),
        )
        .await,
        Err("accountNotFound".to_owned())
    );
}

/// `register_chat_handlers` routes the method name.
#[tokio::test]
async fn registered_on_the_dispatcher() {
    let mut dispatcher = Dispatcher::new();
    register_chat_handlers(&mut dispatcher, Arc::new(backend()));
    let request: JmapRequest = serde_json::from_value(json!({
        "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:chat"],
        "methodCalls": [["Message/reportAbuse",
            {"accountId": ACCOUNT_ID, "messageIds": ["m1"], "reason": "spam"}, "c0"]]
    }))
    .expect("request");
    let response = dispatcher.dispatch(request, (), State::from("s0")).await;
    let resp = serde_json::to_value(&response).expect("serialize");
    assert_eq!(
        resp["methodResponses"][0],
        json!(["Message/reportAbuse", {"accountId": ACCOUNT_ID, "status": "refused"}, "c0"])
    );
}
