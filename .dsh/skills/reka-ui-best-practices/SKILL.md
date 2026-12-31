---
name: reka-ui-best-practices
description: Use when implementing, changing, or reviewing interactive controls built on Reka UI in Gosslan — Dialog, AlertDialog, DropdownMenu, ContextMenu, Popover, HoverCard, Select, Combobox, Switch, Slider, RadioGroup, Toast, Tooltip, FocusScope, or similar primitives; triggers include keyboard/focus/portal/ARIA problems, nested overlays, controlled-state or empty-value bugs, searchable pickers, CSP-safe styling, or version-specific Reka API questions.
---

# Reka UI Best Practices — Gosslan

## Overview

Reka UI provides **unstyled, accessible Vue primitives**; it does not supply Gosslan's appearance or product behavior. Use it to get keyboard interaction, focus management, portals, collision positioning, dismissal and ARIA wiring right; keep styling, tokens, i18n, business rules and high-level shells in Gosslan's own layers.

Gosslan currently installs **reka-ui 2.11.0**. The upstream docs may describe a newer release. Verify the installed exports/APIs before writing code, and read the relevant docs rather than recalling Radix/React or Radix Vue APIs.

## When to Use / Not Use

Use when:

- Choosing or implementing a Reka primitive for a new or changed control.
- Debugging keyboard, focus, outside-click, Escape/back-layer, ARIA, portal, z-index, or selection state in a Reka-based component.
- Adding a searchable picker, menu, popover, switch, slider, radio group, toast, tooltip, dialog, tabs/accordion/collapsible.
- Reviewing a Reka change for version drift, controlled/uncontrolled mistakes, empty-value bugs, or CSP/runtime-style violations.

Do not use this skill to justify:

- Replacing simple native text inputs/textareas with Reka, or wrapping every HTML element.
- Adding a second modal/menu/lightbox shell when `BaseModal`, `ConfirmDialog`, `ContextMenu`/dropdown wrappers, `ActionSheet`, `ImageLightbox` or `OverlayScroll` already own the behavior.
- Introducing a new dependency or a full UI kit. Reka is already the chosen primitive layer; no heavier UI library is approved by default.
- Replacing deliberate native `title` tooltips/truncation fallbacks with a styled Tooltip everywhere.
- Copying upstream v2.13 examples blindly when the installed 2.11 exports/behavior differ.

Read `gosslan-ui-standard` for component/token/i18n/verification rules; this skill focuses on Reka composition and behavior.

## Project Context (apply before coding)

1. **Installed version/exports**:

   ```bash
   node -p "require('./node_modules/reka-ui/package.json').version"
   node --input-type=module -e "import * as R from 'reka-ui'; console.log(Object.keys(R).sort().join(','))"
   ```

   Confirm the specific `Root/Trigger/Portal/Content/Item` symbols exist. `reka-ui` 2.11.0 has `Combobox*`, `AlertDialog*`, `Tabs*`, `Accordion*`, `Tooltip*`, `ToggleGroup*`, `Checkbox*`, etc. Do not assume a `CommandRoot` (repo matrix says v2.11 has none).

2. **Existing Gosslan implementation**: search first for `BaseModal`, `ConfirmDialog`, `ActionSheet`, `ContextMenu`, `SettingsSelect`, `SegmentedControl`, `SettingsToggle`, `ToastHud`, `ImageLightbox`, `MessageComposer`, `ChatSearchDialog`, `TodoPickField`, `TodoAttrField`, `MemberCardPopover`. Reuse their composition, portal/z-index, focus and CSS conventions.

3. **Official docs** (read the page for the primitive and these guides):

   - https://reka-ui.com/docs/overview/getting-started
   - https://reka-ui.com/docs/overview/accessibility
   - https://reka-ui.com/docs/guides/styling
   - https://reka-ui.com/docs/guides/composition
   - https://reka-ui.com/docs/guides/controlled-state
   - https://reka-ui.com/llms.txt (LLM-oriented index)
   - https://www.w3.org/WAI/ARIA/apg/patterns/ (behavior ground truth for the pattern)

4. **Design/accessibility constraints**: tokens/CSS only (`--gosslan-*`, shared `.gosslan-menu*`/`surface-float` classes), CSP `style-src 'self'`, z-index ladder in `BaseModal.vue`, safe areas, `tap-safe`, reduced motion, zh/en i18n. No runtime `<style>` injection.

## Primitive Selection (quick rules)

