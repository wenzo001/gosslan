# Gosslan UI Audit Protocol (reference)

> Repository-root commands. All writes to product data require isolation/approval; audits default to read-only.

## 0. Orientation

```bash
git rev-parse HEAD
git status --short
node -p "require('./package.json').version"
```

Record the checked revision, dirty files under review, OS/WebView/GPU/display, locale/theme, DB/fixture, and whether data/probes are isolated. Do not claim a clean checkout if it is dirty.

Read first: `docs/ui-plan.MD` (scope, §2 known risks, §3 budgets, §10 DoD), `docs/design-guidelines.md` relevant sections, `docs/design-language/*`, `src/utils/designGuards.test.ts` relevant guards, `perf/README.md` current-vs-historical caveats.

## 1. Inventory (static, E0/E1)

Useful current-repo commands (adapt as the tree evolves):

```bash
# Vue component count
Get-ChildItem src -Recurse -Include *.vue | Measure-Object
# Raw controls vs shared components (example counts; inspect alongside usage)
Get-ChildItem src -Recurse -Include *.vue | Select-String -Pattern '<button\b' | Measure-Object
Get-ChildItem src -Recurse -Include *.vue | Select-String -Pattern '<PrimaryBtn\b|<SecondaryBtn\b|<DangerBtn\b' | Measure-Object
# Native selects (guard: findNativeSelect) / direct Lucide imports (guard: findDirectLucideImports)
# title= usage; Tooltip primitives
Get-ChildItem src -Recurse -Include *.vue | Select-String -Pattern '\btitle=' | Measure-Object
```

Include the denominator and scan scope (`.vue` files, excluding/including tests). Static counts are **signals**, not verdicts: inspect exceptions (icon/list buttons, textareas/editors, truncation `title`, business-specific fields). Inspect component dependencies and usage with grep/read; don't infer semantics from names.

Also inspect:

- `docs/architecture/open-source-replacement-matrix.md` for library ownership; the scrollbar row was corrected on 2026-12-31 to reflect the self-authored `OverlayScroll` and Naive removal. Re-verify current rows instead of trusting history.
- `src/components/ui/` and guards to find golden patterns and existing rules.
- `scripts/` probes and tests to understand what can be measured and what is stale.

## 2. Contract / consistency review (E0/E1)

For each scope item compare against:

- shared component API/variants/states/tokens (see `gosslan-ui-standard` and `reka-ui-best-practices`);
- component contract/tests (if present);
- design docs and intentional exceptions;
- visual/interaction evidence at runtime (section 3).

What to look for: duplicate implementations, bypasses of standard controls, primary-button hand-rolling, missing TextField/Toggle/loading/Tooltip coverage, inconsistent dropdown/modal shells, focus/touch/ARIA gaps, unlocalized strings, missing error/loading/empty states, dead code/deps, oversized monoliths, stale docs/perf fields.

Do not turn “native control” into a defect automatically. Confirm the semantic, whether a shared primitive exists/fits, and whether an exception is documented.

## 3. Runtime verification

### E2: dev probe (triage only)

```bash
node scripts/check-ui-runtime.mjs --only=<segments>
```

Segments are defined by `runSegment("...")` calls in `scripts/check-ui-runtime.mjs` (e.g. `favorites`, `a1a3`, `fieldcontrast`, `overlay`, `leak`, `composer*`, `inputpanel`, `todo*`, `scroll*`, `search`, `select`, `switch`, `slider`, `toast`, `lightbox`, `surfaces`). `--help` is not a supported option. The probe self-checks frame production/sensitivity in some harnesses; read its self-proof output and treat invalid readings as invalid (e.g. hidden page => no frames; unscrolled container => fake "full fps").

Use the dev probe for DOM/computed style/geometry/screenshots/AX triage. It runs `vite dev + src components + no Tauri CSP`; it is **not** production WebView evidence for display/paint/performance/CSP/IPC.

For visual/keyboard/accessibility claims: inspect computed style, bounding boxes, focus/active element, AX tree; perform real pointer/key/touch sequences where possible. Typical commands for production WebView2 correctness/geometry: `npm run test:ui-scroll:win`, self-proof `npm run test:ui-scroll:win:selfproof` (current smoke yields 43/43 correctness checks; it does NOT measure frame time/INP).

### E3/E4: production WebView and real devices

