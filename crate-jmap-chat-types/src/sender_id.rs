//! [`SenderAssignedId`]: the `senderMsgId` and `senderReactionId` of
//! draft-atwood-jmap-chat-00 §Message IDs and §Reaction.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The most octets a [`SenderAssignedId`] may have
/// (draft-atwood-jmap-chat-00 §Message IDs: "at most 255 octets in
/// UTF-8").
pub const SENDER_ASSIGNED_ID_MAX_OCTETS: usize = 255;

/// A sender-assigned identifier: a Message's `senderMsgId` or a Reaction's
/// `senderReactionId` (draft-atwood-jmap-chat-00 §Message IDs, §Reaction).
///
/// "An opaque string of at least 1 and at most 255 octets in UTF-8,
/// compared octet for octet and never parsed, sorted or used for
/// ordering". Only the receiver-assigned Message `id` is a ULID; a
/// `senderMsgId` from another system keeps whatever form that system gave
/// it. The bounds are checked when one is built or deserialized; a value
/// outside them fails. `Ord` exists so the type can key a map, and says
/// nothing about message order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SenderAssignedId(String);

/// A string that is not a valid [`SenderAssignedId`]: empty, or longer
/// than [`SENDER_ASSIGNED_ID_MAX_OCTETS`] octets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SenderAssignedIdError {
    /// The length in octets of the refused string.
    pub octets: usize,
}

impl std::fmt::Display for SenderAssignedIdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "a sender-assigned id has 1 to {SENDER_ASSIGNED_ID_MAX_OCTETS} octets, not {}",
            self.octets
        )
    }
}

impl std::error::Error for SenderAssignedIdError {}

impl SenderAssignedId {
    /// Check `value` and wrap it.
    ///
    /// # Errors
    ///
    /// [`SenderAssignedIdError`] when `value` is empty or longer than
    /// [`SENDER_ASSIGNED_ID_MAX_OCTETS`] octets.
    pub fn new(value: impl Into<String>) -> Result<Self, SenderAssignedIdError> {
        let value = value.into();
        if value.is_empty() || value.len() > SENDER_ASSIGNED_ID_MAX_OCTETS {
            return Err(SenderAssignedIdError {
                octets: value.len(),
            });
        }
        Ok(Self(value))
    }

    /// The identifier as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The identifier as an owned string.
    pub fn into_string(self) -> String {
        self.0
    }

    /// The `Message/set` patch key for the reaction this identifier keys:
    /// `reactions/` and the identifier as an RFC 6901 reference token,
    /// with `~` escaped as `~0` and `/` as `~1` (draft-atwood-jmap-chat-00
    /// §Adding and Removing Reactions: "escaping any `/` or `~` in the key
    /// as a JSON Pointer path requires").
    ///
    /// ```
    /// use jmap_chat_types::SenderAssignedId;
    ///
    /// let id = SenderAssignedId::new("$ev/1~a").unwrap();
    /// assert_eq!(id.reaction_patch_key(), "reactions/$ev~11~0a");
    /// ```
    pub fn reaction_patch_key(&self) -> String {
        format!("reactions/{}", self.0.replace('~', "~0").replace('/', "~1"))
    }
}

impl From<jmap_types::Id> for SenderAssignedId {
    /// A receiver-assigned `id` as the `senderMsgId` of the message its
    /// server composed (§Message IDs: "A server composing a message uses
    /// that message's `id`"). An RFC 8620 §1.2 Id has 1 to 255 octets, so
    /// it always fits.
    fn from(id: jmap_types::Id) -> Self {
        Self(id.as_ref().to_owned())
    }
}

impl TryFrom<String> for SenderAssignedId {
    type Error = SenderAssignedIdError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for SenderAssignedId {
    type Error = SenderAssignedIdError;
    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl std::str::FromStr for SenderAssignedId {
    type Err = SenderAssignedIdError;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl AsRef<str> for SenderAssignedId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for SenderAssignedId {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SenderAssignedId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<str> for SenderAssignedId {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for SenderAssignedId {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl Serialize for SenderAssignedId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SenderAssignedId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}
