//! In-memory reference implementation of [`ChatBackend`].
//!
//! # This is a reference implementation, not production
//!
//! `MemoryBackend` is intended for three audiences:
//!
//! 1. **Workspace integration tests** — every `tests/*.rs` integration test
//!    in this crate exercises method handlers against this backend.
//! 2. **Downstream contributors** — a documented, complete, source-readable
//!    implementation of the [`ChatBackend`] trait to
//!    study when writing a real (database-backed) backend.
//! 3. **Examples and smoke tests** — boot a real JMAP-for-Chat dispatcher
//!    with one line of code, without standing up a database.
//!
//! It is **not** suitable for production: all state is held in `HashMap`s
//! behind a `std::sync::Mutex`, persistence is not implemented, and a number
//! of JMAP Chat draft edge cases are simplified (see source comments).
//!
//! # Feature flag and API stability
//!
//! This module is gated behind `feature = "memory"` and is **not** enabled
//! by default. Its public API stability is opt-in: it may break across
//! minor versions while the crate is pre-1.0.
//!
//! # Example
//!
//! ```rust,ignore
//! use std::sync::Arc;
//! use jmap_chat_server::{memory::MemoryBackend, register_chat_handlers};
//! use jmap_server::Dispatcher;
//!
//! let mut dispatcher: Dispatcher<()> = Dispatcher::new();
//! register_chat_handlers(&mut dispatcher, Arc::new(MemoryBackend::new()));
//! ```
//!
//! # Concurrency
//!
//! `std::sync::Mutex` is used for simplicity. The `await_holding_lock`
//! clippy lint is enabled module-wide and enforces that no lock guard
//! is held across an `.await`. If a future change requires holding a
//! guard across `.await`, switch to `tokio::sync::Mutex` rather than
//! disabling the lint.
//!
//! Every `lock()` in this module ends in a bare `.unwrap()` on purpose.
//! `Mutex::lock` fails only when another thread panicked while holding the
//! guard, so the state behind it may be half-updated; that panic is
//! already a bug in this module, and there is no consistent state to
//! recover. Panicking again surfaces it instead of serving corrupt data.
//! The crate's tests never poison the lock. A production backend that must
//! survive a poisoned lock should implement the trait with its own locking
//! rather than copy this pattern.
//!
//! # Tracking
//!
//! Promoted from `tests/common/mod.rs` per Beads issue JMAP-hwdv (epic)
//! and JMAP-hwdv.3 (this crate, mirror of canonical JMAP-hwdv.1 in
//! jmap-mail-server).

#![allow(async_fn_in_trait)]
#![deny(clippy::await_holding_lock)]

mod history;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};

use crate::{
    AttachmentBlob, ChatAccessPolicy, ChatEvents, ChatLimits, ChatMessageLifecycle, ChatModeration,
    ChatResolvers, ChatRestrictions, ChatSettings, ChatSpaces, ChatStore, EmojiSetOp,
    InviteJoinRefusal, OpResult, SlowModeError, SpacePatchOp, SpacePolicy,
    strip_unsupported_chat_push, validate_chat_push,
};
use jmap_chat_types::{ChatPermission, ChatPushCapability};
use jmap_metadata_server::{
    ChangedProperties, MetadataCondition, MetadataFilterError, MetadataOnlyChanges, SetKind,
    changed_properties, check_metadata_depth, check_metadata_write, is_metadata_property,
};
use jmap_metadata_types::DataTypeMetadataInfo;
use jmap_object_history_server::{ChangeEvent, ChangeKind, fold_restore};
use jmap_server::{
    AddedItem, BackendChangesError, BackendQueryError, BackendSetError, ChangesResult, GetObject,
    JmapAccounts, JmapObject, JmapReads, MemoryCaller, QueryChangesParams, QueryChangesResult,
    QueryObject, QueryParams, QueryResult, SetError, SetErrorType, SetObject,
};
use jmap_server::{
    BeginSetError, ConditionalBackend, DeferredFailure, MergePatchError, PatchPathError,
    PushSubscriptionBackend, ScopedState, SetOp, SetScope, SetScopeRequest, StoredPushSubscription,
    apply_patch_object, check_patch_paths, json_merge_patch, limit_or_max, now_utc_string,
    resolve_query_start,
};
use jmap_types::{Id, PushSubscription, State};

/// The most push subscriptions the single owner may hold at once.
///
/// RFC 8620 §8.6 (rfc8620.txt:4172-4175): "The server MUST limit the number
/// of push subscriptions any one user may have". A create at the cap gets
/// `overQuota`.
///
/// ponytail: one fixed cap for every caller. The upgrade path is a
/// per-caller limit read from the backend's configuration.
pub const MAX_PUSH_SUBSCRIPTIONS: usize = 50;

// ---------------------------------------------------------------------------
// Internal state
// ---------------------------------------------------------------------------

/// Per-ID fate tracker for RFC 8620 §5.2 ID deduplication across change log
/// entries in one `/changes` window.
///
/// - created+updated → `Created`
/// - created+destroyed → omitted (the client never knew the object), except
///   for `Message`, which is reported as `Destroyed`
/// - updated+destroyed → `Destroyed`
/// - updated+updated → `Updated`
///
/// Mirrors the canonical jmap-mail-server `IdFate` enum.
#[derive(Debug, Clone, Copy)]
enum IdFate {
    Created,
    Updated,
    Destroyed,
}

/// A change log entry for one state transition.
#[derive(Clone, Debug)]
struct ChangeEntry {
    /// The state counter AFTER this change.
    new_state: u64,
    created: Vec<Id>,
    updated: Vec<Id>,
    destroyed: Vec<Id>,
    /// The top-level properties this change altered on every id in
    /// `updated`, or `None` when not known. Feeds
    /// draft-ietf-jmap-metadata-05 §3.3 `ignoreMetadataOnlyChanges` and
    /// `updatedProperties`.
    updated_props: Option<BTreeSet<String>>,
    /// Ids restored from object history (draft-ietf-jmap-object-history
    /// §5.1).
    restored: Vec<Id>,
}

impl ChangeEntry {
    /// `true` for an update that changed only `metadata` and/or
    /// `privateMetadata` (draft-ietf-jmap-metadata-05 §3.3).
    fn is_metadata_only_update(&self) -> bool {
        self.created.is_empty()
            && self.destroyed.is_empty()
            && self.updated_props.as_ref().is_some_and(|props| {
                !props.is_empty() && props.iter().all(|p| is_metadata_property(p))
            })
    }
}

/// Shared inner state, behind a [`ScopedState`] so a conditional Foo/set
/// can isolate and roll it back (docs/design/conditional.md §7).
#[derive(Default, Clone)]
struct Inner {
    /// `type_name` → `account_id` → `id → serialized object`
    objects: HashMap<&'static str, HashMap<String, HashMap<Id, serde_json::Value>>>,
    /// `type_name` → `account_id` → current state counter
    states: HashMap<&'static str, HashMap<String, u64>>,
    /// `type_name` → `account_id` → ordered change entries
    change_log: HashMap<&'static str, HashMap<String, Vec<ChangeEntry>>>,
    /// `type_name` → `account_id` → the oldest state `/changes` can still
    /// start from, once [`MemoryBackend::with_change_log_limit`] has
    /// dropped older entries. Absent: every state since creation.
    change_log_floor: HashMap<&'static str, HashMap<String, u64>>,
    /// Entries kept per type and account; `None` keeps all. Set via
    /// [`MemoryBackend::with_change_log_limit`].
    change_log_limit: Option<usize>,
    /// Lifecycle and outbound events kept, each list separately; `None`
    /// keeps all. Set via [`MemoryBackend::with_event_limit`].
    event_limit: Option<usize>,
    /// explicitly registered account ids (accounts may exist with no objects yet)
    known_accounts: HashSet<String>,
    /// Test-only override for [`ChatSettings::limits`]. `None` means use
    /// [`ChatLimits::default`]. Set via
    /// `MemoryBackend::set_limits_for_test`.
    limits_override: Option<ChatLimits>,
    /// `(account_id, blobId)` → stored blob metadata reported by
    /// [`ChatResolvers::attachment_blob`]. Set via
    /// `MemoryBackend::set_attachment_blob_for_test`.
    attachment_blobs: HashMap<(String, Id), AttachmentBlob>,
    /// Test-only override for [`ChatSettings::retains_edit_history`].
    /// Set via `MemoryBackend::set_retains_edit_history_for_test`.
    retains_edit_history: bool,
    /// Test-only override for [`ChatSettings::maintains_unread_count`].
    /// Set via `MemoryBackend::set_maintains_unread_count_for_test`.
    maintains_unread_count: bool,
    /// Test-only override for [`ChatSpaces::protect_last_admin`].
    ///
    /// Default `false` — opposite the trait default of `true` — so
    /// existing tests that do not seed admin memberships are not
    /// broken. Tests that exercise the protection path opt in via
    /// `MemoryBackend::set_protect_last_admin_for_test`.
    /// Production deployments override the trait method instead.
    protect_last_admin: bool,
    /// account id → owner's identity, served by
    /// [`ChatSettings::owner_user_id`]. Set via
    /// `MemoryBackend::set_owner_user_id_for_test`.
    owner_user_ids: HashMap<String, String>,
    /// Push subscriptions by id. Every caller acts as the one owner, so
    /// every stored subscription belongs to every caller.
    push_subscriptions: HashMap<Id, StoredPushSubscription>,
    /// account id -> its `urn:ietf:params:jmap:chat:push` capability
    /// object. Accounts not in the map do not advertise the capability.
    /// Set via `MemoryBackend::set_chat_push_capability_for_test`.
    chat_push_caps: HashMap<Id, ChatPushCapability>,
    /// Served by [`ChatSpaces::space_extension_properties`]. Empty by
    /// default. Set via
    /// `MemoryBackend::set_space_extension_properties_for_test`.
    space_extension_properties: &'static [&'static str],
    /// Every lifecycle callback received, in call order. Drained via
    /// `MemoryBackend::take_lifecycle_events_for_test`.
    lifecycle_events: Vec<LifecycleEvent>,
    /// Every [`ChatEvents::on_outbound_event`] received, in call order.
    /// Drained via `MemoryBackend::take_outbound_events_for_test`.
    outbound_events: Vec<crate::OutboundEvent>,
    /// Permissions of the implicit `@everyone` role in every Space
    /// without an entry in `space_everyone_permissions`.
    /// Set via [`MemoryBackend::set_everyone_permissions`].
    everyone_permissions: HashSet<ChatPermission>,
    /// Space id → that Space's `@everyone` permissions.
    /// Set via [`MemoryBackend::set_space_everyone_permissions`].
    space_everyone_permissions: HashMap<String, HashSet<ChatPermission>>,
    /// Source of every id this backend assigns; see [`Inner::mint_id`].
    /// Shared, not snapshotted: an atomic rollback keeps the generator
    /// moving forward, so ids stay increasing (rolled-back ids are
    /// skipped).
    ids: Arc<Mutex<ulid::Generator>>,
    /// `type_name` → the draft-ietf-jmap-metadata-05 §1.2.1
    /// [`DataTypeMetadataInfo`] set by [`MemoryBackend::with_metadata_info`].
    /// A type without an entry does not have the metadata properties.
    metadata_info: HashMap<&'static str, DataTypeMetadataInfo>,
    /// The `urn:ietf:params:jmap:search` capability of every account, set
    /// by [`MemoryBackend::with_search_capability`].
    search: Option<jmap_search::SearchCapability>,
    /// The `ChatMember` roles beyond `"admin"` and `"member"` that every
    /// group Chat supports, set by [`MemoryBackend::with_member_roles`].
    member_roles: Vec<jmap_chat_types::ChatMemberRole>,
    /// The `urn:ietf:params:jmap:chat:trust` capability of every account,
    /// set by [`MemoryBackend::with_trust_capability`].
    trust: Option<jmap_chat_types::ChatTrustCapability>,
    /// Object history, once `MemoryBackend::with_object_history` turns it
    /// on.
    history: Option<jmap_object_history_server::HistoryStore>,
}

/// One lifecycle callback received by the [`MemoryBackend`], as
/// returned by [`MemoryBackend::drain_lifecycle_events`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum LifecycleEvent {
    /// [`ChatEvents::on_chat_destroyed`] with this Chat id.
    ChatDestroyed(Id),
    /// [`ChatEvents::on_space_destroyed`] with this Space id.
    SpaceDestroyed(Id),
    /// [`ChatEvents::on_space_ban_created`] with this ban.
    SpaceBanCreated(jmap_chat_types::SpaceBan),
}

impl Inner {
    /// A fresh ULID, greater than every id minted before it.
    ///
    /// The draft assigns ULIDs to Chats (L570), Messages (L675), Roles
    /// and Categories (§Space/set `addRoles` / `addCategories`: "Server
    /// assigns ULIDs"), and `unreadCount` / `unreadReplyCount` compare
    /// Message ids lexicographically. A monotonic generator keeps that
    /// order for ids minted within the same millisecond.
    fn mint_id(&mut self) -> Id {
        let ulid = self
            .ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generate()
            .expect("80 random ULID bits cannot overflow within one millisecond in practice");
        Id::from(ulid.to_string())
    }

    /// The `@everyone` permissions of Space `space_id`.
    fn everyone_for(&self, space_id: &str) -> &HashSet<ChatPermission> {
        self.space_everyone_permissions
            .get(space_id)
            .unwrap_or(&self.everyone_permissions)
    }

    /// The `@everyone` permissions of the stored Space `space_val`.
    fn everyone_in(&self, space_val: &serde_json::Value) -> &HashSet<ChatPermission> {
        self.everyone_for(
            space_val
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or_default(),
        )
    }

    fn current_state(&self, type_name: &'static str, account_id: &str) -> u64 {
        self.states
            .get(type_name)
            .and_then(|m| m.get(account_id))
            .copied()
            .unwrap_or(0)
    }

    fn bump_state(&mut self, type_name: &'static str, account_id: &str) -> u64 {
        let entry = self
            .states
            .entry(type_name)
            .or_default()
            .entry(account_id.to_owned())
            .or_insert(0);
        *entry += 1;
        *entry
    }

    /// The store for `type_name` in `account_id`, created empty on first
    /// use. Pure storage: it never registers the account (bd:JMAP-ayoz.36);
    /// mutations check `require_account` first.
    fn objects_mut(
        &mut self,
        type_name: &'static str,
        account_id: &str,
    ) -> &mut HashMap<Id, serde_json::Value> {
        self.objects
            .entry(type_name)
            .or_default()
            .entry(account_id.to_owned())
            .or_default()
    }

    /// `Err` unless `account_id` was registered. Creates and copies are
    /// per-object mutations, not account lifecycle operations
    /// (bd:JMAP-ayoz.2, JMAP-ayoz.36): one aimed at an unknown account fails
    /// instead of registering it. The handlers answer `accountNotFound`
    /// before this is reached; it guards direct backend callers.
    fn require_account(&self, account_id: &str) -> Result<(), BackendSetError<MemoryError>> {
        if self.known_accounts.contains(account_id) {
            Ok(())
        } else {
            Err(BackendSetError::Other(MemoryError::new(format!(
                "unknown account {account_id:?}"
            ))))
        }
    }

    /// `notFound` for an update or destroy in an account nobody registered:
    /// it has no objects (RFC 8620 §5.3).
    fn require_account_for_target(
        &self,
        account_id: &str,
    ) -> Result<(), BackendSetError<MemoryError>> {
        if self.known_accounts.contains(account_id) {
            Ok(())
        } else {
            Err(BackendSetError::SetError(Box::new(SetError::new(
                SetErrorType::NotFound,
            ))))
        }
    }

    fn objects_ref(
        &self,
        type_name: &'static str,
        account_id: &str,
    ) -> Option<&HashMap<Id, serde_json::Value>> {
        self.objects.get(type_name).and_then(|m| m.get(account_id))
    }

    /// The change log of `type_name` in `account_id`, for the caller to
    /// push one entry onto. With a [`MemoryBackend::with_change_log_limit`]
    /// limit, the oldest entries are dropped first to leave room for it,
    /// and the floor moves up to the newest dropped state.
    fn change_log_mut(
        &mut self,
        type_name: &'static str,
        account_id: &str,
    ) -> &mut Vec<ChangeEntry> {
        let limit = self.change_log_limit;
        let log = self
            .change_log
            .entry(type_name)
            .or_default()
            .entry(account_id.to_owned())
            .or_default();
        if let Some(limit) = limit
            && log.len() >= limit
        {
            let excess = log.len() + 1 - limit.max(1);
            let n = excess.min(log.len());
            let dropped_to = n.checked_sub(1).map(|i| log[i].new_state);
            log.drain(..n);
            if let Some(floor) = dropped_to {
                let slot = self
                    .change_log_floor
                    .entry(type_name)
                    .or_default()
                    .entry(account_id.to_owned())
                    .or_default();
                *slot = (*slot).max(floor);
            }
        }
        self.change_log
            .entry(type_name)
            .or_default()
            .entry(account_id.to_owned())
            .or_default()
    }

    /// Push `event` onto `list`, then drop the oldest beyond `limit`.
    fn push_capped<T>(list: &mut Vec<T>, event: T, limit: Option<usize>) {
        list.push(event);
        if let Some(limit) = limit
            && list.len() > limit
        {
            let excess = list.len() - limit;
            list.drain(..excess);
        }
    }
}

// ---------------------------------------------------------------------------
// MemoryBackend
// ---------------------------------------------------------------------------

/// A fully in-memory implementation of [`ChatBackend`](crate::ChatBackend).
///
/// Stores objects as serialized JSON; each mutation bumps a monotonic state
/// counter and records a change log entry. Used as both the integration-test
/// harness and the canonical example for backend implementors.
///
/// Cloning is cheap and **shared-state**; see the [`Clone`] impl.
///
/// `C` is the [`JmapAccounts::CallerCtx`]: [`Id`], the caller's Principal
/// id, by default, or `()` for a deployment without identity. This
/// backend keeps no per-user state, so every caller acts as the account
/// owner; [`JmapAccounts::principal_id`] returns
/// [`MemoryCaller::principal`].
#[non_exhaustive]
pub struct MemoryBackend<C = Id> {
    inner: ScopedState<Inner>,
    caller: PhantomData<fn() -> C>,
}

/// Manual `Clone` impl, not `#[derive(Clone)]`: cloning is **shared-state**.
///
/// A clone copies no data. The original and the clone hold `Arc::clone`s
/// of the same `Mutex`-guarded store and observe each other's mutations, so
/// one handle can seed or inspect state while another serves requests. This
/// impl must never become a deep copy; for independent state construct a
/// fresh [`MemoryBackend::new`] instead of calling `.clone()`.
impl<C> Clone for MemoryBackend<C> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            caller: PhantomData,
        }
    }
}

impl<C> Default for MemoryBackend<C> {
    fn default() -> Self {
        Self {
            inner: ScopedState::new(Inner {
                everyone_permissions: HashSet::from([ChatPermission::View, ChatPermission::Send]),
                ..Inner::default()
            }),
            caller: PhantomData,
        }
    }
}

impl MemoryBackend {
    /// Create a new, empty `MemoryBackend`.
    ///
    /// The implicit `@everyone` role grants `"view"` and `"send"` in every
    /// Space; change that with [`set_everyone_permissions`](Self::set_everyone_permissions).
    ///
    /// Its callers are Principal ids (`C = Id`);
    /// `MemoryBackend::<()>::default()` takes callers without identity.
    pub fn new() -> Self {
        Self::default()
    }
}

impl<C: MemoryCaller> MemoryBackend<C> {
    /// Give `data_type` the draft-ietf-jmap-metadata-05 `metadata`
    /// property, configured by `info` (the [`DataTypeMetadataInfo`] of -05
    /// §1.2.1). draft-atwood-jmap-chat-00 lets a server list `Chat`,
    /// `Message` and `Space` in the capability's `dataTypes`.
    ///
    /// Without this call a type has no metadata: `Foo/set` rejects a
    /// write to `metadata` or `privateMetadata` with `invalidProperties`
    /// and `Foo/query` rejects a metadata filter condition with
    /// `unsupportedFilter`. With it, `Foo/set` validates metadata writes
    /// (-05 §3.2), `Foo/query` evaluates the -05 §3.6 conditions, and
    /// `Foo/changes` honours `ignoreMetadataOnlyChanges` and reports
    /// `updatedProperties` (-05 §3.3). Advertising the capability in the
    /// session is the server's job: list `info` under `data_type` in the
    /// account's `urn:ietf:params:jmap:metadata` `dataTypes`.
    ///
    /// None of the three types has a rights object or belongs to a
    /// container with one (the Space permission model is not one, per
    /// draft-atwood-jmap-chat-00 §Space), so -05 §4.1 asks only that the
    /// account is not read-only, and this backend has no read-only
    /// accounts: every metadata write passes rule 1's `maySetMetadata`
    /// check (fail-open, JMAP-bghk).
    ///
    /// # Panics
    ///
    /// Panics if `data_type` is not `"Chat"`, `"Message"` or `"Space"`,
    /// or if `info.supports_private` is true: this backend has no
    /// per-user state to own `privateMetadata`
    /// (-05 §2).
    #[must_use]
    pub fn with_metadata_info(self, data_type: &str, info: DataTypeMetadataInfo) -> Self {
        let type_name = metadata_type_name(data_type).unwrap_or_else(|| {
            panic!(
                "MemoryBackend supports metadata only on Chat, Message and Space, not {data_type:?}"
            )
        });
        assert!(
            !info.supports_private,
            "MemoryBackend does not support privateMetadata (supportsPrivate must be false)"
        );
        self.inner
            .lock_unscoped()
            .metadata_info
            .insert(type_name, info);
        self
    }

    /// Advertise JMAP Search (`urn:ietf:params:jmap:search`, crate-jmap
    /// docs/specs/jmap-search.md) with `capability` for every account:
    /// [`ChatSettings::search_capability`] returns it.
    ///
    /// When `capability` lists `"Message"` in `dataTypes`, `Message/query`
    /// evaluates `where` over the account's Messages in Chats the owner
    /// may view, each as its stored representation without `editHistory`
    /// unless edit history is retained (as `Message/get` returns it), and
    /// `$text` as a case-insensitive substring of `body`
    /// (`i;unicode-casemap`). Advertising the capability in the session is
    /// the server's job.
    ///
    /// ponytail: the computed `replyCount` and `unreadReplyCount`, which
    /// `Message/get` fills in, are not stored, so a pointer to them is
    /// missing. Upgrade path: compute them into the candidate.
    #[must_use]
    pub fn with_search_capability(self, capability: jmap_search::SearchCapability) -> Self {
        self.inner.lock_unscoped().search = Some(capability);
        self
    }

    /// Support `roles` as `ChatMember` roles in every group Chat, beyond
    /// `"admin"` and `"member"`, which are always supported
    /// ([`ChatSettings::supports_member_role`]). `Chat/set` refuses any
    /// other role with `invalidProperties`.
    #[must_use]
    pub fn with_member_roles(
        self,
        roles: impl IntoIterator<Item = jmap_chat_types::ChatMemberRole>,
    ) -> Self {
        self.inner.lock_unscoped().member_roles.extend(roles);
        self
    }

    /// Advertise end-to-end identity and trust
    /// (`urn:ietf:params:jmap:chat:trust`, draft-atwood-jmap-chat-00 §The
    /// urn:ietf:params:jmap:chat:trust Capability) with `capability` for
    /// every account: [`ChatSettings::trust_capability`] returns it.
    ///
    /// Without it the handlers omit the identity and trust properties of
    /// `ChatContact` and `Message` and refuse the `ChatContact/set` patches
    /// that set them; with it they do so only for a request whose `using`
    /// lacks the capability. Advertising the capability in the Session is
    /// the server's job.
    #[must_use]
    pub fn with_trust_capability(self, capability: jmap_chat_types::ChatTrustCapability) -> Self {
        self.inner.lock_unscoped().trust = Some(capability);
        self
    }

    /// Set the permissions of the implicit `@everyone` role, which every
    /// member of every Space holds (draft-atwood-jmap-chat-00 §Space
    /// Permission Resolution step 1). The draft does not say where they
    /// are stored; this backend keeps one set for every Space without its
    /// own set from [`set_space_everyone_permissions`](Self::set_space_everyone_permissions).
    pub fn set_everyone_permissions(&self, permissions: HashSet<ChatPermission>) {
        self.inner.lock_unscoped().everyone_permissions = permissions;
    }

    /// Set the permissions of the implicit `@everyone` role in Space
    /// `space_id` only, replacing the [`set_everyone_permissions`](Self::set_everyone_permissions)
    /// set there.
    pub fn set_space_everyone_permissions(
        &self,
        space_id: &Id,
        permissions: HashSet<ChatPermission>,
    ) {
        self.inner
            .lock_unscoped()
            .space_everyone_permissions
            .insert(space_id.to_string(), permissions);
    }

    /// Test-only entry point that registers an account as known even
    /// if it has no objects yet. Production callers must not use this
    /// method; the API stability disclaimer on the `memory` feature
    /// applies doubly here.
    ///
    /// The name is retained (not renamed to `register_account_for_test`)
    /// for backward compatibility with the workspace's existing
    /// integration test suite, which calls this method through the
    /// public API surface. `#[doc(hidden)]` removes it from `cargo doc`
    /// output so downstream consumers do not see it as a documented
    /// part of the surface.
    #[doc(hidden)]
    pub fn register_account(&self, account_id: &Id) {
        debug_assert!(
            !account_id.as_ref().is_empty(),
            "register_account: account_id must not be the empty string \
             (RFC 8620 §1.2, bd:JMAP-dx0s)"
        );
        let mut inner = self.inner.lock_unscoped();
        inner.known_accounts.insert(account_id.as_ref().to_owned());
    }

    /// Register `account_id` as known and return `self`, for
    /// builder-style fixture setup. Until then the account is unknown
    /// (`accountNotFound`, RFC 8620 §3.6.2).
    ///
    /// # Panics
    ///
    /// In debug builds, if `account_id` is the empty string (RFC 8620
    /// §1.2, bd:JMAP-dx0s).
    #[must_use]
    pub fn with_account(self, account_id: &Id) -> Self {
        self.register_account(account_id);
        self
    }

    /// Seed a pre-existing object into the store without bumping the
    /// state counter or recording a change-log entry. Test-fixture setup
    /// only (to store an object as a logged create, use
    /// [`insert_object`](Self::insert_object)); registers `account_id` as known. Mirrors
    /// `jmap_mail_server::memory::MemoryBackend::seed_object`.
    ///
    /// `type_name` is the `TYPE_NAME` of a type this backend stores:
    /// `"Chat"`, `"Message"`, `"Space"`, `"ChatContact"`, `"ReadPosition"`, `"CustomEmoji"`, `"SpaceInvite"`, `"SpaceBan"`, `"ChatBan"`, `"PresenceStatus"`.
    ///
    /// # Panics
    ///
    /// If `type_name` is not one of the names above, or `value` is not a
    /// JSON object whose `id` string equals `id`.
    pub fn seed_object(
        &self,
        account_id: &Id,
        type_name: &'static str,
        id: &Id,
        value: serde_json::Value,
    ) {
        const KNOWN_TYPES: &[&str] = &[
            jmap_chat_types::Chat::TYPE_NAME,
            jmap_chat_types::Message::TYPE_NAME,
            jmap_chat_types::Space::TYPE_NAME,
            jmap_chat_types::ChatContact::TYPE_NAME,
            jmap_chat_types::ReadPosition::TYPE_NAME,
            jmap_chat_types::CustomEmoji::TYPE_NAME,
            jmap_chat_types::SpaceInvite::TYPE_NAME,
            jmap_chat_types::SpaceBan::TYPE_NAME,
            jmap_chat_types::ChatBan::TYPE_NAME,
            jmap_chat_types::PresenceStatus::TYPE_NAME,
        ];
        assert!(
            KNOWN_TYPES.contains(&type_name),
            "seed_object: type_name {type_name:?} is not one of the known \
             TYPE_NAME values {KNOWN_TYPES:?}"
        );
        let obj = value.as_object().unwrap_or_else(|| {
            panic!("seed_object: value must be a JSON object with an `id` field, got {value:?}")
        });
        let value_id = obj
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| {
                panic!(
                    "seed_object: value must contain an `id` string field; got value = {value:?}"
                )
            });
        assert_eq!(
            value_id,
            id.as_ref(),
            "seed_object: value's `id` field {value_id:?} does not match the \
             `id` argument {id:?}"
        );
        let account = account_id.as_ref();
        let mut inner = self.inner.lock_unscoped();

