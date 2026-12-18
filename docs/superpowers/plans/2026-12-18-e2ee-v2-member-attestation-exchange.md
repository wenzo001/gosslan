# Gosslan E2EE v2 成员能力自证交换 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development (recommended) or executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Start collecting the v2 member capability attestations that the signed group state needs: generate our attestation, carry it as an optional ignored-by-v1 Hello field, verify that it is bound to that Hello's device/key, and persist it per peer.

**Architecture:** An additive optional field on `Message::Hello` (`v2_attestation: Option<MemberV2Attestation>`). Old peers ignore unknown serde fields. After the existing hello signature check, a new node checks the attestation's Ed25519 self-signature and its device_id/key match, then stores it in the existing `settings` table under one JSON key per peer. This plan does NOT switch group encryption or call `accept_group_state_after` from live traffic.

**Tech Stack:** Rust, serde optional struct field, existing `settings` KV table and `e2ee_v2` module.

**Spec:** `docs/superpowers/specs/2026-12-18-e2ee-v2-design.md`

## Global Constraints

- No schema migration; `settings` KV only. No new dependencies.
- `Hello` legacy signed bytes must not change. `v2_attestation` is optional and old clients ignore it; old peers with no field keep working.
- An invalid/mismatched attestation is ignored and never stored; it must not reject an otherwise valid v1 Hello (display/protection level will handle legacy).
- Verify `attestation.device_id == hello.device_id`, `attestation.ed25519_pubkey == hello.ed25519_pubkey`, `verify_member_v2_attestation(att)`; store only after the existing Hello signature has already passed.
- No new call to `accept_group_state_after`, no GroupKey behaviour change, no UI.
- Preserve all existing tests; every new test must fail before its change and pass after. No new panic/unwrap on untrusted data.

## Review Focus

- A Hello with a valid optional attestation still passes legacy verification; a Hello without it still works.
- A peer cannot store an attestation for another device id, another Ed25519 key, or with a bad self-signature.
- A malformed attestation (bad base64/length) is ignored, and does not break handshake handling.
- Existing Hello **signed bytes** remain identical to v1, so old clients still validate.
- Persisted attestation survives a DB reopen; missing/corrupt stored JSON returns None, never panics.

## File Map

- Modify: `src-tauri/src/e2ee_v2.rs` — add version constant + pure identity-binding helper + tests.
- Modify: `src-tauri/src/db.rs` or existing appropriate `db/*.rs` settings helpers — get/set peer attestation in `settings` (`v2att:{device_id}`), with DB tests.
- Modify: `src-tauri/src/protocol.rs` — add optional field to `Message::Hello` and constructors/tests.
- Modify: `src-tauri/src/network/transport/handshake.rs` — `build_signed_hello` includes our attestation.
- Modify: `src-tauri/src/network/transport/handle_identity.rs` and inbound Hello accept path in `src-tauri/src/network/transport.rs` — verify + store after Hello sig.
- Test files and test baselines.

---

### Task 1: Pure binding helper and DB persistence

**Files:** `src-tauri/src/e2ee_v2.rs`, new or existing `src-tauri/src/db/*.rs`.

**Interfaces:**
- `pub const MEMBER_V2_VERSION: u32 = 1;`
- `pub fn v2_attestation_matches_identity(a: &MemberV2Attestation, device_id: &str, ed25519_pubkey_b64: &str) -> bool`
- `pub fn set_peer_v2_attestation(conn: &rusqlite::Connection, device_id: &str, attestation: &MemberV2Attestation) -> rusqlite::Result<()>`
- `pub fn get_peer_v2_attestation(conn: &rusqlite::Connection, device_id: &str) -> Option<MemberV2Attestation>`

- [x] Write failing tests: helper true only for matching valid attestation (wrong device id, wrong key, tampered sig false); DB set/get roundtrip; DB reopen; corrupt JSON returns None.
- [x] Run focused tests RED.
- [x] Implement helper and store under `settings` key `v2att:{device_id}` as JSON; use existing `get_setting`/`set_setting`; avoid panics.
- [x] Run GREEN.

### Task 2: Add optional Hello field and generate our attestation

**Files:** `src-tauri/src/protocol.rs`, `src-tauri/src/network/transport/handshake.rs`, all `Message::Hello` constructors/tests.

**Interfaces:**
- `Message::Hello { ..., #[serde(default, skip_serializing_if = "Option::is_none")] v2_attestation: Option<crate::e2ee_v2::MemberV2Attestation> }`
- `build_signed_hello` fills `Some(sign_member_v2(&state.identity, &device_id, crate::e2ee_v2::MEMBER_V2_VERSION, 0))`.

- [x] Add a test that serializes a Hello with `v2_attestation: None`, checks the legacy JSON/signature path still parses; add a test that `build_signed_hello` is not directly constructible in a unit test if state isn't available — instead test optional field roundtrip for Some/None and API shape.
- [x] Update all struct literals to include `v2_attestation: None` (test constructors) or the field in `build_signed_hello`; do not alter `hello_signing_bytes`.
- [x] Run focused `protocol` tests and compile; expected RED before field exists, GREEN after.

### Task 3: Record verified attestation on Hello receipt

**Files:** `src-tauri/src/network/transport/handle_identity.rs`, `src-tauri/src/network/transport.rs`, maybe helper in `handshake.rs`.

**Interface:**
- `fn remember_peer_v2_attestation(state: &AppState, device_id: &str, ed25519_pubkey: &str, att: Option<&MemberV2Attestation>)` (private to transport)

- [x] After the existing Hello sig verification (in both inbound first-Hello path and `handle_identity` Hello arm), destructure the optional v2 attestation and call the helper. Helper only stores when `v2_attestation_matches_identity` and `verify_member_v2_attestation` are true; otherwise log a named code and ignore.
- [x] Add a focused unit test for the pure gate `remember` uses (no AppState), covering wrong id/key/signature.
- [x] Run Rust tests; ensure no wire/GroupKey/DB schema change beyond optional field/settings.

### Task 4: Baselines and verification

- [x] Update `test-baseline.windows.txt` / `test-baseline.macos.txt` for new test names.
- [x] Run `node scripts/verify.mjs --group rust` (or fmt + clippy + full lib if time) and record results.
- [x] Commit grouped changes with repo hook-required tag.

This plan does NOT:
- switch group messages to v2 or call group-state acceptance;
- remove or change v1 direct frames;
- change `GroupKey` semantics;
- add UI/protection badge.
