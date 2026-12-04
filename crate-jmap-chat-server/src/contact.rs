//! `ChatContact`/* method handlers (draft-atwood-jmap-chat-00 §`ChatContact`).
//!
//! # Wire-shape contract
//!
//! Every `handle_*` function in this module conforms to the canonical JMAP
//! method shape. The `args: serde_json::Value` parameter MUST be a JSON
//! Object whose fields match the corresponding RFC 8620 §5 method shape
//! (`/get` → §5.1, `/changes` → §5.2, `/set` → §5.3,
//! `/query` → §5.5, `/queryChanges` → §5.6), with the type-specific
//! arguments defined by draft-atwood-jmap-chat-00 §`ChatContact`. The
//! returned `Value` is the corresponding method-response object per the
//! same section refs.
//!
//! The returned `HandlerOutput::extra_invocations` carries any invocations
//! that this handler injected into the request stream (RFC 8620 §6.3);
//! for the handlers in this module the vector is **always empty**.
//!
//! Each handler returns `Err(JmapError)` for method-level failures (RFC 8620
//! §3.6.2 and §5):
//!
//! - every handler: `accountNotFound`, `invalidArguments`, `serverFail`;
//! - `/get`, `/set`: `requestTooLarge` past `maxObjectsInGet` /
//!   `maxObjectsInSet`;
//! - `/set`: `stateMismatch`;
//! - `/changes`, `/queryChanges`: `cannotCalculateChanges`;
//! - `/queryChanges`: `tooManyChanges`;
//! - `/query`, `/queryChanges`: `unsupportedFilter`;
//! - `/query`: `unsupportedSort`, `anchorNotFound`.
//!
//! Per-target failures inside `/set` surface in the `notCreated` / `notUpdated`
//! / `notDestroyed` maps within `Ok((Value, ...))`, not as `Err`.

use jmap_chat_types::ChatContact;
use jmap_chat_types::{ChatContactComparator, ChatContactFilter};
use jmap_types::{Id, JmapError, PatchObject, State, UTCDate};
use serde_json::{Value, json};

use crate::ChatBackend;
use crate::helpers::check_read_only_patch;
use crate::helpers::{CONTACT_TRUST_PROPERTIES, patch_keys_naming, strip_properties, trust_in_use};
use crate::helpers::{
    SetAccumulators, enforce_max_objects_in_get, enforce_max_objects_in_set, extract_account_id,
    finalize_set_response, not_found_json, now_utc_string, optional_arg, reject_unsupported_sort,
    serialize_value,
};
use jmap_server::{
    HandlerOutput, QueryParams, backend_set_error_value, bool_arg, filter_arg, is_client_updatable,
    query_anchor_args, server_fail_from_backend,
};
use jmap_server::{SetError, SetErrorType};

// ---------------------------------------------------------------------------
// ChatContact/get
// ---------------------------------------------------------------------------

