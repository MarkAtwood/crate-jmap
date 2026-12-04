//! Capability types for the JMAP Chat extension.
//!
//! Normative references:
//!   - draft-atwood-jmap-chat-00 §3       (`ChatCapability` fields)
//!   - draft-atwood-jmap-chat-push-00     (`ChatPushCapability` fields)
//!   - draft-atwood-jmap-chat-filenode-00 (`ChatFilenodeCapability` fields)
//!   - draft-atwood-jmap-chat-calendars-00 (`ChatCalendarsCapability` fields)
//!   - draft-atwood-jmap-chat-tasks-00 (`ChatTasksCapability` fields)
//!   - draft-atwood-jmap-chat-federation-00 §Account-Level Capability
//!     (`ChatCapability::role`)
//!   - draft-atwood-jmap-chat-00 §The urn:ietf:params:jmap:chat:trust
//!     Capability (`ChatTrustCapability`)
//!
//! The Chat extension defines account-level capability objects plus
//! two marker capabilities: `urn:ietf:params:jmap:chat:websocket`
//! (`draft-atwood-jmap-chat-wss-00`) and `urn:ietf:params:jmap:chat:did`
//! (`draft-atwood-jmap-chat-did-00`). A marker's value is an empty object,
//! so only its URI constant is defined here, with no struct.

use jmap_types::{Id, Urgency, impl_string_enum};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::contact::ChatContactDevice;
use crate::message::BodyType;

/// Capability URI for core JMAP Chat support (draft-atwood-jmap-chat-00 §3).
pub const JMAP_CHAT_URI: &str = "urn:ietf:params:jmap:chat";

/// Capability URI for the JMAP Chat Push extension (draft-atwood-jmap-chat-push-00).
pub const JMAP_CHAT_PUSH_URI: &str = "urn:ietf:params:jmap:chat:push";

/// Capability URI for JMAP Chat File Storage (draft-atwood-jmap-chat-filenode-00
/// §Capability).
pub const JMAP_CHAT_FILENODE_URI: &str = "urn:ietf:params:jmap:chat:filenode";

/// Capability URI for the JMAP Chat Calendars binding
/// (draft-atwood-jmap-chat-calendars-00 §Capability).
///
/// "This capability is meaningful only when both
/// `urn:ietf:params:jmap:chat` and `urn:ietf:params:jmap:calendars` are
/// also advertised on the same account." The session-level value is an
/// empty object; the account-level value is [`ChatCalendarsCapability`].
pub const JMAP_CHAT_CALENDARS_URI: &str = "urn:ietf:params:jmap:chat:calendars";

/// Capability URI for the JMAP Chat Tasks binding
/// (draft-atwood-jmap-chat-tasks-00 §Capability).
///
/// "This capability is meaningful only when both
/// `urn:ietf:params:jmap:chat` and `urn:ietf:params:jmap:tasks` are also
/// advertised on the same account." The session-level value is an empty
/// object; the account-level value is [`ChatTasksCapability`].
pub const JMAP_CHAT_TASKS_URI: &str = "urn:ietf:params:jmap:chat:tasks";

/// Session-level capability URI for JMAP Chat ephemeral push over WebSocket
/// (draft-atwood-jmap-chat-wss-00 §Capability); its value is an empty object.
pub const JMAP_CHAT_WEBSOCKET_URI: &str = "urn:ietf:params:jmap:chat:websocket";

/// Capability URI for the JMAP Chat DID binding
/// (draft-atwood-jmap-chat-did-00 §Capability).
///
/// Its session-level and account-level values are both the empty object
/// `{}`. The DID methods the server resolves are advertised in the
/// `supportedMethods` of `urn:ietf:params:jmap:did`, not here. Use
/// [`may_advertise_chat_did`] to decide whether to advertise it.
pub const JMAP_CHAT_DID_URI: &str = "urn:ietf:params:jmap:chat:did";

