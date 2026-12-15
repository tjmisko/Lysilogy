import { useEffect, useMemo, useRef, useState, type CSSProperties } from "react";

import { api } from "../lib/api";
import { spatialNeighbor, type Direction } from "../lib/spatialNavigation";
import type { CopyId } from "../types";
import { authorSurnames } from "../lib/authors";
import { bylineOf, copiesLabel, type LibraryPaper } from "../lib/library";
import { PaperPreview } from "./PaperPreview";
import "./HomePage.css";

type HomePageProps = {
  papers: LibraryPaper[];
  query: string;
  onQuery: (query: string) => void;
  activeId: CopyId | null;
  onActive: (id: CopyId) => void;
  onSelect: (id: CopyId) => void;
  keyboardEnabled: boolean;
  darkInk: boolean;
  onToggleInk: () => void;
};

type Filter = "all" | "identified" | "unidentified";
type Layout = "gallery" | "two-column" | "list" | "details";
const layouts: { value: Layout; label: string; icon: string }[] = [
  { value: "gallery", label: "Gallery", icon: "▦" },
  { value: "two-column", label: "Two columns", icon: "☷ ☷" },
  { value: "list", label: "List", icon: "☷" },
  { value: "details", label: "Details", icon: "▤" },
];
const layoutKey = "lysilogy.home.layout";
function storedLayout(): Layout {
  try {
    const value = window.localStorage.getItem(layoutKey);
    return layouts.find((layout) => layout.value === value)?.value ?? "gallery";
  } catch { return "gallery"; }
}
const collator = new Intl.Collator(undefined, { sensitivity: "base" });
const accents = ["#dec282", "#aaa0d8", "#8dc1af", "#d49e87", "#9cb4d4", "#c2bf94"];

const columnLimits = { min: 1, max: 12 };
const columnsKey = "lysilogy.home.columns";

function storedColumns(): number | null {
  try {
    const value = Number(window.localStorage.getItem(columnsKey));
    return Number.isInteger(value) && value >= columnLimits.min && value <= columnLimits.max ? value : null;
  } catch {
    return null;
  }
}

function paperAccent(id: CopyId): string {
  return accents[(id * 2654435761 >>> 0) % accents.length] ?? "#dec282";
}

/** How the paper stands: unreadable, not yet matched to a record, or its reading status. */
function paperStatus(paper: LibraryPaper): { key: string; label: string } {
  if (paper.copy.extract_error !== null) return { key: "failed", label: "No text extracted" };
  if (paper.copy.format !== "pdf") return { key: "discovered", label: paper.copy.format.toUpperCase() };
  if (paper.work === null) return { key: "discovered", label: "Unidentified" };
  if (paper.readingStatus === "read") return { key: "ready", label: "Read" };
  if (paper.readingStatus === "reading") return { key: "analyzing", label: "Reading" };
  return { key: "extracted", label: "Identified" };
}

/** Splits "Main: Sub" or "Main — Sub" so the subtitle can sit quieter under the title. */
function TitleLines({ id, title }: { id: string; title: string }) {
  const match = /^(.+?)\s*(?:—|–|:)\s+(.+)$/u.exec(title);
  return <>
    <h2 id={id} title={title}>{match?.[1] ?? title}</h2>
    <span className="paper-card-subtitle" aria-hidden="true">{match?.[2]}</span>
  </>;
}

