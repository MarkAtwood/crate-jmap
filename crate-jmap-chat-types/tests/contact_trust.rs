//! The identity-trust properties of draft-atwood-jmap-chat-00: Trust,
//! ChatContactDevice, OwnIdentity, the ChatContact properties
//! `comparisonCode`, `comparisonCodeCovers`, `trust`, `verified`,
//! `verifiedComparisonCode` and `devices`, and the Message properties
//! `senderDeviceId` and `senderTrust`.
//!
//! Oracle: draft-atwood-jmap-chat-00 at jmap-chat-spec 5915b10, §Trust,
//! §ChatContactDevice, §OwnIdentity, §ChatContact, §Message Object Fields
//! and §The urn:ietf:params:jmap:chat:trust Capability. The draft has no JSON examples
//! for these, so each fixture below is written by hand from those
//! definitions, with the members in the order the structs declare them.
//! Codes and fingerprints are in the display form the draft describes for
//! MLS devices: "decimal digits in groups of five separated by single
//! spaces". Each test decodes the fixture, compares the fields, and
//! requires the re-encoding to be byte-identical.

use jmap_chat_types::{
    ChatCapability, ChatContact, ChatContactDevice, ChatTrustCapability, ComparisonCodeCovers,
    JMAP_CHAT_TRUST_URI, Message, OwnIdentity, Trust,
};
use jmap_types::Id;

/// A ChatContact with every readable identity-trust property and two
/// devices: one the owner verified by fingerprint, one with no fingerprint.
/// `verifiedComparisonCode` and `verifiedFingerprint` are write-only and
/// so absent.
#[test]
fn contact_with_trust_and_devices_round_trips() {
    let fixture = concat!(
        r#"{"id":"c1","identity":"did:webvh:QmScid:alice.example","#,
        r#""login":"alice@alice.example","firstSeenAt":"2026-01-01T00:00:00Z","#,
        r#""lastSeenAt":"2026-04-01T00:00:00Z","blocked":false,"reachable":true,"#,
        r#""comparisonCode":"01234 56789 01234 56789 01234 56789","#,
        r#""comparisonCodeCovers":"both","trust":"unverified","verified":false,"#,
        r#""devices":{"#,
        r#""d1":{"fingerprint":"11111 22222 33333 44444","trust":"verified","verified":true},"#,
        r#""d2":{"trust":"unverified","verified":false}}}"#,
    );
    let c: ChatContact = serde_json::from_str(fixture).expect("deserialize ChatContact");
    assert_eq!(
        c.comparison_code.as_deref(),
        Some("01234 56789 01234 56789 01234 56789")
    );
    assert_eq!(c.comparison_code_covers, Some(ComparisonCodeCovers::Both));
    assert_eq!(c.trust, Some(Trust::Unverified));
    assert!(!c.verified);
    assert!(c.verified_comparison_code.is_none());
    let devices = c.devices.as_ref().expect("devices present");
    assert_eq!(devices.len(), 2);
    let d1 = &devices[&Id::from("d1")];
    assert_eq!(d1.fingerprint.as_deref(), Some("11111 22222 33333 44444"));
    assert_eq!(d1.trust, Trust::Verified);
    assert!(d1.verified);
    assert!(d1.verified_fingerprint.is_none());
    assert!(d1.is_this_device.is_none());
    let d2 = &devices[&Id::from("d2")];
    assert!(d2.fingerprint.is_none());
    assert_eq!(d2.trust, Trust::Unverified);
    assert!(!d2.verified);
    assert!(c.extra.is_empty());
    assert_eq!(serde_json::to_string(&c).expect("serialize"), fixture);
}

