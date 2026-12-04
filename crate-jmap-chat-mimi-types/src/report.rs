//! The MIMI binding of `Message/reportAbuse`
//! (draft-atwood-jmap-chat-mimi-00 §Reporting Abuse).
//!
//! The core request and response are `jmap_chat_types::ReportAbuseRequest`
//! and `ReportAbuseResponse` (draft-atwood-jmap-chat-00
//! §Message/reportAbuse); the binding's arguments sit in their `extra`
//! maps, read here.

use serde_json::{Map, Value};

/// The request argument the binding adds: `reasonCode` (`UnsignedInt`,
/// optional), carried into the `AbuseReport`'s `reasonCode`, 0 when absent.
pub const REASON_CODE_ARGUMENT: &str = "reasonCode";

/// The response argument the binding adds: `hubStatus` (`UnsignedInt`), the
/// HTTP status of the hub's answer, present when `status` is a refusal and
/// the hub is another provider.
pub const HUB_STATUS_ARGUMENT: &str = "hubStatus";

/// The `status` for a report the hub refused because the room's policy
/// does not let the reporter report abuse (`canReportAbuse`).
pub const STATUS_REFUSED_NOT_ALLOWED: &str = "refused:notAllowed";

/// The `status` for a report the hub refused because the frank of a
/// reported message did not verify.
pub const STATUS_REFUSED_UNVERIFIED_MESSAGE: &str = "refused:unverifiedMessage";

/// The largest RFC 8620 §1.3 `UnsignedInt`, 2^53 − 1.
const MAX_UNSIGNED_INT: u64 = (1 << 53) - 1;

/// The `reasonCode` of a `Message/reportAbuse` request, read from the
/// request's `extra` map (pass `&request.extra`).
///
/// Spec: draft-atwood-jmap-chat-mimi-00 §Reporting Abuse: the converting
/// party "sets `reasonCode` to the request's `reasonCode` (`UnsignedInt`,
/// optional) ... or to 0 when the request has none." Returns `Ok(None)`
/// when it is absent.
///
/// # Errors
///
/// Returns [`ReasonCodeError`] when it is present and not an
/// `UnsignedInt` (an integer in `0..=2^53-1`), which the caller answers
/// with `invalidArguments`.
///
/// # Example
///
/// ```
/// let extra = serde_json::json!({ "reasonCode": 3 });
/// let extra = extra.as_object().unwrap();
/// assert_eq!(jmap_chat_mimi_types::report_reason_code(extra), Ok(Some(3)));
/// ```
pub fn report_reason_code(extra: &Map<String, Value>) -> Result<Option<u64>, ReasonCodeError> {
    match extra.get(REASON_CODE_ARGUMENT) {
        None => Ok(None),
        Some(v) => v
            .as_u64()
            .filter(|n| *n <= MAX_UNSIGNED_INT)
            .map(Some)
            .ok_or(ReasonCodeError),
    }
}

/// A `reasonCode` that is not an RFC 8620 §1.3 `UnsignedInt`, returned by
/// [`report_reason_code`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReasonCodeError;

impl std::fmt::Display for ReasonCodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("reasonCode is not an UnsignedInt")
    }
}

impl std::error::Error for ReasonCodeError {}

/// The `hubStatus` of a `Message/reportAbuse` response, read from the
/// response's `extra` map (pass `&response.extra`).
///
/// Spec: draft-atwood-jmap-chat-mimi-00 §Reporting Abuse: "When `status`
/// is a refusal and the hub is another provider, the response also has
/// `hubStatus` (`UnsignedInt`), the HTTP status of the hub's answer."
/// Returns `None` when it is absent or not an `UnsignedInt`.
pub fn report_hub_status(extra: &Map<String, Value>) -> Option<u64> {
    extra
        .get(HUB_STATUS_ARGUMENT)?
        .as_u64()
        .filter(|n| *n <= MAX_UNSIGNED_INT)
}
