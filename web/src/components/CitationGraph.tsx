import { useCallback, useEffect, useMemo, useState } from "react";

import { historyInspectWork, recordHistory } from "../hooks/useHistoryCapture";
import { api } from "../lib/api";
import { filterNodes, graphNodes, layoutByYear, placeLabels, readingOrder, type GraphFilter, type GraphNode } from "../lib/citationLayout";
import { paperOfWork, type LibraryPaper } from "../lib/library";
import type { CopyId, Neighbourhood, WorkId } from "../types";
import "./CitationGraph.css";

type CitationGraphProps = {
  /** The open paper's work, where the graph starts. */
  work: WorkId;
  papers: readonly LibraryPaper[];
  keyboardEnabled: boolean;
  onOpenCopy: (copy: CopyId) => void;
};

type Load =
  | { state: "loading" }
  | { state: "error"; message: string }
  | { state: "ready"; neighbourhood: Neighbourhood };

const CANVAS = { width: 1000, height: 560 } as const;
/** Most works drawn: one hop is every reference and citing work; two hops is capped harder. */
const LIMIT: Readonly<Record<1 | 2, number>> = { 1: 600, 2: 300 };
const LABELS = 10;
const FILTERS: readonly { key: string; value: GraphFilter; label: string }[] = [
  { key: "a", value: "all", label: "All" },
  { key: "r", value: "references", label: "References" },
  { key: "c", value: "cited-by", label: "Cited by" },
];
const ROLE_LABEL: Readonly<Record<GraphNode["role"], string>> = {
  center: "This paper", reference: "Cited by this paper", citing: "Cites this paper", both: "Cites and is cited by this paper", distant: "Two citations away",
};

function truncate(text: string, limit: number): string {
  return text.length <= limit ? text : `${text.slice(0, limit - 1).trimEnd()}…`;
}

function isEditable(target: EventTarget | null): boolean {
  return target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement
    || (target instanceof HTMLElement && target.isContentEditable);
}

/**
 * The graph overlay: the open paper's citation neighbourhood on a year axis. References sit
 * to the left of the paper and citing works to the right; size is how often a work is cited.
 */