/// §ChatContact: `trust` is "Absent when `devices` is absent and there is
/// no `comparisonCode`", and `verified` has "Default: `false`". The
/// optional properties decode to `None` and stay absent; `verified`
/// decodes to `false` and is written.
#[test]
fn contact_without_trust_properties() {
    let wire = concat!(
        r#"{"id":"c1","identity":"bob@example.com","login":"bob@example.com","#,
        r#""firstSeenAt":"2026-01-01T00:00:00Z","lastSeenAt":"2026-01-01T00:00:00Z","#,
        r#""blocked":false}"#,
    );
    let c: ChatContact = serde_json::from_str(wire).expect("deserialize ChatContact");
    assert!(c.comparison_code.is_none());
    assert!(c.comparison_code_covers.is_none());
    assert!(c.trust.is_none());
    assert!(!c.verified);
    assert!(c.verified_comparison_code.is_none());
    assert!(c.devices.is_none());
    let expected = concat!(
        r#"{"id":"c1","identity":"bob@example.com","login":"bob@example.com","#,
        r#""firstSeenAt":"2026-01-01T00:00:00Z","lastSeenAt":"2026-01-01T00:00:00Z","#,
        r#""blocked":false,"verified":false}"#,
    );
    assert!(c.reachable.is_none());
    assert_eq!(serde_json::to_string(&c).expect("serialize"), expected);
}

/// The client's update shape: `verified` with the write-only
/// `verifiedComparisonCode` (§Verifying a Contact) decodes to the typed
/// field and re-encodes unchanged.
#[test]
fn verified_comparison_code_is_typed() {
    let fixture = concat!(
        r#"{"id":"c1","identity":"carol@example.com","login":"carol@example.com","#,
        r#""firstSeenAt":"2026-01-01T00:00:00Z","lastSeenAt":"2026-01-01T00:00:00Z","#,
        r#""blocked":false,"reachable":false,"verified":true,"#,
        r#""verifiedComparisonCode":"01234 56789"}"#,
    );
    let c: ChatContact = serde_json::from_str(fixture).expect("deserialize ChatContact");
    assert!(c.verified);
    assert_eq!(c.verified_comparison_code.as_deref(), Some("01234 56789"));
    assert!(c.extra.is_empty());
    assert_eq!(serde_json::to_string(&c).expect("serialize"), fixture);
}

/// §ChatContactDevice `isThisDevice`: "Present only on the owner's own
/// devices ... Absent on a contact's devices." An owner's device carries
/// it; a contact's does not, and each re-encodes byte for byte.
#[test]
fn is_this_device_present_only_on_owner_devices() {
    let own = r#"{"fingerprint":"55555 66666","trust":"unverified","verified":false,"isThisDevice":true}"#;
    let d: ChatContactDevice = serde_json::from_str(own).expect("deserialize device");
    assert_eq!(d.is_this_device, Some(true));
    assert_eq!(serde_json::to_string(&d).expect("serialize"), own);

    let theirs = r#"{"fingerprint":"77777 88888","trust":"providerVouched","verified":false}"#;
    let d: ChatContactDevice = serde_json::from_str(theirs).expect("deserialize device");
    assert_eq!(d.is_this_device, None);
    assert_eq!(d.trust, Trust::ProviderVouched);
    assert_eq!(serde_json::to_string(&d).expect("serialize"), theirs);
}

/// The client's device patch carries `verifiedFingerprint`
/// (§ChatContactDevice), which decodes to the typed field.
#[test]
fn verified_fingerprint_is_typed() {
    let fixture = r#"{"fingerprint":"11111 22222","trust":"verified","verified":true,"verifiedFingerprint":"11111 22222"}"#;
    let d: ChatContactDevice = serde_json::from_str(fixture).expect("deserialize device");
    assert_eq!(d.verified_fingerprint.as_deref(), Some("11111 22222"));
    assert!(d.extra.is_empty());
    assert_eq!(serde_json::to_string(&d).expect("serialize"), fixture);
}