        // Seeding is fixture setup: it registers the account (explicitly,
        // since `objects_mut` no longer does, bd:JMAP-ayoz.36).
        inner.known_accounts.insert(account.to_owned());
        inner
            .objects_mut(type_name, account)
            .insert(id.clone(), value);
    }

    // -------------------------------------------------------------------
    // Test-only helpers
    //
    // All methods in this section are `#[doc(hidden)]` and carry the
    // "Production callers must not use this method; the API stability
    // disclaimer on the `memory` feature applies doubly here" banner.
    // The canonical-template pattern across the workspace's reference
    // backends is `#[doc(hidden)] + descriptive name + banner` rather
    // than a `_for_test` rename. Several existing methods here carry a
    // `_for_test` suffix as a name-stability concession; new helpers
    // SHOULD prefer descriptive names without the suffix per the
    // canonical mail-server pattern (bd:JMAP-x2gd.49).
    // -------------------------------------------------------------------

    /// Test-only: flip the [`ChatSettings::retains_edit_history`] flag.
    ///
    /// Pass `true` to make `Message/get` return `editHistory` on
    /// fetched messages, or `false` to omit it. The default is
    /// `false`, matching the trait default (the reference backend
    /// does not retain edit history out of the box). Production
    /// callers must not use this method; the API stability disclaimer
    /// on the `memory` feature applies doubly here.
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn set_retains_edit_history_for_test(&self, retain: bool) {
        let mut inner = self.inner.lock_unscoped();
        inner.retains_edit_history = retain;
    }

    /// Test-only: flip the [`ChatSettings::maintains_unread_count`] flag.
    ///
    /// Pass `true` to make the handlers leave `Chat.unreadCount` to the
    /// backend. The reference backend never updates the stored value,
    /// so with `true` it stays as seeded. The default is `false`,
    /// matching the trait default. Production callers must not use this
    /// method; the API stability disclaimer on the `memory` feature
    /// applies doubly here.
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn set_maintains_unread_count_for_test(&self, value: bool) {
        let mut inner = self.inner.lock_unscoped();
        inner.maintains_unread_count = value;
    }

    /// Test-only: flip the [`ChatSpaces::protect_last_admin`] flag.
    ///
    /// Pass `true` to enable last-admin protection on Space patches,
    /// or `false` to disable. The default is `false`, opposite
    /// the trait default of `true` — this is intentional: production
    /// deployments inherit the trait default; the reference backend
    /// opts out so existing demo tests don't have to seed admin
    /// memberships. Production callers must not use this method; the
    /// API stability disclaimer on the `memory` feature applies
    /// doubly here.
    ///
    /// See `bd:JMAP-g7wu.2.4.3` for the design rationale (last-admin
    /// protection replacing the dropped `Space.ownerId` design).
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn set_protect_last_admin_for_test(&self, value: bool) {
        let mut inner = self.inner.lock_unscoped();
        inner.protect_last_admin = value;
    }

    /// Queue `event` in the store, so an atomic rollback drops it with the
    /// change that caused it; waits like any backend write.
    async fn record_lifecycle_event(&self, event: LifecycleEvent) {
        let mut inner = self.inner.lock().await;
        let limit = inner.event_limit;
        Inner::push_capped(&mut inner.lifecycle_events, event, limit);
    }

    /// Mint a fresh object id, as [`ChatStore::create_object`] does.
    ///
    /// For a wrapping backend that must act on the complete object before
    /// it is stored (for example, to commit it elsewhere first): mint the
    /// id, build the object, act, then store it with
    /// [`insert_object`](Self::insert_object) or
    /// [`insert_message`](Self::insert_message).
    pub fn mint_id(&self) -> Id {
        self.inner.lock_unscoped().mint_id()
    }

    /// Store `object` under its own `id` in `account_id` as a create: the
    /// state advances and the change log records the id as created, as for
    /// [`ChatStore::create_object`], with the same per-type uniqueness
    /// checks. The id may be one the caller chose (such as a hash-derived
    /// `ChatContact` id) or one from [`mint_id`](Self::mint_id).
    ///
    /// # Errors
    ///
    /// - `alreadyExists` naming the stored object when the id is taken, or
    ///   when a per-type uniqueness contract (`ChatContact` `identity`,
    ///   `CustomEmoji` `name`) is violated.
    /// - [`BackendSetError::Other`] when `account_id` is not registered, or
    ///   when `object` does not serialize to a JSON object with a
    ///   non-empty `id` string.
    pub async fn insert_object<O: SetObject + Send + Sync>(
        &self,
        account_id: &Id,
        object: O,
    ) -> Result<O, BackendSetError<MemoryError>> {
        let val = serde_json::to_value(&object)
            .map_err(|e| BackendSetError::Other(MemoryError::serde("serialize", &e)))?;
        let id = object_id_of(&val)?;
        let mut inner = self.inner.lock().await;
        reject_taken_id(&inner, O::TYPE_NAME, account_id, &id)?;
        let defer = self.inner.deferring();
        insert_created(&mut inner, O::TYPE_NAME, account_id, &id, val, defer)?;
        Ok(object)
    }

    /// [`insert_object`](Self::insert_object) for an owner-composed
    /// Message, also recording its
    /// [`OutboundEvent::NewMessage`](crate::OutboundEvent::NewMessage) in
    /// the same write, as [`ChatStore::create_message`] does.
    ///
    /// # Errors
    ///
    /// As [`insert_object`](Self::insert_object).
    pub async fn insert_message(
        &self,
        account_id: &Id,
        message: jmap_chat_types::Message,
    ) -> Result<jmap_chat_types::Message, BackendSetError<MemoryError>> {
        let val = serde_json::to_value(&message)
            .map_err(|e| BackendSetError::Other(MemoryError::serde("serialize", &e)))?;
        let id = object_id_of(&val)?;
        let mut inner = self.inner.lock().await;
        reject_taken_id(&inner, "Message", account_id, &id)?;
        let defer = self.inner.deferring();
        insert_created(&mut inner, "Message", account_id, &id, val, defer)?;
        let limit = inner.event_limit;
        Inner::push_capped(
            &mut inner.outbound_events,
            crate::OutboundEvent::NewMessage {
                chat_id: message.chat_id.clone(),
                message_id: message.id.clone(),
                sender_msg_id: message.sender_msg_id.clone(),
            },
            limit,
        );
        Ok(message)
    }

    /// Keep at most `limit` change-log entries (at least one) per data
    /// type and account, dropping the oldest. A `Foo/changes` from a state older than the
    /// oldest kept entry then fails with `cannotCalculateChanges` (RFC 8620
    /// §5.2), and the client resyncs. Without a limit the log grows with
    /// every change, which suits tests but not a long-running embedder.
    #[must_use]
    pub fn with_change_log_limit(self, limit: usize) -> Self {
        self.inner.lock_unscoped().change_log_limit = Some(limit);
        self
    }

    /// Keep at most `limit` of the recorded lifecycle events and of the
    /// recorded outbound events (each list separately), dropping the
    /// oldest. `0` records none. Without a limit both lists grow until
    /// drained with [`drain_lifecycle_events`](Self::drain_lifecycle_events)
    /// and [`drain_outbound_events`](Self::drain_outbound_events).
    #[must_use]
    pub fn with_event_limit(self, limit: usize) -> Self {
        self.inner.lock_unscoped().event_limit = Some(limit);
        self
    }

    /// Drain the lifecycle callbacks recorded so far
    /// ([`ChatEvents::on_chat_destroyed`],
    /// [`ChatEvents::on_space_destroyed`],
    /// [`ChatEvents::on_space_ban_created`]), oldest first.
    pub fn drain_lifecycle_events(&self) -> Vec<LifecycleEvent> {
        std::mem::take(&mut self.inner.lock_unscoped().lifecycle_events)
    }

    /// Drain the [`ChatEvents::on_outbound_event`] events recorded so
    /// far, oldest first.
    pub fn drain_outbound_events(&self) -> Vec<crate::OutboundEvent> {
        std::mem::take(&mut self.inner.lock_unscoped().outbound_events)
    }

    /// Test-only: drain the lifecycle callbacks received so far
    /// ([`ChatEvents::on_chat_destroyed`],
    /// [`ChatEvents::on_space_destroyed`],
    /// [`ChatEvents::on_space_ban_created`]), oldest first.
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn take_lifecycle_events_for_test(&self) -> Vec<LifecycleEvent> {
        std::mem::take(&mut self.inner.lock_unscoped().lifecycle_events)
    }

    /// Test-only: drain the [`ChatEvents::on_outbound_event`] events
    /// received so far, oldest first.
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn take_outbound_events_for_test(&self) -> Vec<crate::OutboundEvent> {
        std::mem::take(&mut self.inner.lock_unscoped().outbound_events)
    }

    /// Test-only: set the list returned by
    /// [`ChatSpaces::space_extension_properties`], standing in for a
    /// Space extension that owns those properties. Production callers
    /// must not use this method; the API stability disclaimer on the
    /// `memory` feature applies doubly here.
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn set_space_extension_properties_for_test(&self, keys: &'static [&'static str]) {
        let mut inner = self.inner.lock_unscoped();
        inner.space_extension_properties = keys;
    }

    /// Test-only: set the owner's identity for `account_id`, as returned
    /// by [`ChatSettings::owner_user_id`] (the `ownerUserId` Session
    /// field). Unset accounts return `None`. Production callers must not
    /// use this method; the API stability disclaimer on the `memory`
    /// feature applies doubly here.
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn set_owner_user_id_for_test(&self, account_id: &Id, owner_user_id: &str) {
        let mut inner = self.inner.lock_unscoped();
        inner
            .owner_user_ids
            .insert(account_id.as_ref().to_owned(), owner_user_id.to_owned());
    }

    /// Test-only: set whether `account_id` advertises
    /// `urn:ietf:params:jmap:chat:push`, and with which capability object.
    ///
    /// `Some(cap)` advertises it; `None` withdraws it. Push subscription
    /// create and update validate `chatPush` against these capabilities,
    /// and list strips entries for accounts without one
    /// (draft-atwood-jmap-chat-push-00 §PushSubscription Extension). No
    /// account advertises it by default. Production callers must not use
    /// this method; the API stability disclaimer on the `memory` feature
    /// applies doubly here.
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn set_chat_push_capability_for_test(
        &self,
        account_id: &Id,
        cap: Option<ChatPushCapability>,
    ) {
        let mut inner = self.inner.lock_unscoped();
        match cap {
            Some(cap) => inner.chat_push_caps.insert(account_id.clone(), cap),
            None => inner.chat_push_caps.remove(account_id),
        };
    }

    /// Test-only: override the [`ChatLimits`] returned by
    /// [`ChatSettings::limits`].
    ///
    /// Pass `Some(limits)` to install a custom cap structure, or `None`
    /// to revert to [`ChatLimits::default`]. Used by count-limit
    /// enforcement integration tests (bd:JMAP-g7wu.2.4.8) that need
    /// tight caps to exercise the `overQuota` path without seeding
    /// hundreds of objects. Production callers must not use this
    /// method; the API stability disclaimer on the `memory` feature
    /// applies doubly here.
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn set_limits_for_test(&self, limits: Option<ChatLimits>) {
        let mut inner = self.inner.lock_unscoped();
        inner.limits_override = limits;
    }

    /// Test-only: record the stored blob behind `blob_id` in `account_id`
    /// for [`ChatResolvers::attachment_blob`], or forget it with `None`.
    ///
    /// ponytail: the reference backend has no blob store, so it holds only
    /// the size and digest; an unregistered `blobId` is reported as
    /// unchecked (`Ok(Ok(None))`).
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn set_attachment_blob_for_test(
        &self,
        account_id: &str,
        blob_id: &str,
        blob: Option<AttachmentBlob>,
    ) {
        let mut inner = self.inner.lock_unscoped();
        let key = (account_id.to_owned(), Id::from(blob_id));
        match blob {
            Some(b) => inner.attachment_blobs.insert(key, b),
            None => inner.attachment_blobs.remove(&key),
        };
    }

    /// Test-only: directly inject a JSON-shaped object into the backend
    /// store, bypassing the normal `create_object` validation/serde
    /// round-trip and skipping change-log emission.
    ///
    /// This exists for integration tests that need to seed objects for
    /// types whose `Chat/set` create path is not yet implemented (e.g.
    /// channels — bd:JMAP-g7wu.2.4.4). Production callers must not use
    /// this method; the API stability disclaimer on the `memory`
    /// feature applies doubly here.
    #[doc(hidden)]
    #[cfg(feature = "test-helpers")]
    pub fn insert_object_for_test(
        &self,
        type_name: &'static str,
        account_id: &str,
        id: &str,
        value: serde_json::Value,
    ) {
        let mut inner = self.inner.lock_unscoped();
        // Fixture setup registers the account, as `seed_object` does;
        // `objects_mut` no longer does (bd:JMAP-ayoz.36).
        inner.known_accounts.insert(account_id.to_owned());
        inner
            .objects_mut(type_name, account_id)
            .insert(Id::from(id), value);
    }

    /// Test-only: return the first Category id stored on the given Space.
    /// Used by Space/set Category tests that need to refer back to a
    /// server-assigned category id. Production callers must not use
    /// this method; the API stability disclaimer on the `memory`
    /// feature applies doubly here.
    ///
    /// Panics if the Space has no categories or does not exist.
    #[doc(hidden)]
    pub fn first_category_id(&self, space_id: &Id) -> Id {
        let inner = self.inner.lock_unscoped();
        // Walk every account looking for this space id. Integration
        // tests use a single account "a1" so the iteration is trivial.
        for map in inner
            .objects
            .get("Space")
            .into_iter()
            .flat_map(HashMap::values)
        {
            if let Some(space) = map.get(space_id) {
                let cats = space
                    .get("categories")
                    .and_then(|v| v.as_array())
                    .expect("Space.categories must be an array");
                let id = cats
                    .first()
                    .and_then(|c| c.get("id"))
                    .and_then(|id| id.as_str())
                    .expect("Space has at least one category");
                return Id::from(id);
            }
        }
        panic!("Space {space_id} not found");
    }

    /// Test-only: return a snapshot of the named Chat's JSON value.
    /// Used to assert cross-reference fields like `categoryId` after
    /// Space/set Category mutations have cascaded. Production callers
    /// must not use this method; the API stability disclaimer on the
    /// `memory` feature applies doubly here.
    ///
    /// Panics if the Chat does not exist.
    #[doc(hidden)]
    pub fn peek_chat(&self, chat_id: &Id) -> serde_json::Value {
        let inner = self.inner.lock_unscoped();
        for map in inner
            .objects
            .get("Chat")
            .into_iter()
            .flat_map(HashMap::values)
        {
            if let Some(chat) = map.get(chat_id) {
                return chat.clone();
            }
        }
        panic!("Chat {chat_id} not found");
    }
}

/// Opaque storage-layer error returned by [`MemoryBackend`] operations.
///
/// Carries a human-readable description of the underlying failure
/// (serialization round-trip miss, account-not-registered race, etc.).
/// The description is intended for test failure messages and
/// diagnostic logging; it is not a stable wire-format identifier.
///
/// # Forward compatibility
///
/// This type is `#[non_exhaustive]` and uses a named-field shape so
/// future revisions can add structured context (error kind, source
/// reference, account id, etc.) without a breaking change. Outside-
/// crate construction goes through [`MemoryError::new`]; outside-crate
/// reads go through [`MemoryError::description`].
///
/// Mirrors the canonical jmap-mail-server `MemoryError` shape.
#[non_exhaustive]
#[derive(Debug)]
pub struct MemoryError {
    description: String,
}

impl MemoryError {
    /// Construct a [`MemoryError`] from a human-readable description.
    pub fn new(description: impl Into<String>) -> Self {
        Self {
            description: description.into(),
        }
    }

    /// Human-readable description of the underlying failure.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Construct a [`MemoryError`] for a `serde_json` failure during
    /// `context` (the operation that failed).
    ///
    /// Only the error's [`serde_json::error::Category`] is kept. A serde
    /// data error quotes the offending value (`invalid type: string
    /// "alice@example.com", expected u64`), and the `JmapAccounts::Error`
    /// contract forbids PII and blob content in `Display` output
    /// (bd:JMAP-510h.37).
    pub(crate) fn serde(context: impl std::fmt::Display, e: &serde_json::Error) -> Self {
        Self::new(format!("{context}: serde_json {:?} error", e.classify()))
    }
}

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MemoryBackend error: {}", self.description)
    }
}

impl std::error::Error for MemoryError {}

impl<C: MemoryCaller> JmapAccounts for MemoryBackend<C> {
    type Error = MemoryError;
    type CallerCtx = C;

    /// [`MemoryCaller::principal`].
    fn principal_id(caller: &C) -> Option<&Id> {
        caller.principal()
    }

    /// The info set by [`MemoryBackend::with_metadata_info`], the same for
    /// every account.
    fn metadata_info<O: JmapObject>(
        &self,
        _caller: &C,
        _account_id: &Id,
    ) -> Option<DataTypeMetadataInfo> {
        self.inner
            .lock_unscoped()
            .metadata_info
            .get(O::TYPE_NAME)
            .cloned()
    }

    async fn account_exists(&self, _caller: &C, account_id: &Id) -> Result<bool, Self::Error> {
        let inner = self.inner.lock().await;
        Ok(inner.known_accounts.contains(account_id.as_ref()))
    }
}

impl<C: MemoryCaller> JmapReads for MemoryBackend<C> {
    async fn get_objects<O: GetObject + Send + Sync>(
        &self,
        _caller: &C,
        account_id: &Id,
        ids: Option<&[Id]>,
        _properties: Option<&[String]>,
    ) -> Result<(Vec<O>, Vec<Id>), Self::Error> {
        let inner = self.inner.lock().await;
        let map = inner.objects_ref(O::TYPE_NAME, account_id.as_ref());

        match ids {
            None => {
                // Return all objects.
                let mut list = Vec::new();
                if let Some(m) = map {
                    for val in m.values() {
                        match O::deserialize(val) {
                            Ok(obj) => list.push(obj),
                            Err(e) => {
                                return Err(MemoryError::serde(
                                    format_args!("deserialize {}", O::TYPE_NAME),
                                    &e,
                                ));
                            }
                        }
                    }
                }
                Ok((list, vec![]))
            }
            Some(id_slice) => {
                let mut found = Vec::new();
                let mut not_found = Vec::new();
                for id in id_slice {
                    match map.and_then(|m| m.get(id)) {
                        Some(val) => match O::deserialize(val) {
                            Ok(obj) => found.push(obj),
                            Err(e) => {
                                return Err(MemoryError::serde(
                                    format_args!("deserialize {}", O::TYPE_NAME),
                                    &e,
                                ));
                            }
                        },
                        None => not_found.push(id.clone()),
                    }
                }
                Ok((found, not_found))
            }
        }
    }

    async fn get_state<O: JmapObject + Send + Sync>(
        &self,
        _caller: &C,
        account_id: &Id,
    ) -> Result<State, Self::Error> {
        let inner = self.inner.lock().await;
        let n = inner.current_state(O::TYPE_NAME, account_id.as_ref());
        Ok(State::from(n.to_string()))
    }

    async fn get_changes<O: JmapObject + Send + Sync>(
        &self,
        _caller: &C,
        account_id: &Id,
        params: jmap_server::ChangesParams<'_>,
    ) -> Result<ChangesResult, BackendChangesError<Self::Error>> {
        let since_state = params.since_state;
        let max_changes = params.max_changes;
        // draft-ietf-jmap-metadata-05 §3: jmap_server::handle_changes has
        // already folded a `using` without the capability into this flag.
        let mode = if params.ignore_metadata_only_changes {
            MetadataOnlyChanges::Ignore
        } else {
            MetadataOnlyChanges::Report
        };
        let inner = self.inner.lock().await;

        let since_n: u64 = since_state
            .as_ref()
            .parse()
            .map_err(|_| BackendChangesError::CannotCalculate)?;
        // RFC 8620 §5.2 cannotCalculateChanges: the entries after
        // `since_n` were dropped by the change-log limit.
        if inner
            .change_log_floor
            .get(O::TYPE_NAME)
            .and_then(|m| m.get(account_id.as_ref()))
            .is_some_and(|&floor| since_n < floor)
        {
            return Err(BackendChangesError::CannotCalculate);
        }

        let log = inner
            .change_log
            .get(O::TYPE_NAME)
            .and_then(|m| m.get(account_id.as_ref()))
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        // Collect entries with new_state > since_n.
        let mut relevant: Vec<&ChangeEntry> =
            log.iter().filter(|e| e.new_state > since_n).collect();

        let current_state = inner.current_state(O::TYPE_NAME, account_id.as_ref());

        // RFC 8620 §5.2: over maxChanges "the server SHOULD generate an
        // update to take the client to an intermediate state", and only
        // when "unable to calculate an intermediate state" return
        // cannotCalculateChanges. Whole entries are taken, oldest first,
        // while their ids fit; an entry's ids bound what it adds after the
        // dedup below. A metadata-only update under Ignore adds none: -05
        // §3.3 "Excluded ids do not count toward maxChanges". The first
        // entry alone over the limit has no intermediate state.
        let mut has_more = false;
        if let Some(max) = max_changes {
            let mut ids = 0u64;
            if let Some(cut) = relevant.iter().position(|e| {
                if !(mode == MetadataOnlyChanges::Ignore && e.is_metadata_only_update()) {
                    ids +=
                        (e.created.len() + e.updated.len() + e.destroyed.len() + e.restored.len())
                            as u64;
                }
                ids > max
            }) {
                if cut == 0 {
                    return Err(BackendChangesError::TooManyChanges { limit: max });
                }
                relevant.truncate(cut);
                has_more = true;
            }
        }
        let new_state = match relevant.last() {
            Some(e) if has_more => e.new_state,
            _ => current_state,
        };

        let (created, updated, destroyed, window_props) =
            window_changes(&relevant, O::TYPE_NAME, mode);

        // -05 §3.3 `updatedProperties`; no chat type has the RFC 8621
        // §2.2 count properties that only Mailbox/changes may list.
        let updated_properties = window_props.updated_properties(&updated, mode, &[]);
        Ok(ChangesResult::new(
            created,
            updated,
            destroyed,
            has_more,
            State::from(new_state.to_string()),
        )
        .with_updated_properties(updated_properties))
    }

    async fn query_objects<O: QueryObject + Send + Sync>(
        &self,
        _caller: &C,
        account_id: &Id,
        params: QueryParams<'_, O>,
    ) -> Result<QueryResult, BackendQueryError<Self::Error>> {
        let QueryParams {
            filter,
            sort,
            limit,
            position,
            anchor,
            anchor_offset,
            ..
        } = params;
        let inner = self.inner.lock().await;

        // Serialize the generic filter to a serde_json::Value so we can
        // inspect it for type-specific filter keys; O is generic here, so
        // the typed `jmap_chat_types` filter-condition fields are not nameable.
        let filter_val: Option<serde_json::Value> =
            filter.and_then(|f| serde_json::to_value(f).ok());
        let sort_val: Option<serde_json::Value> = sort.and_then(|s| serde_json::to_value(s).ok());
        if let Some(fv) = &filter_val {
            check_metadata_filter(fv, inner.metadata_info.get(O::TYPE_NAME))?;
            check_where(fv, O::TYPE_NAME, inner.search.as_ref())?;
        }

        let mut ids: Vec<Id> = inner
            .objects_ref(O::TYPE_NAME, account_id.as_ref())
            .map(|m| {
                let mut keys: Vec<Id> = m.keys().cloned().collect();

                // RFC 8620 §5.5 `filter`, applied in-process; production
                // backends would push it into a database query.
                if let Some(ref fv) = filter_val {
                    keys.retain(|id| filter_matches(&inner, O::TYPE_NAME, &m[id], fv, account_id));
                }

                if O::TYPE_NAME == "Message" {
                    // draft-atwood-jmap-chat-00 §Message/query (jmap-chat-spec
                    // 77c3474 L1301): "messages in channels the caller cannot
                    // view SHOULD be omitted"; done here by choice.
                    keys.retain(|id| message_listed(&inner, m.get(id), account_id));
                }

                // draft-atwood-jmap-chat-00 §Space/query: "When the request
                // includes an `isPublic: true` filter condition, the server
                // MUST include in the result `ids` array the identifiers of
                // Spaces for which the caller is not a member but which have
                // both `isPublic: true` and `isPubliclyPreviewable: true`."
                // Any other non-member Space is left out, as Space/get treats
                // a non-previewable one as not found. The condition may sit
                // inside a FilterOperator; the filter has already been
                // applied, so a revealed Space also matches all of it.
                if O::TYPE_NAME == "Space" {
                    let want_public = filter_val.as_ref().is_some_and(has_is_public_true);
                    keys.retain(|id| space_listed(&m[id], account_id, want_public));
                }

                keys.sort_by(|a, b| a.as_ref().cmp(b.as_ref()));
                // RFC 8620 §5.5 `sort`; the stable sort keeps id order
                // for ties.
                if let Some(comparators) = sort_val.as_ref().and_then(|v| v.as_array()) {
                    keys.sort_by(|a, b| compare_by_sort(&m[a], &m[b], comparators));
                }
                keys
            })
            .unwrap_or_default();

        let total = ids.len() as u64;
        let query_state = State::from(
            inner
                .current_state(O::TYPE_NAME, account_id.as_ref())
                .to_string(),
        );

        // RFC 8620 §5.5 position / anchor / anchorOffset.
        let start = resolve_query_start(&ids, position, anchor, anchor_offset)
            .map_err(BackendQueryError::Method)?;

        ids = ids[start..]
            .iter()
            .take(limit_or_max(limit))
            .cloned()
            .collect();

        Ok(QueryResult::new(
            ids,
            start as u64,
            Some(total),
            query_state,
            true,
        ))
    }

    /// Returns the changes to a `/query` result set since `since_query_state`.
    ///
    /// RFC 8620 §5.6: `/queryChanges` reports changes to the results of
    /// the same query, so `filter` and `sort` are applied by re-running
    /// [`Self::query_objects`], which also hides Messages in Chats the
    /// caller cannot view and Spaces the caller may not see: an id that
    /// `/query` omits is never announced in `added`. `removed` holds the
    /// destroyed ids and the updated ids that no longer match. Mirrors the
    /// canonical `jmap-mail-server` `MemoryBackend::query_changes`.
    ///
    /// ponytail: only the queried type's change log is read, so a Message
    /// hidden or revealed by a Chat membership change (no Message change)
    /// is not reported; a backend that needs this logs such Messages as
    /// updated.
    async fn query_changes<O: QueryObject + Send + Sync>(
        &self,
        caller: &C,
        account_id: &Id,
        params: QueryChangesParams<'_, O>,
    ) -> Result<QueryChangesResult, BackendChangesError<Self::Error>> {
        let QueryChangesParams {
            since_query_state,
            filter,
            sort,
            max_changes,
            ..
        } = params;
        let changes = self
            .get_changes::<O>(
                caller,
                account_id,
                jmap_server::ChangesParams::new(since_query_state).max_changes(max_changes),
            )
            .await?;

        // The current result of the same query, unpaginated: `added`
        // indices are positions in it (RFC 8620 §5.6).
        let current = self
            .query_objects::<O>(
                caller,
                account_id,
                QueryParams::new().filter(filter).sort(sort),
            )
            .await
            .map_err(|e| match e {
                BackendQueryError::Other(e) => BackendChangesError::Other(e),
                // Changes to a query the server cannot run cannot be
                // calculated; the client's follow-up /query receives the
                // method error itself.
                _ => BackendChangesError::CannotCalculate,
            })?;
        let created_set: HashSet<&Id> = changes.created.iter().collect();
        let updated_set: HashSet<&Id> = changes.updated.iter().collect();

        // Every destroyed or updated id: an update may touch a filter or
        // sort property, so RFC 8620 §5.6 requires the id in `removed` and,
        // if it still matches, reinserted via `added`.
        let mut removed: Vec<Id> = changes
            .destroyed
            .iter()
            .chain(changes.updated.iter())
            .cloned()
            .collect();
        removed.sort_by(|a, b| a.as_ref().cmp(b.as_ref()));
        removed.dedup();

        // Created or updated ids that match the query now.
        let added: Vec<AddedItem> = current
            .ids
            .iter()
            .enumerate()
            .filter(|(_, id)| created_set.contains(id) || updated_set.contains(id))
            .map(|(pos, id)| AddedItem::new(id.clone(), pos as u64))
            .collect();

        Ok(QueryChangesResult::new(
            since_query_state.clone(),
            changes.new_state,
            current.total,
            removed,
            added,
        ))
    }
}

impl<C: MemoryCaller> ChatStore for MemoryBackend<C> {
    async fn create_object<O, F>(
        &self,
        _caller: &C,
        account_id: &Id,
        _create_id: &str,
        build: F,
    ) -> Result<(Id, O), BackendSetError<Self::Error>>
    where
        O: SetObject + Send + Sync,
        F: FnOnce(&Id) -> O + Send,
    {
        let server_id = self.inner.lock().await.mint_id();
        let stored_obj = build(&server_id);
        let val = serde_json::to_value(&stored_obj)
            .map_err(|e| BackendSetError::Other(MemoryError::serde("serialize", &e)))?;

        let mut inner = self.inner.lock().await;
        let defer = self.inner.deferring();
        insert_created(&mut inner, O::TYPE_NAME, account_id, &server_id, val, defer)?;
        Ok((server_id, stored_obj))
    }

    /// Mints the id, builds and stores the Message, records the state
    /// change and pushes the `NewMessage` event under one lock
    /// acquisition, so no other caller observes the Message without its
    /// event or the event without its Message.
    async fn create_message<F>(
        &self,
        _caller: &C,
        account_id: &Id,
        _create_id: &str,
        build: F,
    ) -> Result<(Id, jmap_chat_types::Message), BackendSetError<Self::Error>>
    where
        F: FnOnce(&Id) -> jmap_chat_types::Message + Send,
    {
        let mut inner = self.inner.lock().await;
        let server_id = inner.mint_id();
        let message = build(&server_id);
        let val = serde_json::to_value(&message)
            .map_err(|e| BackendSetError::Other(MemoryError::serde("serialize", &e)))?;
        let defer = self.inner.deferring();
        insert_created(&mut inner, "Message", account_id, &server_id, val, defer)?;
        let limit = inner.event_limit;
        Inner::push_capped(
            &mut inner.outbound_events,
            crate::OutboundEvent::NewMessage {
                chat_id: message.chat_id.clone(),
                message_id: message.id.clone(),
                sender_msg_id: message.sender_msg_id.clone(),
            },
            limit,
        );
        Ok((server_id, message))
    }

    async fn update_object<O: SetObject + Send + Sync>(
        &self,
        _caller: &C,
        account_id: &Id,
        id: &Id,
        patch: O::Patch,
    ) -> Result<Option<O>, BackendSetError<Self::Error>> {
        let mut inner = self.inner.lock().await;
        inner.require_account_for_target(account_id.as_ref())?;
        // `ChatContact` verification contract on `update_object`: the
        // echo checks run under this lock, against the stored record, and
        // only for a verification; any other write is stored as given.
        let mut patch = patch;
        let verification = if O::TYPE_NAME == "ChatContact"
            && let Some(stored) = inner
                .objects_ref(O::TYPE_NAME, account_id.as_ref())
                .and_then(|m| m.get(id))
            && let Ok(serde_json::Value::Object(mut map)) = serde_json::to_value(&patch)
            && is_contact_verification(&map)
        {
            let v = check_contact_verification(stored, &mut map)?;
            patch = serde_json::from_value(serde_json::Value::Object(map))
                .map_err(|e| BackendSetError::Other(MemoryError::serde("rebuild patch", &e)))?;
            Some(v)
        } else {
            None
        };
        let (mut current, mut changed) =
            patched_copy::<O>(&mut inner, account_id.as_ref(), id, &patch)?;
        let trust_changed = verification
            .as_ref()
            .is_some_and(|v| apply_contact_verification(&mut current, v));
        if trust_changed {
            changed.insert("trust".to_owned());
            changed.insert("devices".to_owned());
        }

        // `CustomEmoji` uniqueness contract on `update_object`.
        if O::TYPE_NAME == "CustomEmoji"
            && !self.inner.deferring()
            && emoji_name_holder(&inner, account_id, &current, Some(id)).is_some()
        {
            return Err(BackendSetError::SetError(Box::new(
                SetError::new(SetErrorType::InvalidProperties).with_properties(["name"]),
            )));
        }
        // `CustomEmoji` image size cap on a `blobId` change. An unchanged
        // blob is not re-judged, so lowering the cap does not freeze
        // renames of existing emoji.
        if O::TYPE_NAME == "CustomEmoji" {
            let stored_blob = inner
                .objects_ref(O::TYPE_NAME, account_id.as_ref())
                .and_then(|m| m.get(id))
                .and_then(|e| e.get("blobId"));
            let limits = inner.limits_override.unwrap_or_default();
            if current.get("blobId") != stored_blob
                && emoji_blob_over_cap(&inner, account_id, &current, &limits)
            {
                return Err(over_quota_error(crate::emoji::EMOJI_TOO_LARGE));
            }
        }

        let unread_changed = if O::TYPE_NAME == "ReadPosition" {
            let old = inner
                .objects_ref(O::TYPE_NAME, account_id.as_ref())
                .and_then(|m| m.get(id))
                .cloned()
                .unwrap_or_default();
            roots_with_unread_change(&inner, account_id.as_ref(), &old, &current)
        } else {
            Vec::new()
        };
        // Object history: a Message deleted with `deletedAt` loses its
        // versions (chat-00 §Message, decision 22); anything else records
        // the version this update replaces.
        let previous = inner
            .objects_ref(O::TYPE_NAME, account_id.as_ref())
            .and_then(|m| m.get(id))
            .cloned();
        if O::TYPE_NAME == "Message" && current.get("deletedAt").is_some_and(|v| !v.is_null()) {
            inner.purge_message_history(account_id, id);
        } else if let (Some(h), Some(previous)) = (inner.history.as_mut(), previous) {
            h.record_replace(O::TYPE_NAME, account_id, id, previous);
        }
        let new_state = inner.bump_state(O::TYPE_NAME, account_id.as_ref());
        inner
            .objects_mut(O::TYPE_NAME, account_id.as_ref())
            .insert(id.clone(), current);
        inner
            .change_log_mut(O::TYPE_NAME, account_id.as_ref())
            .push(ChangeEntry {
                new_state,
                created: vec![],
                updated: vec![id.clone()],
                destroyed: vec![],
                restored: vec![],
                updated_props: Some(changed),
            });
        record_thread_count_changes(&mut inner, account_id.as_ref(), unread_changed);

        if trust_changed {
            let stored = inner
                .objects_ref(O::TYPE_NAME, account_id.as_ref())
                .and_then(|m| m.get(id))
                .map(O::deserialize)
                .transpose()
                .map_err(|e| BackendSetError::Other(MemoryError::serde("read contact", &e)))?;
            return Ok(stored);
        }
        Ok(None)
    }