/// Capability URI for end-to-end identity and trust
/// (draft-atwood-jmap-chat-00 §The urn:ietf:params:jmap:chat:trust
/// Capability).
///
/// A server advertises it only on an account of whose conversations it
/// has an end-to-end view, and it is meaningful only on an account that
/// also has [`JMAP_CHAT_URI`]. Its session-level value is the empty
/// object `{}`; its account-level value is [`ChatTrustCapability`]. The
/// trust properties of `ChatContact` and `Message`, and the
/// `ChatContact/set` patches that set them, belong to it: a server
/// returns and accepts them only for an account that has the capability,
/// in a request whose `using` names it.
pub const JMAP_CHAT_TRUST_URI: &str = "urn:ietf:params:jmap:chat:trust";

/// The DID method names a server advertising [`JMAP_CHAT_DID_URI`] must
/// be able to resolve (draft-atwood-jmap-chat-did-00 §Mandatory DID
/// Methods): `did:web`, `did:key` and `did:plc`.
///
/// Each entry is a DID Core §8 method name, the form used in the
/// `supportedMethods` array of `urn:ietf:params:jmap:did`.
pub const MANDATORY_DID_METHODS: &[&str] = &["web", "key", "plc"];

/// Returns whether a server may advertise [`JMAP_CHAT_DID_URI`].
///
/// `did_supported_methods` is the `supportedMethods` array the server
/// advertises under `urn:ietf:params:jmap:did`, or `None` when it does
/// not advertise that capability. The result is `true` only when it is
/// `Some` and lists every entry of [`MANDATORY_DID_METHODS`]:
///
/// - "A server advertising `urn:ietf:params:jmap:chat:did` MUST also
///   advertise `urn:ietf:params:jmap:did`".
/// - "A server that cannot resolve any one of these three methods MUST
///   NOT advertise the `urn:ietf:params:jmap:chat:did` capability."
///
/// `supportedMethods` lists "the DID methods the server is able to
/// resolve and verify", so the caller passes the list it actually
/// advertises. Method names compare exactly: DID Core §3.1 allows only
/// lowercase letters and digits in a method name.
///
/// # Example
///
/// ```
/// use jmap_chat_types::may_advertise_chat_did;
///
/// assert!(may_advertise_chat_did(Some(&["key", "web", "plc", "webvh"])));
/// assert!(!may_advertise_chat_did(Some(&["key", "web"])));
/// assert!(!may_advertise_chat_did::<&str>(None));
/// ```
pub fn may_advertise_chat_did<S: AsRef<str>>(did_supported_methods: Option<&[S]>) -> bool {
    did_supported_methods.is_some_and(|methods| {
        MANDATORY_DID_METHODS
            .iter()
            .all(|m| methods.iter().any(|s| s.as_ref() == *m))
    })
}

/// The `role` of an account in its `urn:ietf:params:jmap:chat` capability
/// (draft-atwood-jmap-chat-federation-00 §Account-Level Capability).
///
/// `Other` preserves any future value for round-trip fidelity without
/// breaking deserialization.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatCapabilityRole {
    /// "An account with `role: \"owner\"` has full access to all JMAP Chat
    /// methods."
    Owner,
    /// "An account with `role: \"peer\"` is granted access only to the
    /// Peer/* methods defined in this document."
    Peer,
    /// A value not recognized by this version of the library.
    Other(String),
}

impl_string_enum!(ChatCapabilityRole, "a chat capability role string",
    "owner" => Owner,
    "peer" => Peer,
);

