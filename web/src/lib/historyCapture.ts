// Where reading events are decided (spec: History, Capture). A recorder owns the open copy's
// visit and the timed events (an inspected work). It takes the queue and the clock as
// arguments, so Node tests drive it. The server takes the newest `page_reached` as the
// reading position, so no position is saved separately.

import { isInspection, PaperVisit, type HistoryQueue } from "./history.ts";
import type { CopyId, HistoryEventDraft, WorkId } from "../types";

/** What the reader is showing, as `view_changed` names it. */
export type ReaderView = "abstract" | "overview" | "glossary" | "pdf" | "plain" | "graph";

export type RecorderDeps = {
  queue: HistoryQueue;
  now: () => number;
};

const QUERY_MAX = 500;

/** Longest text kept in event payloads. Counts code points, so a cut never splits a character. */
export function clipText(text: string, max = QUERY_MAX): string {
  const characters = Array.from(text);
  return characters.length <= max ? text : `${characters.slice(0, max).join("")}…`;
}

/** The fields every event of a visit carries. */
type VisitBase = { copy: CopyId; work?: WorkId };

export class HistoryRecorder {
  private readonly deps: RecorderDeps;
  private visit: PaperVisit | null = null;
  private base: VisitBase | null = null;
  private view: ReaderView = "abstract";

  constructor(deps: RecorderDeps) {
    this.deps = deps;
  }

  /** The open copy, or null. */
  get currentCopy(): CopyId | null {
    return this.base?.copy ?? null;
  }

  /**
   * Start a visit to `copy` (ending any other) or, for the copy already open, note the view.
   * A null `copy` ends the visit. `work` is the copy's work when it is identified.
   */
  openCopy(copy: CopyId | null, view: ReaderView, work: WorkId | null = null): void {
    if (copy === null || !Number.isInteger(copy) || copy < 1) {
      this.leaveCopy();
      return;
    }
    if (copy === this.base?.copy) {
      this.setView(view);
      return;
    }
    this.leaveCopy();
    this.view = view;
    this.base = work === null ? { copy } : { copy, work };
    this.visit = new PaperVisit(this.deps.queue, this.deps, this.base);
  }

  /** Close open timed events and record `paper_left`. */
  leaveCopy(): void {
    if (this.visit === null) return;
    this.visit.end();
    this.visit = null;
    this.base = null;
  }

  /** `view_changed` when the view differs from the last one. */
  setView(view: ReaderView): void {
    if (this.visit === null || view === this.view) return;
    const from = this.view;
    this.view = view;
    this.visit.input();
    this.record({ kind: "view_changed", payload: { view, from } });
  }

  /** Active input (keys, pointer, scroll). */
  input(): void {
    this.visit?.input();
  }

  setVisible(visible: boolean): void {
    this.visit?.setVisible(visible);
  }

  setFocused(focused: boolean): void {
    this.visit?.setFocused(focused);
  }

  /** Record an event for the open copy, unless the draft names its own. */
  record(draft: HistoryEventDraft): void {
    this.deps.queue.record({ ...(this.base ?? {}), ...draft });
  }

  /** The reader shows `page`: `page_reached` once per page per visit. */
  pageReached(page: number): void {
    this.visit?.pageReached(page);
  }

  /**
   * A work's panel is open in a graph view. The returned function records `work_inspected`
   * when it ran for at least INSPECT_MIN_MS, once, and says whether it did.
   */
  beginInspection(work: WorkId): () => boolean {
    const started = this.deps.now();
    let done = false;
    return () => {
      if (done) return false;
      done = true;
      const open = this.deps.now() - started;
      if (!isInspection(open)) return false;
      this.record({ kind: "work_inspected", work, dwell_ms: open });
      return true;
    };
  }
}
