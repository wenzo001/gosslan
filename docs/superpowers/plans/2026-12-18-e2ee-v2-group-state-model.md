# Gosslan E2EE v2 群状态模型 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development (recommended) or executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a tested, pure Rust model for an owner-signed, monotonic group state in the E2EE v2 protocol. It defines state versions, key epochs and transferable v2 member capability proofs; it does not wire the model into network, database or UI yet.

**Architecture:** A new leaf module `src-tauri/src/e2ee_v2.rs` holds protocol types and validation only. It uses the existing `crypto::Identity` signing and Ed25519 verification. Group state is canonical-serialized and signed; acceptance checks owner authority, strictly newer state version, non-decreasing key epoch, membership integrity and valid member v2 attestations. Later plans will persist/dispatch these envelopes.

**Tech Stack:** Rust 2021, serde/serde_json, existing `crate::crypto`.

**Spec:** `docs/superpowers/specs/2026-12-18-e2ee-v2-design.md`

## Global Constraints

- Pure module only: no network sends, no DB schema, no frontend/UI, no changes to existing v1 `GroupKey` behaviour.
- Only the current group **creator** may sign a v2 group state. Admin ids are data only in this plan; they cannot sign.
- State version is strictly increasing; key epoch never decreases. `clock` is not used for ordering.
- Every current member must have exactly one valid self-attestation in `v2_members`. Existing member Ed25519 keys never change inside a later state; a member missing a valid proof means the state is not v2-valid.
- Serialization for signatures must be unambiguous and domain-separated. Adding/removing a field must invalidate old signatures.
- No new dependencies. Tests must fail before implementation and pass after. No skips or weakened assertions.

## Review Focus

- A non-creator (including an admin) signs a state with a higher version: must be rejected.
- A state with equal or lower `state_version`, or a lower `key_epoch`, arrives after a newer accepted state: must be rejected.
- A state has a tampered name/members/admins/clock/key_wraps/version: signature must fail.
- A member attestation is copied to another device id, has another public key, or is missing for one current member: must be rejected.
- An ownership transfer signed by the old creator names a new creator; only the next state signed by the new creator may be accepted.

## File Map

- Create: `src-tauri/src/e2ee_v2.rs` — pure protocol model and tests.
- Modify: `src-tauri/src/lib.rs` — declare `pub mod e2ee_v2;`.
- Modify: `src-tauri/test-baseline.windows.txt`, `test-baseline.macos.txt` — add newly named tests to the manifest.

---

### Task 1: Owner-signed state envelope and v2 member attestations

**Files:**
- Create: `src-tauri/src/e2ee_v2.rs`
- Modify: `src-tauri/src/lib.rs`

**Interfaces:**
- `pub const GROUP_STATE_V2_DOMAIN: &[u8]`
- `pub const MEMBER_V2_DOMAIN: &[u8]`
- `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct MemberV2Attestation { pub device_id: String, pub ed25519_pubkey: String, pub version: u32, pub features: u32, pub sig: String }`
- `pub fn member_v2_signing_bytes(device_id: &str, ed25519_pubkey: &str, version: u32, features: u32) -> Vec<u8>`
- `pub fn sign_member_v2(identity: &crate::crypto::Identity, device_id: &str, version: u32, features: u32) -> MemberV2Attestation`
- `pub fn verify_member_v2_attestation(a: &MemberV2Attestation) -> bool`
- `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct GroupKeyWrapV2 { pub member_id: String, pub sealed_key: String }`
- `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct GroupStateV2 { pub group_id: String, pub state_version: u64, pub key_epoch: u64, pub name: String, pub creator: String, pub admins: Vec<String>, pub members: Vec<String>, pub v2_members: Vec<MemberV2Attestation>, pub key_wraps: Vec<GroupKeyWrapV2>, pub clock: i64 }`
- `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct GroupStateEnvelopeV2 { pub state: GroupStateV2, pub issuer: String, pub issuer_ed25519: String, pub sig: String }`

- [ ] **Step 1: Write failing tests** in `e2ee_v2.rs` for:
  - owner signs a state; `verify_group_state_envelope` accepts;
  - tampering each of `state.name`, `members`, `state_version`, `key_epoch`, `key_wraps` makes verification fail;
  - `sign_member_v2` + `verify_member_v2_attestation` round-trip; changing `device_id`, key, version or features invalidates it.
