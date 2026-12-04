# Agent Instructions

This is a **Cargo workspace** for the `jmap-*` Rust crate family (RFC 8620, RFC 8621, and
the JMAP Chat extension). All crates live in `crate-jmap-*/` subdirectories.

Read the crate's `PLAN.md` before touching its code.

## What this workspace builds

A **library kit** for building JMAP servers and clients in Rust. Not a JMAP server you
run. Not a turnkey product. Building blocks for someone else (kith, stoa, third-party
consumers) to assemble into a server.

Concretely the workspace ships:

- **Wire-format type crates** (`jmap-types`, `jmap-mail-types`, `jmap-chat-types`,
  etc.) — sync, runtime-agnostic, model the specs.
- **Handler-library server crates** (`jmap-server` foundation + 8 extension servers) —
  method handlers + backend traits + reference `MemoryBackend` impls. **No HTTP, no
  SSE, no WebSocket, no auth integration, no persistence, no main.rs.** All transport
  / multi-tenancy / auth / storage is the consumer's responsibility.
- **Client crates** (`jmap-base-client` + 6 extension clients) — method bindings,
  session fetch, auth (as types, not as an integration), SSE/WS push connections.
- **MIME adapter** (`jmap-mime`) for the mail family.

What the workspace explicitly does NOT ship:

- A binary you run to get a working JMAP server (with one exception, the test jig
  below).
- HTTP / SSE / WS transport helpers on the `*-server` crates (`serve_axum()`, etc.).
- Production-grade `MemoryBackend` implementations. The reference impls are
  in-memory only, intentionally feature-gated, and explicitly demonstration-quality.
- Auth integrations (OAuth flow handlers, JWT issuance, mTLS, etc.).
- Persistence backends. Anything that touches disk or a database.
- Configuration / CLI / env-var machinery.

The downstream **consumers** of this kit (Mark's own products like kith and stoa, plus
the reference impl at `~/PROJECT/crate-jmapchat-server/`, plus future third-party users)
bring all of the above. The kit is the published foundation; the consumers are the
products.

### The one exception: `jmap-testjig`

A single deliberately-minimal workspace member, `crate-jmap-testjig/` (epic
bd:JMAP-cf7p), exists as a `publish = false` binary crate that wires the kit's pieces
(dispatcher + 8 extension handlers + reference MemoryBackends) into a running
HTTP/SSE/WS process for the workspace's **own** integration testing and demonstration.
It is the only workspace member that depends on `axum`; `tokio-tungstenite` is also a
dependency of `jmap-base-client` (client WebSocket) and an optional one of
`jmap-websocket` (`tungstenite` feature). The testjig is loudly
documented as NOT FOR PRODUCTION: in-memory only, single-user, hardcoded bearer auth,
no persistence. Its purpose is to support workspace integration tests and contributor
smoke-testing — not to be a JMAP server anyone deploys.

**Do not propose growing transport / persistence / auth / multi-tenancy into the
`*-server` crates "for symmetry" or "for completeness".** The transport-less posture
is intentional. The consumer-brings-everything posture is intentional. If a future
pressure makes the kit-posture feel wrong, surface it as an explicit
workspace-architectural decision bead — do not drift toward it via incremental scope
creep on individual feature beads.

### Support crates

Code that no spec defines but more than one consumer (chinwag, kith, stoa, mimid)
needs — Web Push delivery, federation peer-auth key fetching and replay stores —
lives in dedicated support crates in this workspace (bd:JMAP-vjm0, amended
2026-10-19). Support crates may do I/O and hold secrets. No `*-types` or `*-server`
crate depends on a support crate, so the kit itself stays transport-, auth- and
persistence-free; consumers opt in. Spec rules still go in the `*-types` / `*-server`
crates, never in a support crate.

## Crate Map

