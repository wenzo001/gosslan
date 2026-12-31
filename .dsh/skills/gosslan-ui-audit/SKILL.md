---
name: gosslan-ui-audit
description: Use when auditing Gosslan UI consistency, accessibility, interaction quality, or perceived performance; before a UI refactor or release; when preparing evidence-based findings or a go/no-go review; or when verifying whether UI fixes actually resolved the reported issue. Triggers include "UI audit", "consistency review", "accessibility check", "why does it feel slow", "review this UI change", "before release", "verify UI regression", or "is this visually/interaction-wise correct".
---

# Gosslan UI Audit

## Overview

An audit is an **evidence-producing process**, not a checklist recital. Its job is to answer three questions with proof:

1. What is actually happening in the running product on the supported platform?
2. Does it violate a confirmed product/design/accessibility/performance contract — and how severe is the user impact?
3. What is the smallest fix, and what evidence proves the fix worked without causing regressions?

**Core principle:** separate **static facts**, **runtime measurements**, **inferences**, and **unverified claims**. Never promote one into another. The most dangerous audit output is a confident statement the evidence cannot support.

This skill orchestrates auditing; it does not replace the implementation rules in `gosslan-ui-standard`, primitive rules in `reka-ui-best-practices`, HIG review in `apple-design`, WCAG work in `accessibility-engineering`, performance work in `performance-optimization`, or the review protocol in `code-review-and-quality`.

## When to Use / Not Use

Use when:

- Auditing a page, window, component family, or the whole app for UI consistency, accessibility, interaction quality, or performance.
- Reviewing a UI change/refactor before commit or release; verifying a fix or a suspected regression.
- Preparing a go/no-go release review with evidence, or re-auditing after remediation.

Do not use as:

- A replacement for implementation rules (load `gosslan-ui-standard` / `reka-ui-best-practices` when the task includes fixing).
- A pure automated test run: tests are evidence, but they do not define user impact or design quality by themselves.
- A style-preference debate: findings need a contract, standard, or concrete user harm. Intentional exceptions are not defects.
- Permission to rewrite unrelated code while auditing; audit and remediation are separate batches unless the user explicitly combines them.

## Preconditions and Scope

Before findings:

1. **Record the revision and worktree state** (`git rev-parse HEAD`, `git status --short`). If dirty, state which changes are under audit and do not attribute unaffected behavior to the diff. Do not run write commands (including probes that mutate DB/state) without knowing the isolation; prefer read-only/isolated fixtures.
2. **Define scope**: pages/windows/components/controls/flows, platforms/viewports, themes/locales, and what is out of scope. Full-app audits must enumerate the inventory rather than sample silently.
3. **Load the governing contracts**: `docs/ui-plan.MD` (performance/roadmap/acceptance), `docs/design-guidelines.md` relevant sections, `docs/design-language/*`, `docs/architecture/open-source-replacement-matrix.md`, `src/utils/designGuards.test.ts`, and the relevant component contracts/tests. Existing code/docs are not automatically correct; identify stale guidance (e.g. old prefix-sum perf metrics or superseded migration rows) and treat it as a finding, not an excuse.
4. **Choose evidence lanes** based on the claim: static → unit/contract → dev runtime probe → production WebView → real device manual. See `references/audit-protocol.md`.

## Audit Dimensions (cover all applicable; do not flatten into “looks good”)

