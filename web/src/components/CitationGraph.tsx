import { useCallback, useEffect, useMemo, useState } from "react";

import { historyInspectWork, recordHistory } from "../hooks/useHistoryCapture";
import { api } from "../lib/api";
import { filterNodes, graphNodes, layoutByYear, placeLabels, readingOrder, type GraphFilter, type GraphNode } from "../lib/citationLayout";
import { curate, isEditable, newTagColor, nextMark, popFocus, pushFocus, toggleTag, type Curation, type Focus } from "../lib/graphFocus";
import { paperOfWork, type LibraryPaper } from "../lib/library";
import type { CopyId, Neighbourhood, Tag, WorkCard, WorkId, WorkMark } from "../types";
import { PersonView, VenueView } from "./EntityView";
import { TagPicker, TrailLine, WorkDots, WorkPanel, type GraphActions } from "./GraphPanels";
import "./CitationGraph.css";

type CitationGraphProps = {
  /** The open paper's work, where the graph starts. */
  work: WorkId;
  papers: readonly LibraryPaper[];
  keyboardEnabled: boolean;
  onOpenCopy: (copy: CopyId) => void;
  /** `Y`: add the selected work to a reading list. */
  onAddToList?: (card: WorkCard) => void;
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
  center: "This paper", reference: "Cited by this paper", citing: "Cites this paper", both: "Cites and is cited by this paper",
  distant: "Two citations away", member: "Work",
};

function truncate(text: string, limit: number): string {
  return text.length <= limit ? text : `${text.slice(0, limit - 1).trimEnd()}…`;
}

function failure(reason: unknown, fallback: string): string {
  return reason instanceof Error ? reason.message : fallback;
}


/**
 * The graph overlay. It starts on the open paper's citation neighbourhood and can move to any
 * author (`p`) or venue (`v`) and from there to their works, co-authors and venues; `u` steps
 * back. Marks (`m`) and tags (`t`) set here show at once in every view.
 */
