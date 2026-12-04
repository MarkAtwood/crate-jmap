//! `Message/reportAbuse` arguments (draft-atwood-jmap-chat-00
//! §Message/reportAbuse).

use jmap_types::{Id, impl_string_enum};
use serde::{Deserialize, Serialize};

/// The `reason` of a `Message/reportAbuse` request
/// (draft-atwood-jmap-chat-00 §Message/reportAbuse Request Arguments): why
/// the Messages are reported.
///
/// The draft defines the two reasons XMPP abuse reporting defines
/// (XEP-0377). A value it does not define SHOULD take the form
/// `base:detail`, such as `"abuse:harassment"`; it is kept as
/// [`Other`](Self::Other) and [`base`](Self::base) gives the reason a server
/// acts on. "A server MUST NOT reject a report because it does not
/// recognize its reason."
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AbuseReason {
    /// `"spam"`: unwanted messages.
    Spam,
    /// `"abuse"`: any other abuse.
    Abuse,
    /// A value not recognized by this version of the library.
    ///
    /// **Forging caveat**: `Other("spam".into())` is unequal to
    /// [`Spam`](Self::Spam) on `PartialEq` but serializes to the same wire
    /// string. Reserve `Other(s)` for unrecognized strings.
    Other(String),
}

impl_string_enum!(AbuseReason, "an abuse reason string",
    "spam" => Spam,
    "abuse" => Abuse,
);

impl AbuseReason {
    /// The defined reason a server acts on: a defined value is itself; a
    /// server "that does not recognize the whole value uses `base`" of a
    /// `base:detail` value, "and reads a value that is neither of the two
    /// nor of that form as `"abuse"`".
    ///
    /// ```
    /// use jmap_chat_types::AbuseReason;
    ///
    /// let r: AbuseReason = serde_json::from_str(r#""spam:bulk""#).unwrap();
    /// assert_eq!(r.base(), AbuseReason::Spam);
    /// let r: AbuseReason = serde_json::from_str(r#""harassment""#).unwrap();
    /// assert_eq!(r.base(), AbuseReason::Abuse);
    /// ```
    #[must_use]
    pub fn base(&self) -> Self {
        match self {
            Self::Spam => Self::Spam,
            Self::Abuse => Self::Abuse,
            Self::Other(s) => match s.split_once(':').map(|(base, _)| base) {
                Some("spam") => Self::Spam,
                _ => Self::Abuse,
            },
        }
    }
}

/// The `status` of a `Message/reportAbuse` response
/// (draft-atwood-jmap-chat-00 §Message/reportAbuse Response).
///
/// A binding MAY define values of the form `refused:detail` saying why a
/// report was refused; they are kept as [`Other`](Self::Other), and
/// [`base`](Self::base) gives the status a client acts on.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ReportStatus {
    /// `"accepted"`: the server, or the authority it passed the report to,
    /// took the report. It promises nothing about what is done with it.
    Accepted,
    /// `"refused"`: it did not.
    Refused,
    /// A value not recognized by this version of the library, such as a
    /// binding's `refused:detail`.
    ///
    /// **Forging caveat**: `Other("accepted".into())` is unequal to
    /// [`Accepted`](Self::Accepted) on `PartialEq` but serializes to the
    /// same wire string. Reserve `Other(s)` for unrecognized strings.
    Other(String),
}

impl_string_enum!(ReportStatus, "a report status string",
    "accepted" => Accepted,
    "refused" => Refused,
);

impl ReportStatus {
    /// The defined status a client acts on: "A client treats a value it
    /// does not recognize by its base, and one with no base it recognizes
    /// as `"refused"`."
    ///
    /// ```
    /// use jmap_chat_types::ReportStatus;
    ///
    /// let s: ReportStatus = serde_json::from_str(r#""refused:notAllowed""#).unwrap();
    /// assert_eq!(s.base(), ReportStatus::Refused);
    /// let s: ReportStatus = serde_json::from_str(r#""queued""#).unwrap();
    /// assert_eq!(s.base(), ReportStatus::Refused);
    /// ```
    #[must_use]
    pub fn base(&self) -> Self {
        match self {
            Self::Accepted => Self::Accepted,
            Self::Refused => Self::Refused,
            Self::Other(s) => match s.split_once(':').map(|(base, _)| base) {
                Some("accepted") => Self::Accepted,
                _ => Self::Refused,
            },
        }
    }
}

/// The request arguments of `Message/reportAbuse`
/// (draft-atwood-jmap-chat-00 §Message/reportAbuse Request Arguments).
///
/// A binding may add arguments of its own (draft-atwood-jmap-chat-mimi-00
/// adds `reasonCode` for a Chat bound to a MIMI room); they are kept in
/// [`extra`](Self::extra).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportAbuseRequest {
    /// The account making the report.
    pub account_id: Id,
    /// The Messages reported: at least one, all in one Chat, and none
    /// sent by the owner. The type does not enforce it; the server
    /// rejects a call that breaks it with `invalidArguments`.
    pub message_ids: Vec<Id>,
    /// Why they are reported.
    pub reason: AbuseReason,
    /// Free text from the reporter, for whoever reads the report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Catch-all for binding, vendor or site arguments not covered by the
    /// typed fields above. Preserves unknown fields across
    /// deserialize/serialize round-trip per workspace extras-preservation
    /// policy (see workspace AGENTS.md).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl ReportAbuseRequest {
    /// Construct a [`ReportAbuseRequest`] from its required fields, with no
    /// `note`.
    pub fn new(account_id: Id, message_ids: Vec<Id>, reason: AbuseReason) -> Self {
        Self {
            account_id,
            message_ids,
            reason,
            note: None,
            extra: serde_json::Map::new(),
        }
    }
}

/// The response arguments of `Message/reportAbuse`
/// (draft-atwood-jmap-chat-00 §Message/reportAbuse Response).
///
/// A binding may add response arguments of its own
/// (draft-atwood-jmap-chat-mimi-00 adds `hubStatus`); they are kept in
/// [`extra`](Self::extra).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportAbuseResponse {
    /// The account ID from the request.
    pub account_id: Id,
    /// Whether the report was taken.
    pub status: ReportStatus,
    /// Catch-all for binding, vendor or site arguments not covered by the
    /// typed fields above. Preserves unknown fields across
    /// deserialize/serialize round-trip per workspace extras-preservation
    /// policy (see workspace AGENTS.md).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl ReportAbuseResponse {
    /// Construct a [`ReportAbuseResponse`] from its required fields.
    pub fn new(account_id: Id, status: ReportStatus) -> Self {
        Self {
            account_id,
            status,
            extra: serde_json::Map::new(),
        }
    }
}