1. **Functional integrity and business closure** (highest priority): entry points, shortcuts, context menus, long-press, state transitions, backend execution, result display, persistence/sync, failure/retry/cancel/recovery, cross-window behavior. No feature loss or data/protocol/state inconsistency is acceptable, even if visuals pass.
2. **Component and contract consistency**: same semantic control uses the standard implementation; variants/states/size/padding/radius/typography match; no unregistered bypasses or duplicate components; API/behavior matches contract.
3. **Visual quality and layout**: hierarchy, alignment, spacing, density, color/tokens, light/dark, responsive widths, safe areas, overflow/truncation, empty/loading/error states; compare rendered/computed evidence, not only class names.
4. **Interaction and motion**: hover/press/focus/selected/disabled/loading; click target; keyboard/pointer/touch; focus order/trap/return; Escape/back/outside-click ordering; scroll position; animation interruption/reduced motion; IME behavior.
5. **Accessibility (WCAG 2.2 AA + platform practice)**: accessible names/roles/states, keyboard reachability, AX tree, focus visibility/return, contrast, target size, reduced motion, reduced transparency, screen-reader announcements; automated rules + manual/AX inspection. Do not claim screen-reader support from DOM attributes alone.
6. **Perceived performance**: startup, first content, conversation switch, real row updates, scrolling, overlays, image sessions, hidden/background work, memory; production WebView trace with p50/p95/max; no claims from dev Chromium or synthetic div rows.
7. **Platform, i18n, and robustness**: Windows/macOS/Android-specific behavior, locale expansion, long text, scaling, multi-window, error paths, non-happy states; explicitly label untested platforms/devices as unverified.
8. **Architecture/debt**: duplicate implementations, oversized monolithic components, dead code/deps, stale docs/guards, missing tests, vacuous or fragile guards; tie each to a concrete risk or maintenance burden.

Intentional exceptions to respect (unless evidence shows harm): full-screen lightbox/emoji/action-sheet shells, dense icon/list-row buttons, business-specific multiline editors/fields, direct Reka composition styled by shared `.gosslan-menu*` classes, native `title` truncation fallbacks. "Not using `PrimaryBtn`" is not automatically a defect; verify semantic/variant and visual/interaction evidence.

## Evidence Levels

Label every finding with its highest achieved evidence level; do not claim higher:

| Level | Evidence | Can support | Cannot support |
|---|---|---|---|
| **E0** | Source/code/doc inspection only | Existence/structure/likely risk; static counts; missing contract; exact file/line | Runtime behavior, visual outcome, performance, actual screen-reader announcement |
| **E1** | Unit/contract/guard tests (Node/Vitest) | Deterministic behavior in the test harness; guard/contract regressions; self-proof via mutation/negative control | Real browser layout/paint, real device, production WebView performance |
| **E2** | Dev runtime probe (Chromium + dev server via `check-ui-runtime`, screenshots, computed styles, AX tree) | Dev-only visual/interaction/geometry/AX behavior; rapid triage | Production WebView2/WKWebView/Android behavior, production CSP/IPC/startup/perf; real device touch/IME/screen reader |
| **E3** | Production WebView evidence (release build + embedded dist/CSP/IPC; WebView2 CDP/trace, WKWebView/Android tooling when available) | Production-WebView behavior for the tested platform/build; startup/frame/longtask/memory measurements | Other platforms/devices; deterministic exact numbers on another machine |
| **E4** | Real-device manual/assisted verification (Windows/macOS/Android/iOS; keyboard/touch/IME/screen reader) | Platform-specific behavior on that device/config | Untested configurations; perf extrapolation |

Any finding affecting production behavior must state whether it was reproduced at E2/E3/E4 or remains E0/E1 hypothesis. For blockers/release decisions, do not rely solely on E0/E1.

## Audit Process