| Directory | Crate | Role |
|---|---|---|
| `crate-jmap-types/` | `jmap-types` | Shared wire types — foundation, no async |
| `crate-jmap-jscalendar-types/` | `jmap-jscalendar-types` | RFC 8984 JSCalendar typed sub-types — shared foundation, consumed by Calendars and Tasks. No async, no JMAP dep |
| `crate-jmap-jscontact-types/` | `jmap-jscontact-types` | RFC 9553 JSContact typed sub-types — shared foundation, consumed by Contacts. No async, no JMAP dep |
| `crate-jmap-mail-types/` | `jmap-mail-types` | RFC 8621 data types, no async; features `mdn`, `sieve`, `emailpush` (draft-ietf-jmap-emailpush-05: `JMAP_EMAILPUSH_URI`, `EmailPush`, normalized `EmailPushConfig`, `email_push`/`set_email_push` accessors) |
| `crate-jmap-chat-types/` | `jmap-chat-types` | JMAP Chat extension types, no async; the identity-trust vocabulary of chat-00 (`Trust`, `ComparisonCodeCovers`, `ChatContactDevice`, `OwnIdentity`, `ChatTrustCapability` for `urn:ietf:params:jmap:chat:trust`) |
| `crate-jmap-server/` | `jmap-server` | Dispatcher (`methods()` lists the registered names) + parse + HTTP helpers; `DelegateJmapReads`/`DelegateJmapAccounts` for wrapper backends; re-exports `jmap_metadata_types::DataTypeMetadataInfo` (the `JmapAccounts::metadata_info` return type); conditional-02 evaluator, `ConditionalBackend`, `ScopedState` (feature `scoped-state`); object-history `history` module (`ObjectHistoryBackend`, history get/query/queryChanges handlers, `run_restore_phase`, `register_history_aware`/`object_history_gaps`); PushSubscription extension seam (`PUSH_SUBSCRIPTION_EXTENSION_CAPABILITIES` `using` gate, echo of extension keys stored differently from what was sent; no validation hook: the backend's `create_`/`update_push_subscription` validates, EmailPush via `check_email_push_change`) |
| `crate-jmap-base-client/` | `jmap-base-client` | RFC 8620 base client: auth, session, blob, SSE, WebSocket; conditional `SetCall`; generic `push_subscription_get`/`push_subscription_set` (no accountId; `extra_using` for extension capabilities) |
| `crate-jmap-mime/` | `jmap-mime` | MIME adapter: mime-tree → jmap-mail-types, and the RFC 5322 / MIME writer for Email/set create (greenfield) |
| `crate-jmap-mail-server/` | `jmap-mail-server` | RFC 8621 method handlers (greenfield). Feature `emailpush`: `EmailPushBackend` (over `PushSubscriptionBackend`, not `MailBackend`), `check_email_push_change` (a deployment's `create_`/`update_push_subscription` MUST call it), `check_email_push_config`, `prune_email_push`, `email_pushes_for` (filter, projection, size-limit splitting). Memory backend with `emailpush`: PushSubscription store, `deliver_email`; `test-helpers` feature for `*_for_test` knobs. JMAP Search (`jmap-search`): `EmailFilterCondition.where_` gated by `MailBackend::search_capability` (default `None` → `unsupportedFilter`) and the `using` URI, checked with `check_where_filter`, `canCalculateChanges: false`, `/queryChanges` `cannotCalculateChanges`; evaluated by the shared filter evaluator on the Email `/get` form (`bodyValues` empty, `$text` = RFC 8621 `text`); `MemoryBackend::with_search_capability`; refused in EmailPush filters (`EmailCondition::Where`) |
| `crate-jmap-mail-client/` | `jmap-mail-client` | RFC 8621 client methods (greenfield); `email_query`/`email_query_changes` add `urn:ietf:params:jmap:search` to `using` when the filter sets `where`. Feature `emailpush`: `EmailPushSubscriptionInput` (keys required), `email_push_subscription_create`/`set_email_push`/`patch_email_push`, `parse_push_payload` |
| `crate-jmap-chat-server/` | `jmap-chat-server` | JMAP Chat method handlers (greenfield); JMAP Search `where` on `Message/query` (`MessageFilterCondition.where_`, `ChatSettings::search_capability` default `None` → `unsupportedFilter`, `using` gate, `canCalculateChanges: false`, `/queryChanges` `cannotCalculateChanges`, memory `with_search_capability` evaluating the stored Message, `$text` in `body`); `verify_did_binding` (draft-atwood-jmap-chat-did-00 §DID-Bound Verification: the `peerSigningKeys` key that verified the request must be an `authentication` key of the DID Document; caller-resolved document, no I/O); `ChatContact/set` verification (chat-00 §Verifying a Contact: `verified` with `verifiedComparisonCode` and `devices/<id>/verified` with `verifiedFingerprint`; the handler refuses other device paths and missing or orphan echoes, `ChatStore::update_object` compares the echo under its lock, refuses an owner-only code, accepts a changed identity and recomputes `trust`, for owner verification patches only); the `urn:ietf:params:jmap:chat:trust` gate (`ChatSettings::trust_capability` default `None`, memory `with_trust_capability`; trust properties returned and their patches accepted only with the capability and in `using`). Depends on `jmap-peer-auth` |
| `crate-jmap-chat-client/` | `jmap-chat-client` | JMAP Chat client methods (greenfield); `message_query`, `message_query_changes` and `Batch::message_query_get` add `urn:ietf:params:jmap:search` to `using` when the filter sets `where` |
| `crate-jmap-metadata-types/` | `jmap-metadata-types` | draft-ietf-jmap-metadata-05 data types — `DataTypeMetadataInfo`, `MetadataTextMatch`, namespace validation. No async |
| `crate-jmap-metadata-server/` | `jmap-metadata-server` | draft-ietf-jmap-metadata-05 server helpers — depth/namespace and `/set` validation, `metadata*` filter predicates and `MetadataCondition`, `/changes` classification and change tracking. No handlers, no backend trait |
| `crate-jmap-metadata-client/` | `jmap-metadata-client` | draft-ietf-jmap-metadata-05 client helpers — property constants, `metadata*` filter-condition builders, `/changes` helpers. No method bindings |
| `crate-jmap-cid-types/` | `jmap-cid-types` | draft-atwood-jmap-cid-00 data types — `CidCapability` (`urn:ietf:params:jmap:cid`) and `Sha256` typed wire shape. Blob/FileNode integrity, no async |
| `crate-jmap-did-types/` | `jmap-did-types` | draft-atwood-jmap-did-00 data types — `DidCapability` and `DidAccountCapability` (`urn:ietf:params:jmap:did`), `KeyCustody`, `Did` (DID Core §3.1 newtype, `did:web` domain and document URL), `DidKey` (did:key decode and document), `verify_plc_audit_log` (did:plc audit-log verification), `verify_webvh_log` (did:webvh log and witness verification, DIF v1.0; `verify_webvh_log_from` resumes from the `WebvhPrefix` of a shorter copy). No async, no I/O |
| `crate-jmap-did-resolver/` | `jmap-did-resolver` | Support crate: did:key, did:web, did:plc and did:webvh resolution I/O over the `jmap-did-types` helpers — `Resolver` (TTL cache, `refresh` when the signing key is absent from the cached document, at most once per DID per 60 s, per draft-atwood-jmap-chat-did-00 §Caching; did:webvh log and witness fetch, versions by `versionId`, rollback check), `Fetch` trait, reqwest `HttpFetcher`. No `*-types` or `*-server` crate depends on it |
| `crate-jmap-web-push/` | `jmap-web-push` | Support crate: Web Push delivery for RFC 8620 §7.2 pushes — RFC 8291 `encrypt` (`aes128gcm` over `ece-native`), RFC 8292 `Vapid` header, `Sender` (RFC 8030 `TTL`/`Urgency`/`Topic`, retry with backoff, `Outcome::Gone` on 404/410). `Sender::send` takes any `Serialize` payload, `&EmailPush` included; pass `MAX_PLAINTEXT` (3993) as EmailPush `max_bytes`. No `*-types` or `*-server` crate depends on it |
| `crate-jmap-websocket/` | `jmap-websocket` | Support crate (replaces the 0.0.1 placeholder, bd:JMAP-tzcc): RFC 8887 JMAP over WebSocket — `CAPABILITY`, `SUBPROTOCOL`, `offers_jmap`, `WebSocketCapability`, the §4.3 messages (`WsRequest`, `WsResponse`, `WsRequestError`, `WsStateChange`, `WebSocketPushEnable`, `WebSocketPushDisable`, `ClientMessage`, `ServerMessage`); feature `server`: framework-agnostic `Connection` driver over a `Stream`/`Sink` (`parse_client_message` error rules, `RequestHandler`/`DispatcherHandler`, out-of-order requests up to `maxConcurrentRequests`, `PushSource`/`PushHub` with `pushState` replay, `filter_state_change`, binary close 1003, `ExtensionHandler`/`ExtensionSender` hook for extension `@type` messages such as `ChatStreamEnable`, bd:JMAP-95rh); feature `tungstenite`: `serve`. Serves `jmap-testjig`'s `/ws` |
| `crate-jmap-platform-push/` | `jmap-platform-push` | Support crate: JMAP push delivery to the non-Web-Push platforms (decision 40) — object-safe `PlatformPusher` (`push(destination, &Message) -> Outcome`: `Delivered(Receipt)`, `Gone`, `Retry { after }`, `Failed`); `Message` with urgency, TTL, data key and `PushKind::{Data, Alert, Voip}`; `fcm` (HTTP v1 data message, `ServiceAccount` JWT-bearer token, `DeviceFamily::Apple` `apns` block), `apns` (HTTP/2, ES256 `ApnsKey` provider token, background/alert/VoIP), `adm`, `hpk`, `mipush` (`invalid_reg_ids` receipt reader), `wns` (raw, `notify.windows.com` check). One attempt plus one resend after an expired-token answer; backoff is the caller's. No `*-types` or `*-server` crate depends on it |
| `crate-jmap-peer-auth/` | `jmap-peer-auth` | draft-atwood-jmap-chat-federation-00 §Peer Authentication Model, no I/O — RFC 9421 `sign` and `SignedRequest::parse`/`verify` (parse: check 1 and the `keyid` part of check 2; verify: checks 2, 3, 4 and 6 with caller-supplied clock and keys; check 5 is the caller's atomic test-and-insert of the `Accepted` pair), `PeerSigningKey` (Ed25519 OKP JWK, RFC 7638 `kid`), `usable_keys` with `DnssecAnswer` (§DNSSEC Key Binding), `bind_identity` (§Identity Binding), `PeerDomain`, `fetch_address_allowed` (§Blob Fetch and SSRF address rule). Not a support crate: `*-server` crates may depend on it; the key-fetch/DNSSEC/replay-store I/O does not live here |
| `crate-jmap-peer-auth-io/` | `jmap-peer-auth-io` | Support crate: the I/O half of draft-atwood-jmap-chat-federation-00 §Peer Authentication Model over `jmap-peer-auth` — `PeerKeys` (unsigned GET of `/.well-known/jmap`, cache for the RFC 9111 freshness lifetime capped at 1 h and the DNS TTL, unknown-`kid` refetch at most once per 60 s per peer domain), `HttpsFetcher` (reqwest, https-only redirects, caller address policy for §SSRF), `HickoryLookup`/`NoDnssec` (`_jmap-peer` TXT → `DnssecAnswer`), `ReplayStore`/`MemoryReplayStore` (check 5), `authenticate`. No `*-types` or `*-server` crate depends on it |
| `crate-jmap-chat-slack/` | `jmap-chat-slack` | Support crate (decision 51, bd:JMAP-hb8j): one Slack workspace as a JMAP Chat Space, scoped to the workspace's own internal Slack app (bot or user OAuth token; browser session tokens `xoxc-`/`xoxd-` refused) — `SlackBridge` implements every `jmap-chat-server` hook trait over an embedded `MemoryBackend` (own `ChatStore` write path to Slack, `ChatSpaces`/`ChatModeration` refusals, `ChatRestrictions` archived-channel and local-preference gates, `ChatSettings` limits; `Delegate*` for the rest); `connect` (`auth.test`), `initial_sync` (`users.list`, `conversations.list`/`.members`/`.history`/`.replies`, paginated, reconciling on rerun), `apply_event` (message, `message_changed`, `message_deleted`, reactions, channel create/rename/archive/delete, member join/leave, `user_change`); Message/set create → `chat.postMessage`, edit → `chat.update`, `deletedForAll`/destroy → `chat.delete`, `reactions/<id>` → `reactions.add`/`.remove`, Slack errors → SetErrors; `client::SlackClient` (form POST, Bearer, 429 `Retry-After` per `RetryPolicy`), `events` (v0 signature verify, Events API and Socket Mode envelopes, `ack`), `mrkdwn` (mrkdwn ↔ `text/plain`/`application/jmap-chat-rich` spans, mentions, broadcasts); re-exports `reqwest` and `url` (public dependencies). No `*-types` or `*-server` crate depends on it |
| `crate-jmap-vtc-aws/` | `jmap-vtc-aws` | Support crate (bd:JMAP-po6q.2): AWS media backend for hosted `VTCLivestream`s on Amazon IVS low-latency channels, one per livestream, called from a deployment's `VtcBackend::run_media_effect` — `ivs::IvsLivestreams` (`start`: `CreateChannel` → `IvsChannel` with the RTMPS ingest URL and stream key; `stop`: `StopStream` + `DeleteChannel`, `StopOutcome::DeletePending` on a live-channel 409; `playback_endpoint` (HLS); `endpoints_for`: per-viewer ES384 `?token=` with `expiresAt` for private channels; `report_event`: EventBridge Stream Start/End/Failure and ingest limit breaches → `MediaReporter` live/failed), `ivs::IvsClient` (CreateChannel, CreateStreamKey, GetStreamKey, GetStream, StopStream, DeleteChannel), `ivs::PlaybackKey`/`PlaybackClaims`, `ivs::IvsEvent`; `Credentials` (static keys, optional STS session token, redacted `Debug`), own SigV4 signer over ring (no AWS SDK), `AwsError` → `failure_reason()` (`rejected`/`unavailable`) and `set_error()`. Push mode, recordings, IVS Real-Time, MediaLive/MediaPackage, credential discovery and retries are not covered |
| `crate-jmap-vtc-ffmpeg/` | `jmap-vtc-ffmpeg` | Support crate (bd:JMAP-po6q.7, decision 57): free-tools media backend, the vendor-neutral reference and the integration-test backend for the VTC media hooks, called from a deployment's `VtcBackend::run_media_effect` — `FfmpegMedia` (one ffmpeg process per livestream and recording part, keyed by id: `start_livestream` hosted → HLS in `{hls_root}/{id}/`, push → `streamUri` over RTMP(S)/SRT/WHIP with §Presenting the Stream Key; `stop_livestream` (stdin `q`, kill after the grace, idempotent); `watch_livestream` (playlist segment or `-progress` output bytes → `MediaReporter` live; exit before live `rejected`, while live `interrupted`, start timeout `timeout`); `playback_endpoint` (static HLS under `base_url`); `start_recording`/`pause_recording`/`resume_recording` (one Matroska part per unpaused interval)/`stop_recording` (concat → MP4 `RecordedFile`)/`watch_recording` (a dead part → `recording_stopped`)), `FfmpegConfig`, `args` (pure argv builders: `hls_args`, `push_args`, `record_args`, `concat_args`, `Source::TestPattern` = lavfi `testsrc2` + `sine`, `PushTarget`, `PUSH_SCHEMES`), `process` (`ProcessRunner`/`MediaProcess` seam, `TokioRunner`; no shell), `FfmpegError` → `failure_reason()`/`set_error()`; re-exports `url`. Real-process tests behind feature `real-ffmpeg` and `#[ignore]`. No compositor, layouts, DASH, `timeReference`, playback auth or GStreamer |
| `crate-jmap-vtc-livekit/` | `jmap-vtc-livekit` | Support crate (bd:JMAP-po6q.6, decision 63): LiveKit media backend for calls in LiveKit rooms, one room-composite Egress per livestream and recording, called from a deployment's `VtcBackend::run_media_effect` — `LiveKitMedia` (`start_livestream`: push → `StreamOutput` to `streamUri` over RTMP(S)/SRT with §Presenting the Stream Key (`push_url`), hosted → `HostedOutput::Hls` (HLS segments with a live playlist to S3-compatible storage, `playback_endpoints` under a base URL) or `HostedOutput::Origin` (RTMP/SRT into a media origin such as MediaMTX, WHEP/HLS endpoint templates); `start_recording`: one MP4 `FileOutput`; `stop` (`StopEgress`, idempotent on `failed_precondition`/`not_found`); `change_layout` (`UpdateLayout`; VTC `layout` → LiveKit layout via `LiveKitConfig::layouts`, `null` → `default_layout`); `egress_outcome` (pure `EgressInfo` → `EgressOutcome`) and `report_egress` (→ `MediaReporter` live/failed/stopped, recording stopped/processing with `UploadedFile` to import, or failed); `advertised_layouts`, `advertised_modes`, `PUSH_SCHEMES`), `EgressJob` (serializable, keyed by egress id), `egress` (`EgressClient` over the Twirp JSON API: `StartRoomCompositeEgress`, `UpdateLayout`, `StopEgress`, `ListEgress`; request and `EgressInfo` types reading both the Twirp proto-name and the webhook camelCase shapes), `token` (`ApiKey` HS256 sign/verify over ring, `Claims`, `VideoGrant`), `webhook` (`WebhookReceiver`: token + body `sha256` check, `WebhookEvent`), `LiveKitError` → `failure_reason()`/`set_error()`; re-exports `reqwest` and `url`. No recording pause (no egress pause RPC: advertise `supportsRecordingPause: false`), no WHIP output, no RoomService, no per-viewer playback tokens, no Ed25519 (`livekit-v2+jwt`) tokens |
| `crate-jmap-chat-mimi-types/` | `jmap-chat-mimi-types` | draft-atwood-jmap-chat-mimi-00 data types — `MimiCapability` (`urn:ietf:params:jmap:chat:mimi`), `KeyPackage` object and `/get`/`/set` shapes, `KeyMaterial/fetch` arguments, `Room/create`/`/update`/`/send`/`/unbind` arguments and `chat_room_id`, `GroupInfo/fetch` arguments, MIMI/MLS body-type constants, `Base64Url` byte-string wire shape; `convert` converting-party rules (`ulid`, `sender_msg_id` ULID derivation, `RefKey` reference/alias key, `check_ref_key` collision rule, `may_record_alias`, `topic_id`, `is_media_reaction`, `never_sets_read`). No async, no I/O, no MLS dependency |
| `crate-jmap-chat-mimi-server/` | `jmap-chat-mimi-server` | draft-atwood-jmap-chat-mimi-00 server rules — `KeyPackage/get` and `KeyPackage/set` over `MimiBackend: JmapBackend` (backend-supplied `OpenMlsCrypto`, `mimi_capability`, atomic `create_key_package` with the signature-key account binding, KeyPackageRef reuse, last-resort replacement and `maxKeyPackages` `overQuota`, `destroy_key_package`, atomic `claim_key_packages` hand-out with stable `clientUri` and handed-out KeyPackageRef retention); `KeyMaterialRequirements::fit` (acceptable cipher suites, `RequiredCapabilities`, expiry); `check_key_package_create` (parse, verify, cipher suite, lifetime, Basic credential, identity = `userUri`, `lastResort` from the `app_data_dictionary` `last_resort_key_package` component, KeyPackageRef over the received octets); `update` always `forbidden`; `Room/create` (`check_room_create`: GroupInfo signature and tree hash via openmls `PublicGroup::from_external`, one leaf with identity `userUri`, `external_senders` = `hubSender`, `participant_list`, `room_metadata` `room_uri`, 16-octet group ID, `franking_agent`, `base_room_policy`; atomic `MimiBackend::create_room` with signature-key binding, room/group ID uniqueness and the bound Chat); room-bound Chat restrictions `may_update_room_chat`, `may_create_room_message`, `may_update_room_message` for `ChatBackend` hooks; FanoutMessages (`parse_fanout_messages` splits a `/notify` body into `Fanout`s with the `senderMsgId` ULID, `sentAt` and Welcome KeyPackageRefs; atomic `MimiBackend::store_fanout` with Welcome routing and rebind, `senderMsgId` and byte-identical `message` dedup, the hub ChatContact and `blocked`; `MimiBackend::unbind_room`); `KeyMaterial/fetch`, `Room/update`, `Room/send`, `Room/unbind`, `GroupInfo/fetch` (MIMI-protocol-06 §5.2-§5.6 TLS decoding, `MimiBackend::room_bound`, hub I/O through `MimiBackend::mimi_request` with `HubUnavailable` → `serverUnavailable`, local KeyMaterial answer via `local_key_material_account` and `claim_key_packages`, accepted FanoutMessages stored with `store_fanout`); `memory` reference backend. MLS via crates.io `openmls =0.9.2`, `openmls_memory_storage =0.6.0`, `openmls_rust_crypto =0.6.0` and `tls_codec =0.5.0` only (bd:JMAP-6k5d.1); re-exports `openmls` and `openmls_rust_crypto` (public dependencies). Depends on `jmap-server` and `jmap-chat-mimi-types` |
| `crate-jmap-chat-mimi-client/` | `jmap-chat-mimi-client` | draft-atwood-jmap-chat-mimi-00 client — `JmapMimiExt`/`SessionClient` with the `KeyPackage/get`, `KeyPackage/set` (create and destroy), `KeyMaterial/fetch`, `Room/create`, `Room/update`, `Room/send`, `Room/unbind` and `GroupInfo/fetch` bindings and `mimi_capability`; `account_has_left` (§Chat.roomId: no leaf with identity `userUri` remains, so call `Room/unbind`); `verify_group_info_response` (§GroupInfo/fetch: parse the draft-ietf-mimi-protocol-06 §5.6 GroupInfoResponse, VerifyWithLabel `GroupInfoResponseTBS` with `hub_sender` over the received octets) and `group_info_names_hub_sender` (the GroupInfo's `external_senders` contains `hub_sender`). Caller-supplied `OpenMlsCrypto`; MLS via crates.io `openmls =0.9.2` and `tls_codec =0.5.0`; re-exports `openmls` (public dependency). Depends on `jmap-base-client` and `jmap-chat-mimi-types` |
| `crate-jmap-chat-federation-types/` | `jmap-chat-federation-types` | draft-atwood-jmap-chat-federation-00 data types — `contact_server_url` and `contact_direct_address` read the `ChatContact.serverUrl` and `.directAddress` extension fields from `ChatContact.extra`; `peer` holds the request/response arguments of the eight `Peer/*` methods (§Server-to-Server Methods), with user references as identity strings; `FederationSession` holds the `ownerUserId`/`peerSigningKeys`/`ownerDirectAddress` Session fields and `anonymous_well_known_session` builds the unsigned `/.well-known/jmap` Session (§Session Object Extensions, §Key Publication); `owner_endpoints` gives a ChatContact's `endpoints` from the probed Session's `ownerEndpoints` (chat-00 §ChatContact). No async, no I/O |
| `crate-jmap-vtc-types/` | `jmap-vtc-types` | draft-atwood-jmap-vtc-00 data types — `VtcCapability` (`urn:ietf:params:jmap:vtc`) with `VtcGateway`/`VtcDialInEntry`, `VtcMediaState`, `VtcCallPolicy`, the `VtcCall`, `VtcParticipant`, `VtcRecording` and `VtcLivestream` objects, `VtcCallPush` (full and content-free), `VtcEvent` over the eight ephemeral events, the draft-atwood-jmap-vtc-wss-00 stream control frames (`JMAP_VTC_WEBSOCKET_URI`, `VtcStreamMessage` over `VtcStreamEnable`/`VtcStreamDisable`, `VTC_EVENT_TYPES`), the `query` filter/comparator types and `JmapObject` get/set/query impls for `VtcCall`/`VtcParticipant`. No async, no I/O, depends on `jmap-types` only |
| `crate-jmap-vtc-server/` | `jmap-vtc-server` | draft-atwood-jmap-vtc-00 `VTCCall/*`, `VTCParticipant/*`, `VTCRecording/*` and `VTCLivestream/*` method handlers — `VtcBackend` (capability object, companion-capability probe, caller userId, atomic `create_call` with ring participants, atomic `create_object` with participant `alreadyExists`/`overQuota`/`activeParticipantCount`, required `deliver_recording_state_event` and `deliver_event`, fail-open `is_moderator` and caller-only `is_user_blocked`), create gates, §State Machine, ending a call, call-level moderator actions, participant join/answer/decline/leave/reconnect (`after_leave` applies the leave side effects for callers that set `leftAt` themselves), media policy, lobby, participant-level moderator actions, gateway dial-out and `pendingSignal`, moderator-only recording/livestream `/set` with their state machines, E2EE `forbidden`, `streamKey` redaction, `/query` default sorts and the `query` match/compare functions, the draft-atwood-jmap-vtc-wss-00 `VTCStreamEnable` subscription state and `should_deliver` delivery-time check with Chat-gated blocked-sender suppression (`ephemeral`), `memory` reference backend. Depends on RFC 8620 only; the Chat binding lives in a binding crate; `MediaEffect` and `run_media_effect` (media start/pause/resume/stop requested after the write, default no-op, held to commit under an atomic scope) and `media_report::MediaReporter` (server-initiated livestream and recording transitions through `update_object_if`, bd:JMAP-po6q.2) |
| `crate-jmap-chat-vtc-server/` | `jmap-chat-vtc-server` | Chat binding for `jmap-vtc-server` (draft-atwood-jmap-vtc-00 with draft-atwood-jmap-chat-00) — free functions a deployment calls from its `VtcBackend` and `ChatBackend` impls: `check_call_create` (`chatId` access and membership, `start_call` via §Space Permission Resolution with the per-Space `@everyone` floor from `ChatSpaces::everyone_permissions`), `sync_active_call_id` (`Chat.activeCallId` set on `"active"`, cleared on `"ended"`), `clear_space_references` / `clear_channel_references` (Space and channel destroy), `contact_identity` (ChatContact id or accountId to identity string), `eject_banned_user` (SpaceBan: `leftAt` and a `"left"` event for the banned user's active participants in the Space's calls, then `jmap_vtc_server::after_leave`), `is_blocked_by_contact` (`ChatContact.blocked` for blocked-sender suppression), `may_access_call` (Chat rules of per-call access for the backend's reads: blocked caller, `chatId` membership, bound Space membership, channel `"view"`), `should_deliver_vtc` (draft-atwood-jmap-vtc-wss-00 union of the `ChatStreamEnable` `"vtc"` path and `VTCStreamEnable`, one decision per event). Depends on `jmap-vtc-server` and `jmap-chat-server` |
| `crate-jmap-scene-types/` | `jmap-scene-types` | draft-atwood-jmap-scene-00 data types — `SceneCapability` (`urn:ietf:params:jmap:scene`), the `Position`/`Orientation`/`Scale` coordinate formats with `IDENTITY_ORIENTATION`/`IDENTITY_SCALE`, `SceneBounds`, `GeoAnchor`, `ViewHint`, `AccessPolicy`, `PhysicsMode`, the `SceneAsset`, `SceneRegion`, `SceneObject` and `SceneAvatar` objects, and the `query` filter/comparator types including the `WithinRadius`/`WithinBounds` spatial filters; the `JmapObject` impls of the four types. draft-atwood-jmap-scene-wss-00: `JMAP_SCENE_WEBSOCKET_URI`, the `SceneEvent` frames (`SceneAvatarEvent`, `SceneObjectEvent`, `SceneInteractionEvent`) and the `SceneStreamMessage` control frames (`SceneStreamEnable`, `SceneStreamDisable`, `SCENE_EVENT_TYPES`). No async, no I/O, depends on `jmap-types` only |
| `crate-jmap-graph-types/` | `jmap-graph-types` | draft-atwood-jmap-graph-00 data types — `GraphCapability` (`urn:ietf:params:jmap:graph`), `PrincipalGraphCapability`, the `Graph` (with `GraphRights`, RFC 9670 `shareWith`/`myRights`), `GraphNode` and `GraphEdge` objects, the `query` filter/comparator types (GraphNode and GraphEdge filters are single conditions with a required `graphId`), the `JmapObject` impls of the three types, the `graph`/`graphnode`/`graphedge` JMAP Object URI type names, the draft-atwood-jmap-graph-projection-00 GraphNode `objectUri` filter with `JMAP_GRAPH_PROJECTION_URI`, and the draft-atwood-jmap-graph-edit-00 `edit` module (`JMAP_GRAPH_EDIT_URI`, `GraphEditCapability`, `GraphNodeOp` with its single-condition `nodeId` filter and `seq` comparator, the GraphNode `editFormat`/`snapshotSeq` accessors over `extra`, `OPS_COMPACTED`, `GraphNode/cursor` request/response, the `GraphEditStreamMessage` and `GraphEditEvent` WebSocket frames), and the draft-atwood-jmap-graph-search-00 `search` module (`JMAP_GRAPH_SEARCH_URI`, `GraphSearchCapability`, the GraphNode/GraphEdge filter `where`/`language`/`expression` fields, the built-in filter language `Expression` AST with `parse` per candidate kind, `to_value`, `traversal_depth`; `FieldTest`, `Bound`, `WhereError` and `QUERY_TOO_COMPLEX` are `jmap-search`'s, re-exported at the root). No async, no I/O, depends on `jmap-types` and `jmap-search` |
| `crate-jmap-scene-server/` | `jmap-scene-server` | draft-atwood-jmap-scene-00 `SceneAsset/*`, `SceneRegion/*`, `SceneObject/*` and `SceneAvatar/*` method handlers — `SceneBackend` (capability object, required `blob_size`, `has_capability` and `caller_user_id`, atomic `create_object` with the account storage quota, admin-only rule and `maxRegionsPerAccount`, atomic region destroy cascade, fail-open `may_modify_asset`, `may_update_region`, `may_destroy_region`, `may_modify_object` and `region_binding` → `BindingTarget`; SceneObject `ownerId`, `maxObjectsPerRegion` and recursive destroy; SceneAvatar one-per-region `alreadyExists`, re-entry by `leftAt: null` update, auto-eject, `maxAvatarsPerRegion` and `activeAvatarCount`; fail-open `may_enter_region`, `may_eject_avatar`, default `avatar_display_name`; fail-open `may_access_region`, `is_object_visible`, `is_user_blocked` and `may_see_region_avatars` (E2EE-call regions), whose hidden records `/get` reports in `notFound` and `query_objects`/`query_changes` omit), `/set` SetError conditions, `GLTF_BINARY` as the mandatory-to-implement format, `overQuota` above `maxAssetSizeBytes`, region bounds/accessPolicy/spawnOrientation/binding checks, the region `accessPolicy` filter check, the scene-graph region/cycle/16-level depth checks, the SceneObject filter validation and region-local `withinRadius`/`withinBounds`, SceneAvatar own-avatar update, eject and `forbidden` destroy, `notFound` (never `forbidden`) for a SceneObject `/set` on a hidden object, true `activeAvatarCount`, `/query` default sorts and the `query` match/compare functions, the §Push Notifications `SCENE_DATA_TYPES` and `push_urgency` (§Push Urgency, Chat-push dedup of avatar enter/leave through `SceneEvent::AvatarEnterOrLeave`), the scene-wss `ephemeral` subscription model (`SceneEphemeralSubscription::replace_with` with whole replacement and the `eventTypes` `invalidArguments` check, dynamic `RegionScope::All` vs static `RegionScope::Only`), its `should_deliver` delivery-time check (active avatar, visibility, E2EE-call avatar suppression, Chat-gated blocked-sender suppression) and `validate_interaction` relay check, `SceneObject/interact` with the fail-open `accept_interaction` rate/delivery hook, `memory` reference backend. Depends on RFC 8620 only |
| `crate-jmap-graph-server/` | `jmap-graph-server` | draft-atwood-jmap-graph-00 `Graph/*`, `GraphNode/*` and `GraphEdge/*` method handlers — `GraphBackend` (required `graph_capability`, `has_capability` and `edit_log`, atomic `create_object`/`update_object`/`destroy_object` with the rights re-check, the edge endpoint re-check and the Graph and node destroy cascades), rights from the per-caller `Graph.myRights` (`isSubscribed` with `mayRead`, `name`/`annotations` with `mayWrite`, `shareWith` and destroy with `mayAdmin`, node and edge `/set` with `mayWrite`; `forbidden` without the right), a Graph the caller may not read hidden with its nodes and edges (`notFound` on `/get` and `/set`, `invalidProperties` `graphId` on create, omitted from `/query`), edge `fromId`/`toId` in the edge's Graph, non-empty annotation keys and `maxAnnotationSize` `tooLarge`, RFC 3986 `uri`, GraphNode/GraphEdge `/query` single `graphId` condition (`unsupportedFilter`; the graph-search `where`/`language`/`expression` properties are `unsupportedFilter` unless `graph_search_capability` is `Some`), `unsupportedSort`, `createdBy`/`updatedBy` from `principal_id`, the `query` match/compare functions; draft-atwood-jmap-graph-edit-00 (`register_graph_edit_handlers`: GraphNodeOp `/get` `/changes` create-only `/set` with backend-assigned `seq`, `/query` `/queryChanges` with the single `nodeId`/`afterSeq` condition, `seq` ascending and `opsCompacted`, `GraphNode/cursor`; GraphNode `editFormat`/`snapshotSeq` rules, `forbidden` on a projected Graph; `GraphBackend` edit hooks `graph_edit_capability`, `edit_log` → `EditLog`, `projected_graph_id`, `publish_cursor`, fail-open caller-only `is_sender_blocked`; `GraphEditSubscription` and `should_deliver` with Chat-gated blocked-sender suppression); draft-atwood-jmap-graph-search-00 (`graph_search_capability` hook, `search::check_search_filter`: `invalidArguments`/`unsupportedFilter`/`languages`/`supportsText`/`$collation` in `jmap_search::COLLATIONS` (`i;ascii-casemap`, `i;octet`, `i;unicode-casemap`)/`maxDepth` → `queryTooComplex`; `search::GraphView` `where` evaluator over the caller-visible Graph: field tests, arrays and collations by `jmap-search` (`eval`), logical ops, `$edge`/`$reachable`/`$from`/`$to`, annotation `$text`; `/query` `canCalculateChanges: false`, `/queryChanges` `cannotCalculateChanges`; no advertised language); draft-atwood-jmap-graph-provenance-00 when `has_capability` reports it (`provenance` module: record value checks, no create as `retracted`, `mayCurate` for curation changes and destroy, non-curator create limits, irreversible retraction clearing content with history purge, edges from a retracted record `forbidden`, 32 evidence edges `overQuota` judged at commit under atomic scopes, `Graph.retention` with `mayAdmin` and 1..36500 days, `sweep_retention`, the `basis`/`status`/`pinned`/`validAt` filters), `memory` reference backend (op log, front-only `compact_ops` with `opRetention`, `register_search`, `register_provenance`). Depends on RFC 8620 only; sharing via `jmap-sharing-server` |
| `crate-jmap-graph-projection-server/` | `jmap-graph-projection-server` | Mail and Contacts binding for `jmap-graph-server` (draft-atwood-jmap-graph-projection-00) — free functions a deployment calls from its `GraphBackend` impl and Mail/Contacts write paths: `Projectable` (Mailbox, Thread, Email, Identity, EmailSubmission, AddressBook, ContactCard with their registered object URI type names; never the Graph types), `Projectable::references` → `Reference` (§Edges: `Id`/`Id\|null`/`Id[]`/`Id[T]` top-level properties, `<DataType>/<property>` edge type, `target_uri`; no blob or nested ids), `object_uri`, `projected_node`/`projected_edge` (§Nodes/§Edges fixed values, `objectUri` in `extra`), `node_object_uri` and `node_matches` (§GraphNode/query `objectUri` filter), `projected_graph_rights` (`mayRead` only: no writes accepted, graph-server answers `forbidden`), `visible_ids` (§Visibility via native `get_objects` with the caller). Depends on `jmap-graph-types`, `jmap-mail-types`, `jmap-contacts-types` and `jmap-server` |
| `crate-jmap-scene-vtc-server/` | `jmap-scene-vtc-server` | VTC binding for `jmap-scene-server` (draft-atwood-jmap-scene-00 with draft-atwood-jmap-vtc-00) — `clear_active_call_id`, called from `VtcBackend::update_object` and `update_object_if`, clears `SceneRegion.activeCallId` with a SceneRegion `StateChange` when the referenced VTCCall ends (via `VTCCall/set` or `end_call`); `may_see_region_avatars`, the answer for `SceneBackend::may_see_region_avatars`, hides an E2EE call's region avatars from users with no VTCParticipant record in it. Depends on `jmap-scene-server` and `jmap-vtc-types` |
| `crate-jmap-chat-scene-server/` | `jmap-chat-scene-server` | Chat binding for `jmap-scene-server` (draft-atwood-jmap-scene-wss-00 with draft-atwood-jmap-chat-wss-00) — `should_deliver_scene`, called by the WebSocket transport before sending a Scene event: the union of the `ChatStreamEnable` `"scene"` path and `SceneStreamEnable`, one decision per event. Depends on `jmap-scene-server` only |
| `crate-jmap-chat-filenode-server/` | `jmap-chat-filenode-server` | Chat binding for `jmap-filenode-server` (draft-atwood-jmap-chat-filenode-00) — free functions a deployment calls from its `FileNodeBackend` and `ChatBackend` impls: `check_root_create` (§Creating a Space Root: a create with `spaceId` needs Space membership and `manage_space` with the per-Space `@everyone` floor from `ChatSpaces::everyone_permissions`, else `forbidden`; zero or more Space roots per Space), `check_space_quota` (`maxSpaceStorageBytes` `overQuota`), `space_files_rights` (§Permission Mapping: role table to `myRights`, non-members get no flag; returned from `FileNodeBackend::files_rights`), `check_space_create` / `check_space_update` / `check_space_destroy` (`forbidden` without the mapped right; any `shareWith` change; Space root rename or destroy needs `manage_space`, no Space root move), `create_space_file_tree` (`autoCreateFileTree`), `resolve_filenode_attachment` (§filenodeId: same-Space file, read access, server-filled Attachment fields), `destroy_space_file_tree` (§Space Deletion, no grace period). Depends on `jmap-filenode-server` and `jmap-chat-server` |
| `crate-jmap-chat-calendars-server/` | `jmap-chat-calendars-server` | Chat binding for `jmap-calendars-server` (draft-atwood-jmap-chat-calendars-00) — free functions a deployment calls from its Session builder and `ChatBackend` impl: `may_advertise` (§Capability: only with both `chat` and `calendars` on the account), `space_extension_properties` (`calendarId` registered only with `mayBindCalendar: true`), `check_calendar_id` (§calendarId, §Federation: `null` unbinds, otherwise a Calendar on the Space's own account, `invalidProperties` naming `calendarId`), `create_space_calendar` (auto-bind on create sets `calendarId` before the insert). Never destroys the bound Calendar with its Space. Depends on `jmap-calendars-server` and `jmap-chat-types` |
| `crate-jmap-chat-tasks-server/` | `jmap-chat-tasks-server` | Chat binding for `jmap-tasks-server` (draft-atwood-jmap-chat-tasks-00) — free functions a deployment calls from its `ChatBackend` impl: `space_extension_properties` (`taskListId` registered only with `mayBindTaskList: true`), `check_task_list_id` (§taskListId, §Binding and unbinding: `null` unbinds, otherwise a TaskList on the Space's own account, `invalidProperties` naming `taskListId`), `create_space_task_list` (auto-bind on create sets `taskListId` before the insert), `clear_space_task_list_id` (from `TasksBackend::destroy_object::<TaskList>`: TaskList destroy clears `Space.taskListId`), `clear_task_chat_ids` (from `ChatEvents::on_chat_destroyed`: Chat destroy clears `Task.chatId`), `check_task_chat_id` (§chatId: shape only, no existence check, refused with `mayBackReferenceChat: false`), `redact_task_chat_ids` (§Chat back-reference leakage MAY: hides `chatId` per reader via `ChatAccessPolicy::may_view_chat`, fail-open). Never destroys the bound TaskList with its Space, nor a Chat with its Task. Depends on `jmap-tasks-server`, `jmap-chat-server` and `jmap-chat-types` |
| `crate-jmap-chat-federation-server/` | `jmap-chat-federation-server` | draft-atwood-jmap-chat-federation-00 server rules — `FederationCaller` (implemented by the dispatcher `CallerCtx`: peer caller on a `role: "peer"` account or not), `PEER_METHODS` (the eight §Server-to-Server Methods), `check_method_access` (`forbidden` for a peer calling a non-`Peer/*` method, §Account-Level Capability, and for a non-peer calling a `Peer/*` method, §Server-to-Server Methods). Not yet run by the `jmap-server` dispatcher for other crates' handlers (bd:JMAP-v9py.15.8). `handle_peer_deliver` (§New Message Validation steps 1-14, §Edit and Reaction Validation, direct-chat race), `handle_peer_receipt` (`deliveryReceipts` under the reader's ChatContact id, `receiptSharing` gate), `handle_peer_typing` (membership, blocked, `receiveTypingIndicators`), `handle_peer_retract` (sender check, tombstone) and `handle_peer_group_update` (create, member/role/metadata changes, leave, close, admin checks) over `FederationBackend: ChatBackend` (`authenticated_peer`, `new_message_id`, `fetch_attachment`, `create_chat`, `move_direct_chat`, `forward_typing`). Optional presence methods: `handle_peer_subscribe_presence`, `handle_peer_unsubscribe_presence`, `handle_peer_presence` (ChatContact presence update, blocked dropped, `forward_presence`) over `FederationPresenceBackend: FederationBackend` (`subscribe_presence`, `unsubscribe_presence`, `forward_presence`). Sending side, no I/O: `outbound_reference` (§Outbound Message Preparation `replyTo`/`threadRootId` → stored `senderMsgId`, omitted when unresolvable), `other_participants` (`Peer/deliver`/`Peer/retract` recipients: direct `contactId`, group `members`, channel Space members), `peer_group_update_args` (`OutboundEvent::GroupUpdate` → `Peer/groupUpdate` with identity strings via `SenderIdentities`), `aggregate_delivery_state` (best recipient state, `failed` only when all failed), `is_transient` (`DeliveryFailure` retry classifier, §Error Handling). Depends on `jmap-chat-server`, `jmap-chat-federation-types` and `jmap-peer-auth`, never on `jmap-peer-auth-io` |
| `crate-jmap-vtc-client/` | `jmap-vtc-client` | draft-atwood-jmap-vtc-00 client method bindings — `JmapVtcExt::with_vtc_session` and `SessionClient` `/get`, `/changes`, `/set`, `/query`, `/queryChanges` for VTCCall, VTCParticipant, VTCRecording and VTCLivestream, typed with the `jmap-vtc-types` objects, filters and comparators; `SessionClient::for_account` targets a call's hosting account (§Hosting Account); `VtcWsExt` sends draft-atwood-jmap-vtc-wss-00 `VTCStreamEnable`/`VTCStreamDisable` and `VtcWsFrame` types the VTC events received on a `WsSession`. Depends on `jmap-base-client` and `jmap-vtc-types` |
| `crate-jmap-scene-client/` | `jmap-scene-client` | draft-atwood-jmap-scene-00 client support — `JmapSceneExt::with_scene_session` and `SessionClient` `/get`, `/changes`, `/set`, `/query`, `/queryChanges` for SceneAsset, SceneRegion, SceneObject and SceneAvatar, typed with the `jmap-scene-types` objects, filters and comparators; `SessionClient::for_account` targets a region's hosting account (§Accounts); `AssetFetcher` (§assetUri Is Untrusted: `https:`-only `assetUri`, no redirects to non-HTTPS endpoints, caller size limit, `sha256` check); `SceneWsExt` / `parse_scene_ws_frame` for draft-atwood-jmap-scene-wss-00 ephemeral events over a `jmap-base-client` `WsSession` (send `SceneStreamEnable`/`SceneStreamDisable`/`SceneInteractionEvent`; non-Scene frames pass through as `SceneWsFrame::Other`). Depends on `jmap-base-client`, `jmap-types`, `jmap-scene-types`, `jmap-cid-types` and reqwest |
| `crate-jmap-graph-client/` | `jmap-graph-client` | draft-atwood-jmap-graph-00 client support — `JmapGraphExt::with_graph_session` and `SessionClient` `/get`, `/changes`, `/set`, `/query`, `/queryChanges` for Graph, GraphNode and GraphEdge, typed with the `jmap-graph-types` objects, filters and comparators (GraphNode/GraphEdge `/query` take a required single condition); the draft-atwood-jmap-graph-projection-00 GraphNode `objectUri` filter adds `urn:ietf:params:jmap:graph:projection` to `using`; `SessionClient::for_account` targets the account holding a shared Graph (§Accounts); draft-atwood-jmap-graph-edit-00 `GraphNodeOp` `/get`, `/changes`, create-only `/set`, `/query`, `/queryChanges` and `GraphNode/cursor` with `urn:ietf:params:jmap:graph:edit` in `using`, and the sealed `GraphEditWsExt` on `WsSession` (`send_graph_edit_stream_enable`/`_disable`, `next_graph_edit_frame` → `GraphEditWsFrame`, `parse_graph_edit_ws_frame`). Depends on `jmap-base-client`, `jmap-types` and `jmap-graph-types` |
| `crate-jmap-quotas-types/` | `jmap-quotas-types` | RFC 9425 data types: `Quota`, `Scope`, `ResourceType`, `QuotaFilterCondition`, `QuotaComparator` (`name`, `used`), `QuotaCapability`; no `SetObject` (Quota is read-only). No async |
| `crate-jmap-quotas-server/` | `jmap-quotas-server` | RFC 9425 `Quota/get`, `/changes`, `/query`, `/queryChanges` — `QuotasBackend` (`recognized_types`, default `registry_types` from `jmap_types::data_types`); RFC 9425 §4.1 `types` cut to the `using` capabilities and Quotas with none hidden in `/get` and `/query`; `memory` backend with `set_used` (`updatedProperties: ["used"]`) |
| `crate-jmap-quotas-client/` | `jmap-quotas-client` | RFC 9425 client: `JmapQuotasExt::with_quotas_session`, `quota_get`, `quota_get_properties`, `quota_changes`, `quota_query`, `quota_query_changes`; `using` carries every Session capability unless `with_type_capabilities` narrows it |
| `crate-jmap-quotas/` | `jmap-quotas` | Umbrella: re-exports `jmap-quotas-types` (always), `-client` (`client` feature), `-server` (`server`; `memory` adds its reference backend). First workspace umbrella; JMAP-amr2's claimed umbrellas copy its shape |
| `crate-jmap-blob-types/` | `jmap-blob-types` | draft-ietf-jmap-blobext-03 (`urn:ietf:params:jmap:blob2`) data types and the RFC 9404 (`urn:ietf:params:jmap:blob`) capability: `BlobAccountCapability` (all 17 keys always written; `check` for `maxDataSources` ≥ 64 and lowercase digest names; `rfc9404()` view without `adler`), `DigestAlgorithm` (RFC 9530 names, wire-string `Eq`/`Ord`/`Hash`, built-in sha/sha-256/sha-512 `Digest`ers in padded base64), `BlobRef` (blobId or `#creationId`), `DataSourceObject` and `BlobCreateObject` (`digest:*` keys collected by custom serde), Blob/set args/response (null `oldState`/`newState`, tri-state `expires`), Blob/get args (`BlobProperty`, `DataSourceProperty`), `BlobGetItem`, `ImageData`; Blob/lookup types (no `notFound`); RFC 9404 Blob/upload `BlobUploadArgs`, `UploadObject`, `BlobUploadCallResponse` (accountId/created/notCreated only), `Rfc9404LookupResponse` (optional `accountId`); Blob/convert `ConvertRequest` (exactly one recipe), the seven recipes, `ArchiveEntry`, `ConvertedBlob`, `compress_level_range`; `errors` codes. No async; depends on `jmap-types`, serde, base64, sha1, sha2 |
| `crate-jmap-blob-server/` | `jmap-blob-server` | draft-ietf-jmap-blobext-03 `Blob/get`, `/set`, `/lookup`, `/convert` and RFC 9404 `Blob/upload` over `BlobBackend` (hooks per docs/design/blobext.md §6: required `blob_capability`, `blob_info`, `read_blob_range`, `create_blob`, `touch_blob`, `destroy_blob`, `blob_references`, `convert`; defaults for `stored_digest`, `digester` (built-in sha/sha-256/sha-512), `blob_chunks` (one whole-blob chunk), `image_data`, `lookup_type_capability` (`jmap_types::data_types` with Can Reference Blobs); no atomic hook), `register_blob_handlers`, `BlobMode::from_using` (blob2, RFC 9404, or both → `invalidArguments`). All five handlers are implemented; `Blob/upload` shares the Blob/set create pipeline and never omits an upload, so each reaches `createdIds`. `memory` reference backend: registered accounts only, ids `B<n>`, inline-only blobs as bytes and blob-built ones as leaf chunk lists (a chunk blob cannot be destroyed, `blobHasReference`), `expires` +1 h / +5 min `noPersist` / `null` while referenced, touch honoured up to 7 days else `Applied`, stored whole-blob sha-256, default capability per decision 13; `convert`: hand-rolled ustar `application/x-tar` archive (checked at convert time, generated on first read, `size` null until then; a failed generation removes the blob) and extract (archive's id/type/size, a new blob per file, `isIncomplete` on truncation, `unknownFormat` for non-tar), other recipes via the stub or `serverFail`; `test-helpers`: `advertise_for_test`, `add_reference_for_test`, `hide_object_for_test`, `set_clock_for_test`, `omit_no_persist_for_test`, `stub_converter_for_test`, `fail_deferred_for_test` |
| `crate-jmap-blob-client/` | `jmap-blob-client` | draft-ietf-jmap-blobext-03 client over `jmap-base-client`: sealed `JmapBlobExt::with_blob_session` → `SessionClient` (`for_account`, `blob_account_id`, `blob_capability`, `upload_url`, `preferred_digest_algorithm`, `lookup_type_names`, `verify_digest`); `blob_set`/`blob_create`/`blob_touch`/`blob_destroy`, `blob_get`, `blob_lookup` (adds each type's registry capability to `using`), `blob_convert`; `using` is core + `blob2`, never RFC 9404 `blob`; conditional Blob/set via base-client `SetCall`. RFC 9404: `with_blob_legacy_session` → `LegacySessionClient` (`blob_upload`, 9404 `blob_get`, `blob_lookup` → `Rfc9404LookupResponse`; `using` core + `blob`, never `blob2`) |
| `crate-jmap-blob/` | `jmap-blob` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-blob-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend), and keeps 0.0.1's `CAPABILITY` (the RFC 9404 URI). Copies `jmap-quotas`' shape |
| `crate-jmap-object-history-types/` | `jmap-object-history-types` | draft-ietf-jmap-object-history-03 data types (with the -04 editor's copy queryChanges arguments, docs/design/object-history.md §2a): `JMAP_OBJECT_HISTORY_URI`, `ObjectHistoryCapability` (empty), `ObjectHistoryAccountCapability` (`maxHistoryDuration`/`supportedTypes` always written; `new(max_history_duration, supported_types)`), `HistoryGetArguments`, `DestroyedQueryArguments`, `ObjectHistoryInfo`, `HistoryEntry<T>` (flattened T, no own extra), `RestoreOutcome::from_set_extra`, `HistoryObject: GetObject` marker, `is_history_type` (registry "Supports History"; `PENDING_HISTORY_REGISTRATION` is now empty, Task and TaskList being registry rows from the local Tasks profile). No async; depends on `jmap-types`, serde |
| `crate-jmap-object-history-server/` | `jmap-object-history-server` | Pure history helpers for reference backends: `HistorySelector`/`select_versions` (§3), `VersionLog<V>` (`Clone`; injected ms clock, equal-ms collapse, `expires`, oldest-first `prune`, -04 newest-retained final version, `restore`, §8.2 rights cut, `destroyed_objects`, `retains` for id reuse), `HistoryRetention`, `fold_restore` (-04 §5.1 changes classification), ms⇄`UTCDate`. No async; depends on `jmap-object-history-types`, `jmap-types`, serde_json |
| `crate-jmap-object-history-client/` | `jmap-object-history-client` | Object history client: history `/get`, destroyed `/query` and `/queryChanges`, restore over base-client `SetCall` |
| `crate-jmap-object-history/` | `jmap-object-history` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-object-history-types` (always), `-client` (`client`), `-server` (`server`; no `memory`, the server crate has no reference backend), and keeps 0.0.1's `CAPABILITY` (`urn:ietf:params:jmap:object-history`). Copies `jmap-quotas`' shape |
| `crate-jmap-filenode/` | `jmap-filenode` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-filenode-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend). Copies `jmap-quotas`' shape |
| `crate-jmap-mail/` | `jmap-mail` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-mail-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend); `emailpush`, `mdn`, `sieve` pass through. Copies `jmap-filenode`'s shape |
| `crate-jmap-chat/` | `jmap-chat` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-chat-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend). Copies `jmap-filenode`'s shape |
| `crate-jmap-calendars/` | `jmap-calendars` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-calendars-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend). Copies `jmap-filenode`'s shape |
| `crate-jmap-contacts/` | `jmap-contacts` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-contacts-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend). Copies `jmap-filenode`'s shape |
| `crate-jmap-tasks/` | `jmap-tasks` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-tasks-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend). Copies `jmap-filenode`'s shape |
| `crate-jmap-sharing/` | `jmap-sharing` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-sharing-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend). Copies `jmap-quotas`' shape |
| `crate-jmap-metadata/` | `jmap-metadata` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-metadata-types` (always), `-client` (`client`), `-server` (`server`; no `memory`: both are helper crates). Copies `jmap-quotas`' shape |
| `crate-jmap-vtc/` | `jmap-vtc` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-vtc-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend). Copies `jmap-quotas`' shape |
| `crate-jmap-scene/` | `jmap-scene` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-scene-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend). Copies `jmap-quotas`' shape |
| `crate-jmap-graph/` | `jmap-graph` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-graph-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend). Copies `jmap-quotas`' shape |
| `crate-jmap-did/` | `jmap-did` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-did-types` only; no features (no DID client or server crate; `jmap-did-resolver` is not re-exported) |
| `crate-jmap-cid/` | `jmap-cid` | Umbrella (replaces the 0.0.1 placeholder): re-exports `jmap-cid-types` only; no features (no CID client or server crate) |
| `crate-jmap-search/` | `jmap-search` | JMAP Search, `urn:ietf:params:jmap:search` (local draft `docs/specs/jmap-search.md`, decision 51, bd JMAP-nn3i): one `where` filter language for every type's `/query`, the type-neutral core of draft-atwood-jmap-graph-search-00 — `SearchCapability` (`dataTypes` → `DataTypeSearchInfo` `supportsText`, `maxDepth`), `Expression` (field tests by JSON Pointer, `$and`/`$or`/`$not`, `$text`; `parse`, `to_value`, nesting `depth`), `FieldTest`, `Bound`, `WhereError` → `invalidArguments`/`unsupportedFilter`, `QUERY_TOO_COMPLEX`, `check_where` (dataTypes, `$text`, `COLLATIONS`, `maxDepth` → `queryTooComplex`), `check_where_filter` (every `where` of a filter tree, `using` gate), `where_values`/`filter_uses_where`; feature `eval`: `Candidate`, `Expression::matches`, `FieldTest::matches`, `collate` (`i;ascii-casemap`, `i;octet`, `i;unicode-casemap`). No async, no I/O, depends on `jmap-types` only. Graph search builds on it; Mail (Email) and Chat (Message) opt in |
| `crate-jmap-object-uri/` | `jmap-object-uri` | draft-atwood-jmap-object-uri-00 (replaces the 0.0.1 placeholder, bd JMAP-l5q7): the `jmap` URI scheme — `JmapUri`/`JmapUriError` (parse, validate, format `jmap:<type>:<accountId>:<objectId>`; `jmap-types` items, re-exported at the root as a public dependency), `SCHEME`, `is_jmap_uri` (any `jmap` form, §Other Forms), the "JMAP Object URI Types" registry `URI_TYPES`/`UriTypeEntry` with `uri_type`/`uri_type_for_data_type` (the chat, chat-calendars, chat-tasks, chat-filenode, graph, graph-projection, scene and vtc registrations), and §Interpretation resolution: `resolve_type`, `resolve` against a `SessionView` (implemented for a Session as `serde_json::Value`), `Resolution` (`capability`, `get_method`, `get_arguments`), `ResolveError`. No async, no I/O, depends on `jmap-types` and `serde_json` only |
| `crate-jmap-conditional/` | `jmap-conditional` | Facade (replaces the 0.0.1 placeholder): draft-ietf-jmap-conditional-02 lives in `jmap_types::conditional` and `jmap-server`, so it re-exports `jmap_types::conditional` as `types` (always) and `jmap-server`'s conditional items as `server` (`server`: `ConditionalBackend`, `SetScope`, `SetSupport`, `serialized_writes_scope`, `register_push_subscription_conditional` and the rest; `scoped-state` adds `ScopedState`/`ScopeGate`/`ScopedGuard`), and keeps 0.0.1's `CAPABILITY`. No `client`. Per-extension `register_<x>_conditional` stay in their crates |
| `crate-jmap-emailpush/` | `jmap-emailpush` | Facade (replaces the 0.0.1 placeholder): enables the `emailpush` feature of the mail crates and re-exports its items: `jmap-mail-types`' EmailPush types as `types` (always), `jmap-mail-client`'s `EmailPushSubscriptionInput`/`PushPayload`/`parse_push_payload` as `client` (`client`), `jmap_mail_server::emailpush` as `server` (`server`), and keeps 0.0.1's `CAPABILITY`. No `memory` |
| `crate-jmap-mdn/` | `jmap-mdn` | Facade (replaces the 0.0.1 placeholder): enables the RFC 9007 `mdn` feature of `jmap-mail-types`/`-server` and re-exports its items: the MDN types as `types` (always), `jmap_mail_server::mdn`'s items plus `register_mdn_handlers` as `server` (`server`), and keeps 0.0.1's `CAPABILITY`. No `client` (no MDN client bindings), no `memory` |
| `crate-jmap-sieve/` | `jmap-sieve` | Facade (replaces the 0.0.1 placeholder): enables the RFC 9661 `sieve` feature of `jmap-mail-types`/`-server` and re-exports its items: the Sieve types as `types` (always), `SieveBackend`, the `SieveScript/*` handlers (plain and `_with_history`) and `register_sieve_handlers{,_with_history}` as `server` (`server`), and keeps 0.0.1's `CAPABILITY`. No `client` (no Sieve client bindings), no `memory` |
| `crate-jmap-mail-sharing/` | `jmap-mail-sharing` | Facade (replaces the 0.0.1 placeholder): draft-ietf-jmap-mail-sharing-02 builds on RFC 9670, so it re-exports `jmap-sharing-types` (always), `-client` (`client`), `-server` (`server`; `memory` adds its reference backend), like `jmap-sharing`, and keeps 0.0.1's `CAPABILITY` (`urn:ietf:params:jmap:mail:share`). Mailbox `shareWith`/`mayShare` are not typed in `jmap-mail-types` yet |
| `crate-jmap-interop/` | `jmap-interop` | **Test-only, `publish = false`** (bd:JMAP-cyub.2): opt-in interop tests of the `jmap-*` clients against an external JMAP server, Stalwart in a container started by `scripts/stalwart-up.sh` (AGPL: run only, never linked or vendored). Every test is `#[ignore]`d and reads `JMAP_INTEROP_URL` and the two accounts' credentials; `InteropEnv`, `Credentials`, `unique`. Not in RELEASING.md's publish list, skipped by `scripts/public-api.sh`. See docs/interop/README.md |

## Dependency Tree

```
jmap-types      — shared wire types: Id, JmapRequest/Response, ResultReference, JmapError, JmapUri. No async.
    ├── jmap-server         — dispatcher, parse_request, ResultReference resolution, HTTP helpers.
    ├── jmap-base-client    — RFC 8620 base client: auth, session fetch, blob, SSE, WebSocket.
    │       ├── jmap-chat-client   — JMAP Chat method implementations (blob methods over jmap-blob-client).
    │       └── jmap-mail-client   — RFC 8621 method implementations.
    ├── jmap-mail-types     — RFC 8621 data types: Email, Mailbox, Thread, etc. No async.
    │       ├── jmap-mime        — MIME parser adapter: mime-tree → jmap-mail-types; RFC 5322 writer. No async.
    │       ├── jmap-mail-server   — RFC 8621 method handlers, MailBackend trait.
    │       └── (jmap-mail-client also depends on this)
    └── jmap-chat-types     — JMAP Chat extension types: Chat, Message, Space, etc. No async.
            ├── jmap-chat-server   — Chat method handlers, ChatBackend trait.
            └── (jmap-chat-client also depends on this)

jmap-jscalendar-types  — RFC 8984 JSCalendar typed sub-types: LocalDateTime, Duration,
                         RecurrenceRule, Location, Participant, Alert, etc. No JMAP dep, no async.
    ├── jmap-calendars-types   — consumes + re-exports at the crate root.
    └── jmap-tasks-types       — (planned, JMAP-yfpq) will consume the same shared sub-types.

jmap-jscontact-types   — RFC 9553 JSContact typed sub-types: Name, EmailAddress, Phone,
                         Address, Organization, Anniversary, etc. No JMAP dep, no async.
    └── jmap-contacts-types    — consumes + re-exports at the crate root.

jmap-metadata-types    — draft-ietf-jmap-metadata-05 data types: DataTypeMetadataInfo,
                         MetadataTextMatch, namespace validation. No async.
                         Depends on serde and serde_json only.
    └── jmap-metadata-server   — pure server helpers (validation, filter predicates,
                                 /changes classification). No handlers.

jmap-metadata-client   — pure client helpers (property constants, filter-condition
                         builders, /changes helpers). Depends on serde_json only; it
                         does not re-export jmap-metadata-types (bd JMAP-wzq9.30).

jmap-blob-types        — draft-ietf-jmap-blobext-03 / RFC 9404 data types: capability,
                         digests, Blob/set, get, lookup and convert. No async.
                         Depends on jmap-types, serde, serde_json, base64, sha1
                         and sha2.
    ├── jmap-blob-server   — Blob/* method handlers, BlobBackend trait (with
    │                        jmap-server).
    └── jmap-blob-client   — Blob/* client bindings (with jmap-base-client).

jmap-object-history-types — draft-ietf-jmap-object-history-03 data types:
                         capabilities, history arguments, objectHistory, restore
                         results, HistoryObject marker. No async. Depends on
                         jmap-types, serde and serde_json.
    ├── jmap-object-history-server — pure history helpers for backends:
    │                        version selection, VersionLog, change fold.
    └── jmap-object-history-client — history client bindings.

jmap-object-uri        — draft-atwood-jmap-object-uri-00: the jmap: URI scheme.
                         Re-exports jmap-types' JmapUri/JmapUriError; adds the
                         JMAP Object URI Types registry and resolution of a URI
                         to its /get call against a SessionView. No async, no
                         I/O. Depends on jmap-types and serde_json only.

jmap-cid-types         — draft-atwood-jmap-cid-00 data types: CidCapability
                         (urn:ietf:params:jmap:cid) plus the Sha256 typed wire
                         shape (lowercase hex, 64 chars). No async. Depends on
                         jmap-types only. Independent of any single consumer
                         extension — `Sha256` types `FileNode.sha256` in
                         jmap-filenode-types (filled by jmap-filenode-server's
                         `blob_sha256` hook) and will feed Blob upload
                         responses in a future jmap-base-client revision.

jmap-did-types         — draft-atwood-jmap-did-00 data types: DidCapability and
                         DidAccountCapability (urn:ietf:params:jmap:did),
                         KeyCustody, Did (DID Core §3.1 newtype with did:web
                         domain and document URL), DidKey (did:key decode and
                         DID document), verify_plc_audit_log (did:plc audit
                         log verification over supplied bytes),
                         verify_webvh_log (did:webvh log verification). No
                         async, no I/O. Depends on jmap-types
                         (impl_string_enum!), serde, serde_json, base64,
                         sha2, k256, p256, ed25519-dalek and idna.
    ├── jmap-chat-types    — types ChatContact.did (draft-atwood-jmap-chat-did-00).
    └── jmap-did-resolver  — support crate: did:web / did:plc / did:webvh fetch and
                             cache over the pure helpers. Async, does I/O
                             (reqwest). No *-types or *-server dependent.

jmap-web-push          — support crate: Web Push delivery of RFC 8620 §7.2
                         pushes. RFC 8291 encryption (ece-native), RFC 8292
                         VAPID (p256), reqwest POST with retry/backoff.
                         Depends on jmap-types. No *-types or *-server
                         dependent.

jmap-websocket         — support crate: RFC 8887 JMAP over WebSocket. Frame
                         types (no async) plus, behind `server`, a
                         Stream/Sink session driver over jmap-server's
                         Dispatcher and PushHub; `tungstenite` adapter.
                         Depends on jmap-types (jmap-server with
                         `server`). No *-types or *-server dependent.

jmap-platform-push     — support crate: JMAP push delivery through FCM, APNs,
                         ADM, Huawei Push Kit, MiPush and WNS (decision 40).
                         ring (RS256), p256 (ES256), reqwest with HTTP/2.
                         Depends on jmap-types. No *-types or *-server
                         dependent.

jmap-peer-auth         — draft-atwood-jmap-chat-federation-00 peer
                         authentication, no I/O: RFC 9421 request signing
                         and verification (sfv, ed25519-dalek), peerSigningKeys
                         JWK thumbprints, DNSSEC precedence, identity-host
                         binding, SSRF address rule. Depends on jmap-did-types
                         (did:web domain).
                         Server crates may depend on it.

jmap-peer-auth-io      — support crate: peer-auth I/O over jmap-peer-auth.
                         peerSigningKeys HTTPS fetch and cache (reqwest),
                         DNSSEC _jmap-peer TXT lookup (hickory-resolver),
                         replay store. Async, does I/O. No *-types or
                         *-server dependent.

jmap-chat-slack        — support crate: a Slack workspace as a JMAP Chat Space.
                         ChatBackend over an embedded MemoryBackend, Slack
                         Web API (reqwest) and Events API / Socket Mode
                         envelopes, v0 request signatures (ring HMAC).
                         Depends on jmap-chat-server (memory). No *-types or
                         *-server dependent.

jmap-chat-mimi-types   — draft-atwood-jmap-chat-mimi-00 data types: MimiCapability
                         (urn:ietf:params:jmap:chat:mimi), body-type constants,
                         Base64Url, converting-party rules (convert). No
                         async, no I/O. Depends on serde and serde_json only.
    └── jmap-chat-mimi-server — KeyPackage/get, /set, KeyMaterial/fetch,
                             Room/create, /update, /send, /unbind and
                             GroupInfo/fetch handlers, MimiBackend trait
                             with hub I/O, room-bound Chat rules,
                             FanoutMessage parsing and storage;
                             MLS parsed and verified with openmls 0.9.2.
                             Depends on jmap-server.
    └── jmap-chat-mimi-client — KeyPackage/*, KeyMaterial/fetch,
                             Room/* and GroupInfo/fetch bindings,
                             the last-client Room/unbind rule,
                             GroupInfoResponse signature and hub_sender
                             checks; openmls 0.9.2. Depends on
                             jmap-base-client.

jmap-chat-federation-types — draft-atwood-jmap-chat-federation-00 data types:
                         ChatContact.serverUrl and .directAddress readers over
                         ChatContact.extra, the Peer/* method request and
                         response arguments, the Session fields
                         (FederationSession), ownerEndpoints as ChatContact
                         endpoints, and the anonymous well-known Session
                         builder. No async, no I/O. Depends on
                         jmap-types, jmap-chat-types, serde, serde_json and
                         thiserror.

jmap-vtc-types         — draft-atwood-jmap-vtc-00 data types: VtcCapability
                         (urn:ietf:params:jmap:vtc), VtcCall, VtcParticipant,
                         VtcRecording, VtcLivestream, VtcCallPush, VtcEvent.
                         No async, no I/O. Depends on jmap-types only.
    └── jmap-vtc-server    — VTCCall, VTCParticipant, VTCRecording, VTCLivestream handlers, VtcBackend trait.
                             Depends on jmap-server; no chat dependency.
    └── jmap-vtc-client    — VTC method bindings over jmap-base-client.
    └── jmap-chat-vtc-server — Chat binding for jmap-vtc-server: activeCallId, start_call,
                             Space cascades and bans, contact blocks, vtc-wss subscription union.
                             Depends on jmap-vtc-server and jmap-chat-server.
    └── jmap-vtc-aws       — support crate: hosted livestreams on Amazon IVS low-latency
                             channels (SigV4 over reqwest, no AWS SDK), driven from
                             VtcBackend::run_media_effect and media_report::MediaReporter.
                             Depends on jmap-vtc-server and jmap-vtc-types.
    └── jmap-vtc-ffmpeg    — support crate: free-tools reference media backend, ffmpeg
                             processes (tokio, no shell) writing HLS to a static origin,
                             pushing to streamUri, recording parts joined into MP4;
                             driven from VtcBackend::run_media_effect and
                             media_report::MediaReporter. Depends on jmap-vtc-server
                             and jmap-vtc-types.
    └── jmap-vtc-livekit   — support crate: LiveKit room-composite Egress over the Twirp
                             JSON API (reqwest, HS256 tokens over ring), push to
                             streamUri, hosted HLS to object storage or a media origin,
                             MP4 recordings; signed webhooks mapped to
                             media_report::MediaReporter. Depends on jmap-vtc-server
                             and jmap-vtc-types.

jmap-scene-types       — draft-atwood-jmap-scene-00 data types: SceneCapability
                         (urn:ietf:params:jmap:scene), coordinate formats,
                         SceneBounds, GeoAnchor, SceneAsset, SceneRegion,
                         SceneObject, SceneAvatar, query filters; scene-wss
                         capability, SceneEvent and SceneStreamMessage frames.
                         No async, no I/O. Depends on jmap-types only.
    └── jmap-scene-server  — SceneAsset, SceneRegion and SceneObject handlers, SceneBackend trait.
                             Depends on jmap-server; no chat or VTC dependency.
    └── jmap-scene-client  — Scene method bindings over jmap-base-client, AssetFetcher,
                             scene-wss events.
    └── jmap-scene-vtc-server — VTC binding for jmap-scene-server: SceneRegion.activeCallId
                             cleared when its VTCCall ends. Depends on jmap-scene-server
                             and jmap-vtc-types.
    └── jmap-chat-scene-server — Chat binding for jmap-scene-server: scene-wss subscription
                             union. Depends on jmap-scene-server.

jmap-graph-types       — draft-atwood-jmap-graph-00 data types: GraphCapability
                         (urn:ietf:params:jmap:graph), PrincipalGraphCapability,
                         Graph, GraphRights, GraphNode, GraphEdge, query filters.
                         No async, no I/O. Depends on jmap-types only.
    └── jmap-graph-server  — Graph, GraphNode and GraphEdge handlers, GraphBackend trait.
                             Depends on jmap-server.
    └── jmap-graph-client  — Graph, GraphNode and GraphEdge method bindings over
                             jmap-base-client.
    └── jmap-graph-projection-server — Mail and Contacts binding: projected nodes and
                             edges, objectUri filter, native-rights visibility. Depends
                             on jmap-mail-types, jmap-contacts-types and jmap-server.

jmap-chat-filenode-server — Chat binding for jmap-filenode-server: Space file tree
                         root validation, per-Space quota, auto-created
                         roots, Attachments linked by filenodeId, Space role
                         to FilesRights mapping. Depends on jmap-filenode-server and
                         jmap-chat-server.

jmap-chat-calendars-server — Chat binding for jmap-calendars-server: Space calendarId
                         binding checks, auto-bind on create, capability
                         co-advertisement. Depends on jmap-calendars-server and
                         jmap-chat-types.

jmap-chat-tasks-server — Chat binding for jmap-tasks-server: Space taskListId
                         binding checks, auto-bind on create, Task chatId
                         write check and per-reader redaction, TaskList and
                         Chat destroy cascades. Depends on jmap-tasks-server,
                         jmap-chat-server and jmap-chat-types.

jmap-chat-federation-server — draft-atwood-jmap-chat-federation-00 server
                         rules: FederationCaller on the dispatcher CallerCtx,
                         PEER_METHODS and the peer-role check_method_access;
                         the Peer/deliver, Peer/receipt, Peer/typing,
                         Peer/retract and Peer/groupUpdate handlers over
                         FederationBackend (a ChatBackend extension); the
                         optional presence handlers over FederationPresenceBackend. No transport, no network
                         I/O. Depends on jmap-chat-server,
                         jmap-chat-federation-types and jmap-peer-auth.
```

Type crates (`*-types`) have no async deps. Server crates may depend on tokio/http.

## Canonical Templates (cookie-cutter consistency)

The 30 `jmap-*` crates are deliberately cookie-cutter siblings: every type
crate looks like every other type crate, every server crate looks like
every other server crate, every client crate looks like every other client
crate, **modulo only the differences mandated by the relevant RFC or
draft**. Identical idioms, identical helper names, identical doc-comment
style, identical test layout. The differences should be the specific
JMAP capability the crate covers, nothing else.

To enforce that, certain crates are anointed as **canonical templates** for
their family. When you change a non-canonical sibling and the change
diverges from the canonical template, the rule is: **change the canonical
first, then propagate**. When you change the canonical, the rule is:
**propagate the change to every sibling in the same pass** (or file a
follow-up sweep bead before merging).

Mirroring copies flaws as faithfully as idioms. When a sibling copies a
canonical pattern that breaks a rule (for example the "Public API
constraints" below), fix the canonical first, then mirror the fix. Do
not reproduce the flaw for consistency's sake.

Every publishable crate, whatever its family, carries the docs.rs setup
(bd:JMAP-ch6h): in `Cargo.toml`

```toml
[package.metadata.docs.rs]
all-features = true
rustdoc-args = ["--cfg", "docsrs"]
```

and, as the first inner attribute of `src/lib.rs`,
`#![cfg_attr(docsrs, feature(doc_cfg))]`. On current nightly `doc_cfg`
labels every `#[cfg(feature = "...")]` item automatically, so do not add
per-item `#[cfg_attr(docsrs, doc(cfg(...)))]`. Check with
`RUSTDOCFLAGS="--cfg docsrs -D warnings" cargo +nightly-2026-09-13 doc --no-deps --all-features`.

| Family | Canonical | Siblings (must mirror) |
|---|---|---|
| Foundation types | `jmap-types` | (none — sole foundation) |
| Extension types | `jmap-mail-types` | `jmap-chat-types`, `jmap-calendars-types`, `jmap-tasks-types`, `jmap-contacts-types`, `jmap-filenode-types`, `jmap-sharing-types`, `jmap-metadata-types`, `jmap-scene-types`, `jmap-vtc-types`, `jmap-graph-types`, `jmap-quotas-types`, `jmap-blob-types` |
| Foundation server | `jmap-server` | (none — sole foundation) |
| Extension server | `jmap-mail-server` | `jmap-chat-server`, `jmap-calendars-server`, `jmap-tasks-server`, `jmap-contacts-server`, `jmap-filenode-server`, `jmap-metadata-server`, `jmap-sharing-server`, `jmap-vtc-server`, `jmap-scene-server`, `jmap-graph-server`, `jmap-quotas-server`, `jmap-blob-server` |
| Foundation client | `jmap-base-client` | (none — sole foundation) |
| Extension client | `jmap-mail-client` | `jmap-chat-client`, `jmap-calendars-client`, `jmap-tasks-client`, `jmap-contacts-client`, `jmap-filenode-client`, `jmap-metadata-client`, `jmap-sharing-client`, `jmap-vtc-client`, `jmap-scene-client`, `jmap-graph-client`, `jmap-quotas-client`, `jmap-blob-client` |
| Umbrella | `jmap-quotas` | `jmap-blob`, `jmap-filenode`, `jmap-sharing`, `jmap-metadata`, `jmap-vtc`, `jmap-scene`, `jmap-graph`, `jmap-object-history`, `jmap-did`, `jmap-cid` (types only); `jmap-search` is a single core crate for now, not an umbrella (bd JMAP-8xwm) |
| Umbrella | `jmap-quotas` | `jmap-blob`, `jmap-filenode`, `jmap-sharing`, `jmap-metadata`, `jmap-vtc`, `jmap-scene`, `jmap-graph`, `jmap-object-history`, `jmap-did`, `jmap-cid` (types only), `jmap-mail-sharing`; feature/module facades `jmap-conditional`, `jmap-emailpush`, `jmap-mdn`, `jmap-sieve` (re-export exactly a bigger crate's feature items); `jmap-search` is a reserved placeholder until its component crates exist |

JMAP PatchObject path application (RFC 8620 §5.3) lives in `jmap-server::helpers` (`apply_jmap_patch`); extension servers must call it rather than reimplement it.

**`Foo/set` handler shape** (decision 54, bd:JMAP-eedw). In
`jmap-mail-server`, every `handle_*_set` is a short orchestrator. It
runs the shared pre-checks (account, `maxObjectsInSet`, `ifInState`,
method-specific options), builds a private per-module `SetCtx` (backend,
caller, account id, plus read-only request state) and a
`SetAccumulators`, then calls the private sub-functions `set_create`,
`set_update` and `set_destroy` (with `create_one` / `update_one` per
entry where needed, and a `set_<side effect>` phase such as
`set_on_success` or `set_activate`). It ends with
`finalize_set_response`. Sibling servers copy this shape, with the same
names, when they split their own long `*_set` handlers. See
`docs/design/set-handler-split.md`.

**Recorded divergence: `jmap-chat-server`'s `testkit` feature.** The
backend conformance suite (`jmap_chat_server::testkit`, the
`ConformanceBackend` trait and the `chat_backend_conformance!` macro) exists
in `jmap-chat-server` only, with no counterpart in the canonical
`jmap-mail-server`. This is deliberate (Mark, 2026-11-20, decision 48,
bd:JMAP-j0y7): the suite exists to test backends outside this workspace,
and mimid is the only outside backend so far, a chat one. Do not mirror it
to the other server crates on consistency grounds. When another family
gets an outside backend, add the same `testkit` shape to `jmap-mail-server`
first and then mirror it to the siblings, as the rules above require.

`jmap-chat-types` is *also* a canonical reference for the JMAP Chat draft
specifically (its wire format is normative for that extension), even
though the broader extension-types family takes its idiom shape from
`jmap-mail-types`.

Each canonical crate's `AGENTS.md` carries a short canonical-template
banner reminding contributors of the propagation rule. **The previous
"LOCKED — explicit permission required" framing was misleading**: those
banners were never about API stability lockdown; they were about
divergence prevention. The new wording makes the consistency intent
explicit.

## Build & Test

```bash
# Check all crates
cargo check --workspace

# Run all tests
cargo test --workspace

# Check a single crate
cargo check -p jmap-types
cargo test -p jmap-server

# Lint
cargo clippy --workspace -- -D warnings

# Format
cargo fmt --all
```

Server integration tests need the crate's `memory` feature (and `mdn`,
`sieve` for `jmap-mail-server`). Each server crate turns them on with a
path-only self-dev-dependency, so plain `cargo test -p <crate>` runs them:

```toml
[dev-dependencies]
jmap-<X>-server = { path = ".", features = ["memory"] }
```

Keep it path-only. `workspace = true` adds a `version`, and `cargo publish`
then resolves the self-dev-dep against crates.io, failing whenever a
feature is newer than the last published release (bd:JMAP-31o4). A
version-less path dev-dependency is dropped from the published manifest.

Test-only `MemoryBackend` seams (`*_for_test` seeding and policy knobs)
sit behind a `test-helpers` feature (`test-helpers = ["memory"]`), never in
the plain `memory` API. The self-dev-dependency enables it
(`features = ["memory", "test-helpers"]`), and sibling crates whose tests
call another crate's knobs add it to that dev-dependency (bd:JMAP-ic0j.73).

**Pre-commit gate — run all of these before any commit:**
```bash
cargo fmt --all
cargo clippy --workspace -- -D warnings
cargo clippy --workspace --all-features --lib -- -A clippy::all \
  -D clippy::doc_markdown -D clippy::missing_errors_doc -D clippy::missing_panics_doc
cargo test --workspace
```

The second clippy line is the rustdoc lint gate (bd:JMAP-ibyi, CI job
`clippy`): identifiers in backticks, a `# Errors` section naming the real
error conditions on every public fn returning `Result`, and a `# Panics`
section with the real precondition on every public fn that can panic.
Product and spec names that read as words (JSCalendar, LiveKit, ...) go
in `clippy.toml` `doc-valid-idents`, not in backticks.

## Source Material

### Specs (normative)

| Location | Covers |
|---|---|
| `~/PROJECT/jmap-chat-spec/draft-atwood-jmap-chat-*.md` | JMAP Chat extension and companions |
| `~/PROJECT/IETF/specs/` | Posted RFC and draft text (`draft-ietf-jmap-*.txt` etc.); some copies lag the current posted revision, so check datatracker for the latest |
| `~/GIT/` editor's repos | Unposted upstream work; see "Upstream draft sources" in `~/PROJECT/jmap-chat-spec/AGENTS.md` for the clone-to-origin table |

Implement against the revision the JMAP Chat drafts cite (e.g. calendars -34), or a later one that a spec-sync bead adopts (FileNode -20, ahead of the -19 the Chat drafts cite). When implementing anything, read the relevant RFC section first. Do not guess at wire field names.

### Reference Implementations (local — read, do not modify)

| Path | What to look for |
|---|---|
| `~/PROJECT/crate-jmapchat-server/jmapchat-server/` | Handler/backend pattern, `StorageBackend` trait, `RefStore`, dispatch tests |
| `~/PROJECT/crate-jmapchat-server/jmapchat-types/` | Type idioms: `Clearable<T>`, `#[non_exhaustive]`, serde rename conventions |
| `~/PROJECT/crate-jmapchat-client/` | Client-side type usage |
| `~/PROJECT/kith/crates/kith-core/` | Original `JmapError`, `JmapRequest/Response`, `ResultReference` source |
| `~/PROJECT/kith/crates/kith-jmap/` | Original dispatcher, `parse_request`, ResultReference resolution |
| `~/PROJECT/stoa/crates/mail/` | JMAP mail consumer — `dispatch.rs`, session/capability structs |

The `PLAN.md` in each crate identifies exactly which files and line numbers to draw from.

### Broader Ecosystem

For Rust crates not in `~/PROJECT`, check `~/GIT` and `~/WORK` before reaching for the network.

## Conventions & Patterns

- **Path deps**: each crate references siblings via `path = "../crate-jmap-*"` — do not
  change to version deps until publishing.
- **Test oracles**: tests must use independent fixtures (hand-written JSON from RFC examples,
  or OpenSSL/pyca output). Never derive expected values from the code under test.
- **No async in type crates**: `jmap-types`, `jmap-mail-types`, `jmap-chat-types` must not
  depend on tokio or any async runtime.
- **`crate-jmapchat-*` dirs** (outside this workspace): reference/inspiration only — not
  members of this workspace and not to be modified here.
- **Crate naming**: crate name = `jmap-*`, directory name = `crate-jmap-*`.
- **`#[forbid(unsafe_code)]`** at every crate root.
- **No `.unwrap()` or `.expect()`** in library code — propagate errors with `?`.
- **Serializing method arguments** in client crates: always
  `jmap_base_client::to_args(&value)?`, never `serde_json::to_value` with
  `.map_err` or `.expect`. A failure is `ClientError::Serialize`; document
  it in `# Errors` as "if serializing a caller-supplied value fails".
- **Wire format**: camelCase JSON — `#[serde(rename_all = "camelCase")]` on all structs.
- **Licensing**: the workspace `Cargo.toml` declares
  `license = "MIT OR Apache-2.0"` at the workspace level, and every crate
  inherits via `license.workspace = true`. **Do NOT add `LICENSE-MIT` or
  `LICENSE-APACHE` files** to any crate or to the repo root. The TOML
  metadata is sufficient for crates.io and `cargo deny`. Do not "fix"
  this convention — it is intentional.
- **Sloppy-Value pattern for IETF-defined nested objects**: type crates use
  `Option<serde_json::Value>` for fields whose value shape is defined by an
  external IETF spec (JSCalendar / RFC 8984, JSContact / RFC 9553, etc.)
  and is large or extensible. Each affected crate's `PLAN.md` documents
  the per-field rationale (e.g.
  `crate-jmap-calendars-types/PLAN.md` §1–§8,
  `crate-jmap-contacts-types/PLAN.md` §10). Do not "type out" these
  sloppy fields without explicit user approval — doing so creates large
  public types that drift as the upstream specs evolve. The preferred
  hybrid is the calendars approach: keep the public field as
  `serde_json::Value` for round-trip fidelity, and add parallel typed
  sub-types in a sibling module (e.g. `jscalendar.rs`) that consumers
  can opt into via `serde_json::from_value`.
- **Re-exported sub-type crates (decided 2026-11-20, bd:JMAP-84zs)**:
  jmap-contacts-types re-exports typed names from jmap-jscontact-types
  (for example `jmap_contacts_types::Name`), and jmap-calendars-types
  and jmap-tasks-types re-export typed names from jmap-jscalendar-types,
  each as an explicit `pub use` list at the crate root. There is no
  whole-crate module alias; a consumer who needs a type that is not
  re-exported depends on the JS* crate directly. The re-exported names
  are public API of the re-exporting crate. The JS* crates are
  workspace members on the shared version line, so they always release
  together with the crates that re-export them. Any breaking change in
  a re-exported item (a rename, a removal, a changed field type) is a
  breaking change in every crate that re-exports it, and CHANGELOG.md
  lists it under each. Copy this shape for any future family that
  re-exports a JS* sub-type crate.
- **Extras-preservation policy for vendor/site fields**: every public
  `Deserialize` struct that appears on the JMAP wire carries a catch-all
  `extra` field, and every wire-format **result** string enum carries an
  `Other(String)` variant. The combination preserves vendor / site /
  private-extension fields and unrecognised result values losslessly
  across deserialize / serialize round-trips. RFC 8620 §1.6 mandates
  silent-ignore of unknown fields; the spec floor permits data loss.
  Workspace policy is **preservation** because implementors and sites
  add custom data to JMAP types without waiting for IETF process.

  Relationship to the **Sloppy-Value** pattern above: Sloppy-Value
  applies to IETF-spec'd nested *objects* whose value shape is owned by
  an external spec; the extras pattern applies to vendor/site-private
  *fields* that are not declared by any spec and just need to round-trip.
  Both patterns coexist on the same struct.

  Field shape (decided 2026-05-09):

  ```rust
  #[non_exhaustive]
  #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
  #[serde(rename_all = "camelCase")]
  pub struct Email {
      pub id: Id,
      // ... typed fields ...

      /// Catch-all for vendor / site / private extension fields not
      /// covered by the typed fields above. Preserves unknown fields
      /// across deserialize/serialize round-trip per workspace policy.
      #[serde(flatten, default, skip_serializing_if = "serde_json::Map::is_empty")]
      pub extra: serde_json::Map<String, serde_json::Value>,
  }
  ```

  Wire format is byte-identical when extras are empty
  (`skip_serializing_if`). Field name is lowercase `extra` (singular) and
  visibility is `pub`, matching the existing `MethodResponseError.extra`
  precedent in `jmap-types`.

  **Caller contract — wire-key collisions.** The `pub` visibility means
  a caller can insert any string key, including one whose name matches
  a typed field on the same struct (e.g. `addr.extra.insert("email", v)`
  on an `EmailAddress`). `#[serde(flatten)]` does NOT deduplicate
  against typed fields: serialize emits the typed field first and then
  every flattened entry verbatim, producing JSON with two entries for
  the same key. RFC 8259 §4 calls duplicate keys "unpredictable"; the
  crate's own `Deserialize` impl rejects such input with `duplicate
  field`. The contract is therefore: **callers must not insert keys
  into `extra` whose name matches a typed field on the same struct, or
  any camelCase-form alias of one.** Workspace policy is to enforce
  this contract at the doc / convention layer, not via a wrapper
  type, because the alternative (an accessor or newtype) would forbid
  zero-cost passthrough of vendor-namespace dicts and the workspace
  precedent in `jmap-types::MethodResponseError.extra` is also a bare
  `pub Map`. Per-type rustdoc need not call this out individually —
  every in-scope type's `extra` field can point to this AGENTS.md
  section. Regression test: see `crate-jmap-mail-types/src/email.rs`
  `extra_collision_with_typed_field_round_trip_fails` (locks in the
  current serde-flatten behavior so a future serde change does not
  silently alter the contract).

  **Public dependency — serde_json ^1 (decided 2026-10-19).** The `pub
  extra: serde_json::Map<String, serde_json::Value>` field, together with
  `jmap-types::Invocation` (whose `arguments` field is a
  `serde_json::Value`) and the
  Sloppy-Value fields above, makes `serde_json` 1.x part of the public
  API of every `jmap-*` crate. A `serde_json` major-version bump would
  therefore force a coordinated major bump across the whole family. The
  workspace accepts this tradeoff deliberately, for consistency with the
  Sloppy-Value pattern and zero-cost passthrough of vendor dicts; do not
  introduce an `Extras` newtype or accessor layer to "insulate" callers
  without explicit user approval.

  **Public dependency — openmls 0.x (decided 2026-10-22).**
  `jmap-chat-mimi-server` (`MimiBackend::Crypto: OpenMlsCrypto`, the
  `OpenMlsCrypto` bounds on `check_key_package_create`,
  `check_room_create` and `KeyMaterialRequirements::fit`) and
  `jmap-chat-mimi-client` (`verify_group_info_response`,
  `group_info_names_hub_sender`, the fields of
  `VerifiedGroupInfoResponse`) expose `openmls` types. Both crates
  `pub use openmls;`, and the server also `pub use openmls_rust_crypto;`
  because its docs name `RustCrypto`. The two crates take a major bump
  whenever they move to a new `openmls` minor version. Do not wrap
  `OpenMlsCrypto` or replace the openmls types with crate-owned ones
  without explicit user approval (bd:JMAP-skk9.11).

  Result-enum forward-compat shape:

  ```rust
  #[non_exhaustive]
  #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
  #[serde(rename_all = "camelCase")]
  pub enum MailboxRole {
      Inbox,
      Sent,
      // ... known RFC 8621 §2.1.1 variants ...

      /// Forward-compat catch-all for vendor / site / future-spec roles.
      /// The wire string is preserved for round-trip.
      #[serde(other)]
      Other(String),
  }
  ```

  Note: `#[serde(other)]` only captures the *variant tag*; the matched
  wire string is the original. The variant identifier `Other` is a
  Rust-side naming choice that the wire format does not see — the
  attribute `#[serde(other)]` is what makes it the catch-all. All
  in-scope result enums remain `#[non_exhaustive]` so a future
  spec-defined variant addition is still a non-breaking change.

  **In scope** (apply both mechanisms):
  - Data object types and their nested wire sub-types (`Email`,
    `EmailAddress`, `EmailHeader`, `Calendar`, `CalendarEvent`,
    `ContactCard`, `Task`, `TaskList`, `Chat`, `Message`, `Space`,
    `FileNode`, `Principal`, etc.).
  - Standard response wrappers (`GetResponse<T>`, `SetResponse<T>`,
    `ChangesResponse`, `QueryResponse`, `QueryChangesResponse`).
  - Method-argument structs in `*-client` crates (e.g.
    `EmailSubmissionSetParams`, `MailboxSetParams`).
  - Wire-format **result** string enums (`MailboxRole`, `DeliveryState`,
    `NodeType`, `EmojiKind`, `ChatKind`, `ParticipantRole`, etc.).

  **Out of scope** (do NOT add extras / `Other` to these):
  - Filter and comparator algebra types — see the dedicated sub-section
    below.
  - Control string enums (`Operator`) — see same. Comparator sort
    property enums are the one exception: they carry `Other(String)`.
  - Internal Rust API types: backend trait result types
    (`SetDefaultResult`, `ParseResult`, `BackendQueryError`,
    `BackendSetError`, `BackendChangesError`).
  - `MockBackend` state structs, `FaultyBackend`, `NoSnippetBackend`,
    `TrackingBackend`, anything under `tests/common/`.
  - Internal parsing helpers, dispatcher types, MIME tree types.
  - `jmap-types::PatchObject` — already a `Map<String, Value>`;
    redundant.
  - Property selector enums (server-side; not on the wire).
  - Newtypes wrapping a single value (`Id`, `UTCDate`, `Date`, `State`,
    `Keyword`).

  **Test discipline**: every in-scope type carries at least one
  round-trip preservation test. For structs, the test asserts an unknown
  field survives serialize. For result enums, the test asserts an
  unknown wire string deserialises into `Other(s)` and round-trips
  back to the same wire string. Tests use independent oracles per
  workspace test-integrity rules — never the code under test.

  **New types**: any new public `Deserialize` struct or result string
  enum added to an in-scope crate MUST include the appropriate
  mechanism from day one. The propagation epic is `JMAP-lbdy`; per-crate
  children `.1`–`.9` carry the canonical-template sweep.

  **Filter algebra and control enums are explicitly EXCLUDED**
  (decided 2026-05-10). Filter and comparator algebra types (`Filter<T>`,
  `FilterOperator<T>`, per-crate `FilterCondition` types,
  `EmailComparator`, `CalendarEventComparator`, etc.) and control string
  enums (`Operator`) MUST NOT receive `extra` fields or `Other(String)`
  variants (comparator sort properties excepted, below). Three reasons:

  1. **Silent-drop is a server-side query-correctness bug.** Unlike
     data-object extras, which round-trip mechanically through the
     client, an unknown filter clause like `{"acmeCorpPriority": "high"}`
     means nothing unless the server understands and indexes it. A
     query that silently drops a clause returns the wrong result set
     with no compile-time or runtime signal. Extras on filter
     conditions would let clients compile filters the server cannot
     honor.

  2. **`Filter<T>` is `#[serde(untagged)]` over a fixed variant set.**
     Adding `extra` to the fields of `EmailFilterCondition` would not
     let a vendor add a new variant shape (e.g. a new operator-shaped
     node). New variant shapes would have to come from extending the
     `Operator` enum, which is itself a control enum and falls under
     reason 3.

  3. **Control enums must dispatch on known variants.** `Operator`
     (`AND`/`OR`/`NOT`) is not a display value — backends implement
     matching logic per variant. `Other(String)` is meaningless here:
     a backend cannot honor `XAND`. The `#[non_exhaustive]` derives
     already give spec-level forward-compat for future RFC-defined
     operators; vendor-level forward-compat for control enums is
     incoherent.

  **Exception: comparator sort properties** (decided 2026-10-21,
  bd:JMAP-wf92.11, from bd:JMAP-ops7.15 option A). Every typed
  comparator's `property` is a typed enum with an `Other(String)` catch-all via
  `impl_string_enum!`, the `jmap-mail-types` `ComparatorProperty`
  shape: never a plain `String`, never a closed enum. `Other` exists
  only so a client round-trips a name it does not know; a server
  answers it with `unsupportedSort` (RFC 8620 §5.5) and never sorts by
  it. Server handlers that pre-check `sort` must reject `Other`
  explicitly, since it no longer fails the typed decode. Comparators
  still typed `serde_json::Value` are outside this rule: Principal
  (RFC 9670 §2.4 names no sort property) (bd:JMAP-wf92.25). Calendar,
  ParticipantIdentity and TaskList have no `QueryObject` impl, since
  their specs define no `/query` (bd:JMAP-w9ox.1).
  Client `sort` arguments take `Option<&[O::Comparator]>`, the
  `email_query` shape, for every type.

  Vendors who need filterable extras have two paths:

  - **IETF-track** — use `draft-ietf-jmap-metadata` (currently
    draft-05, capability URI `urn:ietf:params:jmap:metadata`). It
    adds namespace-keyed `metadata` / `privateMetadata` properties to
    each listed data type, with schema discovery via the
    capability's `dataTypes` (`namespaces` /
    `supportsVendorNamespaces` / `supportsPrivate` / `maxDepth`,
    §1.2.1) and `metadataExists` / `metadataTextContains` /
    `metadataTextEquals` conditions on the type's own `/query`
    filter (§3.6 — coarse but standardised). Workspace
    implementation tracker: `JMAP-ua37`.

  - **Pre-IETF escape** — vendors who need typed filter construction
    against custom server fields RIGHT NOW (before the metadata draft
    stabilises) can fork the per-crate `FilterCondition` type or use
    `serde_json::Value` for the filter tree. The hybrid sloppy-value
    pattern documented in `crate-jmap-calendars-types/PLAN.md` is the
    model.

  Neither path uses the workspace extras pattern. The exclusion holds.

  Per-crate rustdoc on each in-scope filter / comparator / control-enum
  type carries the same exclusion + dual-future-hook notice. The
  propagation epic that drove that rustdoc sweep is `JMAP-9wh7`
  (closed).

  **Externally-owned-schema classifier strings are also EXCLUDED**
  (decided 2026-05-12). Classifier-attribute strings on data-object
  sub-types in type crates that mirror an externally-owned schema
  (RFC 9553 JSContact, RFC 8984 JSCalendar) MUST NOT receive the
  typed-enum-with-`Other(String)` catch-all pattern.

  Examples in scope of this exclusion: `NameComponent.kind`,
  `Title.kind`, `Calendar.kind`, `Anniversary.kind`,
  `PersonalInfo.kind` in `jmap-jscontact-types`; `Participant.kind`,
  `RecurrenceRule.frequency`, `Alert.action`, `Location.relativeTo`
  in `jmap-jscalendar-types`.

  Rationale: RFC 9553 and RFC 8984 enumerate classifier values as if
  authoritative, but operational reality is that real-world
  implementers (Outlook, Google, Apple, vCard exporters, localized
  clients, third-party CalDAV servers, etc.) routinely send values
  outside the spec enumeration. Typing these into
  `enum { Variant1, ..., Other(String) }` creates a fiction where
  the catch-all does most of the real work and the named variants do
  effectively no programmatic dispatch. The maintenance cost
  (variant additions on every spec revision, `#[non_exhaustive]`
  surface, propagation through consumers) is paid for no programmatic
  benefit.

  Leave these fields as `Option<String>` or `String`. Consumers that
  care about specific values match string literals.

  This exclusion is narrow. It does NOT apply to:
  - JMAP-native result enums (`MailboxRole`, `DeliveryState`,
    `NodeType`, `EmojiKind`, `ChatKind`, `ParticipantRole`, etc.) —
    those stay in scope of the typed-enum-with-`Other(String)`
    mechanism. Consumers DO dispatch reliably on them.
  - Field shapes that are whole nested objects (whose value shape is
    owned by an external spec) — those follow the Sloppy-Value
    pattern documented earlier in this section.
  - Wire-protocol control values defined by RFC 8620 itself
    (`Operator`, `ComparatorProperty`) — those are governed by the
    Filter-algebra exclusion above.

  Cross-references:
  - `JMAP-sc1b.77` — the original jscalendar-types conversion that
    this exclusion makes wrong in retrospect (revert tracked at
    `JMAP-sc1b.111`).
  - `JMAP-sc1b.108` — the parallel jscontact-types propagation that
    triggered this policy discussion.
- **Wire-format maps are `BTreeMap`, never `HashMap`** (decided
  2026-10-19, bd:JMAP-pdux; supersedes bd:JMAP-o7v4, covers
  bd:JMAP-glx8.20). Every public field, constructor argument or
  method parameter that serializes as a JSON object keyed by data
  (`mailboxIds`, `keywords`, `localizations`, `recurrenceOverrides`,
  `createdIds`, `/set` `create`/`update`/`created`/`notUpdated`/...,
  `StateChange.changed`, etc.) uses `std::collections::BTreeMap`.
  serde_json writes a `HashMap` in its randomized iteration order,
  so any map with two or more entries produced different bytes on
  each run. RFC 8259 §4 gives object member order no meaning, but
  content hashes, E-Tags, golden-file tests and HTTP diff tooling
  all compare bytes. `BTreeMap` gives sorted, deterministic output
  with no new dependency, which matches what `serde_json::Map`
  already does without `preserve_order`. `indexmap` was rejected as
  a new dependency.

  Rules:
  - Map key newtypes (`Id`, `State`, `Keyword`, `LocalDateTime`)
    derive `PartialOrd, Ord`. Their derived order equals the inner
    `str` order, so `Borrow<str>` lookups stay correct.
  - Server/backend result types that feed a wire map (e.g.
    `MdnSendResult`, `CalendarEventParseResult`) use `BTreeMap` too.
  - Internal state that never reaches the wire (dispatch tables,
    in-memory stores, lookup indexes) may stay `HashMap`.
  - Each type crate has a test that inserts two or more keys out of
    order and compares `serde_json::to_string` output against a
    hand-written sorted JSON literal.

- **Set-as-map idiom on the wire stays as `BTreeMap<String, bool>`**
  (decided 2026-05-17, bd:JMAP-sgrr.18). Several IETF JMAP-family
  specs use the set-as-map idiom — a JSON object whose keys carry
  the meaning and whose values are always the literal `true` — for
  fields that semantically represent a set of strings. Examples:
  RFC 9553 §1.5.1 `contexts` on most JSContact sub-objects;
  RFC 9553 `Phone.features`; RFC 9553 `Relation.relation`; the
  analogous shapes in RFC 8984 JSCalendar; the keyword / member /
  addressBookIds maps on JMAP Contacts; etc.

  Workspace type crates model these fields as
  `Option<BTreeMap<String, bool>>` (or `BTreeMap<String, bool>` when
  mandatory), NOT as `BTreeSet<String>` with a serde adapter. The
  spec wire form permits the construction. Callers building a fresh
  value MUST set every value to `true` (per RFC 9553 §1.5.1 et al.);
  deserialize does not reject inputs that include `false` values,
  but downstream code that iterates the map should match on the key
  alone and treat the value as a redundant assertion.

  Why not `BTreeSet<String>` with a `{key: true}` serde adapter:

  1. **Cross-crate breaking change is large.** The idiom appears on
     16+ fields in `jmap-jscontact-types` alone, plus an unknown
     count across `jmap-jscalendar-types`, `jmap-contacts-types`,
     `jmap-calendars-types`, `jmap-mail-types`, `jmap-chat-types`,
     etc. A workspace-wide migration would be a coordinated
     breaking release across ~30 crates for a defensive-typing
     improvement.

  2. **The wire shape is the source of truth.** The kit's posture
     (types model the wire shape; semantic validity is the
     consumer's job) is consistent across other shape decisions
     (Sloppy-Value pattern, mandatory-as-Option for partial
     responses, externally-owned classifier-string exclusion).
     Tightening this one field shape would be the outlier.

  3. **The defensive cost of the current shape is low.** Iterating
     `BTreeMap<&String, &bool>` and matching on the key is no harder
     than iterating `BTreeSet<&String>`. Code that asserts
     `value == true` before treating the key as set-membership is a
     three-character match-arm.

  Future work: if a downstream consumer accumulates enough evidence
  that `false`-valued wire inputs cause real bugs, the right
  follow-up is a custom serde adapter at the kit level
  (`jmap-types`) that maps `BTreeMap<String, bool>` → `BTreeSet<String>`
  on deserialize-and-back. That would be a separate workspace epic
  driven by `jmap-mail-types` as the canonical extension-types
  template; do not start a piecemeal per-crate migration.

  Per-crate rustdoc / Gotchas need not call this out individually —
  every type crate that ships set-as-map fields can point to this
  AGENTS.md section.
- **Public-API construction: deserialize-from-JSON is the canonical
  path** (decided 2026-05-17, bd:JMAP-sgrr.27). Every public wire-
  format struct in the workspace is `#[non_exhaustive]` per workspace
  policy, which makes struct-literal construction (`Name { ... }`)
  a compile error from outside the defining crate. The kit
  deliberately does NOT compensate by adding `fn new(...) -> Self`
  constructors on every type, and the omission is intentional, not a
  gap.

  External consumers construct wire-format values by deserializing
  JSON: `serde_json::from_value::<Name>(json!({ "full": "..." }))`.
  This is the spec-aligned path because:

  1. **The spec is the construction oracle.** RFC examples ship as
     JSON. Tests in this workspace deserialize hand-written JSON
     fixtures from the RFC. A constructor would be the kit's
     interpretation of the spec, layered on top of the spec; the
     JSON path goes straight to the spec.

  2. **Constructors and partial-response `Option` fields don't
     compose.** Several mandatory-on-wire fields are modelled as
     `Option<...>` (e.g. `Calendar.kind`, `Calendar.uri` — see
     `crate-jmap-jscontact-types/src/lib.rs` "Design: optional
     fields and `Option<...>`"). A `Calendar::new(...)` constructor
     would either accept those fields (making the call site
     verbose) or default them to `None` (defeating the
     type-safety motive for having a constructor). The
     deserialize path side-steps this because the JSON itself
     carries the populated/omitted distinction.

  3. **`#[non_exhaustive]` is forward-compat infrastructure.** It
     exists so the kit can add fields without a breaking release.
     A constructor crystallises the field set at the time of
     authorship and either freezes the API (the kit can't add
     mandatory fields without a major release) or omits new
     fields (the constructor produces partial values silently). The
     deserialize path adapts automatically because consumers
     pin the kit version and serde handles new optional fields
     transparently.

  Per-crate `Default` impls MAY be added where the type has no
  mandatory fields and the all-`None`/empty value is meaningful
  (e.g. `Address::default()` for an empty address before
  population). They are not required by this policy.

  `#[doc(hidden)]` test-only constructors (e.g. `Email::new(...)`
  in `jmap-mail-types`) are an internal-API allowance and are NOT
  subject to this policy. They exist to support unit tests in the
  same crate; they do not surface as public construction API.

  Per-crate rustdoc need not call this out individually — every
  type crate can point to this AGENTS.md section.
- **TLS stack**: this workspace uses **rustls**, NOT native-tls / openssl.
  Both `reqwest` and `tokio-tungstenite` MUST be declared with
  `default-features = false` and only `rustls-tls-*` features enabled.
  Rationale: openssl pulls in C code and a recurring stream of CVEs
  (e.g. CVE-2026-42327, CVE-2026-44662 on rust-openssl 0.10.78). rustls is
  pure Rust on top of the RustCrypto stack, has a smaller attack surface,
  and aligns with this project's RustCrypto-first stance. Do not add
  `native-tls`, `default-tls`, or any feature that would re-introduce
  openssl as a transitive dependency. To verify, run
  `cargo tree -i openssl --workspace` — it MUST report
  "did not match any packages".

## Caller identity (foundation seam)

Locks in the workspace-wide answer to "how does a JMAP method know who
the caller is". Established by bd:JMAP-ga0q; the foundation method
landed in bd:JMAP-ga0q.1.

- **The seam**:
  `JmapAccounts::principal_id(caller: &Self::CallerCtx) -> Option<&jmap_types::Id>`
  is the ONLY way the JMAP layer asks "who is the caller". No
  alternate path exists, no `caller_identity_blob()` escape hatch,
  no generic claims map. The return type is `Option<&Id>` — typed,
  borrowing the id from the caller context the HTTP/auth middleware
  populated.
- **Backends are canonical for permission enforcement.** Handlers do
  NO permission checking. Defense-in-depth handler-side pre-checks
  are allowed but the backend MUST re-verify atomically with the
  mutation. A handler that "trusts" a handler-side check and skips
  the backend re-check is a bug. Do not add backend opt-in flags that
  choose between handler and backend enforcement of an invariant; the
  backend always enforces it (bd:JMAP-h47t.29 removed
  `TasksBackend::enforce_is_draft_atomically`).
- **Identity is a foundation concept, not an extension feature.**
  Decide once in `jmap-server`; every extension inherits. Future
  extensions that need richer caller info (groups, claims, roles,
  device class) add those to their OWN backend trait, NOT to
  `JmapBackend`. Foundation provides the id; extensions own the
  meaning.
- **Federation does NOT bypass this seam.** The federation handler
  maps peer-signed identity to a local principal once, before
  invoking the JMAP method. JMAP method code sees a normal
  `principal_id()` return value. No second identity path exists.
- **`None` is deliberate, not an error.** A backend that returns
  `None` from `principal_id` is signalling "this deployment does
  not honor identity-dependent JMAP semantics". Such a backend
  CANNOT correctly implement calendar ACLs, sharing/myRights,
  per-user `$seen` on shared mailboxes, or per-user metadata
  `privateMetadata` filtering. Test fixtures and single-user dev servers use
  the default `None`-returning impl and are fine; multi-user
  production deployments MUST override.
- **Reference backends share one caller type.** Every in-repo
  `MemoryBackend` is `MemoryBackend<C = Id>` over
  `jmap_server::MemoryCaller` (impls for `Id` and `()`), and its
  `principal_id` returns `MemoryCaller::principal`, so one
  `Dispatcher<C>` hosts every family (bd:JMAP-cuim). A new memory backend
  follows the same shape: `new()` on the `Id` default, `Default` for any
  `C`, and a `()` caller acting as the account owner. Do not add a
  crate-local caller trait or a `String` caller.
- **Chat gates do not depend on identity.** Chat permission and
  role-hierarchy gates resolve against the owner's Space member
  entry, whose id is the accountId (draft-atwood-jmap-chat-00
  §Terminology), and apply whether or not `principal_id` returns
  `Some` (bd:JMAP-yt1w.33).

The first consumer was bd:JMAP-g7wu.2.4 (chat Space/set permission
enforcement); since bd:JMAP-yt1w.33 those gates no longer consult
`principal_id`. Future consumers: jmap-mail-server (RFC 8621 `$seen`
on shared mailboxes), jmap-calendars-server (calendar ACLs),
jmap-sharing-server (RFC 9670 myRights), jmap-metadata-server
(per-user privateMetadata filtering).

## Default bodies on spec-semantic backend methods

A backend trait method that carries a spec-mandated semantic gets
NO default implementation when a no-op default would put wrong data
on the wire (bd:JMAP-ic0j.26). Examples: `CalendarsBackend::get_availability`
(an empty default says "always free") and `parse_calendar_event_blobs`
(a default says every blob is malformed). A backend that does not
support the method writes an explicit override saying so.

A default is acceptable when its result is merely absent data
(`compute_utc_times` returning `(None, None)`), when it ignores
optional extras while the base operation still works
(`get_calendar_events`), or when the spec lets the server ignore the
request (`onSuccessSetIsDefault`). Its rustdoc MUST say that backends
override it for real semantics. Permission and policy hooks are a
separate category and stay fail-open (bd:JMAP-bghk).

## Conditional Foo/set (draft-ietf-jmap-conditional-02)

Design: `docs/design/conditional.md`; decisions 1, 2, 7, 8, 16, 17 in
`docs/design/DECISIONS.md`.

- **The dispatcher evaluates.** `jmap-server` reads `ifUnchangedBy` through
  the type's registered `Foo/get` (its guard applies), checks rules 1-5 and
  §9.1, and runs the handler inside the backend's scope; under `atomic` a
  handler SetError or a commit rejection rolls back and answers
  `atomicFailure`. Handlers contain no precondition or rollback code.
- **Opt-in per crate (decisions 1, 17).** Each server crate has
  `register_<x>_conditional(dispatcher, backend)`, called after
  `register_<x>_handlers` (or `_with_history`): it attaches `SetSupport` to
  every registered `/set` of the crate and skips the rest; it never
  re-registers a handler. `register_push_subscription_conditional` covers
  `PushSubscription/set`. A server advertises
  `urn:ietf:params:jmap:conditional` only when
  `Dispatcher::conditional_ready()` is true.
- **Every deployment (decision 2).** Without the URI in `using`, a
  non-default `atomic` or `ifUnchangedBy` is `invalidArguments`, opted in
  or not; the defaults are stripped before the handler runs.
- **Backend hook.** `ConditionalBackend::begin_set` is required (no default:
  a no-op scope would answer success for a write §3.2 requires to fail; see
  the section above); `serialized_writes_scope` serves backends that already
  serialize writes. `hidden_properties` is a fail-open permission hook.
  Under `atomic` the scope defers irreversible effects (pushes, federation,
  iTIP) to commit or refuses with `cannotApplyAtomically`.
- **Memory backends** keep their store on `jmap_server::ScopedState`: async
  methods take `lock().await` (gated), sync setup helpers
  `lock_unscoped()`; side-effect queues live in the store so rollback drops
  them. A cross-object check (unique names, caps, cycles) that a swap or
  replace may pass through is skipped while `ScopedState::deferring()` (or
  the handler's `CallContext::atomic`) and re-checked on the final state in
  the scope's `validate`. Defer only checks whose outcome the final state
  can change; a test must show the deferral matters.
- **Unreadable properties.** A `/get` that blanks or drops a property per
  caller marks it with `HandlerOutput::with_unreadable`, so a precondition
  on it is `forbidden` whatever its value (§9.1).
- **Client.** `jmap-base-client` `SetCall` + `JmapClient::set_call` +
  `ConditionalError` for any `Foo/set`; every typed `*_set` fn takes a last
  `options: Option<SetOptions>` (conditional + `restore`; decision 36). New
  per-set options go in `SetOptions`, not new parameters.


## Object history (draft-ietf-jmap-object-history-03)

Design: `docs/design/object-history.md` (follows the -04 editor's copy where
it differs, §2a); decisions 1, 5, 14, 18, 22-25 in `docs/design/DECISIONS.md`.
`jmap-mail-server` is the canonical opt-in (`src/history.rs`,
`src/memory/history.rs`); sibling crates copy it.

- **Separate trait, opt-in registration (decision 1).** A backend offers
  history by implementing `jmap_server::ObjectHistoryBackend` (five required
  hooks, no defaults). Each server crate adds `handle_<x>_<verb>_with_history`
  wrappers and `register_<x>_handlers_with_history(dispatcher, backend)`, which
  calls `register_<x>_handlers` and then re-registers the history types'
  `/get`, `/set`, `/query`, `/queryChanges` through
  `Dispatcher::register_history_aware`. Plain handlers, their signatures and
  their bytes do not change. Call `register_<x>_conditional` after it.
- **Wrap, do not move.** The wrappers are `jmap_server::history_get`,
  `history_query`, `history_query_changes` and `history_set` around the
  type's own plain handler, passed as a closure. `history_set` runs the
  restore stage before the plain `/set` and fixes `oldState`; give it the
  type's `RestoreHooks` (`ParentRestoreHooks("parentId")` for trees).
- **Types.** `impl jmap_object_history_types::HistoryObject` in the `-types`
  crate exactly for the types `is_history_type` accepts, with a test that
  checks the impls against the registry.
- **Every deployment (decision 18).** Without the URI in `using`, history
  arguments asking for history are `invalidArguments` in the dispatcher; the
  defaults are removed.
- **Memory backends** keep a `jmap_object_history_server::VersionLog` in the
  `ScopedState` store (so conditional rollback covers it), record every
  update and destroy of a supported type, add a `restored` list to their
  change-log entries and classify those ids with `fold_restore`, encode the
  window in destroyed query states (decision 25), and expose
  `with_object_history(capability, retention)` plus the test knobs
  `set_history_clock_for_test`, `discard_version_for_test`,
  `purge_object_history`, `set_rights_changed_at_for_test`. Advertise a type
  only while `Dispatcher::object_history_gaps` is empty for it.

## Public API constraints

Generation-time rules for every `pub` item (bd:JMAP-698j.2). They exist
to stop API debt from piling up between breaking-change sweeps.

1. **Closed vocabularies are enums.** A field, argument or return value
   whose values the spec closes MUST NOT be `String`/`&str` in a `pub`
   type or signature. Declare it with `jmap_types::impl_string_enum!`
   (`crate-jmap-types/src/string_enum.rs`), which keeps unknown wire
   values round-tripping.
2. **No in-band sentinels.** Do not encode "absent", "unknown" or "not
   yet assigned" as a magic value of the normal type (`"placeholder"`,
   `""`, `0`, `-1`). Use `Option`, an enum variant or a distinct type.
   One recorded exception (decision 72): `jmap_types::SetResponse::new_state`
   is `""` when a server omits `newState`, to tolerate Stalwart without an
   API break. Do not change it to `Option` without a new decision, and do
   not copy the pattern elsewhere.
3. **Params structs past four arguments.** A `pub fn` or trait method
   that needs more than about four non-`self` arguments takes a params
   struct instead, `#[non_exhaustive]` when it may gain fields.
4. **No wrong-data trait defaults.** A trait default MUST NOT put wrong
   data on the wire; see "Default bodies on spec-semantic backend
   methods" above.
5. **Growable types are `#[non_exhaustive]`.** Every `pub` enum or struct
   that a spec revision or later feature may extend is
   `#[non_exhaustive]`. The exception is builder-style `*Input`/`*Patch`
   structs that callers build with struct literals.
6. **One public path per item.** Each `pub` item is reachable from
   exactly one public path. Do not re-export it under a second module
   path or a second name. Re-exports of public dependencies at the crate
   root (as documented in the Crate Map) are that item's single path in
   this crate.

## Public API snapshots

`public-api/<crate>.txt` holds the public surface of every publishable
crate, as printed by `cargo public-api --all-features -ss`
(bd:JMAP-698j.1). The CI `public-api` job regenerates them and fails on
any difference, so every public-surface change shows up in the review
diff.

To bless an intended change, install the pinned tool once
(`cargo install --locked cargo-public-api@0.52.0`), run
`scripts/public-api.sh`, and commit the changed snapshot files with the
code change. The script pins the nightly toolchain; rustup installs it on
first use. A snapshot diff that removes or changes a line is a breaking
change and needs a **BREAKING** CHANGELOG entry.

## End of each feature wave: toy-consumer check

At the end of every feature wave (a batch of decisions), not only at a
freeze, build throwaway consumer crates against the wave's crates using
only their public API (decision 51, bd:JMAP-698j.3). They catch what the
crates' own tests cannot: a missing re-export, an item a consumer needs
that is private or `#[doc(hidden)]`, a `#[non_exhaustive]` type with no
constructor, a feature found only by reading source, a wrong doc.

1. Write or update probes under `docs/toy-consumers/<name>/` (a
   `Cargo.toml` naming workspace crates as
   `path = "@WORKSPACE@/crate-jmap-<x>"`, and `src/main.rs`). Probes are
   not workspace members (`exclude` in the root `Cargo.toml`). Use no
   `#[doc(hidden)]` item, no `test-helpers` feature, no `*_for_test`
   function. A probe asserts what it exercises and runs offline
   (loopback servers are fine). Cover what the wave changed (see
   CHANGELOG `[Unreleased]`): a backend wrapper, a multi-extension
   server, a client app, any new support crate.
2. Run `scripts/toy-consumers.sh -o <dir outside the repo> [probe...]`.
   It scaffolds each probe with `cargo new`, copies its source in, seeds
   `Cargo.lock` from the workspace, and runs `cargo build`, `cargo run`
   and `cargo clippy -D warnings`.
3. Write the findings to `docs/audits/<date>-toy-consumers/README.md`, one
   row per finding (crate, item, what was needed, the workaround, the
   suggested fix, severity). Fix the trivially safe ones (a missing
   re-export, a wrong doc) in their own commits; file the API-design ones
   as beads. Keep the probes building: a probe that works around a
   finding says so in a comment, so the fix can remove the workaround.

## Backend caps and limits

Extension backend traits that expose implementation-defined caps
(per-Space content limits, per-account message size limits, etc.)
follow a workspace pattern that preserves per-account flexibility
without committing to spec-mandated values or to a client-visible
session-capability surface.

- **Shape**: `fn limits(&self, caller: &Self::CallerCtx, account_id: &Id) -> XxxLimits` —
  a sync default method on the extension's backend trait returning a
  struct of all related caps as a group. Each extension defines its
  own `XxxLimits` struct (e.g. `ChatLimits`, future `CalendarsLimits`).

- **Struct**: `#[non_exhaustive]` with a `Default` impl carrying
  conservative reference-impl-grade values. Production backends
  override the whole method, not individual fields.

- **Args are plumbed even when the default ignores them**. The default
  impl on the trait silently drops `caller` and `account_id`, but the
  signature accepts them so production backends can vary caps
  per-account (Free vs Pro tier, multi-tenant SaaS, etc.) without
  forcing a future API break.

- **No spec contract on values**. Workspace policy is that caps are
  NOT spec-mandated. New extensions SHOULD NOT add cap-advertising
  fields to their JMAP capability objects. The chat draft was revised
  on 2026-05-11 (jmap-chat-spec commit `80d5e11`, bead bd:JMAP-kt5k) to
  drop five aggregate-count cap-advertising fields from
  `urn:ietf:params:jmap:chat` (`maxGroupMembers`, `maxSpaceMembers`,
  `maxRolesPerSpace`, `maxChannelsPerSpace`, `maxCategoriesPerSpace`).
  Per-aggregate enforcement is now via standard `overQuota` SetError
  (RFC 8620 §5.3). The three per-message size/count caps that have
  RFC 8621 (`urn:ietf:params:jmap:mail`) analogs (`maxBodyBytes`,
  `maxAttachmentBytes`, `maxAttachmentsPerMessage`) were kept on the
  capability for consistency with that RFC. Workspace catch-up to the
  spec edit is tracked by bd:JMAP-v3ff.

- **Client visibility, when desired**: JMAP Quota
  (`urn:ietf:params:jmap:quotas`) is the cross-protocol mechanism for
  exposing dynamic caps + usage to clients. The workspace does not
  implement Quotas yet; when it does, backends with caps SHOULD
  surface them via Quota records rather than via per-capability
  fields.

- **Enforcement**: backend is canonical, per the "Caller identity
  (foundation seam)" rule above. Handlers MAY do defense-in-depth
  pre-checks before calling the backend, but the backend MUST
  re-verify atomically with the mutation.

- **Atomicity**: if a multi-entry add op (e.g. `addRoles` with 5
  entries) would exceed a cap, reject the entire entry, not the
  over-quota subset. Matches RFC 8620 `/set` atomicity at the target
  level.

**Precedent**: `ChatSettings::limits(&self, caller, account_id) -> ChatLimits`
(bd:JMAP-g7wu.2.4.8).

**Older pattern, NOT retroactively reshaped**: `jmap-mail-server`
predates this convention and exposes individual
`max_<thing>(caller, account_id)` methods (e.g. `max_body_value_bytes`,
`max_delayed_send_seconds`, `max_sieve_script_bytes`,
`max_collapse_threads_emails`). Mail-server's shape is not wrong; it
just predates the struct pattern. A deliberate consolidation bead is
required if/when mail-server is to migrate to the struct shape — do
not propagate the per-method shape to new extensions on the assumption
that mail-server is canonical for this specifically.

## Security testing

Two complementary tripwire patterns guard against credential-grade
secret literals appearing in places they shouldn't:

1. **Per-type `Debug` redaction canary** — a unit test that constructs
   the type with a canary literal under the test's control and asserts
   the canary does not appear in `format!("{value:?}")` output.
   Precedent: bd:JMAP-sc1b.79 (`BearerAuth`, `BasicAuth` in
   `crate-jmap-base-client`), bd:JMAP-sc1b.99 / .104 (`Session`,
   `AccountInfo`). Required when any new type wraps a credential
   string, a session token, a verification code, an invite code, or
   any other secret the workspace owns. Lives in the same module as
   the type.

2. **Log-capture canary** — an integration test that installs a
   thread-local buffering `tracing` subscriber, exercises the same
   code paths that a future contributor adding `tracing::*`
   instrumentation might write (e.g. `tracing::info!(auth = ?auth,
   ...)`, `tracing::debug!("{auth:?}")`), and asserts the captured
   buffer contains no canary literal. Tracks bd:JMAP-sc1b.102.
   Reference harness: `crate-jmap-base-client/tests/common/log_capture.rs`.
   Reference canaries: `crate-jmap-base-client/tests/log_redaction.rs`.
   Required when any new module emits `tracing::*` events with an
   argument that interpolates a secret-bearing type via `?` or `%`
   syntax — the test should pattern-match the existing reference test
   and supply a canary literal of the new type.

The two patterns are complementary, not interchangeable. Pattern 1
catches a future refactor that adds `#[derive(Debug)]` to a type that
should have a manual redacting impl. Pattern 2 catches a future
`tracing::*` call that interpolates a Display value (which Pattern 1
does not cover) or that bypasses the type's Debug impl via a custom
formatter.

Both patterns are for credential-grade secrets only. PII-bearing types
that hold no credential (names, email and postal addresses, message
bodies, locations, and the like) keep derived `Debug`; each type crate
that has them documents the leak in a `# Logging safety` section of its
crate docs, naming the types and giving a BAD/GOOD logging example
(decision 53, bd:JMAP-5rmi; model:
`crate-jmap-contacts-types/src/lib.rs`). A new PII-bearing type joins
its crate's list; a new type crate with such types adds the section.

When adding a new type or a new logging call site that crosses these
boundaries, file a follow-up bead if the canary test cannot land in
the same commit. Do not ship the type or the logging call without the
matching canary.

## README convention

Every crate README in this workspace has the same six-section shape. The
shape is content-defined, not just heading-defined: the section names
should be the literal text below, and the content should match the
purpose described.

```markdown
# crate-name

One-paragraph elevator pitch — what this crate contains, in plain
sentences. No badges, no logo, no buzzwords.

## What it is

Concrete description of the crate's contents. What types, traits,
functions, and modules live here. RFC / draft citations next to the
items they implement. Tables are fine when they map "thing → spec
section".

## What it's for

The use case. Who depends on this crate and why. The crate's role in
the workspace dependency graph (one or two sibling crates named, not
the full graph).

## How to use

A minimal runnable example. `Cargo.toml` snippet if non-obvious. The
shortest end-to-end "hello world" against the crate's primary API.
For server crates: the minimum to wire a backend + dispatch a method.
For type crates: parsing and serializing a representative wire value.

## How it works

A sketch of the internal model — key types, key traits, dispatch /
parse / handler flow as relevant. Not a `cargo doc` replacement; just
enough that a reader knows where to look. Include design constraints
that affect public-API choices ("sealed trait set", "`#[non_exhaustive]`
on every public struct", "no async", etc.).

## Gotchas

Known sharp edges. Feature gates with non-obvious activation rules.
MSRV quirks. Behavior that surprises a casual reader. Current
limitations the consumer needs to plan around (no automatic SSE
reconnect, no field validation on `Id`, etc.). Be specific — a vague
"there are caveats" line is worse than no section.

## References

Links/citations to the normative spec and any auxiliary specs.
Plain markdown links, no inline summaries. Include section anchors
where the crate implements a specific sub-protocol.

- [RFC 8620] — JMAP Core
- [RFC 8621] — JMAP for Mail

[RFC 8620]: https://www.rfc-editor.org/rfc/rfc8620
[RFC 8621]: https://www.rfc-editor.org/rfc/rfc8621
```

**Authorship and license go in `Cargo.toml`, NEVER in the README.**
The workspace declares `authors`, `license`, and `repository` at the
`[workspace.package]` block and every crate inherits via
`authors.workspace = true` etc. A README with a `## License`, `##
Authors`, `## Authorship`, or "Licensed under …" footer is a bug —
delete the section, do not duplicate the metadata.

Section names are not optional. A crate-specific extra section (e.g.
"Extension trait pattern", "Filter extensibility") MAY appear, but it
goes **between** the six required sections in a position that makes
narrative sense — not in place of one of them. If a crate has nothing
useful to say in a section, write one honest sentence ("This crate has
no known gotchas at the current draft revision.") rather than skipping
the heading.

The convention sweep that brought all 32 crates onto this shape is
tracked under `JMAP-76wm`.

## Key Rules

- **`cargo test --workspace`** must pass before any commit.
- **No async** in `*-types` crates — no tokio, no futures.
- **`crate-jmapchat-*`** directories in `../` are reference/inspiration only.
- **Test oracles** must be independent of the code under test (RFC example JSON, OpenSSL output).
- **Do NOT add LICENSE files** — the workspace TOML `license = "MIT OR Apache-2.0"`
  declaration is the entire license-metadata story. See the Conventions list above.

## Non-Interactive Shell Commands

Shell commands like `cp`, `mv`, and `rm` may be aliased to include `-i` on this system.
Always use explicit non-interactive flags:

```bash
cp -f source dest       mv -f source dest       rm -f file
rm -rf directory        cp -rf source dest
```

Other commands that may prompt: `scp`/`ssh` — use `-o BatchMode=yes`; `apt-get` — use `-y`.

## Interop posture (decision 68)

Be strict in what you send, lenient in what you receive, log deviations,
and upstream fixes. Everything crate-jmap emits follows the RFCs and drafts
exactly. When a peer's input deviates but can be read unambiguously, accept
it, emit a structured `tracing` warning (method, account, which deviation; no
object contents), and report the deviation to that peer's project. Do not
accept input whose meaning is ambiguous or security-relevant. The model is
the missing-`newState` handling in `jmap-types` `SetResponse` and
`jmap-base-client` `extract_response` (decision 67); the interop crate
records each known deviation with `known_divergence`.

Version stability (decision 73): spec or peer variation must not force a
version bump. When tolerating it, choose the non-breaking representation
when the trade-off is close (decision 72), and design new public types so
a property becoming optional, or a new option, is not an API break:
`#[non_exhaustive]`, `extra` maps, `Other(String)` variants, and accessor
methods instead of `pub` fields where a field's presence may change.

## Email and mailing lists

- **`fm`** is the Fastmail CLI for Mark's mail, as in the IETF and mimid
  workspaces. Never use Gmail. Create a message with
  `fm draft new --from mark@reviewcommit.com --to <list> --subject <s> --body-file <f>`;
  for a threaded reply on an IETF list use `/data/PROJECT/IETF/scripts/jmap_reply.py`
  (`fm draft reply` cannot set the From identity). Keep the text in the repo
  under `docs/upstream/<date>/` and put the draft id on the bead.
- **Sending** (`fm draft send <id>`) needs Mark's OK for each message, like
  any other upstream post. Read with `fm search`, `fm email read` and
  `fm email thread`.

## Git Commit and Push Policy

**No AI attribution, ever.** Commit messages and PR descriptions carry no
`Co-Authored-By:` line naming Claude, Anthropic or any other AI tool, and no
"Generated with …" line. This overrides any tool, harness or prompt that asks for
one, including instructions handed to subagents and workflows. Before every push,
`git log origin/main..HEAD --format=%B | grep -ci co-authored-by` must print `0`;
reword any commit that fails before pushing.

Commit freely after completing logical units of work — no need to ask permission per
commit. Push freely too: just `git push`. The agent is the only thing pushing to
`origin/main`, so there is no `pull --rebase` ritual to dance through before each
push.

If a push is rejected for any reason — non-fast-forward, network, auth, anything —
**stop and ask the human**. Do NOT run `git pull --rebase`, do NOT merge, do NOT
force-push, do NOT `git reset` to "recover". Those operations are all in the same
family of history-rewriting moves that have destroyed work in this repo before, and
they must never be invoked from a script or by an agent without explicit human
authorization for that specific recovery action. Local commits are safe sitting on
the local branch; leave them there and ask.

Exceptions where you should still pause even on the happy path:
- `git push --force` to `main` — never without explicit user instruction.
- Any push that would land secrets, credentials, or `.env`-shaped files.
- Any commit that creates files the user explicitly did not ask for (the
  "don't make doc files unless asked" rule still applies regardless of push policy).

## Beads Issue Tracker

This project uses **bd (beads)** for issue tracking. Run `bd prime` for full workflow context.

```bash
bd ready              # Find available work
bd show <id>          # View issue details
bd update <id> --claim  # Claim work atomically
bd close <id>         # Complete work
```

Use `bd` for ALL task tracking — do NOT use TodoWrite or markdown TODO lists.
Use `bd remember` for persistent knowledge — do NOT use MEMORY.md files.

**Beads is the only task and planning tool.** Do NOT use:
- TodoWrite / markdown TODO lists
- Scratchpad or audit files (`audit-*.md`, `plan-scratch.md`, or any similar throwaway planning file)
- MEMORY.md or any other markdown file as a knowledge store

The only permitted markdown planning artifact is a crate's `PLAN.md`, which is a permanent
design document checked into the repo — not a scratchpad. Use `bd remember` for persistent
knowledge and `bd create` for all task tracking.

### Turn questions into beads

When you hit an ambiguity you cannot resolve autonomously — an ambiguous
spec passage, two plausible API shapes, an unclear destructive-action
scope, a choice between non-equivalent refactors — **do not invoke the
interactive `question` tool**. Instead:

```bash
bd update <id> --add-label human --status open
bd comment <id> "<the question, including any options considered and your recommendation if you have one>"
```

…and move on to the next ready bead. The verbatim rule is: **"turn
questions into beads that say there is a question to be asked"**.

Rationale: `bd-spin`'s permission overlay denies the interactive
`question` tool, so invoking it from inside a `/do-beads` session
deadlocks the entire outer loop. Even in interactive sessions, a
`human`-labeled bead is a durable record the human can pick up
on their next pass, whereas an interactive question is lost when
the session ends. Stalling the ready frontier on one ambiguous
decision is the failure mode; filing-and-continuing is the
recovery.

Apply this rule recursively: any subagent you spawn must also
file-and-continue rather than ask.

### When NOT to file `human`

The `human` label is high-cost: every labeled bead consumes attention
on a future review pass and slows the autonomous frontier. Default to
**not** filing `human`. The label is appropriate only when a genuine
human-judgment call is unresolved AND the bead is not already
self-deciding by one of the four patterns below.

**1. Frontier-cycling escalation.** Do NOT auto-label a parent epic
`human` just because its only-open-child is `human`. That escalation
shifts cycling-avoidance burden onto the human-decision frontier
where it doesn't belong — the parent has no actual decision pending,
only its child does. Fix the cycling at the picker layer (skip
parents whose only-open-children are filter-blocked) rather than by
labeling them with semantics that aren't true.

**2. "You already decided this."** Do NOT label `human` on work the
human has explicitly deferred or scoped out. `deferred` is the
signal for parked backlog; `human` is the signal for unresolved
judgment. They are not interchangeable and they do not stack. If a
bead carries `deferred`, do NOT also add `human` — the
deferred-vs-human distinction is exactly the difference between
"park it" and "the human owes a decision".

**3. "Should we do the obvious thing."** Do NOT label `human` when
the bead body or its most recent comment already contains a clear
recommendation that the agent itself authored. If you write
"Recommendation: option (a). Rationale: ..." in a bead comment, the
recommendation IS the decision unless a high-stakes qualifier
applies: destructive action, public API breaking, security boundary,
or two equally-plausible options presented without a recommendation.
Filing `human` to ratify your own recommendation transfers cost
from the agent (who already did the analysis) to the human (who
now has to re-do it).

**4. "It might already be done."** Before filing `human` on a bead
that asks whether external state should change (spec edit needed,
upstream library version, third-party CVE, etc.), spend 60 seconds
checking whether the state already changed. `git log` the relevant
repo, check the upstream issue, run `cargo tree` — whatever the
cheap verification is. Most "should we still do X?" questions
evaporate when you actually look.

Recursive application: subagents spawned by `/do-beads` or any other
macro must apply the same four rules. A subagent that files `human`
to defer to its parent agent is filing the wrong label — that's an
intra-agent escalation, not a human-judgment call.

## Session Completion

**When ending a work session**, you MUST complete ALL steps below. Work is NOT complete
until `git push` succeeds.

1. **File issues for remaining work** — create issues for anything needing follow-up
2. **Run quality gates** — `cargo test --workspace`, `cargo clippy --workspace -- -D warnings`
3. **Update issue status** — close finished work, update in-progress items
4. **Push to remote**:
   ```bash
   git push                         # plain push only; do NOT add pull --rebase
   git status                       # MUST show "up to date with origin"
   ```
   If `git push` is rejected for any reason, **stop and ask the human**. Do not
   `pull --rebase`, do not merge, do not force-push, do not `git reset`. See the
   "Git Commit and Push Policy" section above for why.
5. **Clean up** — clear stashes, prune remote branches
6. **Hand off** — provide context for next session
