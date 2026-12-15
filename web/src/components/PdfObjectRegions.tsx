import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { objectsApi, objectsInFlight, objectsPollDelay, objectsStatusLabel, type ObjectsState } from "../lib/objects";

const START_DELAY = 800;
const MAX_FAILURES = 3;

/**
 * Ask for the paper's graphics-aware figure regions once its PDF has loaded,
 * then follow the background step without ever blocking reading. `onReady`
 * runs when a step this reader watched finishes, so the index can revalidate.
 */
export function usePdfObjectRegions({ paperId, enabled, onReady }: { paperId: string | null; enabled: boolean; onReady: () => void }) {
  // Keyed by paper so a previous paper's state never shows on the next one.
  const [latest, setLatest] = useState<{ paperId: string; state: ObjectsState } | null>(null);
  const ready = useRef(onReady);
  useLayoutEffect(() => { ready.current = onReady; });
  useEffect(() => {
    if (paperId === null || !enabled) return;
    const controller = new AbortController();
    let timer: number | undefined;
    let attempt = 0, failures = 0, watched = false;
    const settle = (next: ObjectsState) => {
      if (controller.signal.aborted) return;
      failures = 0; setLatest({ paperId, state: next });
      if (objectsInFlight(next)) { watched = true; timer = window.setTimeout(poll, objectsPollDelay(attempt++)); return; }
      if (next.phase === "ready" && watched) ready.current();
    };
    const retry = () => {
      if (controller.signal.aborted || ++failures >= MAX_FAILURES) return;
      timer = window.setTimeout(poll, objectsPollDelay(attempt++));
    };
    const poll = () => { void objectsApi.status(paperId, controller.signal).then(settle, retry); };
    // Let the first pages paint before asking for optional work.
    timer = window.setTimeout(() => { void objectsApi.derive(paperId, "interactive", controller.signal).then(settle, retry); }, START_DELAY);
    return () => { controller.abort(); window.clearTimeout(timer); };
  }, [enabled, paperId]);
  const state = enabled && latest !== null && latest.paperId === paperId ? latest.state : null;
  const label = objectsStatusLabel(state);
  const title = state?.message ?? "Figure and table regions are refined from the PDF's graphics in the background.";
  const chip = label === null || state === null ? null
    : <span className="pdf-figure-status" data-phase={state.phase} role="status" title={title}>{label}</span>;
  // With the toolbar hidden, only work in progress shows, quietly, in a corner.
  const floating = state === null || label === null || !objectsInFlight(state) ? null
    : <div className="pdf-figure-status-float" data-phase={state.phase} role="status" title={title}>{label}</div>;
  return { state, chip, floating };
}
