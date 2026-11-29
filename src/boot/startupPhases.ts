export type StartupPhase = "imported" | "coreReady" | "routeReady" | "fullReady";

export interface StartupPhaseMark {
  phase: StartupPhase;
  atMs: number;
}

const PHASE_ORDER: readonly StartupPhase[] = ["imported", "coreReady", "routeReady", "fullReady"];

export function createStartupPhaseTracker(now: () => number) {
  const startedAt = now();
  const marks = new Map<StartupPhase, number>();
  return {
    mark(phase: StartupPhase): number {
      const atMs = Math.max(0, now() - startedAt);
      marks.set(phase, atMs);
      if (typeof window !== "undefined") {
        window.__gosslan_startup_phases__ = PHASE_ORDER.flatMap((name) =>
          marks.has(name) ? [{ phase: name, atMs: marks.get(name)! }] : [],
        );
        window.dispatchEvent(new CustomEvent("gosslan:startup-phase", { detail: { phase, atMs } }));
      }
      return atMs;
    },
    snapshot(): StartupPhaseMark[] {
      return PHASE_ORDER.flatMap((phase) =>
        marks.has(phase) ? [{ phase, atMs: marks.get(phase)! }] : [],
      );
    },
  };
}

export const startupPhases = createStartupPhaseTracker(() => performance.now());
