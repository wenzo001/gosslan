---
name: gosslan-ui-standard
description: Use when changing or adding any Gosslan UI — .vue components, Tailwind/CSS, design tokens, shared src/components/ui primitives, layouts, dialogs, forms, icons, toasts, or scroll containers; also use when reviewing visual/interaction consistency or deciding whether a page may bypass a shared component. Triggers include "standardize UI", "make it consistent", "use the existing component", "add a button/input/modal/menu", "fix spacing/focus/theme", or a UI diff before commit or release.
---

# Gosslan UI Standard

## Overview

Gosslan is a retained-DOM **Vue 3 + Tailwind CSS + Reka UI** app with an in-house design system in `src/components/ui`. Visual consistency and perceived performance come from **one token source, one shared component per semantic control, explicit contracts, and automated verification** — not from every page looking similar by accident.

This skill is the execution contract for every UI change. It does not replace the long-form design documents; it tells you what to read first, which implementation is allowed, what evidence is required, and when to stop and add a shared primitive instead of hand-writing another variant.

## When to Use / Not Use

Use for:

- Adding or changing a `.vue` template, component, layout, modal, menu, form, icon, toast, or scroll container.
- Touching Tailwind classes, `src/style.css`, `tailwind.config.js`, or `--gosslan-*` tokens.
- Reviewing visual/interaction consistency, focus, touch targets, states, spacing, or theme behavior.
- Deciding whether a local control is an allowed exception or must use `src/components/ui`.

Do not use this skill as a substitute for:

- **Apple HIG / cross-platform design review** → use `apple-design` (or the available design review skill) and follow platform adaptation; HIG principles are not a mandate to copy macOS/iOS onto Windows/Android.
- **Reka UI API/interaction implementation** → use `reka-ui-best-practices` for primitive selection, composition, keyboard/focus, Portal, and version/CSP pitfalls.
- **Audits or release acceptance** → use `gosslan-ui-audit` for the evidence protocol and report format.
- **New backend features, data migrations, or protocol changes** → those have their own contracts; UI work must not silently change them.

## Mandatory Context Before Editing

Paths are repository-root relative. Read only what is relevant, but do not skip the sections that govern the control you are changing.

1. **This skill** and the current task's acceptance criteria.
2. **Design rules**: relevant sections of `docs/design-guidelines.md` — at minimum §0 (principles), §6 (self-check), §8 (typography), §14 (interaction feedback), plus the section for what you touch (radius §1, interaction states §2, colors §3, window/safe areas §5, motion §11.3.7, navigation §12). Read `docs/design-language/README.md` and the relevant `controls.md` / `density-and-scroll.md` / `motion-system.md` / `theme-contrast.md` / `ux-criteria.md`.
3. **Existing implementation**: list `src/components/ui/`, search for existing uses of the component/pattern, and read the target file plus its nearest callers/tests. Do this before inventing a new component or style.
4. **Existing guards**: search `src/utils/designGuards.test.ts` and nearby tests for rules already covering this control; never weaken a guard to make your change pass.
5. **Performance context** if the change touches startup, chat rows, virtualized lists, scrolling, images, overlays, IPC/events, or hidden windows → read `docs/ui-plan.MD` §2–§4 and `perf/README.md` first.
6. **Library decisions** when considering a new dependency or primitive → `docs/architecture/open-source-replacement-matrix.md`; add a dependency only with evidence and approval.

## Non-Negotiable Rules

