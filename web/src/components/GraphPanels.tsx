import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import type { GraphNode, layoutByYear } from "../lib/citationLayout";
import { isNewTagName, matchingTags, yearBars, type Focus } from "../lib/graphFocus";
import type { Tag, TagId, WorkCard, WorkId, YearCount } from "../types";

/** A work's tags as coloured chips; unknown IDs (a tag deleted elsewhere) are left out. */
export function TagChips({ ids, tags }: { ids: readonly TagId[]; tags: readonly Tag[] }) {
  const shown = tags.filter((tag) => ids.includes(tag.id));
  if (shown.length === 0) return null;
  return <ul className="graph-tags" aria-label="Tags">
    {shown.map((tag) => <li key={tag.id} style={{ borderColor: tag.color, color: tag.color }}>{tag.name}</li>)}
  </ul>;
}

type WorkPanelProps = {
  card: WorkCard;
  eyebrow: string;
  tags: readonly Tag[];
  /** Copy to open when the work is in the library. */
  canOpen: boolean;
  isCenter: boolean;
  onOpen: () => void;
  onCenter: () => void;
  onPerson: (person: number) => void;
  onVenue: (venue: number) => void;
  onMark: () => void;
  onTag: () => void;
  onAddToList?: () => void;
  extra?: ReactNode;
};

/** The selected work in any graph view: what it is, where it leads, and its tags and mark. */
export function WorkPanel(props: WorkPanelProps) {
  const { card } = props;
  const venue = card.venue;
  return <>
    <span className="eyebrow">{props.eyebrow}</span>
    <h3>{card.title}</h3>
    <p className="citation-graph-byline">
      {card.authors.length === 0 ? "Unknown author" : card.authors.map((author, at) => <span key={author.id}>
        {at > 0 && ", "}
        <button type="button" className="graph-link" title="Open this person (p)" onClick={() => props.onPerson(author.id)}>{author.name}</button>
      </span>)}
      {card.author_count > card.authors.length && ` and ${card.author_count - card.authors.length} more`}
    </p>
    <dl>
      <div><dt>Year</dt><dd>{card.year ?? "Unknown"}</dd></div>
      {venue !== null && <div><dt>Venue</dt><dd>
        <button type="button" className="graph-link" title="Open this venue (v)" onClick={() => props.onVenue(venue.id)}>{venue.name}</button>
      </dd></div>}
      <div><dt>Cited by</dt><dd>{card.cited_by_count?.toLocaleString() ?? "Unknown"}</dd></div>
      {props.extra}
      <div><dt>Mark</dt><dd data-mark={card.mark ?? "none"}>{card.mark ?? "none"} <kbd>m</kbd></dd></div>
    </dl>
    <TagChips ids={card.tags} tags={props.tags} />
    <div className="citation-graph-actions">
      {props.canOpen && <button type="button" onClick={props.onOpen}>Open paper <kbd>↵</kbd></button>}
      {!props.isCenter && <button type="button" onClick={props.onCenter}>Citations <kbd>.</kbd></button>}
      <button type="button" onClick={props.onMark}>Mark <kbd>m</kbd></button>
      <button type="button" onClick={props.onTag}>Tags <kbd>t</kbd></button>
      {props.onAddToList !== undefined && <button type="button" onClick={props.onAddToList}>List <kbd>Y</kbd></button>}
    </div>
    {!card.in_library && !props.isCenter && <p className="quiet-message">Not in your library.</p>}
  </>;
}

type TagPickerProps = {
  card: WorkCard;
  tags: readonly Tag[];
  onToggle: (tag: Tag) => void;
  onCreate: (name: string) => void;
  onClose: () => void;
};

/**
 * `t`: tick or untick the selected work's tags. Typing filters; ↑/↓ or Ctrl-n/p move; Enter
 * toggles the active tag, or creates the typed name when it is new; Esc closes.
 */
export function TagPicker({ card, tags, onToggle, onCreate, onClose }: TagPickerProps) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const shown = useMemo(() => matchingTags(tags, query), [query, tags]);
  const creating = isNewTagName(tags, query);
  const rows = shown.length + (creating ? 1 : 0);
  const at = Math.min(active, Math.max(0, rows - 1));

  useEffect(() => { input.current?.focus(); }, []);

  const choose = (index: number): void => {
    const tag = shown[index];
    if (tag !== undefined) onToggle(tag);
    else if (creating) { onCreate(query.trim()); setQuery(""); }
  };

  return <div className="graph-tag-picker" role="dialog" aria-label={`Tags of ${card.title}`}>
    <header><span className="eyebrow">Tags</span><strong>{card.title}</strong></header>
    <input ref={input} value={query} placeholder="Filter or name a new tag" aria-label="Tag name" maxLength={80}
      onChange={(event) => { setQuery(event.target.value); setActive(0); }}
      onKeyDown={(event) => {
        if (event.nativeEvent.isComposing) return;
        const down = event.key === "ArrowDown" || (event.ctrlKey && event.key === "n");
        const up = event.key === "ArrowUp" || (event.ctrlKey && event.key === "p");
        if (down || up) { event.preventDefault(); setActive(Math.max(0, Math.min(rows - 1, at + (down ? 1 : -1)))); }
        else if (event.key === "Enter") { event.preventDefault(); choose(at); }
        else if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onClose(); }
      }} />
    <ul role="listbox" aria-multiselectable="true">
      {shown.map((tag, index) => <li key={tag.id} role="option" aria-selected={card.tags.includes(tag.id)}
        className={index === at ? "is-active" : ""} onMouseEnter={() => setActive(index)} onClick={() => onToggle(tag)}>
        <span aria-hidden="true">{card.tags.includes(tag.id) ? "☑" : "☐"}</span>
        <span className="graph-tag-swatch" style={{ background: tag.color }} />
        {tag.name} <small>{tag.work_count}</small>
      </li>)}
      {creating && <li role="option" aria-selected={false} className={at === shown.length ? "is-active" : ""}
        onClick={() => choose(shown.length)}>+ Create “{query.trim()}”</li>}
      {rows === 0 && <li className="quiet-message">No tags yet. Type a name.</li>}
    </ul>
    <footer><kbd>↑</kbd><kbd>↓</kbd> move <kbd>↵</kbd> toggle or create <kbd>Esc</kbd> done</footer>
  </div>;
}