/// Account-level capability object for `"urn:ietf:params:jmap:chat"`.
///
/// Found at `accounts[id].accountCapabilities["urn:ietf:params:jmap:chat"]`.
///
/// Spec: draft-atwood-jmap-chat-00 §3
///
/// # Strictness
///
/// The struct-level `#[serde(default)]` is deliberately NOT present:
/// `max_body_bytes`, `max_attachment_bytes`, `max_attachments_per_message`,
/// and `supports_threads` are spec-required fields (draft-atwood-jmap-chat-00
/// §3 lines 171-184). A server returning `{}` for this capability is
/// non-compliant, and consumers surface that via a deserialize error rather
/// than silently defaulting every field to `0` / `false` (which would cause
/// callers to refuse to send any message because `max_body_bytes == 0`).
///
/// `supported_body_types` carries field-level `#[serde(default)]` only —
/// see its rustdoc for the forward-compat tolerance rationale.
#[non_exhaustive]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCapability {
    /// Maximum UTF-8 byte length of a Message body.
    pub max_body_bytes: u64,
    /// Maximum single attachment blob size in bytes.
    pub max_attachment_bytes: u64,
    /// Maximum number of attachments per message.
    pub max_attachments_per_message: u64,
    /// Whether the server supports the optional thread model.
    pub supports_threads: bool,
    /// The MIME types a Message `bodyType` can take on this account
    /// (draft-atwood-jmap-chat-00 §Account-Level Capability Object).
    ///
    /// Spec requirements for compliant servers:
    ///
    /// - MUST accept every listed type in `Message/set` create, except
    ///   types a companion specification reserves for server-created
    ///   Messages.
    /// - MUST include [`BodyType::Plain`] (`"text/plain"`) unless the
    ///   server accepts only end-to-end encrypted body types.
    /// - SHOULD include [`BodyType::Markdown`] (`"text/markdown"`,
    ///   RFC 7763 [CommonMark](https://commonmark.org/)).
    /// - SHOULD include [`BodyType::Rich`]
    ///   (`"application/jmap-chat-rich"`).
    /// - SHOULD include [`BodyType::Other`]`("application/mls-ciphertext".into())`
    ///   for E2EE deployments.
    /// - MAY include [`BodyType::Other`]`("application/mimi-content".into())`
    ///   when participating in a MIMI federation domain. That type is
    ///   unencrypted MIMI content; MLS-wrapped bodies use `"message/mls"`
    ///   (draft-atwood-jmap-chat-mimi-00).
    ///
    /// An empty `Vec` is non-compliant per spec but consumers tolerate it via `Default` — the consumer is
    /// responsible for enforcing the MUST and acting accordingly (e.g.
    /// refusing to send rich messages to a server that does not advertise
    /// the matching variant).
    ///
    /// Element type is [`BodyType`] rather than `String` so callers can
    /// match on the typed variants directly; canonical MIME-type wire
    /// strings deserialize to their typed variant and any unknown wire
    /// string lands in [`BodyType::Other`] per the `impl_string_enum!`
    /// round-trip contract.
    #[serde(default)]
    pub supported_body_types: Vec<BodyType>,
    /// The id of this account's system Chat (draft-atwood-jmap-chat-00
    /// §Account-Level Capability Object and §The System Chat).
    ///
    /// Server-set. The system Chat is a Chat of kind `"direct"` whose
    /// contact represents the server, not a user, and holds the server's
    /// notices about the account. `None` when the server keeps no system
    /// Chat for the account, or has none at present: a server MAY create
    /// it again after the owner destroys it, and then updates this id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_chat_id: Option<Id>,
    /// Whether this is an owner or a federation peer account
    /// (draft-atwood-jmap-chat-federation-00 §Account-Level Capability).
    ///
    /// Callers authenticated as a peer on an account whose role is
    /// [`ChatCapabilityRole::Peer`] "SHOULD receive `forbidden` for any
    /// method not listed" among the Peer/* methods (jmap-chat-spec 77c3474
    /// fed L356). The field is optional in
    /// general: "The local server MUST include this field in the account
    /// capability for any account it provisions for peer use." `None` means
    /// the server did not advertise a role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<ChatCapabilityRole>,
    /// Catch-all for vendor / site / private extension fields not covered
    /// by the typed fields above. Preserves unknown fields across
    /// deserialize/serialize round-trip per workspace extras-preservation
    /// policy (see workspace AGENTS.md).
    ///
    /// The five aggregate-count caps `maxGroupMembers`,
    /// `maxSpaceMembers`, `maxRolesPerSpace`, `maxChannelsPerSpace`, and
    /// `maxCategoriesPerSpace` are not advertised on this capability
    /// in the current draft-atwood-jmap-chat-00 §3 — they are
    /// implementation-defined and enforced via standard `overQuota`
    /// `SetError` (RFC 8620 §5.3) at `Chat/set` and `Space/set` time.
    /// Servers that still emit them will round-trip the values
    /// harmlessly through `extra`.
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Account-level capability object for `"urn:ietf:params:jmap:chat:trust"`
/// (draft-atwood-jmap-chat-00 §The urn:ietf:params:jmap:chat:trust
/// Capability).
///
/// Found at
/// `accounts[id].accountCapabilities["urn:ietf:params:jmap:chat:trust"]`,
/// only on an account of whose conversations the server has an end-to-end
/// view. The session-level value is an empty object and is not modelled.
/// Server-set and read-only.
///
/// # Strictness
///
/// No struct-level `#[serde(default)]`: the draft lists `ownIdentity`
/// without marking it optional, so a server that omits it is surfaced as a
/// deserialize error.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTrustCapability {
    /// The `ownIdentity` field: what the owner's contacts compare to verify
    /// the owner.
    ///
    /// It changes when the owner's identity or devices change, and the
    /// Session's `state` changes with it (RFC 8620 §2), which is how a
    /// client learns it.
    pub own_identity: OwnIdentity,
    /// Catch-all for vendor / site / private extension fields not covered
    /// by the typed fields above. Preserves unknown fields across
    /// deserialize/serialize round-trip per workspace extras-preservation
    /// policy (see workspace AGENTS.md).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl ChatTrustCapability {
    /// Construct a [`ChatTrustCapability`] from its required field.
    pub fn new(own_identity: OwnIdentity) -> Self {
        Self {
            own_identity,
            extra: serde_json::Map::new(),
        }
    }
}