    async fn destroy_object<O: SetObject + Send + Sync>(
        &self,
        _caller: &C,
        account_id: &Id,
        id: &Id,
    ) -> Result<(), BackendSetError<Self::Error>> {
        let mut inner = self.inner.lock().await;
        inner.require_account_for_target(account_id.as_ref())?;

        // draft-atwood-jmap-chat-00 §Destroying a Space (jmap-chat-spec
        // 77c3474 L1391): "The caller SHOULD hold `"manage_space"`"; this
        // backend requires it by choice. Checked under the same lock hold as
        // the removal, as `apply_space_metadata_patch_impl` does.
        if O::TYPE_NAME == "Space"
            && let Some(space_val) = inner
                .objects_ref("Space", account_id.as_ref())
                .and_then(|m| m.get(id))
        {
            let caller_perms =
                caller_effective_permissions(space_val, account_id, inner.everyone_in(space_val))
                    .unwrap_or_default();
            if !caller_perms.contains(&ChatPermission::ManageSpace) {
                return Err(BackendSetError::SetError(Box::new(
                    SetError::new(SetErrorType::Forbidden).with_description(
                        "caller lacks required permission `manage_space` to destroy the Space",
                    ),
                )));
            }
        }

        // The Space's Chats, before the cascade removes them.
        let space_chats: Vec<Id> = if O::TYPE_NAME == "Space" {
            inner
                .objects_ref("Chat", account_id.as_ref())
                .map(|chats| {
                    chats
                        .iter()
                        .filter(|(_, c)| {
                            c.get("spaceId").and_then(|v| v.as_str()) == Some(id.as_ref())
                        })
                        .map(|(k, _)| k.clone())
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let removed = if O::TYPE_NAME == "Message" {
            // Purges the Message's history (chat-00 §Message).
            hard_delete_message(&mut inner, account_id.as_ref(), id)
        } else {
            let last = inner
                .objects_mut(O::TYPE_NAME, account_id.as_ref())
                .remove(id);
            if let Some(last) = &last
                && O::TYPE_NAME != "Space"
                && let Some(h) = inner.history.as_mut()
            {
                h.record_destroy(O::TYPE_NAME, account_id, id, last.clone());
            }
            last.is_some()
        };

        if !removed {
            return Err(BackendSetError::SetError(Box::new(SetError::new(
                SetErrorType::NotFound,
            ))));
        }
        let new_state = inner.bump_state(O::TYPE_NAME, account_id.as_ref());
        inner
            .change_log_mut(O::TYPE_NAME, account_id.as_ref())
            .push(ChangeEntry {
                new_state,
                created: vec![],
                updated: vec![],
                destroyed: vec![id.clone()],
                restored: vec![],
                updated_props: None,
            });
        if O::TYPE_NAME == "Space" {
            destroy_space_channels(&mut inner, account_id.as_ref(), id);
            inner.purge_space_history(account_id, id, &space_chats);
        }
        if O::TYPE_NAME == "Chat" {
            destroy_read_positions(&mut inner, account_id.as_ref(), std::slice::from_ref(id));
        }
        Ok(())
    }

    fn supports_type<O: JmapObject>(&self, _caller: &C, _account_id: &jmap_types::Id) -> bool {
        true
    }
}

impl<C: MemoryCaller> ChatSpaces for MemoryBackend<C> {
    async fn generate_invite_code(
        &self,
        _caller: &C,
        _account_id: &Id,
    ) -> Result<String, MemoryError> {
        // CSPRNG-backed invite code, per the contract documented on
        // `ChatSpaces::generate_invite_code` (bd:JMAP-sc1b.78, bd:JMAP-sc1b.93).
        //
        // 16 random bytes = 128 bits of entropy, hex-encoded to 32 chars.
        // Far above the 48-bit nanosecond-truncated value the original
        // implementation produced, and unguessable to a network attacker.
        //
        // `getrandom::fill` reads from the OS CSPRNG (e.g. `getrandom(2)` on
        // Linux, `RtlGenRandom` on Windows, `arc4random_buf` on BSD/Apple).
        // On the supported tier-1 targets it cannot fail except via a kernel
        // bug or missing entropy at very early boot; that is an `Err`, never
        // a predictable fallback, which is exactly the failure mode this fix
        // closes.
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|e| MemoryError::new(format!("OS CSPRNG unavailable: {e}")))?;
        // Hex-encode without pulling in the `hex` crate.
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            // Standard hex encoding; `{:02x}` on a u8 cannot fail.
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
        Ok(out)
    }

    /// Reference implementation of [`ChatSpaces::join_space_with_invite`].
    ///
    /// Every check and both writes run under one hold of the backend
    /// lock, which is the atomic operation draft-atwood-jmap-chat-00
    /// §Space/join requires. All checks precede the first write, so a
    /// refusal or error leaves storage unchanged.
    async fn join_space_with_invite(
        &self,
        _caller: &C,
        account_id: &Id,
        invite_id: &Id,
        joined_at: &jmap_types::UTCDate,
    ) -> Result<Result<(), InviteJoinRefusal>, Self::Error> {
        let mut inner = self.inner.lock().await;
        let acct = account_id.as_ref();

        let Some(stored) = inner
            .objects_ref("SpaceInvite", acct)
            .and_then(|m| m.get(invite_id))
        else {
            return Ok(Err(InviteJoinRefusal::NotFound));
        };
        let invite: jmap_chat_types::SpaceInvite = serde_json::from_value(stored.clone())
            .map_err(|e| MemoryError::serde("stored SpaceInvite", &e))?;
        if invite.max_uses.is_some_and(|max| invite.uses >= max) {
            return Ok(Err(InviteJoinRefusal::Exhausted));
        }

        let Some(space) = inner
            .objects_mut("Space", acct)
            .get_mut(&invite.space_id)
            .and_then(serde_json::Value::as_object_mut)
        else {
            return Ok(Err(InviteJoinRefusal::NotFound));
        };
        let Some(members) = space
            .entry("members")
            .or_insert_with(|| serde_json::json!([]))
            .as_array_mut()
        else {
            return Err(MemoryError::new("stored Space members is not an array"));
        };
        if members
            .iter()
            .any(|m| m.get("id").and_then(|v| v.as_str()) == Some(acct))
        {
            return Ok(Err(InviteJoinRefusal::AlreadyMember));
        }
        members.push(serde_json::json!({
            "id": acct,
            "roleIds": [],
            "joinedAt": joined_at,
        }));
        if let Some(stored) = inner
            .objects_mut("SpaceInvite", acct)
            .get_mut(invite_id)
            .and_then(serde_json::Value::as_object_mut)
        {
            stored.insert(
                "uses".to_owned(),
                serde_json::json!(invite.uses.saturating_add(1)),
            );
        }

        for (type_name, id) in [("Space", &invite.space_id), ("SpaceInvite", invite_id)] {
            let new_state = inner.bump_state(type_name, acct);
            inner.change_log_mut(type_name, acct).push(ChangeEntry {
                new_state,
                created: vec![],
                updated: vec![id.clone()],
                destroyed: vec![],
                restored: vec![],
                updated_props: None,
            });
        }
        Ok(Ok(()))
    }

    /// Reference implementation of [`ChatSpaces::protect_last_admin`].
    ///
    /// Returns the test-only override set via
    /// `MemoryBackend::set_protect_last_admin_for_test` when set;
    /// otherwise returns `false`, **opposite** the trait default of
    /// `true`. See that method's documentation and `bd:JMAP-g7wu.2.4.3`
    /// for the rationale: production deployments inherit the trait
    /// default; the reference backend opts out so existing demo tests
    /// don't have to seed admin memberships.
    fn protect_last_admin(&self, _caller: &C, _account_id: &Id) -> bool {
        let inner = self.inner.lock_unscoped();
        inner.protect_last_admin
    }

    /// Reference implementation of
    /// [`ChatSpaces::space_extension_properties`]: the list set via
    /// `MemoryBackend::set_space_extension_properties_for_test`, empty
    /// by default. Values are stored unvalidated.
    fn space_extension_properties(&self, _caller: &C, _account_id: &Id) -> &'static [&'static str] {
        let inner = self.inner.lock_unscoped();
        inner.space_extension_properties
    }

    /// Reference implementation of [`ChatSpaces::apply_space_patch`].
    ///
    /// Dispatches each [`SpacePatchOp`] to a per-variant helper. All
    /// twelve variants are implemented: Category (bd:JMAP-g7wu.2.4.5),
    /// Channel (bd:JMAP-g7wu.2.4.4), and Role/Member
    /// (bd:JMAP-g7wu.2.4.3).
    ///
    /// The entire patch runs under one mutex acquisition, providing
    /// best-effort transactional semantics for the reference impl. A
    /// failure mid-way through the op vector does NOT roll back ops
    /// that already succeeded — they remain applied. **Exception:**
    /// the helper runs a pre-validation pass over the ops and rejects the whole patch up-front with a
    /// single `forbidden` [`SetError`] if any op would fail permission or
    /// role-hierarchy enforcement. This implements criterion 6
    /// "whole-patch reject on permission failure" from
    /// `bd:JMAP-g7wu.2.4.3`. Per-op failures with other error types
    /// (`NotFound`, `InvalidProperties`) keep the legacy per-op outcome
    /// shape. Production backends should wrap the sequence in a real
    /// transaction.
    ///
    /// # Caller identity
    ///
    /// The caller is the owner, whose member entry is the accountId
    /// (draft-atwood-jmap-chat-00 §Terminology), so permission and
    /// role-hierarchy gates resolve against `account_id`. They apply
    /// whether or not [`JmapAccounts::principal_id`] resolves an
    /// identity; this backend never consults it.
    ///
    /// # Change-log emission
    ///
    /// One consolidated change-log entry per affected type per call:
    ///
    /// - `Space`: one `updated` entry if any op mutated the host Space.
    /// - `Chat`: one entry combining all channels created, updated, and
    ///   destroyed by this patch. Same batching rationale as the Space
    ///   entry — keeps `Chat/changes` from amplifying state-token
    ///   rotations.
    /// - `Message`: one `destroyed` entry listing every Message
    ///   cascade-destroyed by `RemoveChannel`.
    ///
    /// Category-cascade Chat mutations (`apply_category_op` →
    /// `set_channel_category`) and the Channel variants both populate
    /// the per-type tracking sets, so a `Chat/changes` subscriber sees
    /// the cascade regardless of which Space/set patch key triggered
    /// it (bd:JMAP-g7wu.2.4.9 closed the original gap).
    async fn apply_space_patch(
        &self,
        _caller: &C,
        account_id: &Id,
        space_id: &Id,
        ops: Vec<SpacePatchOp>,
    ) -> Result<Vec<OpResult>, BackendSetError<Self::Error>> {
        let mut inner = self.inner.lock().await;
        apply_space_patch_impl(&mut inner, account_id, space_id, ops)
    }

    /// Reference implementation of
    /// [`ChatSpaces::apply_space_metadata_patch`].
    ///
    /// Applies the JSON Merge Patch to the target Space's top-level
    /// metadata fields under a single mutex acquisition, with the
    /// `manage_space` permission gate applied atomically against the
    /// owner's member entry, mirroring the [`Self::apply_space_patch`]
    /// contract.
    ///
    /// See `bd:JMAP-g7wu.2.4.13`.
    async fn apply_space_metadata_patch(
        &self,
        _caller: &C,
        account_id: &Id,
        space_id: &Id,
        patch: jmap_chat_types::SpaceMetadataPatch,
    ) -> Result<Option<jmap_chat_types::Space>, BackendSetError<Self::Error>> {
        let patch_map = space_metadata_patch_to_map(patch).map_err(BackendSetError::Other)?;
        let mut inner = self.inner.lock().await;
        apply_space_metadata_patch_impl(&mut inner, account_id, space_id, patch_map)
    }

    /// The set from [`MemoryBackend::set_space_everyone_permissions`] for
    /// `space`, else the one from [`MemoryBackend::set_everyone_permissions`].
    async fn everyone_permissions(
        &self,
        _caller: &C,
        _account_id: &Id,
        space: &jmap_chat_types::Space,
    ) -> Result<HashSet<ChatPermission>, Self::Error> {
        Ok(self
            .inner
            .lock()
            .await
            .everyone_for(space.id.as_ref())
            .clone())
    }
}

impl<C: MemoryCaller> SpacePolicy for MemoryBackend<C> {
    /// Reference implementation of [`SpacePolicy::may_set_custom_emoji`].
    ///
    /// Demonstration-only: returns `Ok(Ok(()))` unconditionally. The
    /// reference backend does not honor identity-scoped permissions
    /// because it treats every caller as the account owner, whatever
    /// `JmapAccounts::principal_id` returns. A meaningful permission
    /// model — e.g. "only members of the target Space may modify a
    /// Space-scoped emoji" — requires the production backend to
    /// override both `principal_id` and this method.
    ///
    /// Spec: draft-atwood-jmap-chat-00 commit `9344aec` (authorization
    /// for `CustomEmoji/set` is implementation-defined).
    async fn may_set_custom_emoji(
        &self,
        _caller: &C,
        _account_id: &Id,
        _target_space_id: Option<&Id>,
        _op: EmojiSetOp,
    ) -> Result<Result<(), SetError>, Self::Error> {
        Ok(Ok(()))
    }

    /// Reference implementation of [`SpacePolicy::may_set_space_ban`].
    ///
    /// Implements draft-atwood-jmap-chat-00 §SpaceBan/set: each op
    /// "Requires `"ban"` permission in the Space." A Space that does not
    /// exist is permitted, matching the pinned-messages gate. The
    /// caller's member entry is `account_id` (draft §Terminology).
    async fn may_set_space_ban(
        &self,
        _caller: &C,
        account_id: &Id,
        space_id: &Id,
    ) -> Result<Result<(), SetError>, Self::Error> {
        let inner = self.inner.lock().await;
        let Some(space) = inner
            .objects_ref("Space", account_id.as_ref())
            .and_then(|m| m.get(space_id))
        else {
            return Ok(Ok(()));
        };
        Ok(
            if caller_effective_permissions(space, account_id, inner.everyone_in(space))
                .is_some_and(|perms| perms.contains(&ChatPermission::Ban))
            {
                Ok(())
            } else {
                Err(SetError::new(SetErrorType::Forbidden)
                    .with_description("caller lacks required permission `ban` in this Space"))
            },
        )
    }

    /// Reference implementation of [`SpacePolicy::may_set_space_invite`].
    ///
    /// Implements draft-atwood-jmap-chat-00 §SpaceInvite/set: create
    /// "Requires `"manage_members"` permission"; destroy also permits
    /// "ownership of the invite", which is `createdBy` equal to
    /// `account_id` (draft §SpaceInvite.createdBy). A Space that does not
    /// exist is permitted, matching the ban gate.
    async fn may_set_space_invite(
        &self,
        _caller: &C,
        account_id: &Id,
        space_id: &Id,
        created_by: Option<&Id>,
    ) -> Result<Result<(), SetError>, Self::Error> {
        if created_by == Some(account_id) {
            return Ok(Ok(()));
        }
        let inner = self.inner.lock().await;
        let Some(space) = inner
            .objects_ref("Space", account_id.as_ref())
            .and_then(|m| m.get(space_id))
        else {
            return Ok(Ok(()));
        };
        Ok(
            if caller_effective_permissions(space, account_id, inner.everyone_in(space))
                .is_some_and(|perms| perms.contains(&ChatPermission::ManageMembers))
            {
                Ok(())
            } else {
                Err(SetError::new(SetErrorType::Forbidden).with_description(
                    "caller lacks required permission `manage_members` in this Space",
                ))
            },
        )
    }

    /// Reference implementation of [`SpacePolicy::may_get_space_invite`].
    ///
    /// Implements draft-atwood-jmap-chat-00 §SpaceInvite/get: only a
    /// member of the invite's Space sees it, and only if it holds
    /// `manage_members` or created the invite (`createdBy` equal to
    /// `account_id`, the caller's member entry per draft §Terminology).
    /// An invite whose Space does not exist is visible, matching
    /// [`Self::may_set_space_invite`], which lets such an invite be
    /// created.
    async fn may_get_space_invite(
        &self,
        _caller: &C,
        account_id: &Id,
        invite: &jmap_chat_types::SpaceInvite,
    ) -> Result<bool, Self::Error> {
        let inner = self.inner.lock().await;
        let Some(space) = inner
            .objects_ref("Space", account_id.as_ref())
            .and_then(|m| m.get(&invite.space_id))
        else {
            return Ok(true);
        };
        Ok(
            caller_effective_permissions(space, account_id, inner.everyone_in(space)).is_some_and(
                |p| p.contains(&ChatPermission::ManageMembers) || invite.created_by == *account_id,
            ),
        )
    }

    /// Reference implementation of [`SpacePolicy::may_get_space_ban`].
    ///
    /// Implements draft-atwood-jmap-chat-00 §SpaceBan/get: a holder of
    /// `ban` in the ban's Space sees it, and so does the banned user
    /// (`userId` equal to `account_id`). Everyone else does not. A ban
    /// whose Space does not exist is visible, matching
    /// [`Self::may_set_space_ban`], which lets such a ban be created.
    async fn may_get_space_ban(
        &self,
        _caller: &C,
        account_id: &Id,
        ban: &jmap_chat_types::SpaceBan,
    ) -> Result<bool, Self::Error> {
        if ban.user_id == *account_id {
            return Ok(true);
        }
        let inner = self.inner.lock().await;
        let Some(space) = inner
            .objects_ref("Space", account_id.as_ref())
            .and_then(|m| m.get(&ban.space_id))
        else {
            return Ok(true);
        };
        Ok(
            caller_effective_permissions(space, account_id, inner.everyone_in(space))
                .is_some_and(|p| p.contains(&ChatPermission::Ban)),
        )
    }
}

impl<C: MemoryCaller> ChatAccessPolicy for MemoryBackend<C> {
    /// Reference implementation of [`ChatAccessPolicy::may_broadcast_mention`].
    ///
    /// Implements draft-atwood-jmap-chat-00 §`BroadcastMention`: a
    /// non-empty `broadcastMentions` array in a channel requires the
    /// [`ChatPermission::MentionBroadcast`]
    /// permission, resolved in channel `chat_id` per §Space Permission
    /// Resolution. The caller's member entry is `account_id` (draft
    /// §Terminology). A Space or Chat that does not exist is permitted,
    /// matching the ban gate.
    async fn may_broadcast_mention(
        &self,
        _caller: &C,
        account_id: &Id,
        space_id: &Id,
        chat_id: &Id,
    ) -> Result<Result<(), SetError>, Self::Error> {
        let inner = self.inner.lock().await;
        let space_exists = inner
            .objects_ref("Space", account_id.as_ref())
            .is_some_and(|m| m.contains_key(space_id));
        let Some(chat) = inner
            .objects_ref("Chat", account_id.as_ref())
            .and_then(|m| m.get(chat_id))
            .filter(|_| space_exists)
        else {
            return Ok(Ok(()));
        };
        Ok(
            if owner_channel_permissions(&inner, account_id, chat)
                .is_some_and(|perms| perms.contains(&ChatPermission::MentionBroadcast))
            {
                Ok(())
            } else {
                Err(SetError::new(SetErrorType::Forbidden).with_description(
                    "caller lacks required permission `mention_broadcast` in this channel",
                ))
            },
        )
    }

    /// Reference implementation of [`ChatAccessPolicy::may_send_message`].
    ///
    /// Implements draft-atwood-jmap-chat-00 §Message/set: in a group Chat
    /// the owner's `ChatMember` entry (id = accountId) must exist; in a
    /// channel the owner must be a member of the containing Space and hold
    /// `"send"` after §Space Permission Resolution. A channel whose Space
    /// does not exist has no members, so the create is forbidden. Direct
    /// chats are not restricted. A Chat that does not exist is permitted
    /// so `create_object` surfaces the normal error.
    async fn may_send_message(
        &self,
        _caller: &C,
        account_id: &Id,
        chat_id: &Id,
    ) -> Result<Result<(), SetError>, Self::Error> {
        let inner = self.inner.lock().await;
        let Some(chat) = inner
            .objects_ref("Chat", account_id.as_ref())
            .and_then(|m| m.get(chat_id))
        else {
            return Ok(Ok(()));
        };
        let denied = match chat.get("kind").and_then(|v| v.as_str()) {
            Some("group") => {
                let is_member =
                    chat.get("members")
                        .and_then(|v| v.as_array())
                        .is_some_and(|members| {
                            members.iter().any(|m| {
                                m.get("id").and_then(|v| v.as_str()) == Some(account_id.as_ref())
                            })
                        });
                (!is_member).then_some("sender is not a member of this Chat")
            }
            Some("channel") => match owner_channel_permissions(&inner, account_id, chat) {
                None => Some("sender is not a member of the containing Space"),
                Some(perms) if !perms.contains(&ChatPermission::Send) => {
                    Some("sender lacks required permission `send` in this channel")
                }
                Some(_) => None,
            },
            _ => None,
        };
        Ok(match denied {
            Some(desc) => Err(SetError::new(SetErrorType::Forbidden).with_description(desc)),
            None => Ok(()),
        })
    }

    /// Reference implementation of [`ChatAccessPolicy::may_view_chat`].
    ///
    /// Implements draft-atwood-jmap-chat-00 §Message/query: a channel's
    /// messages are visible only when the owner holds `"view"` there
    /// after §Space Permission Resolution. Other Chats, and Chats that
    /// do not exist, are visible. `query_objects` applies the same rule.
    async fn may_view_chat(
        &self,
        _caller: &C,
        account_id: &Id,
        chat_id: &Id,
    ) -> Result<bool, Self::Error> {
        let inner = self.inner.lock().await;
        Ok(owner_may_view_chat(&inner, account_id, chat_id))
    }

    /// Reference implementation of [`ChatAccessPolicy::may_set_pinned_messages`].
    ///
    /// Implements draft-atwood-jmap-chat-00 §Chat `pinnedMessageIds`:
    /// group chats require the caller to be a member with role `admin`;
    /// direct chats permit the owner freely; channel chats require the
    /// [`ChatPermission::Pin`] permission, resolved in the
    /// channel per §Space Permission Resolution. A Chat that does not exist is permitted so `update_object`
    /// surfaces `notFound`.
    ///
    /// The caller is the owner, whose member entry is the accountId
    /// (draft §Terminology), so the gate looks up `account_id` in
    /// `members` whether or not [`JmapAccounts::principal_id`] resolves
    /// an identity.
    async fn may_set_pinned_messages(
        &self,
        _caller: &C,
        account_id: &Id,
        chat_id: &Id,
    ) -> Result<Result<(), SetError>, Self::Error> {
        let inner = self.inner.lock().await;
        let Some(chat) = inner
            .objects_ref("Chat", account_id.as_ref())
            .and_then(|m| m.get(chat_id))
        else {
            return Ok(Ok(()));
        };
        let denied = match chat.get("kind").and_then(|v| v.as_str()) {
            Some("direct") => None,
            Some("group") => (!is_group_admin(chat, account_id))
                .then_some("only group chat admins may modify pinnedMessageIds"),
            Some("channel") => {
                let has_pin = owner_channel_permissions(&inner, account_id, chat)
                    .is_some_and(|perms| perms.contains(&ChatPermission::Pin));
                (!has_pin).then_some("caller lacks required permission `pin` in this channel")
            }
            _ => Some("internal: Chat has no recognized kind"),
        };
        Ok(match denied {
            Some(desc) => Err(SetError::new(SetErrorType::Forbidden).with_description(desc)),
            None => Ok(()),
        })
    }

    /// Reference implementation of [`ChatAccessPolicy::slow_mode_check`].
    ///
    /// Demonstration-only: this backend has no rate-tracker and always
    /// returns `Ok(())`. The kit defines the hook; production
    /// backends plug in their own per-(account, chat, caller) tracker
    /// and the SHOULD-exempt permission logic per
    /// draft-atwood-jmap-chat-00 §Chat `slowModeSeconds` + commit
    /// `de60acb`.
    ///
    /// The override exists rather than relying on the trait's default
    /// `Ok(())` so the posture is explicit in the reference impl — a
    /// future contributor reading `MemoryBackend` cannot mistake the
    /// absence of a rate-tracker for an oversight.
    async fn slow_mode_check(
        &self,
        _caller: &C,
        _account_id: &Id,
        _chat_id: &Id,
    ) -> Result<(), SlowModeError> {
        Ok(())
    }
}

impl<C: MemoryCaller> ChatRestrictions for MemoryBackend<C> {}

impl<C: MemoryCaller> ChatModeration for MemoryBackend<C> {}

impl<C: MemoryCaller> ChatMessageLifecycle for MemoryBackend<C> {
    /// Reference implementation of [`ChatMessageLifecycle::expire_message`].
    ///
    /// Hard-deletes the message from the in-memory store and appends a
    /// `Message` change-log entry recording the id as `destroyed`, so
    /// subsequent `Message/changes` calls see the expiry per
    /// draft-atwood-jmap-chat-00.
    ///
    /// If the message is already gone (e.g., a previous `expire_message`
    /// call or a cascade destroy already removed it), returns `Ok(())`
    /// without bumping state — the expiry is a no-op, consistent with
    /// the trait's idempotency contract.
    async fn expire_message(
        &self,
        _caller: &C,
        account_id: &Id,
        message_id: &Id,
    ) -> Result<(), Self::Error> {
        let mut inner = self.inner.lock().await;

        if hard_delete_message(&mut inner, account_id.as_ref(), message_id) {
            let new_state = inner.bump_state("Message", account_id.as_ref());
            inner
                .change_log_mut("Message", account_id.as_ref())
                .push(ChangeEntry {
                    new_state,
                    created: vec![],
                    updated: vec![],
                    destroyed: vec![message_id.clone()],
                    restored: vec![],
                    updated_props: None,
                });
        }
        Ok(())
    }

    /// Reference implementation of [`ChatMessageLifecycle::read_and_burn_message`].
    ///
    /// Validates the patch on a clone and hard-deletes the row under one
    /// hold of the backend lock, recording the id as `destroyed`. The
    /// patched copy is never stored: the row is removed in the same
    /// critical section, so only the deletion is observable. An invalid
    /// patch returns before any write.
    async fn read_and_burn_message(
        &self,
        _caller: &C,
        account_id: &Id,
        message_id: &Id,
        patch: jmap_types::PatchObject,
    ) -> Result<(), BackendSetError<Self::Error>> {
        let mut inner = self.inner.lock().await;
        let acct = account_id.as_ref();
        patched_copy::<jmap_chat_types::Message>(&mut inner, acct, message_id, &patch)?;
        hard_delete_message(&mut inner, acct, message_id);
        let new_state = inner.bump_state("Message", acct);
        inner.change_log_mut("Message", acct).push(ChangeEntry {
            new_state,
            created: vec![],
            updated: vec![],
            destroyed: vec![message_id.clone()],
            restored: vec![],
            updated_props: None,
        });
        Ok(())
    }
}

impl<C: MemoryCaller> ChatEvents for MemoryBackend<C> {
    /// Records the call for
    /// `MemoryBackend::take_lifecycle_events_for_test`.
    fn on_chat_destroyed(
        &self,
        _caller: &C,
        _account_id: &Id,
        chat_id: &Id,
    ) -> impl std::future::Future<Output = ()> + Send {
        self.record_lifecycle_event(LifecycleEvent::ChatDestroyed(chat_id.clone()))
    }

    /// Records the call for
    /// `MemoryBackend::take_lifecycle_events_for_test`.
    fn on_space_destroyed(
        &self,
        _caller: &C,
        _account_id: &Id,
        space_id: &Id,
    ) -> impl std::future::Future<Output = ()> + Send {
        self.record_lifecycle_event(LifecycleEvent::SpaceDestroyed(space_id.clone()))
    }

    /// Records the call for
    /// `MemoryBackend::take_lifecycle_events_for_test`.
    fn on_space_ban_created(
        &self,
        _caller: &C,
        _account_id: &Id,
        ban: &jmap_chat_types::SpaceBan,
    ) -> impl std::future::Future<Output = ()> + Send {
        self.record_lifecycle_event(LifecycleEvent::SpaceBanCreated(ban.clone()))
    }

    /// Records the event for
    /// `MemoryBackend::take_outbound_events_for_test`.
    fn on_outbound_event(
        &self,
        _caller: &C,
        _account_id: &Id,
        event: &crate::OutboundEvent,
    ) -> impl std::future::Future<Output = ()> + Send {
        let event = event.clone();
        async move {
            // Queued in the store: an atomic rollback drops it, so nothing
            // goes out for a change that never happened (§4.3).
            let mut inner = self.inner.lock().await;
            let limit = inner.event_limit;
            Inner::push_capped(&mut inner.outbound_events, event, limit);
        }
    }
}

impl<C: MemoryCaller> ChatSettings for MemoryBackend<C> {
    /// Reference implementation of [`ChatSettings::limits`].
    ///
    /// Returns the test-only override set via
    /// `MemoryBackend::set_limits_for_test` when present, else falls
    /// back to [`ChatLimits::default`]. Production backends ignore the
    /// override knob and read from their own per-account
    /// configuration.
    fn limits(&self, _caller: &C, _account_id: &Id) -> ChatLimits {
        let inner = self.inner.lock_unscoped();
        inner.limits_override.unwrap_or_default()
    }

    /// Reference implementation of [`ChatSettings::retains_edit_history`].
    ///
    /// Returns the test-only override set via
    /// `MemoryBackend::set_retains_edit_history_for_test` when set;
    /// otherwise returns `false`, matching the trait default. The
    /// reference backend does not retain edit history out of the box.
    ///
    /// Spec: draft-atwood-jmap-chat-00 commit `0783fc4`.
    fn retains_edit_history(&self) -> bool {
        let inner = self.inner.lock_unscoped();
        inner.retains_edit_history
    }

    /// Reference implementation of [`ChatSettings::supports_member_role`]:
    /// `"admin"`, `"member"` and the roles added by
    /// [`MemoryBackend::with_member_roles`], for every group Chat.
    fn supports_member_role(
        &self,
        _caller: &C,
        _account_id: &Id,
        _chat: &jmap_chat_types::Chat,
        role: &jmap_chat_types::ChatMemberRole,
    ) -> bool {
        use jmap_chat_types::ChatMemberRole;
        matches!(role, ChatMemberRole::Admin | ChatMemberRole::Member)
            || self.inner.lock_unscoped().member_roles.contains(role)
    }

    fn maintains_unread_count(&self) -> bool {
        let inner = self.inner.lock_unscoped();
        inner.maintains_unread_count
    }

    /// Reference implementation of [`ChatSettings::owner_user_id`].
    ///
    /// Returns the value set via
    /// `MemoryBackend::set_owner_user_id_for_test` for `account_id`,
    /// or `None` when unset.
    async fn owner_user_id(
        &self,
        _caller: &C,
        account_id: &Id,
    ) -> Result<Option<String>, Self::Error> {
        let inner = self.inner.lock().await;
        Ok(inner.owner_user_ids.get(account_id.as_ref()).cloned())
    }

    /// Reference implementation of [`ChatSettings::search_capability`]:
    /// the capability set by [`MemoryBackend::with_search_capability`], for
    /// every account.
    async fn search_capability(
        &self,
        _caller: &C,
        _account_id: &Id,
    ) -> Result<Option<jmap_search::SearchCapability>, Self::Error> {
        Ok(self.inner.lock().await.search.clone())
    }

    /// Reference implementation of [`ChatSettings::trust_capability`]: the
    /// capability set by [`MemoryBackend::with_trust_capability`], for every
    /// account.
    async fn trust_capability(
        &self,
        _caller: &C,
        _account_id: &Id,
    ) -> Result<Option<jmap_chat_types::ChatTrustCapability>, Self::Error> {
        Ok(self.inner.lock().await.trust.clone())
    }
}

impl<C: MemoryCaller> ChatResolvers for MemoryBackend<C> {
    /// Reference implementation of [`ChatResolvers::attachment_blob`]:
    /// reports the blob registered via
    /// `MemoryBackend::set_attachment_blob_for_test`, else `Ok(Ok(None))`.
    async fn attachment_blob(
        &self,
        _caller: &C,
        account_id: &Id,
        blob_id: &Id,
    ) -> Result<Result<Option<AttachmentBlob>, SetError>, Self::Error> {
        let inner = self.inner.lock().await;
        Ok(Ok(inner
            .attachment_blobs
            .get(&(account_id.as_ref().to_owned(), blob_id.clone()))
            .copied()))
    }
}

/// Reference RFC 8620 §7.2 push subscription storage.
///
/// Single-owner mode (every caller acts as the owner): every subscription belongs to
/// the one caller, and [`MAX_PUSH_SUBSCRIPTIONS`] caps them all.
///
/// ponytail: `url` and `keys` are stored as plain values and dropped on
/// destroy without zeroization. This backend is demonstration-quality; the
/// secure-erase MUST (rfc8620.txt:3725-3727) is a consumer MUST stated on
/// [`PushSubscriptionBackend`].
///
/// ponytail: no creation rate limit and no `PushVerification` delivery. The
/// backend has no clock window and no HTTP client; both are consumer MUSTs
/// stated on [`PushSubscriptionBackend`].
impl<C: MemoryCaller> PushSubscriptionBackend for MemoryBackend<C> {
    const PUSH_SUBSCRIPTION_EXTENSION_PROPERTIES: &'static [&'static str] =
        &[crate::push::CHAT_PUSH];

    async fn list_push_subscriptions(
        &self,
        _caller: &C,
    ) -> Result<Vec<StoredPushSubscription>, MemoryError> {
        let inner = self.inner.lock().await;
        Ok(inner
            .push_subscriptions
            .values()
            .cloned()
            .map(|mut stored| {
                strip_unsupported_chat_push(&mut stored.subscription.extra, &inner.chat_push_caps);
                stored
            })
            .collect())
    }

    /// Store `new` under a fresh id with a 128-bit verification code, or
    /// return `overQuota` when [`MAX_PUSH_SUBSCRIPTIONS`] are already
    /// stored. The cap is checked under the same lock as the insert.
    /// A `chatPush` that fails [`validate_chat_push`] is rejected and
    /// nothing is stored.
    async fn create_push_subscription(
        &self,
        _caller: &C,
        mut new: PushSubscription,
    ) -> Result<StoredPushSubscription, BackendSetError<MemoryError>> {
        let expected_code = random_base64url_code();
        let mut inner = self.inner.lock().await;
        validate_chat_push(&new.extra, &inner.chat_push_caps).map_err(BackendSetError::SetError)?;
        // Under an atomic scope the cap is checked on the final state at
        // commit, so a create and a destroy in one call can replace a
        // subscription at the cap.
        if !self.inner.deferring() && inner.push_subscriptions.len() >= MAX_PUSH_SUBSCRIPTIONS {
            return Err(BackendSetError::SetError(Box::new(
                SetError::new(SetErrorType::OverQuota).with_description(format!(
                    "at most {MAX_PUSH_SUBSCRIPTIONS} push subscriptions per user"
                )),
            )));
        }
        let id = inner.mint_id();
        new.id = Some(id.clone());
        let stored = StoredPushSubscription {
            subscription: new,
            expected_code,
        };
        inner.push_subscriptions.insert(id, stored.clone());
        Ok(stored)
    }

    /// Replace the stored subscription with `sub`. A `chatPush` that fails
    /// [`validate_chat_push`] is rejected and the stored one is kept.
    async fn update_push_subscription(
        &self,
        _caller: &C,
        sub: PushSubscription,
    ) -> Result<PushSubscription, BackendSetError<MemoryError>> {
        let mut inner = self.inner.lock().await;
        validate_chat_push(&sub.extra, &inner.chat_push_caps).map_err(BackendSetError::SetError)?;
        let stored = sub
            .id
            .as_ref()
            .and_then(|id| inner.push_subscriptions.get_mut(id))
            .ok_or_else(|| {
                BackendSetError::SetError(Box::new(SetError::new(SetErrorType::NotFound)))
            })?;
        stored.subscription = sub.clone();
        Ok(sub)
    }

    async fn destroy_push_subscription(
        &self,
        _caller: &C,
        id: &Id,
    ) -> Result<(), BackendSetError<MemoryError>> {
        let mut inner = self.inner.lock().await;
        inner
            .push_subscriptions
            .remove(id)
            .map(|_| ())
            .ok_or_else(|| {
                BackendSetError::SetError(Box::new(SetError::new(SetErrorType::NotFound)))
            })
    }
}