export function HomePage({ papers, query, onQuery, activeId, onActive, onSelect, keyboardEnabled, darkInk, onToggleInk }: HomePageProps) {
  const [filter, setFilter] = useState<Filter>("all");
  const [sort, setSort] = useState("title");
  const [columns, setColumns] = useState<number | null>(storedColumns);
  const [layout, setLayout] = useState<Layout>(storedLayout);
  const searchRef = useRef<HTMLInputElement>(null);
  const gridRef = useRef<HTMLUListElement>(null);
  const identified = papers.filter((paper) => paper.work !== null).length;
  const visible = useMemo(() => {
    const words = query.trim().toLocaleLowerCase().split(/\s+/u).filter(Boolean);
    return papers.filter((paper) => {
      if ((filter === "identified" && paper.work === null) || (filter === "unidentified" && paper.work !== null)) return false;
      const text = [paper.title, ...paper.authors, paper.year ?? "", paper.work?.venue?.name ?? "", paper.copy.path].join(" ").toLocaleLowerCase();
      return words.every((word) => text.includes(word));
    }).sort((a, b) => {
      if (sort === "newest") {
        const difference = (b.year ?? 0) - (a.year ?? 0);
        if (difference !== 0) return difference;
      }
      return collator.compare(a.title, b.title);
    });
  }, [filter, papers, query, sort]);
  const selectedId = visible.find((paper) => paper.copy.id === activeId)?.copy.id ?? visible[0]?.copy.id;

  useEffect(() => {
    if (!keyboardEnabled) return;
    const frame = window.requestAnimationFrame(() => {
      const card = gridRef.current?.querySelector<HTMLButtonElement>('.paper-card[tabindex="0"]');
      card?.focus({ preventScroll: true });
      card?.scrollIntoView({ block: "nearest", inline: "nearest" });
    });
    return () => window.cancelAnimationFrame(frame);
  }, [keyboardEnabled]);

  useEffect(() => {
    if (!keyboardEnabled) return;
    const focusCard = (card: HTMLButtonElement | undefined): void => {
      card?.focus({ preventScroll: true });
      card?.scrollIntoView({ block: "nearest", inline: "nearest" });
    };
    const navigate = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return;
      const target = event.target;
      const cards = Array.from(gridRef.current?.querySelectorAll<HTMLButtonElement>(".paper-card") ?? []);
      if (target === searchRef.current) {
        if (["ArrowDown", "Enter", "Escape"].includes(event.key)) {
          event.preventDefault();
          focusCard(cards.find((card) => card.dataset.copyId === String(selectedId)));
        }
        return;
      }
      if (target instanceof HTMLElement && (target.matches("input, textarea, select") || target.isContentEditable)) return;
      if (event.key === "I") {
        event.preventDefault();
        onToggleInk();
        return;
      }
      if (layout === "gallery" && ["+", "=", "-", "_"].includes(event.key)) {
        event.preventDefault();
        const rendered = gridRef.current === null ? 0 : getComputedStyle(gridRef.current).gridTemplateColumns.split(" ").length;
        const delta = event.key === "+" || event.key === "=" ? -1 : 1;
        // Zooming in means fewer, larger columns.
        setColumns((current) => {
          const next = Math.min(columnLimits.max, Math.max(columnLimits.min, (current ?? rendered) + delta));
          try { window.localStorage.setItem(columnsKey, String(next)); } catch { /* the zoom still applies this session */ }
          return next;
        });
        return;
      }
      if (event.key === "/") {
        event.preventDefault();
        searchRef.current?.focus();
        return;
      }
      const directions: Partial<Record<string, Direction>> = {
        ArrowLeft: "left", h: "left", ArrowRight: "right", l: "right",
        ArrowUp: "up", k: "up", ArrowDown: "down", j: "down",
      };
      const direction = directions[event.key];
      if (direction !== undefined) {
        event.preventDefault();
        const focused = cards.findIndex((card) => card === target);
        const origin = focused >= 0 ? focused : cards.findIndex((card) => card.dataset.copyId === String(selectedId));
        const next = spatialNeighbor(cards.map((card, section) => {
          const { left, right, top, bottom } = card.getBoundingClientRect();
          return { left, right, top, bottom, section };
        }), origin, direction);
        focusCard(cards[next ?? origin]);
      } else if (["Home", "End", "G"].includes(event.key)) {
        event.preventDefault();
        focusCard(event.key === "Home" ? cards[0] : cards.at(-1));
      } else if ((event.key === "Enter" || event.key === "o") && selectedId !== undefined) {
        // Enter on toolbar controls retains its native action.
        if (event.key === "Enter" && target instanceof HTMLElement && target.closest("button, a") !== null
          && !target.closest(".paper-card")) return;
        event.preventDefault();
        onSelect(selectedId);
      }
    };
    window.addEventListener("keydown", navigate);
    return () => window.removeEventListener("keydown", navigate);
  }, [keyboardEnabled, layout, onSelect, onToggleInk, selectedId, visible]);

  return <section className={`home-page${darkInk ? " dark-ink" : ""}`}>
    <div className="home-controls">
      <label className="home-search">
        <span aria-hidden="true">⌕</span>
        <input ref={searchRef} type="search" aria-label="Search papers" value={query} placeholder="Search title, author, or year" onChange={(event) => onQuery(event.target.value)} />
        <kbd aria-hidden="true">/</kbd>
      </label>
      <div className="home-filters" role="group" aria-label="Filter papers">
        {([["all", "All papers"], ["identified", "Identified"], ["unidentified", "Unidentified"]] as const).map(([value, label]) =>
          <button type="button" key={value} aria-pressed={filter === value} onClick={() => setFilter(value)}>{label}</button>)}
      </div>
      <label className="home-sort"><span>Sort</span><select aria-label="Sort papers" value={sort} onChange={(event) => setSort(event.target.value)}><option value="title">Title A–Z</option><option value="newest">Newest first</option></select></label>
      <p className="home-counts" role="status">{visible.length === papers.length
        ? <><strong>{papers.length}</strong> {papers.length === 1 ? "paper" : "papers"}<span aria-hidden="true"> / </span><strong>{identified}</strong> identified</>
        : <><strong>{visible.length}</strong> of <strong>{papers.length}</strong> papers</>}</p>
    </div>
    <div className="home-view-bar">
      <p>{layout === "gallery" ? "A shelf of ideas" : layout === "details" ? "A closer look at your reading" : "Your library, at a glance"}</p>
      <div className="home-layouts" role="group" aria-label="Paper layout">
        {layouts.map(({ value, label, icon }) => <button type="button" key={value} aria-pressed={layout === value}
          onClick={() => {
            setLayout(value);
            try { window.localStorage.setItem(layoutKey, value); } catch { /* keep the session preference */ }
          }}><span aria-hidden="true">{icon}</span>{label}</button>)}
      </div>
    </div>

    {visible.length > 0 ? <ul className="paper-grid" data-layout={layout} ref={gridRef} aria-label="Papers"
      style={layout !== "gallery" || columns === null ? undefined : { gridTemplateColumns: `repeat(${columns}, minmax(0, 1fr))` }}>
      {visible.map((paper) => {
        const id = paper.copy.id;
        const status = paperStatus(paper);
        return <li key={id} style={{ "--paper-accent": paperAccent(id) } as CSSProperties}>
        <button type="button" className={`paper-card ${id === selectedId ? "is-active" : ""} ${paper.work !== null ? "is-mapped" : ""}`}
          data-copy-id={id} tabIndex={id === selectedId ? 0 : -1}
          aria-labelledby={`card-title-${id}`} onFocus={() => onActive(id)} onClick={() => onSelect(id)}>
          {(layout === "gallery" || layout === "details") && paper.copy.format === "pdf" && <PaperPreview url={api.copyFile(id)} title={paper.title} />}
          <span className="paper-card-caption">
          <span className="paper-card-top" title={`${bylineOf(paper)} — ${status.label}`}>
            <span className="paper-card-authors">{authorSurnames(paper.authorCount > paper.authors.length ? [...paper.authors, "et al."] : paper.authors) || "Unknown"}</span>
            <span className="paper-card-year">{paper.year ?? "n.d."}</span>
          </span>
          <TitleLines id={`card-title-${id}`} title={paper.title} />
          {layout !== "gallery" && <span className="paper-card-meta">
            <span className={`status-pip status-${status.key}`} aria-hidden="true" />
            {status.label}{paper.copy.page_count !== null && <> · {paper.copy.page_count} pages</>}
            {copiesLabel(paper) !== null && <span className="paper-card-copies" title={paper.copies.map((copy) => copy.path).join("\n")}> · {copiesLabel(paper)}</span>}
          </span>}
          {layout === "details" && <span className="paper-card-description">
            <span className="paper-card-description-label">{paper.work?.venue?.name ?? (paper.work === null ? "File" : "Venue unknown")}</span>
            <span>{paper.work === null ? paper.copy.path : `${bylineOf(paper)}${paper.work.cited_by_count === null ? "" : ` · cited by ${paper.work.cited_by_count}`}`}</span>
          </span>}
          </span>
        </button>
      </li>;
      })}
    </ul> : <div className="home-empty">
      <h2>{papers.length === 0 ? "Room for your next idea." : "No papers match this view."}</h2>
      <p>{papers.length === 0 ? "Put PDFs in the library folder and run lysilogy ingest." : "Try another title, author, year, or filter."}</p>
      {papers.length > 0 && <button type="button" onClick={() => { onQuery(""); setFilter("all"); }}>Show all papers</button>}
    </div>}
  </section>;
}