/// Handle a `ChatContact/get` method call (draft-atwood-jmap-chat-00 §`ChatContact`).
///
/// `args` is the RFC 8620 §5.1 `/get` request shape (`accountId`, optional
/// `ids`, optional `properties`); the returned `Value` is the §5.1
/// `/get` response shape (`accountId`, `state`, `list`, `notFound`).
///
/// `using` is the request's capability list. The identity and trust
/// properties (`comparisonCode`, `comparisonCodeCovers`, `trust`,
/// `verified`, `devices`) are returned only when it names
/// `urn:ietf:params:jmap:chat:trust` and
/// [`ChatSettings::trust_capability`](crate::ChatSettings::trust_capability)
/// is `Some` for the account (draft-atwood-jmap-chat-00 §The
/// urn:ietf:params:jmap:chat:trust Capability); otherwise they are omitted.
///
/// Returns `(response_args, extra_invocations)`. The extra list is always empty.
///
/// # Errors
///
/// Returns a method-level [`JmapError`]:
///
/// - `invalidArguments` when `accountId` is missing or not a valid Id, or
///   `ids` is not an Id array;
/// - `accountNotFound` when the backend does not know `accountId`;
/// - `requestTooLarge` when `ids` holds more than `maxObjectsInGet` ids;
/// - `serverFail` when the backend fails.
pub async fn handle_contact_get<B: ChatBackend>(
    backend: &B,
    caller: &B::CallerCtx,
    args: Value,
    using: &[String],
) -> Result<HandlerOutput, JmapError> {
    let (account_id, mut args) = extract_account_id(args)?;

    // RFC 8620 §3.6.2 accountNotFound (bd:JMAP-dtpe).
    if !backend
        .account_exists(caller, &account_id)
        .await
        .map_err(|e| server_fail_from_backend(&e))?
    {
        return Err(JmapError::account_not_found());
    }
    enforce_max_objects_in_get(&args, backend.max_objects_in_get(caller, &account_id))?;

    let ids: Option<Vec<Id>> = match args.remove("ids") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value(v)
                .map_err(|_| JmapError::invalid_arguments("ids must be an Id array"))?,
        ),
    };

    let ids_slice = ids.as_deref();
    let (list, not_found) = backend
        .get_objects::<ChatContact>(caller, &account_id, ids_slice, None)
        .await
        .map_err(|e| server_fail_from_backend(&e))?;

    let state = backend
        .get_state::<ChatContact>(caller, &account_id)
        .await
        .map_err(|e| server_fail_from_backend(&e))?;

    let trust = trust_in_use(backend, caller, &account_id, using).await?;
    let list_json: Vec<Value> = list
        .iter()
        .map(|contact| {
            let mut value = serialize_value(contact)?;
            if !trust {
                strip_properties(&mut value, CONTACT_TRUST_PROPERTIES);
            }
            Ok(value)
        })
        .collect::<Result<Vec<_>, JmapError>>()?;

    Ok(HandlerOutput::new(json!({
        "accountId": account_id.as_ref(),
        "state": state.as_ref(),
        "list": list_json,
        "notFound": not_found_json(&not_found),
    })))
}

// ---------------------------------------------------------------------------
// ChatContact/changes
// ---------------------------------------------------------------------------

/// Handle a `ChatContact/changes` method call (draft-atwood-jmap-chat-00 §`ChatContact`).
///
/// `args` is the RFC 8620 §5.2 `/changes` request shape (`accountId`,
/// `sinceState`, optional `maxChanges`); the returned `Value` is the
/// §5.2 `/changes` response shape (`accountId`, `oldState`, `newState`,
/// `hasMoreChanges`, `created`, `updated`, `destroyed`).
///
/// Returns `(response_args, extra_invocations)`. The extra list is always empty.
///
/// # Errors
///
/// Returns a method-level [`JmapError`]:
///
/// - `invalidArguments` when `accountId` is missing or not a valid Id,
///   `sinceState` is missing, or `maxChanges` is not a positive integer;
/// - `accountNotFound` when the backend does not know `accountId`;
/// - `cannotCalculateChanges` when the backend cannot compute the changes
///   since `sinceState`;
/// - `serverFail` when the backend fails.
pub async fn handle_contact_changes<B: ChatBackend>(
    backend: &B,
    caller: &B::CallerCtx,
    args: Value,
) -> Result<HandlerOutput, JmapError> {
    let (account_id, args) = extract_account_id(args)?;

    // RFC 8620 §3.6.2 accountNotFound (bd:JMAP-dtpe).
    if !backend
        .account_exists(caller, &account_id)
        .await
        .map_err(|e| server_fail_from_backend(&e))?
    {
        return Err(JmapError::account_not_found());
    }

    let since_state: State = match args.get("sinceState").and_then(|v| v.as_str()) {
        Some(s) => State::from(s),
        None => return Err(JmapError::invalid_arguments("sinceState is required")),
    };

    let max_changes = jmap_server::parse_max_changes(args.get("maxChanges"))?;

    let result = backend
        .get_changes::<ChatContact>(
            caller,
            &account_id,
            jmap_server::ChangesParams::new(&since_state).max_changes(max_changes),
        )
        .await
        .map_err(jmap_server::changes_error_from_backend)?;

    Ok(HandlerOutput::new(json!({
        "accountId": account_id.as_ref(),
        "oldState": since_state.as_ref(),
        "newState": result.new_state.as_ref(),
        "hasMoreChanges": result.has_more_changes,
        "updatedProperties": Value::Null,
        "created":   result.created.iter().map(|id| id.as_ref()).collect::<Vec<_>>(),
        "updated":   result.updated.iter().map(|id| id.as_ref()).collect::<Vec<_>>(),
        "destroyed": result.destroyed.iter().map(|id| id.as_ref()).collect::<Vec<_>>(),
    })))
}