export function CitationGraph({ work, papers, keyboardEnabled, onOpenCopy, onAddToList }: CitationGraphProps) {
  const [trail, setTrail] = useState<Focus[]>([{ kind: "work", id: work }]);
  const focus = trail.at(-1) ?? { kind: "work", id: work };
  const [curation, setCuration] = useState<Curation>(() => new Map());
  const [tags, setTags] = useState<Tag[]>([]);
  const [tagging, setTagging] = useState<WorkCard | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  const [showHidden, setShowHidden] = useState(false);
  const [hops, setHops] = useState<1 | 2>(1);
  const [filter, setFilter] = useState<GraphFilter>("all");

  useEffect(() => { recordHistory({ kind: "graph_opened", work }); }, [work]);
  useEffect(() => {
    const controller = new AbortController();
    api.tags(controller.signal).then(setTags).catch(() => {
      // Without the tag list the chips stay empty; tagging still reports its own errors.
    });
    return () => controller.abort();
  }, []);
  useEffect(() => {
    if (message === null) return;
    const timer = window.setTimeout(() => setMessage(null), 4000);
    return () => window.clearTimeout(timer);
  }, [message]);

  const go = useCallback((next: Focus): void => setTrail((current) => pushFocus(current, next)), []);
  const curated = useCallback((card: WorkCard): WorkCard => curate(card, curation), [curation]);
  const remember = useCallback((card: WorkCard, mark: WorkMark | null, ids: readonly number[]): void => {
    setCuration((current) => new Map(current).set(card.id, { mark, tags: [...ids] }));
  }, []);

  const cycleMark = useCallback((card: WorkCard): void => {
    const next = nextMark(card.mark);
    (next === null ? api.clearMark(card.id) : api.setMark(card.id, next)).then(() => {
      remember(card, next, card.tags);
      setMessage(next === null ? `Cleared the mark on “${truncate(card.title, 50)}”.` : `Marked “${truncate(card.title, 50)}” ${next}.${next === "hidden" ? " H shows hidden works." : ""}`);
    }).catch((reason: unknown) => setMessage(failure(reason, "Could not set the mark.")));
  }, [remember]);

  const toggle = useCallback((card: WorkCard, tag: Tag): void => {
    const had = card.tags.includes(tag.id);
    (had ? api.untagWork(card.id, tag.id) : api.tagWork(card.id, tag.id)).then(() => {
      const ids = toggleTag(card.tags, tag.id);
      remember(card, card.mark, ids);
      setTagging((open) => open?.id === card.id ? { ...open, tags: ids } : open);
      setTags((current) => current.map((entry) => entry.id === tag.id ? { ...entry, work_count: entry.work_count + (had ? -1 : 1) } : entry));
    }).catch((reason: unknown) => setMessage(failure(reason, "Could not change the tag.")));
  }, [remember]);

  const create = useCallback((card: WorkCard, name: string): void => {
    api.createTag(name, newTagColor(tags)).then((tag) => {
      setTags((current) => [...current, tag]);
      toggle(card, tag);
    }).catch((reason: unknown) => setMessage(failure(reason, "Could not create the tag.")));
  }, [tags, toggle]);

  const canOpen = useCallback((card: WorkCard): boolean => card.in_library && paperOfWork(papers, card.id) !== undefined, [papers]);
  const openWork = useCallback((card: WorkCard): void => {
    const paper = card.in_library ? paperOfWork(papers, card.id) : undefined;
    if (paper !== undefined) onOpenCopy(paper.copy.id);
    else go({ kind: "work", id: card.id });
  }, [go, onOpenCopy, papers]);

  const sharedKey = useCallback((event: KeyboardEvent, card: WorkCard | undefined): boolean => {
    switch (event.key) {
      case "u":
      case "Backspace": setTrail(popFocus); return true;
      case "H": setShowHidden((on) => !on); setMessage(showHidden ? "Hidden works are left out." : "Showing hidden works."); return true;
    }
    if (card === undefined) return false;
    switch (event.key) {
      case "m": cycleMark(card); return true;
      case "t": setTagging(card); return true;
      case "Y": if (onAddToList === undefined) return false; onAddToList(card); return true;
      case "v":
        if (card.venue === null) setMessage("This work has no venue in the graph.");
        else go({ kind: "venue", id: card.venue.id });
        return true;
      case "p":
      case "P": {
        // A card lists only the first few authors; the last one then comes from the work itself.
        if (event.key === "P" && card.author_count > card.authors.length) {
          api.work(card.id).then((detail) => {
            const last = detail.authors.at(-1);
            if (last === undefined) setMessage("This work has no authors in the graph.");
            else go({ kind: "person", id: last.id });
          }).catch((reason: unknown) => setMessage(failure(reason, "Could not load the work's authors.")));
          return true;
        }
        const author = event.key === "p" ? card.authors[0] : card.authors.at(-1);
        if (author === undefined) setMessage("This work has no authors in the graph.");
        else go({ kind: "person", id: author.id });
        return true;
      }
    }
    return false;
  }, [cycleMark, go, onAddToList, showHidden]);

  const actions: GraphActions = useMemo(() => ({
    go, back: () => setTrail(popFocus), openWork, canOpen, curate: curated, cycleMark, startTagging: setTagging, addToList: onAddToList, tags, showHidden, sharedKey, trail,
  }), [canOpen, curated, cycleMark, go, onAddToList, openWork, sharedKey, showHidden, tags, trail]);
  const keys = keyboardEnabled && tagging === null;

  return <section className="citation-graph" aria-label="Graph" data-focus={focus.kind} data-local-mode={tagging === null ? undefined : "true"}>
    {focus.kind === "work" && <WorkGraph key={`work-${focus.id}-${trail.length}`} start={focus.id} openPaper={work}
      actions={actions} keyboardEnabled={keys} hops={hops} onHops={setHops} filter={filter} onFilter={setFilter} />}
    {focus.kind === "person" && <PersonView key={`person-${focus.id}-${trail.length}`} person={focus.id} actions={actions} keyboardEnabled={keys} />}
    {focus.kind === "venue" && <VenueView key={`venue-${focus.id}-${trail.length}`} venue={focus.id} actions={actions} keyboardEnabled={keys} />}
    {tagging !== null && <TagPicker card={curated(tagging)} tags={tags} onToggle={(tag) => toggle(curated(tagging), tag)}
      onCreate={(name) => create(curated(tagging), name)} onClose={() => setTagging(null)} />}
    {message !== null && <p className="graph-message" role="status">{message}</p>}
  </section>;
}

