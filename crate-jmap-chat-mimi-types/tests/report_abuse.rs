//! The MIMI binding of `Message/reportAbuse`
//! (draft-atwood-jmap-chat-mimi-00 §Reporting Abuse, jmap-chat-spec
//! c4e592c): `reasonCode` (UnsignedInt, optional) on the request,
//! `hubStatus` (UnsignedInt) on the response, and the statuses
//! `"refused:notAllowed"` and `"refused:unverifiedMessage"`. The fixtures
//! are hand-written from that text over the core argument shapes.

use jmap_chat_mimi_types::{
    ReasonCodeError, STATUS_REFUSED_NOT_ALLOWED, STATUS_REFUSED_UNVERIFIED_MESSAGE,
    report_hub_status, report_reason_code,
};
use jmap_chat_types::{ReportAbuseRequest, ReportAbuseResponse, ReportStatus};

#[test]
fn reason_code_read_from_request() {
    let fixture = r#"{"accountId":"a1","messageIds":["m1"],"reason":"abuse","reasonCode":2}"#;
    let r: ReportAbuseRequest = serde_json::from_str(fixture).expect("deserialize");
    assert_eq!(report_reason_code(&r.extra), Ok(Some(2)));
    assert_eq!(serde_json::to_string(&r).expect("serialize"), fixture);

    let none: ReportAbuseRequest =
        serde_json::from_str(r#"{"accountId":"a1","messageIds":["m1"],"reason":"abuse"}"#)
            .expect("deserialize");
    assert_eq!(report_reason_code(&none.extra), Ok(None));
}

#[test]
fn reason_code_rejects_non_unsigned_int() {
    for bad in ["-1", r#""2""#, "1.5", "9007199254740992", "null"] {
        let fixture = format!(
            r#"{{"accountId":"a1","messageIds":["m1"],"reason":"abuse","reasonCode":{bad}}}"#
        );
        let r: ReportAbuseRequest = serde_json::from_str(&fixture).expect("deserialize");
        assert_eq!(report_reason_code(&r.extra), Err(ReasonCodeError), "{bad}");
    }
}

#[test]
fn hub_status_and_refusal_statuses() {
    let fixture = r#"{"accountId":"a1","status":"refused:notAllowed","hubStatus":403}"#;
    let r: ReportAbuseResponse = serde_json::from_str(fixture).expect("deserialize");
    assert_eq!(r.status.as_str(), STATUS_REFUSED_NOT_ALLOWED);
    assert_eq!(r.status.base(), ReportStatus::Refused);
    assert_eq!(report_hub_status(&r.extra), Some(403));
    assert_eq!(serde_json::to_string(&r).expect("serialize"), fixture);

    let s: ReportStatus =
        serde_json::from_value(serde_json::json!(STATUS_REFUSED_UNVERIFIED_MESSAGE))
            .expect("status");
    assert_eq!(s.base(), ReportStatus::Refused);

    let accepted: ReportAbuseResponse =
        serde_json::from_str(r#"{"accountId":"a1","status":"accepted"}"#).expect("deserialize");
    assert_eq!(report_hub_status(&accepted.extra), None);
}