// ---------------------------------------------------------------------------
// ChatContact/set
// ---------------------------------------------------------------------------

/// Handle a `ChatContact/set` method call (draft-atwood-jmap-chat-00 §`ChatContact`).
///
/// `args` is the RFC 8620 §5.3 `/set` request shape (`accountId`, optional
/// `ifInState`, optional `create` / `update` / `destroy` maps); the
/// returned `Value` is the §5.3 `/set` response shape (`accountId`,
/// `oldState`, `newState`, plus the per-operation `created` /
/// `notCreated` / `updated` / `notUpdated` / `destroyed` / `notDestroyed`
/// maps).
///
/// `create` accepts only `identity`, which is required; the server sets
/// `id`, `login` (to the `identity`), `firstSeenAt` and `lastSeenAt`
/// (to now) and `blocked` (`false`). A create that omits `identity`,
/// gives it as anything but a string with a non-whitespace character, or
/// carries any other property, `did` included, is rejected with
/// `invalidProperties` naming each offending property: `did` is
/// server-set (draft-atwood-jmap-chat-did-00 §Optional `did` field), so a
/// backend that binds one checks it with
/// [`ChatContact::has_consistent_did`]. A create whose `identity` equals
/// [`ChatSettings::owner_user_id`](crate::ChatSettings::owner_user_id) is rejected with `invalidProperties`
/// naming `identity`. A create whose `identity` another [`ChatContact`]
/// already holds is rejected by the backend with `alreadyExists` and
/// `existingId` (see the `ChatContact` uniqueness contract on
/// [`ChatStore::create_object`](crate::ChatStore::create_object)).
///
/// `destroy` is rejected with `forbidden`. `update` supports `blocked`,
/// `displayName` and, with `urn:ietf:params:jmap:chat:trust`, `verified`
/// with `verifiedComparisonCode`, and `devices/<id>/verified` with
/// `devices/<id>/verifiedFingerprint` (§ChatContact/set, §Verifying a
/// Contact). `using` is the request's capability list: unless it names
/// that capability and
/// [`ChatSettings::trust_capability`](crate::ChatSettings::trust_capability)
/// is `Some` for the account, a patch naming any identity or trust
/// property (`comparisonCode`, `comparisonCodeCovers`, `trust`,
/// `verified`, `verifiedComparisonCode`, `devices` or a path inside it)
/// is refused with `invalidProperties` naming each such key, and
/// `created` and `updated` omit those properties. `id`, `identity`,
/// `firstSeenAt`, `lastSeenAt` and the other server-set properties are
/// rejected in updates unless identical to the stored value (RFC 8620
/// §5.3); an empty patch is a no-op success.
///
/// The handler refuses with `invalidProperties`, naming the path:
///
/// - any other `devices` key: `devices` itself, `devices/<id>`, or a
///   device property other than `verified` and `verifiedFingerprint`
///   (`trust`, `fingerprint`, `isThisDevice`);
/// - `verified` or `devices/<id>/verified` that is not a Boolean, and
///   `verifiedComparisonCode` or `devices/<id>/verifiedFingerprint` that
///   is not a String;
/// - `verified: true` without `verifiedComparisonCode`, and
///   `devices/<id>/verified: true` without its `verifiedFingerprint`, each
///   naming the missing echo;
/// - `verifiedComparisonCode` or a `verifiedFingerprint` without the
///   matching `verified: true`.
///
/// The checks against the stored contact (the echo equal to the current
/// `comparisonCode` or `fingerprint`, a code that covers the contact, a
/// listed device with a fingerprint) and accepting a changed identity are
/// the backend's, under the lock of the write: see the `ChatContact`
/// contract on [`ChatStore::update_object`](crate::ChatStore::update_object).
///
/// Returns `(response_args, extra_invocations)`. The extra list is always empty.
///
/// # Errors
///
/// Returns a method-level [`JmapError`]:
///
/// - `invalidArguments` when `accountId` is missing or not a valid Id, or
///   an element of `destroy` is not a string;
/// - `accountNotFound` when the backend does not know `accountId`;
/// - `requestTooLarge` when `create`, `update` and `destroy` together hold
///   more than `maxObjectsInSet` objects;
/// - `stateMismatch` when `ifInState` is not the current state;
/// - `serverFail` when the backend fails.
///
/// A create, update or destroy that fails on its own is a [`SetError`] in
/// the response, not an `Err`.
pub async fn handle_contact_set<B: ChatBackend>(
    backend: &B,
    caller: &B::CallerCtx,
    args: Value,
    using: &[String],
) -> Result<HandlerOutput, JmapError> {
    let (account_id, mut args) = extract_account_id(args)?;

    // RFC 8620 §3.6.2 accountNotFound (bd:JMAP-fo38).
    if !backend
        .account_exists(caller, &account_id)
        .await
        .map_err(|e| server_fail_from_backend(&e))?
    {
        return Err(JmapError::account_not_found());
    }

    // RFC 8620 §5.3 maxObjectsInSet (bd:JMAP-ayoz.41.3). Reject
    // unbounded /set batches before touching the storage layer.
    enforce_max_objects_in_set(&args, backend.max_objects_in_set(caller, &account_id))?;

    let old_state = backend
        .get_state::<ChatContact>(caller, &account_id)
        .await
        .map_err(|e| server_fail_from_backend(&e))?;

    if let Some(if_in_state) = args.get("ifInState").and_then(|v| v.as_str())
        && if_in_state != old_state.as_ref()
    {
        return Err(JmapError::state_mismatch());
    }

    let ctx = SetCtx {
        backend,
        caller,
        account_id: &account_id,
        trust: trust_in_use(backend, caller, &account_id, using).await?,
    };
    let mut acc = SetAccumulators::default();
    let mut mutated = set_create(&ctx, &mut args, &mut acc).await?;
    // RFC 8620 §5.3: update keys and destroy ids may name this call's creates.
    jmap_server::resolve_set_id_refs(&mut args, &std::collections::BTreeMap::new(), &acc.created);
    mutated |= set_update(&ctx, &mut args, &mut acc).await?;
    set_destroy(&args, &mut acc)?;

    finalize_set_response::<B, ChatContact>(backend, caller, &account_id, old_state, mutated, acc)
        .await
}