type WorkGraphProps = {
  start: WorkId;
  /** The paper the reader has open. */
  openPaper: WorkId;
  actions: GraphActions;
  keyboardEnabled: boolean;
  hops: 1 | 2;
  onHops: (hops: 1 | 2) => void;
  filter: GraphFilter;
  onFilter: (filter: GraphFilter) => void;
};

/** A work's citation neighbourhood on a year axis: references left, citing works right. */
function WorkGraph({ start, openPaper, actions, keyboardEnabled, hops, onHops, filter, onFilter }: WorkGraphProps) {
  const [loaded, setLoaded] = useState<{ key: string; load: Load } | null>(null);
  const key = `${start}:${hops}`;
  const load: Load = useMemo(() => loaded?.key === key ? loaded.load : { state: "loading" }, [key, loaded]);
  const [selected, setSelected] = useState<WorkId | null>(null);
  const { curate: curated, showHidden } = actions;

  useEffect(() => {
    const controller = new AbortController();
    const requested = `${start}:${hops}`;
    api.neighbourhood(start, hops, LIMIT[hops], controller.signal).then((neighbourhood) => {
      setLoaded({ key: requested, load: { state: "ready", neighbourhood } });
      setSelected((current) => current ?? start);
    }).catch((reason: unknown) => {
      if (!controller.signal.aborted) setLoaded({ key: requested, load: { state: "error", message: failure(reason, "Could not load the citation graph.") } });
    });
    return () => controller.abort();
  }, [start, hops]);

  const all = useMemo(() => {
    if (load.state !== "ready") return [];
    const { neighbourhood } = load;
    return graphNodes({ ...neighbourhood, start: curated(neighbourhood.start), works: neighbourhood.works.map((card) => ({ ...curated(card), hops: card.hops })) })
      .map((node) => ({ ...node, mark: node.card.mark }));
  }, [curated, load]);
  const nodes = useMemo(() => filterNodes(all, filter, showHidden), [all, filter, showHidden]);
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
    if (selected === null || selected === openPaper) return;
    const finish = historyInspectWork(selected);
    return () => { finish(); };
  }, [openPaper, selected]);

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
      else if (event.key === "0") { event.preventDefault(); setSelected(start); }
      else if (event.key === "Enter" || event.key === "o") { event.preventDefault(); if (active !== undefined) actions.openWork(active.card); }
      else if (event.key === ".") { event.preventDefault(); if (active !== undefined && active.id !== start) actions.go({ kind: "work", id: active.id }); }
      else if (event.key === "1" || event.key === "2") { event.preventDefault(); onHops(event.key === "1" ? 1 : 2); }
      else if (filterKey !== undefined) { event.preventDefault(); onFilter(filterKey.value); }
      else if (actions.sharedKey(event, active?.card)) event.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [actions, active, keyboardEnabled, onFilter, onHops, order, selected, start]);

  const counts = useMemo(() => ({
    references: all.filter((node) => node.role === "reference" || node.role === "both").length,
    citing: all.filter((node) => node.role === "citing" || node.role === "both").length,
    library: all.filter((node) => node.inLibrary && node.role !== "center").length,
    hidden: all.filter((node) => node.mark === "hidden" && node.role !== "center").length,
  }), [all]);
  const centerTitle = load.state === "ready" ? load.neighbourhood.start.title : "";
  const tagColor = useMemo(() => new Map(actions.tags.map((tag) => [tag.id, tag.color])), [actions.tags]);

  return <>
    <header className="citation-graph-head">
      <div>
        <TrailLine trail={actions.trail} />
        <h2>{centerTitle}</h2>
        {load.state === "ready" && <p className="citation-graph-counts">
          {counts.references} references · {counts.citing} citing works in the graph · {counts.library} in your library
          {counts.hidden > 0 && ` · ${counts.hidden} hidden${showHidden ? " (shown)" : ""}`}
          {load.neighbourhood.truncated && <span className="citation-graph-truncated"> · showing the nearest {LIMIT[hops]}</span>}
        </p>}
      </div>
      <div className="citation-graph-controls">
        <div role="group" aria-label="Which works">
          {FILTERS.map((item) => <button key={item.value} type="button" aria-pressed={filter === item.value}
            onClick={() => onFilter(item.value)}>{item.label} <kbd>{item.key}</kbd></button>)}
        </div>
        <div role="group" aria-label="Citation distance">
          {([1, 2] as const).map((value) => <button key={value} type="button" aria-pressed={hops === value}
            onClick={() => onHops(value)}>{value} hop{value === 2 ? "s" : ""} <kbd>{value}</kbd></button>)}
        </div>
        {actions.trail.length > 1 && <button type="button" onClick={actions.back}>Back <kbd>u</kbd></button>}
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
              const touches = selected !== start && (citing === selected || cited === selected);
              return <line key={`${citing}-${cited}`} className={touches ? "is-active" : ""} x1={from.x} y1={from.y} x2={to.x} y2={to.y} />;
            })}
          </g>
          <WorkDots nodes={nodes} layout={layout} selected={selected} tagColor={tagColor} onSelect={setSelected} onOpen={(node) => actions.openWork(node.card)} />
          <g className="citation-graph-labels" aria-hidden="true">
            {labels.map((label) => <text key={label.id}
              className={label.id === selected ? "is-active" : label.id === start ? "is-center" : byId.get(label.id)?.inLibrary === true ? "is-local" : ""}
              x={label.x} y={label.y} textAnchor={label.anchor}>{label.text}</text>)}
          </g>
        </svg>}
      </div>

      <aside className="citation-graph-panel" aria-label="Selected work" aria-live="polite">
        {active === undefined ? <p className="quiet-message">Select a work with <kbd>j</kbd>/<kbd>k</kbd> or a click.</p>
          : <WorkPanel card={active.card} eyebrow={ROLE_LABEL[active.role]} tags={actions.tags} canOpen={actions.canOpen(active.card)}
            isCenter={active.id === start} onOpen={() => actions.openWork(active.card)} onCenter={() => actions.go({ kind: "work", id: active.id })}
            onPerson={(id) => actions.go({ kind: "person", id })} onVenue={(id) => actions.go({ kind: "venue", id })}
            onMark={() => actions.cycleMark(active.card)} onTag={() => actions.startTagging(active.card)}
            onAddToList={actions.addToList === undefined ? undefined : () => actions.addToList?.(active.card)}
            extra={active.hops > 1 ? <div><dt>Distance</dt><dd>{active.hops} citations</dd></div> : undefined} />}
        <footer className="citation-graph-keys">
          <span><kbd>j</kbd>/<kbd>k</kbd> by year</span>
          <span><kbd>0</kbd> centre</span>
          <span><kbd>a</kbd> <kbd>r</kbd> <kbd>c</kbd> which works</span>
          <span><kbd>1</kbd> <kbd>2</kbd> hops</span>
          <span><kbd>p</kbd>/<kbd>P</kbd> first/last author</span>
          <span><kbd>v</kbd> venue</span>
          <span><kbd>m</kbd> mark <kbd>t</kbd> tags <kbd>H</kbd> hidden</span>
          <span><kbd>u</kbd> back <kbd>Esc</kbd> close</span>
        </footer>
      </aside>
    </div>
  </>;
}
