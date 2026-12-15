import { useEffect, useRef } from "react";

import { api } from "../lib/api";
import { attachHistoryFlush, browserHistoryEnvironment, HistoryQueue } from "../lib/history";
import { HistoryRecorder, type ReaderView } from "../lib/historyCapture";
import type { CopyId, HistoryEventDraft, WorkId } from "../types";

// One recorder per page load. Components far from App report through the functions below, which
// do nothing harmful before the hook has mounted.
let queue: HistoryQueue | null = null;
let recorder: HistoryRecorder | null = null;

function ensureRecorder(): { queue: HistoryQueue; recorder: HistoryRecorder } {
  if (queue === null || recorder === null) {
    queue = new HistoryQueue(browserHistoryEnvironment((events) => api.postHistoryEvents(events)));
    recorder = new HistoryRecorder({ queue, now: () => Date.now() });
  }
  return { queue, recorder };
}

/** Record one event; the open copy is filled in unless the draft names its own. */
export function recordHistory(draft: HistoryEventDraft): void {
  ensureRecorder().recorder.record(draft);
}

/** The reader shows this page (`page_reached` once per visit; the newest is the position). */
export function historyPageReached(page: number): void {
  ensureRecorder().recorder.pageReached(page);
}

/** A work's panel opened; call the result when it closes (records only after 2 s). */
export function historyInspectWork(work: WorkId): () => boolean {
  return ensureRecorder().recorder.beginInspection(work);
}

export type HistoryCaptureState = {
  /** The open copy, or null on home and the history. */
  copy: CopyId | null;
  /** The open copy's work, when it is identified. */
  work: WorkId | null;
  view: ReaderView;
};

/** Mounted once by App. Starts the flush, tracks active dwell and follows the open copy. */
export function useHistoryCapture({ copy, work, view }: HistoryCaptureState): void {
  const latest = useRef({ copy, work, view });
  // First, so the effects below read this render's values.
  useEffect(() => {
    latest.current = { copy, work, view };
  });

  useEffect(() => {
    const { queue: events, recorder: rec } = ensureRecorder();
    const onInput = (): void => rec.input();
    const onVisibility = (): void => rec.setVisible(document.visibilityState === "visible");
    const onFocus = (): void => rec.setFocused(true);
    const onBlur = (): void => rec.setFocused(false);
    // Before the flush's own pagehide listener, so `paper_left` rides in the same beacon.
    const onPageHide = (): void => rec.leaveCopy();
    const onPageShow = (event: PageTransitionEvent): void => {
      if (event.persisted) rec.openCopy(latest.current.copy, latest.current.view, latest.current.work);
    };
    window.addEventListener("pagehide", onPageHide);
    window.addEventListener("pageshow", onPageShow);
    const detach = attachHistoryFlush(events);
    window.addEventListener("keydown", onInput, true);
    window.addEventListener("pointerdown", onInput, true);
    window.addEventListener("wheel", onInput, { capture: true, passive: true });
    window.addEventListener("scroll", onInput, { capture: true, passive: true });
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      // No leaveCopy here: StrictMode re-runs this effect in dev, and pagehide already ends the visit.
      detach();
      window.removeEventListener("pagehide", onPageHide);
      window.removeEventListener("pageshow", onPageShow);
      window.removeEventListener("keydown", onInput, true);
      window.removeEventListener("pointerdown", onInput, true);
      window.removeEventListener("wheel", onInput, true);
      window.removeEventListener("scroll", onInput, true);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, []);

  useEffect(() => {
    const { recorder: rec } = ensureRecorder();
    rec.openCopy(copy, latest.current.view, work);
    if (copy === null) return;
    rec.setVisible(document.visibilityState === "visible");
    rec.setFocused(document.hasFocus());
  }, [copy, work]);

  useEffect(() => {
    ensureRecorder().recorder.setView(view);
  }, [view]);
}
