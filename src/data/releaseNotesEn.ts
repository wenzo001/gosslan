/**
 * 英文发布说明数据源（与 CHANGELOG.md 同一套 `## [x.y.z] - YYYY-MM-DD` 节格式与解析规则）。
 *
 * 发布流程约定：每次发版在 CHANGELOG.md 加节的同时，在这里加对应英文节。
 * 当前版本必须存在英文节（releaseNotes.test.ts 校验）；更早历史节暂缺时逐节回退中文节。
 */
export const EN_CHANGELOG = `# Changelog

## [7.19.0] - 2026-12-15

### New: group task responsibility model, My Tasks, review loop, targeted notifications and due reminders
- **Responsibility model**: while keeping the five legacy statuses and old-client compatibility, tasks now have an owner, reviewers, a due date, action events and patch-update semantics. The backend validates take/assign/submit/approve/reject/block/decide/close/reopen by stage, role and action, and records the owner/reviewer/due date/reason in activity history. New human tasks default to the first assignee as owner and start in progress; legacy tasks stay outside the responsibility model.
- **My Tasks**: a cross-group My Tasks entry (desktop conversation-list footer, mobile "Me" page) groups tasks into to take over / waiting for my decision / waiting for my review / owned by me / involving me / legacy involving me / completed; unclaimed tasks are visible to all group members.
- **Board and details**: create/edit can set owner, reviewers and due date; rows and details show stage, responsibility, due/overdue and current progress reason; action buttons include required reasons for block/reject/close and due-date change; tasks with reviewers cannot skip review; owners/reviewers/due are hidden with an explanation for legacy tasks in the edit form.
- **Notifications**: take/assign/reschedule/block/decide/approve/reject/complete/close/reopen notify targeted recipients; deduplicated by action id, ordinary edits reuse the old event without spurious notifications, stale events (>10 min) are ignored; card/reply recipients include owner and reviewers; clicking a notification jumps to the task detail.
- **Due reminders**: one day before due, on due day, and daily when overdue at most once; startup catch-up plus runtime timer (only while the app is alive, no Android native scheduler); aggregated per group; respects notification privacy, group do-not-disturb and the independent "task due reminders" toggle.
- **Rollout and diagnostics**: hidden diagnostics gains a local responsibility-model entry toggle (when off, hides the My Tasks entry, new role fields and due reminders, without deleting data or changing protocol; existing v2 action flows stay available to avoid stuck tasks) plus notification/reminder counters.
- **UI review (Apple HIG)**: detail action bar reorganized into one primary action + secondary actions/tools; archive hint moved below the action bar; owner/reviewers use single-row menus; stage/owner/reviewers/due/current-reason summary at the top of details; v2 no longer shows two status systems; board row trailing pill shows stage; activity rows no longer duplicate assignee = owner; My Tasks title-first layout; due-today highlighted; partial load failures retryable; reason dialog explains consequences; decide supports note, owner reassignment, due-date change/clear.
- **Compatibility boundary**: old clients can still mark review-pending tasks complete (known limitation); missing new fields from old clients mean "keep existing"; completed window still capped at 500 per group.

### Fix: pre-release flow audit (all states for bot and human tasks)
- **Leaving-group responsibility no longer blocks tasks**: historical assignees who left the group no longer block approve/reject/decide/complete/archive/reopen actions; historical owners/reviewers are membership-checked only when newly added, and the decide dialog preselects departed owners as "unassigned". Historical assignees are kept in the edit form with a notice instead of being silently stripped when only the title changes.
- **Review/decision tasks can be reassigned without losing stage**: changing/adding reviewers keeps the review stage (new reviewers get "waiting for your review"); owner-only changes while blocked preserve the blocked stage event without replaying notifications; due-date changes during review/decision are rejected (blocked tasks change due via decide); removing in-group reviewers is limited to creator/group owner/admin to prevent bypassing approval by editing.
- **Due date can be cleared**: normal doing tasks can clear the due date via "change due date" (reason required, permissions unchanged); the edit form disables the field with an explanation when not allowed instead of allowing edit then rejecting save.
- **Old-client recovery uses full reopen semantics**: when a v2 terminal task has bare \`status\` changed back to non-terminal, the backend cleans departed responsibilities, writes a \`reopened\` event and clears archive state; tombstoned tasks cannot be revived by \`deleted:false\`.
- **Notification reliability**: fixed group DND being short-circuited by \`todoReplyConcernsMe\` for non-replies; terminal tasks no longer re-notify creators on ordinary edits/archiving; task notifications no longer trigger chat mark-read; mixed notifications click to the last visible message; permission-query failures requeue; block/decide/reschedule/reassign recipients include reviewers, collaborators and former reviewers.
- **Reminder reliability**: scheduler is single-flight; desktop records "reminded" only after send succeeds so failures retry; switching to contacts/Me no longer misclassifies as viewing the group and swallows reminders; reminders run only in the main window.
- **Entries and landing**: mobile My Tasks opening a group task explicitly enters the chat page and waits for routing; task notifications/My Tasks/standalone task window stash the target until rows load; board "Mine" tab includes owner/reviewer; chat task cards show stage and owner instead of writing review-pending as in-progress.
- **Forms and decide dialog**: edit form locks responsibility fields/due date by stage with reasons; changing only the first of several reviewers preserves the rest; decide returns only actually changed owner/due date; failed actions keep dialog and input for retry; deleted-during-edit shows a clear message and does not save.
- **Known limitations**: concurrent edits remain whole-object LWW (patch resolves sequential edits only); departed v2 owners are not yet derived as "responsibility needs confirmation" on the reader side; reminders only target owners and only while the process lives; member panel summary/chat cards do not show all responsibility fields. Recorded in ADR-0026 §6.

## [7.18.0] - 2026-12-11

### Improvements: selection states, keyboard reachability and type scale aligned with Apple HIG
- **Selection state**: unified \`.gosslan-row-selected\` = neutral selected background + 3px accent leading bar (bar hidden when window loses focus); text keeps normal hierarchy colors. Per-row accent solid fill was tried and rejected as too loud in both light/dark and with custom theme colors.
- **Menu keyboard focus**: pointer hover keeps neutral gray; keyboard \`:focus-visible\` uses accent solid fill + \`on-primary\` (danger items use danger soft background + danger text + border), matching macOS menus.
- **Message keyboard actions**: Tab enters the message pane, ↑↓/Home/End move between messages, Shift+F10/Menu opens the existing message menu, Esc returns to the list; focus rings and accessibility labels completed.
- **Type scale**: replaced bare small font utility classes with semantic tokens; caption 11/16, meta 12/16, body 14/20; guard added against bare font sizes in production code.
- **UI scale**: added 90/100/110/125/150/175/200% levels (Settings > Interface size), standard Cmd/Ctrl +/−/0 zoom shortcuts; applies across all windows, syncs across windows, and resets; chat font shortcut moved to Cmd/Ctrl+Alt +/−; Android uses CSS zoom fallback.
- **Appearance**: keeps explicit user choice (follow system / light / dark, default follow system) and sidebar quick toggle; does not force system-only.
- **Polish**: @ popup corner radius 6px; zh/en "click/tap" copy changed to input-agnostic verbs; image viewer overlay/topbar use \`--gosslan-overlay\`/\`--gosslan-hud\`.
`;