- Production build + embedded dist + real WebView2 (Windows), WKWebView (macOS), Android WebView/iOS; record app version/build, OS, WebView engine/version, display refresh/scale, locale/theme.
- Startup: `window.__gosslan_startup_phases__` (`imported`, `coreReady`, `routeReady`, `fullReady`), skeleton/remove, first chat content, first input response, resource timing/bytes.
- Interaction/frames: pointer/key to visible feedback, long tasks ≥50ms, rAF gaps, frame drops, style/layout/paint trace, forced reflows, DOM/listeners/timers.
- Business: real conversation switch (cached/cold), message burst, scroll, search, open/close overlays, image session, window resize, theme/locale switch, low-end hardware.
- Memory: `perf/mem-tree.mjs` per-process tree, renderer/GPU/JS heap; note WebView2 blank floor ~342MB and long-session ~1050MB (2026-12-08 `perf/README.md`). Image-session +228MB was not solved by backend thumbnails; treat as research, not a solved claim.
- If no production WebView/real device is available, label E2-only explicitly. Do not turn “43/43 correctness smoke” into “performance passed”.

## 4. Performance protocol (summary)

Follow `docs/ui-plan.MD` §3–§4:

1. Fix/validate the harness before quoting it. **2026-12-31 repair:** `perf/vlist.ts` and `perf/probe.mjs` now target the current `#perf-root .n-scrollbar-container` viewport, and the old `offsetsRebuilds` field/alias was removed in favor of `estimateCalls`. `perf/probe.test.mjs` adds selector/field drift guards (9 pass). Still, dev `runPerf` uses synthetic 300 rows (not real `MessageItem`/production WebView) and old 2026-10/11 README numbers remain historical, not current baselines; re-validate before every new measurement.
2. Measure production WebView, same machine/build/DB fixture, 3–5 runs; report p50/p95/max, sample counts, slow-event counts, environment, raw trace/JSON path.
3. Compare before/after on the same setup; budgets derived via 2× worst p95 baseline + headroom (hard caps retained). No unmeasured “improved” claims.
4. Cover hot paths from `ui-plan`: startup static closure/lazy overlays, real conversation switch/row update, hidden chat, scroll geometry, conversation list/TODO folding, image/memory, IPC/events, idle/background.
5. CI gates: deterministic shape/contract/leak/a11y are hard gates; jittery performance targets belong in a repeatable production-WebView perf lane and still block release. Never move noisy numbers into unit tests just to look green.

## 5. Accessibility / UX / functional verification

- Keyboard: Tab/Shift-Tab, Arrow/Home/End, Enter/Space, Escape, focus trap/return, disabled controls excluded; use actual key events (not only `.click()`).
- AX: use browser accessibility tree/AX probe or CDP `Accessibility.getFullAXTree`; verify names/roles/expanded/selected/disabled/describedby. For screen-reader/speech claims, mark unverified unless actually tested.
- Visual: real screenshots at light/dark, zh/en, target viewport(s)/scale, touch-size computed, focus ring, reduced motion/transparency; compare against rendered pixels/geometry, not class names.
- Functional closure: exercise real backend/data paths (not mocks alone); verify errors/retry/cancel/back, persistence, cross-window sync, long text, rapid repeat, low-end; record known pre-existing defects separately from new regressions. Use `docs/ui-plan.MD` §6/C3 (condensed from original §13) for the full business-path matrix and anti-fake-pass rules.

## 6. Known repo traps (do not repeat)

- Dev probe/dev server ≠ production WebView; `/--shot` etc. are dev evidence.
- `check-ui-runtime` segment `leak` is a shape gate (no growth), not an absolute memory budget; UI-stall banner/log only covers ≥2s (10s banner) — 50–500ms jank is currently unobserved by default.
- `perf/README` contains historical numbers from before TanStack/OverlayScroll migrations; don't quote them as current.
- `ui-plan` targets are **initial proposed budgets**, not achieved measurements. Actual production baseline is still to be built (Phase 0).
- Existing guards are strong but not exhaustive: primary-button styling, raw text fields, toggle/loading/tooltip coverage are known gaps; do not equate “no guard” with “allowed” or “all good”.
- As of 2026-12-31 `naive-ui`, `NaiveRoot.ts`, `naiveTheme.ts` and the boot Provider wrapper are removed; `OverlayScroll` is self-authored and keeps `n-scrollbar-*` class names as its DOM contract. Do not reintroduce Naive or runtime `<style>` injection; verify dependency/source state before citing cleanup as done.
- Intentional exceptions (lightbox/emoji/action sheet, dense list/icon buttons, native title truncation, business-specific editors) are not automatically violations.
