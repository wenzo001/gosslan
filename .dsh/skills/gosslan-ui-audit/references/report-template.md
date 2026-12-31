# Gosslan UI Audit Report Template (reference)

Use this shape for formal audits, release reviews, or regression verification. Keep it evidence-dense; omit no required section. For tiny reviews, condense sections but keep scope/evidence/unverified/findings/verification.

```markdown
# UI Audit: <scope> @ <revision>

## Verdict
<Excellent / Good / Needs work / Critical issues> — <2–3 sentences: what is true, what blocks, what is unverified.>

## Scope and Constraints
- Revision / dirty working tree:
- In scope:
- Out of scope:
- Governing contracts (design/plan/component/reka/a11y/perf):
- Intentional exceptions accepted:

## Environment and Method
- OS / WebView engine/version / device / display refresh+scale / locale+theme:
- Build/artifact / DB fixture / isolation:
- Evidence levels achieved (E0–E4) and gaps:
- Commands / probes / traces run:

## Findings
### Critical
#### <ID> <title>
- Evidence level: E0/E1/E2/E3/E4
- Evidence: <file:line / probe output / measurement / screenshot / AX state>
- Contract / principle: <specific rule or documented expectation>
- Impact: <user-visible consequence; pre-existing vs regression>
- Smallest fix: <concrete change / owner>
- Verification: <command/assertion/probe that will fail before and pass after>
- Regression test:
### High
...
### Medium
...
### Low
...

## Functional Integrity and Business Closure
- Flows exercised (normal/failure/edge):
- Results / persistence / cross-window / sync:
- Regressions vs pre-existing:
- Not verified / risks:

## Performance Evidence
| Scenario | Environment/build | N | p50 | p95 | max | Slow events / notes |
|---|---|---|---|---|---|---|
...
- Baseline vs after comparison:
- Artifact paths:
- Constraints/floor (e.g. WebView memory) and unmeasured paths:

## Verification Performed
- Commands + exact result lines / exit codes:
- Positive/negative controls and mutation checks:
- Screenshots / AX / geometry / traces:
- Tests modified? (no lowering/deleting):

## Unverified and Residual Risks
- Platforms/devices not tested:
- Performance/screen-reader/touch/IME claims not verified:
- Follow-ups with owner/priority:

## Re-audit / Sign-off
- Fix verification (findings closed with evidence):
- Independent review by/against:
- Remaining blockers for release: <none / list>
```

## Severity definitions

- **Critical**: security/data loss; core flow broken; inaccessible core flow; cannot complete a primary task on supported platform; release blocker. Any Critical ⇒ verdict `Critical issues`.
- **High**: real user friction, misleading state, keyboard/focus trap, incorrect interaction/state, P0 performance violation, severe repeated inconsistency, likely regression. Several High ⇒ `Needs work`.
- **Medium**: suboptimal pattern, missing edge/error state, measurable minor consistency/a11y/perf issue; plan it.
- **Low**: polish/tech debt.

A finding must provide contract/evidence/impact. “Different from another page” without expected standard and user harm is not a finding. Intentional exceptions go under accepted exceptions.

## Verdict rule (align with design review conventions)

- **Critical issues** if any Critical finding exists (must fix/block).
- **Needs work** if several High findings or one clearly release-blocking issue.
- **Good** if no Critical and at most a couple High findings, with remaining items Medium/Low and no evidence gap on claims.
- **Excellent** only when nothing above Medium, evidence is complete for the claimed scope, and craft/interaction is strong. If E3/E4 evidence is missing for a claim, do not assign Excellent for that claim; mark it unverified.

## Sign-off checklist

- [ ] Revision/scope/constraints recorded; dirty tree called out.
- [ ] Findings deduplicated, severity labeled, pre-existing vs regression separated.
- [ ] Every “pass/fixed” has a reproducible command/output or evidence path.
- [ ] No claims from dev probe/mock/static elevated to production/real-device evidence.
- [ ] No tests deleted/skipped, thresholds lowered, allowlists widened, baselines faked.
- [ ] Functional paths and failure recovery verified (where applicable).
- [ ] Performance claims include environment/build/N/p50/p95/max/artifacts; budget comparison is explicit.
- [ ] Unverified platforms/devices and residual risks listed.
- [ ] Re-audit independently verifies fixes and regression controls.
