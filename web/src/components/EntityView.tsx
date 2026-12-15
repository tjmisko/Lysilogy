import { useEffect, useMemo, useState, type ReactNode } from "react";

import { api } from "../lib/api";
import { filterNodes, layoutByYear, memberNodes, placeLabels, readingOrder } from "../lib/citationLayout";
import { isEditable, nextPane, nextSince, sinceChoices, stepItem, type Pane, type PaneItem } from "../lib/graphFocus";
import type { PersonDetail, PersonId, VenueDetail, VenueId, WorkCard, YearCount } from "../types";
import { TrailLine, WorkDots, WorkPanel, YearBars, type GraphActions } from "./GraphPanels";

const CANVAS = { width: 1000, height: 420 } as const;
/** The venue view draws its newest works, up to the server's page cap. */
const VENUE_WORKS = 500;
const LABELS = 8;

type Load<T> = { state: "loading" } | { state: "error"; message: string } | { state: "ready"; data: T };

/**
 * Fetch `key`'s data once per key; a stale reply never replaces a newer one. `previous` is the
 * last data loaded under any key, to keep on screen while the next loads.
 */
function useLoad<T>(key: string, fetch: (signal: AbortSignal) => Promise<T>): { load: Load<T>; previous: T | null } {
  const [loaded, setLoaded] = useState<{ key: string; load: Load<T> } | null>(null);
  useEffect(() => {
    const controller = new AbortController();
    fetch(controller.signal).then((data) => setLoaded({ key, load: { state: "ready", data } })).catch((reason: unknown) => {
      if (!controller.signal.aborted) setLoaded({ key, load: { state: "error", message: reason instanceof Error ? reason.message : "Could not load." } });
    });
    return () => controller.abort();
    // `fetch` is rebuilt every render; the key names what it fetches.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  const previous = loaded?.load.state === "ready" ? loaded.load.data : null;
  return { load: loaded?.key === key ? loaded.load : { state: "loading" }, previous };
}

const years = (first: number | null, last: number | null): string =>
  first === null ? "" : first === last ? `${first}` : `${first}–${last ?? ""}`;

function workItem(card: WorkCard): PaneItem {
  return { kind: "work", id: card.id, label: card.title, detail: [card.year ?? "n.d.", card.in_library ? "in library" : ""].filter(Boolean).join(" · ") };
}

type EntityProps = {
  eyebrow: string;
  title: string;
  subtitle: ReactNode;
  timeline: readonly YearCount[];
  /** Works drawn on the year axis; the first pane walks them by year. */
  works: readonly WorkCard[];
  /** Panes after the works pane. */
  panes: readonly Pane[];
  controls?: ReactNode;
  footer: ReactNode;
  actions: GraphActions;
  keyboardEnabled: boolean;
  /** View-specific keys, tried before the shared ones; true when used. */
  onKey?: (event: KeyboardEvent) => boolean;
};

/** A person or venue over time: works per year, the works on a year axis, and lists to move on from. */
function EntityGraph({ eyebrow, title, subtitle, timeline, works, panes: extra, controls, footer, actions, keyboardEnabled, onKey }: EntityProps) {
  const { curate: curated, showHidden } = actions;
  const cards = useMemo(() => works.map(curated), [curated, works]);
  const nodes = useMemo(() => filterNodes(memberNodes(cards), "all", showHidden), [cards, showHidden]);
  const order = useMemo(() => readingOrder(nodes), [nodes]);
  const layout = useMemo(() => layoutByYear(nodes, CANVAS), [nodes]);
  const panes = useMemo<Pane[]>(() => [{ key: "works", title: "Works by year", items: order.map((node) => workItem(node.card)) }, ...extra], [extra, order]);
  const [cursor, setCursor] = useState({ pane: 0, index: 0 });
  const pane = panes[cursor.pane];
  const item = pane === undefined ? undefined : pane.items[Math.min(cursor.index, Math.max(0, pane.items.length - 1))];
  const cardOf = useMemo(() => new Map(cards.map((card) => [card.id, card])), [cards]);
  const selectedCard = item?.kind === "work" ? (cardOf.get(item.id) ?? undefined) : undefined;
  const tagColor = useMemo(() => new Map(actions.tags.map((tag) => [tag.id, tag.color])), [actions.tags]);
  const labels = useMemo(() => {
    const selected = selectedCard?.id;
    const rest = nodes.filter((node) => node.id !== selected);
    const ranked = [
      ...nodes.filter((node) => node.id === selected),
      ...rest.filter((node) => node.mark === "pinned"),
      ...rest.filter((node) => node.inLibrary && node.mark === null),
      ...rest.filter((node) => !node.inLibrary && node.mark === null).sort((a, b) => (b.citedBy ?? 0) - (a.citedBy ?? 0)).slice(0, LABELS),
    ];
    return placeLabels(ranked.map((node) => ({ id: node.id, text: node.title.length > 34 ? `${node.title.slice(0, 33)}…` : node.title })), layout, CANVAS);
  }, [layout, nodes, selectedCard?.id]);

  const activate = (target: PaneItem | undefined): void => {
    if (target === undefined) return;
    if (target.kind === "person") actions.go({ kind: "person", id: target.id });
    else if (target.kind === "venue") actions.go({ kind: "venue", id: target.id });
    else {
      const card = cardOf.get(target.id);
      if (card !== undefined) actions.openWork(card);
    }
  };
  const selectWork = (id: number): void => {
    const at = panes.findIndex((entry) => entry.items.some((row) => row.kind === "work" && row.id === id));
    if (at >= 0) setCursor({ pane: at, index: panes[at]?.items.findIndex((entry) => entry.kind === "work" && entry.id === id) ?? 0 });
  };

  useEffect(() => {
    if (!keyboardEnabled) return;
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || isEditable(event.target)) return;
      const used = ((): boolean => {
        if (onKey?.(event) === true) return true;
        switch (event.key) {
          case "j": case "ArrowDown": case "l": case "ArrowRight": setCursor({ ...cursor, index: stepItem(pane, cursor.index, 1) }); return true;
          case "k": case "ArrowUp": case "h": case "ArrowLeft": setCursor({ ...cursor, index: stepItem(pane, cursor.index, -1) }); return true;
          case "G": setCursor({ ...cursor, index: stepItem(pane, 0, Infinity) }); return true;
          case "0": setCursor({ ...cursor, index: 0 }); return true;
          case "]": case "[": setCursor({ pane: nextPane(panes, cursor.pane, event.key === "]" ? 1 : -1), index: 0 }); return true;
          case "Enter": case "o": activate(item); return true;
          case ".": if (selectedCard === undefined) return false; actions.go({ kind: "work", id: selectedCard.id }); return true;
        }
        return actions.sharedKey(event, selectedCard);
      })();
      if (used) event.preventDefault();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  });

  return <>
    <header className="citation-graph-head">
      <div>
        <TrailLine trail={actions.trail} />
        <h2><span className="eyebrow">{eyebrow}</span> {title}</h2>
        <p className="citation-graph-counts">{subtitle}</p>
      </div>
      <div className="citation-graph-controls">
        {controls}
        {actions.trail.length > 1 && <button type="button" onClick={actions.back}>Back <kbd>u</kbd></button>}
      </div>
    </header>
    <div className="citation-graph-body">
      <div className="entity-main">
        <YearBars timeline={timeline} label={`${title} by year`} />
        <div className="citation-graph-canvas">
          {nodes.length === 0 ? <div className="center-state"><p>No works to draw.</p></div>
            : <svg viewBox={`0 0 ${CANVAS.width} ${CANVAS.height}`} role="img" aria-label={`${nodes.length} works by year`}>
              <g className="citation-graph-axis">
                {layout.ticks.map((tick) => <g key={tick.year ?? "undated"} transform={`translate(${tick.x} 0)`}>
                  <line y1={16} y2={CANVAS.height - 30} />
                  <text y={CANVAS.height - 12}>{tick.year ?? "n.d."}</text>
                </g>)}
              </g>
              <WorkDots nodes={nodes} layout={layout} selected={selectedCard?.id ?? null} tagColor={tagColor}
                onSelect={selectWork} onOpen={(node) => actions.openWork(node.card)} />
              <g className="citation-graph-labels" aria-hidden="true">
                {labels.map((label) => <text key={label.id} className={label.id === selectedCard?.id ? "is-active" : cardOf.get(label.id)?.in_library === true ? "is-local" : ""}
                  x={label.x} y={label.y} textAnchor={label.anchor}>{label.text}</text>)}
              </g>
            </svg>}
        </div>
        <div className="entity-panes">
          {panes.map((entry, at) => <section key={entry.key} className={`entity-pane ${at === cursor.pane ? "is-current" : ""}`} aria-label={entry.title} data-pane={entry.key}>
            <h3>{entry.title} <small>{entry.items.length}</small></h3>
            {entry.items.length === 0 ? <p className="quiet-message">None.</p> : <ol>
              {entry.items.map((row, index) => {
                const current = at === cursor.pane && row === item;
                return <li key={`${row.kind}-${row.id}`} className={current ? "is-active" : ""} data-kind={row.kind} data-id={row.id}
                  ref={current ? (node) => node?.scrollIntoView({ block: "nearest" }) : undefined}
                  onClick={() => setCursor({ pane: at, index })} onDoubleClick={() => activate(row)}>
                  <span>{row.label}</span><small>{row.detail}</small>
                </li>;
              })}
            </ol>}
          </section>)}
        </div>
      </div>
      <aside className="citation-graph-panel" aria-label="Selected" aria-live="polite">
        {selectedCard !== undefined
          ? <WorkPanel card={selectedCard} eyebrow={selectedCard.in_library ? "In your library" : "Work"} tags={actions.tags}
            canOpen={actions.canOpen(selectedCard)} isCenter={false} onOpen={() => actions.openWork(selectedCard)}
            onCenter={() => actions.go({ kind: "work", id: selectedCard.id })} onPerson={(id) => actions.go({ kind: "person", id })}
            onVenue={(id) => actions.go({ kind: "venue", id })} onMark={() => actions.cycleMark(selectedCard)}
            onTag={() => actions.startTagging(selectedCard)}
            onAddToList={actions.addToList === undefined ? undefined : () => actions.addToList?.(selectedCard)} />
          : item !== undefined && <>
            <span className="eyebrow">{item.kind === "person" ? "Person" : "Venue"}</span>
            <h3>{item.label}</h3>
            <p className="citation-graph-byline">{item.detail}</p>
            <div className="citation-graph-actions">
              <button type="button" onClick={() => activate(item)}>Open {item.kind} <kbd>↵</kbd></button>
            </div>
          </>}
        <footer className="citation-graph-keys">
          <span><kbd>j</kbd>/<kbd>k</kbd> move</span>
          <span><kbd>[</kbd> <kbd>]</kbd> other lists</span>
          <span><kbd>↵</kbd> open</span>
          <span><kbd>.</kbd> citations</span>
          <span><kbd>p</kbd> <kbd>v</kbd> author, venue</span>
          <span><kbd>m</kbd> mark <kbd>t</kbd> tags <kbd>H</kbd> hidden</span>
          {footer}
          <span><kbd>u</kbd> back <kbd>Esc</kbd> close</span>
        </footer>
      </aside>
    </div>
  </>;
}

function Pending({ load, actions }: { load: Load<unknown>; actions: GraphActions }) {
  return <>
    <header className="citation-graph-head"><div><TrailLine trail={actions.trail} /></div></header>
    <div className="center-state">
      {load.state === "error" ? <p>{load.message}</p> : <><span className="loader large" /><p>Loading…</p></>}
    </div>
  </>;
}

/** A person over time: their works by year, co-authors (`s` narrows them to recent years) and venues. */
export function PersonView({ person, actions, keyboardEnabled }: { person: PersonId; actions: GraphActions; keyboardEnabled: boolean }) {
  const choices = useMemo(() => sinceChoices(new Date().getFullYear()), []);
  const [since, setSince] = useState<number | null>(null);
  const { load, previous } = useLoad<PersonDetail>(`${person}:${since ?? ""}`, (signal) => api.person(person, since, signal));
  // The previous detail stays on screen while a new co-author window loads.
  const detail = load.state === "ready" ? load.data : previous?.person.id === person ? previous : null;
  const panes = useMemo<Pane[]>(() => detail === null ? [] : [
    {
      key: "coauthors",
      title: since === null ? "Co-authors" : `Co-authors since ${since}`,
      items: detail.coauthors.map((entry) => ({ kind: "person", id: entry.person, label: entry.name, detail: `${entry.work_count} shared` })),
    },
    {
      key: "venues",
      title: "Venues",
      items: detail.venues.map((entry) => ({ kind: "venue", id: entry.venue.id, label: entry.venue.name, detail: `${entry.work_count} · ${years(entry.first_year, entry.last_year)}` })),
    },
  ], [detail, since]);
  if (detail === null) return <Pending load={load} actions={actions} />;
  const library = detail.works.filter((card) => card.in_library).length;
  const cut = (shown: number, total: number): string => shown < total ? `${shown} of ${total}` : `${total}`;
  return <EntityGraph eyebrow="Person" title={detail.person.name} timeline={detail.timeline} works={detail.works} panes={panes}
    actions={actions} keyboardEnabled={keyboardEnabled}
    subtitle={<>{cut(detail.works.length, detail.work_total)} works · {library} in your library · {cut(detail.coauthors.length, detail.coauthor_total)} co-authors · {detail.venues.length} venues
      {detail.person.orcid !== null && ` · ORCID ${detail.person.orcid}`}
      {detail.person.aliases.length > 0 && ` · also ${detail.person.aliases.slice(0, 3).join(", ")}`}</>}
    controls={<div role="group" aria-label="Co-authors since">
      {choices.map((choice) => <button key={choice ?? "all"} type="button" aria-pressed={since === choice} onClick={() => setSince(choice)}>
        {choice === null ? "All years" : `Since ${choice}`}
      </button>)}
      <kbd>s</kbd>
    </div>}
    footer={<span><kbd>s</kbd> co-authors since</span>}
    onKey={(event) => {
      if (event.key !== "s") return false;
      setSince(nextSince(since, choices));
      return true;
    }} />;
}

/** A venue over time: works per year, its newest works, the library's works there and its frequent authors. */
export function VenueView({ venue, actions, keyboardEnabled }: { venue: VenueId; actions: GraphActions; keyboardEnabled: boolean }) {
  const { load } = useLoad<VenueDetail>(`${venue}`, (signal) => api.venue(venue, VENUE_WORKS, signal));
  const detail = load.state === "ready" ? load.data : null;
  const panes = useMemo<Pane[]>(() => detail === null ? [] : [
    { key: "library", title: "In your library", items: detail.library_works.map(workItem) },
    {
      key: "authors",
      title: "Frequent authors",
      items: detail.authors.map((entry) => ({ kind: "person", id: entry.person, label: entry.name, detail: `${entry.work_count} works` })),
    },
  ], [detail]);
  const works = useMemo(() => {
    if (detail === null) return [];
    const shown = new Set(detail.works.items.map((card) => card.id));
    return [...detail.works.items, ...detail.library_works.filter((card) => !shown.has(card.id))];
  }, [detail]);
  if (detail === null) return <Pending load={load} actions={actions} />;
  const total = detail.timeline.reduce((sum, entry) => sum + entry.work_count, 0);
  const library = detail.timeline.reduce((sum, entry) => sum + entry.library_count, 0);
  return <EntityGraph eyebrow={detail.venue.kind ?? "Venue"} title={detail.venue.name} timeline={detail.timeline} works={works} panes={panes}
    actions={actions} keyboardEnabled={keyboardEnabled}
    subtitle={<>{detail.works.total.toLocaleString()} works in the graph{detail.works.total > detail.works.items.length && ` (the newest ${detail.works.items.length} drawn)`}
      {total < detail.works.total && ` · ${detail.works.total - total} undated`} · {library} in your library
      {detail.venue.publisher !== null && ` · ${detail.venue.publisher}`}</>}
    footer={null} />;
}
