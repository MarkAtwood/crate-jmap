//! `Chat.historyVisibility` (draft-atwood-jmap-chat-00 §Chat Object
//! Fields, jmap-chat-spec 495a43d).
//!
//! Oracle: the draft's definition: "`historyVisibility` (String, optional,
//! server-set): **Group and channel Chats.** ... This document defines
//! three values: `"joined"` ..., `"invited"` ..., `"shared"`"; "A server
//! SHOULD NOT reject a value it does not recognize from another server or
//! system and stores it as received. A value this document does not
//! define SHOULD take the form `base:detail`, where `base` is one of the
//! three values above, and a reader that does not recognize the whole
//! value uses `base` ... A value that is neither one of the three nor of
//! that form reads as `"joined"`." The draft has no Chat JSON example, so
//! each fixture is written by hand from the Chat fields, in the order the
//! struct declares them. Each decodes, compares, and re-encodes
//! byte-identically.

use jmap_chat_types::{Chat, HistoryVisibility};

fn group(visibility: &str) -> String {
    format!(
        concat!(
            r#"{{"id":"c1","kind":"group","createdAt":"2026-01-01T00:00:00Z","#,
            r#""unreadCount":0,"pinnedMessageIds":[],"muted":false,"#,
            r#""receiveTypingIndicators":true,"name":"g","members":[],"#,
            r#""historyVisibility":{},"activeCallId":null,"activeCallAccountId":null}}"#,
        ),
        visibility
    )
}

#[test]
fn defined_values_round_trip() {
    for (wire, value) in [
        ("joined", HistoryVisibility::Joined),
        ("invited", HistoryVisibility::Invited),
        ("shared", HistoryVisibility::Shared),
    ] {
        let fixture = group(&format!("\"{wire}\""));
        let chat: Chat = serde_json::from_str(&fixture).expect("deserialize Chat");
        assert_eq!(chat.history_visibility, Some(value.clone()));
        assert_eq!(value.base(), value);
        assert!(chat.extra.is_empty());
        assert_eq!(serde_json::to_string(&chat).expect("serialize"), fixture);
    }
}

/// An unknown value is stored as received; `base:detail` reads as its
/// base, anything else as `"joined"`.
#[test]
fn unknown_values_round_trip_and_read_by_base() {
    for (wire, base) in [
        ("shared:since-creation", HistoryVisibility::Shared),
        ("invited:x", HistoryVisibility::Invited),
        ("joined:x", HistoryVisibility::Joined),
        ("world_readable", HistoryVisibility::Joined),
        ("bogus:shared", HistoryVisibility::Joined),
        (":shared", HistoryVisibility::Joined),
        ("Shared", HistoryVisibility::Joined),
    ] {
        let fixture = group(&format!("\"{wire}\""));
        let chat: Chat = serde_json::from_str(&fixture).expect("deserialize Chat");
        let v = chat.history_visibility.clone().expect("present");
        assert_eq!(v, HistoryVisibility::Other(wire.to_owned()));
        assert_eq!(v.base(), base, "{wire}");
        assert_eq!(serde_json::to_string(&chat).expect("serialize"), fixture);
    }
}

/// "Absent says that the server does not report it": absent decodes to
/// `None` and stays absent.
#[test]
fn absent_stays_absent() {
    let fixture = concat!(
        r#"{"id":"c1","kind":"group","createdAt":"2026-01-01T00:00:00Z","#,
        r#""unreadCount":0,"pinnedMessageIds":[],"muted":false,"#,
        r#""receiveTypingIndicators":true,"activeCallId":null,"activeCallAccountId":null}"#,
    );
    let chat: Chat = serde_json::from_str(fixture).expect("deserialize Chat");
    assert!(chat.history_visibility.is_none());
    assert_eq!(serde_json::to_string(&chat).expect("serialize"), fixture);
}

/// A non-string value is not a history visibility.
#[test]
fn non_string_is_rejected() {
    assert!(serde_json::from_str::<Chat>(&group("1")).is_err());
}
