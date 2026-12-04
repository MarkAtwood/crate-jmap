//! `senderMsgId` and `senderReactionId` as opaque bounded strings
//! (draft-atwood-jmap-chat-00 §Message IDs, §Reaction, jmap-chat-spec
//! 0283c3e).
//!
//! Oracle: "an opaque string of at least 1 and at most 255 octets in
//! UTF-8, compared octet for octet and never parsed"; §Reaction: the map
//! key "is the `senderReactionId`" of the same form. Matrix event IDs and
//! XMPP origin-ids are the draft's examples of non-ULID ids; the Matrix
//! form `$<opaque>` is used below. Fixtures are hand-written; each
//! decodes, compares and re-encodes byte-identically.

use jmap_chat_types::{
    Message, SENDER_ASSIGNED_ID_MAX_OCTETS, SenderAssignedId, SenderAssignedIdError,
};

fn message(sender_msg_id: &str, reaction_key: &str) -> String {
    format!(
        concat!(
            r#"{{"id":"01J00000000000000000000001","senderMsgId":{},"senderId":"ct1","#,
            r#""chatId":"c1","body":"b","bodyType":"text/plain","attachments":[],"#,
            r#""mentions":[],"broadcastMentions":[],"actions":[],"reactions":{{{}:"#,
            r#"{{"emoji":"x","senderId":"ct1","sentAt":"2026-01-01T00:00:00Z"}}}},"#,
            r#""sentAt":"2026-01-01T00:00:00Z","receivedAt":"2026-01-01T00:00:01Z","#,
            r#""deliveryState":"delivered"}}"#,
        ),
        serde_json::to_string(sender_msg_id).unwrap(),
        serde_json::to_string(reaction_key).unwrap(),
    )
}

#[test]
fn non_ulid_ids_round_trip() {
    for (smid, rkey) in [
        ("$Woq2vwLy8mNukf7e8oz61GxT5gpMmr/OcYcrhD9ZmZ4", "$ev/1~a"),
        ("origin-id@example.org", "+1"),
        ("1712345678.000200", "r"),
    ] {
        let fixture = message(smid, rkey);
        let m: Message = serde_json::from_str(&fixture).expect("deserialize");
        assert_eq!(m.sender_msg_id.as_str(), smid);
        assert!(m.reactions.contains_key(rkey));
        assert_eq!(serde_json::to_string(&m).expect("serialize"), fixture);
    }
}

#[test]
fn bounds_are_enforced_at_parse_time() {
    let max = "é".repeat(SENDER_ASSIGNED_ID_MAX_OCTETS / 2) + "a";
    assert_eq!(max.len(), SENDER_ASSIGNED_ID_MAX_OCTETS);
    let m: Message = serde_json::from_str(&message(&max, "r")).expect("255 octets fit");
    assert_eq!(m.sender_msg_id.as_str(), max);

    let over = max.clone() + "a";
    assert!(serde_json::from_str::<Message>(&message(&over, "r")).is_err());
    assert!(serde_json::from_str::<Message>(&message("", "r")).is_err());
    let err: SenderAssignedIdError = SenderAssignedId::new(over).expect_err("256 octets");
    assert_eq!(err.octets, 256);
    assert!(SenderAssignedId::new("").is_err());
    assert!(serde_json::from_str::<SenderAssignedId>("1").is_err());
}

/// Compared octet for octet: no normalization.
#[test]
fn compared_octet_for_octet() {
    let a = SenderAssignedId::new("e\u{301}").expect("valid");
    let b = SenderAssignedId::new("\u{e9}").expect("valid");
    assert_ne!(a, b);
    assert_ne!(
        SenderAssignedId::new("ABC").expect("valid"),
        SenderAssignedId::new("abc").expect("valid")
    );
}

/// The reaction patch key escapes `~` then `/` (RFC 6901 §3).
#[test]
fn reaction_patch_key_escapes() {
    for (id, key) in [
        ("plain", "reactions/plain"),
        ("a/b", "reactions/a~1b"),
        ("a~b", "reactions/a~0b"),
        ("~1", "reactions/~01"),
        ("/~", "reactions/~1~0"),
    ] {
        assert_eq!(SenderAssignedId::new(id).unwrap().reaction_patch_key(), key);
    }
}