/// What the owner's contacts compare to verify the owner
/// (draft-atwood-jmap-chat-00 §`OwnIdentity`), carried as
/// [`ChatTrustCapability::own_identity`].
///
/// The owner's side of the codes that `ChatContact.comparisonCode` and
/// each [`ChatContactDevice`] `fingerprint` give for a contact. Read-only:
/// nothing in a `/set` changes it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnIdentity {
    /// The `comparisonCode` property (draft-atwood-jmap-chat-00
    /// §`OwnIdentity`).
    ///
    /// The owner's own part of a comparison code, in the display form the
    /// specification of the owner's credential type defines; clients MUST
    /// display it unchanged. A contact whose `comparisonCodeCovers` is
    /// `"owner"` sees exactly this value. `None` when the owner has no
    /// identity of the kind a code compares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison_code: Option<String>,
    /// The `devices` property (draft-atwood-jmap-chat-00 §`OwnIdentity`).
    ///
    /// The owner's own devices: the keys the end-to-end layer associates
    /// with the owner (§Devices), shaped as `ChatContact.devices`. Each
    /// carries
    /// [`ChatContactDevice::is_this_device`], and exactly one has it `true`
    /// when the device the client is talking to is among them; `verified`
    /// is `false` and nothing here sets it. Absent on the wire reads as
    /// empty; always serialized.
    #[serde(default)]
    pub devices: BTreeMap<Id, ChatContactDevice>,
    /// Catch-all for vendor / site / private extension fields not covered
    /// by the typed fields above. Preserves unknown fields across
    /// deserialize/serialize round-trip per workspace extras-preservation
    /// policy (see workspace AGENTS.md).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Account-level capability object for `"urn:ietf:params:jmap:chat:push"`.