/// What every `ChatContact/set` sub-function needs from the request
/// (docs/design/set-handler-split.md).
struct SetCtx<'a, B: ChatBackend> {
    backend: &'a B,
    caller: &'a B::CallerCtx,
    account_id: &'a Id,
    /// Whether the request may see and set the trust properties
    /// ([`trust_in_use`]).
    trust: bool,
}

impl<B: ChatBackend> SetCtx<'_, B> {
    /// `contact` as `created` or `updated` reports it: without the trust
    /// properties unless the request may see them.
    fn reported(&self, contact: &ChatContact) -> Result<Value, JmapError> {
        let mut value = jmap_server::serialize_value(contact)?;
        if !self.trust {
            strip_properties(&mut value, CONTACT_TRUST_PROPERTIES);
        }
        Ok(value)
    }
}

/// The `create` part of `ChatContact/set`. Returns whether the backend was
/// written.
///
/// draft-atwood-jmap-chat-00 §ChatContact/set: "`create` accepts only
/// `identity`, which is required; the server assigns `id` and sets the
/// other server-set properties." draft-atwood-jmap-chat-did-00 §Optional
/// `did` field: `did` "is server-set (`ChatContact/set` create accepts only
/// `identity`)".
async fn set_create<B: ChatBackend>(
    ctx: &SetCtx<'_, B>,
    args: &mut serde_json::Map<String, Value>,
    acc: &mut SetAccumulators,
) -> Result<bool, JmapError> {
    let mut mutated = false;
    if let Some(create_map) = args.get("create").and_then(|v| v.as_object()) {
        let owner_user_id = if create_map.is_empty() {
            None
        } else {
            ctx.backend
                .owner_user_id(ctx.caller, ctx.account_id)
                .await
                .map_err(|e| server_fail_from_backend(&e))?
        };
        for (create_id, obj_val) in create_map {
            // `login` is set to the identity and MUST contain a
            // non-whitespace character (draft §ChatContact `login`).
            let identity = obj_val
                .get("identity")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty());
            let mut bad_props: Vec<&str> = obj_val
                .as_object()
                .into_iter()
                .flat_map(|m| m.keys())
                .map(String::as_str)
                .filter(|&k| k != "identity")
                .collect();
            if identity.is_none() {
                bad_props.push("identity");
            }
            let Some(identity) = identity.filter(|_| bad_props.is_empty()) else {
                acc.not_created.insert(
                    create_id.clone(),
                    json!({ "type": "invalidProperties", "properties": bad_props }),
                );
                continue;
            };

            // draft §ChatContact/set: "If `identity` equals the owner's
            // identity (the `ownerUserId` Session field), the server MUST
            // reject the create with an `invalidProperties` SetError
            // naming `identity`".
            if owner_user_id.as_deref() == Some(identity) {
                acc.not_created.insert(
                    create_id.clone(),
                    json!({ "type": "invalidProperties", "properties": ["identity"] }),
                );
                continue;
            }

            let now = UTCDate::from(now_utc_string().as_ref());
            let contact =
                |id: &Id| ChatContact::new(id.clone(), identity, identity, now.clone(), now, false);
            match ctx
                .backend
                .create_object::<ChatContact, _>(ctx.caller, ctx.account_id, create_id, contact)
                .await
            {
                Ok((_server_id, created_obj)) => {
                    mutated = true;
                    acc.created
                        .insert(create_id.clone(), ctx.reported(&created_obj)?);
                }
                Err(e) => {
                    acc.not_created
                        .insert(create_id.clone(), backend_set_error_value(e));
                }
            }
        }
    }
    Ok(mutated)
}