1. **Existing shared component first.** Search before creating. Do not introduce a second `Button`, `Modal`, `TextField`, `Tooltip`, image viewer, dropdown, toggle, scrollbar, or toast just for one page. If an existing component is close but missing a **genuine semantic variant**, extend its contract; do not clone it locally.
2. **`src/components/ui/` is the shared layer.** Generic controls live there. Business-specific composites may stay with their feature, but must use shared tokens/primitives underneath. Do not force unrelated business components into one generic wrapper.
3. **No new UI component unless justified.** A new shared component is allowed only when it is reused (or clearly will be) and no existing component can carry the semantics. Add/update: minimal API, states, accessibility, i18n, tests, contract note in the relevant docs, and guards where a rule can be enforced. Do not add components just to complete a catalog.
4. **Tokens are the only visual source.** Use semantic `--gosslan-*` variables or registered Tailwind theme tokens; follow `design-guidelines.md`. Do not introduce raw hex/rgb palette colors, literal radius classes, ad-hoc shadows, or per-page overrides of shared button/field/menu surfaces. Use existing Tailwind typography tokens (`text-body`, `text-meta`, etc.); do not hardcode pixel sizes when a token exists.
5. **Buttons:** use `PrimaryBtn` for the main action, `SecondaryBtn` for cancel/close/secondary actions, `DangerBtn` for destructive actions. Cancels must be `SecondaryBtn` (the guard checks hand-written cancels); destructive actions must be `DangerBtn`. Do not assign primary styling to a destructive action. **Primary-button styling is not yet fully guarded: the absence of a guard is not permission to hand-write primary buttons** — use `PrimaryBtn` or record a concrete exception. Icon-only buttons need an accessible name and a visible tooltip/title; see the Tooltip rule below.
6. **Forms:** use shared `TextField` / `TextArea` when present; until a shared field exists, `.gosslan-field` is the only fallback primitive and requires an explicit exception in your report. Do not use native `<select>` (guarded); use the shared select/Reka pattern. Every field needs a programmatic label, appropriate `aria-invalid`/`aria-describedby`, visible error text with an alert role where appropriate, disabled/busy handling, and matching zh-cn/en-us strings.
7. **Overlays:** use `BaseModal` (including its `#footer`, title, close button, focus return, Esc/back-layer, safe-area and scroll handling), `ConfirmDialog`, or `ActionSheet`. Do not add a new `role="dialog"` shell or portal wrapper. Do not duplicate image preview: go through `useImagePreviewStore` / global `ImageLightbox` (desktop window or the document overlay); never build a `BaseModal + <img>` preview. Keep the z-index ladder defined in `BaseModal.vue` (modal 65, menus/popovers up to 80, title bar 85, toast 90); do not exceed it or place a new fixed overlay without the window safe top.
8. **Menus, selects, switches, sliders, radio groups, popovers, tooltips, toasts:** use Reka primitives via the repository's existing wrappers/patterns. Do not hand-write keyboard navigation, roving focus, outside-click, or ARIA roles that the primitive already supplies. Read `reka-ui-best-practices` before implementing an unfamiliar primitive.
9. **Icons:** render through `<Icon name="...">`; register new icons in `src/components/ui/iconRegistry.ts`. Never import `lucide-vue-next` directly in a component (guarded). Keep stroke/size consistent with neighbors; prefer `<Icon>` defaults and existing size classes.
10. **States are part of the contract:** default / hover / active / focus-visible / selected / disabled / loading / error / empty, as applicable. Handle pending/double-submit, keep an accessible busy state, prevent destructive actions from being the default/Enter action, and make sure failures are visible with a retry path. Do not ship a button that looks enabled but cannot act.
11. **Accessibility and touch are not optional:** keyboard reachability and visible focus, correct ARIA names/roles, focus return after modals/menus, 44×44 touch targets where required (use `tap-safe`; do not remove it to solve a layout issue), reduced motion, and contrast through tokens. Respect platform conventions; do not force macOS/iOS gestures or visual habits onto Windows/Android.
12. **Motion:** follow `design-guidelines.md` §11.3.7 (appear-once, no state-change replay, stable placeholder dimensions, reduced-motion fallback, no queued animation). Prefer transform/opacity; avoid animating layout properties, backdrop blur, or per-row heavy shadows. A new animation needs a reduced-motion path and a test/probe.
13. **i18n:** every user-visible string uses `t()` and is added to **both** `src/i18n/locales/zh-cn.ts` and `en-us.ts`; no hard-coded UI Chinese, no untranslated fallback. Tests must pass under the English locale rerun (`LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8` in CI).
14. **Performance is a UI requirement.** Do not add per-keystroke full-list scans, repeated `getComputedStyle`/layout reads, full-list watchers, new global listeners without cleanup, or new always-on timers/animation. Virtualize list rows and preserve stable references where already established. Use the measurement protocol in `docs/ui-plan.MD`; a dev-browser probe is not production WebView evidence.
15. **Preserve the whole feature.** A visual refactor must not remove entry points, shortcuts, context menus, long-press actions, error recovery, data/protocol behavior, or platform support. If a change would alter product interaction materially, confirm intent before proceeding.
16. **No silent fallback/exception.** When a shared primitive is missing or a rule cannot be met, say so explicitly, use the smallest safe fallback, record the exception (file, reason, scope, follow-up), and add a test/guard when the rule is automatable. Never widen a global whitelist or lower a threshold for convenience.

## Workflow

1. **Classify the work**: page-local composition / shared primitive / global token-theme-overlay / pure bug fix / audit. Shared or global changes require caller inventory and a broader verification set.
2. **Inventory and decide**: list the affected files and all callers of any changed shared component; check whether an existing primitive covers the need; decide “reuse / extend / new shared / documented exception.” For a new shared primitive, write its contract (template in `docs/ui-plan.MD` Appendix C) before implementing.
3. **Implement the smallest coherent batch**: shared component + its contract/tests first if needed; then migrate only the intended callers; update both locales; add/adjust tests and guard anchors in the same batch. Do not batch unrelated visual rewrites.
4. **Verify**: run the relevant static/unit/contract checks and a real UI probe (or production WebView probe for hot paths) as mapped in `references/verification-map.md`. Inspect the rendered result in light/dark, zh/en, keyboard, and relevant viewport/platform states where feasible; do not infer visuals only from source.
5. **Report**: changed files, component choices and any exceptions, commands/results, visual/runtime evidence, performance notes, and explicitly unverified platforms/devices. If you fixed a bug, name the regression test/probe that fails without the fix.

