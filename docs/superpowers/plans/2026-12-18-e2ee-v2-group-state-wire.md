# Gosslan E2EE v2 群状态发送与接收 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development (recommended) or executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Wire the validated signed group-state model into the real group-message channel: add a v2 state message, an owner-side builder from the local group + persisted member attestations, and a receiver that verifies via `accept_group_state_v2` and reports acceptance.

**Architecture:** Add `Message::GroupStateV2 { envelope: GroupStateEnvelopeV2 }` to the protocol. Route it on the high-priority/normal control path (not bulk), handle it in `handle_group_messages`: direct sender must be the envelope issuer (owner-only direct for this stage), and DB `accept_group_state_v2` does all authority/version/roster checks before any state change. UI/state-table application and key wraps are intentionally a later plan.

**Tech Stack:** Rust protocol enum/serde, Tauri transport dispatch, existing db group-state store/e2ee_v2 model.

**Spec:** `docs/superpowers/specs/2026-12-18-e2ee-v2-design.md`

## Global Constraints

- No schema migration, no GroupKey plaintext/old-frame alteration, no new dependencies, no UI.
- `Message::GroupStateV2` is additive and must tolerate old decoders (unknown wire type -> `Unknown` per protocol). New state messages go only to peers in a v2-capable group; this plan adds the path but does not auto-enable v2 for legacy groups.
- Receiver accepts only if envelope signature/state validation succeeds via `accept_group_state_v2`; invalid state logs a named code and is ignored, never panics, never acknowledges a state as accepted before DB success.
- Direct sender (`peer_id`) must equal `envelope.issuer`; do not accept relayed state from a different node in this stage. Future relay requires explicit rule.
- Builder must only be called for a group whose `creator == local device_id`; require a complete valid `v2_members` attestation for every current member and use current DB roster/name/admins. Never silently invent missing proof.
- State application to `groups` table/current group key is not in this plan; do not claim token/epoch/key changes until later plan.
- Existing tests/guards pass; new tests fail before/pass after. Update baselines.

## Review Focus

- Old JSON messages without this variant still decode; unknown type still weakens to Unknown; new variant roundtrips with large envelope.
- Dispatch classifies it as control (not bulk), message size bounded by existing max frame and state validation.
- Receiver rejects wrong sender, invalid signature/version/roster, stale state; accepts valid state once and emits/persists; duplicate state with equal version should be harmless/no overwrite.
- Builder refuses non-owner, missing attestation, missing member keys, incomplete group; signed state passes validate; state_version increments from stored/local.
- No path adds new key wraps or mutates current group key in this plan.

## File Map

- `src-tauri/src/protocol.rs` — `Message::GroupStateV2` variant and any match updates.
- `src-tauri/src/network/dispatch.rs` — priority classification.
- `src-tauri/src/network/transport/handle_group.rs` — receiver arm.
- `src-tauri/src/e2ee_v2.rs` or a small helper — builder from local group/attestations (pure where possible).
- Tests + baselines.

### Task 1: Protocol and dispatch variant

- Add the new variant with serde envelope; update all exhaustive `Message` matches (compiler will reveal). Add roundtrip + unknown-frame compatibility tests, dispatch-classification test if existing pattern exists.
- Commit after RED/GREEN.

### Task 2: Owner builder and receiver

- Add a pure builder function (e.g. `build_group_state_v2(identity, local_group, local_state, attestations, clock)` in e2ee_v2 or `commands/groups.rs` helper) that constructs signable state with `state_version = local.state_version + 1` (first state = 1), `key_epoch = local.state.key_epoch` (no key change), current roster/name/admins, all member attestations, empty wraps. Verify signing/validation. Unit tests with fake groups.
- Add `handle_group_messages` arm: verify `env.issuer == peer_id`, lock DB, call `accept_group_state_v2`, log `GROUP_STATE_V2_REJECTED` or emit `groups-updated` on success. Do not hold lock across await. Tests for pure decision/DB acceptance are existing; add source/order guard if needed.
- Do not invoke builder/send from user actions yet; this plan wires the receiving path and builder only. Sending is next plan.

### Task 3: Verification/baselines

- Full Rust verify; baseline update; final review.

This plan does NOT:
- change GroupKey values, epoch/key usage, key wraps decryption;
- update `groups` table from accepted state;
- send states from normal user actions automatically;
- add protection level UI.
