# Gosslan Reka Pitfalls and Verification (reference)

> All pitfalls below are observed in this repository or installed package; verify current behavior when changing versions.

## Evidence-backed pitfalls

1. **Empty option value**
   - Installed `node_modules/reka-ui/src/Combobox/ComboboxItem.vue` throws when `props.value === ''`.
   - `docs/architecture/open-source-replacement-matrix.md` records the Select empty-value bug for the font default option; it was fixed with a non-empty sentinel.
   - Rule: model Auto/None with sentinels (`__auto__`, `__none__`, etc.), convert on emit; test each sentinel path. Never use `null`/`''` as a rendered item value.

2. **Combobox trigger defaults**
   - Installed `ComboboxTrigger.vue` hardcodes `tabindex="-1"` and `aria-label="Show popup"`.
   - Rule: when the trigger must be keyboard reachable or localized, pass explicit attributes / compose via `asChild` with a real button; verify `aria-expanded`, `aria-controls`, label, focus.

3. **Nested menu/modal focus**
   - Existing `ContextMenu.vue` uses `DropdownMenuRoot :modal="false"`; `ChatSearchDialog.vue` uses `:modal="false"` for sender/date menus; `TodoPickField.vue`/`TodoAttrField.vue` also use `:modal="false"` for popovers/dropdowns.
   - `BaseModal.vue` and `ActionSheet.vue` use `DialogRoot :modal="true"`.
   - Rule: use `modal=false` only where the surface must coexist with a parent input/search; otherwise keep modal trapping. Verify Escape closes one layer, outside click behavior, focus return, and parent remains usable.

4. **Portal, z-index and safe areas**
   - `BaseModal.vue` documents the ladder: page/drawer 60, overlay 64, modal 65, context menu 70, popover/panel 80, title bar 85, toast 90.
   - Popovers/menus teleported to body must use shared `.gosslan-menu`/`surface-float` classes and stay within the ladder; never exceed 80 unless you are the documented toast/titlebar layer. New fixed overlays must account for window safe top and mobile safe areas.
   - `hide-when-detached` is used for anchored content in `MessageReceipt.vue`, `MemberCardPopover.vue`, `MessageItem.vue` to avoid detached popovers.

5. **No runtime `<style>` injection / CSP**
   - Production CSP is `style-src 'self'` (see `src-tauri/tauri.conf.json`). Reka's unstyled components are compatible; do not introduce libraries/components that inject runtime style tags or use `v-html` for styling.
   - Teleported content is outside scoped SFC styles: style through global shared classes/tokens, not `scoped` selectors that cannot reach it.

6. **Tooltip/title policy**
   - The repo deliberately uses native `title` widely (563 occurrences) for truncation/accessibility and has no Tooltip component in 2.11 use. Do not blanket-replace with Reka Tooltip; add a shared Tooltip only for a real icon-hint/rich-content need, and preserve touch/keyboard access.

7. **Toast global Escape regression**
   - `ToastList.vue` previously had a global Esc `preventDefault` that swallowed Escape for other overlays; the fix must stay. Escape handling belongs to the active layer; test nested overlay Escape ordering.

8. **Reka FocusScope is only one layer**
   - `BaseModal` and `ImageLightbox` use `FocusScope`/Reka focus behavior with custom close-auto-focus/return paths. Do not add another manual trap inside; verify focus return to opener and no focus escape.

9. **Version drift**
   - Installed 2.11.0; upstream docs currently 2.13.2; some components listed upstream may not exist in 2.11 (`CommandRoot` is absent). Check exports; do not blindly copy new examples. Upgrades are separate changes with docs/release notes and probes.

10. **Menu/context-menu wrappers are canonical**
    - `ContextMenu.vue` uses Reka's `DropdownMenuRoot` with a virtual reference; message/conversation/friend/bot menus use dropdown wrappers; `ChatSearchDialog` uses dropdown menus. There is a guard against hand-written `role=menuitem`. Extend these wrappers instead of adding another menu implementation.

## Verification map

Choose the smallest sufficient set; add actual runtime coverage for any behavior you change.

| Area | Static/unit | Runtime/real evidence |
|---|---|---|
| Dialog/BaseModal/ConfirmDialog | tests for focus return, cancel/confirm, busy/disabled, Escape/outside, footer layout; `designGuards` modal rules | `node scripts/check-ui-runtime.mjs --only=overlay,modaltitle,fullscreenmodal,fulltextmodal,a1a3`; production smoke for WebView2 |
| Menu/context menu | unit open/select/close, roving focus, disabled items, nested layer tests | `--only=ctxmenu,search,todopick,tasksrt` (as applicable) |
| Select/Combobox | value/sentinel mapping, open/close, selection emit, empty/loading/no-match, keyboard | `--only=select,fontsel,seg,todopick,tododraft`; test AX roles/expanded/selected for new comboboxes |
| Switch/Slider/Radio | model update, disabled/pending, labels/valuetext | `--only=sw,slider,seg,settingsmobile` |
| Popover/HoverCard | trigger, focus, Escape/outside, collision; layout geometry | `--only=emoji,reaction,roster,inputpanel,popclamp,menufit,overlay` |
| Toast | dedupe/limit/duration, focus/Esc scoping | `--only=toast` |
| ImageLightbox/FocusScope | focus trap/return, geometry | `--only=lightbox,imgload,imgzoom,imgswipe` |
| New/changed Reka interaction | component tests with real primitives (not stubs), positive/negative controls; `npm test`, `typecheck:test`, `build` | relevant UI probe + real WebView/WKWebView/Android when claiming completeness; report unverified platforms |

General commands: `npm test`, `npm run test:unit:vue`, `npm run typecheck:test`, `npm run build`, `npm run verify:full` (for final gate), `npm run lint:md` for docs. Use `node scripts/check-ui-runtime.mjs --only=<segments>` (segments listed in `scripts/check-ui-runtime.mjs` `runSegment` calls; `--help` is not a supported option).

## Required evidence for Reka work

- Installed version/exports checked when using an unfamiliar API.
- Real key sequence + focus assertions (not only `trigger('click')`), plus protected `Escape`/outside behavior and focus return.
- For empty/sentinel states, a test showing the option is absent/disabled correctly and selection emits the intended domain value.
- For portals/nested layers, measured z-index/side/collision geometry or a runtime probe; no keyboard dead-ends.
- For performance claims: production WebView trace (startup/rAF/longtask/layout) with build/environment/sample count; dev probes are triage only.
- Explicit list of unverified platforms/devices and any tooltip/focus behavior not exercised.