| Need | Primitive / Gosslan home | Do not use / notes |
|---|---|---|
| Modal dialog / confirm | Existing `BaseModal` / `ConfirmDialog` (Reka Dialog underneath) | Do not add a new `role="dialog"` shell or a parallel AlertDialog path. `DialogTitle` is mandatory for accessible name; `ConfirmDialog` handles danger/busy/footer. |
| Destructive/blocking confirm | `ConfirmDialog` with danger + explicit click | Do not make destructive the default/Enter action. |
| Action menu / right-click menu | Existing dropdown menu wrapper / `ContextMenu` (uses `DropdownMenuRoot` with virtual reference) | No hand-rolled `role=menu`/keyboard/outside-click. `:modal="false"` when nested in a Dialog/search surface (see pitfalls). |
| Rich anchored content / picker | `PopoverRoot` + `PopoverContent` + `PopoverPortal` | Use floating-ui positioning; do not hand-calculate `absolute` positions; `hide-when-detached` where appropriate. |
| Hover preview | `HoverCard` | Sighted hover only; never sole carrier of essential info; touch needs an explicit trigger. |
| Finite option list | `Select` (via `SettingsSelect` or a purpose-built shared wrapper) | No native `<select>` (guarded). Item values must not be empty/null; use a sentinel and map on emit. |
| Searchable select / typeahead | `Combobox` (or an existing search input + listbox if no primitive fits) | `ComboboxItem` throws on `value=""`; use sentinel values. `ComboboxTrigger` defaults to `tabindex=-1` and English `aria-label` — override for your trigger. |
| Toggle / switch | `Switch` via `SettingsToggle` (moving to `ui/`) | Preserve `label`, pending/disabled semantics; do not use native checkbox as a visual switch without a recorded exception. |
| Single choice segment | `SegmentedControl` (`RadioGroup`) | 2–7 choices; use for option sets, not unrelated navigation. |
| Slider | Reka Slider pattern (`ChatStyleSection` is the current example) | Keep aria-valuetext/step/controlled value; verify keyboard arrows/Home/End. |
| Toast | Existing `ToastHud` / `toastManager` / Reka Toast | Do not add another provider/viewport; don't add a global Esc handler that swallows panel Escape (a real regression in this repo). |
| Tooltip | Native `title` for truncation/fallback; a shared Tooltip only for icon-action hints when introduced | Touch has no hover; tooltip must not contain essential info. Do not blanket-replace `title`. |
| Focus trap/return | Reka `FocusScope` / Dialog/Popover internals; `BaseModal` handles dialog return | Do not add a second manual focus trap; do not steal focus on open unless the pattern requires it. |
| Presence/animation | CSS `data-state`/`data-side`, shared transitions | Do not use runtime-injected style tags; avoid disabling a transition due to missing `data-state` hooks. |
| Tabs/Accordion/Collapsible/ToggleGroup/Checkbox | Available Reka primitives; use when a real product need appears | No need to add them speculatively; no hand-written ARIA when the primitive fits. |

## Composition and Behavior Rules