/// A push verification code: 16 bytes from the OS CSPRNG (128 bits),
/// encoded as unpadded base64url (RFC 4648 §5), always 22 characters.
///
/// RFC 8620 §7.2.2 (rfc8620.txt:3784-3786): the code "MUST contain
/// sufficient entropy to avoid the client being able to guess the code via
/// brute force." Panics if the OS CSPRNG fails, for the reason given in
/// `generate_invite_code`.
fn random_base64url_code() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS CSPRNG must be available for push verification codes");
    base64url_unpadded(&bytes)
}

/// Encode `bytes` as unpadded base64url (RFC 4648 §5).
fn base64url_unpadded(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(char::from(ALPHABET[(n >> (18 - 6 * i)) as usize & 63]));
        }
    }
    out
}

/// Stored `O` `id` with `patch` applied, validated but not stored, and
/// the top-level properties the patch changed.
///
/// `notFound` if `id` is absent; `invalidPatch` / `invalidProperties`
/// if the patch does not apply or the result is not a valid `O`. Works
/// on a clone, so an error leaves storage unchanged.
///
/// A patch that writes draft-ietf-jmap-metadata-05 `metadata` or
/// `privateMetadata` is checked in -05 §3.2 order: request-only patch
/// errors (`invalidPatch`), rule 1 (`notFound`), rules 2 and 3
/// ([`Inner::check_metadata_set`]), value-dependent patch errors, then
/// rule 4 (`maxDepth`) on the value as it would be stored.
fn patched_copy<O: SetObject>(
    inner: &mut Inner,
    account_id: &str,
    id: &Id,
    patch: &O::Patch,
) -> Result<(serde_json::Value, BTreeSet<String>), BackendSetError<MemoryError>> {
    let invalid_patch = |e: PatchPathError| {
        BackendSetError::SetError(Box::new(
            SetError::new(SetErrorType::InvalidPatch).with_description(e.to_string()),
        ))
    };
    let patch_val = serde_json::to_value(patch)
        .map_err(|e| BackendSetError::Other(MemoryError::serde("serialize patch", &e)))?;
    let no_patch = serde_json::Map::new();
    let patch_map = patch_val.as_object().unwrap_or(&no_patch);
    // -05 §3.2: "Patch errors that can be determined from the request
    // alone (for example, two paths where one is a prefix of the other)
    // MUST be reported with "invalidPatch" before rule 1 is evaluated."
    check_patch_paths(patch_map).map_err(invalid_patch)?;

    let existing = inner.objects_mut(O::TYPE_NAME, account_id).get(id).cloned();

    let mut current = match existing {
        Some(v) => v,
        None => {
            return Err(BackendSetError::SetError(Box::new(SetError::new(
                SetErrorType::NotFound,
            ))));
        }
    };

    // JMAP patch (RFC 8620 §5.3): keys are JSON Pointer paths, values
    // replace the pointed-to member wholesale. `apply_patch_object` is
    // all-or-nothing, and `current` is a clone of the stored value, so an
    // invalidPatch leaves storage unchanged. Its nesting DoS cap
    // (bd:JMAP-wlip.1, path segments + value depth) also surfaces here
    // as invalidPatch.
    let mut changed = BTreeSet::new();
    if let serde_json::Value::Object(base) = &mut current {
        // -05 §3.2 rules 2 and 3 run before the patch is applied.
        let metadata_info = if metadata_type_name(O::TYPE_NAME).is_some() {
            inner.check_metadata_set(O::TYPE_NAME, SetKind::Update, patch_map, Some(base))?
        } else {
            None
        };
        // -05 §2 `metadata` has "default: {}", so a `metadata/<namespace>`
        // pointer finds its parent.
        if metadata_info.is_some() {
            base.entry("metadata")
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        }
        let before = base.clone();
        // The value-dependent patch errors (missing parent, path through
        // an array or a Binary value) land here, after rule 3 and before rule 4 (-05 §3.2).
        apply_patch_object(base, patch_map).map_err(invalid_patch)?;
        if let Some(info) = &metadata_info {
            // -05 §3.2: "In an update, null is equivalent to {}"; the
            // patch removed the property instead.
            for property in ["metadata", "privateMetadata"] {
                if patch_map
                    .get(property)
                    .is_some_and(serde_json::Value::is_null)
                {
                    base.insert(
                        property.to_owned(),
                        serde_json::Value::Object(serde_json::Map::new()),
                    );
                }
            }
            // -05 §3.2 rule 4 runs on the value as it would be stored.
            check_metadata_depth(patch_map, base, info)
                .map_err(|e| invalid_metadata_property(e.property(), e.description()))?;
        }
        changed = changed_properties(&before, base);
    }

    // Re-validate the patched copy as `O` before storing
    // (bd:JMAP-yk3i): a `null` or wrong-typed value on a required
    // property would otherwise be stored and fail every later `/get`.
    // The offending property is named only when the patch touches a
    // single top-level property; otherwise the description carries it.
    if let Err(e) = O::deserialize(&current) {
        let mut props: Vec<String> = patch_map
            .keys()
            .map(|k| {
                let top = k.split('/').next().unwrap_or(k);
                top.replace("~1", "/").replace("~0", "~")
            })
            .collect();
        props.sort();
        props.dedup();
        let mut err = SetError::new(SetErrorType::InvalidProperties)
            .with_description(format!("patched {} is invalid: {e}", O::TYPE_NAME));
        if props.len() == 1 {
            err = err.with_properties(props);
        }
        return Err(BackendSetError::SetError(Box::new(err)));
    }
    Ok((current, changed))
}

/// A `ChatContact` verification that passed
/// [`check_contact_verification`], for [`apply_contact_verification`].
struct ContactVerification {
    /// The patch's `verified`, when it has one.
    contact: Option<bool>,
    /// Whether the stored `trust` was `"changed"`.
    was_changed: bool,
    /// Each patched `devices/<id>/verified`.
    devices: Vec<(String, bool)>,
}

/// Whether a `ChatContact` patch is a verification, which
/// [`check_contact_verification`] checks and [`apply_contact_verification`]
/// follows with recomputed trust: it names `verified`, a device's
/// `verified` or one of their echoes, and no server-set trust property
/// (`comparisonCode`, `comparisonCodeCovers`, `trust`, `devices` whole, or
/// a device property other than `verified` and `verifiedFingerprint`).
///
/// A patch that names a server-set trust property is the backend's own
/// write of what its end-to-end layer computed, `verified` included where
/// a scheme-defined method completed (draft-atwood-jmap-chat-00
/// §Verification Methods), and is stored as given: `ChatContact/set` never
/// passes one, since it drops those properties from an owner's patch. So
/// is any patch that names no verification property, such as a change of
/// `displayName` or `blocked`.
fn is_contact_verification(patch: &serde_json::Map<String, serde_json::Value>) -> bool {
    let mut verifies = false;
    for key in patch.keys() {
        match key.as_str() {
            "verified" | "verifiedComparisonCode" => verifies = true,
            "comparisonCode" | "comparisonCodeCovers" | "trust" | "devices" => return false,
            k => {
                if let Some(rest) = k.strip_prefix("devices/") {
                    match rest.split_once('/') {
                        Some((_, "verified" | "verifiedFingerprint")) => verifies = true,
                        _ => return false,
                    }
                }
            }
        }
    }
    verifies
}

/// draft-atwood-jmap-chat-00 §Verifying a Contact against the stored
/// `ChatContact`: refuse a verification the stored record does not
/// support, as the `ChatContact` contract on `ChatStore::update_object`
/// lists, and remove the write-only echoes from `patch` so that they are
/// never stored. The handler has already refused the shapes it can judge
/// alone.
///
/// A `verified: true` without its echo, for the contact or a device, never
/// comes from `ChatContact/set`, which refuses it: it is the server
/// recording a scheme-defined verification method that completed
/// (§Verification Methods), which compared no static value, so only the
/// device's presence is checked.
fn check_contact_verification(
    stored: &serde_json::Value,
    patch: &mut serde_json::Map<String, serde_json::Value>,
) -> Result<ContactVerification, BackendSetError<MemoryError>> {
    let mut refused = BTreeSet::new();
    let contact = patch.get("verified").and_then(serde_json::Value::as_bool);
    let echo = patch
        .remove("verifiedComparisonCode")
        .and_then(|v| v.as_str().map(str::to_owned));
    if contact == Some(true) && echo.is_some() {
        let code = stored.get("comparisonCode").and_then(|v| v.as_str());
        let covers = stored.get("comparisonCodeCovers").and_then(|v| v.as_str());
        if code.is_none() {
            refused.insert("verified".to_owned());
        } else if echo.as_deref() != code {
            refused.insert("verifiedComparisonCode".to_owned());
        } else if !matches!(covers, Some("both" | "contact")) {
            refused.insert("verified".to_owned());
        }
    }

    let stored_devices = stored.get("devices").and_then(|v| v.as_object());
    let mut devices = Vec::new();
    let mut echoes = Vec::new();
    for key in patch.keys() {
        let Some(rest) = key.strip_prefix("devices/") else {
            continue;
        };
        let Some((device_id, prop)) = rest.split_once('/') else {
            continue;
        };
        let Some(device) = stored_devices.and_then(|d| d.get(device_id)) else {
            refused.insert(key.clone());
            continue;
        };
        match prop {
            "verified" => {
                let value = patch[key].as_bool().unwrap_or(false);
                let echo_key = format!("devices/{device_id}/verifiedFingerprint");
                let echo = patch.get(&echo_key).and_then(|v| v.as_str());
                if value && echo.is_some() {
                    let fingerprint = device.get("fingerprint").and_then(|v| v.as_str());
                    if fingerprint.is_none() {
                        refused.insert(key.clone());
                    } else if echo != fingerprint {
                        refused.insert(echo_key);
                    }
                }
                devices.push((device_id.to_owned(), value));
            }
            _ => echoes.push(key.clone()),
        }
    }
    if !refused.is_empty() {
        return Err(BackendSetError::SetError(Box::new(
            SetError::new(SetErrorType::InvalidProperties).with_properties(refused),
        )));
    }
    for key in echoes {
        patch.remove(&key);
    }
    Ok(ContactVerification {
        contact,
        was_changed: stored.get("trust").and_then(|v| v.as_str()) == Some("changed"),
        devices,
    })
}

/// Apply a passed verification's trust effects to `current`, the patched
/// `ChatContact`, and recompute its `trust`. Returns whether a server-set
/// value changed.
///
/// The reference backend has no end-to-end layer, so the trust values it
/// starts from are whatever was stored. Verifying the contact makes every
/// device that is not `"invalid"` or `"changed"` `"verified"`; on a
/// `"changed"` contact it accepts the new identity instead: the
/// `"changed"` devices, which present it, become `"verified"`, and the
/// others, which present the earlier one, become `"changed"`. Verifying a
/// device makes it `"verified"` unless it is `"invalid"` or `"changed"`.
/// Withdrawing either makes a `"verified"` device that nothing else
/// verifies `"unverified"`. The contact's `trust` follows the summary of
/// draft-atwood-jmap-chat-00 §`ChatContact`; where it would come down to
/// the provider vouching, which this backend cannot see, the stored value
/// stays.
fn apply_contact_verification(current: &mut serde_json::Value, v: &ContactVerification) -> bool {
    use serde_json::Value;
    let Value::Object(contact) = current else {
        return false;
    };
    let before = contact.clone();
    let contact_verified = contact.get("verified").and_then(Value::as_bool) == Some(true);
    let covers_contact = matches!(
        contact.get("comparisonCodeCovers").and_then(Value::as_str),
        Some("both" | "contact")
    );
    if let Some(Value::Object(devices)) = contact.get_mut("devices") {
        for device in devices.values_mut() {
            let Value::Object(device) = device else {
                continue;
            };
            let trust = device.get("trust").and_then(Value::as_str).unwrap_or("");
            let own = device.get("verified").and_then(Value::as_bool) == Some(true);
            let next = match v.contact {
                Some(true) if v.was_changed => match trust {
                    "changed" => "verified",
                    "invalid" => "invalid",
                    _ => "changed",
                },
                Some(true) if !matches!(trust, "invalid" | "changed") => "verified",
                Some(false) if trust == "verified" && !own => "unverified",
                _ => trust,
            }
            .to_owned();
            device.insert("trust".to_owned(), Value::String(next));
        }
        for (device_id, value) in &v.devices {
            let Some(Value::Object(device)) = devices.get_mut(device_id.as_str()) else {
                continue;
            };
            let trust = device.get("trust").and_then(Value::as_str).unwrap_or("");
            let next = match (value, trust) {
                (true, t) if !matches!(t, "invalid" | "changed") => "verified",
                (false, "verified") if !contact_verified => "unverified",
                (_, t) => t,
            }
            .to_owned();
            device.insert("trust".to_owned(), Value::String(next));
        }
    }
    let trusts: Vec<String> = contact
        .get("devices")
        .and_then(Value::as_object)
        .map(|d| {
            d.values()
                .filter_map(|x| x.get("trust").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let summary = if trusts.iter().any(|t| t == "invalid") {
        Some("invalid")
    } else if trusts.iter().any(|t| t == "changed") {
        Some("changed")
    } else if trusts.iter().all(|t| t == "verified") && (!trusts.is_empty() || contact_verified) {
        Some("verified")
    } else if trusts.iter().any(|t| t == "verified") || covers_contact {
        Some("unverified")
    } else {
        None
    };
    if let Some(summary) = summary {
        contact.insert("trust".to_owned(), Value::String(summary.to_owned()));
    }
    *contact != before
}

/// The `TYPE_NAME` of the chat type named `data_type` if it is one this
/// backend can give draft-ietf-jmap-metadata-05 properties
/// (draft-atwood-jmap-chat-00 names `Chat`, `Message` and `Space`).
/// `ChatContact` has a `metadata` property of its own
/// (draft-atwood-jmap-chat-00 §4.4) and is not one of them.
fn metadata_type_name(data_type: &str) -> Option<&'static str> {
    [
        jmap_chat_types::Chat::TYPE_NAME,
        jmap_chat_types::Message::TYPE_NAME,
        jmap_chat_types::Space::TYPE_NAME,
    ]
    .into_iter()
    .find(|t| *t == data_type)
}

fn invalid_metadata_property(property: &str, description: &str) -> BackendSetError<MemoryError> {
    BackendSetError::SetError(Box::new(
        SetError::new(SetErrorType::InvalidProperties)
            .with_properties([property])
            .with_description(description),
    ))
}

impl Inner {
    /// draft-ietf-jmap-metadata-05 §3.2 rules 1 to 3 for a metadata write
    /// on a `type_name` object, before the write is applied. Returns the
    /// type's [`DataTypeMetadataInfo`] for the rule 4 check after applying,
    /// or `None` when `entry` writes no metadata.
    ///
    /// `entry` is the create object or update patch and `stored` the
    /// object before an update (`None` on create). Rule 1's `notFound` is
    /// the caller's: this backend has no read rights, so only a missing
    /// object is unreadable. Rule 1's `forbidden` never applies: see
    /// [`MemoryBackend::with_metadata_info`].
    fn check_metadata_set(
        &self,
        type_name: &'static str,
        kind: SetKind,
        entry: &serde_json::Map<String, serde_json::Value>,
        stored: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Result<Option<DataTypeMetadataInfo>, BackendSetError<MemoryError>> {
        let Some(first) = entry.keys().find(|k| crate::helpers::is_metadata_key(k)) else {
            return Ok(None);
        };
        // -05 §1.2.1: an unlisted type "does not gain the metadata or
        // privateMetadata properties".
        let Some(info) = self.metadata_info.get(type_name) else {
            return Err(invalid_metadata_property(
                first,
                "metadata is not supported on this data type",
            ));
        };
        check_metadata_write(kind, entry, stored, info)
            .map_err(|e| invalid_metadata_property(e.property(), e.description()))?;
        Ok(Some(info.clone()))
    }
}

/// The store half of `create_object` and `create_message`: checks the
/// per-type create contracts, inserts `val` under `server_id`, advances
/// the state and records the change, all under the caller's lock. On
/// `Err` nothing is changed.
///
/// `defer`: an atomic conditional-02 scope is open on this task
/// ([`ScopedState::deferring`]), so the `CustomEmoji` name and per-Space
/// count checks are left to its commit (`final_state_failures`). The
/// `ChatContact` identity check is not: an identity cannot be given up
/// within one call (`ChatContact` destroy is refused), so the final state
/// could not differ.
/// The non-empty `id` string of a serialized object.
fn object_id_of(val: &serde_json::Value) -> Result<Id, BackendSetError<MemoryError>> {
    match val.get("id").and_then(serde_json::Value::as_str) {
        Some(id) if !id.is_empty() => Ok(Id::from(id)),
        _ => Err(BackendSetError::Other(MemoryError::new(
            "insert_object: object has no non-empty `id` string",
        ))),
    }
}

/// `alreadyExists` when `id` is already stored for `type_name` in
/// `account_id`.
fn reject_taken_id(
    inner: &Inner,
    type_name: &'static str,
    account_id: &Id,
    id: &Id,
) -> Result<(), BackendSetError<MemoryError>> {
    if inner
        .objects_ref(type_name, account_id.as_ref())
        .is_some_and(|m| m.contains_key(id))
    {
        return Err(BackendSetError::SetError(Box::new(
            SetError::new(SetErrorType::AlreadyExists).with_existing_id(id.clone()),
        )));
    }
    Ok(())
}

fn insert_created(
    inner: &mut Inner,
    type_name: &'static str,
    account_id: &Id,
    server_id: &Id,
    val: serde_json::Value,
    defer: bool,
) -> Result<(), BackendSetError<MemoryError>> {
    check_metadata_create(inner, type_name, &val)?;

    // `ChatContact` uniqueness contract on create: at most
    // one ChatContact per `identity`, compared octet for octet.
    if type_name == "ChatContact" {
        let existing = inner
            .objects_ref(type_name, account_id.as_ref())
            .and_then(|m| {
                m.iter()
                    .find(|(_, c)| c.get("identity") == val.get("identity"))
            })
            .map(|(id, _)| id.clone());
        if let Some(existing) = existing {
            return Err(BackendSetError::SetError(Box::new(
                SetError::new(SetErrorType::AlreadyExists).with_existing_id(existing),
            )));
        }
    }

    // `CustomEmoji` uniqueness contract on create.
    if type_name == "CustomEmoji"
        && !defer
        && let Some(existing) = emoji_name_holder(inner, account_id, &val, None)
    {
        return Err(BackendSetError::SetError(Box::new(
            SetError::new(SetErrorType::AlreadyExists).with_existing_id(existing),
        )));
    }

    // `CustomEmoji` caps on create. The count is cross-object, so an
    // atomic scope leaves it to `final_state_failures`; the image size is
    // the emoji's own.
    if type_name == "CustomEmoji" {
        let limits = inner.limits_override.unwrap_or_default();
        let space_full = !defer
            && limits.max_custom_emoji_per_space.is_some_and(|max| {
                emoji_scope(&val).is_some_and(|space| {
                    emoji_count_in_space(inner, account_id.as_ref(), &space) >= u64::from(max)
                })
            });
        if space_full {
            return Err(over_quota_error(crate::emoji::TOO_MANY_EMOJI));
        }
        if emoji_blob_over_cap(inner, account_id, &val, &limits) {
            return Err(over_quota_error(crate::emoji::EMOJI_TOO_LARGE));
        }
    }

    let reply_parent = if type_name == "Message" {
        stored_reply_parent(inner, account_id.as_ref(), &val)
    } else {
        None
    };
    inner.require_account(account_id.as_ref())?;
    let new_state = inner.bump_state(type_name, account_id.as_ref());
    inner
        .objects_mut(type_name, account_id.as_ref())
        .insert(server_id.clone(), val);
    inner
        .change_log_mut(type_name, account_id.as_ref())
        .push(ChangeEntry {
            new_state,
            created: vec![server_id.clone()],
            updated: vec![],
            destroyed: vec![],
            restored: vec![],
            updated_props: None,
        });
    record_thread_count_changes(
        inner,
        account_id.as_ref(),
        reply_parent.into_iter().collect(),
    );
    Ok(())
}

/// draft-ietf-jmap-metadata-05 §3.2 checks for a created object `val` of
/// type `type_name`: rules 1 to 3 on its metadata properties, then rule 4
/// on the stored value. Types without the -05 properties pass unchecked.
fn check_metadata_create(
    inner: &Inner,
    type_name: &'static str,
    val: &serde_json::Value,
) -> Result<(), BackendSetError<MemoryError>> {
    let (Some(type_name), Some(obj)) = (metadata_type_name(type_name), val.as_object()) else {
        return Ok(());
    };
    let entry: serde_json::Map<String, serde_json::Value> = obj
        .iter()
        .filter(|(k, _)| is_metadata_property(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if let Some(info) = inner.check_metadata_set(type_name, SetKind::Create, &entry, None)? {
        check_metadata_depth(&entry, obj, &info)
            .map_err(|e| invalid_metadata_property(e.property(), e.description()))?;
    }
    Ok(())
}

/// Remove Message `id` and unpin it from its Chat under the same lock.
///
/// draft-atwood-jmap-chat-00 §Chat `pinnedMessageIds`: "When a pinned
/// Message is hard-deleted, the server MUST remove its id from this
/// list." Bumps `Chat` state when a pin is removed, and records the
/// `replyTo` parent's `replyCount` change; the caller records the
/// `Message` destroy. Returns whether the Message existed.
fn hard_delete_message(inner: &mut Inner, account_id: &str, id: &Id) -> bool {
    // chat-00 §Message (decision 22): a hard-deleted Message keeps no
    // versions, whatever removed it (destroy, expiry, burn on read).
    inner.purge_message_history(&Id::from(account_id), id);
    let Some(msg) = inner.objects_mut("Message", account_id).remove(id) else {
        return false;
    };
    let reply_parent = stored_reply_parent(inner, account_id, &msg);
    record_thread_count_changes(inner, account_id, reply_parent.into_iter().collect());
    let Some(chat_id) = msg.get("chatId").and_then(|v| v.as_str()).map(Id::from) else {
        return true;
    };
    let unpinned = inner
        .objects_mut("Chat", account_id)
        .get_mut(&chat_id)
        .and_then(|chat| chat.get_mut("pinnedMessageIds")?.as_array_mut())
        .is_some_and(|pins| {
            let before = pins.len();
            pins.retain(|v| v.as_str() != Some(id.as_ref()));
            pins.len() != before
        });
    if unpinned {
        let new_state = inner.bump_state("Chat", account_id);
        inner.change_log_mut("Chat", account_id).push(ChangeEntry {
            new_state,
            created: vec![],
            updated: vec![chat_id],
            destroyed: vec![],
            restored: vec![],
            updated_props: None,
        });
    }
    true
}

/// The still-stored Message that `msg`'s `replyTo` names, whose
/// `replyCount` ("Count of messages in this chat with `replyTo` equal to
/// this message's `id`", draft-atwood-jmap-chat-00 §Message) changes when
/// `msg` is created or destroyed.
fn stored_reply_parent(inner: &Inner, account_id: &str, msg: &serde_json::Value) -> Option<Id> {
    let parent = Id::from(msg.get("replyTo")?.as_str()?);
    inner
        .objects_ref("Message", account_id)?
        .contains_key(&parent)
        .then_some(parent)
}

/// Thread roots whose `unreadReplyCount` differs between `ReadPosition`
/// `old` and `new` (draft-atwood-jmap-chat-00 §Message: "Count of
/// replies to this message received after the owner's
/// `ReadPosition.lastReadMessageId` in this Chat", only when
/// "`threadRootId` is absent"). A reply is unread when the owner did not
/// send it (`senderId` is not the accountId) and its id sorts after
/// `lastReadMessageId`, or always when that is absent, as
/// `fill_reply_counts` computes it.
fn roots_with_unread_change(
    inner: &Inner,
    account_id: &str,
    old: &serde_json::Value,
    new: &serde_json::Value,
) -> Vec<Id> {
    let last_read = |rp: &serde_json::Value| {
        rp.get("lastReadMessageId")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    };
    let (old_read, new_read) = (last_read(old), last_read(new));
    if old_read == new_read {
        return Vec::new();
    }
    let chat_id = new.get("chatId");
    let Some(msgs) = inner.objects_ref("Message", account_id) else {
        return Vec::new();
    };
    let unread = |read: &Option<String>, id: &str| read.as_deref().is_none_or(|l| id > l);
    let mut roots: Vec<Id> = Vec::new();
    for (id, reply) in msgs {
        if reply.get("chatId") != chat_id
            || reply.get("senderId").and_then(|v| v.as_str()) == Some(account_id)
            || unread(&old_read, id.as_ref()) == unread(&new_read, id.as_ref())
        {
            continue;
        }
        let Some(parent) = reply.get("replyTo").and_then(|v| v.as_str()).map(Id::from) else {
            continue;
        };
        let is_root = msgs
            .get(&parent)
            .is_some_and(|p| p.get("threadRootId").is_none_or(serde_json::Value::is_null));
        if is_root && !roots.contains(&parent) {
            roots.push(parent);
        }
    }
    roots
}

/// Record `ids` as updated Messages because a server-computed thread
/// count changed (see "State and change log" on
/// [`ChatStore::create_object`]). A no-op when `ids` is empty or
/// `supportsThreads` is off, since the counts are then not returned.
fn record_thread_count_changes(inner: &mut Inner, account_id: &str, ids: Vec<Id>) {
    if ids.is_empty() || !inner.limits_override.unwrap_or_default().supports_threads {
        return;
    }
    let new_state = inner.bump_state("Message", account_id);
    inner
        .change_log_mut("Message", account_id)
        .push(ChangeEntry {
            new_state,
            created: vec![],
            updated: ids,
            destroyed: vec![],
            restored: vec![],
            updated_props: None,
        });
}

/// Destroy every channel Chat of Space `space_id`, and their Messages.
///
/// draft-atwood-jmap-chat-00 §Destroying a Space: "Cascades to all
/// channel Chats and their Messages. Hard-deletes all records; no
/// tombstones are retained." Records one `Chat` and one `Message`
/// change entry when anything was removed. The caller holds the lock
/// that destroyed the Space, so the cascade is atomic with it.
fn destroy_space_channels(inner: &mut Inner, account_id: &str, space_id: &Id) {
    let chat_ids: Vec<Id> = inner
        .objects_ref("Chat", account_id)
        .map(|chats| {
            chats
                .keys()
                .filter(|id| channel_belongs_to_space(inner, account_id, id, space_id))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if chat_ids.is_empty() {
        return;
    }
    let message_ids: Vec<Id> = chat_ids
        .iter()
        .flat_map(|chat_id| scan_messages_in_chat(inner, account_id, chat_id))
        .collect();
    let msgs = inner.objects_mut("Message", account_id);
    for msg_id in &message_ids {
        msgs.remove(msg_id);
    }
    let chats = inner.objects_mut("Chat", account_id);
    for chat_id in &chat_ids {
        chats.remove(chat_id);
    }
    destroy_read_positions(inner, account_id, &chat_ids);
    let new_state = inner.bump_state("Chat", account_id);
    inner.change_log_mut("Chat", account_id).push(ChangeEntry {
        new_state,
        created: vec![],
        updated: vec![],
        destroyed: chat_ids,
        restored: vec![],
        updated_props: None,
    });
    if !message_ids.is_empty() {
        let new_state = inner.bump_state("Message", account_id);
        inner
            .change_log_mut("Message", account_id)
            .push(ChangeEntry {
                new_state,
                created: vec![],
                updated: vec![],
                destroyed: message_ids,
                restored: vec![],
                updated_props: None,
            });
    }
}

/// Apply a [`SpacePatchOp`] sequence to the in-memory Space store.
///
/// This is the implementation core of
/// [`ChatSpaces::apply_space_patch`], whose trait method locks the
/// `Inner` mutex before invoking it. Permission gating and
/// role-position hierarchy resolve against the owner's member entry
/// `account_id` (draft-atwood-jmap-chat-00 §Terminology).
///
/// See `bd:JMAP-g7wu.2.4.3` for the acceptance criteria this
/// implements (criteria 1, 2, 4, 5, 6).
fn apply_space_patch_impl(
    inner: &mut Inner,
    account_id: &Id,
    space_id: &Id,
    ops: Vec<SpacePatchOp>,
) -> Result<Vec<OpResult>, BackendSetError<MemoryError>> {
    // Confirm the target Space exists before doing any work.
    if !inner
        .objects_ref("Space", account_id.as_ref())
        .is_some_and(|m| m.contains_key(space_id))
    {
        return Err(BackendSetError::SetError(Box::new(SetError::new(
            SetErrorType::NotFound,
        ))));
    }

    // ---------------------------------------------------------------
    // Pre-validation: policy checks that, on failure, reject the WHOLE patch with a
    // single `forbidden` SetError. Per criterion 6 of
    // bd:JMAP-g7wu.2.4.3: "if any op in the patch is forbidden, the
    // WHOLE update for that Space id is rejected."
    //
    // Other failure shapes (NotFound on a non-existent role id,
    // InvalidProperties on a malformed payload) keep the legacy
    // per-op outcome — those are structural, not policy.
    // ---------------------------------------------------------------
    let protect_last_admin = inner.protect_last_admin;
    // Snapshot the Space for pre-validation reads.
    let space_snapshot = inner
        .objects_ref("Space", account_id.as_ref())
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| {
            BackendSetError::SetError(Box::new(SetError::new(SetErrorType::NotFound)))
        })?;
    let everyone = inner.everyone_in(&space_snapshot).clone();

    if let Err(e) = validate_space_patch_ops(
        &space_snapshot,
        account_id,
        &ops,
        protect_last_admin,
        &everyone,
    ) {
        return Err(BackendSetError::SetError(e));
    }

    // Per-aggregate count limit check (bd:JMAP-x2gd.44 — backend-canonical
    // enforcement). The handler may have done a defense-in-depth pre-flight
    // check, but the backend MUST re-verify atomically with the mutation so
    // direct callers (admin tools, federation receivers, batch importers
    // that bypass `handle_space_set`) still see caps enforced.
    let limits = inner.limits_override.unwrap_or_default();
    if let Some(set_err) = check_count_caps(&space_snapshot, &ops, &limits) {
        return Err(BackendSetError::SetError(Box::new(set_err)));
    }

    let mut results = Vec::with_capacity(ops.len());
    let mut effects = SpacePatchEffects::default();

    // Draft §Space/set `removeMembers`: "If the member removing
    // themselves is the last member holding `"manage_space"` and other
    // members remain, leaving closes the Space: the server MUST set
    // `closedAt` ({{space}}) in the same operation." Record a leaving
    // `manage_space` holder here; the close is decided after the ops.
    // The owner removes themselves by the accountId (§Terminology).
    let leaving_space_manager = ops
        .iter()
        .any(|op| matches!(op, SpacePatchOp::RemoveMember(id) if id == account_id))
        && member_effective_permissions(&space_snapshot, account_id.as_ref(), &everyone)
            .is_some_and(|p| p.contains(&ChatPermission::ManageSpace));

    for (op_index, op) in ops.into_iter().enumerate() {
        let outcome = apply_space_patch_op(inner, account_id.as_ref(), space_id, op, &mut effects);
        results.push(OpResult {
            op_index,
            outcome: outcome.map_err(|e| *e),
        });
    }

    if leaving_space_manager && close_if_no_manager(inner, account_id, space_id, &everyone) {
        effects.space_mutated = true;
    }
    log_space_patch(inner, account_id.as_ref(), space_id, effects);
    Ok(results)
}

/// What the ops of one [`apply_space_patch_impl`] call changed, for its
/// change-log entries.
#[derive(Default)]
struct SpacePatchEffects {
    /// Whether the Space itself changed.
    space_mutated: bool,
    /// Channel Chats created.
    chats_created: Vec<Id>,
    /// Chats updated.
    chats_updated: HashSet<Id>,
    /// Channel Chats destroyed.
    chats_destroyed: Vec<Id>,
    /// Messages destroyed with their channel.
    messages_destroyed: Vec<Id>,
}

/// Apply one [`SpacePatchOp`] of [`apply_space_patch_impl`] to the Space
/// `space_id`, recording what it changed in `effects`. Returns the id the
/// op created, if any, or its [`SetError`].
fn apply_space_patch_op(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    effects: &mut SpacePatchEffects,
) -> Result<Option<Id>, Box<SetError>> {
    let space_mutated = &mut effects.space_mutated;
    match &op {
        SpacePatchOp::AddRole(_) => apply_add_role(inner, account_id, space_id, op, space_mutated),
        SpacePatchOp::RemoveRole(_) => apply_remove_role(
            inner,
            account_id,
            space_id,
            op,
            &mut effects.chats_updated,
            space_mutated,
        ),
        SpacePatchOp::UpdateRole { .. } => {
            apply_update_role(inner, account_id, space_id, op, space_mutated)
        }
        SpacePatchOp::AddMember(_) => {
            apply_add_member(inner, account_id, space_id, op, space_mutated)
        }
        SpacePatchOp::RemoveMember(_) => {
            apply_remove_member(inner, account_id, space_id, op, space_mutated)
        }
        SpacePatchOp::UpdateMember { .. } => {
            apply_update_member(inner, account_id, space_id, op, space_mutated)
        }
        SpacePatchOp::AddCategory(_)
        | SpacePatchOp::RemoveCategory(_)
        | SpacePatchOp::UpdateCategory { .. } => apply_category_op(
            inner,
            account_id,
            space_id,
            op,
            &mut effects.chats_updated,
            space_mutated,
        ),
        SpacePatchOp::AddChannel(_) => apply_add_channel(
            inner,
            account_id,
            space_id,
            op,
            &mut effects.chats_created,
            space_mutated,
        ),
        SpacePatchOp::RemoveChannel(_) => apply_remove_channel(
            inner,
            account_id,
            space_id,
            op,
            &mut effects.chats_destroyed,
            &mut effects.messages_destroyed,
            space_mutated,
        ),
        SpacePatchOp::UpdateChannel { .. } => apply_update_channel(
            inner,
            account_id,
            space_id,
            op,
            &mut effects.chats_updated,
            space_mutated,
        ),
        // `SpacePatchOp` is `#[non_exhaustive]` upstream. A
        // future-added variant cannot be matched at compile time;
        // fail closed.
        _ => Err(Box::new(
            SetError::new(SetErrorType::Forbidden).with_description(stub_description(&op)),
        )),
    }
}

/// Close the Space `space_id` (set `closedAt`) when the owner of
/// `account_id`, the last member holding `"manage_space"`, has left it and
/// other members remain (draft-atwood-jmap-chat-00 §Space/set
/// `removeMembers`). Returns whether it was closed.
fn close_if_no_manager(
    inner: &mut Inner,
    account_id: &Id,
    space_id: &Id,
    everyone: &HashSet<ChatPermission>,
) -> bool {
    let Some(space) = inner
        .objects_mut("Space", account_id.as_ref())
        .get_mut(space_id)
    else {
        return false;
    };
    let member_ids: Vec<&str> = space
        .get("members")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|m| m["id"].as_str()).collect())
        .unwrap_or_default();
    let closes = space.get("closedAt").is_none()
        && !member_ids.is_empty()
        && !member_ids.contains(&account_id.as_ref())
        && member_ids.iter().all(|m| {
            !member_effective_permissions(space, m, everyone)
                .is_some_and(|p| p.contains(&ChatPermission::ManageSpace))
        });
    if closes {
        space["closedAt"] = serde_json::Value::String(now_utc_string().into_inner());
    }
    closes
}

/// Bump the states and log the change entries for what one
/// [`apply_space_patch_impl`] call changed, and drop the `ReadPosition`s of
/// the channels it destroyed.
fn log_space_patch(inner: &mut Inner, account_id: &str, space_id: &Id, effects: SpacePatchEffects) {
    let SpacePatchEffects {
        space_mutated,
        chats_created,
        chats_updated,
        chats_destroyed,
        messages_destroyed,
    } = effects;
    // Bump state + log a change entry on the Space if any op mutated it.
    // We deliberately log one change per call rather than one per op:
    // the wire response surfaces the whole patch as a single update,
    // and one change-log entry per call keeps `Space/changes` from
    // amplifying state-token rotations unnecessarily.
    if space_mutated {
        let new_state = inner.bump_state("Space", account_id);
        inner.change_log_mut("Space", account_id).push(ChangeEntry {
            new_state,
            created: vec![],
            updated: vec![space_id.clone()],
            destroyed: vec![],
            restored: vec![],
            updated_props: None,
        });
    }

    destroy_read_positions(inner, account_id, &chats_destroyed);

    // Same batching rationale: one Chat change-log entry per call,
    // combining every channel created, updated, and destroyed by
    // this patch.
    if !chats_created.is_empty() || !chats_updated.is_empty() || !chats_destroyed.is_empty() {
        let new_state = inner.bump_state("Chat", account_id);
        // De-dup `updated` against `created` and `destroyed` so a
        // channel touched by multiple ops in the same patch surfaces
        // in only the most-impactful list (destroyed > created >
        // updated). HashSet iteration is non-deterministic; sort the
        // updated ids so the change-log entry is reproducible.
        let mut updated: Vec<Id> = chats_updated
            .into_iter()
            .filter(|id| !chats_created.contains(id) && !chats_destroyed.contains(id))
            .collect();
        updated.sort_by(|a, b| a.as_ref().cmp(b.as_ref()));
        inner.change_log_mut("Chat", account_id).push(ChangeEntry {
            new_state,
            created: chats_created,
            updated,
            destroyed: chats_destroyed,
            restored: vec![],
            updated_props: None,
        });
    }

    if !messages_destroyed.is_empty() {
        let new_state = inner.bump_state("Message", account_id);
        inner
            .change_log_mut("Message", account_id)
            .push(ChangeEntry {
                new_state,
                created: vec![],
                updated: vec![],
                destroyed: messages_destroyed,
                restored: vec![],
                updated_props: None,
            });
    }
}

/// Convert a typed [`jmap_chat_types::SpaceMetadataPatch`] into the
/// `serde_json::Map<String, Value>` shape the internal
/// [`apply_space_metadata_patch_impl`] consumes. The reference impl
/// continues to apply changes via `json_merge_patch` on a stored
/// JSON value; the typed trait surface is a public-API hygiene
/// improvement (bd:JMAP-x2gd.39) — the internal merge-patch path is
/// unchanged.
///
/// A serializer failure is a [`MemoryError`] (surfaced as `serverFail`),
/// not a panic (bd:JMAP-ic0j.38).
fn space_metadata_patch_to_map(
    patch: jmap_chat_types::SpaceMetadataPatch,
) -> Result<serde_json::Map<String, serde_json::Value>, MemoryError> {
    // The struct's derive(Serialize) already emits camelCase keys,
    // collapses `Clearable::Clear` to `null`, and skips `None`
    // fields. We just need an Object out of it.
    let value = jmap_server::serialize_value(&patch)
        .map_err(|_| MemoryError::new("SpaceMetadataPatch serialization failed"))?;
    Ok(match value {
        serde_json::Value::Object(map) => map,
        // Unreachable: SpaceMetadataPatch serializes as an object
        // (all fields are object-keyed, `extra` is `#[serde(flatten)]`
        // and `SpaceMetadataPatch` itself is a struct).
        _ => serde_json::Map::new(),
    })
}

/// Backend-canonical impl of
/// [`ChatSpaces::apply_space_metadata_patch`] for the reference
/// in-memory store (bd:JMAP-g7wu.2.4.13).
///
/// Snapshots the target Space, enforces the `manage_space` gate,
/// and applies the JSON
/// Merge Patch (RFC 7396) atomically under the inner mutex.
///
/// # Permission gate
///
/// Per draft-atwood-jmap-chat-00 §Space/set, every top-level
/// metadata field (`name`, `description`, `iconBlobId`, `isPublic`,
/// `isPubliclyPreviewable`) requires `manage_space`. The gate logic
/// mirrors [`validate_space_patch_ops`]: the caller's effective
/// permission set, keyed on the owner's member entry `account_id`
/// (draft §Terminology), must contain `manage_space`, else the whole
/// patch is rejected with [`SetErrorType::Forbidden`].
///
/// Empty patches (`patch_map.is_empty()`) are still rejected at the
/// gate when the caller lacks `manage_space`. Letting them through
/// would be a small information leak (the caller learns the Space
/// exists) without practical value — RFC 8620 §5.3 tolerates no-op
/// updates but does not REQUIRE them to bypass authorization.
///
/// # Atomicity
///
/// The lock is held across the read-check-write sequence so the
/// gate decision and the write cannot race against a concurrent
/// role-change that would invalidate the decision. This matches the
/// canonical backend-side-enforcement pattern from
/// `apply_space_patch_impl`.
fn apply_space_metadata_patch_impl(
    inner: &mut Inner,
    account_id: &Id,
    space_id: &Id,
    patch_map: serde_json::Map<String, serde_json::Value>,
) -> Result<Option<jmap_chat_types::Space>, BackendSetError<MemoryError>> {
    // Confirm the target Space exists. Surface NotFound at the
    // SetError level (per-target, NOT per-account) so the handler's
    // `notUpdated` bucket can render it.
    let space_val = inner
        .objects_ref("Space", account_id.as_ref())
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| {
            BackendSetError::SetError(Box::new(SetError::new(SetErrorType::NotFound)))
        })?;

    // Permission gate: the caller's effective permissions in the
    // Space must include `manage_space`.
    let caller_perms =
        caller_effective_permissions(&space_val, account_id, inner.everyone_in(&space_val))
            .unwrap_or_default();
    if !caller_perms.contains(&ChatPermission::ManageSpace) {
        return Err(BackendSetError::SetError(
            Box::new(SetError::new(SetErrorType::Forbidden).with_description(
                "caller lacks required permission `manage_space` to mutate Space top-level metadata",
            )),
        ));
    }

    // Empty patch is a no-op. Treat as a successful update with no
    // server-set field echo; the handler still emits an entry into
    // the `updated` map (per RFC 8620 §5.3 tolerance for no-op
    // updates). Skip the state bump and change-log entry so a no-op
    // does not rotate the Space type's state token.
    if patch_map.is_empty() {
        return Ok(None);
    }

    // Apply the merge patch in place. The wire-shape JSON object is
    // canonical for in-memory storage (extras-preservation policy);
    // the patch keys have already been filtered to METADATA_FIELDS
    // and the registered extension properties by the handler.
    //
    // A `MergePatchError::DepthExceeded` return (bd:JMAP-wlip.1) surfaces
    // as `SetErrorType::InvalidPatch` — the depth cap is a DoS guard,
    // never fires on legitimate JMAP `/set update` shapes. `current` is a
    // local owned clone of `space_val`, so a partially-applied patch on
    // error is discarded without touching the storage map.
    let mut current = space_val;
    if let Err(MergePatchError::DepthExceeded) =
        json_merge_patch(&mut current, serde_json::Value::Object(patch_map))
    {
        return Err(BackendSetError::SetError(Box::new(
            SetError::new(SetErrorType::InvalidPatch)
                .with_description("patch nesting exceeds server limit"),
        )));
    }

    let new_state = inner.bump_state("Space", account_id.as_ref());
    inner
        .objects_mut("Space", account_id.as_ref())
        .insert(space_id.clone(), current);
    inner
        .change_log_mut("Space", account_id.as_ref())
        .push(ChangeEntry {
            new_state,
            created: vec![],
            updated: vec![space_id.clone()],
            destroyed: vec![],
            restored: vec![],
            updated_props: None,
        });

    // Return `None` to match the `update_object` contract: no
    // server-set field echo beyond what the client requested.
    Ok(None)
}

/// Apply one Category-family [`SpacePatchOp`] to the in-memory Space.
///
/// Per draft-atwood-jmap-chat-00 §Space/set:
/// - `addCategories`: assigns a fresh `CategoryId` and pushes the category
///   into `space.categories`. If the entry's `channelIds` list references
///   channels of the Space, those channels' `categoryId` is updated and
///   they leave their previous category or `uncategorizedChannelIds`.
/// - `removeCategories`: removes the named category. Channels currently
///   pointing at that category have their `categoryId` cleared and are
///   appended to `space.uncategorizedChannelIds` (cascade per §Space/set L1292).
/// - `updateCategories`: applies the per-field patch. A `channelIds`
///   wholesale-replacement updates each channel's `categoryId` to match:
///   channels that left the list get `categoryId = None` and join
///   `uncategorizedChannelIds`; channels that joined the list get
///   `categoryId = Some(this category)` and leave their previous
///   category or `uncategorizedChannelIds`.
///
/// All cross-reference updates use the same in-memory Chat store so the
/// Space-side `categories[].channel_ids` and the Chat-side `categoryId`
/// stay consistent. Every channel whose `categoryId` changes here is
/// also pushed into the caller's `chats_updated` set so the post-loop
/// bookkeeping in `apply_space_patch` emits a `Chat/changes` entry for
/// the cascade (bd:JMAP-g7wu.2.4.9).
fn apply_category_op(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    chats_updated: &mut HashSet<Id>,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    // The Space exists (the caller verified). Pull it out as a typed
    // value, apply the mutation, write it back.
    let mut space_val = stored_space(inner, account_id, space_id)?;
    let categories: &mut Vec<serde_json::Value> = space_val
        .get_mut("categories")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(categories_not_array)?;

    let assigned_id = match op {
        SpacePatchOp::AddCategory(cat) => Some(add_category(
            inner,
            account_id,
            space_id,
            cat,
            categories,
            chats_updated,
        )?),
        SpacePatchOp::RemoveCategory(target_id) => {
            remove_category(
                inner,
                account_id,
                space_id,
                &target_id,
                categories,
                chats_updated,
            )?;
            None
        }
        SpacePatchOp::UpdateCategory { id, patch } => {
            update_category(
                inner,
                (account_id, space_id),
                &id,
                patch,
                categories,
                chats_updated,
            )?;
            None
        }

        // Caller filters non-category ops out before reaching this helper.
        _ => unreachable!("apply_category_op called with non-category variant"),
    };
    *space_mutated = true;

    Ok(assigned_id)
}

/// A clone of the stored Space `space_id`, or `notFound`.
fn stored_space(
    inner: &Inner,
    account_id: &str,
    space_id: &Id,
) -> Result<serde_json::Value, Box<SetError>> {
    inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| Box::new(SetError::new(SetErrorType::NotFound)))
}

/// The `forbidden` [`SetError`] for a stored Space whose `categories` is
/// not an array.
fn categories_not_array() -> SetError {
    SetError::new(SetErrorType::Forbidden)
        .with_description("internal: Space.categories not an array")
}

/// The `invalidProperties` [`SetError`] for a category `channelIds` entry
/// `ch_id` that is not a channel of the Space.
fn not_a_space_channel(ch_id: &Id) -> Box<SetError> {
    Box::new(
        SetError::new(SetErrorType::InvalidProperties)
            .with_properties(vec!["channelIds".to_owned()])
            .with_description(format!(
                "channelId {} is not a channel of this Space",
                ch_id.as_ref()
            )),
    )
}

/// The `notFound` [`SetError`] for a category `id` the Space lacks, or the
/// position of the category in `categories`.
fn category_position(categories: &[serde_json::Value], id: &Id) -> Result<usize, Box<SetError>> {
    categories
        .iter()
        .position(|v| v.get("id").and_then(|s| s.as_str()) == Some(id.as_ref()))
        .ok_or_else(|| {
            Box::new(
                SetError::new(SetErrorType::NotFound)
                    .with_description(format!("category {} not found", id.as_ref())),
            )
        })
}

/// `addCategories` for [`apply_category_op`]: store `cat` under a fresh
/// id, which is returned, and move its channels into it. `categories` are
/// the Space's categories before the op.
fn add_category(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    cat: jmap_chat_types::CategoryCreate,
    categories: &[serde_json::Value],
    chats_updated: &mut HashSet<Id>,
) -> Result<Id, Box<SetError>> {
    // Mint a fresh CategoryId (draft §Space/set `addCategories`:
    // "Server assigns ULIDs").
    let new_id = inner.mint_id();
    // The draft leaves the default `position` open; an entry without
    // one is appended after the highest existing category position.
    let position = cat.position.unwrap_or_else(|| {
        categories
            .iter()
            .filter_map(|c| c.get("position").and_then(serde_json::Value::as_u64))
            .max()
            .map_or(0, |max| max.saturating_add(1))
    });

    // Validate every channel id in the entry's channel_ids refers
    // to an existing Chat with kind=channel and space_id matching
    // this Space. The spec says "channelIds (String[])" without
    // strict validation language, but accepting nonexistent ids
    // would create dangling references on the Space side.
    if let Some(ch_id) = cat
        .channel_ids
        .iter()
        .find(|ch_id| !channel_belongs_to_space(inner, account_id, ch_id, space_id))
    {
        return Err(not_a_space_channel(ch_id));
    }

    // Re-fetch space_val + categories after the validation borrows
    // (channel_belongs_to_space took an immutable inner borrow).
    let mut space_val = stored_space(inner, account_id, space_id)?;

    // Set each named channel's category_id and pull it out of
    // uncategorized_channel_ids if present. Every channel whose
    // categoryId changes is recorded so Chat/changes sees the
    // cascade (bd:JMAP-g7wu.2.4.9).
    let owned_channel_ids: Vec<Id> = cat.channel_ids.clone();
    for ch_id in &owned_channel_ids {
        set_channel_category(inner, account_id, ch_id, Some(&new_id));
        chats_updated.insert(ch_id.clone());
    }
    if let Some(unc) = space_val
        .get_mut("uncategorizedChannelIds")
        .and_then(|v| v.as_array_mut())
    {
        unc.retain(|v| {
            v.as_str()
                .is_none_or(|s| !owned_channel_ids.iter().any(|id| id.as_ref() == s))
        });
    }
    let cats = space_val
        .get_mut("categories")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(categories_not_array)?;
    remove_from_categories(cats, &owned_channel_ids);
    let channel_ids = owned_channel_ids
        .iter()
        .map(|id| serde_json::Value::from(id.as_ref()))
        .collect();
    let mut stored = cat.extra;
    stored.insert("id".to_owned(), serde_json::Value::from(new_id.as_ref()));
    stored.insert("name".to_owned(), serde_json::Value::String(cat.name));
    stored.insert("position".to_owned(), serde_json::Value::from(position));
    stored.insert(
        "channelIds".to_owned(),
        serde_json::Value::Array(channel_ids),
    );
    cats.push(serde_json::Value::Object(stored));

    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);
    Ok(new_id)
}

/// `removeCategories` for [`apply_category_op`]: drop the category
/// `target_id` and move its channels to `uncategorizedChannelIds`.
/// `categories` are the Space's categories before the op.
fn remove_category(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    target_id: &Id,
    categories: &[serde_json::Value],
    chats_updated: &mut HashSet<Id>,
) -> Result<(), Box<SetError>> {
    // Find the category. Cascade: every channel currently in this
    // category gets its category_id cleared and is appended to
    // uncategorized. Per draft §Space/set L1292.
    let pos = category_position(categories, target_id)?;
    // The stored channel_ids on the category mirror the Chats'
    // category_id; scan Chats to be safe (Space-side could drift).
    let scanned: Vec<Id> = scan_channels_in_category(inner, account_id, target_id);

    // Drop the category and append channels to uncategorized.
    let mut space_val = stored_space(inner, account_id, space_id)?;
    let cats = space_val
        .get_mut("categories")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(categories_not_array)?;
    cats.remove(pos);

    let unc = space_val
        .get_mut("uncategorizedChannelIds")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| {
            SetError::new(SetErrorType::Forbidden)
                .with_description("internal: Space.uncategorizedChannelIds not an array")
        })?;
    for ch_id in &scanned {
        unc.push(serde_json::Value::String(ch_id.as_ref().to_owned()));
    }
    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);

    // Clear each scanned channel's category_id pointer.
    // Every cleared channel is recorded so Chat/changes sees
    // the cascade (bd:JMAP-g7wu.2.4.9).
    for ch_id in &scanned {
        set_channel_category(inner, account_id, ch_id, None);
        chats_updated.insert(ch_id.clone());
    }
    Ok(())
}