/// The `update` part of `ChatContact/set`. Returns whether the backend was
/// written.
async fn set_update<B: ChatBackend>(
    ctx: &SetCtx<'_, B>,
    args: &mut serde_json::Map<String, Value>,
    acc: &mut SetAccumulators,
) -> Result<bool, JmapError> {
    let mut mutated = false;
    if let Some(Value::Object(update_map)) = args.remove("update") {
        for (id_str, patch_val) in update_map {
            mutated |= update_one(ctx, id_str, patch_val, acc).await?;
        }
    }
    Ok(mutated)
}

/// One `update` entry of `ChatContact/set`. Returns whether the backend was
/// written.
async fn update_one<B: ChatBackend>(
    ctx: &SetCtx<'_, B>,
    id_str: String,
    mut patch_val: Value,
    acc: &mut SetAccumulators,
) -> Result<bool, JmapError> {
    let id = match jmap_server::parse_wire_id(&id_str, "id") {
        Ok(id) => id,
        Err(err) => {
            acc.not_updated
                .insert(id_str, serde_json::Value::from(&*err));
            return Ok(false);
        }
    };

    // draft-atwood-jmap-chat-00 §The urn:ietf:params:jmap:chat:trust
    // Capability: without it a server "rejects a patch naming one with an
    // `invalidProperties` SetError", whatever its value.
    if !ctx.trust
        && let Value::Object(map) = &patch_val
    {
        let named = patch_keys_naming(map, CONTACT_TRUST_PROPERTIES);
        if !named.is_empty() {
            acc.not_updated.insert(
                id_str,
                json!({ "type": "invalidProperties", "properties": named }),
            );
            return Ok(false);
        }
    }

    // Reject patches to server-set or immutable ChatContact
    // properties (§ChatContact).
    match check_read_only_patch::<_, ChatContact>(
        ctx.backend,
        ctx.caller,
        ctx.account_id,
        &id,
        &mut patch_val,
    )
    .await
    {
        Ok(false) => {}
        Ok(true) => {
            acc.updated.insert(id_str, Value::Null);
            return Ok(false);
        }
        Err(err) => {
            acc.not_updated.insert(id_str, err);
            return Ok(false);
        }
    }

    // draft-atwood-jmap-chat-00 §ChatContact/set: "update supports:
    // blocked, displayName, priorIdentities, verified with
    // verifiedComparisonCode, and, for a device in devices,
    // devices/<id>/verified with devices/<id>/verifiedFingerprint."
    //
    // Refuse the device paths a client may not patch and the shapes of
    // §Verifying a Contact that need no stored object, then project the
    // patch onto the client-settable set so that unknown wire fields are
    // silently dropped rather than reaching `backend.update_object`.
    let Value::Object(mut patch_map) = patch_val else {
        acc.not_updated.insert(
            id_str,
            json!({ "type": "invalidPatch", "description": "patch must be a JSON object" }),
        );
        return Ok(false);
    };
    let refused = refused_verify_paths(&patch_map);
    if !refused.is_empty() {
        acc.not_updated.insert(
            id_str,
            json!({ "type": "invalidProperties", "properties": refused }),
        );
        return Ok(false);
    }
    patch_map.retain(|field, _| {
        device_patch_path(field).is_some()
            || (field != "devices" && is_client_updatable::<ChatContact>(field))
    });
    let clean_patch = patch_map;
    if clean_patch.is_empty() {
        acc.not_updated.insert(
            id_str,
            json!({
                "type": "invalidPatch",
                "description": "no updatable fields in patch",
            }),
        );
        return Ok(false);
    }

    match ctx
        .backend
        .update_object::<ChatContact>(
            ctx.caller,
            ctx.account_id,
            &id,
            PatchObject::from_map(clean_patch),
        )
        .await
    {
        Ok(Some(obj)) => {
            acc.updated.insert(id_str, ctx.reported(&obj)?);
            Ok(true)
        }
        Ok(None) => {
            acc.updated.insert(id_str, Value::Null);
            Ok(true)
        }
        Err(e) => {
            acc.not_updated.insert(id_str, backend_set_error_value(e));
            Ok(false)
        }
    }
}