1. **Compose the full primitive tree.** Keep `Root → Trigger → Portal → Content → Item/Group` intact; items belong inside their group where the pattern defines one; keep labels/titles connected. Read the component page for the exact required parts.
2. **`asChild` is for composition, not a wrapper shortcut.** Use it to put Reka behavior on an existing button/pill; preserve `$attrs`, refs and events; do not end up with nested interactive elements. Verify trigger defaults (tabindex, ARIA label, type) are still appropriate after cloning.
3. **Controlled state in Vue**: use `:open`/`@update:open` and `:model-value`/`@update:model-value` as the repo does; do not port Radix React's `checked`/`update:checked` or React prop names. Pick controlled or uncontrolled explicitly; avoid fighting the primitive's internal focus/selection state.
4. **No empty-string/`null` option values.** For optional/“auto”/“none” states, map to a non-empty sentinel value (the repo's font-default work already hit this), and translate back on select/open. `ComboboxItem` throws on `value=""`; `SelectItem` empty-value behavior has also bitten this repo.
5. **Portal + shared classes.** Put floating content under `Portal`, style it with shared `.gosslan-menu`/`surface-float` or token utilities, and keep it within the z-index ladder documented in `BaseModal.vue` (Dialog 65; menus/popovers up to 80; title bar 85; toast 90). A new fixed overlay must respect window safe top and nested-layer rules.
6. **Nested layers are the hard part.** Use `:modal="false"` for menus/popovers that must let focus reach a search input or coexist inside a Dialog/search surface (existing `ChatSearchDialog`, `ContextMenu`, `TodoPickField`, `TodoAttrField` precedents). Do not blanket-set it on modals. Verify Escape closes only the top layer, outside click goes to the right layer, focus does not jump out, and the parent dialog remains usable.
7. **Focus behavior follows the pattern.** Dialog traps focus and returns it on close; Popover/Combobox focuses the right input/trigger and restores focus; menus use roving focus; `FocusScope` handles loop/trapped/auto-focus. Do not manually `focus()` the whole page, add hidden focus sentinels, or prevent close-auto-focus unless a concrete bug requires it (existing `@close-auto-focus.prevent` usages are evidence-backed).
8. **Keyboard and IME.** Support the documented Arrow/Home/End/Enter/Space/Escape/Tab behavior for the primitive. Do not intercept keys while IME composition is active; reuse `useImeEnterGuard` for Enter-to-submit fields. Do not use global Escape handlers that break inner dialogs/popovers.
9. **Empty/loading/error states.** Render real options only inside the listbox; show loading/empty/no-match as a status outside option roles, with a live region where appropriate. Disable or close safely if data disappears; keep focus on a valid element. Never render a fake option to carry a message.
10. **Accessible names and state.** Give every trigger/input/list an accessible name; expose current selection, disabled, invalid, busy and expanded state via the primitive's ARIA or documented attrs. Do not rely on color/icon alone; icon-only controls need labels.
11. **Styling states through data attributes.** Use `data-state="open|closed|checked|..."`, `data-side`, `data-highlighted`, and shared classes; avoid ad-hoc JS style toggles. Respect reduced motion. No `backdrop-filter` experiment on overlays (repo surfaces guard).
12. **Do not duplicate a shell or ability.** If BaseModal, ConfirmDialog, ContextMenu, ActionSheet, ImageLightbox, Toast or OverlayScroll already owns a behavior, extend/use it instead of building a near-identical Reka tree. Conversely, don't add Reka where native input behavior is simpler and already correct.

## Workflow

1. **Load context**: read this skill + `gosslan-ui-standard`; inspect the existing target component and one known-good implementation.
2. **Prove the primitive/version**: confirm installed exports and read the exact component docs; check whether the semantic is already owned by a shared wrapper. Decide reuse/extend/new shared primitive.
3. **Write a short Behavior Contract**: trigger/control; root/portal/content structure; controlled state; option values/sentinels; focus/keyboard/ARIA; z-index/layering; empty/loading/error; reduced motion; i18n; tests/probes.
4. **Implement** with shared tokens/classes, no runtime style injection, no unrelated refactor; add both-language strings and tests in the same batch.
5. **Verify** (details in `references/repo-pitfalls-and-verification.md`): unit behavior + keyboard/focus/ARIA + runtime probes; production WebView trace for hot-path claims; report unverified platforms. A screenshot or source inspection alone is not enough for focus/ARIA claims.

## Common Mistakes / Counters

- **Using v2.13 docs against v2.11 code** → confirm exports first; upgrade separately with release notes and probes.
- **`value=""` for Auto/None** → sentinel value + mapping; add a test for each sentinel path.
- **Wrapping `SelectItem`/`DropdownMenuItem` outside its required group** → follow component docs and existing patterns; check runtime, not just compile.
- **Nested menu steals focus / kills search** → check `:modal="false"` precedent and z-index; verify with real keyboard sequence and probe.
- **Focus trap inside a focus trap** → let Reka/BaseModal own it; remove duplicate manual trapping.
- **Custom `absolute` positioning** → use Portal + floating-ui content props; check collision/side/offset and measured geometry.
- **Global Esc preventDefault** → scope handling to the active overlay; avoid breaking sibling layers (existing ToastList regression).
- **Combobox trigger is not keyboard reachable / has English default label** → inspect `ComboboxTrigger` output; set tabindex/aria-label as needed.
- **New Tooltip everywhere** → keep native `title`; introduce Tooltip only for a real icon-hint/rich-content need, with touch/keyboard behavior.
- **Mock-only tests** → mount real Reka primitives and test actual key/focus behavior; for hot paths, measure in production WebView.

## References

- `references/primitive-selection.md` — per-pattern requirements, repo examples and docs links.
- `references/repo-pitfalls-and-verification.md` — concrete pitfalls already observed in Gosslan, code-level evidence, and the test/probe command map.
- Related: `gosslan-ui-standard`, `gosslan-ui-audit`, `accessibility-engineering`, `frontend-ui-engineering`, `browser-testing-with-devtools`.
