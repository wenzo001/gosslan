# Gosslan 群权限与退群换钥 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use subagent-driven-development (recommended) or executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** Close two immediate group-key holes without changing the wire protocol: a normal member can no longer add itself or anyone else through a signed group message, and a member who leaves through the normal UI causes the group creator who receives the notice to rotate the group key.

**Architecture:** This is Plan 1 of the E2EE v2 series. The approved design covers independent workstreams (group authority, authenticated v2 session/frame, offline key lifecycle). This plan only changes the existing group snapshot write rule and routes leave rotation through the same key-rotation path already used by member removal. It does not add the epoch/state field yet; that is the next plan. Old clients keep using the old wire format.

**Tech Stack:** Rust, rusqlite in-memory tests, Tauri commands included into the Rust `commands` module, existing `AppState`/`Group` helpers.

**Spec:** `docs/superpowers/specs/2026-12-18-e2ee-v2-design.md`

## Global Constraints

- Baseline `55e5dde9aa742b2d2838588f3ca7c638e448a847`; do not overwrite unrelated work.
- No wire-format rename, removal, or breaking semantic change. Existing v1 clients keep reading v1 frames.
- No database schema migration or rewrite in this plan.
- Preserve existing v1 behaviour for managers and for first discovery of a group.
- Only the group creator may auto-rotate on a leave notice; explicit `group_remove_member` remains manager-authorized. Do not add an unproven local-member check to consumption in this plan; that belongs with the v2 state plan.
- Tests must fail before the production change and pass after it. No deleting or weakening assertions.

## Review Focus

- A normal member sends a valid signed group message with an extra device id in `group_members`; no recipient's local member/admins table may change.
- A group first discovered from a member's group message (no local row yet) still creates its row; do not block the existing discovery path.
- A member leaves while the local device is owner/admin; the next group key must be sent only to remaining members. If the local device is a normal member or the notice did not change membership, no rotation may run.
- `group_remove_member` and leave must share one rotation path. Fixing only one leaves keys on the old epoch.

## File Map

- `src-tauri/src/db/groups.rs`: known-group non-manager snapshot becomes a no-op.
- `src-tauri/src/db/startup_safety_tests.rs`: DB behaviour tests for the snapshot rule.
- `src-tauri/src/commands/groups.rs`: extract one reusable key-rotation helper; use it from removal and leave notice handling.
- `src-tauri/src/network/transport/group_membership.rs`: creator/changed predicate and the call to the rotation helper.
- `src-tauri/src/network/transport/group_membership.rs` tests or `src-tauri/src/lib_delivery_shape_tests.rs`: pure predicate and wiring guard.

---

### Task 1: Non-managers cannot grow a known group's member list

**Files:**
- Modify: `src-tauri/src/db/groups.rs` (`apply_group_gossip_snapshot`, around lines 480–529)
- Test: `src-tauri/src/db/startup_safety_tests.rs`

**Interfaces:**
- Consumes: `apply_group_gossip_snapshot(conn: &Connection, group_id: &str, sender_id: &str, declared_creator: &str, display_name: &str, members: &[String], authoritative_members: bool) -> Result<GroupSnapshotOutcome>`
- Produces: same signature and same outcome type; no new type.

- [x] **Step 1: Write the failing DB test**

In `db/startup_safety_tests.rs`, add a test that creates a group with owner/me/member, calls
`apply_group_gossip_snapshot(&conn, "g1", "member", "owner", "群名", &["owner","me","member","stranger"], false)`,
asserts `outcome.applied` is true (a valid message still proceeds), and asserts `get_group(&conn,"g1").members` is unchanged and does not contain `"stranger"`.

- [x] **Step 2: Run the test and confirm it fails because `stranger` was added**

Run the targeted test in the repo's Windows test environment (`RUSTFLAGS` manifest from `scripts/lib/windows-test-env.mjs`). Expected: the old code added `stranger`.

- [x] **Step 3: Make `apply_group_gossip_snapshot` a no-op for a known group when the sender is not a manager**

After computing `known`, `is_manager`, and the existing rejection checks, add an early return for `known.is_some() && !is_manager` with `applied: true, first_membership: false` and no write. Do not change the unknown-group discovery path or the manager path. Add a short comment explaining the return value is only “valid message continues”; it is not permission to change membership.

- [x] **Step 4: Re-run the same test; expected PASS**
- [x] **Step 5: Run the existing first-membership and admin snapshot tests**

Run `gossip_first_membership_keeps_the_declared_creator`, `admin_group_snapshots_cannot_rename_the_group`, and the existing `apply_group_key_snapshot` tests. Expected: all pass. The first-membership test proves the allowed discovery path still works.