/// The device property a `ChatContact/set` patch key names, when it is one
/// a client may set: `devices/<id>/verified` or
/// `devices/<id>/verifiedFingerprint` (draft-atwood-jmap-chat-00
/// §ChatContact/set). Returns `(id, property)`.
fn device_patch_path(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix("devices/")?;
    let (id, prop) = rest.split_once('/')?;
    (!id.is_empty() && matches!(prop, "verified" | "verifiedFingerprint")).then_some((id, prop))
}

/// The keys of a `ChatContact/set` update patch that §ChatContact/set and
/// §Verifying a Contact refuse without looking at the stored contact,
/// sorted. Empty when the patch passes.
///
/// draft-atwood-jmap-chat-00 §ChatContact/set: "A patch that sets any
/// other property of a device, adds or removes a device, or names a device
/// not in `devices` is rejected with an `invalidProperties` `SetError` naming
/// the path." §Verifying a Contact: an update setting `verified` to `true`
/// "MUST also carry `verifiedComparisonCode`", rejected "with an
/// `invalidProperties` `SetError` naming `verifiedComparisonCode` when that
/// property is absent", and a device's `verified` patch "MUST also set
/// `devices/<id>/verifiedFingerprint`. Otherwise the server rejects it
/// with an `invalidProperties` `SetError` naming
/// `devices/<id>/verifiedFingerprint`."
///
/// An echo without the `verified: true` it confirms is refused too, naming
/// the echo: it is write-only and means nothing alone. A `null` is not a
/// Boolean or String here.
fn refused_verify_paths(patch: &serde_json::Map<String, Value>) -> Vec<String> {
    let mut refused = std::collections::BTreeSet::new();
    // (verified value, echo value) under one key: "" for the contact, else
    // the device Id.
    let mut pairs: std::collections::BTreeMap<&str, (Option<&Value>, Option<&Value>)> =
        std::collections::BTreeMap::new();
    for (key, value) in patch {
        let (target, prop) = match key.as_str() {
            "verified" => ("", "verified"),
            "verifiedComparisonCode" => ("", "verifiedFingerprint"),
            k if k == "devices" || k.starts_with("devices/") => match device_patch_path(k) {
                Some(path) => path,
                None => {
                    refused.insert(key.clone());
                    continue;
                }
            },
            _ => continue,
        };
        let entry = pairs.entry(target).or_default();
        if prop == "verified" {
            entry.0 = Some(value);
        } else {
            entry.1 = Some(value);
        }
    }
    for (target, (verified, echo)) in pairs {
        let (verified_key, echo_key) = if target.is_empty() {
            ("verified".to_owned(), "verifiedComparisonCode".to_owned())
        } else {
            (
                format!("devices/{target}/verified"),
                format!("devices/{target}/verifiedFingerprint"),
            )
        };
        if verified.is_some_and(|v| !v.is_boolean()) {
            refused.insert(verified_key);
            continue;
        }
        let setting_true = verified == Some(&Value::Bool(true));
        match echo {
            Some(e) if !e.is_string() || !setting_true => {
                refused.insert(echo_key);
            }
            None if setting_true => {
                refused.insert(echo_key);
            }
            _ => {}
        }
    }
    refused.into_iter().collect()
}