- [ ] **Step 2: Run the tests (compile fails before module exists) and record RED**
- [ ] **Step 3: Implement the types and domain-separated signing/verification**
  - signing bytes must include a fixed prefix and every state field, e.g. canonical `serde_json` tuple with `GROUP_STATE_V2_DOMAIN`; attestation bytes include `MEMBER_V2_DOMAIN` and all four fields.
  - `sign_group_state(identity: &Identity, issuer: &str, state: GroupStateV2) -> GroupStateEnvelopeV2`; issuer_ed25519 from identity.
  - `verify_group_state_envelope(env: &GroupStateEnvelopeV2) -> bool` must recompute with `env.issuer`/`issuer_ed25519` and verify the Ed25519 signature. It is cryptographic verification, not authority acceptance.
- [ ] **Step 4: Add `pub mod e2ee_v2;` in `lib.rs` and run the tests GREEN**
- [ ] **Step 5: Commit** (`feat: add signed v2 group state model`)

---

### Task 2: Authority and monotonic acceptance rules

**Files:**
- Modify: `src-tauri/src/e2ee_v2.rs`

**Interfaces:**
- `pub fn creator_ed25519_from_state(state: &GroupStateV2, creator: &str) -> Option<String>` — find unique member attestation and verify it; no ambiguous duplicate.
- `pub fn validate_group_state_v2(env: &GroupStateEnvelopeV2) -> Result<(), &'static str>` — structural/v2 membership rules.
- `pub fn accept_group_state_after(local: Option<&GroupStateEnvelopeV2>, candidate: &GroupStateEnvelopeV2) -> Result<(), &'static str>`

- [ ] **Step 1: Write failing tests** (inside module) for the Review Focus cases:
  - non-creator signature rejected;
  - local v5 followed by candidate v5 or v4 rejected;
  - key epoch lower rejected; same epoch with higher state_version allowed for non-key metadata updates;
  - duplicate/missing/extra attestation, attestation for non-member, duplicate member, admin not member, creator not member, owner in admins inconsistent, empty ids rejected;
  - existing member public key changed between states rejected;
  - candidate issuer not equal to local creator rejected; old creator can sign a transfer state that names a new creator; afterward the new creator can sign state_version+1, old creator cannot.
- [ ] **Step 2: Run tests RED**
- [ ] **Step 3: Implement `validate_group_state_v2` and `accept_group_state_after`**
  - `validate_group_state_v2`: envelope signature valid; nonempty unique members; creator in members; admins all in members and not creator; every member has exactly one matching, signature-valid attestation; no attestation for non-member; member IDs unique; `key_wraps` member ids unique and only current members. Do not require wraps for every member in this pure plan (wiring plan handles key availability).
  - `accept_group_state_after`: `local None` allowed only after structural validation (caller owns bootstrap trust); with local: validate candidate; require `candidate.issuer == local.state.creator`; require `candidate.issuer_ed25519 == creator_ed25519_from_state(local.state, local.state.creator)`; require `candidate.state.state_version > local.state.state_version`; require `candidate.state.key_epoch >= local.state.key_epoch`; existing member ed25519 keys equal prior attestations; ownership change is allowed only by this issuer rule (new creator gets future authority).
- [ ] **Step 4: Run tests GREEN**
- [ ] **Step 5: Commit** (`feat: validate v2 group state authority and epochs`)

---

### Task 3: Test manifest and focused regression

**Files:**
- Modify: `src-tauri/test-baseline.windows.txt`, `src-tauri/test-baseline.macos.txt`

- [ ] **Step 1: Run `node scripts/check-test-manifest.mjs --update` then `--sync-baselines` in this worktree** (only if both baselines need the new test names)
- [ ] **Step 2: Run `cargo test --features bluetooth --release --lib e2ee_v2::tests` and `cargo clippy --features bluetooth --all-targets -- -D warnings` (or the repo's verify group)**
- [ ] **Step 3: Commit baseline updates** (if changed)

This plan stops after the pure model. It does not add:
- GroupKey wire fields or dispatch;
- persistence of epoch/state;
- UI level;
- offline/key-bundle delivery;
- transport/session authentication.
