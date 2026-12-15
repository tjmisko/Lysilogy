import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { api } from "../lib/api";
import {
  buildRows, clockTime, describeEvent, formatDwell, KIND_GROUPS, kindsForGroups, mergeSessions, rowTarget,
  selectableKeys, sessionSummary, stepDay, toggleGroup, type HistoryRow,
} from "../lib/historyView";
import { paperOfCopy, paperOfWork, type LibraryPaper } from "../lib/library";
import { moveSelection, stepSequence, SEQUENCE_TIMEOUT_MS } from "../lib/sequenceKeys";
import type { CopyId, HistorySession, InspectedWork } from "../types";
import "./HistoryPage.css";

const PAGE_ROWS = 10;
/** Events per request; the server groups them into sessions. */
const PAGE_EVENTS = 200;
const FILTER_DEBOUNCE_MS = 250;

export type HistoryPageProps = {
  /** Titles for the papers the history names. */
  papers: LibraryPaper[];
  /** Open a copy from the history, at its reading position when it has one. */
  onOpenCopy: (copy: CopyId, page: number | null) => void;
  onNotice: (text: string) => void;
  onError: (text: string) => void;
  keyboardEnabled: boolean;
};

function isEditable(target: EventTarget | null): boolean {
  return target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement
    || target instanceof HTMLSelectElement || (target instanceof HTMLElement && target.isContentEditable);
}

/** Where the next, older page of the timeline starts, or null at its end. */
function cursorOf(timeline: { next_before: string | null; next_before_event: number | null }): { before: string; before_event: number } | null {
  return timeline.next_before === null || timeline.next_before_event === null
    ? null : { before: timeline.next_before, before_event: timeline.next_before_event };
}

function timeRange(session: HistorySession): string {
  const start = clockTime(session.started_at);
  const end = clockTime(session.ended_at);
  return start === end || end === "" ? start : `${start}–${end}`;
}