/// §Trust defines five values, each a wire string. "Implementations MUST
/// NOT reject a Trust value they do not recognize": an unknown value
/// decodes to `Other` and re-encodes unchanged.
#[test]
fn trust_values() {
    for (wire, typed) in [
        (r#""invalid""#, Trust::Invalid),
        (r#""changed""#, Trust::Changed),
        (r#""verified""#, Trust::Verified),
        (r#""unverified""#, Trust::Unverified),
        (r#""providerVouched""#, Trust::ProviderVouched),
    ] {
        let t: Trust = serde_json::from_str(wire).expect("deserialize Trust");
        assert_eq!(t, typed);
        assert_eq!(serde_json::to_string(&t).expect("serialize"), wire);
    }
    let t: Trust = serde_json::from_str(r#""compromised""#).expect("unknown Trust decodes");
    assert_eq!(t, Trust::Other("compromised".into()));
    assert_eq!(
        serde_json::to_string(&t).expect("serialize"),
        r#""compromised""#
    );
}

/// §ChatContact `comparisonCodeCovers`: `"both"`, `"contact"` or
/// `"owner"`; an unknown value round-trips through `Other`.
#[test]
fn comparison_code_covers_values() {
    for (wire, typed) in [
        (r#""both""#, ComparisonCodeCovers::Both),
        (r#""contact""#, ComparisonCodeCovers::Contact),
        (r#""owner""#, ComparisonCodeCovers::Owner),
    ] {
        let c: ComparisonCodeCovers = serde_json::from_str(wire).expect("deserialize");
        assert_eq!(c, typed);
        assert_eq!(serde_json::to_string(&c).expect("serialize"), wire);
    }
    let c: ComparisonCodeCovers = serde_json::from_str(r#""witness""#).expect("unknown decodes");
    assert_eq!(c, ComparisonCodeCovers::Other("witness".into()));
    assert_eq!(
        serde_json::to_string(&c).expect("serialize"),
        r#""witness""#
    );
}

/// §Message: `senderDeviceId` (Id, optional, immutable, server-set) and
/// `senderTrust` (String, optional, immutable, server-set) on an inbound
/// message.
#[test]
fn message_sender_device_and_trust_round_trip() {
    let fixture = concat!(
        r#"{"id":"01JM4Q3B8Y2N6V9X0C5D7F1G3H","senderMsgId":"01JM4Q3B8Y2N6V9X0C5D7F1G3J","#,
        r#""senderId":"c1","senderDeviceId":"d1","senderTrust":"changed","#,
        r#""chatId":"chat1","body":"hi","bodyType":"text/plain","attachments":[],"#,
        r#""mentions":[],"broadcastMentions":[],"actions":[],"reactions":{},"#,
        r#""sentAt":"2026-01-01T00:00:00Z","receivedAt":"2026-01-01T00:00:01Z","#,
        r#""deliveryState":"delivered"}"#,
    );
    let m: Message = serde_json::from_str(fixture).expect("deserialize Message");
    assert_eq!(m.sender_device_id, Some(Id::from("d1")));
    assert_eq!(m.sender_trust, Some(Trust::Changed));
    assert!(m.extra.is_empty());
    assert_eq!(serde_json::to_string(&m).expect("serialize"), fixture);
}

/// §Message: both are absent for an owner-composed message, and decode to
/// `None`.
#[test]
fn message_without_sender_device() {
    let fixture = concat!(
        r#"{"id":"01JM4Q3B8Y2N6V9X0C5D7F1G3H","senderMsgId":"01JM4Q3B8Y2N6V9X0C5D7F1G3H","#,
        r#""senderId":"a1","chatId":"chat1","body":"hi","bodyType":"text/plain","#,
        r#""attachments":[],"mentions":[],"broadcastMentions":[],"actions":[],"#,
        r#""reactions":{},"sentAt":"2026-01-01T00:00:00Z","#,
        r#""receivedAt":"2026-01-01T00:00:00Z","deliveryState":"pending"}"#,
    );
    let m: Message = serde_json::from_str(fixture).expect("deserialize Message");
    assert!(m.sender_device_id.is_none());
    assert!(m.sender_trust.is_none());
    assert_eq!(serde_json::to_string(&m).expect("serialize"), fixture);
}

/// §The urn:ietf:params:jmap:chat:trust Capability: the account-level
/// value "is a JSON object with the following field: `ownIdentity`
/// (OwnIdentity)". It decodes to the typed field, not into `extra`, and
/// its devices carry `isThisDevice`, exactly one of them `true`.
#[test]
fn trust_capability_own_identity_round_trip() {
    let fixture = concat!(
        r#"{"ownIdentity":{"comparisonCode":"98765 43210 98765","devices":{"#,
        r#""o1":{"fingerprint":"12121 34343","trust":"unverified","verified":false,"isThisDevice":true},"#,
        r#""o2":{"fingerprint":"56565 78787","trust":"unverified","verified":false,"isThisDevice":false}}}}"#,
    );
    let cap: ChatTrustCapability =
        serde_json::from_str(fixture).expect("deserialize trust capability");
    assert!(cap.extra.is_empty());
    let own: &OwnIdentity = &cap.own_identity;
    assert_eq!(own.comparison_code.as_deref(), Some("98765 43210 98765"));
    assert_eq!(own.devices.len(), 2);
    assert_eq!(own.devices[&Id::from("o1")].is_this_device, Some(true));
    assert_eq!(own.devices[&Id::from("o2")].is_this_device, Some(false));
    assert_eq!(serde_json::to_string(&cap).expect("serialize"), fixture);
}

/// `ownIdentity` is not optional in the trust capability: an account value
/// without it is refused rather than defaulted.
#[test]
fn trust_capability_requires_own_identity() {
    let err = serde_json::from_str::<ChatTrustCapability>("{}");
    assert!(err.is_err(), "missing ownIdentity must not decode");
}

/// The chat capability no longer carries `ownIdentity` (moved to
/// `urn:ietf:params:jmap:chat:trust`): an old server's member lands in
/// `extra` and round-trips unchanged.
#[test]
fn chat_capability_own_identity_is_extra() {
    let fixture = concat!(
        r#"{"maxBodyBytes":1024,"maxAttachmentBytes":1024,"#,
        r#""maxAttachmentsPerMessage":1,"supportsThreads":false,"#,
        r#""supportedBodyTypes":["text/plain"],"ownIdentity":{"devices":{}}}"#,
    );
    let cap: ChatCapability = serde_json::from_str(fixture).expect("deserialize capability");
    assert!(cap.extra.contains_key("ownIdentity"));
    assert_eq!(serde_json::to_string(&cap).expect("serialize"), fixture);
}

/// The capability URI is the one the draft registers.
#[test]
fn trust_capability_uri() {
    assert_eq!(JMAP_CHAT_TRUST_URI, "urn:ietf:params:jmap:chat:trust");
}

/// Extras-preservation policy: an unknown member of a device and of an
/// OwnIdentity survives the round trip.
#[test]
fn device_and_own_identity_preserve_extras() {
    let device = r#"{"trust":"unverified","verified":false,"acmeKeyAlgo":"ed25519"}"#;
    let d: ChatContactDevice = serde_json::from_str(device).expect("deserialize device");
    assert_eq!(
        d.extra.get("acmeKeyAlgo").and_then(|v| v.as_str()),
        Some("ed25519")
    );
    assert_eq!(serde_json::to_string(&d).expect("serialize"), device);

    let own = r#"{"devices":{},"acmeEpoch":7}"#;
    let o: OwnIdentity = serde_json::from_str(own).expect("deserialize OwnIdentity");
    assert!(o.comparison_code.is_none());
    assert_eq!(o.extra.get("acmeEpoch"), Some(&serde_json::json!(7)));
    assert_eq!(serde_json::to_string(&o).expect("serialize"), own);
}