/** Works per year on a linear axis, the library's share drawn over them. */
export function YearBars({ timeline, label }: { timeline: readonly YearCount[]; label: string }) {
  const size = { width: 1000, height: 64 };
  const { bars, first, last } = useMemo(() => yearBars(timeline, size.width, size.height - 14), [size.height, size.width, timeline]);
  if (bars.length === 0) return null;
  const total = timeline.reduce((sum, entry) => sum + entry.work_count, 0);
  return <svg className="graph-year-bars" viewBox={`0 0 ${size.width} ${size.height}`} preserveAspectRatio="none"
    role="img" aria-label={`${label}: ${total} works from ${first} to ${last}`}>
    {bars.map((bar) => <g key={bar.year}>
      <rect x={bar.x} y={size.height - 14 - bar.height} width={bar.width} height={bar.height}>
        <title>{`${bar.year}: ${timeline.find((entry) => entry.year === bar.year)?.work_count ?? 0} works`}</title>
      </rect>
      {bar.libraryHeight > 0 && <rect className="is-local" x={bar.x} y={size.height - 14 - bar.libraryHeight} width={bar.width} height={bar.libraryHeight} />}
    </g>)}
    <text x={0} y={size.height - 2}>{first}</text>
    <text x={size.width} y={size.height - 2} textAnchor="end">{last}</text>
  </svg>;
}

/** What every view of the overlay can do; built once by the overlay and handed down. */
export type GraphActions = {
  go: (focus: Focus) => void;
  back: () => void;
  /** Open the paper when it is in the library, else centre the citation graph on it. */
  openWork: (card: WorkCard) => void;
  canOpen: (card: WorkCard) => boolean;
  curate: (card: WorkCard) => WorkCard;
  cycleMark: (card: WorkCard) => void;
  startTagging: (card: WorkCard) => void;
  addToList?: (card: WorkCard) => void;
  tags: readonly Tag[];
  showHidden: boolean;
  /** Keys every view shares (back, mark, tags, person, venue, lists, hidden); true when used. */
  sharedKey: (event: KeyboardEvent, card: WorkCard | undefined) => boolean;
  trail: readonly Focus[];
};

const FOCUS_LABEL: Readonly<Record<Focus["kind"], string>> = { work: "Citations", person: "Person", venue: "Venue" };

/** `Citations › Person › Venue`: where the overlay has been since it opened. */
export function TrailLine({ trail }: { trail: readonly Focus[] }) {
  return <span className="eyebrow graph-trail">
    {trail.map((focus, at) => <span key={at} aria-current={at === trail.length - 1 ? "step" : undefined}>
      {at > 0 && " › "}{FOCUS_LABEL[focus.kind]}
    </span>)}
  </span>;
}

type WorkDotsProps = {
  nodes: readonly GraphNode[];
  layout: ReturnType<typeof layoutByYear>;
  selected: WorkId | null;
  tagColor: ReadonlyMap<number, string>;
  onSelect: (id: WorkId) => void;
  onOpen: (node: GraphNode) => void;
};

/** Works as circles on the year layout, each with a dot in its first tag's colour. */
export function WorkDots({ nodes, layout, selected, tagColor, onSelect, onOpen }: WorkDotsProps) {
  return <g className="citation-graph-nodes">
    {nodes.map((node) => {
      const place = layout.placements.get(node.id);
      if (place === undefined) return null;
      const r = node.role === "center" ? place.r + 3 : place.r;
      const color = node.card.tags.map((id) => tagColor.get(id)).find((value) => value !== undefined);
      return <g key={node.id}>
        <circle data-work={node.id} data-role={node.role} data-mark={node.mark ?? undefined}
          className={`${node.inLibrary ? "is-local" : ""} ${node.id === selected ? "is-active" : ""}`}
          cx={place.x} cy={place.y} r={r} onClick={() => onSelect(node.id)} onDoubleClick={() => onOpen(node)}>
          <title>{`${node.title}${node.year === null ? "" : ` (${node.year})`}`}</title>
        </circle>
        {color !== undefined && <circle className="citation-graph-tag" data-tagged={node.id} cx={place.x + r * 0.8} cy={place.y - r * 0.8} r={2.6} fill={color} />}
      </g>;
    })}
  </g>;
}
