# Gosslan UI Component Map (reference)

> Repository-root relative paths. This is a navigation/contract aid, not a substitute for reading the component and its guards.

## Shared layer (`src/components/ui/`)

| Component | Use for | Important constraints / current state |
|---|---|---|
| `PrimaryBtn.vue` | Main action | Uses `--gosslan-primary-active` + `--gosslan-on-primary`; no `loading` prop yet (P1 in `ui-plan`). Do not create a new primary-looking button. |
| `SecondaryBtn.vue` | Cancel/close/secondary | `variant="outline"` is the weaker secondary tier; hand-written cancel buttons are guarded. |
| `DangerBtn.vue` | Destructive action | Do not make destructive the default/Enter action; pair with Cancel in confirmations. |
| `ConfirmDialog.vue` | Yes/No or danger confirmations | Built on `BaseModal`; supports busy, custom footer, title/body/items/notes; use instead of a bespoke confirm modal. |
| `BaseModal.vue` | Modal shell | Handles Reka Dialog, focus return, Esc/back layer, portal, safe top, scroll container, footer. Do not duplicate shell logic. |
| `SearchField.vue` | Search input | Has its own contract/probe; do not assume it replaces general text fields. |
| `SegmentedControl.vue` | 2–7 mutually exclusive choices | Reka RadioGroup-based; use for option sets, not arbitrary tabs without semantics. |
| `SettingsSelect.vue` | Settings/form dropdown | Reka Select with trigger/popup; avoids native select. |
| `OverlayScroll.vue` | Scrollable region | Custom native-DOM scrollbar retained for CSP and cross-platform stability; no new scrollbar implementation. |
| `StateBlock.vue` | Empty/error/loading/retry blocks | Keep accessible titles/status; stable dimensions. |
| `Spinner.vue` | Inline loading indicator | Decorative vs labelled depending on context; respect reduced motion. |
| `Icon.vue` + `iconRegistry.ts` | All icons | Components must use `<Icon name="...">`; registry is the only Lucide import site. |
| `CharCounter.vue`, `ClampedText.vue`, `HighlightText.vue`, `MarkdownText.vue`, etc. | Content rendering helpers | Reuse for truncation/highlight/markdown/emoji behavior; avoid recreating parsing/truncation logic. |
| `NaiveRoot.ts`, `naiveTheme.ts` | Removed 2026-12-31 | Already deleted together with the `naive-ui` dependency and boot Provider wrapper; no Naive widgets were in use. Do not reintroduce Naive controls or a runtime-injected scrollbar library. |

Also inspect existing feature-backed patterns before adding a general component: `src/components/chat/MessageComposer.vue` (mention popup/toolbar), `src/components/group/` or `GroupTasksBoard.vue` (pickers/task actions), `src/components/settings/` (toggles/fields), `FavoritePanel.vue` (record editing/previews), `src/components/message/ImageLightbox.vue` + `src/components/window/PreviewWindow.vue` (global image viewing).

## Reusable state and interaction patterns

- **Pending action**: disable the triggering controls, expose `aria-busy`/status, keep an escape/retry path; do not close a dialog on a failed submit. Shared button loading is planned (P1); until then follow the existing per-component pending pattern and keep spinner/label consistent.
- **Focus return**: dialogs/menus/popovers restore focus to their opener; Reka FocusScope / `BaseModal` already handle the shell in most cases. Do not add manual focus traps that fight them.
- **Keyboard**: do not intercept keys that belong to IME/input; use existing IME guards (`useImeEnterGuard`) for Enter-to-submit in fields; Esc/Arrow keys must respect nested layers.
- **Touch**: use `tap-safe` / `coarse:` appropriately; do not remove touch hit expansion to fix spacing. Do not let expanded hit areas overlap adjacent inputs/controls (see composer toolbar case in the UI audit).
- **Mentions/popovers**: visual highlight alone is not accessible state; if implementing a listbox, follow the Reka/WAI-ARIA pattern or reuse an existing primitive.
- **Draft persistence / heavy input**: composer stores drafts on input; do not add more synchronous whole-draft work per keystroke without measurement. Keep 50k-char edge cases in mind.

## Current consistency gaps (as of 2026-12-31; see `docs/ui-plan.MD` §2.4)

- Primary-look raw buttons remain outside `PrimaryBtn` in several files (e.g. `MemberCardBody.vue`, `TodoDetailFields.vue`, `ChatWindow.vue`). Do not add more; migrate in bounded batches after adding a guard.
- No shared `TextField`/`TextArea` yet; ~29 raw inputs/6 textareas. Use `.gosslan-field` only as the documented fallback, or land the shared primitive as part of a planned batch.
- `SettingsToggle` lives under `settings/`; Bot DND uses a native checkbox; `SharePanel`/`ResetSection` have hand-written checkbox/radio. Prefer Reka/shared controls when touching them; record exceptions.
- No shared Tooltip yet; 563 `title=` attributes. Keep `title` for truncation; add Tooltip only for icon-action hints in a planned batch.
- Shared buttons lack a `loading`/`aria-busy` contract; do not normalize this by adding more local Spinner markup; follow the existing pattern until the shared API is added.

## Exceptions: acceptable vs not

Acceptable (still verify): full-screen image/emoji/action-sheet/lightbox shells, dense icon-only or list-row buttons, multiline raw textareas/editors, business-specific fields (mention/code/markdown), `title` truncation fallbacks, direct Reka composition styled through shared menu/popover classes.

Not acceptable without an explicit recorded exception: a new modal shell, a second image viewer, a second button family, hand-written cancel/danger/outline button styling, native selects, direct Lucide imports, raw palette colors/literal radii, or a new scrollbar implementation.

## Escalation

If the correct shared component does not exist and adding it is outside the task's scope, stop and report: the gap, the fallback used, affected files, the follow-up needed, and why the fallback does not silently become a second standard. Major interaction/visual changes require user confirmation; do not ask about decisions already settled in `docs/design-guidelines.md` or `docs/ui-plan.MD`.
