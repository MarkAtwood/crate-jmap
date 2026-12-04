//! `ChatMember.membership` (draft-atwood-jmap-chat-00 §ChatMember,
//! §Invitations, jmap-chat-spec 84e91a4).
//!
//! Oracle: "`membership` (String, optional, server-set): `"invited"` while
//! this participant has been invited to the group ... and has neither
//! accepted nor declined. Absent once the participant has joined ... A
//! client treats a value it does not recognize as `"invited"`". The
//! fixtures are hand-written from that text, members in the order the
//! struct declares them; each decodes, compares and re-encodes
//! byte-identically.

use jmap_chat_types::{ChatMember, Membership};

#[test]
fn invited_round_trips() {
    let fixture = concat!(
        r#"{"id":"a1","role":"member","joinedAt":"2026-01-01T00:00:00Z","#,
        r#""invitedBy":"bob","membership":"invited"}"#,
    );
    let m: ChatMember = serde_json::from_str(fixture).expect("deserialize");
    assert_eq!(m.membership, Some(Membership::Invited));
    assert!(m.extra.is_empty());
    assert_eq!(serde_json::to_string(&m).expect("serialize"), fixture);
}

#[test]
fn joined_member_has_no_membership() {
    let fixture = r#"{"id":"a1","role":"member","joinedAt":"2026-01-01T00:00:00Z"}"#;
    let m: ChatMember = serde_json::from_str(fixture).expect("deserialize");
    assert!(m.membership.is_none());
    assert_eq!(serde_json::to_string(&m).expect("serialize"), fixture);
}

#[test]
fn unknown_membership_is_kept_and_pending() {
    let fixture =
        r#"{"id":"a1","role":"member","joinedAt":"2026-01-01T00:00:00Z","membership":"knocked"}"#;
    let m: ChatMember = serde_json::from_str(fixture).expect("deserialize");
    let s = m.membership.clone().expect("present");
    assert_eq!(s, Membership::Other("knocked".to_owned()));
    assert!(s.is_pending());
    assert!(Membership::Invited.is_pending());
    assert_eq!(serde_json::to_string(&m).expect("serialize"), fixture);
}