- [x] **Step 6: Commit**

```bash
git add src-tauri/src/db/groups.rs src-tauri/src/db/startup_safety_tests.rs
git commit -m "fix: stop non-managers from adding group members"
```

---

### Task 2: One rotation path, also used when the creator receives `GroupMemberLeft`

**Files:**
- Modify: `src-tauri/src/commands/groups.rs` (extract current key rotation block from `group_remove_member`)
- Modify: `src-tauri/src/network/transport/group_membership.rs` (`handle_group_member_left`)
- Test: `src-tauri/src/network/transport/group_membership.rs` (`#[cfg(test)]`) and/or `src-tauri/src/lib_delivery_shape_tests.rs`

**Interfaces:**
- Produces: `pub(crate) async fn rotate_group_key_for_remaining(s: &AppState, group_id: &str) -> Result<(), String>` in `commands/groups.rs` (included into `commands` module).
- Produces pure predicate `pub(crate) fn member_left_should_rotate(changed: bool, local_is_creator: bool) -> bool` in `group_membership.rs`.
- `handle_group_member_left(state, group_id, from)` keeps its signature.

- [x] **Step 1: Add the failing pure test**

In `group_membership.rs` tests:
```rust
#[test]
fn member_left_rotates_only_when_changed_and_local_is_creator() {
    assert!(member_left_should_rotate(true, true));
    assert!(!member_left_should_rotate(false, true));
    assert!(!member_left_should_rotate(true, false));
}
```
Run it; it must fail to compile/run before the function exists.

- [x] **Step 2: Extract the current key-rotation block**

Create `rotate_group_key_for_remaining` containing the current logic from `group_remove_member` that generates `crypto::random_key()`, stores `gk:{group_id}`, updates `state.group_keys`, reads the remaining `group.members`, and calls `resend_group_key_to`. `group_remove_member` calls that helper after removing the target; do not change its externally visible behaviour. Make `resend_group_key_to` `pub(crate)` if needed inside the same module. Preserve existing DB write-failure logging.

- [x] **Step 3: Call the predicate and helper at the end of `handle_group_member_left`**

Capture whether the local device is the **creator** before/while removing the member (`g.creator == state.device_id`). After `changed`, call `member_left_should_rotate(changed, local_is_creator)`; only when true, call `crate::commands::rotate_group_key_for_remaining(state, &group_id).await` and log a named error if it returns `Err`. Do not rotate from the leaver's own client; its local group is already gone. A normal member or a non-creator admin receiving the notice does not rotate. The final review found that letting every manager rotate on leave creates competing keys in a group with owner + admins; the user-approved rule is creator-only.

- [x] **Step 4: Run the predicate test and existing group-key tests; expected PASS**

Also run the existing `group_keys_always_precede_group_messages` guard and the `group_keys_tests` suite. If a shape guard counts calls to `requeue_group_keys_for_peer`, update only the expected count with a comment; never delete the guard.

- [x] **Step 5: Add a wiring assertion (existing repo style)**

In `lib_delivery_shape_tests.rs`, assert the body of `handle_group_member_left` contains both `member_left_should_rotate(` and `rotate_group_key_for_remaining(`; assert `group_remove_member` also calls `rotate_group_key_for_remaining(`. This catches “fix only one path”. Do not assert anything that passes if both calls are absent.

- [x] **Step 6: Run the full relevant Rust test group and commit**

Run at minimum all `db::tests` snapshot tests and `network::transport::tests` group-key tests. Commit:
```bash
git add src-tauri/src/commands/groups.rs src-tauri/src/network/transport/group_membership.rs src-tauri/src/lib_delivery_shape_tests.rs
git commit -m "fix: rotate group key when a member leaves"
```

---

### Task 3: Regression evidence and handoff to the next plan

**Files:**
- Test only: existing Rust suites; no new production code.
- Note: `docs/superpowers/plans/2026-12-18-e2ee-v2-group-authority.md` (mark steps done)

- [x] **Step 1: Run `node scripts/verify.mjs --group rust` and the existing `npm run test:e2e:group` round**
- [x] **Step 2: Confirm `git diff --check` and `git status --short` are clean**
- [x] **Step 3: Stop and report the result before starting the epoch plan**

This plan deliberately does not implement:
- owner-signed state version / `key_epoch`;
- offline key-relay / pending state;
- old-outbox re-encryption;
- file-key rewrap;
- v2 authenticated session / AAD;
- protection-level UI.
Those are separate plans under the approved spec and must not be reported as done.