/// `updateCategories` for [`apply_category_op`]: apply `patch` to the
/// category `id` of the Space `space.1` in account `space.0`. A
/// `channelIds` replacement moves the channels that left it to
/// `uncategorizedChannelIds` and those that joined it out of where they
/// were. `categories` are the Space's categories before the op.
fn update_category(
    inner: &mut Inner,
    space: (&str, &Id),
    id: &Id,
    patch: jmap_chat_types::CategoryPatch,
    categories: &[serde_json::Value],
    chats_updated: &mut HashSet<Id>,
) -> Result<(), Box<SetError>> {
    use jmap_chat_types::Category;
    let (account_id, space_id) = space;

    // Find the category.
    let pos = category_position(categories, id)?;

    // Deserialize, apply the patch, re-serialize.
    let mut cat: Category = serde_json::from_value(categories[pos].clone()).map_err(|e| {
        SetError::new(SetErrorType::Forbidden)
            .with_description(format!("internal: deserialize Category: {e}"))
    })?;

    if let Some(name) = patch.name {
        cat.name = name;
    }
    if let Some(position) = patch.position {
        cat.position = position;
    }

    // Wholesale channel_ids replacement requires cross-reference
    // bookkeeping on the channels.
    let Some(new_ids) = patch.channel_ids else {
        // Only metadata changed; write back the category.
        return write_category(inner, space, pos, &cat, &[], &[]);
    };
    // Validate every new id is a channel of this Space.
    if let Some(ch_id) = new_ids
        .iter()
        .find(|ch_id| !channel_belongs_to_space(inner, account_id, ch_id, space_id))
    {
        return Err(not_a_space_channel(ch_id));
    }

    let old_ids = cat.channel_ids.clone();

    // Channels in old but not in new: clear category_id and
    // append to uncategorized.
    let removed: Vec<&Id> = old_ids.iter().filter(|o| !new_ids.contains(o)).collect();
    // Channels in new but not in old: set category_id to this
    // category and remove from uncategorized.
    let added: Vec<&Id> = new_ids.iter().filter(|n| !old_ids.contains(n)).collect();

    cat.channel_ids = new_ids.clone();
    write_category(inner, space, pos, &cat, &removed, &added)?;

    // Update each channel's category_id. Every channel
    // whose categoryId changed is recorded so Chat/changes
    // sees the cascade (bd:JMAP-g7wu.2.4.9).
    for ch_id in &removed {
        set_channel_category(inner, account_id, ch_id, None);
        chats_updated.insert((*ch_id).clone());
    }
    for ch_id in &added {
        set_channel_category(inner, account_id, ch_id, Some(id));
        chats_updated.insert((*ch_id).clone());
    }
    Ok(())
}

/// Store `cat` as the category at `pos` of the Space `space.1` in account
/// `space.0`, appending the channels `removed` from it to
/// `uncategorizedChannelIds` and taking those `added` to it out of there
/// and out of every other category. With both empty only the category
/// changes.
fn write_category(
    inner: &mut Inner,
    space: (&str, &Id),
    pos: usize,
    cat: &jmap_chat_types::Category,
    removed: &[&Id],
    added: &[&Id],
) -> Result<(), Box<SetError>> {
    let (account_id, space_id) = space;
    // Mutate Space first (uncategorized list).
    let mut space_val = stored_space(inner, account_id, space_id)?;
    if let Some(unc) = space_val
        .get_mut("uncategorizedChannelIds")
        .and_then(|v| v.as_array_mut())
    {
        for ch_id in removed {
            unc.push(serde_json::Value::String(ch_id.as_ref().to_owned()));
        }
        unc.retain(|v| {
            v.as_str()
                .is_none_or(|s| !added.iter().any(|id| id.as_ref() == s))
        });
    }
    // Write back the updated category.
    let cats = space_val
        .get_mut("categories")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(categories_not_array)?;
    remove_from_categories(cats, added);
    cats[pos] = serde_json::to_value(cat).map_err(|e| {
        SetError::new(SetErrorType::Forbidden)
            .with_description(format!("internal: serialize Category: {e}"))
    })?;
    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);
    Ok(())
}

/// Apply one [`SpacePatchOp::AddChannel`] to the in-memory Space.
///
/// Per draft-atwood-jmap-chat-00 §Space/set `addChannels` (L1280):
/// - The server creates a Chat record of `kind: "channel"` with
///   `spaceId` set to this Space's id and a fresh server-assigned id.
/// - If `categoryId` is provided, validate that the named category
///   exists on this Space; append the new channel's id to that
///   category's `channelIds` array.
/// - If `categoryId` is absent, append the new channel's id to the
///   Space's `uncategorizedChannelIds` array.
/// - `name` is required; `position` and `topic` are optional.
///   `slowModeSeconds` and `permissionOverrides` are server-managed
///   and start absent (the spec does not allow the client to set them
///   at create time — those flow through `updateChannels` later).
fn apply_add_channel(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    chats_created: &mut Vec<Id>,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    use jmap_chat_types::ChannelCreate;

    let create: ChannelCreate = match op {
        SpacePatchOp::AddChannel(c) => c,
        _ => unreachable!("apply_add_channel called with non-AddChannel variant"),
    };

    // If categoryId is provided, verify the category exists on this Space.
    // This must happen before any mutation so a bad categoryId is a clean
    // rejection rather than a half-applied side effect.
    if let Some(cat_id) = &create.category_id {
        check_space_category(inner, account_id, space_id, cat_id)?;
    }

    // Mint a fresh channel Chat id.
    let new_id = inner.mint_id();
    let category_id = create.category_id.clone();
    let chat_obj = new_channel_object(&new_id, space_id, create);
    inner
        .objects_mut("Chat", account_id)
        .insert(new_id.clone(), serde_json::Value::Object(chat_obj));

    // Update Space-side cross-references. Re-fetch the Space because
    // the validation borrow above was released, and the `objects_mut`
    // on "Chat" above invalidated any earlier borrow regardless.
    let mut space_val = inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;
    // Append the new channel id to its category's channelIds, or to
    // uncategorizedChannelIds.
    place_channel(&mut space_val, &new_id, category_id.as_ref())?;
    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);

    chats_created.push(new_id.clone());
    *space_mutated = true;
    Ok(Some(new_id))
}

/// The stored Chat record for the channel `new_id` of the Space `space_id`
/// that an `addChannels` entry `create` describes.
///
/// Required fields per `Chat`:
///   id, kind, createdAt, unreadCount, pinnedMessageIds, muted,
///   receiveTypingIndicators
/// Channel-specific: spaceId, name, categoryId?, position?, topic?
/// Defaults for muted (false) and receiveTypingIndicators (true)
/// match the values used by Chat/set create at chat.rs:266-273.
fn new_channel_object(
    new_id: &Id,
    space_id: &Id,
    create: jmap_chat_types::ChannelCreate,
) -> serde_json::Map<String, serde_json::Value> {
    let now = now_utc_string();
    let mut chat_obj = serde_json::Map::new();
    chat_obj.insert(
        "id".to_owned(),
        serde_json::Value::String(new_id.as_ref().to_owned()),
    );
    chat_obj.insert(
        "kind".to_owned(),
        serde_json::Value::String("channel".to_owned()),
    );
    chat_obj.insert(
        "createdAt".to_owned(),
        serde_json::Value::String(now.into_inner()),
    );
    chat_obj.insert("unreadCount".to_owned(), serde_json::Value::from(0u64));
    chat_obj.insert(
        "pinnedMessageIds".to_owned(),
        serde_json::Value::Array(vec![]),
    );
    chat_obj.insert("muted".to_owned(), serde_json::Value::Bool(false));
    chat_obj.insert(
        "receiveTypingIndicators".to_owned(),
        serde_json::Value::Bool(true),
    );
    chat_obj.insert(
        "spaceId".to_owned(),
        serde_json::Value::String(space_id.as_ref().to_owned()),
    );
    chat_obj.insert("name".to_owned(), serde_json::Value::String(create.name));
    if let Some(cat_id) = &create.category_id {
        chat_obj.insert(
            "categoryId".to_owned(),
            serde_json::Value::String(cat_id.as_ref().to_owned()),
        );
    }
    if let Some(pos) = create.position {
        chat_obj.insert("position".to_owned(), serde_json::Value::from(pos));
    }
    if let Some(topic) = create.topic {
        chat_obj.insert("topic".to_owned(), serde_json::Value::String(topic));
    }
    chat_obj
}

/// Apply one [`SpacePatchOp::RemoveChannel`] to the in-memory Space.
///
/// Per draft-atwood-jmap-chat-00 §Space/set L1283: removeChannels
/// "Cascades to all Messages in those channels." This implementation:
///
/// 1. Verifies the named id refers to a channel-kind Chat with
///    `spaceId` matching this Space. Any other id is `notFound`.
/// 2. Destroys the Chat record itself.
/// 3. Scans the Message store for every Message whose `chatId` matches
///    the removed channel; destroys each one.
/// 4. Removes the channel id from the Space's `uncategorizedChannelIds`
///    and from any category's `channelIds` it appears in.
///
/// All four steps run within the single mutex hold inherited from
/// `apply_space_patch`, so the Chat removal, the Message cascade, and
/// the Space-side bookkeeping are atomic with respect to other
/// `MemoryBackend` callers.
fn apply_remove_channel(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    chats_destroyed: &mut Vec<Id>,
    messages_destroyed: &mut Vec<Id>,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    let target_id: Id = match op {
        SpacePatchOp::RemoveChannel(id) => id,
        _ => unreachable!("apply_remove_channel called with non-RemoveChannel variant"),
    };

    // Confirm the id names a channel-kind Chat of this Space.
    if !channel_belongs_to_space(inner, account_id, &target_id, space_id) {
        return Err(Box::new(
            SetError::new(SetErrorType::NotFound).with_description(format!(
                "channel {} is not a channel of this Space",
                target_id.as_ref()
            )),
        ));
    }

    // Cascade Messages first so a half-completed run leaves Messages
    // referring to a still-extant Chat rather than orphaned Messages
    // pointing at a vanished Chat. (We are inside a single mutex hold
    // so partial visibility is internal, but the ordering preserves
    // referential integrity for tests that grep mid-run state.)
    let cascade_ids = scan_messages_in_chat(inner, account_id, &target_id);
    if !cascade_ids.is_empty() {
        let msg_map = inner.objects_mut("Message", account_id);
        for msg_id in &cascade_ids {
            msg_map.remove(msg_id);
        }
        messages_destroyed.extend(cascade_ids);
    }

    // Destroy the Chat record.
    inner.objects_mut("Chat", account_id).remove(&target_id);

    // Remove the channel id from Space-side cross-references.
    let mut space_val = inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;

    if let Some(unc) = space_val
        .get_mut("uncategorizedChannelIds")
        .and_then(|v| v.as_array_mut())
    {
        unc.retain(|v| v.as_str() != Some(target_id.as_ref()));
    }
    if let Some(cats) = space_val
        .get_mut("categories")
        .and_then(|v| v.as_array_mut())
    {
        for cat in cats.iter_mut() {
            if let Some(ch_ids) = cat.get_mut("channelIds").and_then(|v| v.as_array_mut()) {
                ch_ids.retain(|v| v.as_str() != Some(target_id.as_ref()));
            }
        }
    }
    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);

    chats_destroyed.push(target_id);
    *space_mutated = true;
    Ok(None)
}

/// Apply one [`SpacePatchOp::UpdateChannel`] to the in-memory Space.
///
/// Per draft-atwood-jmap-chat-00 §Space/set L1286: `updateChannels`
/// patches one of `name`, `topic`, `categoryId`, `position`,
/// `slowModeSeconds`, `permissionOverrides`. The nullable fields use
/// [`jmap_chat_types::Clearable`] semantics: `null` clears
/// and absence leaves unchanged.
///
/// `categoryId` changes additionally maintain Space-side cross-references:
/// the channel id is removed from its previous category's `channelIds`
/// (or from `uncategorizedChannelIds`) and added to the new category's
/// `channelIds` (or to `uncategorizedChannelIds` when cleared). The new
/// category, if any, must already exist on this Space — otherwise the
/// op fails with `invalidProperties` on `categoryId`.
fn apply_update_channel(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    chats_updated: &mut HashSet<Id>,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    use jmap_chat_types::ChannelPatch;
    use jmap_chat_types::Clearable;

    let (id, patch): (Id, ChannelPatch) = match op {
        SpacePatchOp::UpdateChannel { id, patch } => (id, patch),
        _ => unreachable!("apply_update_channel called with non-UpdateChannel variant"),
    };

    // Confirm the id names a channel-kind Chat of this Space.
    if !channel_belongs_to_space(inner, account_id, &id, space_id) {
        return Err(Box::new(
            SetError::new(SetErrorType::NotFound).with_description(format!(
                "channel {} is not a channel of this Space",
                id.as_ref()
            )),
        ));
    }

    // If categoryId is changing to a non-null value, validate that the
    // target category exists on this Space before mutating anything.
    // A null categoryId (Clearable::Clear) does not need this check.
    if let Some(Clearable::Set(new_cat)) = &patch.category_id {
        check_space_category(inner, account_id, space_id, new_cat)?;
    }

    // Apply the patch to the Chat record. We collect categoryId before
    // mutation so the Space-side cross-reference update below knows
    // both the old and new pointers.
    let old_category_id: Option<Id> = inner
        .objects_ref("Chat", account_id)
        .and_then(|m| m.get(&id))
        .and_then(|v| v.get("categoryId"))
        .and_then(|c| c.as_str())
        .map(Id::from);

    let category_id = {
        let chat_map = inner.objects_mut("Chat", account_id);
        let Some(chat_val) = chat_map.get_mut(&id) else {
            // We just confirmed existence via channel_belongs_to_space;
            // this is unreachable in single-thread execution.
            return Err(Box::new(SetError::new(SetErrorType::NotFound)));
        };
        let serde_json::Value::Object(obj) = chat_val else {
            return Err(Box::new(
                SetError::new(SetErrorType::Forbidden)
                    .with_description("internal: Chat record not a JSON object"),
            ));
        };
        patch_channel_record(obj, patch)?
    };

    // Maintain Space-side cross-references for categoryId changes.
    if let Some(category_id) = category_id {
        let new_category_id: Option<Id> = match category_id {
            Clearable::Set(c) => Some(c),
            Clearable::Clear => None,
        };

        // Only do bookkeeping if the assignment actually changed —
        // a no-op same-category update should not shuffle arrays.
        if old_category_id != new_category_id {
            let mut space_val = inner
                .objects_ref("Space", account_id)
                .and_then(|m| m.get(space_id))
                .cloned()
                .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;

            // Remove from previous home.
            unplace_channel(&mut space_val, &id, old_category_id.as_ref());
            // Add to new home.
            place_channel(&mut space_val, &id, new_category_id.as_ref())?;

            inner
                .objects_mut("Space", account_id)
                .insert(space_id.clone(), space_val);
            *space_mutated = true;
        }
    }

    chats_updated.insert(id);
    Ok(None)
}

