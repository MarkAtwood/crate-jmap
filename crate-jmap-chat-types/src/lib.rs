//! JMAP Chat extension data types (draft-atwood-jmap-chat).
//!
//! Provides [`Chat`], [`Message`], [`Space`], [`ChatContact`], [`ReadPosition`],
//! [`PresenceStatus`], [`CustomEmoji`], and ephemeral WebSocket event and push
//! notification types defined by the JMAP Chat extension drafts.
//!
//! [`Clearable<T>`] handles the JSON null-vs-absent distinction for patch fields.
//!
//! This crate is types-only: no method handlers, no async, no network I/O.
//! It sits between `jmap-types` (shared wire primitives) and `jmap-chat-server`
//! (method handlers).
//!
//! All types implement [`serde::Serialize`] and [`serde::Deserialize`] with the
//! camelCase field names required by the JMAP wire format.
//!
//! # Constructing types
//!
//! Types in this crate fall into two categories:
//!
//! ## Top-level objects with `new()` constructors
//!
//! [`Chat`], [`Message`], [`ChatContact`], [`Space`], [`SpaceInvite`],
//! [`SpaceBan`], [`ReadPosition`], [`PresenceStatus`], [`CustomEmoji`],
//! and [`ChatMessagePush`] provide `new()` constructors that accept
//! required fields and default optional fields to `None`/empty.
//! Set optional fields after construction:
//!
//! ```rust
//! use jmap_chat_types::{Message, SenderAssignedId};
//! use jmap_types::{Id, UTCDate};
//! use jmap_chat_types::DeliveryState;
//!
//! let mut msg = Message::new(
//!     Id::from("msg-1"), SenderAssignedId::from(Id::from("msg-1")),
//!     Id::from("account-1"), Id::from("chat-1"),
//!     "hello", "text/plain",
//!     UTCDate::from("2026-01-01T00:00:00Z"),
//!     UTCDate::from("2026-01-01T00:00:01Z"),
//!     DeliveryState::Pending,
//! );
//! msg.reply_to = Some(Id::from("msg-0"));
//! ```
//!
//! ## Sub-objects: construct via serde
//!
//! [`Attachment`], [`Mention`], [`BroadcastMention`], [`Reaction`],
//! [`MessageRevision`], [`DeliveryReceipt`], [`MessageAction`],
//! [`Endpoint`], [`ChatMember`], [`ChannelPermission`], [`SpaceRole`],
//! [`SpaceMember`], and [`Category`] are `#[non_exhaustive]` without
//! `new()` constructors. **This is intentional.** Construct them via
//! [`serde_json::from_value`]:
//!
//! ```rust
//! use jmap_chat_types::Attachment;
//! use serde_json::json;
//!
//! let attachment: Attachment = serde_json::from_value(json!({
//!     "blobId": "blob-abc",
//!     "filename": "photo.png",
//!     "contentType": "image/png",
//!     "size": 102400,
//!     "sha256": "a".repeat(64),
//! })).expect("valid attachment fields");
//!
//! assert_eq!(attachment.filename, "photo.png");
//! ```
//!
//! This pattern ensures forward compatibility: when new fields are
//! added to the spec, the serde constructor picks up their defaults
//! automatically. A `new()` constructor would require a breaking
//! signature change for every new field.
//!
//! Downstream crates that construct these types frequently should
//! define thin helper functions:
//!
//! ```rust
//! use jmap_chat_types::Mention;
//! use serde_json::json;
//!
//! fn make_mention(id: &str) -> Mention {
//!     serde_json::from_value(json!({ "id": id })).expect("valid mention fields")
//! }
//! ```
//!
//! # Deserialization
//!
//! ```rust
//! use jmap_chat_types::{Chat, ChatKind};
//!
//! let json = r#"{
//!     "id": "c1",
//!     "kind": "direct",
//!     "contactId": "u1",
//!     "createdAt": "2026-01-01T00:00:00Z",
//!     "unreadCount": 0,
//!     "pinnedMessageIds": [],
//!     "muted": false,
//!     "receiveTypingIndicators": true
//! }"#;
//!
//! let chat: Chat = serde_json::from_str(json).unwrap();
//! assert_eq!(chat.kind, ChatKind::Direct);
//! ```
//!
//! # Logging safety
//!
//! This crate derives plain [`Debug`] on its PII-bearing types ([`Message`],
//! [`Chat`], [`ChatContact`], [`Endpoint`], [`Space`], [`SpaceMember`],
//! [`SpaceBan`], [`Attachment`], [`Mention`], [`Reaction`],
//! [`MessageRevision`], [`PresenceStatus`], [`ReadPosition`],
//! [`ChatMessagePush`], and the ephemeral [`ChatTypingEvent`] /
//! [`ChatPresenceEvent`]). `tracing` or `log` macros that interpolate one of
//! these values with `?` (debug) or `%` (display) emit its full contents to the
//! configured sink: message bodies and edit history, attachment file names,
//! contact names and addresses, presence and status text, and who read what
//! when. That data is typically regulated as personal data under GDPR, CCPA,
//! and similar privacy frameworks.
//!
//! Consumers SHOULD log ids rather than whole values, or wrap PII-bearing
//! values in a redacting newtype before logging:
//!
//! ```ignore
//! // BAD — leaks the message body and its mentions.
//! tracing::debug!(msg = ?message, "delivered message");
//!
//! // GOOD — emits only the opaque ids.
//! tracing::debug!(msg_id = ?message.id, chat_id = ?message.chat_id, "delivered message");
//! ```
//!
//! [`SpaceInvite`] is the exception: its invite code is a credential, so its
//! `Debug` impl redacts the code.
//!
//! Plain `Debug` plus this section is the workspace policy for PII-bearing
//! types (decision 53, bd:JMAP-5rmi). Redacting `Debug` impls and log-capture
//! canaries are reserved for credential-grade secrets, such as `BearerAuth` and
//! `BasicAuth` in `jmap-base-client`.

