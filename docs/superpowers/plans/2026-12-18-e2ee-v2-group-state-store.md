# Gosslan E2EE v2 群状态存储与接收 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development (recommended) or executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a fail-closed, settings-KV-backed store for accepted owner-signed group states and a DB-level function that accepts a candidate only after the pure model validates it against the stored state (or, for the first v2 state, against the existing legacy group roster).

**Architecture:** New helper module `src-tauri/src/db/group_state_v2.rs` included into `db.rs` (or functions in an existing included DB module if adding an include is too invasive; follow existing `include!` conventions). A stored JSON envelope is read strictly: missing = `Ok(None)`, corrupt/invalid = error, never treated as a fresh bootstrap. Acceptance validates with `e2ee_v2::validate_group_state_v2`/`accept_group_state_after` (or equivalent), checks bootstrap against the legacy group row, and writes the new envelope atomically to settings key `gsv2:{group_id}`.

**Tech Stack:** Rust, rusqlite in-memory tests, existing `settings` KV and `e2ee_v2` pure model.

**Spec:** `docs/superpowers/specs/2026-12-18-e2ee-v2-design.md`

## Global Constraints

- No schema migration; settings KV only. No new dependencies.
- No wire/transport/GroupKey/UI changes in this plan. It only adds persisting/accepted state helpers.
- Missing state returns `None`; corrupt stored JSON, invalid envelope or invalid local state must fail closed (never become a fresh bootstrap).
- First v2 state (no stored state): require a legacy `groups` row for the same group id with same creator, same member set and same admin set as the candidate; issuer must equal state.creator. This prevents replacing a group's roster from a signed candidate before normal membership logic.
- Later state: use `accept_group_state_after(Some(local), candidate)` and reject stale/equal version, lower key epoch, non-creator signer, changed existing member keys etc.
- Writes use one SQLite transaction / existing KV setter semantics and must not partially change state. Do not hold DB locks across await.
- Preserve existing tests; add new tests and baselines.

## Review Focus

- get missing → None; corrupt JSON/struct/invalid signature stored → error, not None.
- set/get roundtrip; set does not validate? setter should write only already-validated envelope in acceptance function. If exposed, document caller must validate.
- accept first state: accepts only when legacy group creator/members/admins match and issuer == state.creator; rejects mismatches.
- accept later state: stale/equal state_version reject; lower key epoch reject; non-creator reject; higher valid accept and stored.
- accept does not accidentally treat corrupt stored state as None.
- no partial write on rejection; DB errors propagate.

## File Map

- Create/modify: `src-tauri/src/db/group_state_v2.rs`, `src-tauri/src/db.rs` include, tests inline.
- Baseline files if new test names.

### Task 1: Strict stored-state read + write + acceptance helper

**Interfaces:**
- `pub fn get_group_state_v2(conn: &rusqlite::Connection, group_id: &str) -> Result<Option<crate::e2ee_v2::GroupStateEnvelopeV2>, String>` — missing key = Ok(None); malformed JSON/shape or `validate_group_state_v2` failure = Err; maybe must not require creator==signer because transferred state's signer is old creator.
- `pub fn set_group_state_v2(conn: &rusqlite::Connection, envelope: &crate::e2ee_v2::GroupStateEnvelopeV2) -> rusqlite::Result<()>` — writes JSON under settings `gsv2:{group_id}`; caller validates.
- `pub fn accept_group_state_v2(conn: &rusqlite::Connection, candidate: &crate::e2ee_v2::GroupStateEnvelopeV2) -> Result<(), String>` — full validation and write.

- [ ] Write failing tests for the Review Focus list in inline `#[cfg(test)]` (using in-memory DB init helper as other db tests; inspect existing tests for `SCHEMA`/init).
- [ ] Run RED.
- [ ] Implement strict load, setter, and acceptance:
  - `get`: `get_setting`? Need distinguish missing vs read error; use `get_setting_checked` if available or direct query checked. Parse JSON then `validate_group_state_v2`.
  - `accept`: `validate_group_state_v2(candidate)`; load local via strict get. If Some → `accept_group_state_after(Some(&local), candidate)`. If None → require `db::get_group_checked(conn, gid)` Ok(Some(group)); group.creator == candidate.state.creator; sorted group.members == sorted candidate.state.members; sorted group.admins == sorted candidate.state.admins; candidate.issuer == candidate.state.creator; then accept bootstrap with `accept_group_state_after(None, candidate)` plus these checks. Write only after all checks pass.
  - sorted comparisons to be order-insensitive.
- [ ] Run GREEN.
- [ ] Commit with hook tag.

### Task 2: Regression + baselines

- [ ] Run focused tests and `node scripts/verify.mjs --group rust` (or at least fmt/clippy/all new tests).
- [ ] Update Windows/macOS baselines for any new test names.
- [ ] Commit baseline updates.

This plan does not:
- wire Message/GroupKey or send/receive states over network;
- apply accepted state to the groups table or change keys;
- add UI/protection level.