/** `#history`: sessions by day, newest first, with the events of each one a key away. */
export function HistoryPage({ papers, onOpenCopy, onNotice, onError, keyboardEnabled }: HistoryPageProps) {
  const [sessions, setSessions] = useState<HistorySession[] | null>(null);
  const [nextBefore, setNextBefore] = useState<{ before: string; before_event: number } | null>(null);
  const [groups, setGroups] = useState<ReadonlySet<string>>(new Set());
  const [query, setQuery] = useState("");
  const [queryInput, setQueryInput] = useState("");
  const [typing, setTyping] = useState(false);
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [showInspected, setShowInspected] = useState(false);
  const [inspected, setInspected] = useState<InspectedWork[] | null>(null);
  const [inspectedKey, setInspectedKey] = useState<string | null>(null);
  const pending = useRef("");
  const pendingTimer = useRef<number | null>(null);
  const loadingMore = useRef(false);
  const filterRef = useRef<HTMLInputElement>(null);

  const titleOf = useCallback((copy: CopyId): string | null => paperOfCopy(papers, copy)?.title ?? null, [papers]);
  const kinds = useMemo(() => kindsForGroups(groups), [groups]);
  const kindsKey = kinds.join(",");

  useEffect(() => {
    const timer = window.setTimeout(() => setQuery(queryInput.trim()), FILTER_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [queryInput]);

  useEffect(() => {
    const controller = new AbortController();
    void api.history({ kinds, ...(query === "" ? {} : { q: query }), limit: PAGE_EVENTS }, controller.signal).then((timeline) => {
      if (controller.signal.aborted) return;
      setSessions(mergeSessions([], timeline.sessions));
      setNextBefore(cursorOf(timeline));
    }).catch((reason: unknown) => {
      if (controller.signal.aborted) return;
      setSessions((current) => current ?? []);
      onError(reason instanceof Error ? reason.message : "Could not load the reading history.");
    });
    return () => controller.abort();
    // `kinds` is derived from `kindsKey`; the string is the stable dependency.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kindsKey, onError, query]);

  useEffect(() => {
    if (!showInspected) return;
    const controller = new AbortController();
    void api.historyInspected(controller.signal).then((found) => {
      if (!controller.signal.aborted) setInspected(found);
    }).catch((reason: unknown) => {
      if (controller.signal.aborted) return;
      setInspected((current) => current ?? []);
      onError(reason instanceof Error ? reason.message : "Could not load the inspected works.");
    });
    return () => controller.abort();
  }, [onError, showInspected]);

  const rows = useMemo(() => buildRows(sessions ?? [], expanded, new Date()), [sessions, expanded]);
  const keys = useMemo(() => selectableKeys(rows), [rows]);
  const current = selectedKey !== null && keys.includes(selectedKey) ? selectedKey : (keys[0] ?? null);
  const selectedRow = rows.find((row) => row.key === current) ?? null;

  const inspectedIds = useMemo(() => (inspected ?? []).map((work) => String(work.work)), [inspected]);
  const inspectedCurrent = inspectedKey !== null && inspectedIds.includes(inspectedKey) ? inspectedKey : (inspectedIds[0] ?? null);

  useEffect(() => {
    const key = showInspected ? inspectedCurrent : current;
    if (key === null) return;
    document.querySelector(`.history-page [data-row-key="${CSS.escape(key)}"]`)?.scrollIntoView({ block: "nearest" });
  }, [current, inspectedCurrent, showInspected]);

  const clearPending = useCallback((): void => {
    pending.current = "";
    if (pendingTimer.current !== null) window.clearTimeout(pendingTimer.current);
    pendingTimer.current = null;
  }, []);

  useEffect(() => clearPending, [clearPending]);

  useEffect(() => {
    if (typing) filterRef.current?.focus();
  }, [typing]);

  const loadMore = useCallback((): void => {
    if (nextBefore === null || loadingMore.current) return;
    loadingMore.current = true;
    void api.history({ ...nextBefore, kinds, ...(query === "" ? {} : { q: query }), limit: PAGE_EVENTS }).then((timeline) => {
      setSessions((shown) => mergeSessions(shown ?? [], timeline.sessions));
      setNextBefore(cursorOf(timeline));
    }).catch((reason: unknown) => {
      onError(reason instanceof Error ? reason.message : "Could not load older history.");
    }).finally(() => {
      loadingMore.current = false;
    });
  }, [kinds, nextBefore, onError, query]);

  const setExpansion = useCallback((row: HistoryRow, open: boolean): void => {
    if (row.type === "day") return;
    const id = row.session.session;
    setExpanded((now) => {
      const next = new Set(now);
      if (open) next.add(id);
      else next.delete(id);
      return next;
    });
    if (!open && row.type === "event") setSelectedKey(`session:${id}`);
  }, []);

  const reopen = useCallback(async (row: HistoryRow): Promise<void> => {
    const target = rowTarget(row);
    const copy = target.copy ?? (target.work === undefined ? undefined : paperOfWork(papers, target.work)?.copy.id);
    if (copy !== undefined) {
      let page: number | null = null;
      try {
        page = (await api.position(copy))?.page ?? null;
      } catch {
        // Without a reading position the paper still opens, at its start.
      }
      onOpenCopy(copy, page);
      return;
    }
    if (row.type === "session") {
      setExpansion(row, !row.expanded);
      return;
    }
    onNotice("This event names no paper in the library.");
  }, [onNotice, onOpenCopy, papers, setExpansion]);

  const openInspected = useCallback((key: string | null): void => {
    const work = (inspected ?? []).find((item) => String(item.work) === key);
    const paper = work === undefined ? undefined : paperOfWork(papers, work.work);
    if (paper === undefined) onNotice("This work has no file in the library.");
    else onOpenCopy(paper.copy.id, null);
  }, [inspected, onNotice, onOpenCopy, papers]);

  useEffect(() => {
    if (!keyboardEnabled || typing) return;
    const onKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.isComposing || event.metaKey || event.altKey || isEditable(event.target)) return;
      const key = event.key;
      const ids = showInspected ? inspectedIds : keys;
      const at = showInspected ? inspectedCurrent : current;
      const select = (id: string | null): void => (showInspected ? setInspectedKey(id) : setSelectedKey(id));
      const move = (delta: number): void => {
        event.preventDefault();
        if (!showInspected && delta > 0 && at !== null && at === ids.at(-1)) loadMore();
        select(moveSelection(ids, at, delta));
      };
      if (event.ctrlKey) {
        if (key === "d") move(PAGE_ROWS);
        else if (key === "u") move(-PAGE_ROWS);
        return;
      }
      if (key === "Escape") {
        clearPending();
        if (showInspected) setShowInspected(false);
        else if (query !== "" || queryInput !== "") { setQuery(""); setQueryInput(""); }
        else if (groups.size > 0) setGroups(new Set());
        else return;
        event.preventDefault();
        return;
      }
      const step = stepSequence(pending.current, key);
      if (step.consumed) {
        event.preventDefault();
        clearPending();
        if (step.pending !== "") {
          pending.current = step.pending;
          pendingTimer.current = window.setTimeout(clearPending, SEQUENCE_TIMEOUT_MS);
          return;
        }
        if (step.action === "top") select(ids[0] ?? null);
        if (showInspected || selectedRow === null) return;
        if (step.action === "fold-open") setExpansion(selectedRow, true);
        else if (step.action === "fold-close") setExpansion(selectedRow, false);
        else if (step.action === "fold-toggle" && selectedRow.type !== "day") setExpansion(selectedRow, selectedRow.type === "session" ? !selectedRow.expanded : false);
        else if (step.action === "fold-open-all") setExpanded(new Set((sessions ?? []).map((session) => session.session)));
        else if (step.action === "fold-close-all") {
          setExpanded(new Set());
          if (selectedRow.type === "event") setSelectedKey(`session:${selectedRow.session.session}`);
        }
        return;
      }
      if (key === "j" || key === "ArrowDown") move(1);
      else if (key === "k" || key === "ArrowUp") move(-1);
      else if (key === "G") {
        event.preventDefault();
        loadMore();
        select(ids.at(-1) ?? null);
      } else if (key === "I") {
        event.preventDefault();
        setShowInspected((on) => !on);
      } else if (showInspected) {
        if (key !== "Enter" && key !== "o") return;
        event.preventDefault();
        openInspected(inspectedCurrent);
      } else if (key === "[" || key === "]") {
        event.preventDefault();
        setSelectedKey(stepDay(rows, current, key === "]" ? 1 : -1));
      } else if (key === "Enter" || key === "o") {
        if (selectedRow === null) return;
        event.preventDefault();
        void reopen(selectedRow);
      } else if (key === "/") {
        event.preventDefault();
        setTyping(true);
      } else if (KIND_GROUPS.some((group) => group.key === key)) {
        event.preventDefault();
        setGroups((now) => toggleGroup(now, key));
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [clearPending, current, groups.size, inspectedCurrent, inspectedIds, keyboardEnabled, keys, loadMore,
    openInspected, query, queryInput, reopen, rows, selectedRow, sessions, setExpansion, showInspected, typing]);

  const sessionCount = sessions?.length ?? 0;
  const empty = sessions !== null && rows.length === 0;
  const filtered = groups.size > 0 || query !== "";

  return <section className="history-page" aria-label="Reading history" data-keyboard={keyboardEnabled}>
    <header className="history-head">
      <h1>Reading history</h1>
      <div className="history-kinds" role="group" aria-label="Event kinds">
        {KIND_GROUPS.map((group) => <button
          key={group.key}
          type="button"
          tabIndex={-1}
          aria-pressed={groups.has(group.key)}
          onClick={() => setGroups((now) => toggleGroup(now, group.key))}
        ><kbd>{group.key}</kbd> {group.label}</button>)}
        <button type="button" tabIndex={-1} aria-pressed={showInspected} onClick={() => setShowInspected((on) => !on)}><kbd>I</kbd> inspected in the graph</button>
      </div>
      <label className="home-search history-filter">
        <span aria-hidden="true">⌕</span>
        <input
          ref={filterRef}
          type="search"
          aria-label="Filter history"
          value={queryInput}
          placeholder="Filter history"
          onChange={(event) => setQueryInput(event.target.value)}
          onKeyDown={(event) => {
            if (event.key !== "Enter" && event.key !== "Escape" && event.key !== "ArrowDown") return;
            event.preventDefault();
            event.stopPropagation();
            if (event.key === "Escape") { setQueryInput(""); setQuery(""); }
            if (event.key === "Enter") setQuery(queryInput.trim());
            setTyping(false);
            filterRef.current?.blur();
          }}
          onBlur={() => setTyping(false)}
        />
        <kbd aria-hidden="true">/</kbd>
      </label>
      <p className="home-counts" role="status">
        {showInspected
          ? <><strong>{inspected?.length ?? 0}</strong> inspected</>
          : <><strong>{sessionCount}</strong> {sessionCount === 1 ? "session" : "sessions"}{nextBefore !== null && " so far"}{filtered && " (filtered)"}</>}
      </p>
    </header>

    {showInspected && <div className="history-inspected">
      {inspected === null && <div className="history-empty"><p>Loading inspected works…</p></div>}
      {inspected !== null && inspected.length === 0 && <div className="history-empty">
        <h2>Nothing inspected yet.</h2>
        <p>Works you look at in the graph for two seconds or more collect here.</p>
      </div>}
      {inspected !== null && inspected.length > 0 && <ol className="history-rows" aria-label="Inspected works">
        {inspected.map((work) => <li
          key={work.work}
          className={`history-row history-inspected-row ${String(work.work) === inspectedCurrent ? "is-selected" : ""}`}
          data-row-key={work.work}
          onClick={() => setInspectedKey(String(work.work))}
          onDoubleClick={() => openInspected(String(work.work))}
        >
          <span className="history-time">{clockTime(work.last_inspected)}</span>
          <span className="history-title">{work.title}</span>
          <span className="history-meta">{work.inspections} {work.inspections === 1 ? "look" : "looks"}</span>
        </li>)}
      </ol>}
    </div>}

    {!showInspected && sessions === null && <div className="history-empty"><p>Loading history…</p></div>}
    {!showInspected && empty && <div className="history-empty">
      <h2>{filtered ? "No history matches these filters." : "No reading history yet."}</h2>
      <p>{filtered
        ? <>Press <kbd>Esc</kbd> to clear them.</>
        : "Papers you open, sections you read and searches you run are recorded here as you read."}</p>
    </div>}

    {!showInspected && rows.length > 0 && <ol className="history-rows" aria-label="Sessions">
      {rows.map((row) => {
        if (row.type === "day") return <li key={row.key} className="history-day" role="presentation"><h2>{row.label}</h2></li>;
        const selected = row.key === current;
        if (row.type === "session") {
          const count = row.session.events.length;
          return <li
            key={row.key}
            className={`history-row history-session ${selected ? "is-selected" : ""}`}
            data-row-key={row.key}
            aria-expanded={row.expanded}
            onClick={() => setSelectedKey(row.key)}
            onDoubleClick={() => void reopen(row)}
          >
            <span className="history-time">{timeRange(row.session)}</span>
            <span className="history-fold" aria-hidden="true">{row.expanded ? "▾" : "▸"}</span>
            <span className="history-title">{sessionSummary(row.session)}</span>
            <span className="history-meta">{count} {count === 1 ? "event" : "events"}</span>
          </li>;
        }
        return <li
          key={row.key}
          className={`history-row history-event ${selected ? "is-selected" : ""}`}
          data-row-key={row.key}
          data-kind={row.event.kind}
          onClick={() => setSelectedKey(row.key)}
          onDoubleClick={() => void reopen(row)}
        >
          <span className="history-time">{clockTime(row.event.at)}</span>
          <span className="history-title">{describeEvent(row.event, titleOf)}</span>
          {row.event.dwell_ms !== null && row.event.kind !== "paper_left" && row.event.kind !== "section_focused"
            && row.event.kind !== "figure_viewed" && row.event.kind !== "work_inspected"
            && <span className="history-meta">{formatDwell(row.event.dwell_ms)}</span>}
        </li>;
      })}
    </ol>}
    {!showInspected && nextBefore !== null && <p className="history-more">
      <button type="button" tabIndex={-1} onClick={loadMore}>Load older sessions</button>
    </p>}

    <footer className="history-keys" aria-label="Keys">
      <span><kbd>j/k</kbd> move</span>
      <span><kbd>[</kbd><kbd>]</kbd> day</span>
      <span><kbd>↵</kbd> reopen at position</span>
      <span><kbd>zo</kbd><kbd>zc</kbd> events</span>
      <span><kbd>/</kbd> filter</span>
      <span><kbd>1</kbd>–<kbd>5</kbd> kinds</span>
      <span><kbd>I</kbd> inspected</span>
    </footer>
  </section>;
}
