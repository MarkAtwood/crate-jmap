//! `Message/reportAbuse` arguments (draft-atwood-jmap-chat-00
//! §Message/reportAbuse, jmap-chat-spec c4e592c).
//!
//! Oracle: the draft's Request Arguments (`accountId`, `messageIds`,
//! `reason`: "`"spam"` ... and `"abuse"`", `note` optional) and Response
//! (`accountId`, `status`: "`"accepted"` ... and `"refused"`", with "values
//! of the form `refused:detail`" a binding may define). The draft has no
//! JSON example, so the fixtures are written by hand from those
//! definitions, members in the order the structs declare them; the MIMI
//! fixtures use the `reasonCode` and `hubStatus` of
//! draft-atwood-jmap-chat-mimi-00 §Reporting Abuse and its
//! `refused:notAllowed`. Each decodes, compares, and re-encodes
//! byte-identically.

use jmap_chat_types::{AbuseReason, ReportAbuseRequest, ReportAbuseResponse, ReportStatus};
use jmap_types::Id;

#[test]
fn request_round_trips() {
    let fixture = concat!(
        r#"{"accountId":"a1","messageIds":["m1","m2"],"reason":"spam","#,
        r#""note":"same link in every group"}"#,
    );
    let r: ReportAbuseRequest = serde_json::from_str(fixture).expect("deserialize");
    assert_eq!(r.account_id, Id::from("a1"));
    assert_eq!(r.message_ids, vec![Id::from("m1"), Id::from("m2")]);
    assert_eq!(r.reason, AbuseReason::Spam);
    assert_eq!(r.note.as_deref(), Some("same link in every group"));
    assert!(r.extra.is_empty());
    assert_eq!(serde_json::to_string(&r).expect("serialize"), fixture);
}

/// A binding argument (MIMI's `reasonCode`) and an unknown `base:detail`
/// reason are kept; the reason reads by its base, an unrecognized one
/// without a known base as `"abuse"`.
#[test]
fn request_with_binding_argument_and_unknown_reason() {
    let fixture = r#"{"accountId":"a1","messageIds":["m1"],"reason":"spam:bulk","reasonCode":7}"#;
    let r: ReportAbuseRequest = serde_json::from_str(fixture).expect("deserialize");
    assert_eq!(r.reason, AbuseReason::Other("spam:bulk".to_owned()));
    assert_eq!(r.reason.base(), AbuseReason::Spam);
    assert_eq!(r.extra.get("reasonCode"), Some(&serde_json::json!(7)));
    assert!(r.note.is_none());
    assert_eq!(serde_json::to_string(&r).expect("serialize"), fixture);
    for (wire, base) in [
        ("abuse:harassment", AbuseReason::Abuse),
        ("harassment", AbuseReason::Abuse),
        ("Spam", AbuseReason::Abuse),
        ("abuse", AbuseReason::Abuse),
        ("spam", AbuseReason::Spam),
    ] {
        let r: AbuseReason = serde_json::from_value(serde_json::json!(wire)).expect("reason");
        assert_eq!(r.base(), base, "{wire}");
    }
}

/// `reason` and `messageIds` are required.
#[test]
fn request_requires_reason_and_message_ids() {
    assert!(
        serde_json::from_str::<ReportAbuseRequest>(r#"{"accountId":"a1","messageIds":["m1"]}"#)
            .is_err()
    );
    assert!(
        serde_json::from_str::<ReportAbuseRequest>(r#"{"accountId":"a1","reason":"spam"}"#)
            .is_err()
    );
}

#[test]
fn response_round_trips() {
    for (fixture, status, base) in [
        (
            r#"{"accountId":"a1","status":"accepted"}"#,
            ReportStatus::Accepted,
            ReportStatus::Accepted,
        ),
        (
            r#"{"accountId":"a1","status":"refused"}"#,
            ReportStatus::Refused,
            ReportStatus::Refused,
        ),
        (
            r#"{"accountId":"a1","status":"refused:notAllowed","hubStatus":403}"#,
            ReportStatus::Other("refused:notAllowed".to_owned()),
            ReportStatus::Refused,
        ),
        (
            r#"{"accountId":"a1","status":"accepted:queued"}"#,
            ReportStatus::Other("accepted:queued".to_owned()),
            ReportStatus::Accepted,
        ),
        (
            r#"{"accountId":"a1","status":"pending"}"#,
            ReportStatus::Other("pending".to_owned()),
            ReportStatus::Refused,
        ),
    ] {
        let r: ReportAbuseResponse = serde_json::from_str(fixture).expect("deserialize");
        assert_eq!(r.status, status, "{fixture}");
        assert_eq!(r.status.base(), base, "{fixture}");
        assert_eq!(serde_json::to_string(&r).expect("serialize"), fixture);
    }
}