## Component Decision Map

| Need | Default choice | Notes / exceptions |
|---|---|---|
| Primary / save / submit | `PrimaryBtn` | Same size/padding as peer buttons; do not hand-write primary fill. |
| Cancel / close / secondary | `SecondaryBtn` | Cancel is `SecondaryBtn`; `variant="outline"` only for the weaker secondary tier. |
| Destructive / delete | `DangerBtn` | Always pair with Cancel where confirmation is needed; never default/Enter. |
| Truncated text fallback | native `title` + `aria-label` | `title` is a platform fallback; do not remove it just to use a fancy tooltip. |
| Icon-only action hint | shared `Tooltip` once available; until then `title`/`aria-label` | Do not replace 563 truncation `title`s opportunistically. |
| Text input / textarea | shared `TextField` / `TextArea` once available; fallback `.gosslan-field` + exception | No native `<select>`; keep business-specific editors (markdown, code, mention). |
| Dialog / confirm | `BaseModal` / `ConfirmDialog` | Check title, focus return, Esc/back-layer, safe-area, footer layout. |
| Action choices | `ActionSheet` | Use for multi-action touch menus, not confirmation prompts. |
| Image preview | `useImagePreviewStore` + global `ImageLightbox` | No private viewer; no `BaseModal` image lightbox; desktop uses the singleton preview window. |
| Menu / context menu / select | existing Reka-based wrappers (`ContextMenu`, `SettingsSelect`, dropdown menu patterns) | No hand-written `role=menu`/keyboard; use `reka-ui-best-practices`. |
| Toggle / checkbox / radio | `SettingsToggle` (moving to `ui/`); Reka Switch/Radio where appropriate | Avoid native checkbox styled ad hoc; record business-specific exceptions. |
| Scroll container | `OverlayScroll` | Do not add another scrollbar implementation; preserve scroll geometry/tests. |
| Loading / empty / error / retry | `Spinner`, `StateBlock`, existing async/skeleton patterns | Keep stable dimensions and accessible status; do not hide failures. |
| Toast / notification | `app.toast` / `toastError` / shared toast primitives | Do not use native `alert`/`confirm` for product feedback; do not duplicate system notifications. |
| Icons | `<Icon name="...">` + registry | Direct Lucide imports are guarded out. |

Intentional exceptions to preserve: `ImageLightbox`, `EmojiPicker`, `ActionSheet`, dense icon/list-row buttons, raw multiline textareas/editors, direct Reka composition styled by shared `.gosslan-menu*` classes, and `title` used as a truncation fallback. Each exception must still pass accessibility, locale, state, and performance checks.

## Adding or Changing a Shared Primitive

- Prove the need: at least two callers or a clear near-term reuse path, and no existing component can express the semantics with a variant. Avoid speculative abstraction.
- Define the contract before code: purpose, non-goals, props/events/slots/v-model, allowed variants/sizes, all states, keyboard/pointer/touch/focus/ARIA, tokens, responsive/platform differences, performance constraints, test matrix, migration list.
- Change the implementation and its contract/tests/guards together. Preserve API compatibility or migrate all callers deliberately; do not leave two parallel “standard” components.
- If a page needs a temporary fallback, use the established token/primitive style and record an exception with a follow-up. Do not create a private lookalike that future agents will mistake for the standard.

## Common Failures and Counters

- “It’s only one native input/button, a shared component is overkill.” → If it is a semantic standard control, use the shared one or record an explicit exception; one-offs are where drift starts.
- “The shared component doesn’t have this variant, I’ll copy it here.” → Extend the component contract when the variant is genuinely shared; copy-in is allowed only as a business-specific, named exception with evidence.
- “Tests pass, so it’s done.” → Tests are necessary, not sufficient. Check the rendered UI, focus/keyboard, reduced motion, light/dark, both locales, and affected probes.
- “The dev probe is green, performance is fine.” → Dev Chromium probes are triage; production WebView/WKWebView/Android evidence is required for performance claims.
- “I’ll clean up the old component later.” → Land the migration or record a bounded exception; never leave two competing standards silently.
- “Primary doesn’t have a guard, so raw styling is fine.” → No guard ≠ permission; follow the contract or record an exception.
- “I’ll just adjust this page’s color/shadow to make it match.” → Fix through the token or component contract; page-local visual overrides are drift.

## References

- `references/component-map.md` — detailed paths/APIs, state/accessibility expectations, current known gaps and allowed exceptions.
- `references/verification-map.md` — exact commands, guard mappings, probe segments, layer selection, and evidence/report format.
- Canonical rules: `docs/design-guidelines.md`, `docs/design-language/*`, `docs/architecture/open-source-replacement-matrix.md`, `docs/ui-plan.MD`.
- Related skills: `reka-ui-best-practices` (interactive primitives), `gosslan-ui-audit` (audit/release), `apple-design` (HIG), `frontend-ui-engineering`, `accessibility-engineering`, `browser-testing-with-devtools`, `code-review-and-quality`.
