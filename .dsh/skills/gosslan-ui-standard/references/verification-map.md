# Gosslan UI Verification Map (reference)

> Commands assume repository root. Run from the checkout that contains the change. Never report a command you did not run; never use a dev probe as production WebView evidence.

## Choose the smallest sufficient set

| Change | Required minimum |
|---|---|
| Page-local markup/classes, no shared contract | relevant Vitest/Node tests, `npm run typecheck:test`, affected `check-ui-runtime --only=<segment>`; `npm run build` when CSS/imports/bundle changed |
| Shared `ui` primitive | all callers/tests, `designGuards`/contract tests, `npm test`, `typecheck:test`, `build`, relevant runtime probes; add a failing-without-fix regression test or guard |
| i18n/UI strings | both locale files, `node scripts/check-i18n.mjs`, `node scripts/check-hardcoded-ui-text.mjs`, tests with English locale env |
| Motion/theme/surfaces | relevant runtime probes (`--only=surfaces`, `motion`-related tests), reduced-motion/light-dark checks, design guards |
| Startup/chat/scroll/list/overlay hot path | production WebView trace/measurement when claiming performance; `docs/ui-plan.MD` protocol; no perf claim from dev browser alone |
| Docs/skills | `npm run lint:md`, link/frontmatter validity, and an actual Agent discovery/load test for skills |

Before final delivery (or any release claim), run the full relevant gate: `npm run verify:full` (or project's current documented full gate) and state any skipped/unavailable step honestly.

## Commands (current repository)

- Full Node tests (includes `designGuards`, contract/behavior tests): `npm test`
- Vue component tests: `npm run test:unit:vue` (Vitest); target one file with `npx vitest run src/components/<X>.spec.ts`
- Typecheck incl. tests: `npm run typecheck:test`
- Frontend production build: `npm run build`
- Full local gate: `npm run verify:full` (can be long; heavy guard sweep is part of it)
- i18n hygiene: `node scripts/check-i18n.mjs`; hard-coded UI text: `node scripts/check-hardcoded-ui-text.mjs`
- Markdown lint: `npm run lint:md` (or `npx --yes markdownlint-cli2@0.18.1 <file>`)
- UI runtime dev probe: `node scripts/check-ui-runtime.mjs --only=<seg>[,<seg>...]` (or `npm run test:ui-runtime -- --only=<seg>`). Segments include `favorites`, `a1a3`, `fieldcontrast`, `overlay`, `leak`, `composer*`, `inputpanel`, `todo*`, `scroll*`, `search`, `select`, `switch`, `slider`, `toast`, `lightbox`, `surfaces`, etc. Search `scripts/check-ui-runtime.mjs` for `runSegment("...")`; do not assume `--help` is supported.
- Production WebView2 smoke: `npm run test:ui-scroll:win` (real release exe/dist/CSP/IPC; correctness/geometry/scroll); self-proof: `npm run test:ui-scroll:win:selfproof`. It is **not** a frame-time/INP benchmark.
- Manual perf tools: `perf/README.md` (`perf/run.mjs`, `perf/latency.mjs`, `perf/mem-tree.mjs`, `perf/background.mjs`, etc.). Some are known stale after the OverlayScroll/TanStack migrations; check current selectors/fields before quoting numbers.
- CI policy: local `designGuards`/contracts/leak shape are deterministic gates; performance budgets belong in a repeatable production WebView lane, not jittery shared-CI unit tests.

## Evidence rules

- State the exact command, exit result, and key output lines. For runtime probes, say "dev probe" and list the selected segments; for production WebView, name the release build/artifact and platform.
- Screenshots/geometry are required for visual/layout/touch claims; computed style is required for color/contrast/focus/tap claims; source inspection alone cannot prove rendered consistency.
- For bugs/regressions, prove the new test/guard fails against the old behavior (mutation or positive/negative control), not merely that it passes now.
- For performance, report environment, build, sample count, p50/p95/max, and the trace/JSON artifact. A single run or dev Chromium result is not acceptance.
- When a platform/device was not tested, write the boundary (e.g. WKWebView/Android real device) and do not claim it passed.

## Required report format (plain English/Chinese, concise)

```text
What changed:
- files / components / i18n keys

Decisions and exceptions:
- shared component / token / Reka choice; any exception (file, reason, follow-up)

Verification:
- commands run + results (exact pass counts/exit codes)
- runtime/visual/perf evidence or explicit "not verified"

Unverified / risks:
- platforms, devices, performance claims, follow-ups
```

Never substitute "looks good", "should work", or "tests pass" for the missing evidence above.