///
/// Found at `accounts[id].accountCapabilities["urn:ietf:params:jmap:chat:push"]`.
///
/// Spec: draft-atwood-jmap-chat-push-00
///
/// # Strictness
///
/// The struct-level `#[serde(default)]` is deliberately NOT present:
/// `max_snippet_bytes` and `supported_urgency_values` are spec-required
/// (draft-atwood-jmap-chat-push-00 lines 90-94). `max_messages_per_push`
/// is the only optional field (line 96) and is already `Option<u64>`.
/// A server returning `{}` for this capability is non-compliant; consumers
/// surface that via a deserialize error rather than silently defaulting
/// `max_snippet_bytes` to `0` (which would force every `bodySnippet` to be
/// truncated to nothing).
#[non_exhaustive]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPushCapability {
    /// Maximum byte length of a `bodySnippet` in `ChatMessagePush`.
    /// Truncation occurs on a UTF-8 boundary.
    pub max_snippet_bytes: u64,
    /// Supported Web Push urgency values.
    /// MUST include at least [`Urgency::Normal`] and [`Urgency::High`].
    ///
    /// The element type is the closed [`Urgency`]: draft-atwood-jmap-chat-push-00
    /// §Capability: "Valid values are `"very-low"`, `"low"`, `"normal"`,
    /// and `"high"`." Any other string fails to
    /// deserialize, so a server cannot advertise a value it could not send
    /// as an RFC 8030 `Urgency` header.
    pub supported_urgency_values: Vec<Urgency>,
    /// Maximum number of `ChatMessageEntry` objects per push payload.
    /// `None` means the server does not impose a bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_messages_per_push: Option<u64>,
    /// Catch-all for vendor / site / private extension fields not covered
    /// by the typed fields above. Preserves unknown fields across
    /// deserialize/serialize round-trip per workspace extras-preservation
    /// policy (see workspace AGENTS.md).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Account-level capability object for `"urn:ietf:params:jmap:chat:filenode"`.
///
/// Found at `accounts[id].accountCapabilities["urn:ietf:params:jmap:chat:filenode"]`.
/// The session-level value is an empty object and is not modelled.
///
/// Spec: draft-atwood-jmap-chat-filenode-00 §Account-Level Capability Object
///
/// # Strictness
///
/// No struct-level `#[serde(default)]`: `autoCreateFileTree` "is REQUIRED
/// in the account-level capability object when
/// `urn:ietf:params:jmap:chat:filenode` is advertised", so a server that
/// omits it is surfaced as a deserialize error.
#[non_exhaustive]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFilenodeCapability {
    /// Maximum total blob storage in bytes across all `FileNode`s in a
    /// single Space's file tree, counting all of its Space roots. `None`
    /// means the server does not advertise a per-Space limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_space_storage_bytes: Option<u64>,
    /// Whether the server creates one Space root automatically for each
    /// new Space.
    pub auto_create_file_tree: bool,
    /// Catch-all for vendor / site / private extension fields not covered
    /// by the typed fields above. Preserves unknown fields across
    /// deserialize/serialize round-trip per workspace extras-preservation
    /// policy (see workspace AGENTS.md).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Account-level capability object for `"urn:ietf:params:jmap:chat:calendars"`.
///
/// Found at `accounts[id].accountCapabilities["urn:ietf:params:jmap:chat:calendars"]`.
/// The session-level value is an empty object and is not modelled.
///
/// Spec: draft-atwood-jmap-chat-calendars-00 §Account-Level Capability Object
///
/// # Strictness
///
/// No struct-level `#[serde(default)]`: the draft lists all three Boolean
/// fields without marking any optional, so a server that omits one is
/// surfaced as a deserialize error.
#[non_exhaustive]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCalendarsCapability {
    /// `true` if accounts on this server may associate a Calendar with a
    /// Space. Deployments that prohibit Space-Calendar binding "MUST set
    /// this to `false`".
    pub may_bind_calendar: bool,
    /// `true` if the server parses `.ics` (RFC 5545) attachments to
    /// surface structured `CalendarEvent` representations.
    pub supports_ics_parsing: bool,
    /// `true` if the server exposes `Principal/getAvailability` in the
    /// in-chat context.
    pub supports_availability_lookup: bool,
    /// Catch-all for vendor / site / private extension fields not covered
    /// by the typed fields above. Preserves unknown fields across
    /// deserialize/serialize round-trip per workspace extras-preservation
    /// policy (see workspace AGENTS.md).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Account-level capability object for `"urn:ietf:params:jmap:chat:tasks"`.