1. **Inventory and denominator.** Enumerate components/pages/controls and run static counts; record denominators (e.g. number of `.vue` files, native buttons, inputs, occurrences). A scanner that scans zero files proves nothing; require self-checks/positive/negative controls.
2. **Contract review (E0/E1).** Map each control to its standard component/contract; list bypasses, duplicate implementations, missing states, questionable exceptions. Inspect tests/guards for coverage and whether assertions can actually fail (negative controls).
3. **Runtime verification (E2 for triage, E3/E4 for claims).** Run real interactions: click, keyboard, touch, IME, scroll, resize, resize-to-narrow, theme switch, locale switch, error/empty/loading; inspect DOM, computed styles, geometry, AX tree, screenshots. Use real app data/fixtures where practical; never accept mocked success as business validation.
4. **Performance verification (E3 mainly).** Follow the protocol in `docs/ui-plan.MD` and `references/audit-protocol.md`: production WebView trace, 3–5 runs, env/build/sample, p50/p95/max, long tasks, rAF, startup phases, memory. Do not quote stale/manual metrics (old prefix-sum or fake-div rows) as current evidence. Repair the probe first if its selectors/fields no longer match the app.
5. **Functional/business closure.** Walk the full user path (discover → understand → act → backend → feedback → result → persist/sync → continue) and failure paths (feedback → state consistency → retry/cancel/return/recover). Check affected cross-window/device flows. Unverified real devices are recorded, not assumed.
6. **Findings.** Deduplicate; separate pre-existing from regression; label severity, evidence level, impact, smallest fix, regression test/verification, status. Mark hypotheses as hypotheses; do not pad with preferences.
7. **Re-audit after fixes.** Re-run the failing scenario/test/probe and affected functional regression; verify the guard/test fails against the old behavior, not just passes now. Check no new bypasses/threshold changes/appearance changes. Independent review follows.

## Severity and Verdict Rules

- **Critical**: security/data loss; core feature broken; inaccessible core flow; user cannot complete a primary task on a supported platform; release-blocking regression. Verdict: **Critical issues**.
- **High**: real friction/misleading state; keyboard/focus trap; incorrect interaction/state handling; performance violates P0 bottom line; repeated severe inconsistency; likely user-visible regression. Several High → **Needs work**.
- **Medium**: suboptimal pattern, incomplete state/edge handling, measurable minor inconsistency/accessibility/perf issue; address in planned batches. No Critical and at most a couple High with strong craft → **Good** (wording follows the design review conventions where applicable).
- **Low**: polish, minor tech debt, non-blocking consistency.

A finding requires: contract/evidence/impact, not merely “different” from another page. If it is an intentional, documented exception with no user harm, it is not a finding (list under intentional exceptions).

## Reporting and Verification Rules

- Use the report template in `references/report-template.md` (summary verdict, scope/revision, baseline/environment, findings by severity, functional/performance evidence, verification/performed commands, unverified/risks, sign-off).
- Every claimed pass/fix attaches a reproducible command + key output line/exit code, screenshot/geometry/trace path, or raw reading; write “changed, unverified” otherwise.
- Exact counts/percentages must state denominator and scanner scope. Avoid false precision; mark estimates as estimates.
- NEVER: delete/skip tests, lower thresholds, widen allowlists, alter expected visuals to match a bug, use mock pass as real closure, use dev probe as production proof, hide known blockers, or claim unmeasured platforms.
- For performance, report machine/build/sample/p50/p95/max and raw artifact location; a single best run is not evidence. For visual claims, include screenshot/computed style/geometry; for keyboard/AX, include key sequence and AX/DOM state.
- If a test/probe is flaky or its environment differs, say so; never silently retry until green.

## Stop Conditions

Stop and report (do not guess or silently continue) when:

- The audit requires a product interaction decision not settled in docs/user input.
- Environment/tooling cannot produce the evidence level needed for the claim (e.g. no production WebView/real device); state the boundary and what remains unverified.
- A test/probe is known invalid/stale and cannot be repaired within scope; do not use its output.
- A remediation would change behavior/data/security/platform semantics beyond the confirmed scope.
- Blocking functional/integrity issue found: report with severity immediately; do not bury it under cosmetic findings.

## References

- `references/audit-protocol.md` — detailed commands, inventory/performance/accessibility/protocol steps, evidence requirements, known repo traps.
- `references/report-template.md` — required report/finding formats, severity wording, verdict and sign-off checklist.
- Canonical documents: `docs/ui-plan.MD` (Section 2 risks, 3 budgets, 10 DoD), `docs/design-guidelines.md`, `docs/design-language/*`, `src/utils/designGuards.test.ts`, `perf/README.md`.
- Related skills: `gosslan-ui-standard`, `reka-ui-best-practices`, `apple-design`, `accessibility-engineering`, `performance-optimization`, `browser-testing-with-devtools`, `code-review-and-quality`.