export function CitationGraph({ work, papers, keyboardEnabled, onOpenCopy }: CitationGraphProps) {
  const [trail, setTrail] = useState<WorkId[]>([work]);
  const center = trail.at(-1) ?? work;
  const [hops, setHops] = useState<1 | 2>(1);
  const [filter, setFilter] = useState<GraphFilter>("all");
  const [loaded, setLoaded] = useState<{ key: string; load: Load } | null>(null);
  const key = `${center}:${hops}`;
  const load: Load = useMemo(() => loaded?.key === key ? loaded.load : { state: "loading" }, [key, loaded]);
  const [selected, setSelected] = useState<WorkId | null>(null);

  useEffect(() => { recordHistory({ kind: "graph_opened", work }); }, [work]);

  useEffect(() => {
    const controller = new AbortController();
    const requested = `${center}:${hops}`;
    api.neighbourhood(center, hops, LIMIT[hops], controller.signal).then((neighbourhood) => {
      setLoaded({ key: requested, load: { state: "ready", neighbourhood } });
      setSelected(center);
    }).catch((reason: unknown) => {
      if (!controller.signal.aborted) {
        setLoaded({ key: requested, load: { state: "error", message: reason instanceof Error ? reason.message : "Could not load the citation graph." } });
      }
    });
    return () => controller.abort();
  }, [center, hops]);

  const nodes = useMemo(() => load.state === "ready" ? filterNodes(graphNodes(load.neighbourhood), filter) : [], [filter, load]);
  const order = useMemo(() => readingOrder(nodes), [nodes]);
  const layout = useMemo(() => layoutByYear(nodes, CANVAS), [nodes]);
  const byId = useMemo(() => new Map(nodes.map((node) => [node.id, node])), [nodes]);
  const active = selected === null ? undefined : byId.get(selected);
  const labels = useMemo(() => {
    // Priority: the selected work, the centre, pinned works, library works, then the most cited.
    // A downplayed work is labelled only when selected.
    const rest = nodes.filter((node) => node.id !== selected && node.role !== "center");
    const ranked = [
      ...nodes.filter((node) => node.id === selected),
      ...nodes.filter((node) => node.role === "center" && node.id !== selected),
      ...rest.filter((node) => node.mark === "pinned"),
      ...rest.filter((node) => node.inLibrary && node.mark === null),
      ...rest.filter((node) => !node.inLibrary && node.mark === null)
        .sort((a, b) => (b.citedBy ?? 0) - (a.citedBy ?? 0)).slice(0, LABELS),
    ];
    return placeLabels(ranked.map((node) => ({
      id: node.id, text: truncate(node.title, node.id === selected || node.role === "center" ? 60 : 30),
    })), layout, CANVAS);
  }, [layout, nodes, selected]);
  const edges = load.state === "ready" ? load.neighbourhood.edges.filter(([citing, cited]) => byId.has(citing) && byId.has(cited)) : [];

  // A work counts as inspected once its panel has been open for two seconds.
  useEffect(() => {
    if (selected === null || selected === work) return;
    const finish = historyInspectWork(selected);
    return () => { finish(); };
  }, [selected, work]);

  const recenter = useCallback((id: WorkId): void => {
    if (id === center) return;
    setTrail((current) => [...current, id]);
  }, [center]);
  const back = useCallback((): void => {
    setTrail((current) => current.length > 1 ? current.slice(0, -1) : current);
  }, []);
  const open = useCallback((node: GraphNode | undefined): void => {
    if (node === undefined) return;
    const paper = node.inLibrary ? paperOfWork(papers, node.id) : undefined;
    if (paper !== undefined) onOpenCopy(paper.copy.id);
    else recenter(node.id);
  }, [onOpenCopy, papers, recenter]);

  useEffect(() => {
    if (!keyboardEnabled) return;
    const onKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || isEditable(event.target)) return;
      const at = order.findIndex((node) => node.id === selected);
      const step = (delta: number): void => {
        event.preventDefault();
        const next = order[Math.max(0, Math.min(order.length - 1, (at < 0 ? 0 : at) + delta))];
        if (next !== undefined) setSelected(next.id);
      };
      const filterKey = FILTERS.find((item) => item.key === event.key);
      if (event.key === "j" || event.key === "l" || event.key === "ArrowRight" || event.key === "ArrowDown") step(1);
      else if (event.key === "k" || event.key === "h" || event.key === "ArrowLeft" || event.key === "ArrowUp") step(-1);
      else if (event.key === "G") step(order.length);
      else if (event.key === "0") { event.preventDefault(); setSelected(center); }
      else if (event.key === "Enter" || event.key === "o") { event.preventDefault(); open(active); }
      else if (event.key === ".") { event.preventDefault(); if (active !== undefined) recenter(active.id); }
      else if (event.key === "u" || event.key === "Backspace") { event.preventDefault(); back(); }
      else if (event.key === "1" || event.key === "2") { event.preventDefault(); setHops(event.key === "1" ? 1 : 2); }
      else if (filterKey !== undefined) { event.preventDefault(); setFilter(filterKey.value); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active, back, center, keyboardEnabled, open, order, recenter, selected]);

  const counts = useMemo(() => {
    const all = load.state === "ready" ? graphNodes(load.neighbourhood) : [];
    return {
      references: all.filter((node) => node.role === "reference" || node.role === "both").length,
      citing: all.filter((node) => node.role === "citing" || node.role === "both").length,
      library: all.filter((node) => node.inLibrary && node.role !== "center").length,
      hidden: all.filter((node) => node.mark === "hidden" && node.role !== "center").length,
    };
  }, [load]);
  const centerTitle = load.state === "ready" ? load.neighbourhood.start.title : "";
  const activePaper = active?.inLibrary === true ? paperOfWork(papers, active.id) : undefined;

  return <section className="citation-graph" aria-label="Citation graph" data-work={center}>
    <header className="citation-graph-head">
      <div>
        <span className="eyebrow">Citation graph{trail.length > 1 ? ` · ${trail.length - 1} step${trail.length > 2 ? "s" : ""} from the open paper` : ""}</span>
        <h2>{centerTitle}</h2>
        {load.state === "ready" && <p className="citation-graph-counts">
          {counts.references} references · {counts.citing} citing works in the graph · {counts.library} in your library
          {counts.hidden > 0 && ` · ${counts.hidden} hidden`}
          {load.neighbourhood.truncated && <span className="citation-graph-truncated"> · showing the nearest {LIMIT[hops]}</span>}
        </p>}
      </div>
      <div className="citation-graph-controls">
        <div role="group" aria-label="Which works">
          {FILTERS.map((item) => <button key={item.value} type="button" aria-pressed={filter === item.value}
            onClick={() => setFilter(item.value)}>{item.label} <kbd>{item.key}</kbd></button>)}
        </div>
        <div role="group" aria-label="Citation distance">
          {([1, 2] as const).map((value) => <button key={value} type="button" aria-pressed={hops === value}
            onClick={() => setHops(value)}>{value} hop{value === 2 ? "s" : ""} <kbd>{value}</kbd></button>)}
        </div>
        {trail.length > 1 && <button type="button" onClick={back}>Back <kbd>u</kbd></button>}
      </div>
    </header>

    <div className="citation-graph-body">
      <div className="citation-graph-canvas">
        {load.state === "loading" && <div className="center-state"><span className="loader large" /><p>Loading the neighbourhood…</p></div>}
        {load.state === "error" && <div className="center-state"><p>{load.message}</p></div>}
        {load.state === "ready" && nodes.length <= 1 && <div className="center-state">
          <p>{filter === "all" ? "No citations of this work are in the graph." : "None of this kind are in the graph."}</p>
        </div>}
        {load.state === "ready" && nodes.length > 1 && <svg viewBox={`0 0 ${CANVAS.width} ${CANVAS.height}`}
          role="img" aria-label={`${nodes.length} works by year`}>
          <g className="citation-graph-axis">
            {layout.ticks.map((tick) => <g key={tick.year ?? "undated"} transform={`translate(${tick.x} 0)`}>
              <line y1={16} y2={CANVAS.height - 30} />
              <text y={CANVAS.height - 12}>{tick.year ?? "n.d."}</text>
            </g>)}
          </g>
          <g className="citation-graph-edges">
            {edges.map(([citing, cited]) => {
              const from = layout.placements.get(citing);
              const to = layout.placements.get(cited);
              if (from === undefined || to === undefined) return null;
              const touches = selected !== center && (citing === selected || cited === selected);
              return <line key={`${citing}-${cited}`} className={touches ? "is-active" : ""} x1={from.x} y1={from.y} x2={to.x} y2={to.y} />;
            })}
          </g>
          <g className="citation-graph-nodes">
            {nodes.map((node) => {
              const place = layout.placements.get(node.id);
              if (place === undefined) return null;
              return <circle key={node.id} data-work={node.id} data-role={node.role}
                data-mark={node.mark ?? undefined}
                className={`${node.inLibrary ? "is-local" : ""} ${node.id === selected ? "is-active" : ""}`}
                cx={place.x} cy={place.y} r={node.role === "center" ? place.r + 3 : place.r}
                onClick={() => setSelected(node.id)} onDoubleClick={() => open(node)}>
                <title>{`${node.title}${node.year === null ? "" : ` (${node.year})`}`}</title>
              </circle>;
            })}
          </g>
          <g className="citation-graph-labels" aria-hidden="true">
            {labels.map((label) => <text key={label.id}
              className={label.id === selected ? "is-active" : label.id === center ? "is-center" : byId.get(label.id)?.inLibrary === true ? "is-local" : ""}
              x={label.x} y={label.y} textAnchor={label.anchor}>{label.text}</text>)}
          </g>
        </svg>}
      </div>

      <aside className="citation-graph-panel" aria-label="Selected work" aria-live="polite">
        {active === undefined ? <p className="quiet-message">Select a work with <kbd>j</kbd>/<kbd>k</kbd> or a click.</p> : <>
          <span className="eyebrow">{ROLE_LABEL[active.role]}</span>
          <h3>{active.title}</h3>
          <p className="citation-graph-byline">
            {active.card.authors.map((author) => author.name).join(", ") || "Unknown author"}
            {active.card.author_count > active.card.authors.length && ` and ${active.card.author_count - active.card.authors.length} more`}
          </p>
          <dl>
            <div><dt>Year</dt><dd>{active.year ?? "Unknown"}</dd></div>
            {active.card.venue !== null && <div><dt>Venue</dt><dd>{active.card.venue.name}</dd></div>}
            <div><dt>Cited by</dt><dd>{active.citedBy?.toLocaleString() ?? "Unknown"}</dd></div>
            {active.hops > 1 && <div><dt>Distance</dt><dd>{active.hops} citations</dd></div>}
            {active.mark !== null && <div><dt>Marked</dt><dd>{active.mark}</dd></div>}
          </dl>
          <div className="citation-graph-actions">
            {activePaper !== undefined && <button type="button" onClick={() => onOpenCopy(activePaper.copy.id)}>Open paper <kbd>↵</kbd></button>}
            {active.id !== center && <button type="button" onClick={() => recenter(active.id)}>Centre here <kbd>.</kbd></button>}
          </div>
          {activePaper === undefined && active.role !== "center" && <p className="quiet-message">Not in your library.</p>}
        </>}
        <footer className="citation-graph-keys">
          <span><kbd>j</kbd>/<kbd>k</kbd> by year</span>
          <span><kbd>0</kbd> this paper</span>
          <span><kbd>a</kbd> <kbd>r</kbd> <kbd>c</kbd> which works</span>
          <span><kbd>1</kbd> <kbd>2</kbd> hops</span>
          <span><kbd>Esc</kbd> close</span>
        </footer>
      </aside>
    </div>
  </section>;
}