/// Apply the channel `patch` of an `updateChannels` entry to the stored
/// Chat record `obj`, field by field (`name`, `position`, `topic`,
/// `categoryId`, `slowModeSeconds`, `permissionOverrides`), and return its
/// `categoryId` change. A field that fails leaves the earlier ones applied.
fn patch_channel_record(
    obj: &mut serde_json::Map<String, serde_json::Value>,
    patch: jmap_chat_types::ChannelPatch,
) -> Result<Option<jmap_chat_types::Clearable<Id>>, Box<SetError>> {
    use jmap_chat_types::Clearable;

    if let Some(name) = patch.name {
        obj.insert("name".to_owned(), serde_json::Value::String(name));
    }
    if let Some(pos) = patch.position {
        obj.insert("position".to_owned(), serde_json::Value::from(pos));
    }
    match patch.topic {
        Some(Clearable::Set(t)) => {
            obj.insert("topic".to_owned(), serde_json::Value::String(t));
        }
        Some(Clearable::Clear) => {
            obj.remove("topic");
        }
        None => {}
    }
    match &patch.category_id {
        Some(Clearable::Set(c)) => {
            obj.insert(
                "categoryId".to_owned(),
                serde_json::Value::String(c.as_ref().to_owned()),
            );
        }
        Some(Clearable::Clear) => {
            obj.remove("categoryId");
        }
        None => {}
    }
    match patch.slow_mode_seconds {
        Some(Clearable::Set(s)) => {
            obj.insert("slowModeSeconds".to_owned(), serde_json::Value::from(s));
        }
        Some(Clearable::Clear) => {
            obj.remove("slowModeSeconds");
        }
        None => {}
    }
    match patch.permission_overrides {
        Some(Clearable::Set(po)) => {
            let val = serde_json::to_value(&po).map_err(|e| {
                SetError::new(SetErrorType::Forbidden)
                    .with_description(format!("internal: serialize permissionOverrides: {e}"))
            })?;
            obj.insert("permissionOverrides".to_owned(), val);
        }
        Some(Clearable::Clear) => {
            obj.remove("permissionOverrides");
        }
        None => {}
    }
    Ok(patch.category_id)
}

/// Check that `cat_id` names a category of the Space `space_id`, before a
/// channel is put in it: `notFound` without the Space, `invalidProperties`
/// on `categoryId` without the category.
fn check_space_category(
    inner: &Inner,
    account_id: &str,
    space_id: &Id,
    cat_id: &Id,
) -> Result<(), Box<SetError>> {
    let space_val = inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;
    let exists = space_val
        .get("categories")
        .and_then(|v| v.as_array())
        .is_some_and(|cats| {
            cats.iter()
                .any(|c| c.get("id").and_then(|s| s.as_str()) == Some(cat_id.as_ref()))
        });
    if !exists {
        return Err(Box::new(
            SetError::new(SetErrorType::InvalidProperties)
                .with_properties(vec!["categoryId".to_owned()])
                .with_description(format!(
                    "categoryId {} does not refer to a category of this Space",
                    cat_id.as_ref()
                )),
        ));
    }
    Ok(())
}

/// Take the channel `id` out of its home in the stored Space `space_val`:
/// the `channelIds` of its category `category`, or
/// `uncategorizedChannelIds`. A missing array is left alone.
fn unplace_channel(space_val: &mut serde_json::Value, id: &Id, category: Option<&Id>) {
    match category {
        Some(prev_cat) => {
            if let Some(cats) = space_val
                .get_mut("categories")
                .and_then(|v| v.as_array_mut())
            {
                for cat in cats.iter_mut() {
                    if cat.get("id").and_then(|s| s.as_str()) == Some(prev_cat.as_ref()) {
                        if let Some(ch_ids) =
                            cat.get_mut("channelIds").and_then(|v| v.as_array_mut())
                        {
                            ch_ids.retain(|v| v.as_str() != Some(id.as_ref()));
                        }
                        break;
                    }
                }
            }
        }
        None => {
            if let Some(unc) = space_val
                .get_mut("uncategorizedChannelIds")
                .and_then(|v| v.as_array_mut())
            {
                unc.retain(|v| v.as_str() != Some(id.as_ref()));
            }
        }
    }
}

/// Append the channel `id` to its new home in the stored Space
/// `space_val`: the `channelIds` of its category `category`, or
/// `uncategorizedChannelIds`. A missing array is a `forbidden` internal
/// error.
fn place_channel(
    space_val: &mut serde_json::Value,
    id: &Id,
    category: Option<&Id>,
) -> Result<(), Box<SetError>> {
    if let Some(new_cat) = category {
        let cats = space_val
            .get_mut("categories")
            .and_then(|v| v.as_array_mut())
            .ok_or_else(categories_not_array)?;
        for cat in cats.iter_mut() {
            if cat.get("id").and_then(|s| s.as_str()) == Some(new_cat.as_ref()) {
                let ch_ids = cat
                    .get_mut("channelIds")
                    .and_then(|v| v.as_array_mut())
                    .ok_or_else(|| {
                        SetError::new(SetErrorType::Forbidden)
                            .with_description("internal: Category.channelIds not an array")
                    })?;
                ch_ids.push(serde_json::Value::String(id.as_ref().to_owned()));
                break;
            }
        }
    } else {
        let unc = space_val
            .get_mut("uncategorizedChannelIds")
            .and_then(|v| v.as_array_mut())
            .ok_or_else(|| {
                SetError::new(SetErrorType::Forbidden)
                    .with_description("internal: Space.uncategorizedChannelIds not an array")
            })?;
        unc.push(serde_json::Value::String(id.as_ref().to_owned()));
    }
    Ok(())
}

// ===========================================================================
// Role + Member variant helpers (bd:JMAP-g7wu.2.4.3)
// ===========================================================================

/// Apply `SpacePatchOp::AddRole`: assign a fresh `RoleId`, push the role
/// into `space.roles`. Permission and role-position hierarchy
/// enforcement happens in [`validate_space_patch_ops`] before this
/// helper runs.
fn apply_add_role(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    let role = match op {
        SpacePatchOp::AddRole(r) => r,
        _ => unreachable!("apply_add_role called with non-AddRole variant"),
    };

    // Mint a fresh RoleId (draft §Space/set `addRoles`: "Server assigns
    // ULIDs"). Inserting it after serializing overrides any client `id`
    // carried in `extra`.
    let new_id = inner.mint_id();
    let mut stored = serde_json::to_value(&role).map_err(|e| {
        SetError::new(SetErrorType::Forbidden)
            .with_description(format!("internal: serialize RoleCreate: {e}"))
    })?;
    if let Some(fields) = stored.as_object_mut() {
        fields.insert("id".to_owned(), serde_json::Value::from(new_id.as_ref()));
    }

    let mut space_val = inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;

    let roles = space_val
        .get_mut("roles")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| {
            SetError::new(SetErrorType::Forbidden)
                .with_description("internal: Space.roles not an array")
        })?;

    roles.push(stored);

    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);
    *space_mutated = true;
    Ok(Some(new_id))
}

/// Apply `SpacePatchOp::RemoveRole`: remove the named role and cascade-
/// demote any members whose only remaining role would be the removed
/// one (draft-atwood-jmap-chat-00 §Space/set L1263). Permission
/// and hierarchy checks happen in [`validate_space_patch_ops`].
fn apply_remove_role(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    chats_updated: &mut HashSet<Id>,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    let target_id = match op {
        SpacePatchOp::RemoveRole(id) => id,
        _ => unreachable!("apply_remove_role called with non-RemoveRole variant"),
    };

    let mut space_val = inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;

    let roles = space_val
        .get_mut("roles")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| {
            SetError::new(SetErrorType::Forbidden)
                .with_description("internal: Space.roles not an array")
        })?;
    let pos = roles
        .iter()
        .position(|v| v.get("id").and_then(|s| s.as_str()) == Some(target_id.as_ref()));
    let Some(pos) = pos else {
        return Err(Box::new(
            SetError::new(SetErrorType::NotFound)
                .with_description(format!("role {} not found", target_id.as_ref())),
        ));
    };
    roles.remove(pos);

    // Cascade: members holding the removed role have it stripped from
    // their `roleIds`. Members whose only role was the removed one
    // are left with an empty `roleIds`, which is the `@everyone`-only
    // state (draft-atwood-jmap-chat-00 §Space/set L1263 + the
    // conventional empty-role-ids representation).
    if let Some(members) = space_val.get_mut("members").and_then(|v| v.as_array_mut()) {
        for member in members.iter_mut() {
            if let Some(role_ids) = member.get_mut("roleIds").and_then(|v| v.as_array_mut()) {
                role_ids.retain(|v| v.as_str() != Some(target_id.as_ref()));
            }
        }
    }

    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);
    *space_mutated = true;

    // Draft §Space/set `removeRoles` (jmap-chat-spec 77c3474 L1355):
    // "Servers MAY also remove each channel's `permissionOverrides` entries
    // whose `targetId` is a removed role"; this backend does so by choice.
    // Each channel changed here is reported as updated.
    for (chat_id, chat) in inner.objects_mut("Chat", account_id).iter_mut() {
        if chat.get("kind").and_then(|k| k.as_str()) != Some("channel")
            || chat.get("spaceId").and_then(|s| s.as_str()) != Some(space_id.as_ref())
        {
            continue;
        }
        let Some(overrides) = chat
            .get_mut("permissionOverrides")
            .and_then(|v| v.as_array_mut())
        else {
            continue;
        };
        let before = overrides.len();
        overrides.retain(|o| {
            o.get("targetType").and_then(|t| t.as_str()) != Some("role")
                || o.get("targetId").and_then(|t| t.as_str()) != Some(target_id.as_ref())
        });
        if overrides.len() != before {
            chats_updated.insert(chat_id.clone());
        }
    }
    Ok(None)
}

/// Apply `SpacePatchOp::UpdateRole`: apply the
/// [`RolePatch`](jmap_chat_types::RolePatch) to the named role. Permission
/// and hierarchy checks happen in [`validate_space_patch_ops`].
fn apply_update_role(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    use jmap_chat_types::Clearable;
    use jmap_chat_types::SpaceRole;

    let (target_id, patch) = match op {
        SpacePatchOp::UpdateRole { id, patch } => (id, patch),
        _ => unreachable!("apply_update_role called with non-UpdateRole variant"),
    };

    let mut space_val = inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;

    let roles = space_val
        .get_mut("roles")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| {
            SetError::new(SetErrorType::Forbidden)
                .with_description("internal: Space.roles not an array")
        })?;
    let pos = roles
        .iter()
        .position(|v| v.get("id").and_then(|s| s.as_str()) == Some(target_id.as_ref()));
    let Some(pos) = pos else {
        return Err(Box::new(
            SetError::new(SetErrorType::NotFound)
                .with_description(format!("role {} not found", target_id.as_ref())),
        ));
    };

    // Deserialize, apply patch, re-serialize. The `#[non_exhaustive]`
    // attribute on `SpaceRole` makes the struct-expression update
    // syntax illegal, so the in-place mutation pattern is required.
    let mut role: SpaceRole = serde_json::from_value(roles[pos].clone()).map_err(|e| {
        SetError::new(SetErrorType::Forbidden)
            .with_description(format!("internal: deserialize SpaceRole: {e}"))
    })?;
    if let Some(name) = patch.name {
        role.name = name;
    }
    match patch.color {
        Some(Clearable::Set(c)) => role.color = Some(c),
        Some(Clearable::Clear) => role.color = None,
        None => {}
    }
    if let Some(permissions) = patch.permissions {
        role.permissions = permissions;
    }
    if let Some(position) = patch.position {
        role.position = position;
    }
    roles[pos] = serde_json::to_value(&role).map_err(|e| {
        SetError::new(SetErrorType::Forbidden)
            .with_description(format!("internal: serialize SpaceRole: {e}"))
    })?;

    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);
    *space_mutated = true;
    Ok(None)
}

/// Apply `SpacePatchOp::AddMember`: push a new `SpaceMember` into the
/// Space's `members` array and bump `memberCount`. Permission and
/// hierarchy checks (and existence checks on each role id) happen in
/// [`validate_space_patch_ops`].
fn apply_add_member(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    let (user_id, role_ids) = match op {
        SpacePatchOp::AddMember(create) => (create.user_id, create.role_ids),
        _ => unreachable!("apply_add_member called with non-AddMember variant"),
    };

    let mut space_val = inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;
    check_new_member(&space_val, &user_id, &role_ids)?;

    // Build the wire-shape member object directly. `SpaceMember` is
    // `#[non_exhaustive]`, so the struct-expression construction is
    // illegal; serializing a freshly-built JSON Map sidesteps that.
    let mut member_obj = serde_json::Map::new();
    member_obj.insert(
        "id".to_owned(),
        serde_json::Value::String(user_id.as_ref().to_owned()),
    );
    member_obj.insert(
        "roleIds".to_owned(),
        serde_json::Value::Array(
            role_ids
                .iter()
                .map(|id| serde_json::Value::String(id.as_ref().to_owned()))
                .collect(),
        ),
    );
    member_obj.insert(
        "joinedAt".to_owned(),
        serde_json::Value::String(now_utc_string().into_inner()),
    );

    let members = space_val
        .get_mut("members")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| {
            SetError::new(SetErrorType::Forbidden)
                .with_description("internal: Space.members not an array")
        })?;
    members.push(serde_json::Value::Object(member_obj));

    // Keep `memberCount` consistent with `members.len()`. The field
    // is required on Space (draft §4.11) and clients rely on it for
    // UI counts.
    let new_count = members.len() as u64;
    if let Some(count_field) = space_val.get_mut("memberCount") {
        *count_field = serde_json::Value::from(new_count);
    }

    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);
    *space_mutated = true;
    Ok(None)
}

/// Check an `addMembers` entry against the stored Space `space_val`: the
/// user `user_id` is not a member yet and every id in `role_ids` names a
/// role of the Space. Each failure is `invalidProperties`.
fn check_new_member(
    space_val: &serde_json::Value,
    user_id: &Id,
    role_ids: &[Id],
) -> Result<(), Box<SetError>> {
    // Reject if already a member: duplicate-add is an
    // invalidProperties error against the wire-level userId field.
    if space_val
        .get("members")
        .and_then(|v| v.as_array())
        .is_some_and(|members| {
            members
                .iter()
                .any(|m| m.get("id").and_then(|v| v.as_str()) == Some(user_id.as_ref()))
        })
    {
        return Err(Box::new(
            SetError::new(SetErrorType::InvalidProperties)
                .with_properties(vec!["userId".to_owned()])
                .with_description(format!(
                    "member {} is already a member of this Space",
                    user_id.as_ref()
                )),
        ));
    }

    // Validate every role_id refers to an existing SpaceRole on this
    // Space. A nonexistent role_id would create a dangling
    // reference; reject as InvalidProperties on `roleIds`.
    if !role_ids.is_empty() {
        let existing: HashSet<String> = space_val
            .get("roles")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| r.get("id").and_then(|v| v.as_str()).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for rid in role_ids {
            if !existing.contains(rid.as_ref()) {
                return Err(Box::new(
                    SetError::new(SetErrorType::InvalidProperties)
                        .with_properties(vec!["roleIds".to_owned()])
                        .with_description(format!(
                            "role {} does not exist in this Space",
                            rid.as_ref()
                        )),
                ));
            }
        }
    }
    Ok(())
}

/// Apply `SpacePatchOp::RemoveMember`: remove the named member and
/// decrement `memberCount`. Permission and last-admin-protection
/// checks happen in [`validate_space_patch_ops`].
fn apply_remove_member(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    let target_id = match op {
        SpacePatchOp::RemoveMember(id) => id,
        _ => unreachable!("apply_remove_member called with non-RemoveMember variant"),
    };

    let mut space_val = inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;

    let members = space_val
        .get_mut("members")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| {
            SetError::new(SetErrorType::Forbidden)
                .with_description("internal: Space.members not an array")
        })?;

    let pos = members
        .iter()
        .position(|m| m.get("id").and_then(|v| v.as_str()) == Some(target_id.as_ref()));
    let Some(pos) = pos else {
        return Err(Box::new(
            SetError::new(SetErrorType::NotFound)
                .with_description(format!("member {} not found", target_id.as_ref())),
        ));
    };
    members.remove(pos);

    // Keep `memberCount` consistent with `members.len()`.
    let new_count = members.len() as u64;
    if let Some(count_field) = space_val.get_mut("memberCount") {
        *count_field = serde_json::Value::from(new_count);
    }

    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);
    *space_mutated = true;
    Ok(None)
}

/// Apply `SpacePatchOp::UpdateMember`: apply the
/// [`MemberPatch`](jmap_chat_types::MemberPatch) to
/// the named member. Permission and hierarchy checks happen in
/// [`validate_space_patch_ops`].
fn apply_update_member(
    inner: &mut Inner,
    account_id: &str,
    space_id: &Id,
    op: SpacePatchOp,
    space_mutated: &mut bool,
) -> Result<Option<Id>, Box<SetError>> {
    use jmap_chat_types::Clearable;

    let (user_id, patch) = match op {
        SpacePatchOp::UpdateMember { user_id, patch } => (user_id, patch),
        _ => unreachable!("apply_update_member called with non-UpdateMember variant"),
    };

    let mut space_val = inner
        .objects_ref("Space", account_id)
        .and_then(|m| m.get(space_id))
        .cloned()
        .ok_or_else(|| SetError::new(SetErrorType::NotFound))?;

    // Validate any new role ids referenced in the patch before mutating.
    if let Some(role_ids) = &patch.role_ids {
        let existing: HashSet<String> = space_val
            .get("roles")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| r.get("id").and_then(|v| v.as_str()).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        for rid in role_ids {
            if !existing.contains(rid.as_ref()) {
                return Err(Box::new(
                    SetError::new(SetErrorType::InvalidProperties)
                        .with_properties(vec!["roleIds".to_owned()])
                        .with_description(format!(
                            "role {} does not exist in this Space",
                            rid.as_ref()
                        )),
                ));
            }
        }
    }

    let members = space_val
        .get_mut("members")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| {
            SetError::new(SetErrorType::Forbidden)
                .with_description("internal: Space.members not an array")
        })?;

    let pos = members
        .iter()
        .position(|m| m.get("id").and_then(|v| v.as_str()) == Some(user_id.as_ref()));
    let Some(pos) = pos else {
        return Err(Box::new(
            SetError::new(SetErrorType::NotFound)
                .with_description(format!("member {} not found", user_id.as_ref())),
        ));
    };

    // Apply the patch in place on the wire-shape JSON object. The
    // `SpaceMember` type is `#[non_exhaustive]`, so direct
    // struct-expression update is illegal; in-place edits on the
    // JSON map preserve unknown fields (extras-preservation policy).
    let member_obj = members[pos].as_object_mut().ok_or_else(|| {
        SetError::new(SetErrorType::Forbidden)
            .with_description("internal: SpaceMember not a JSON object")
    })?;
    if let Some(role_ids) = patch.role_ids {
        member_obj.insert(
            "roleIds".to_owned(),
            serde_json::Value::Array(
                role_ids
                    .iter()
                    .map(|id| serde_json::Value::String(id.as_ref().to_owned()))
                    .collect(),
            ),
        );
    }
    match patch.nick {
        Some(Clearable::Set(s)) => {
            member_obj.insert("nick".to_owned(), serde_json::Value::String(s));
        }
        Some(Clearable::Clear) => {
            member_obj.remove("nick");
        }
        None => {}
    }

    inner
        .objects_mut("Space", account_id)
        .insert(space_id.clone(), space_val);
    *space_mutated = true;
    Ok(None)
}

// ---------------------------------------------------------------------------
// Permission / hierarchy / last-admin pre-validation helpers
// (bd:JMAP-g7wu.2.4.3 criteria 1, 2, 3-replacement, 6, 7)
// ---------------------------------------------------------------------------

/// Project the post-patch aggregate counts and reject the whole patch
/// with an `overQuota` [`SetError`] (RFC 8620 §5.3) if any aggregate
/// (roles, members, channels, categories) would exceed its cap from
/// [`ChatLimits`].
///
/// Backend-canonical cap enforcement per bd:JMAP-x2gd.44. The handler
/// at [`crate::space::handle_space_set`] runs a defense-in-depth
/// pre-flight check before this function fires, but the pre-flight
/// is non-load-bearing — a direct caller of `apply_space_patch`
/// (admin tool, federation receiver, batch importer) MUST still see
/// caps enforced.
///
/// Returns `None` if no `Add*` ops are present or all caps are
/// satisfied. Returns the first offending collection's `SetError`
/// otherwise — matching the handler's "first cap to trip" surface
/// for response shape parity.
///
/// Identity-independent and policy-rather-than-structural; the
/// sibling [`validate_space_patch_ops`] handles permission gating,
/// role-position hierarchy, and last-admin protection.
fn check_count_caps(
    space_val: &serde_json::Value,
    ops: &[SpacePatchOp],
    limits: &ChatLimits,
) -> Option<SetError> {
    let (add_roles, add_members, add_channels, add_categories) = crate::helpers::count_add_ops(ops);
    if add_roles == 0 && add_members == 0 && add_channels == 0 && add_categories == 0 {
        return None;
    }

    let count_array = |key: &str| -> u32 {
        space_val
            .get(key)
            .and_then(|v| v.as_array())
            .map(|a| u32::try_from(a.len()).unwrap_or(u32::MAX))
            .unwrap_or(0)
    };

    let cur_roles = count_array("roles");
    let cur_members = count_array("members");
    let cur_categories = count_array("categories");
    // Channels = uncategorizedChannelIds + sum(categories[].channelIds).
    let uncategorized = space_val
        .get("uncategorizedChannelIds")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let categorized: usize = space_val
        .get("categories")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|c| {
                    c.get("channelIds")
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0)
                })
                .sum()
        })
        .unwrap_or(0);
    let cur_channels = u32::try_from(uncategorized + categorized).unwrap_or(u32::MAX);

    // Per-aggregate static description — names which aggregate was
    // exceeded without disclosing the per-Space count or the per-account
    // cap value. See bd:JMAP-x2gd.107: leaking either through an error
    // description back-channels deployment policy and membership counts
    // to any caller who can propose a /set patch. The aggregate name
    // alone is enough for a client to know which collection to retry
    // without; numeric counts and caps are deployment-private.
    let exceeded =
        |description: &'static str, current: u32, add: u32, cap: u32| -> Option<SetError> {
            if add == 0 {
                return None;
            }
            if current.saturating_add(add) > cap {
                Some(SetError::new(SetErrorType::OverQuota).with_description(description))
            } else {
                None
            }
        };

    // First cap to trip determines the SetError (see `handle_space_set`'s
    // per-target single-error contract). `find_map` expresses that
    // ordered "first hit wins" semantic in one combinator chain rather
    // than four sequential `if-let-Some` early-returns.
    [
        (
            "too many roles",
            cur_roles,
            add_roles,
            limits.max_roles_per_space,
        ),
        (
            "too many members",
            cur_members,
            add_members,
            limits.max_space_members,
        ),
        (
            "too many channels",
            cur_channels,
            add_channels,
            limits.max_channels_per_space,
        ),
        (
            "too many categories",
            cur_categories,
            add_categories,
            limits.max_categories_per_space,
        ),
    ]
    .into_iter()
    .find_map(|(description, current, add, cap)| exceeded(description, current, add, cap))
}

/// Pre-validate all ops in the patch.
///
/// Walks every op (Role, Member, Channel, Category) and applies:
///
/// - **Permission gating** (criterion 1): the caller's effective
///   permissions must be a superset of
///   [`required_permissions_for_op`](crate::required_permissions_for_op)'s
///   return value for each op. Gated permissions per
///   draft-atwood-jmap-chat-00 §Space/set:
///   * Role ops (`AddRole`, `RemoveRole`, `UpdateRole`): `manage_roles`
///   * Member ops (`AddMember`, `RemoveMember`): `manage_members`.
///     `UpdateMember`: `manage_roles` when it modifies `roleIds`,
///     `manage_members` when it changes `nick` (draft L1277)
///   * Channel ops (`AddChannel`, `RemoveChannel`, `UpdateChannel`)
///     and Category ops (`AddCategory`, `RemoveCategory`,
///     `UpdateCategory`): `manage_channels`
/// - **Role-position hierarchy** (criterion 2): the caller may only
///   add or modify roles whose `position` is strictly less than their
///   own highest-position role (draft §Space/set L1260, L1266).
///   Cross-cuts `AddRole`, `UpdateRole`, `AddMember` (when `role_ids` is
///   non-empty), and `UpdateMember` (when `patch.role_ids` is set: every
///   role the patch grants or removes, i.e. the symmetric difference
///   of the member's current and new `roleIds`, must rank below the
///   caller).
///   Channel and Category ops have no hierarchy check.
/// - **Last-admin protection** (criterion 3 replacement): when
///   `protect_last_admin` is true, the patch's ops in aggregate must
///   not take the Space from at least one member holding either
///   `manage_members` or `manage_space` to none; refused with
///   `invalidProperties` naming the patch key(s) concerned (see
///   [`last_admin_patch_keys`]). Self-removal (only
///   `account_id` in `removeMembers`) skips this check and the
///   `manage_members` gate, per draft §Space/set `removeMembers`.
///   Likewise a single `updateMembers` entry for `account_id` holding
///   only `nick` skips the `manage_members` gate, per draft §Space/set
///   `updateMembers`. The owner's own member entry is keyed by the
///   accountId (draft §Terminology), so self-operations compare against
///   `account_id`.
///
/// Returns `Ok(())` if the patch passes all checks. Returns
/// `Err(SetError)` on the FIRST failure encountered — this is the
/// whole-patch reject of criterion 6.
///
/// Permission gating and hierarchy resolve the caller's permissions
/// and role position from the `account_id` member entry, which is the
/// owner's (draft §Terminology), whether or not the backend resolves a
/// caller identity. The last-admin-protection check fires when its
/// config flag is on.
///
/// History: prior to bd:JMAP-g7wu.2.4.14 this helper was named
/// `validate_role_member_ops` and only gated Role/Member ops, leaving
/// the Channel and Category ops at the backend without a permission
/// pre-check. The rename + filter drop close that gap.
///
/// Per-aggregate count caps are enforced separately by the sibling
/// [`check_count_caps`] above — caps are identity-independent and
/// policy-rather-than-structural, so they are not part of this
/// validator.
fn validate_space_patch_ops(
    space_val: &serde_json::Value,
    account_id: &Id,
    ops: &[SpacePatchOp],
    protect_last_admin: bool,
    everyone: &HashSet<ChatPermission>,
) -> Result<(), Box<SetError>> {
    // Draft §Space/set `removeMembers`: a patch whose `removeMembers`
    // holds only the accountId is self-removal, which "the server
    // MUST permit ... regardless of the caller's permission set" and to
    // which "Last-administrator protection does not apply".
    let mut removed = ops.iter().filter_map(|op| match op {
        SpacePatchOp::RemoveMember(id) => Some(id),
        _ => None,
    });
    let self_removal =
        matches!((removed.next(), removed.next()), (Some(id), None) if id == account_id);

    // Draft §Space/set `updateMembers`: "A member MAY set their own
    // `nick` by submitting `updateMembers` with a single entry whose `id`
    // is the accountId and which contains only `nick`; the server MUST
    // permit this regardless of the caller's permission set."
    let mut updated = ops.iter().filter_map(|op| match op {
        SpacePatchOp::UpdateMember { user_id, patch } => Some((user_id, patch)),
        _ => None,
    });
    let self_nick = match (updated.next(), updated.next()) {
        (Some((id, patch)), None) => {
            id == account_id
                && patch.nick.is_some()
                && patch.role_ids.is_none()
                && patch.extra.is_empty()
        }
        _ => false,
    };

    // Permission gating + hierarchy.
    let caller_perms =
        caller_effective_permissions(space_val, account_id, everyone).unwrap_or_default();
    let caller_highest = caller_highest_position(space_val, account_id).unwrap_or(0);

    for op in ops {
        let exempt = (self_removal && matches!(op, SpacePatchOp::RemoveMember(_)))
            || (self_nick && matches!(op, SpacePatchOp::UpdateMember { .. }));
        check_op_permissions(op, &caller_perms, exempt)?;
        check_op_hierarchy(space_val, op, caller_highest)?;
    }

    // Last-admin protection. Draft §Space/set `removeMembers`: "The
    // same protection applies to an `updateMembers` role change, a
    // `removeRoles` entry, or an `updateRoles` permission change ...; a
    // refusal names the patch key concerned."
    if protect_last_admin && let Some(keys) = last_admin_patch_keys(space_val, ops, self_removal) {
        return Err(Box::new(
            SetError::new(SetErrorType::InvalidProperties)
                .with_properties(keys)
                .with_description(
                    "this patch would leave the Space with no \
                     `manage_members`/`manage_space` holder (last-admin protection)",
                ),
        ));
    }

    Ok(())
}

/// The permission gate of [`validate_space_patch_ops`] for one op: the
/// caller, holding `caller_perms`, must hold every permission the op
/// requires, none when `exempt` (a self-removal or self-`nick` update).
fn check_op_permissions(
    op: &SpacePatchOp,
    caller_perms: &HashSet<ChatPermission>,
    exempt: bool,
) -> Result<(), Box<SetError>> {
    use crate::permissions::{RequiredPermissions, required_permissions_for_op};

    // Permission gate (criterion 1). Applies to ALL op
    // families. `required_permissions_for_op` returns the
    // per-variant permission set from draft-atwood-jmap-chat-00
    // §Space/set; a caller missing any required permission
    // triggers a whole-patch reject (criterion 6). An unknown
    // op variant fails closed via `RequiredPermissions::UnknownOp`
    // — the kit cannot enumerate permissions for a variant it
    // does not recognize, so the safe answer is "no, you cannot
    // apply it".
    // `RequiredPermissions` is `#[non_exhaustive]` at the public
    // crate boundary, but the compiler sees all variants from
    // within this crate. Match exhaustively on the in-crate
    // variant set so a future Conditional / Layered / etc. arm
    // forces a deliberate fail-closed decision at compile time
    // rather than silently routing through a wildcard.
    let required = match required_permissions_for_op(op) {
        RequiredPermissions::Known(slice) => slice,
        RequiredPermissions::UnknownOp => {
            return Err(Box::new(
                SetError::new(SetErrorType::Forbidden).with_description(format!(
                    "unknown SpacePatchOp variant `{}`; this version of \
                         the kit cannot determine its permission requirement, \
                         rejecting fail-closed",
                    variant_name(op)
                )),
            ));
        }
    };
    let required = if exempt { &[] } else { required };
    for req in required {
        if !caller_perms.contains(req) {
            return Err(Box::new(
                SetError::new(SetErrorType::Forbidden).with_description(format!(
                    "caller lacks required permission `{}` for {}",
                    req,
                    variant_name(op)
                )),
            ));
        }
    }
    Ok(())
}

/// The role-position hierarchy gate of [`validate_space_patch_ops`] for
/// one op, against the caller's highest role position `caller_highest` in
/// the stored Space `space_val`.
fn check_op_hierarchy(
    space_val: &serde_json::Value,
    op: &SpacePatchOp,
    caller_highest: u64,
) -> Result<(), Box<SetError>> {
    // Hierarchy gate (criterion 2). Only applies to ops that
    // grant or modify role placements:
    //   - AddRole: the new role's position must be < caller's
    //     highest.
    //   - UpdateRole: both the existing role's position AND
    //     the new position (if patch.position is set) must
    //     be < caller's highest.
    //   - AddMember (when role_ids is non-empty): every
    //     role_id's position must be < caller's highest.
    //   - UpdateMember (when patch.role_ids is set): every
    //     role granted or removed (the symmetric difference of
    //     the member's current and new roleIds; roleIds is a
    //     full replacement) must be < caller's highest.
    //   - RemoveMember: no hierarchy check (removing a
    //     member doesn't reshape roles).
    //   - RemoveRole: the existing role's position must be <
    //     caller's highest.
    match op {
        SpacePatchOp::AddRole(role) if role.position >= caller_highest => {
            return Err(Box::new(hierarchy_error(
                role.position,
                caller_highest,
                "AddRole",
            )));
        }
        SpacePatchOp::RemoveRole(target_id) => {
            if let Some(pos) = role_position(space_val, target_id.as_ref())
                && pos >= caller_highest
            {
                return Err(Box::new(hierarchy_error(pos, caller_highest, "RemoveRole")));
            }
            // Nonexistent role id is a per-op NotFound, not
            // a permission failure — leave for the apply
            // pass.
        }
        SpacePatchOp::UpdateRole { id, patch } => {
            if let Some(pos) = role_position(space_val, id.as_ref())
                && pos >= caller_highest
            {
                return Err(Box::new(hierarchy_error(pos, caller_highest, "UpdateRole")));
            }
            if let Some(new_pos) = patch.position
                && new_pos >= caller_highest
            {
                return Err(Box::new(hierarchy_error(
                    new_pos,
                    caller_highest,
                    "UpdateRole (new position)",
                )));
            }
        }
        SpacePatchOp::AddMember(create) => {
            for rid in &create.role_ids {
                if let Some(pos) = role_position(space_val, rid.as_ref())
                    && pos >= caller_highest
                {
                    return Err(Box::new(hierarchy_error(pos, caller_highest, "AddMember")));
                }
                // Nonexistent role id surfaces in apply pass
                // as InvalidProperties.
            }
        }
        SpacePatchOp::UpdateMember { user_id, patch } => {
            if let Some(role_ids) = &patch.role_ids {
                let current = member_role_ids(space_val, user_id.as_ref());
                let new: HashSet<&str> = role_ids.iter().map(|r| r.as_ref()).collect();
                for rid in current.symmetric_difference(&new) {
                    if let Some(pos) = role_position(space_val, rid)
                        && pos >= caller_highest
                    {
                        return Err(Box::new(hierarchy_error(
                            pos,
                            caller_highest,
                            "UpdateMember",
                        )));
                    }
                }
            }
        }
        SpacePatchOp::RemoveMember(_) => {
            // No hierarchy check on member removal.
        }
        _ => {}
    }
    Ok(())
}