#![cfg_attr(docsrs, feature(doc_cfg))]
#![forbid(unsafe_code)]

mod backend;
mod calendars;
mod capability;
mod chat;
mod clearable;
mod contact;
mod emoji;
mod ephemeral;
mod message;
mod position;
mod presence;
mod push;
mod query;
mod report;
mod rich;
mod sender_id;
mod space;
mod space_set;
mod tasks;
mod vocabulary;

/// Serde default for boolean properties whose spec default is `true`.
pub(crate) fn default_true() -> bool {
    true
}

/// Serde skip predicate pairing with [`default_true`]: omit a `true` value.
pub(crate) fn is_true(b: &bool) -> bool {
    *b
}

pub use backend::{
    ChatBanProperty, ChatContactProperty, ChatProperty, CustomEmojiProperty, MessageProperty,
    PresenceStatusProperty, ReadPositionProperty, SpaceBanProperty, SpaceInviteProperty,
    SpaceProperty,
};
pub use calendars::{
    AvailabilityMetadata, CalendarEventMetadata, LookupWindow, SPACE_CALENDAR_ID_PROPERTY,
};
pub use capability::{
    ChatCalendarsCapability, ChatCapability, ChatCapabilityRole, ChatFilenodeCapability,
    ChatPushCapability, ChatTasksCapability, ChatTrustCapability, JMAP_CHAT_CALENDARS_URI,
    JMAP_CHAT_DID_URI, JMAP_CHAT_FILENODE_URI, JMAP_CHAT_PUSH_URI, JMAP_CHAT_TASKS_URI,
    JMAP_CHAT_TRUST_URI, JMAP_CHAT_URI, JMAP_CHAT_WEBSOCKET_URI, MANDATORY_DID_METHODS,
    OwnIdentity, may_advertise_chat_did,
};
pub use chat::{
    ChannelPermission, ChannelPermissionTargetType, Chat, ChatBan, ChatKind, ChatMember,
    ChatMemberRole, HistoryVisibility, Membership,
};
pub use clearable::Clearable;
pub use contact::{ChatContact, ChatContactDevice, ComparisonCodeCovers, Endpoint, Trust};
pub use emoji::CustomEmoji;
pub use ephemeral::{
    ChatPresenceEvent, ChatStreamDisable, ChatStreamEnable, ChatTypingEvent, EphemeralDataType,
    EphemeralMessage,
};
pub use message::{
    Attachment, AttachmentCreate, BROADCAST_MENTION_SCOPES, BodyType, BroadcastMention,
    BroadcastScope, DeliveryReceipt, DeliveryState, Mention, Message, MessageAction,
    MessageRevision, Reaction, ReadDisposition,
};
pub use position::ReadPosition;
pub use presence::{Presence, PresenceStatus};
pub use push::{ChatMessageEntry, ChatMessagePush, ChatPushConfig, UrgencyLevel};
pub use query::{
    ChatComparator, ChatComparatorProperty, ChatContactComparator, ChatContactComparatorProperty,
    ChatContactFilter, ChatContactFilterCondition, ChatFilter, ChatFilterCondition, Comparator,
    CustomEmojiComparator, CustomEmojiComparatorProperty, CustomEmojiFilter,
    CustomEmojiFilterCondition, Filter, FilterOperator, MessageComparator,
    MessageComparatorProperty, MessageFilter, MessageFilterCondition, Operator, SpaceComparator,
    SpaceComparatorProperty, SpaceFilter, SpaceFilterCondition,
};
pub use report::{AbuseReason, ReportAbuseRequest, ReportAbuseResponse, ReportStatus};
pub use rich::{RichBody, Span, SpanType};
pub use sender_id::{SENDER_ASSIGNED_ID_MAX_OCTETS, SenderAssignedId, SenderAssignedIdError};
pub use space::{Category, ChatPermission, Space, SpaceBan, SpaceInvite, SpaceMember, SpaceRole};
pub use space_set::{
    CategoryCreate, CategoryPatch, ChannelCreate, ChannelPatch, MemberCreate, MemberPatch,
    RoleCreate, RolePatch, SpaceMetadataPatch, SpacePatchOp,
};
pub use tasks::{
    JMAP_URI_TASK_TYPE, SPACE_TASK_LIST_ID_PROPERTY, TASK_CHAT_ID_PROPERTY, TaskMetadata,
    task_chat_id,
};
pub use vocabulary::{
    CHAT_CAP_AVAILABILITY, CHAT_CAP_CALENDAR_EVENT, CHAT_CAP_TASK, CHAT_CAP_VTC,
    COMPANION_EPHEMERAL_DATA_TYPES, RECOMMENDED_CHAT_MEMBER_ROLES,
    SPEC_CHANNEL_PERMISSION_TARGET_TYPES, SPEC_CHAT_MEMBER_ROLES, SPEC_EPHEMERAL_DATA_TYPES,
    SPEC_PERMISSION_NAMES,
};
