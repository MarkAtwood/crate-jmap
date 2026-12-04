//! `Message/reportAbuse` (draft-atwood-jmap-chat-00 §Message/reportAbuse).

use std::collections::BTreeSet;

use jmap_chat_types::{Message, ReportAbuseRequest};
use jmap_server::{HandlerOutput, server_fail_from_backend};
use jmap_types::JmapError;
use serde_json::Value;

use crate::ChatBackend;
use crate::helpers::serialize_value;

/// Handle a `Message/reportAbuse` method call (draft-atwood-jmap-chat-00
/// §Message/reportAbuse).
///
/// `args` is the request: `accountId`, `messageIds` (Id\[]), `reason`
/// (String) and optional `note` (String), plus whatever arguments a
/// binding adds, which reach the backend in
/// [`ReportAbuseRequest::extra`]. The returned `Value` is the response:
/// `accountId`, `status`, and whatever the backend adds.
///
/// The handler makes the checks the draft puts on every server, then
/// passes the report to [`ChatModeration::report_abuse`](crate::ChatModeration::report_abuse) with the stored
/// Messages. Any `reason` is accepted: "A server MUST NOT reject a report
/// because it does not recognize its reason."
///
/// Returns `(response_args, extra_invocations)`. The extra list is always empty.
///
/// # Errors
///
/// Returns a method-level [`JmapError`]:
///
/// - `invalidArguments` when the arguments do not decode (`accountId`,
///   `messageIds` or `reason` missing or mistyped, `note` not a String),
///   and, as the draft requires, for a call "that names no Message, a
///   Message the account does not have, Messages of more than one Chat, or
///   a Message the owner sent";
/// - `accountNotFound` when the backend does not know `accountId`;
/// - `serverFail` when the backend fails;
/// - any method error the backend's `report_abuse` returns, such as
///   `serverUnavailable` when the report's authority cannot be reached.
pub async fn handle_message_report_abuse<B: ChatBackend>(
    backend: &B,
    caller: &B::CallerCtx,
    args: Value,
) -> Result<HandlerOutput, JmapError> {
    let request: ReportAbuseRequest = serde_json::from_value(args)
        .map_err(|e| JmapError::invalid_arguments(format!("Message/reportAbuse: {e}")))?;
    let account_id = request.account_id.clone();
    if !backend
        .account_exists(caller, &account_id)
        .await
        .map_err(|e| server_fail_from_backend(&e))?
    {
        return Err(JmapError::account_not_found());
    }
    if request.message_ids.is_empty() {
        return Err(JmapError::invalid_arguments(
            "messageIds must name at least one Message",
        ));
    }
    let (messages, not_found) = backend
        .get_objects::<Message>(caller, &account_id, Some(&request.message_ids), None)
        .await
        .map_err(|e| server_fail_from_backend(&e))?;
    if !not_found.is_empty() {
        return Err(JmapError::invalid_arguments(
            "messageIds names a Message the account does not have",
        ));
    }
    let chats: BTreeSet<&str> = messages.iter().map(|m| m.chat_id.as_ref()).collect();
    if chats.len() > 1 {
        return Err(JmapError::invalid_arguments(
            "messageIds names Messages of more than one Chat",
        ));
    }
    if messages.iter().any(|m| m.sender_id == account_id) {
        return Err(JmapError::invalid_arguments(
            "messageIds names a Message the owner sent",
        ));
    }
    let mut response = backend
        .report_abuse(caller, &account_id, &request, &messages)
        .await
        .map_err(|e| server_fail_from_backend(&e))??;
    response.account_id = account_id;
    Ok(HandlerOutput::new(serialize_value(&response)?))
}
