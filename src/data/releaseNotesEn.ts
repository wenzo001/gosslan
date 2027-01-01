/**
 * 英文发布说明数据源（与 CHANGELOG.md 同一套 `## [x.y.z] - YYYY-MM-DD` 节格式与解析规则）。
 *
 * 发布流程约定：每次发版在 CHANGELOG.md 加节的同时，在这里加对应英文节。
 * 当前版本必须存在英文节（releaseNotes.test.ts 校验）；更早历史节暂缺时逐节回退中文节。
 */
export const EN_CHANGELOG = `# Changelog

## [7.30.4] - 2027-01-01

### Crash notice, error reporting, and UI state fixes
- Dismissed previous-run reports stay dismissed after the tray rebuilds the WebView; a new incident still shows a new notice.
- ResizeObserver loop notifications no longer create FRONTEND_ERROR log entries, while real script errors are still reported.
- Modals and action sheets without a description no longer leave a dangling aria-describedby reference or emit a runtime warning.
- Switching between contacts and chats clears the shared search term, and switching task-board main views resets secondary filters.
- Escape in the composer's code-block mode cancels that mode instead of closing the desktop window.

### Release and build
- Release jobs now wait up to 60 minutes for the matching Verify run, with 90-minute job budgets and a matching 60-minute asset wait for the updater manifest.
- Added the web favicon from the desktop application icon so local and CI builds ship the same asset.

## [7.30.3] - 2027-01-01

### Fixes
- Reopening the shared directory now restores archive progress, saved paths, and retry actions for failed downloads.
- Long-list tests now measure actual scroll distance and exclude idle frames at the edge of the list.

## [7.30.2] - 2026-12-31

### Fixes
- The perf long-session harness and probe now target the current OverlayScroll viewport, remove the obsolete offsetsRebuilds metric tied to the old prefix-sum implementation, and add selector/field drift guards so a stale harness cannot silently produce fake readings.
- The settings and shared-directory panels now mount only when opened, so closed panels no longer execute their component trees. The search dialog keeps its existing mounting behavior while an abnormal full-app probe result is investigated (recorded in the UI plan execution log).

### Build
- Removed the unused Naive UI dependency, its NConfigProvider wrapper and theme mapping; scrolling remains on the self-authored OverlayScroll kernel, and the architecture matrix and scroll specification were updated. The app entry's static preload closure dropped from 32 files / 2,519 KB raw / 835 KB gzip to 31 / 2,261 / 755 (build-artifact measurement only; not a startup latency claim).
- Added three project UI Skills under \`.dsh/skills/\` and wired them into AGENTS.md for UI standards, Reka UI practice and evidence-based UI audits; verified automatic discovery and read-only scenario tests in the current Agent.
- The production scroll smoke no longer relies on Naive's removed runtime style injection for its CSP check; it now injects an inline style from the probe. Narrow-window resizing now derives the Win32/CSS ratio from live metrics, fixing the 450x802 result for a 360x640 target on a 125% display.

## [7.30.1] - 2026-12-31

### Fixes
- Note image previews in favorites and personal records now use the shared global image viewer (a singleton desktop preview window or the unified mobile overlay). The duplicate custom NoteImage component is removed; both editing and reading open the global viewer instead of a private modal.
- Destructive confirmation dialogs now follow Apple HIG button placement: Cancel leads, the destructive action trails, and the button group is right-aligned with consistent spacing.

### Build
- Release uploads reconcile against the release asset table after a partial failure and retry only missing files. The Linux release job downloads installers and updater signatures separately to avoid duplicate AppImage names, and the updater manifest waits for all Linux installers and signatures before publishing.

## [7.30.0] - 2026-12-31

### New features
- Personal record edits support mixed text and images: select or paste multiple images, preview images, and edit in a wider 672px dialog with 12px edit gaps, 16px reading gaps and 144px edit thumbnails; enlarge and delete have separate buttons.
- Edit fields use the shared field style and theme focus color, removing the browser's default black focus outline. Android status and navigation bar icons now follow the app's actual appearance and reapply after returning to the foreground or rotating.
- Release notes wait when another startup dialog or permission prompt is open and appear once it closes; closing them records the seen version so a restart does not show them again.

### Fixes
- Edited images in text and code records now appear in list summaries, detail reading and search; copying or forwarding them sends readable text with image placeholders. Non-text records keep their original file or card and no longer show incorrect copy-text or forward-text labels.
- Fixed the Windows production scroll smoke matching the conversation preview instead of the chat message; head and tail visibility checks are scoped to the target scroller.

### Build
- Windows release now runs x64 packaging and the production scroll smoke in parallel; publishing requires both to succeed. Both standard and WebView2-bundled installers remain. Both Windows build workflows now point the Rust cache at the src-tauri workspace with a target key.

## [7.29.2] - 2026-12-31

### Fixes
- Fixed the Windows production scroll smoke test matching the conversation preview instead of the chat message in long sessions. Head and tail visibility checks are now scoped to the target scroller.
- This release also includes the 7.29.1 Android build fix and all 7.29.0 changes.

## [7.29.1] - 2026-12-31

### New features
- Personal notes can insert or paste up to 32 inline images (PNG, JPEG, WebP or GIF) at the caret, alternating text and images. A note holds at most 4 MB of encoded text and images; the detail view shows the pictures, while copy and forward send the readable text with image placeholders.
- Messages, conversation previews, search results and note details now share emoji image rendering. Search highlighting still marks a hit that crosses text and emoji, and unknown bracketed text stays literal.

### Fixes
- New-message alerts and the unread badge keep working after closing to the tray or reclaiming the main WebView. The background path follows the notification switch, group Do Not Disturb, mentions and urgent tasks, and ordinary messages no longer use the strong-reminder sound. Notifications are no longer lost during closing or window recreation.
- Note search no longer matches encoded image bytes or image placeholders, and backend and frontend use the same readable-text rules. Corrupt or older note payloads are never shown, copied or forwarded as raw encoded content.
- Cancelling, reloading or restoring a draft while an image is being read no longer drops the image. Inserting an image now works after the body is replaced externally, and the old limit error is cleared after deleting an image.
- Unfavorite and delete confirmations now use a modal dialog. Closing or cancelling keeps the record, and focus returns to the original record.
- Mobile release notes can now scroll from the middle of the text, not only from the edge, and the version tabs scroll horizontally.
- The network topology view no longer covers global search. Unread conversations have a light background, bolder names and a darker summary.
- Fixed an unused-helper warning in the Android build, restoring the Android zero-warning gate.

## [7.28.0] - 2026-12-30

### New features
- Personal Records brings together favorites, notes and messages sent to yourself. You can still open your self-chat. Saved originals and copied attachments remain available if the sender recalls a message.
- Preview how much space clearing chat history can free up, see which files will be kept and retry failed cleanup.
- Review recipients before forwarding. Open external links in a single-column list and share the current page from the browser toolbar.
- Group tasks distinguish private progress from submissions to the group. Long archives now render only the rows near the viewport.

### Fixes
- Relay connections can operate with LAN discovery disabled. Network settings show each friend's connection stage separately from server availability.
- Fixed relay handshakes, reconnects after password changes or screen lock, and retries when a bridge reaches the recipient late. Switching LAN modes preserves Bluetooth links.
- Fixed tray alerts, unread badges, file naming and input focus. Dropped files stay pending when you click outside the dialog. Escape cancels the topmost dialog.
- History cleanup preserves transfers in progress and checks file references before reclaiming space.

## [7.27.6] - 2026-12-28

### Fixes
- Leave and removal notices use the signed invitation batch when available. A read failure is logged and no longer generates duplicate notices.

## [7.27.5] - 2026-12-28

### Fixes
- Reconnecting members can receive signed leave notices. Older removal notices cannot delete a newly rejoined group.
- Group history and file transfers check sender identity. Group controls, message input and scrolling have been updated.

## [7.27.4] - 2026-12-28

### Fixes
- When a verified group key arrives before its roster, a delayed copy of the older roster can no longer replace that key during recovery.

## [7.27.3] - 2026-12-28

### Fixes
- Joining a group, requesting history and reconnecting now use the same pending sync marker. Reconnect errors release the database lock before logging.

## [7.27.2] - 2026-12-27

### Fixes
- The release notes now include English summaries of the recent group protection and recovery changes.

## [7.27.1] - 2026-12-27

### Fixes
- Group cleanup failures now leave a diagnostic record. A missing leave proof returns an error instead of closing the app.
- Older image messages can use the fallback preview again.

## [7.27.0] - 2026-12-27

### New and improved
- Updated devices can establish mutually confirmed encrypted TCP sessions. Group details show the protection status and let you check again when it is unknown.
- Owners approve membership and administrative changes in signed groups. Reconnecting members can recover keys and history. Pending removal notices follow ownership transfers.
- Transfers stop when a participant loses access. Late key updates no longer replace newer rosters, and history sync only reports completion after saving its status.
- Membership notices are deduplicated. Files retain their display names, and media previews, search and desktop scaling have been improved.

## [7.26.0] - 2026-12-18

### New & improved: large emoji, dialog/splitter polish and stability
- **Large emoji messages**: a message containing only 1–3 emoji tokens and no text now renders as 3em emoji without a bubble; four or more, mixed text, quoted content and bot messages stay unchanged. Height estimation shares the renderer's rules; narrow layouts with the largest font shrink proportionally instead of wrapping, and large emoji no longer pollute the shared text-column measurements.
- **Dialogs and profiles**: desktop dialog cards now share padding, title line-height and footer spacing, with confirm/edit/import/remind actions pinned to the footer. Mobile fullscreen dialogs now render their footer, restoring Share, Help and Release Notes actions and aligning content with the back button. The self profile keeps Send Message, exposes selectable IP/device ID values, and no longer draws a duplicate divider for self/non-friend profiles.
- **Splitters and keyboard access**: the main and task-board splitters now have full hit areas, arrow/Home/End resizing, double-click reset and live \`aria-valuenow\`, with a layer above the composer. \`Alt+←\` no longer both resizes and navigates, and interrupted drags or unmounts clear global cursor/selection styles.
- **Input and list alignment**: the chat composer uses consistent card padding, with the toolbar, quote, image and code bars aligned to the text's optical column; the group files list restores the dialog's inset and symmetric hover spacing.

## [7.25.0] - 2026-12-18

### New & improved: long-text folding, search highlighting and interaction polish
- **Long-text folding**: added ClampedText, which defaults to 3 / 5 / 7 lines by importance with an Expand / Collapse control at the end; applied to task descriptions, replies and history, favorite bodies and merged-forward items, group announcements, logs and forwarding lists.
- **Search keyword highlighting**: added HighlightText to mark matched text in contacts, favorites, add-friend, group member, forward target, task attribute, @-mention, shared directory and history search results; rendering goes through the template, with no new v-html sink.
- **Task board**: the local-only marker is now a private Undone / Done classification with a lock and clear local-only wording; already marked terminal tasks can still be unmarked; the whole task row opens details; descriptions start at 6 lines and cap at 8 before scrolling inside; filter wrapping and coarse-pointer targets were fixed.
- **Dialogs and chat**: add-friend has a fixed content height and a stable first-discovery order; group announcement, group member, create-group and add-friend dialogs use the unified Apple HIG styling and confirm dialogs; the full-text modal has a fixed height; pasting into the composer scrolls the caret into view; the announcement banner and help dialog are more compact.
- **My Network and contacts**: the topology list supports filtering, search and theme following, with loading and stale hints; contact search highlights matched keywords, a group-member hit opens the group chat and a friend hit opens the profile.

## [7.24.0] - 2026-12-17

### New & improved: global search, unified inputs and task reply deletion
- **Unified search field**: the conversation list, favorites, runtime logs, forward target search, add-friend search, share panel and global search now share \`SearchField\`: consistent search icon, clear button (focus returns to the input), no queries or accidental Enter submissions during IME composition, and consistent arrow/Enter/Esc behavior. Inputs now use \`.gosslan-field\` for resting/hover/focus/error borders, and hover no longer overrides the focus border.
- **Conversation list search**: the chats view shows lightweight suggestions while typing (conversations/people/favorites/tasks, up to 8) and local recent searches (up to 8, removable individually or cleared in bulk). Clicking a suggestion opens the conversation or favorite directly; ↑↓ selects, Enter opens, and Esc closes the dropdown first, then clears the keyword. The clear button returns focus to the input.
- **Global search dialog**: added scope segments (All / Messages / People / Favorites / Tasks) with hit counts, recent searches on an empty query, and Enter opens the highlighted item or the first local hit for the current scope without ever opening results from a previous debounced keyword. Local hits and message search share the debounced keyword but highlight independently. Sender/date filters and Clear Filters remain, and sender options refresh from the unfiltered result even when a sender is selected.
- **Task reply deletion**: authors can delete their own task replies from the task detail view (with confirmation). The backend reuses the \`todo_reply\` channel to send a \`deleted=true\` tombstone; receivers hide the original reply only when the tombstone author matches (forged tombstones are ignored). No new wire message kind is added, and older clients that ignore empty-text tombstones still show the original reply. Deletions do not notify, deleted replies can no longer be replied to, and reply-target hints clear automatically when the referenced reply is removed.
- **Self-chat deletion**: right-clicking or long-pressing a self-chat message now offers Delete Message directly (with confirmation) instead of requiring multi-select. Single delete, multi-delete and conversation-delete dialogs/copy use self-chat wording (no more "still visible to others"). The confirmation captures the original conversation so switching chats cannot delete from the wrong in-memory conversation.
- **Release notes dialog**: the desktop content area now has a fixed height (\`min(360px, 100vh - 240px)\`); version tabs and version info stay fixed while the body scrolls independently, switching versions scrolls back to the top, and the card height no longer jumps between releases. Duplicate horizontal inset on desktop was removed; mobile keeps full screen with its bottom button.
- **Conversation list footer**: Task Center and My Tasks are now matching rounded pill buttons with count bubbles next to their labels (no standalone separator dot). Labels collapse by container width (\`<340px\` hides My Tasks text, \`<290px\` hides Task Center text, \`<240px\` hides the version), so narrow sidebars no longer overflow and hover backgrounds stay inside the footer.
- **Auto-growing textareas**: a shared \`useAutoGrowTextarea\` grows task descriptions (unbounded, never internally scrolled), task action notes/replies/announcements (2–6 rows) and share text (3–6 rows) with content, only enabling internal scrolling past the cap; programmatic fills (switching drafts/replies/share text) re-measure as well.
- **Shortcuts and submission**: ⌘K / ⌘F / the native menu Search now open the global search page directly when the left search field is unavailable (favorites page, links view, mobile chat page) and focus the left field when it is available. Multi-line inputs such as task action notes support \`⌘/Ctrl+Enter\` submission with shortcut hints and \`aria-keyshortcuts\`.

## [7.23.1] - 2026-12-17

### Fixes
- **Bot credential safety**: the bot HTTP client no longer follows redirects, and connection/pull/revoke/delete error text strips URLs containing \`client_token\` so tokens never reach logs or UI messages.
- **Window recreation**: auto-approval and external-share failure notices that arrive while the main window is being recreated are queued and delivered once the frontend is ready; the watchdog re-arms its missing-heartbeat observation after a recreation instead of staying blind after the boot check has been consumed; auto-approval no longer steals focus and only emits a toast when the main window still exists.
- **macOS windows**: re-focusing a rounded, transparent window no longer paints the opaque theme background over it; external-link navigation shortcuts are registered only while the link window is focused and no longer override main/settings window shortcuts.
- **Messages and notifications**: the message list uses a shallow watcher plus an explicit revision that bumps on Ack, cancel, failure and status changes; backfilled todo events judge staleness by the sender's original timestamp; auxiliary windows no longer duplicate system notifications or strong reminders; the todo reminder dedupe state is no longer pruned for groups whose task rows have not loaded yet.
- **Group tasks**: blocked tasks that admins/owners can decide now count toward the conversation badge; the legacy row action "Complete task" uses a status patch instead of the v2 action gate; reviewer field locking matches backend permissions and replaced reviewers no longer receive the "waiting for your review" notice; due-date/reassignment notices include removed members; the group tasks window preserves the pending focus target when loading fails.
- **Task details and images**: switching tasks or replies prevents stale callbacks from overwriting the new task; reply submission guards against double clicks/re-entry; todo image thumbnails stop retrying and pulling from peers after unmount or image change; the "ready for QA" marker migration guards against re-entry.
- **Images and CSP**: HEIC conversion and copying legacy data-URL images decode locally instead of calling \`fetch(data:...)\`, which strict CSP blocks.
- **UI details**: message tip rows are keyboard-focusable and clicking blank space in the message area no longer jumps the reading position to the newest message; the shared directory renders in tree order, debounces history search and isolates per-event loading state; clearing favorites search refocuses the input; the mobile My Tasks scroll area fills the screen; UI scale stays in sync across windows; Option-based shortcut keys use physical key codes on macOS; unmounting a popup releases its global exclusivity claim.

## [7.23.0] - 2026-12-17

### Improvement: My Tasks, Contacts, Favorites and External Links redesigned to Apple HIG standards
- **My Tasks**: the dialog now uses grouped list cards with section titles and counts, 44pt rows, inset dividers and trailing disclosure arrows; it opens full-screen on mobile. The unused chevron after the Transfer queue entry in the conversation list footer was removed.
- **Contacts**: clicking a friend (including friend and group-member hits in the contacts search dropdown) now opens the profile page instead of entering the chat; “Start chat” from the context menu still opens the conversation directly. The profile page uses a centered large avatar, name, online status and connection summary, a grouped info card with inset dividers and a separate destructive Delete Friend row; list avatars are now 36pt.
- **Favorites**: the search field gained a search icon and clear button, the type filter now looks like a segmented control, list rows use a two-line title + time/summary layout, the detail body is card-based, and the bottom action bar uses 44pt toolbar rows; the empty detail pane has an icon and hint.
- **External Links**: the toolbar now uses the shared primary/secondary buttons, rows have icon tiles and two-line text, and edit/delete targets are larger. The built-in link window keeps its native system title bar, and its navigation menu now has standard shortcuts (Back/Forward \`⌘/Ctrl+[\` \`]\`, Reload \`⌘/Ctrl+R\`, Copy Address \`⌘/Ctrl+Shift+C\`, Open in System Browser \`⌘/Ctrl+Shift+O\`).

## [7.22.1] - 2026-12-17

### Fixes
- **Image preview on desktop always uses the standalone preview window**: narrow desktop windows (≤767px, mobile layout) were misclassified as mobile, falling back to the in-app overlay; maximizing and restoring the window then flipped the host to the standalone window. It now branches on platform identity, so desktop keeps using the single standalone preview window at any window width.
- **Group task help is now a dialog**: opening the “?” help (or the first-run help) shows a modal dialog (full-screen on mobile) instead of an inline card that took space from the task list, so the list stays fully usable in short or narrow windows. The close button, Esc, overlay clicks and focus return are handled by the shared dialog shell.

## [7.22.0] - 2026-12-16

This release also includes the shared-directory archive download fixes and the Apple-standard redesign of the shared files dialog added after v7.21.4.

### Improvement: settings redesigned to Apple HIG standards
- **Information architecture**: the mobile settings root now has a standalone account row (Profile) plus three groups: Preferences, Network & Data, and Extensions & About. Duplicate headers such as "Network → Network" and "About → About" are gone, and every row has a leading icon shared with the desktop sidebar.
- **Desktop settings window**: the title follows the current pane (e.g. "Settings — Appearance"); reopening restores the last viewed pane unless an explicit deep link takes priority; the misleading "Saved automatically" footer and redundant sidebar copy were removed.
- **Touch and controls**: tappable mobile rows now have a 44pt minimum height; row divider indentation aligns with the content leading edge; hand-written outline buttons in Notifications, Files, Storage, Network and Updates now use the shared button components.
- **States and confirmation**: selected states for chat bubble presets, backup scope and update sources now add a check mark or radio dot instead of relying on color alone; revoking/removing authorized apps and removing cross-subnet addresses use confirmation dialogs; storage stats show a placeholder while loading; export and import backup passphrases are stored separately.
- **Integrations**: authorized apps, external sharing and integration guides now use consistent grouped settings cards and rows.
- **Narrow Windows/Linux windows**: full-screen overlays (settings / logs / links / profile) in the mobile layout now start below the custom title bar, so the Back button is no longer covered.

### Also included since v7.21.4
- **Shared directory archive downloads**: archive error-code recognition, a wait watchdog and cross-session guards; fixed the macOS 27 system save-panel crash by saving archives directly to the app's receive folder with preparation, real progress, saved path and retry states.
- **Shared files dialog**: redesigned to Apple standards with top-level segmented tabs ("Shared files / Downloads"), a recursive directory tree with GitHub/VSCode-style expansion and keyboard navigation.

## [7.21.4] - 2026-12-16

### Fix: macOS traffic lights no longer jump vertically while resizing the window
- **Fixed native position**: the close / minimize / full-screen buttons now stay at the standard AppKit position (button center 16pt from the top of the window) instead of being repositioned to the center of the 40px custom title bar. Dragging a window edge no longer makes them flicker between the standard position and an offset one. The main window and the settings / logs / group tasks / preview windows are identical after first show, resize, fullscreen and hide/restore.

## [7.21.3] - 2026-12-16

### Improvement: unified macOS window chrome and concentric corners
- **Window corners**: the main window and the settings / logs / group tasks / preview windows now share a 20px corner radius that is truly concentric with the 28px avatar cluster at the top-right (d + r = R). Corners now use Apple's continuous corner curve (squircle) for a smoother transition; the 1-2px outside the corner is transparent so the system shadow remains intact, and only public AppKit APIs are used (no \`macos-private-api\`).
- **Traffic lights**: the native traffic lights are re-centered vertically for the 40px title bar (20px from the top), fixing auxiliary windows snapping back to the default position on first show (about a 9px height difference from the main window). The green button is explicitly disabled on non-maximizable windows such as settings and logs.
- **Window background**: initial/fallback colors now come from \`--gosslan-app-bg\` (light \`#f1f2f6\` / dark \`#141517\`), and the logs window now gets the same rounded corner and background handling.

### Improvement: unified shadow standard
- **Elevation tiers**: shadows now follow Apple-style "elevation only" semantics via tokens — in-flow chrome (title bar / sidebar / settings nav / bottom tab bar) casts no outer shadow and relies on its 1px inner ring and tonal separation (removing the stray shadow below the chat title and at the bottom); floating layers (menus / popovers / emoji picker / toasts / alert banners) and modals (dialogs / image preview) use lighter, softer shadows; small controls (switch knob / slider thumb / selected segment) use a dedicated minimal control shadow.
- **Cleanup**: menus no longer stack a second shadow, and the add-reaction button beside messages, new-item buttons, settings cards, log floating buttons and others drop colored glows or oversized shadows, with duplicate shadow utilities consolidated into the surface / control tokens.

### Improvement: group task window hierarchy and collapse feel
- **Top hierarchy**: the primary view tabs use a macOS segmented-control look, secondary filters are compact outlined chips (with the stage selector on the right), and the two stacked hairline dividers were removed; the task list now leaves 12px of breathing room below the controls.
- **Group headers**: the status bar that no longer aligned after insetting was removed, and the disclosure chevron moved to the trailing edge; collapsing now rotates a single chevron, uses a background-only press state, and animates height on expand/collapse (reduced-motion switches immediately).
- **Detail action bar**: removed the negative right margin so both sides of the action buttons share the same content baseline as the detail fields.

### Fixes
- **Window recreation**: the fallback background color when recreating the main window now reads the shared token (old \`#edf1f6\` -> \`#f1f2f6\`); tray / notification / menu intents queued while the window is gone are consumed only by the main window, so auxiliary windows (e.g. "Rebind events" in settings) can no longer swallow them.
- **Build warnings**: desktop builds without Bluetooth gate the \`dead_code\` warnings by feature, and Android now passes with 0 warnings after adding the two missing \`dead_code\` annotations in \`pending_ui\`.

## [7.21.2] - 2026-12-16

### Improvement: reclaim WebView processes when closing to tray, rebuild the main window on return
- **Close to tray**: closing the main window now hides it and destroys the whole WebView process tree (on Windows the WebView2 renderer, GPU, network, storage and crashpad child processes all exit) while the host process keeps running messaging, discovery, notifications and file transfers. Idle tray memory drops from hundreds of MB of browser processes to the host process alone (measured around 15-24 MB on this machine); previously only the window was hidden and the WebView stayed resident.
- **Return**: the tray icon / "Show main window", clicking a system notification, a second-instance launch, deep links (sharing and device authorization) and macOS Dock/menu actions all recreate the main window on demand with the same parameters and restore its size and position; the reloaded frontend restores the last conversation, drafts and unread counts, and replays UI intents received while the window was being recreated. Unread badges, tray menus, notifications and background transfers keep working.
- **Watchdog**: renderer heartbeat checks pause while the main window is reclaimed, so the missing window is no longer reported as an unresponsive UI; probes and heartbeat baseline resume after the window is recreated, so load time is not mistaken for a hang.

## [7.21.1] - 2026-12-16

### Fix: group task list no longer squeezed out in short windows
- **Group task board**: in narrow/short windows (e.g. 360x640) the "?" help card auto-expanded on first open and pushed the task list to nearly zero height (Windows production smoke measured \`clientH=34\` -> 0, so rows were visible but the list could not scroll). The list now keeps a floor height, the help card can shrink and scrolls internally, and both the task list and task details stay scrollable in short windows.

### Fix: undo protection for local Pending QA marks
- **Pending QA marks**: undoing a mark now writes a tombstone instead of deleting the key, and a change generation counter was added; migration re-checks the legacy key and the per-item keys before writing and compares the generation afterwards, rolling back its own writes, so a stale aggregate snapshot held by another window can no longer resurrect an undone mark.

### Improvement: failure evidence in the Windows production smoke
- **Smoke**: when the scroll container cannot be found or does not overflow, it now records the window size, \`is-mobile\`, the current window label, the counts of \`.gosslan-dialog-page\` and \`.gosslan-os\`, the \`scrollHeight\`/\`clientHeight\` of every candidate scroll area, the number of task rows and whether the first/last seeded tasks are in the list, and uploads a screenshot plus a DOM snapshot; the timeout is also recorded as an explicit failed check, so a step can no longer fail while the report still shows "27/27 checks passed".

## [7.21.0] - 2026-12-16

### Fix: local Pending QA marks no longer overwrite each other across windows
- **Pending QA marks**: each mark is now stored independently (one local key per user + group + task), so two windows marking different tasks no longer overwrite each other. Data written by older versions is migrated on first open; the old data is removed only after every mark is persisted and read back, and marks stay visible, revocable and isolated per user during the migration. Entries are cleaned up when a task is permanently deleted or settings are reset, and are never removed while the group is offline or task data is not ready. When local storage is unavailable the app reports the failure and leaves existing marks untouched.

### Improvements: relayed cache replays are no longer treated as live messages
- **Origin detection**: when a relay replays cached group messages to a member that joins later, it now attaches a verifiable relay-replay proof bound to the message, the original sender, the signer and the replay state. Receivers only trust a proof signed by the currently authenticated link peer and treat such deliveries as backfill even when the original sender marked them live. The proof is re-signed on every hop; an invalid or tampered proof is simply ignored and never drops a message or breaks the link. Older clients ignore the new field and keep the previous behavior; no database migration and no protocol version bump.

## [7.20.0] - 2026-12-15

### New: in-app release notes dialog, read-receipt color and group task help
- **Release notes**: added an in-app Release Notes dialog (Settings → About → Release Notes) showing Chinese/English notes per the UI language (English sections fall back to Chinese section by section). The notes body is lazily loaded only when an upgrade is a candidate, so it stays out of the initial bundle. It auto-opens once after an upgrade; while loading, if a permission dialog, share dialog, crash notice or unfocused/hidden window blocks it, it does not open and does not mark as seen, retrying once in the same cycle when the blocker clears. Seen is written only when the user actively closes it.
- **Read receipts**: the single-chat read double-check uses a dedicated read color (follows the theme hue for colorful themes, falls back to system blue for gray/near-gray themes) with a thicker stroke and a small top-right dot, so delivered vs read is distinguishable without relying on color alone.
- **Group task help**: the group task board gains a "?" help card explaining owner, reviewer and creator roles and the flow; it auto-expands on first open and remembers that, and Esc / close only dismisses the card.

### Improvements: touch targets, task list density and My Tasks accessibility
- Small buttons under coarse pointers (board create / "?" / tabs, dialog back and close, detail tool keys, receipt cancel and resend, status pill) now have 44×44 hit targets without adjacent controls misfiring.
- Narrow windows / single column condense board rows to owner + due date; reviewers, created/terminal times, related date and auto-archive hints move into details; legacy rows stay unchanged.
- My Tasks row accessible names include group, stage, role and due date; action reason dialogs mark required fields and disable cancel/close while busy to avoid losing input.
- Group task copy unified to "owner" (no mixed "main owner").

### Improvements: board views, stage actions and personal Pending QA mark
- **Board views**: "For me" is the default view (tasks related to me, including v2 unclaimed tasks a member may take), switchable to "All tasks" (all active tasks, not hidden by role); "Archived" stays a separate entry; "Created", stage and local "Pending QA" are secondary filters and all previous filter semantics remain reachable.
- **Collapsible groups**: stage/status group headers are accessible toggle buttons (keyboard operable, \`aria-expanded\` and count kept); collapse state lasts only for the current board session and groups start expanded.
- **Row stage actions**: the row-end does not use a single complete check that could bypass review — it shows Take / Submit for review / Approve / Decide / Complete according to stage and permissions; legacy tasks keep direct completion labeled "Complete task"; no action button is shown without permission or for terminal tasks.
- **Personal Pending QA mark**: a local TodoList-style check meaning "my own development is done, not yet submitted for QA/release". Visible only to the current user on this device, one-click reversible; does not change shared task status, send group events, trigger notifications or change pending counts; cleared on permanent task deletion or settings reset. Adds an independent filter with an explicit empty state.

### Improvements: mobile UI scale and dark selected-row contrast
- **Mobile UI scale**: mobile (Android / iOS) hides the "Interface size" setting and runs at 100% (ignores a previously stored scale preference without deleting the key, so desktop windows keep using it); font size settings remain available; desktop UI scale behavior is unchanged.
- **Dark selected-row contrast**: the dark secondary text token (\`--gosslan-text-2\`) is now solved against the lightest surface it actually sits on (selected row), so the conversation list selected-row preview meets the internal APCA threshold; first-paint script and receipt-read color stay in sync and the palette probe passes all checks.
- **Protocol (optional extension)**: messages gain an optional delivery-origin tag (\`delivery_origin\`: \`live\` / \`replay\`, with an independent signature on gossip envelopes) to distinguish live sends from outbox replays; old clients ignore the new fields, missing values keep the old behavior, no database migration and no change to notification toggles / DND / currently-viewing policies.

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