/// The patch keys to name when `ops` would take the Space from at
/// least one member holding `manage_members` or `manage_space` to none;
/// `None` when an admin remains or the Space had none to begin with.
///
/// Projects the post-patch member/role graph across `removeMembers`,
/// `updateMembers` roleIds, `addMembers`, `removeRoles` and
/// `updateRoles` permissions. A self-removal entry is left out of the
/// projection: draft §Space/set says "Last-administrator protection
/// does not apply to self-removal." A key is named when one of its
/// entries, applied to the pre-patch graph, demotes an admin member or
/// an admin-granting role; the keys are listed in draft §Space/set
/// order.
fn last_admin_patch_keys(
    space_val: &serde_json::Value,
    ops: &[SpacePatchOp],
    self_removal: bool,
) -> Option<Vec<&'static str>> {
    // Role id -> whether the role grants an admin permission.
    let pre_roles = admin_roles(space_val);
    // Member id -> roleIds.
    let pre_members: HashMap<&str, HashSet<&str>> = space_val
        .get("members")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m.get("id")?.as_str()?;
            Some((id, member_role_ids(space_val, id)))
        })
        .collect();

    let is_admin = |roles: &HashMap<&str, bool>, role_ids: &HashSet<&str>| {
        role_ids
            .iter()
            .any(|r| roles.get(r).copied().unwrap_or(false))
    };
    if !pre_members.values().any(|ids| is_admin(&pre_roles, ids)) {
        return None;
    }

    let mut roles = pre_roles.clone();
    let mut members = pre_members.clone();
    // Flags in draft §Space/set key order.
    let mut flagged = [false; 4];
    const KEYS: [&str; 4] = [
        "removeRoles",
        "updateRoles",
        "removeMembers",
        "updateMembers",
    ];
    for op in ops {
        match op {
            SpacePatchOp::RemoveRole(id) => {
                flagged[0] |= pre_roles.get(id.as_ref()).copied().unwrap_or(false);
                roles.remove(id.as_ref());
            }
            SpacePatchOp::UpdateRole { id, patch } => {
                if let (Some(perms), Some(admin)) = (&patch.permissions, roles.get_mut(id.as_ref()))
                {
                    *admin = perms.iter().any(|p| grants_admin(p.as_str()));
                    flagged[1] |= pre_roles[id.as_ref()] && !*admin;
                }
            }
            SpacePatchOp::RemoveMember(id) if !self_removal => {
                if let Some(ids) = pre_members.get(id.as_ref()) {
                    flagged[2] |= is_admin(&pre_roles, ids);
                }
                members.remove(id.as_ref());
            }
            SpacePatchOp::UpdateMember { user_id, patch } => {
                if let (Some(new), Some(cur)) = (&patch.role_ids, members.get_mut(user_id.as_ref()))
                {
                    *cur = new.iter().map(|r| r.as_ref()).collect();
                    flagged[3] |= pre_members
                        .get(user_id.as_ref())
                        .is_some_and(|pre| is_admin(&pre_roles, pre))
                        && !is_admin(&pre_roles, cur);
                }
            }
            SpacePatchOp::AddMember(create) => {
                members.insert(
                    create.user_id.as_ref(),
                    create.role_ids.iter().map(|r| r.as_ref()).collect(),
                );
            }
            _ => {}
        }
    }

    if members.values().any(|ids| is_admin(&roles, ids)) {
        return None;
    }
    Some(
        KEYS.iter()
            .zip(flagged)
            .filter_map(|(k, f)| f.then_some(*k))
            .collect(),
    )
}

/// Whether the permission `p` is an admin one for last-admin protection:
/// `manage_members` or `manage_space`.
fn grants_admin(p: &str) -> bool {
    p == ChatPermission::ManageMembers.as_str() || p == ChatPermission::ManageSpace.as_str()
}

/// Each role id of the stored Space `space_val`, with whether the role
/// grants an admin permission ([`grants_admin`]).
fn admin_roles(space_val: &serde_json::Value) -> HashMap<&str, bool> {
    space_val
        .get("roles")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let id = r.get("id")?.as_str()?;
            let admin = r
                .get("permissions")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str())
                .any(grants_admin);
            Some((id, admin))
        })
        .collect()
}

/// Construct the standard "role position not strictly less than
/// caller's highest" `SetError`. Used by [`validate_space_patch_ops`].
fn hierarchy_error(target_pos: u64, caller_highest: u64, op_label: &str) -> SetError {
    SetError::new(SetErrorType::Forbidden).with_description(format!(
        "{op_label}: target role position {target_pos} is not strictly less than \
         caller's highest role position {caller_highest} (role-position hierarchy, \
         draft §Space/set L1260, L1266)"
    ))
}

/// Resolve the caller's effective permission set within `space_val`.
///
/// `caller_id` is the caller's member entry id: the accountId, since
/// the caller is the owner (draft §Terminology). Returns the union of
/// `permissions` across every `SpaceRole` referenced by the caller's
/// `members[i].role_ids`, plus `everyone`, the implicit `@everyone`
/// role's permissions.
///
/// Returns `None` if the caller is not a member of the Space.
fn caller_effective_permissions(
    space_val: &serde_json::Value,
    caller_id: &Id,
    everyone: &HashSet<ChatPermission>,
) -> Option<HashSet<ChatPermission>> {
    member_effective_permissions(space_val, caller_id.as_ref(), everyone)
}

/// Resolve `member_id`'s effective permission set within `space_val`.
/// Same semantics as [`caller_effective_permissions`] but keyed on a
/// raw string id (used by the last-admin-protection scan).
fn member_effective_permissions(
    space_val: &serde_json::Value,
    member_id: &str,
    everyone: &HashSet<ChatPermission>,
) -> Option<HashSet<ChatPermission>> {
    let members = space_val.get("members").and_then(|v| v.as_array())?;
    let member = members
        .iter()
        .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(member_id))?;
    let role_ids: HashSet<String> = member
        .get("roleIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut perms = everyone.clone();
    if let Some(roles) = space_val.get("roles").and_then(|v| v.as_array()) {
        for role in roles {
            let Some(rid) = role.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if !role_ids.contains(rid) {
                continue;
            }
            if let Some(role_perms) = role.get("permissions").and_then(|v| v.as_array()) {
                perms.extend(
                    role_perms
                        .iter()
                        .filter_map(|p| serde_json::from_value(p.clone()).ok()),
                );
            }
        }
    }
    Some(perms)
}

/// The owner's permissions in channel Chat `chat`, resolved per
/// draft-atwood-jmap-chat-00 §Space Permission Resolution against the
/// owner's Space member entry (id = accountId, draft §Terminology).
///
/// Returns `None` when the containing Space does not exist, the owner is
/// not one of its members, or the stored `permissionOverrides` does not
/// parse; the caller then denies (fail closed).
fn owner_channel_permissions(
    inner: &Inner,
    account_id: &Id,
    chat: &serde_json::Value,
) -> Option<HashSet<ChatPermission>> {
    use crate::permissions::resolve_channel_permissions;
    use jmap_chat_types::ChannelPermission;

    let space_id = chat.get("spaceId").and_then(|v| v.as_str())?;
    let space = inner
        .objects_ref("Space", account_id.as_ref())?
        .get(&Id::from(space_id))?;
    let base = caller_effective_permissions(space, account_id, inner.everyone_in(space))?;
    let overrides: Vec<ChannelPermission> = match chat.get("permissionOverrides") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone()).ok()?,
    };
    let role_ids = member_role_ids(space, account_id.as_ref());
    Some(resolve_channel_permissions(
        base,
        space_id,
        account_id.as_ref(),
        &role_ids,
        &overrides,
    ))
}

/// The `created`, `updated` and `destroyed` ids of a `/changes` window,
/// the change-log entries `relevant` of type `type_name`, and the
/// properties each id's updates changed (draft-ietf-jmap-metadata-05
/// §3.3).
fn window_changes(
    relevant: &[&ChangeEntry],
    type_name: &str,
    mode: MetadataOnlyChanges,
) -> (Vec<Id>, Vec<Id>, Vec<Id>, ChangedProperties) {
    let (mut fates, mut order, mut window_props) = window_fates(relevant, type_name);
    fold_window_restores(relevant, &mut fates, &mut order, &mut window_props);

    let mut created: Vec<Id> = Vec::new();
    let mut updated: Vec<Id> = Vec::new();
    let mut destroyed: Vec<Id> = Vec::new();
    // `fates.remove` emits each id once and skips ids omitted above.
    for id in order {
        match fates.remove(&id) {
            Some(IdFate::Created) => created.push(id),
            // -05 §3.3: under Ignore, "exclude from the updated array
            // any id whose only changes since sinceState ... are
            // confined to metadata and/or privateMetadata".
            Some(IdFate::Updated)
                if mode == MetadataOnlyChanges::Ignore
                    && window_props.is_metadata_only(id.as_ref()) => {}
            Some(IdFate::Updated) => updated.push(id),
            Some(IdFate::Destroyed) => destroyed.push(id),
            None => {}
        }
    }
    (created, updated, destroyed, window_props)
}

/// The fate of each id created, updated or destroyed in the change-log
/// entries `relevant` of type `type_name`, the ids in first-seen order, and
/// the properties their updates changed.
///
/// RFC 8620 §5.2 ID deduplication across the window, using the
/// canonical jmap-mail-server `IdFate` rules. `order` keeps first-seen
/// order so the response lists are deterministic.
fn window_fates(
    relevant: &[&ChangeEntry],
    type_name: &str,
) -> (HashMap<Id, IdFate>, Vec<Id>, ChangedProperties) {
    let mut fates: HashMap<Id, IdFate> = HashMap::new();
    let mut order: Vec<Id> = Vec::new();
    let mut window_props = ChangedProperties::new();
    for entry in relevant {
        for id in &entry.created {
            if fates.insert(id.clone(), IdFate::Created).is_none() {
                order.push(id.clone());
            }
        }
        for id in &entry.updated {
            window_props.record(id.as_ref(), entry.updated_props.as_ref());
            let fate = match fates.get(id) {
                Some(IdFate::Created) => IdFate::Created,
                Some(IdFate::Destroyed) => IdFate::Destroyed,
                _ => IdFate::Updated,
            };
            if fates.insert(id.clone(), fate).is_none() {
                order.push(id.clone());
            }
        }
        for id in &entry.destroyed {
            // "If a record has been created AND destroyed since the old
            // state, the server SHOULD remove the id from the response
            // entirely." (RFC 8620 §5.2). Message is the exception:
            // "Servers SHOULD list it in `destroyed`: a client may have
            // learned of the Message through a push notification, and
            // needs the id to purge its copy." (draft-atwood-jmap-chat-00
            // §Message/changes)
            if type_name != "Message" && matches!(fates.get(id), Some(IdFate::Created)) {
                fates.remove(id);
            } else if fates.insert(id.clone(), IdFate::Destroyed).is_none() {
                order.push(id.clone());
            }
        }
    }
    (fates, order, window_props)
}

/// Settle the fate of each id restored in the change-log entries
/// `relevant`.
///
/// Object history -04 §5.1: an id restored in the window is
/// classified by whether it existed at sinceState and exists now,
/// "exactly as if the object had never been destroyed between them".
fn fold_window_restores(
    relevant: &[&ChangeEntry],
    fates: &mut HashMap<Id, IdFate>,
    order: &mut Vec<Id>,
    window_props: &mut ChangedProperties,
) {
    let mut events: HashMap<Id, Vec<ChangeEvent>> = HashMap::new();
    for entry in relevant {
        for (ids, event) in [
            (&entry.created, ChangeEvent::Created),
            (&entry.updated, ChangeEvent::Updated),
            (&entry.destroyed, ChangeEvent::Destroyed),
            (&entry.restored, ChangeEvent::Restored),
        ] {
            for id in ids {
                events.entry(id.clone()).or_default().push(event);
            }
        }
    }
    for (id, list) in &events {
        if !list.contains(&ChangeEvent::Restored) {
            continue;
        }
        let fate = match fold_restore(list) {
            Some(ChangeKind::Created) => IdFate::Created,
            Some(ChangeKind::Destroyed) => IdFate::Destroyed,
            Some(_) => {
                // A restore is never metadata-only.
                window_props.record(id.as_ref(), None);
                IdFate::Updated
            }
            None => {
                fates.remove(id);
                continue;
            }
        };
        if fates.insert(id.clone(), fate).is_none() {
            order.push(id.clone());
        }
    }
}

/// Whether the stored Message `msg` stays in a `Message/query` result for
/// `account_id`: the owner may view its Chat ([`owner_may_view_chat`]). A
/// Message without a `chatId` stays.
fn message_listed(inner: &Inner, msg: Option<&serde_json::Value>, account_id: &Id) -> bool {
    msg.and_then(|obj| obj.get("chatId"))
        .and_then(|v| v.as_str())
        .is_none_or(|cid| owner_may_view_chat(inner, account_id, &Id::from(cid)))
}

/// Whether the stored Space `space` stays in a `Space/query` result for
/// `account_id`: the owner is a member, or `want_public` (the filter holds
/// `isPublic: true`) and the Space is public and publicly previewable
/// (draft-atwood-jmap-chat-00 §Space/query).
fn space_listed(space: &serde_json::Value, account_id: &Id, want_public: bool) -> bool {
    let flag = |k: &str| space.get(k).and_then(serde_json::Value::as_bool) == Some(true);
    let is_member = space
        .get("members")
        .and_then(|v| v.as_array())
        .is_some_and(|ms| {
            ms.iter()
                .any(|mm| mm.get("id").and_then(|v| v.as_str()) == Some(account_id.as_ref()))
        });
    is_member || (want_public && flag("isPublic") && flag("isPubliclyPreviewable"))
}

/// Whether the owner may see the messages of Chat `chat_id`
/// (draft-atwood-jmap-chat-00 §Message/query `"view"` gate). Only
/// channel Chats are gated; an unknown Chat is visible.
fn owner_may_view_chat(inner: &Inner, account_id: &Id, chat_id: &Id) -> bool {
    let Some(chat) = inner
        .objects_ref("Chat", account_id.as_ref())
        .and_then(|m| m.get(chat_id))
    else {
        return true;
    };
    if chat.get("kind").and_then(|v| v.as_str()) != Some("channel") {
        return true;
    }
    owner_channel_permissions(inner, account_id, chat)
        .is_some_and(|perms| perms.contains(&ChatPermission::View))
}

/// Resolve the caller's highest role `position` within `space_val`.
///
/// `caller_id` is the caller's member entry id (the accountId), as in
/// [`caller_effective_permissions`].
///
/// Returns `Some(max position)` if the caller is a member; the value
/// is at least 0 (a member with no explicit roles implicitly holds
/// `@everyone` at position 0). Returns `None` if the caller is not
/// a member of the Space.
fn caller_highest_position(space_val: &serde_json::Value, caller_id: &Id) -> Option<u64> {
    let members = space_val.get("members").and_then(|v| v.as_array())?;
    let member = members
        .iter()
        .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(caller_id.as_ref()))?;
    let role_ids: HashSet<String> = member
        .get("roleIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut max: u64 = 0;
    if let Some(roles) = space_val.get("roles").and_then(|v| v.as_array()) {
        for role in roles {
            let Some(rid) = role.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if !role_ids.contains(rid) {
                continue;
            }
            let Some(pos) = role.get("position").and_then(|v| v.as_u64()) else {
                continue;
            };
            if pos > max {
                max = pos;
            }
        }
    }
    Some(max)
}

/// Look up an existing role's `position` by id.
/// The `roleIds` currently held by member `member_id`, or an empty set
/// when the member is absent (the apply pass reports `notFound`).
fn member_role_ids<'a>(space_val: &'a serde_json::Value, member_id: &str) -> HashSet<&'a str> {
    space_val
        .get("members")
        .and_then(|v| v.as_array())
        .and_then(|ms| {
            ms.iter()
                .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(member_id))
        })
        .and_then(|m| m.get("roleIds"))
        .and_then(|v| v.as_array())
        .map(|ids| ids.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default()
}

fn role_position(space_val: &serde_json::Value, role_id: &str) -> Option<u64> {
    let roles = space_val.get("roles").and_then(|v| v.as_array())?;
    roles
        .iter()
        .find(|r| r.get("id").and_then(|v| v.as_str()) == Some(role_id))
        .and_then(|r| r.get("position").and_then(|v| v.as_u64()))
}

// ---------------------------------------------------------------------------
// Message filter helpers (draft-atwood-jmap-chat-00 §4.13)
// ---------------------------------------------------------------------------

/// A broadcast mention whose scope resolves to include the owner
/// satisfies hasMention. The [`MemoryBackend`] reference impl resolves:
///   "everyone" -> true (owner is always a member)
///   "here"     -> true (reference impl: all accounts active)
///   "admins"   -> `owner_is_admin()` (see [`owner_is_chat_admin`])
/// Unknown scopes -> false (defensive: do not match on unrecognized scope)
fn broadcast_mention_matches_owner(
    bm: &serde_json::Value,
    owner_is_admin: impl FnOnce() -> bool,
) -> bool {
    match bm.get("scope").and_then(|v| v.as_str()) {
        Some("everyone") => true,
        Some("here") => true,
        Some("admins") => owner_is_admin(),
        _ => false, // unknown scope: conservative no-match
    }
}

/// Whether the owner holds administrative authority in the Chat
/// `chat_id`, the reference impl's predicate for the `"admins"`
/// broadcast scope.
///
/// draft-atwood-jmap-chat-00 §`BroadcastMention`: `"admins"` is "members
/// holding administrative authority in the Space or Chat; the predicate
/// that defines "admin" ... is deployment-defined". The predicate here
/// is evaluated against the owner's member entry (accountId):
/// - group: the owner's `ChatMember` `role` is `"admin"` (§`ChatMember`);
/// - channel: the owner's Space permissions include `"manage_members"`
///   or `"manage_space"`, the holders §Space/set last-administrator
///   protection keeps;
/// - direct, or a Chat that is not stored: no admins.
fn owner_is_chat_admin(
    inner: &Inner,
    account_id: &Id,
    chat_id: Option<&serde_json::Value>,
) -> bool {
    let Some(chat) = chat_id.and_then(|v| v.as_str()).and_then(|id| {
        inner
            .objects_ref("Chat", account_id.as_ref())?
            .get(&Id::from(id))
    }) else {
        return false;
    };
    match chat.get("kind").and_then(|v| v.as_str()) {
        Some("group") => is_group_admin(chat, account_id),
        Some("channel") => chat
            .get("spaceId")
            .and_then(|v| v.as_str())
            .and_then(|sid| {
                inner
                    .objects_ref("Space", account_id.as_ref())?
                    .get(&Id::from(sid))
            })
            .and_then(|space| {
                caller_effective_permissions(space, account_id, inner.everyone_in(space))
            })
            .is_some_and(|perms| {
                perms.contains(&ChatPermission::ManageMembers)
                    || perms.contains(&ChatPermission::ManageSpace)
            }),
        _ => false,
    }
}

/// Whether `member_id`'s entry in group `chat`'s `members` has
/// `role: "admin"` (draft-atwood-jmap-chat-00 §`ChatMember`).
fn is_group_admin(chat: &serde_json::Value, member_id: &Id) -> bool {
    chat.get("members")
        .and_then(|v| v.as_array())
        .is_some_and(|members| {
            members.iter().any(|m| {
                m.get("id").and_then(|v| v.as_str()) == Some(member_id.as_ref())
                    && m.get("role").and_then(|v| v.as_str()) == Some("admin")
            })
        })
}

/// The id of a stored `CustomEmoji` other than `except` with the same
/// `name` and scope as `emoji`.
///
/// draft-atwood-jmap-chat-00 §`CustomEmoji` `name`: "MUST be unique within
/// its scope (Space or server-global)." The scope is `spaceId`; an absent
/// or null `spaceId` is the server-global scope.
fn emoji_name_holder(
    inner: &Inner,
    account_id: &Id,
    emoji: &serde_json::Value,
    except: Option<&Id>,
) -> Option<Id> {
    let scope = |e: &serde_json::Value| e.get("spaceId").filter(|v| !v.is_null()).cloned();
    inner
        .objects_ref("CustomEmoji", account_id.as_ref())?
        .iter()
        .find(|(id, e)| {
            Some(*id) != except && e.get("name") == emoji.get("name") && scope(e) == scope(emoji)
        })
        .map(|(id, _)| id.clone())
}

/// The `spaceId` of a stored `CustomEmoji`; `None` for a server-global one.
fn emoji_scope(emoji: &serde_json::Value) -> Option<serde_json::Value> {
    emoji.get("spaceId").filter(|v| !v.is_null()).cloned()
}

/// How many stored `CustomEmoji` of `account_id` belong to Space `space`,
/// for [`ChatLimits::max_custom_emoji_per_space`].
fn emoji_count_in_space(inner: &Inner, account_id: &str, space: &serde_json::Value) -> u64 {
    inner.objects_ref("CustomEmoji", account_id).map_or(0, |m| {
        m.values()
            .filter(|e| emoji_scope(e).as_ref() == Some(space))
            .fold(0, |n, _| n.saturating_add(1))
    })
}

/// Whether the blob of `emoji` is larger than
/// [`ChatLimits::max_custom_emoji_bytes`]. The size is the one recorded
/// with `MemoryBackend::set_attachment_blob_for_test`, the same store
/// [`ChatResolvers::attachment_blob`] reports; an unrecorded blob is not
/// checked, as there.
fn emoji_blob_over_cap(
    inner: &Inner,
    account_id: &Id,
    emoji: &serde_json::Value,
    limits: &ChatLimits,
) -> bool {
    let (Some(max), Some(blob_id)) = (
        limits.max_custom_emoji_bytes,
        emoji.get("blobId").and_then(serde_json::Value::as_str),
    ) else {
        return false;
    };
    inner
        .attachment_blobs
        .get(&(account_id.as_ref().to_owned(), Id::from(blob_id)))
        .is_some_and(|b| b.size > max)
}

/// An `overQuota` [`SetError`] (RFC 8620 §5.3) with a static `description`.
fn over_quota_error(description: &str) -> BackendSetError<MemoryError> {
    BackendSetError::SetError(Box::new(
        SetError::new(SetErrorType::OverQuota).with_description(description),
    ))
}

/// Order two stored objects by RFC 8620 §5.5 `sort` comparators
/// (`property`, `isAscending` defaulting to `true`).
///
/// An absent or null property sorts last in either direction
/// (draft-atwood-jmap-chat-00 §ChatContact/query "`ChatContact`s for which
/// the field is absent sort last"; §Chat/query "chats without messages
/// sort last").
///
/// Two `UTCDate` strings compare chronologically ([`utc_date_key`]): RFC
/// 8620 §1.4 omits a zero time-secfrac, so byte-wise `...:05Z` sorts
/// after `...:05.001Z` (bd:JMAP-rvp2).
///
/// ponytail: other strings compare byte-wise, ignoring `collation`.
/// Values of mismatched JSON types compare equal.
fn compare_by_sort(
    a: &serde_json::Value,
    b: &serde_json::Value,
    comparators: &[serde_json::Value],
) -> std::cmp::Ordering {
    use serde_json::Value;
    use std::cmp::Ordering;
    for c in comparators {
        let Some(property) = c.get("property").and_then(Value::as_str) else {
            continue;
        };
        let x = a.get(property).filter(|v| !v.is_null());
        let y = b.get(property).filter(|v| !v.is_null());
        let ord = match (x, y) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(x), Some(y)) => {
                let ord = match (x, y) {
                    (Value::String(x), Value::String(y)) => {
                        match (utc_date_key(x), utc_date_key(y)) {
                            (Some(x), Some(y)) => x.cmp(&y),
                            _ => x.cmp(y),
                        }
                    }
                    (Value::Number(x), Value::Number(y)) => x
                        .as_f64()
                        .partial_cmp(&y.as_f64())
                        .unwrap_or(Ordering::Equal),
                    (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
                    _ => Ordering::Equal,
                };
                if c.get("isAscending").and_then(Value::as_bool) == Some(false) {
                    ord.reverse()
                } else {
                    ord
                }
            }
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

/// Chronological sort key of an RFC 8620 §1.4 `UTCDate` string: whole
/// epoch seconds, then the fraction digits without trailing zeros, which
/// order lexicographically as they do numerically. `None` when `s` is not
/// a `UTCDate`.
fn utc_date_key(s: &str) -> Option<(i64, &str)> {
    let secs = jmap_types::UTCDate::from(s).to_epoch_seconds().ok()?;
    let frac = s
        .strip_suffix('Z')?
        .split_once('.')
        .map_or("", |(_, f)| f.trim_end_matches('0'));
    Some((secs, frac))
}

/// Check whether a stored object of type `type_name` passes an RFC 8620
/// §5.5 filter: a `FilterOperator` (`AND` / `OR` / `NOT` over `conditions`)
/// or a type-specific `FilterCondition` (see [`condition_matches`]).
fn filter_matches(
    inner: &Inner,
    type_name: &str,
    obj: &serde_json::Value,
    filter: &serde_json::Value,
    account_id: &Id,
) -> bool {
    let mut conditions = filter
        .get("conditions")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten();
    let sub = |f: &serde_json::Value| filter_matches(inner, type_name, obj, f, account_id);
    // RFC 8620 §5.5: "AND: All of the conditions must match", "OR: At
    // least one of the conditions must match", "NOT: None of the
    // conditions must match".
    match filter.get("operator").and_then(serde_json::Value::as_str) {
        Some("AND") => conditions.all(sub),
        Some("OR") => conditions.any(sub),
        Some("NOT") => !conditions.any(sub),
        _ => condition_matches(inner, type_name, obj, filter, account_id),
    }
}

/// The six draft-ietf-jmap-metadata-05 §3.6 `FilterCondition` fields.
const METADATA_CONDITION_KEYS: [&str; 6] = [
    "metadataExists",
    "privateMetadataExists",
    "metadataTextContains",
    "privateMetadataTextContains",
    "metadataTextEquals",
    "privateMetadataTextEquals",
];

/// Validate the draft-ietf-jmap-metadata-05 §3.6 conditions on every leaf
/// of `filter`, a `FilterCondition` or `FilterOperator` tree (RFC 8620 §5.5),
/// before any object is matched.
///
/// A type without `info` has no metadata (-05 §1.2.1: it "does not gain
/// the metadata or privateMetadata properties"), so a metadata leaf is
/// `unsupportedFilter` (RFC 8620 §5.5: "The filter is syntactically valid,
/// but the server cannot process it"). Otherwise
/// [`MetadataCondition::take_from`] applies -05 §3.6: a malformed path is
/// `invalidArguments`, and a `privateMetadata*` condition is
/// `unsupportedFilter` because `supportsPrivate` is false.
fn check_metadata_filter(
    filter: &serde_json::Value,
    info: Option<&DataTypeMetadataInfo>,
) -> Result<(), BackendQueryError<MemoryError>> {
    let unsupported = |description: String| {
        let mut err = jmap_types::JmapError::unsupported_filter();
        err.description = Some(description);
        BackendQueryError::Method(err)
    };
    if filter.get("operator").is_some() {
        return filter
            .get("conditions")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .try_for_each(|f| check_metadata_filter(f, info));
    }
    let Some(leaf) = filter.as_object() else {
        return Ok(());
    };
    if !METADATA_CONDITION_KEYS
        .iter()
        .any(|k| leaf.contains_key(*k))
    {
        return Ok(());
    }
    let Some(info) = info else {
        return Err(unsupported(
            "metadata filter conditions are not supported".to_owned(),
        ));
    };
    MetadataCondition::take_from(&mut leaf.clone(), info)
        .map(drop)
        .map_err(|e| match e {
            MetadataFilterError::InvalidArguments(d) => {
                BackendQueryError::Method(jmap_types::JmapError::invalid_arguments(d))
            }
            other => unsupported(other.to_string()),
        })
}

/// Whether a stored object passes the draft-ietf-jmap-metadata-05 §3.6
/// conditions of one `FilterCondition` `cond`, matched against its
/// `metadata` (absent means `{}`, -05 §2). A leaf without them matches.
/// The `privateMetadata*` conditions never reach this point:
/// [`check_metadata_filter`] rejects them, since this backend has
/// `supportsPrivate` false.
fn metadata_leaf_matches(obj: &serde_json::Value, cond: &serde_json::Value) -> bool {
    <MetadataCondition as serde::Deserialize>::deserialize(cond)
        .is_ok_and(|c| c.matches(obj.get("metadata").and_then(|m| m.as_object()), None))
}

/// Whether `filter`, a `FilterCondition` or a `FilterOperator` tree (RFC 8620
/// §5.5), contains an `isPublic: true` `FilterCondition` at any depth.
fn has_is_public_true(filter: &serde_json::Value) -> bool {
    filter.get("isPublic") == Some(&serde_json::Value::Bool(true))
        || filter
            .get("conditions")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|cs| cs.iter().any(has_is_public_true))
}

/// Check whether a stored object passes one `FilterCondition` of the
/// draft-atwood-jmap-chat-00 `/query` method for `type_name`; all supplied
/// keys must match (AND semantics).
///
/// - Chat (§Chat/query): `kind`, `muted`.
/// - `ChatContact` (§ChatContact/query): `blocked`, `presence`, and
///   `identity` ("equals the value octet for octet").
/// - Message: see [`message_matches_filter`].
/// - Space (§Space/query): `name` ("substring match"), `isPublic`.
/// - `CustomEmoji` (§CustomEmoji/query): `spaceId`; absent returns all.
/// - Chat, Message and Space also take the draft-ietf-jmap-metadata-05
///   §3.6 conditions; see [`metadata_leaf_matches`].
///
/// A Boolean property absent from the stored object takes its `false`
/// default.
fn condition_matches(
    inner: &Inner,
    type_name: &str,
    obj: &serde_json::Value,
    cond: &serde_json::Value,
    account_id: &Id,
) -> bool {
    let eq = |k: &str| cond.get(k).is_none_or(|want| obj.get(k) == Some(want));
    let flag_eq = |k: &str| {
        cond.get(k)
            .and_then(serde_json::Value::as_bool)
            .is_none_or(|want| {
                obj.get(k)
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
                    == want
            })
    };
    match type_name {
        "Chat" => eq("kind") && flag_eq("muted") && metadata_leaf_matches(obj, cond),
        "ChatContact" => flag_eq("blocked") && eq("presence") && eq("identity"),
        "Message" => {
            message_matches_filter(inner, obj, cond, account_id)
                && metadata_leaf_matches(obj, cond)
                && message_where_matches(inner, obj, cond)
        }
        "Space" => {
            flag_eq("isPublic")
                && metadata_leaf_matches(obj, cond)
                && cond
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|part| {
                        obj.get("name")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|name| name.contains(part))
                    })
        }
        "CustomEmoji" => eq("spaceId"),
        _ => true,
    }
}