///
/// Found at `accounts[id].accountCapabilities["urn:ietf:params:jmap:chat:tasks"]`.
/// The session-level value is an empty object and is not modelled.
///
/// Spec: draft-atwood-jmap-chat-tasks-00 §Account-Level Capability Object
///
/// # Strictness
///
/// No struct-level `#[serde(default)]`: the draft lists both Boolean
/// fields without marking either optional, so a server that omits one is
/// surfaced as a deserialize error.
#[non_exhaustive]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatTasksCapability {
    /// `true` if accounts on this server may associate a `TaskList` with a
    /// Space. Deployments that prohibit Space-TaskList binding "MUST set
    /// this to `false`".
    pub may_bind_task_list: bool,
    /// `true` if tasks may carry a `chatId` back-reference to a discussion
    /// Chat. Independent of [`may_bind_task_list`](Self::may_bind_task_list).
    pub may_back_reference_chat: bool,
    /// Catch-all for vendor / site / private extension fields not covered
    /// by the typed fields above. Preserves unknown fields across
    /// deserialize/serialize round-trip per workspace extras-preservation
    /// policy (see workspace AGENTS.md).
    #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Oracle: hand-built JSON from draft-atwood-jmap-chat-00 §3 field
    /// names. `supportedBodyTypes` on the wire deserialises into typed
    /// `BodyType` variants preserving order.
    #[test]
    fn chat_capability_round_trip() {
        let raw = json!({
            "maxBodyBytes": 4096_u64,
            "maxAttachmentBytes": 10_000_000_u64,
            "maxAttachmentsPerMessage": 8_u64,
            "supportsThreads": true,
            "supportedBodyTypes": [
                "text/plain",
                "text/markdown",
                "application/jmap-chat-rich",
                "application/x-acme"
            ]
        });
        let cap: ChatCapability =
            serde_json::from_value(raw).expect("ChatCapability must deserialize");
        assert_eq!(cap.max_body_bytes, 4096);
        assert_eq!(cap.max_attachment_bytes, 10_000_000);
        assert_eq!(cap.max_attachments_per_message, 8);
        assert!(cap.supports_threads);
        assert_eq!(
            cap.supported_body_types,
            vec![
                BodyType::Plain,
                BodyType::Markdown,
                BodyType::Rich,
                BodyType::Other("application/x-acme".to_owned()),
            ]
        );
        assert!(cap.extra.is_empty());
    }

    /// Oracle: an unknown wire field is captured by `extra` and round-trips.
    #[test]
    fn chat_capability_extras_round_trip() {
        let raw = json!({
            "maxBodyBytes": 1024_u64,
            "maxAttachmentBytes": 1024_u64,
            "maxAttachmentsPerMessage": 1_u64,
            "supportsThreads": false,
            "acmeCorpQuota": "gold"
        });
        let cap: ChatCapability = serde_json::from_value(raw).expect("must deserialize");
        assert_eq!(
            cap.extra.get("acmeCorpQuota").and_then(|v| v.as_str()),
            Some("gold")
        );
        let back = serde_json::to_value(&cap).expect("serialize");
        assert_eq!(back["acmeCorpQuota"], "gold");
    }

    /// Oracle: draft-atwood-jmap-chat-federation-00 §Account-Level
    /// Capability: "`role` (String): Either `\"owner\"` or `\"peer\"`."
    /// Both spec values parse to typed variants, not into `extra`, and
    /// serialize back to the same JSON.
    #[test]
    fn chat_capability_role_spec_values() {
        for (wire, want) in [
            ("owner", ChatCapabilityRole::Owner),
            ("peer", ChatCapabilityRole::Peer),
        ] {
            let raw = json!({
                "maxBodyBytes": 1024_u64,
                "maxAttachmentBytes": 1024_u64,
                "maxAttachmentsPerMessage": 1_u64,
                "supportsThreads": false,
                "supportedBodyTypes": ["text/plain"],
                "role": wire
            });
            let cap: ChatCapability =
                serde_json::from_value(raw.clone()).expect("must deserialize");
            assert_eq!(cap.role, Some(want));
            assert!(cap.extra.is_empty());
            assert_eq!(serde_json::to_value(&cap).expect("serialize"), raw);
        }
    }

    /// Oracle: draft-atwood-jmap-chat-federation-00 §Account-Level
    /// Capability requires `role` only "for any account it provisions for
    /// peer use", so an owner account may omit it; absent stays absent.
    #[test]
    fn chat_capability_role_absent() {
        let raw = json!({
            "maxBodyBytes": 1024_u64,
            "maxAttachmentBytes": 1024_u64,
            "maxAttachmentsPerMessage": 1_u64,
            "supportsThreads": false,
            "supportedBodyTypes": ["text/plain"]
        });
        let cap: ChatCapability = serde_json::from_value(raw.clone()).expect("must deserialize");
        assert!(cap.role.is_none());
        assert_eq!(serde_json::to_value(&cap).expect("serialize"), raw);
    }

    /// Oracle: workspace AGENTS.md string-enum round-trip policy; a role
    /// string outside the federation-00 list is kept verbatim.
    #[test]
    fn chat_capability_role_unknown_round_trips() {
        let raw = json!({
            "maxBodyBytes": 1024_u64,
            "maxAttachmentBytes": 1024_u64,
            "maxAttachmentsPerMessage": 1_u64,
            "supportsThreads": false,
            "supportedBodyTypes": ["text/plain"],
            "role": "x-future"
        });
        let cap: ChatCapability = serde_json::from_value(raw.clone()).expect("must deserialize");
        assert_eq!(
            cap.role,
            Some(ChatCapabilityRole::Other("x-future".to_owned()))
        );
        assert_eq!(serde_json::to_value(&cap).expect("serialize"), raw);
    }

    /// Oracle: draft-atwood-jmap-chat-00 §Account-Level Capability Object
    /// (jmap-chat-spec 62df8e8): "`systemChatId` (Id, optional): The id of
    /// this account's system Chat". The fixture is written by hand from
    /// that definition, in the struct's field order; it decodes to the
    /// typed field, not into `extra`, and re-encodes byte for byte.
    #[test]
    fn chat_capability_system_chat_id_round_trip() {
        let fixture = concat!(
            r#"{"maxBodyBytes":1024,"maxAttachmentBytes":1024,"#,
            r#""maxAttachmentsPerMessage":1,"supportsThreads":false,"#,
            r#""supportedBodyTypes":["text/plain"],"#,
            r#""systemChatId":"01JM4Q3B8Y2N6V9X0C5D7F1G3H"}"#,
        );
        let cap: ChatCapability = serde_json::from_str(fixture).expect("must deserialize");
        assert_eq!(
            cap.system_chat_id,
            Some(Id::from("01JM4Q3B8Y2N6V9X0C5D7F1G3H"))
        );
        assert!(cap.extra.is_empty());
        assert_eq!(serde_json::to_string(&cap).expect("serialize"), fixture);
    }

    /// Oracle: `systemChatId` is "Absent when the server keeps no system
    /// Chat for the account, or has none at present"
    /// (draft-atwood-jmap-chat-00 §Account-Level Capability Object):
    /// absent decodes to `None` and stays absent.
    #[test]
    fn chat_capability_system_chat_id_absent() {
        let fixture = concat!(
            r#"{"maxBodyBytes":1024,"maxAttachmentBytes":1024,"#,
            r#""maxAttachmentsPerMessage":1,"supportsThreads":false,"#,
            r#""supportedBodyTypes":["text/plain"]}"#,
        );
        let cap: ChatCapability = serde_json::from_str(fixture).expect("must deserialize");
        assert!(cap.system_chat_id.is_none());
        assert_eq!(serde_json::to_string(&cap).expect("serialize"), fixture);
    }

    /// Oracle: hand-built JSON from draft-atwood-jmap-chat-push-00 field
    /// names. Optional field absent → `None`.
    #[test]
    fn chat_push_capability_round_trip_no_optional() {
        let raw = json!({
            "maxSnippetBytes": 256_u64,
            "supportedUrgencyValues": ["normal", "high"]
        });
        let cap: ChatPushCapability =
            serde_json::from_value(raw).expect("ChatPushCapability must deserialize");
        assert_eq!(cap.max_snippet_bytes, 256);
        assert_eq!(
            cap.supported_urgency_values,
            vec![Urgency::Normal, Urgency::High]
        );
        assert!(cap.max_messages_per_push.is_none());
        assert!(cap.extra.is_empty());
    }

    /// Oracle: draft-atwood-jmap-chat-push-00 line 98, on
    /// `supportedUrgencyValues`: "Valid values are `"very-low"`, `"low"`,
    /// `"normal"`, and `"high"`." A capability advertising anything else
    /// is rejected rather than carried as an unsendable value.
    #[test]
    fn chat_push_capability_rejects_non_rfc8030_urgency() {
        let raw = json!({
            "maxSnippetBytes": 256_u64,
            "supportedUrgencyValues": ["normal", "high", "urgent"]
        });
        assert!(serde_json::from_value::<ChatPushCapability>(raw).is_err());
    }

    /// Oracle: optional field present serialises with the optional key.
    #[test]
    fn chat_push_capability_with_optional() {
        let raw = json!({
            "maxSnippetBytes": 512_u64,
            "supportedUrgencyValues": ["low", "normal", "high"],
            "maxMessagesPerPush": 16_u64
        });
        let cap: ChatPushCapability = serde_json::from_value(raw).expect("must deserialize");
        assert_eq!(cap.max_messages_per_push, Some(16));
        let back = serde_json::to_value(&cap).expect("serialize");
        assert_eq!(back["maxMessagesPerPush"], 16);
    }

    /// Oracle: URI constants match the draft-atwood-jmap-chat IANA-pending
    /// registrations verbatim.
    #[test]
    fn capability_uri_constants_match_draft() {
        assert_eq!(JMAP_CHAT_URI, "urn:ietf:params:jmap:chat");
        assert_eq!(JMAP_CHAT_PUSH_URI, "urn:ietf:params:jmap:chat:push");
    }

    /// Oracle: draft-atwood-jmap-chat-wss-00 §Capability: "Servers
    /// supporting this specification MUST add a property named
    /// `urn:ietf:params:jmap:chat:websocket` to the JMAP Session object
    /// capabilities. The value of this property is an empty JSON object `{}`."
    #[test]
    fn websocket_uri_constant_matches_draft() {
        assert_eq!(
            JMAP_CHAT_WEBSOCKET_URI,
            "urn:ietf:params:jmap:chat:websocket"
        );
    }

    /// Oracle: draft-atwood-jmap-chat-filenode-00 §IANA Considerations
    /// registers capability `urn:ietf:params:jmap:chat:filenode`.
    #[test]
    fn filenode_uri_constant_matches_draft() {
        assert_eq!(JMAP_CHAT_FILENODE_URI, "urn:ietf:params:jmap:chat:filenode");
    }

    /// Oracle: hand-built JSON from draft-atwood-jmap-chat-filenode-00
    /// §Account-Level Capability Object field names
    /// (`maxSpaceStorageBytes`, `autoCreateFileTree`); an unknown field
    /// round-trips via `extra`.
    #[test]
    fn chat_filenode_capability_round_trip() {
        let raw = json!({
            "maxSpaceStorageBytes": 1_073_741_824_u64,
            "autoCreateFileTree": true,
            "acmeCorpTier": "gold"
        });
        let cap: ChatFilenodeCapability =
            serde_json::from_value(raw.clone()).expect("must deserialize");
        assert_eq!(cap.max_space_storage_bytes, Some(1_073_741_824));
        assert!(cap.auto_create_file_tree);
        assert_eq!(serde_json::to_value(&cap).expect("serialize"), raw);
    }

    /// Oracle: `maxSpaceStorageBytes` is "(UnsignedInt, optional)" and
    /// `autoCreateFileTree` "is REQUIRED" (draft-atwood-jmap-chat-filenode-00
    /// §Account-Level Capability Object).
    #[test]
    fn chat_filenode_capability_required_and_optional_fields() {
        let cap: ChatFilenodeCapability =
            serde_json::from_value(json!({ "autoCreateFileTree": false }))
                .expect("optional maxSpaceStorageBytes may be absent");
        assert!(cap.max_space_storage_bytes.is_none());
        assert!(!cap.auto_create_file_tree);
        assert!(serde_json::from_value::<ChatFilenodeCapability>(json!({})).is_err());
    }
}