/// The `destroy` part of `ChatContact/set`: draft §ChatContact/set:
/// "`destroy` is not supported and MUST return `forbidden`."
fn set_destroy(
    args: &serde_json::Map<String, Value>,
    acc: &mut SetAccumulators,
) -> Result<(), JmapError> {
    if let Some(destroy_arr) = args.get("destroy").and_then(|v| v.as_array()) {
        // RFC 8620 §5.3: every element of the destroy array MUST be a string Id.
        // Reject the whole request if any element is non-string rather than
        // silently skipping it, which would produce a misleading response.
        let id_strs: Vec<&str> = destroy_arr
            .iter()
            .map(|v| {
                v.as_str().ok_or_else(|| {
                    JmapError::invalid_arguments(format!(
                        "destroy: every element must be a string Id; got {}",
                        jmap_server::json_type_name(v)
                    ))
                })
            })
            .collect::<Result<_, _>>()?;
        for id_str in id_strs {
            acc.not_destroyed.insert(
                id_str.to_owned(),
                serde_json::Value::from(&SetError::new(SetErrorType::Forbidden)),
            );
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ChatContact/query
// ---------------------------------------------------------------------------

/// Handle a `ChatContact/query` method call (draft-atwood-jmap-chat-00 §`ChatContact`).
///
/// `args` is the RFC 8620 §5.5 `/query` request shape (`accountId`, optional
/// `filter`, optional `sort`, optional `position` / `anchor` /
/// `anchorOffset`, optional `limit`, optional `calculateTotal`); the
/// returned `Value` is the §5.5 `/query` response shape (`accountId`,
/// `queryState`, `canCalculateChanges`, `position`, `ids`, optional
/// `total`, optional `limit`).
///
/// Unknown filter clauses and sort properties are refused with
/// `unsupportedFilter` / `unsupportedSort` (RFC 8620 §5.5).
///
/// Returns `(response_args, extra_invocations)`. The extra list is always empty.
///
/// # Errors
///
/// Returns a method-level [`JmapError`]:
///
/// - `invalidArguments` when `accountId` is missing or not a valid Id, or
///   when `filter`, `sort`, `position`, `anchor`, `anchorOffset` or `limit`
///   is malformed;
/// - `accountNotFound` when the backend does not know `accountId`;
/// - `unsupportedFilter` when the filter does not decode as a `ChatContact` filter;
/// - `unsupportedSort` when `sort` names a property this server does not
///   define;
/// - `anchorNotFound` when `anchor` is not in the results;
/// - `serverFail` when the backend fails, or any other RFC 8620 §5.5 error
///   the backend returns.
pub async fn handle_contact_query<B: ChatBackend>(
    backend: &B,
    caller: &B::CallerCtx,
    args: Value,
) -> Result<HandlerOutput, JmapError> {
    let (account_id, mut args) = extract_account_id(args)?;

    // RFC 8620 §3.6.2 accountNotFound (bd:JMAP-dtpe).
    if !backend
        .account_exists(caller, &account_id)
        .await
        .map_err(|e| server_fail_from_backend(&e))?
    {
        return Err(JmapError::account_not_found());
    }

    let calculate_total: bool = bool_arg(&args, "calculateTotal", false);

    let limit: Option<u64> = match args.remove("limit") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_u64() {
            Some(n) => Some(n),
            None => {
                return Err(JmapError::invalid_arguments(format!(
                    "limit: expected a non-negative integer, got {}",
                    jmap_server::json_type_name(&v)
                )));
            }
        },
    };

    let position: i64 = match args.remove("position") {
        None | Some(Value::Null) => 0,
        Some(v) => v.as_i64().ok_or_else(|| {
            JmapError::invalid_arguments(format!(
                "position: expected an integer, got {}",
                jmap_server::json_type_name(&v)
            ))
        })?,
    };

    let (anchor, anchor_offset) = query_anchor_args(&args)?;

    reject_unsupported_sort::<ChatContactComparator>(args.get("sort"))?;
    let filter: Option<ChatContactFilter> = filter_arg(&mut args)?;

    let sort: Option<Vec<ChatContactComparator>> = optional_arg(&mut args, "sort", || {
        JmapError::invalid_arguments("sort must be an array")
    })?;

    let result = backend
        .query_objects::<ChatContact>(
            caller,
            &account_id,
            QueryParams::new()
                .filter(filter.as_ref())
                .sort(sort.as_deref())
                .limit(limit)
                .position(position)
                .anchor(anchor.as_ref())
                .anchor_offset(anchor_offset),
        )
        .await
        .map_err(JmapError::from)?;

    let mut resp = json!({
        "accountId": account_id.as_ref(),
        "queryState": result.query_state.as_ref(),
        "canCalculateChanges": result.can_calculate_changes,
        "position": result.position,
        "ids": result.ids.iter().map(|id| id.as_ref()).collect::<Vec<_>>(),
    });
    if calculate_total && let Some(t) = result.total {
        resp["total"] = json!(t);
    }

    Ok(HandlerOutput::new(resp))
}

// ---------------------------------------------------------------------------
// ChatContact/queryChanges
// ---------------------------------------------------------------------------

/// Handle a `ChatContact/queryChanges` method call (draft-atwood-jmap-chat-00 §`ChatContact`).
///
/// `args` is the RFC 8620 §5.6 `/queryChanges` request shape (`accountId`,
/// optional `filter`, optional `sort`, `sinceQueryState`, optional
/// `maxChanges`, optional `upToId`, optional `calculateTotal`); the
/// returned `Value` is the §5.6 `/queryChanges` response shape
/// (`accountId`, `oldQueryState`, `newQueryState`, optional `total`,
/// `removed`, `added`).
///
/// Returns `(response_args, extra_invocations)`. The extra list is always empty.
///
/// # Errors
///
/// Returns a method-level [`JmapError`]:
///
/// - `invalidArguments` when `accountId` is missing or not a valid Id,
///   `sinceQueryState` is missing, or `filter`, `sort`, `maxChanges` or
///   `upToId` is malformed;
/// - `accountNotFound` when the backend does not know `accountId`;
/// - `unsupportedFilter` when the filter does not decode as a `ChatContact` filter;
/// - `unsupportedSort` when `sort` names a property this server does not
///   define;
/// - `cannotCalculateChanges` when the backend cannot compute the changes
///   since `sinceQueryState`;
/// - `serverFail` when the backend fails, or any other RFC 8620 §5.6 error
///   the backend returns.
pub async fn handle_contact_query_changes<B: ChatBackend>(
    backend: &B,
    caller: &B::CallerCtx,
    args: Value,
) -> Result<HandlerOutput, JmapError> {
    reject_unsupported_sort::<ChatContactComparator>(args.get("sort"))?;
    jmap_server::handle_query_changes::<ChatContact, B>(backend, caller, args).await
}