/// Check whether a stored Message JSON value passes one
/// draft-atwood-jmap-chat-00 §Message/query `FilterCondition`.
///
/// Supported filter keys (`text` is refused by the handler):
/// - `chatId`, `threadRootId`, `topicId`: exact match against the
///   message's field of the same name
/// - `hasAttachment`: whether `attachments` is non-empty
/// - `hasMention`: whether the message mentions the owner — either a
///   `mentions` entry whose `id` is `account_id` or a `broadcastMentions`
///   entry whose scope resolves to include the owner via
///   [`broadcast_mention_matches_owner`]
///
/// All supplied filter keys must match (AND semantics).
fn message_matches_filter(
    inner: &Inner,
    obj: &serde_json::Value,
    filter: &serde_json::Value,
    account_id: &Id,
) -> bool {
    // §Message/query `chatId`, `threadRootId` ("Return only messages in
    // this thread") and `topicId` ("Return only messages whose `topicId`
    // equals this value"). An encrypted Message carries no `topicId`, so
    // it never matches that filter.
    let eq = |k: &str| filter.get(k).is_none_or(|want| obj.get(k) == Some(want));
    if !(eq("chatId") && eq("threadRootId") && eq("topicId")) {
        return false;
    }

    // §Message/query `hasAttachment`: "Filter to messages with or without
    // attachments."
    if let Some(want) = filter.get("hasAttachment").and_then(|v| v.as_bool()) {
        let has = obj
            .get("attachments")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty());
        if has != want {
            return false;
        }
    }

    // draft-atwood-jmap-chat-00 §Message/query `hasMention`: "the
    // accountId appears in `mentions`, OR `broadcastMentions` contains a
    // scope whose resolved recipient set includes the owner."
    if let Some(want) = filter.get("hasMention").and_then(|v| v.as_bool()) {
        let has_direct = obj
            .get("mentions")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| {
                arr.iter()
                    .any(|m| m.get("id").and_then(|v| v.as_str()) == Some(account_id.as_ref()))
            });
        let has = has_direct
            || obj
                .get("broadcastMentions")
                .and_then(|v| v.as_array())
                .is_some_and(|arr| {
                    arr.iter().any(|bm| {
                        broadcast_mention_matches_owner(bm, || {
                            owner_is_chat_admin(inner, account_id, obj.get("chatId"))
                        })
                    })
                });
        if has != want {
            return false;
        }
    }

    true
}

/// Every JMAP Search `where` in the `type_name` filter `filter` checked
/// against `search`, the backend's capability (crate-jmap
/// docs/specs/jmap-search.md §Errors), so a direct `query_objects` call
/// cannot evaluate an expression the handlers would refuse.
/// `unsupportedFilter` without the capability, and for a type that is not
/// listed in it.
fn check_where(
    filter: &serde_json::Value,
    type_name: &str,
    search: Option<&jmap_search::SearchCapability>,
) -> Result<(), BackendQueryError<MemoryError>> {
    for w in jmap_search::where_values(filter) {
        let Some(cap) = search else {
            return Err(BackendQueryError::Method(
                jmap_types::JmapError::unsupported_filter(),
            ));
        };
        jmap_search::check_where(w, type_name, cap).map_err(BackendQueryError::Method)?;
    }
    Ok(())
}

/// Whether the stored Message `obj` passes the JMAP Search `where` of the
/// `FilterCondition` `cond` (crate-jmap docs/specs/jmap-search.md); a
/// condition without `where` passes, and one that does not parse (which
/// the handler and [`check_where`] refuse first) fails.
///
/// The candidate is `obj` without `editHistory` unless edit history is
/// retained, as `Message/get` returns it; `$text` is a case-insensitive
/// (`i;unicode-casemap`) substring of `body`.
fn message_where_matches(inner: &Inner, obj: &serde_json::Value, cond: &serde_json::Value) -> bool {
    struct MessageCandidate(serde_json::Value);
    impl jmap_search::Candidate for MessageCandidate {
        fn field(&self, pointer: &str) -> Option<&serde_json::Value> {
            self.0.pointer(pointer)
        }
        fn matches_text(&self, text: &str) -> bool {
            let casemap = Some("i;unicode-casemap");
            self.0
                .get("body")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|b| {
                    jmap_search::collate(b, casemap).contains(&*jmap_search::collate(text, casemap))
                })
        }
    }
    let Some(w) = cond.get("where").filter(|w| !w.is_null()) else {
        return true;
    };
    let Ok(expr) = jmap_search::Expression::parse(w) else {
        return false;
    };
    let mut json = obj.clone();
    if !inner.retains_edit_history
        && let Some(m) = json.as_object_mut()
    {
        m.remove("editHistory");
    }
    expr.matches(&MessageCandidate(json))
}

/// Return every Message id whose `chatId` field equals `chat_id`.
fn scan_messages_in_chat(inner: &Inner, account_id: &str, chat_id: &Id) -> Vec<Id> {
    let Some(msgs) = inner.objects_ref("Message", account_id) else {
        return Vec::new();
    };
    msgs.iter()
        .filter(|(_, v)| v.get("chatId").and_then(|c| c.as_str()) == Some(chat_id.as_ref()))
        .map(|(id, _)| id.clone())
        .collect()
}

/// Destroy the `ReadPosition` of every Chat in `chat_ids`, recording one
/// `ReadPosition` change entry when anything was removed.
///
/// draft-atwood-jmap-chat-00 §`ReadPosition`: the server "destroys it when
/// the Chat is destroyed". The caller holds the lock that destroyed the
/// Chats, so the cascade is atomic with it.
fn destroy_read_positions(inner: &mut Inner, account_id: &str, chat_ids: &[Id]) {
    let doomed: Vec<Id> = inner
        .objects_ref("ReadPosition", account_id)
        .map(|positions| {
            positions
                .iter()
                .filter(|(_, v)| {
                    v.get("chatId")
                        .and_then(|c| c.as_str())
                        .is_some_and(|c| chat_ids.iter().any(|id| id.as_ref() == c))
                })
                .map(|(id, _)| id.clone())
                .collect()
        })
        .unwrap_or_default();
    if doomed.is_empty() {
        return;
    }
    let positions = inner.objects_mut("ReadPosition", account_id);
    for id in &doomed {
        positions.remove(id);
    }
    let new_state = inner.bump_state("ReadPosition", account_id);
    inner
        .change_log_mut("ReadPosition", account_id)
        .push(ChangeEntry {
            new_state,
            created: vec![],
            updated: vec![],
            destroyed: doomed,
            restored: vec![],
            updated_props: None,
        });
}

/// True if `chat_id` names an existing Chat with kind=channel and
/// `space_id` matching `space_id`.
fn channel_belongs_to_space(inner: &Inner, account_id: &str, chat_id: &Id, space_id: &Id) -> bool {
    inner
        .objects_ref("Chat", account_id)
        .and_then(|m| m.get(chat_id))
        .map(|v| {
            v.get("kind").and_then(|k| k.as_str()) == Some("channel")
                && v.get("spaceId").and_then(|s| s.as_str()) == Some(space_id.as_ref())
        })
        .unwrap_or(false)
}

/// Return every channel-kind Chat whose `categoryId` equals `target_id`.
fn scan_channels_in_category(inner: &Inner, account_id: &str, target_id: &Id) -> Vec<Id> {
    let Some(chats) = inner.objects_ref("Chat", account_id) else {
        return Vec::new();
    };
    chats
        .iter()
        .filter(|(_, v)| {
            v.get("kind").and_then(|k| k.as_str()) == Some("channel")
                && v.get("categoryId").and_then(|c| c.as_str()) == Some(target_id.as_ref())
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// Remove `ids` from every category's `channelIds` so a channel being
/// assigned elsewhere keeps a single home (draft §Category: "The server
/// MUST keep them consistent").
fn remove_from_categories<S: AsRef<str>>(cats: &mut [serde_json::Value], ids: &[S]) {
    for cat in cats {
        if let Some(ch_ids) = cat.get_mut("channelIds").and_then(|v| v.as_array_mut()) {
            ch_ids.retain(|v| {
                v.as_str()
                    .is_none_or(|s| !ids.iter().any(|id| id.as_ref() == s))
            });
        }
    }
}

/// Set or clear a Chat's `categoryId` field in place. Silently no-ops if
/// the Chat does not exist (the caller has already validated existence
/// via `channel_belongs_to_space` or `scan_channels_in_category`).
fn set_channel_category(inner: &mut Inner, account_id: &str, chat_id: &Id, new_cat: Option<&Id>) {
    let map = inner.objects_mut("Chat", account_id);
    let Some(chat_val) = map.get_mut(chat_id) else {
        return;
    };
    let obj = match chat_val {
        serde_json::Value::Object(o) => o,
        _ => return,
    };
    match new_cat {
        Some(cat_id) => {
            obj.insert(
                "categoryId".to_owned(),
                serde_json::Value::String(cat_id.as_ref().to_owned()),
            );
        }
        None => {
            obj.remove("categoryId");
        }
    }
}

/// Per-variant rejection text for the `#[non_exhaustive]`
/// future-variant catch-all in `apply_space_patch_impl`.
///
/// As of `bd:JMAP-g7wu.2.4.3` all twelve known `SpacePatchOp`
/// variants (Role/Member/Channel/Category) are routed to dedicated
/// `apply_*` helpers and never reach this stub. Only an
/// `#[non_exhaustive]`-added future variant — visible after a
/// `jmap-chat-types` upgrade but before the corresponding handler
/// lands here — would fall through.
fn stub_description(op: &SpacePatchOp) -> String {
    let _ = op;
    "unknown SpacePatchOp variant (tracked under bd:JMAP-g7wu.2.4)".to_owned()
}

fn variant_name(op: &SpacePatchOp) -> &'static str {
    match op {
        SpacePatchOp::AddRole(_) => "AddRole",
        SpacePatchOp::RemoveRole(_) => "RemoveRole",
        SpacePatchOp::UpdateRole { .. } => "UpdateRole",
        SpacePatchOp::AddMember(_) => "AddMember",
        SpacePatchOp::RemoveMember(_) => "RemoveMember",
        SpacePatchOp::UpdateMember { .. } => "UpdateMember",
        SpacePatchOp::AddChannel(_) => "AddChannel",
        SpacePatchOp::RemoveChannel(_) => "RemoveChannel",
        SpacePatchOp::UpdateChannel { .. } => "UpdateChannel",
        SpacePatchOp::AddCategory(_) => "AddCategory",
        SpacePatchOp::RemoveCategory(_) => "RemoveCategory",
        SpacePatchOp::UpdateCategory { .. } => "UpdateCategory",
        _ => "Unknown",
    }
}

/// The conformance-suite seam for one caller type: the `test-helpers`
/// setters stand in for account provisioning, seeding and the outbound
/// queue, and `$caller` is the caller of every request.
#[cfg(all(feature = "testkit", feature = "test-helpers"))]
macro_rules! conformance_backend {
    ($ctx:ty, $doc:literal, |$account:ident| $caller:expr) => {
        impl crate::testkit::ConformanceBackend for MemoryBackend<$ctx> {
            #[doc = $doc]
            fn caller(&self, $account: &Id) -> $ctx {
                $caller
            }

            async fn add_account(&self, account_id: &Id, owner_user_id: &str) {
                self.register_account(account_id);
                self.set_owner_user_id_for_test(account_id, owner_user_id);
            }

            /// # Panics
            ///
            /// If `object` has no `id` string.
            async fn seed(
                &self,
                account_id: &Id,
                type_name: &'static str,
                object: serde_json::Value,
            ) {
                let id = object["id"]
                    .as_str()
                    .unwrap_or_else(|| {
                        panic!("seed: {type_name} object has no `id` string: {object}")
                    })
                    .to_owned();
                self.insert_object_for_test(type_name, account_id.as_ref(), &id, object);
            }

            fn take_outbound_events(&self) -> Option<Vec<crate::OutboundEvent>> {
                Some(self.take_outbound_events_for_test())
            }
        }
    };
}

#[cfg(all(feature = "testkit", feature = "test-helpers"))]
conformance_backend!(
    (),
    "A caller without identity: every request acts as every account's owner.",
    |_account_id| ()
);

#[cfg(all(feature = "testkit", feature = "test-helpers"))]
conformance_backend!(
    Id,
    "The account id: the owner's Space member id (draft-atwood-jmap-chat-00 §Terminology).",
    |account_id| account_id.clone()
);

// ---------------------------------------------------------------------------
// ConditionalBackend (draft-ietf-jmap-conditional-02)
// ---------------------------------------------------------------------------

/// Conditional chat Foo/set (bd JMAP-y1yu.9): the whole store is one
/// [`ScopedState`], so a scope isolates every type in every account, and an
/// atomic rollback restores objects, state strings, change logs, push
/// subscriptions and the queued lifecycle and outbound events, so nothing
/// is announced for a change that never happened (§4.3). Under an atomic
/// scope the backend leaves its cross-object checks (`CustomEmoji` names and
/// per-Space counts, the push subscription cap) to the commit, which
/// checks the final state (`final_state_failures`).
impl<C: MemoryCaller> ConditionalBackend for MemoryBackend<C> {
    async fn begin_set(
        &self,
        _caller: &C,
        request: SetScopeRequest<'_>,
    ) -> Result<Box<dyn SetScope>, BeginSetError<MemoryError>> {
        Ok(self.inner.open(request, final_state_failures).await)
    }
}

/// The changes an atomic scope made that break a cross-object constraint
/// in the state it would commit (conditional-02 §4.2):
///
/// - two `CustomEmoji` with one `name` in one scope (account-wide or one
///   Space): `alreadyExists` with `existingId` on a create,
///   `invalidProperties` `name` on an update, as outside a scope;
/// - a Space holding more `CustomEmoji` than
///   [`ChatLimits::max_custom_emoji_per_space`]: `overQuota` on the
///   creates in that Space (jmap-chat-implementer-guide §2.2);
/// - more than [`MAX_PUSH_SUBSCRIPTIONS`] push subscriptions:
///   `overQuota` on the creates.
///
/// Only objects the scope created or changed are reported, once each.
fn final_state_failures(before: &Inner, after: &Inner) -> Vec<DeferredFailure> {
    let mut failures = Vec::new();
    let scope = |e: &serde_json::Value| e.get("spaceId").filter(|v| !v.is_null()).cloned();
    {
        let (type_name, property) = ("CustomEmoji", "name");
        for (account, objects) in after.objects.get(type_name).into_iter().flatten() {
            let old = before.objects_ref(type_name, account);
            for (id, obj) in objects {
                let op = match old.and_then(|o| o.get(id)) {
                    None => SetOp::Create(id.clone()),
                    Some(prev) if prev != obj => SetOp::Update(id.clone()),
                    Some(_) => continue,
                };
                let clash = objects.iter().find(|(other, o)| {
                    *other != id && o.get(property) == obj.get(property) && scope(o) == scope(obj)
                });
                if let Some((existing, _)) = clash {
                    let error = match op {
                        SetOp::Create(_) => SetError::new(SetErrorType::AlreadyExists)
                            .with_existing_id(existing.clone()),
                        _ => SetError::new(SetErrorType::InvalidProperties)
                            .with_properties([property]),
                    };
                    failures.push(DeferredFailure::new(op, error));
                }
            }
        }
    }
    if let Some(max) = after
        .limits_override
        .unwrap_or_default()
        .max_custom_emoji_per_space
    {
        for (account, objects) in after.objects.get("CustomEmoji").into_iter().flatten() {
            let old = before.objects_ref("CustomEmoji", account);
            for (id, obj) in objects {
                let Some(space) = emoji_scope(obj) else {
                    continue;
                };
                let created = old.is_none_or(|o| !o.contains_key(id));
                let reported = failures
                    .iter()
                    .any(|f| matches!(&f.op, SetOp::Create(c) if c == id));
                if created
                    && !reported
                    && emoji_count_in_space(after, account, &space) > u64::from(max)
                {
                    failures.push(DeferredFailure::new(
                        SetOp::Create(id.clone()),
                        SetError::new(SetErrorType::OverQuota)
                            .with_description(crate::emoji::TOO_MANY_EMOJI),
                    ));
                }
            }
        }
    }
    if after.push_subscriptions.len() > MAX_PUSH_SUBSCRIPTIONS {
        for id in after.push_subscriptions.keys() {
            if !before.push_subscriptions.contains_key(id) {
                failures.push(DeferredFailure::new(
                    SetOp::Create(id.clone()),
                    SetError::new(SetErrorType::OverQuota).with_description(format!(
                        "at most {MAX_PUSH_SUBSCRIPTIONS} push subscriptions per user"
                    )),
                ));
            }
        }
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    use jmap_chat_types::ChatContact;
    use std::collections::HashSet;

    /// Oracle: RFC 8620 §5.2 /changes rules, expected lists written by hand.
    /// "If a record has been created AND destroyed since the old state, the
    /// server SHOULD remove the id from the response entirely"; a record
    /// created then updated is reported only in `created`; one updated then
    /// destroyed is reported only in `destroyed`.
    #[tokio::test]
    async fn get_changes_dedups_ids_across_window() {
        let backend = MemoryBackend::<()>::default();
        let id = |s: &str| Id::from(s);
        {
            let mut inner = backend.inner.lock_unscoped();
            let log = inner.change_log_mut(ChatContact::TYPE_NAME, "acc1");
            log.push(ChangeEntry {
                new_state: 1,
                created: vec![id("eph"), id("fresh")],
                updated: vec![],
                destroyed: vec![],
                restored: vec![],
                updated_props: None,
            });
            log.push(ChangeEntry {
                new_state: 2,
                created: vec![],
                updated: vec![id("fresh"), id("old"), id("doomed")],
                destroyed: vec![id("eph")],
                restored: vec![],
                updated_props: None,
            });
            log.push(ChangeEntry {
                new_state: 3,
                created: vec![],
                updated: vec![id("old")],
                destroyed: vec![id("doomed"), id("gone")],
                restored: vec![],
                updated_props: None,
            });
        }

        let changes = backend
            .get_changes::<ChatContact>(
                &(),
                &id("acc1"),
                jmap_server::ChangesParams::new(&State::from("0")),
            )
            .await
            .expect("get_changes must succeed");

        assert_eq!(changes.created, vec![id("fresh")]);
        assert_eq!(changes.updated, vec![id("old")]);
        assert_eq!(changes.destroyed, vec![id("doomed"), id("gone")]);
    }

    /// Oracle: draft-atwood-jmap-chat-00 §Message/changes, expected lists
    /// written by hand. "When a Message is created and hard-deleted ...
    /// between the `sinceState` and the new state ... Servers SHOULD list it
    /// in `destroyed`" — unlike the RFC 8620 §5.2 omit-both rule the other
    /// chat types follow (bd:JMAP-ic0j.76).
    #[tokio::test]
    async fn get_changes_lists_created_and_destroyed_message_in_destroyed() {
        let backend = MemoryBackend::<()>::default();
        let id = |s: &str| Id::from(s);
        {
            let mut inner = backend.inner.lock_unscoped();
            let log = inner.change_log_mut(jmap_chat_types::Message::TYPE_NAME, "acc1");
            log.push(ChangeEntry {
                new_state: 1,
                created: vec![id("burnt"), id("kept")],
                updated: vec![],
                destroyed: vec![],
                restored: vec![],
                updated_props: None,
            });
            log.push(ChangeEntry {
                new_state: 2,
                created: vec![],
                updated: vec![id("burnt")],
                destroyed: vec![],
                restored: vec![],
                updated_props: None,
            });
            log.push(ChangeEntry {
                new_state: 3,
                created: vec![],
                updated: vec![],
                destroyed: vec![id("burnt")],
                restored: vec![],
                updated_props: None,
            });
        }

        let changes = backend
            .get_changes::<jmap_chat_types::Message>(
                &(),
                &id("acc1"),
                jmap_server::ChangesParams::new(&State::from("0")),
            )
            .await
            .expect("get_changes must succeed");

        assert_eq!(changes.created, vec![id("kept")]);
        assert!(changes.updated.is_empty());
        assert_eq!(changes.destroyed, vec![id("burnt")]);
    }

    /// Oracle: RFC 8620 §1.4 — a UTCDate is an RFC 3339 instant whose zero
    /// time-secfrac "MUST be omitted", so `00:00:01Z` is one millisecond
    /// after `00:00:00.999Z` and before `00:00:01.001Z` (bd:JMAP-rvp2).
    #[test]
    fn compare_by_sort_orders_utc_dates_chronologically() {
        use serde_json::json;
        let comparators = [json!({ "property": "receivedAt", "isAscending": true })];
        let mut msgs = [
            json!({ "id": "c", "receivedAt": "2026-01-01T00:00:01.001Z" }),
            json!({ "id": "b", "receivedAt": "2026-01-01T00:00:01Z" }),
            json!({ "id": "a", "receivedAt": "2026-01-01T00:00:00.999Z" }),
            json!({ "id": "d", "receivedAt": "2026-01-01T00:00:01.01Z" }),
        ];
        msgs.sort_by(|x, y| compare_by_sort(x, y, &comparators));
        let ids: Vec<&str> = msgs.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["a", "b", "c", "d"]);

        let descending = [json!({ "property": "receivedAt", "isAscending": false })];
        msgs.sort_by(|x, y| compare_by_sort(x, y, &descending));
        let ids: Vec<&str> = msgs.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["d", "c", "b", "a"]);
    }

    /// Oracle: invite codes are CSPRNG-derived, so a batch of generated codes
    /// must show high entropy — no duplicates across a large sample, no
    /// monotone-in-time leakage, no shared prefix.
    ///
    /// This is a behavioural canary on bd:JMAP-sc1b.93. The pre-fix
    /// nanosecond-derived impl produced strictly monotone-in-time output
    /// with a 16-byte-wide identical prefix between consecutive calls; the
    /// CSPRNG impl does not.
    ///
    /// The test deliberately makes no claim about the *value* of any single
    /// code (that would require the code under test to be its own oracle).
    /// It only asserts structural properties that the failing implementation
    /// could not satisfy.
    #[tokio::test]
    async fn generate_invite_code_is_csprng() {
        let backend = MemoryBackend::<()>::default();
        const N: usize = 256;
        let mut codes: HashSet<String> = HashSet::with_capacity(N);
        for _ in 0..N {
            let code = backend
                .generate_invite_code(&(), &Id::from("acct"))
                .await
                .expect("OS CSPRNG available in tests");
            codes.insert(code);
        }
        // 256 CSPRNG samples of 128 bits each have negligible birthday-collision
        // probability (~256^2 / 2^129 ≈ 10^-34). Any duplicate indicates the
        // impl regressed to a counter, a timestamp, or a constant.
        assert_eq!(
            codes.len(),
            N,
            "expected {N} distinct invite codes; found {} duplicates",
            N - codes.len()
        );
        // Every code is 32 hex chars (16 bytes * 2).
        for c in &codes {
            assert_eq!(
                c.len(),
                32,
                "invite code must be 32 hex chars (16 random bytes); got len {} ({})",
                c.len(),
                c
            );
            assert!(
                c.chars().all(|ch| ch.is_ascii_hexdigit()),
                "invite code must be lowercase hex; got {c}"
            );
        }
        // Sanity tripwire for the pre-fix bug: the original nanos impl
        // produced sequential codes with a 10-12 char shared prefix
        // (high-order nanoseconds change slowly between two adjacent calls).
        // A CSPRNG produces near-uniform random output, so the longest
        // shared prefix across a 256-sample batch should be tiny.
        let sorted: Vec<&String> = {
            let mut v: Vec<&String> = codes.iter().collect();
            v.sort();
            v
        };
        let max_prefix: usize = sorted
            .windows(2)
            .map(|w| {
                w[0].as_bytes()
                    .iter()
                    .zip(w[1].as_bytes())
                    .take_while(|(a, b)| a == b)
                    .count()
            })
            .max()
            .unwrap_or(0);
        // Even with 256 samples a CSPRNG can incidentally produce one pair
        // sharing 4-5 hex chars; pre-fix the shared prefix was always >=10.
        assert!(
            max_prefix < 10,
            "max shared prefix across sorted codes is {max_prefix}; >=10 suggests timestamp-derived output (bd:JMAP-sc1b.93 regression)"
        );
    }

    /// Oracle: RFC 4648 §10 test vectors, with `+`/`/` mapped to `-`/`_`
    /// (§5) and `=` padding removed.
    #[test]
    fn base64url_unpadded_matches_rfc4648_vectors() {
        for (input, expected) in [
            ("", ""),
            ("f", "Zg"),
            ("fo", "Zm8"),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg"),
            ("fooba", "Zm9vYmE"),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64url_unpadded(input.as_bytes()), expected);
        }
        assert_eq!(base64url_unpadded(&[0xfb, 0xff, 0xbf]), "-_-_");
    }

    // json_merge_patch tests live in jmap-server (the function's home
    // crate as of bd:JMAP-sc1b.103). Adding chat-specific behavioural
    // canaries here is fine; merge-patch RFC 7396 conformance is not
    // re-tested per sibling.
}

#[cfg(test)]
mod memory_error_tests {
    use super::MemoryError;

    /// The `JmapAccounts::Error` contract: "Implementations MUST NOT
    /// include ... PII shaped like an email address" in `Display`
    /// output. serde_json data errors quote the offending value, so
    /// [`MemoryError::serde`] must drop the message (bd:JMAP-510h.37).
    #[test]
    fn serde_error_display_omits_offending_value() {
        let canary = "alice@example.com";
        let e = serde_json::from_value::<u64>(serde_json::Value::String(canary.into()))
            .expect_err("a string is not a u64");
        assert!(
            e.to_string().contains(canary),
            "precondition: serde_json quotes the value"
        );

        let shown = MemoryError::serde("decode", &e).to_string();
        assert!(!shown.contains(canary), "canary leaked: {shown}");
        assert!(
            shown.contains("decode") && shown.contains("Data"),
            "{shown}"
        );
    }
}

#[cfg(test)]
mod clone_tests {
    use super::MemoryBackend;
    use jmap_types::Id;

    /// Oracle (bd:JMAP-q7k6): `MemoryBackend::clone` is a shared-state
    /// clone, never a deep copy, so a clone and its original hold the
    /// same store while a fresh instance does not.
    #[test]
    fn clone_shares_store() {
        let a = MemoryBackend::<()>::default();
        let clone = a.clone();
        let fresh = MemoryBackend::<()>::default();
        a.register_account(&Id::from("acc"));
        let known = |b: &MemoryBackend<()>| b.inner.lock_unscoped().known_accounts.contains("acc");
        assert!(known(&clone), "a clone sees the original's writes");
        assert!(!known(&fresh), "a fresh backend does not");
    }
}

#[cfg(test)]
mod fixture_helper_tests {
    use super::*;
    use serde_json::json;

    /// `with_account` makes the account known (RFC 8620 §3.6.2: an
    /// unknown accountId is `accountNotFound`, so `account_exists` is the
    /// observable).
    #[tokio::test]
    async fn with_account_registers_account() {
        let acc = Id::from("acc1");
        let backend = MemoryBackend::<()>::default().with_account(&acc);
        assert!(backend.account_exists(&(), &acc).await.unwrap());
        assert!(
            !backend
                .account_exists(&(), &Id::from("acc2"))
                .await
                .unwrap()
        );
    }

    /// A seeded object is readable, registers its account, and leaves the
    /// state at its initial value. Fixture: hand-written JSON.
    #[tokio::test]
    async fn seed_object_is_readable_without_state_change() {
        let acc = Id::from("acc1");
        let backend = MemoryBackend::<()>::default();
        let before = backend
            .get_state::<jmap_chat_types::CustomEmoji>(&(), &acc)
            .await
            .unwrap();
        backend.seed_object(
            &acc,
            jmap_chat_types::CustomEmoji::TYPE_NAME,
            &Id::from("x1"),
            json!({"id": "x1", "name": "party", "blobId": "b1", "createdBy": "u1", "createdAt": "2026-01-01T00:00:00Z"}),
        );
        assert!(backend.account_exists(&(), &acc).await.unwrap());
        let (found, not_found) = backend
            .get_objects::<jmap_chat_types::CustomEmoji>(&(), &acc, Some(&[Id::from("x1")]), None)
            .await
            .unwrap();
        assert_eq!(found.len(), 1);
        assert!(not_found.is_empty());
        assert_eq!(
            backend
                .get_state::<jmap_chat_types::CustomEmoji>(&(), &acc)
                .await
                .unwrap(),
            before
        );
    }

    #[test]
    #[should_panic(expected = "not one of the known")]
    fn seed_object_rejects_unknown_type_name() {
        MemoryBackend::<()>::default().seed_object(
            &Id::from("acc1"),
            "NoSuchType",
            &Id::from("x1"),
            json!({"id": "x1"}),
        );
    }

    #[test]
    #[should_panic(expected = "does not match the `id` argument")]
    fn seed_object_rejects_id_mismatch() {
        MemoryBackend::<()>::default().seed_object(
            &Id::from("acc1"),
            jmap_chat_types::CustomEmoji::TYPE_NAME,
            &Id::from("x1"),
            json!({"id": "other"}),
        );
    }
}

#[cfg(all(test, debug_assertions))]
mod empty_account_id_tests {
    use super::{Id, MemoryBackend};

    /// Oracle: RFC 8620 §1.2, an Id "is a String of at least 1 and a
    /// maximum of 255 octets in size" (bd:JMAP-dx0s).
    #[test]
    #[should_panic(expected = "account_id must not be the empty string")]
    fn register_account_rejects_empty_id() {
        MemoryBackend::<()>::default().register_account(&Id::from(""));
    }
}

#[cfg(test)]
mod max_changes_tests {
    use super::*;
    use jmap_chat_types::ChatContact as T;

    const CALLER: () = ();

    /// A backend whose `T` log holds one state per element of `states`,
    /// each creating the listed ids.
    fn with_creates(states: &[&[&str]]) -> MemoryBackend<()> {
        let backend = MemoryBackend::<()>::default();
        let mut inner = backend.inner.lock_unscoped();
        for ids in states {
            let new_state = inner.bump_state(T::TYPE_NAME, "acc1");
            inner
                .change_log_mut(T::TYPE_NAME, "acc1")
                .push(ChangeEntry {
                    new_state,
                    created: ids.iter().map(|s| Id::from(*s)).collect(),
                    updated: vec![],
                    destroyed: vec![],
                    restored: vec![],
                    updated_props: None,
                });
        }
        drop(inner);
        backend
    }

    /// Oracle: RFC 8620 §5.2, expected pages written by hand: "the server
    /// MUST ensure the number of ids returned across "created", "updated",
    /// and "destroyed" does not exceed this limit. If there are more
    /// changes than this ..., the server SHOULD generate an update to take
    /// the client to an intermediate state, from which the client can
    /// continue to call "Foo/changes" until it is fully up to date." Three
    /// one-create states against `maxChanges` 2 page as states 1-2, then 3.
    #[tokio::test]
    async fn over_max_changes_pages_through_intermediate_state() {
        let backend = with_creates(&[&["a"], &["b"], &["c"]]);

        let first = changes(&backend, "0", 2).await.expect("first page");
        assert_eq!(sorted(first.created), [Id::from("a"), Id::from("b")]);
        assert!(first.has_more_changes);
        assert_eq!(first.new_state.as_ref(), "2");

        let rest = changes(&backend, "2", 2).await.expect("second page");
        assert_eq!(rest.created, [Id::from("c")]);
        assert!(!rest.has_more_changes);
        assert_eq!(rest.new_state.as_ref(), "3");
    }

    /// Oracle: RFC 8620 §5.2 "If it is unable to calculate an intermediate
    /// state, it MUST return a "cannotCalculateChanges" error response
    /// instead." One state creating three ids cannot be split under
    /// `maxChanges` 2.
    #[tokio::test]
    async fn one_state_over_max_changes_cannot_calculate() {
        let backend = with_creates(&[&["a", "b", "c"]]);
        assert!(matches!(
            changes(&backend, "0", 2).await,
            Err(BackendChangesError::TooManyChanges { limit: 2 })
        ));
    }

    fn sorted(mut ids: Vec<Id>) -> Vec<Id> {
        ids.sort_by(|a, b| a.as_ref().cmp(b.as_ref()));
        ids
    }

    async fn changes(
        backend: &MemoryBackend<()>,
        since: &str,
        max: u64,
    ) -> Result<ChangesResult, BackendChangesError<<MemoryBackend<()> as JmapAccounts>::Error>>
    {
        backend
            .get_changes::<T>(
                &CALLER,
                &Id::from("acc1"),
                jmap_server::ChangesParams::new(&State::from(since)).max_changes(Some(max)),
            )
            .await
    }
}

/// The final-state half of the [`ChatLimits::max_custom_emoji_per_space`]
/// cap (bd:JMAP-b9qs). The handler pre-check and the create path never
/// let a single `CustomEmoji/set` reach it, so it is driven directly.
///
/// Oracle: jmap-chat-implementer-guide §2.2: "The server MUST reject
/// `CustomEmoji/set` with `overQuota` ... when the count ... limit is
/// exceeded"; draft-ietf-jmap-conditional-02 §4.2 judges an atomic call
/// on its final state.
#[cfg(test)]
mod emoji_cap_tests {
    use super::*;

    fn emoji(name: &str, space: &str) -> serde_json::Value {
        serde_json::json!({ "name": name, "blobId": "b", "spaceId": space })
    }

    #[test]
    fn final_state_over_the_cap_fails_only_the_creates() {
        let mut before = Inner {
            limits_override: Some(ChatLimits::default().with_max_custom_emoji_per_space(Some(1))),
            ..Inner::default()
        };
        before
            .objects_mut("CustomEmoji", "acc1")
            .insert(Id::from("old"), emoji("old", "s1"));
        let mut after = before.clone();
        after
            .objects_mut("CustomEmoji", "acc1")
            .insert(Id::from("new"), emoji("new", "s1"));
        after
            .objects_mut("CustomEmoji", "acc1")
            .insert(Id::from("elsewhere"), emoji("new", "s2"));

        let failures = final_state_failures(&before, &after);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].op, SetOp::Create(Id::from("new")));
        assert_eq!(failures[0].error.error_type, SetErrorType::OverQuota);

        // At the cap (the old emoji gone): nothing fails.
        after
            .objects_mut("CustomEmoji", "acc1")
            .remove(&Id::from("old"));
        assert!(final_state_failures(&before, &after).is_empty());
    }
}
