import { useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react";
import type { PDFDocumentProxy, RenderTask } from "pdfjs-dist";

import { usePdfDocument } from "../hooks/usePdfDocument";
import { pageSentences, type MarkableSentence, type WordRange } from "../lib/pageIndex";
import type { ReadingIndex } from "../lib/readingIndex";
import { unitColour, unitsOnPage, type Unit } from "../lib/modelFields";
import type { Highlight, TextRect } from "../types";

type PageGridProps = {
  url: string;
  title: string;
  /** The copy's reading index; null while it loads. */
  index: ReadingIndex | null;
  indexError: string | null;
  highlights: readonly Highlight[];
  activePage: number;
  darkInk: boolean;
  showModel: boolean;
  showUser: boolean;
  markMode: boolean;
  onActivePage: (page: number) => void;
  onOpenPage: (page: number) => void;
  onShowModel: () => void;
  onShowUser: () => void;
  onMarkMode: () => void;
  /** Create a highlight over `range`, or delete the reader's highlights it overlaps. */
  onToggleHighlight: (range: WordRange) => void;
  /** Logical units drawn over the pages; empty when no model has grouped them. */
  units: readonly Unit[];
  onOpenUnit: (index: number) => void;
  /** Shown above the grid: the segmentation toggle, or why there are no units. */
  header: ReactNode;
  /** Shown below the grid: the unit index. */
  footer: ReactNode;
};

type PageBox = { number: number; width: number; height: number };
type PercentStyle = CSSProperties & { left: string; top: string; width: string; height: string };

const MAX_PAGE_COLUMNS = 10;

function rectStyle(rect: TextRect, page: PageBox): PercentStyle {
  return {
    left: `${(rect.x_min / page.width) * 100}%`,
    top: `${(rect.y_min / page.height) * 100}%`,
    width: `${((rect.x_max - rect.x_min) / page.width) * 100}%`,
    height: `${((rect.y_max - rect.y_min) / page.height) * 100}%`,
  };
}

function boxRect([x_min, y_min, x_max, y_max]: readonly number[]): TextRect {
  return { x_min: x_min ?? 0, y_min: y_min ?? 0, x_max: x_max ?? 0, y_max: y_max ?? 0 };
}

function defaultColumnCount(pageCount: number): number {
  const available = Math.max(1, Math.min(MAX_PAGE_COLUMNS, pageCount));
  if (window.innerWidth < 560) return Math.min(2, available);
  if (window.innerWidth < 860) return Math.min(3, available);
  if (window.innerWidth < 1180) return Math.min(4, available);
  return Math.min(6, available);
}

function PageCanvas({ document, page, darkInk }: { document: PDFDocumentProxy; page: number; darkInk: boolean }) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const holderRef = useRef<HTMLDivElement>(null);
  const [visible, setVisible] = useState(false);

  useEffect(() => {
    const holder = holderRef.current;
    if (holder === null || visible) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) setVisible(true);
    }, { rootMargin: "500px" });
    observer.observe(holder);
    return () => observer.disconnect();
  }, [visible]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!visible || canvas === null) return;
    let cancelled = false;
    let renderTask: RenderTask | null = null;
    void document.getPage(page).then((pdfPage) => {
      if (cancelled) return;
      const base = pdfPage.getViewport({ scale: 1 });
      const pixelRatio = Math.min(window.devicePixelRatio || 1, 2);
      const viewport = pdfPage.getViewport({ scale: (330 / base.width) * pixelRatio });
      const context = canvas.getContext("2d", { alpha: false });
      if (context === null) throw new Error("Canvas rendering is unavailable");
      canvas.width = Math.floor(viewport.width);
      canvas.height = Math.floor(viewport.height);
      renderTask = pdfPage.render({ canvas, canvasContext: context, viewport });
      return renderTask.promise.then(() => { if (!cancelled) canvas.dataset.rendered = "true"; });
    }).catch((reason: unknown) => {
      if (!cancelled && reason instanceof Error && reason.name !== "RenderingCancelledException") {
        // Keep the page frame and overlays usable when a thumbnail fails.
        console.warn(`Could not render PDF page ${page}: ${reason.message}`);
      }
    });
    return () => {
      cancelled = true;
      renderTask?.cancel();
    };
  }, [document, page, visible]);

  return <div ref={holderRef} className="source-page-canvas" aria-hidden="true">
    <canvas ref={canvasRef} className={darkInk ? "dark-ink" : ""} />
  </div>;
}

/**
 * The Overview: every page of the paper at once, with the reader's highlights and the
 * logical units a model grouped them into. A unit's colour runs down the edge of its pages,
 * and its title sits on its first page.
 */
export function PageGrid({
  url, title, index, indexError, highlights, activePage, darkInk, showModel, showUser, markMode,
  onActivePage, onOpenPage, onShowModel, onShowUser, onMarkMode, onToggleHighlight, units, onOpenUnit, header, footer,
}: PageGridProps) {
  const { document, error } = usePdfDocument(url);
  const pages: PageBox[] = useMemo(() => {
    if (index !== null && index.pages.length > 0) return index.pages;
    if (document === null) return [];
    return Array.from({ length: document.numPages }, (_, at) => ({ number: at + 1, width: 612, height: 792 }));
  }, [document, index]);
  const maxColumns = Math.max(1, Math.min(MAX_PAGE_COLUMNS, pages.length));
  const [columns, setColumns] = useState(() => defaultColumnCount(index?.pages.length ?? 6));
  const [activeSentence, setActiveSentence] = useState(0);
  const [visualAnchor, setVisualAnchor] = useState<number | null>(null);
  const sentenceRefs = useRef(new Map<string, HTMLButtonElement>());
  const gridRef = useRef<HTMLDivElement>(null);
  const sentences = useMemo<MarkableSentence[]>(
    () => index === null ? [] : index.pages.flatMap((page) => pageSentences(index, page.number)),
    [index],
  );
  const safeActive = Math.max(0, Math.min(sentences.length - 1, activeSentence));

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.metaKey || event.ctrlKey || event.altKey || gridRef.current?.closest("[inert]") != null) return;
      const target = event.target;
      if (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement
        || target instanceof HTMLSelectElement || (target instanceof HTMLElement && target.isContentEditable)) return;
      if (event.key === "+" || event.key === "=") {
        event.preventDefault();
        setColumns((value) => Math.max(1, value - 1));
      } else if (event.key === "-") {
        event.preventDefault();
        setColumns((value) => Math.min(maxColumns, value + 1));
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [maxColumns]);

  useEffect(() => {
    if (markMode) return;
    const button = gridRef.current?.querySelector<HTMLButtonElement>(`.source-page-open[data-page="${activePage}"]`);
    if (button == null) return;
    if (document !== null && (gridRef.current?.contains(window.document.activeElement) || window.document.activeElement === window.document.body
      || window.document.activeElement?.closest(".main-stage") != null)) button.focus({ preventScroll: true });
    button.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activePage, document, markMode, pages.length]);

  useEffect(() => {
    if (!markMode) return;
    const sentence = sentences[safeActive];
    if (sentence === undefined) return;
    const timer = window.setTimeout(() => {
      const node = sentenceRefs.current.get(sentence.id);
      node?.focus({ preventScroll: true });
      node?.scrollIntoView({ block: "nearest", inline: "center", behavior: "smooth" });
    }, 0);
    return () => window.clearTimeout(timer);
  }, [markMode, safeActive, sentences]);

  const moveSentence = (delta: number): void => {
    const currentPage = sentences[safeActive]?.page;
    const candidate = Math.max(0, Math.min(sentences.length - 1, safeActive + delta));
    if (visualAnchor !== null && sentences[candidate]?.page !== currentPage) return;
    setActiveSentence(candidate);
  };

  const commitSelection = (): void => {
    const end = sentences[safeActive];
    const start = visualAnchor === null ? end : sentences[visualAnchor];
    if (start === undefined || end === undefined) return;
    const [first, last] = start.start_word <= end.start_word ? [start, end] : [end, start];
    onToggleHighlight({ page: first.page, start_word: first.start_word, end_word: last.end_word });
    setVisualAnchor(null);
  };

  const toggleMarkMode = (): void => {
    if (markMode) setVisualAnchor(null);
    onMarkMode();
  };

  return <section className="atlas-shell" aria-label="Paper overview">
    {header}
    <section className={`source-map ${markMode ? "is-marking" : ""}`} aria-label="Paper page map">
      <header className="source-map-header">
        <div className="source-map-controls" aria-label="Paper map controls">
          <div className="page-grid-zoom" role="group" aria-label="Page grid zoom">
            <button type="button" disabled={columns <= 1} onClick={() => setColumns((value) => Math.max(1, value - 1))}
              aria-label="Zoom in: show one fewer page column">+</button>
            <output aria-live="polite">{columns} col</output>
            <button type="button" disabled={columns >= maxColumns} onClick={() => setColumns((value) => Math.min(maxColumns, value + 1))}
              aria-label="Zoom out: show one more page column">−</button>
          </div>
          <button type="button" className={showModel ? "is-active" : ""} aria-pressed={showModel} onClick={onShowModel}>
            Model marks <kbd>H</kbd>
          </button>
          <button type="button" className={showUser ? "is-active" : ""} aria-pressed={showUser} onClick={onShowUser}>
            My marks <kbd>U</kbd>
          </button>
          <button type="button" className={markMode ? "is-active" : ""} aria-pressed={markMode} disabled={index === null}
            onClick={toggleMarkMode}>
            Mark sentences <kbd>v</kbd>
          </button>
        </div>
      </header>
      {markMode && <div className="source-map-status">
        <strong><kbd>h/j/k/l</kbd> or arrows move · <kbd>v</kbd> range · <kbd>space</kbd> highlight or remove · <kbd>y</kbd> copy</strong>
      </div>}
      {(error ?? indexError) !== null && <p className="inline-error">{error ?? indexError}</p>}
      {pages.length === 0 && error === null && <div className="source-map-loading"><span className="loader" /> Loading pages…</div>}
      <div className="source-pages" ref={gridRef} role="list" aria-label={`All pages from ${title}`}
        style={{ "--page-columns": columns } as CSSProperties}>
        {pages.map((page) => {
          const pageHighlights = highlights.filter((highlight) => highlight.passage.page === page.number
            && ((highlight.origin === "model" && showModel) || (highlight.origin === "user" && showUser)));
          const pageUnits = unitsOnPage(units, page.number);
          const firstUnit = pageUnits[0];
          return <article key={page.number} className={`source-page ${page.number === activePage ? "is-active" : ""} ${firstUnit === undefined ? "" : "has-unit"}`}
            data-page={page.number} role="listitem"
            style={{ aspectRatio: `${page.width} / ${page.height}`, ...(firstUnit === undefined ? {} : unitColour(firstUnit.ordinal)) }}>
            {pageUnits.filter((unit) => unit.first === page.number).map((unit, stacked) => <button key={unit.id} type="button"
              className="unit-label" style={{ ...unitColour(unit.ordinal), top: `${4 + stacked * 20}px` }} tabIndex={-1}
              onClick={() => onOpenUnit(units.indexOf(unit))} title={unit.summary ?? unit.title}>
              {unit.title}
            </button>)}
            {document === null ? <span className="loader" /> : <PageCanvas document={document} page={page.number} darkInk={darkInk} />}
            <div className="highlight-layer" aria-hidden="true">
              {pageHighlights.flatMap((highlight) => highlight.passage.rects.map((rect, at) => <i
                key={`${highlight.id}-${at}`}
                className={`highlight-rect origin-${highlight.origin === "model" ? "ai" : "user"} kind-${highlight.kind}`}
                style={rectStyle(boxRect(rect), page)}
                title={highlight.passage.text}
              />))}
            </div>
            {!markMode && <button type="button" className="source-page-open" data-page={page.number}
              tabIndex={page.number === activePage ? 0 : -1}
              aria-label={`Open page ${page.number} in the text view`}
              onFocus={() => onActivePage(page.number)} onClick={() => onOpenPage(page.number)}>
              <span>{page.number}</span>
            </button>}
            {markMode && <div className="sentence-layer" aria-label={`Selectable sentences on page ${page.number}`}>
              {sentences.flatMap((sentence, sentenceIndex) => {
                if (sentence.page !== page.number) return [];
                const selected = visualAnchor !== null && sentence.page === sentences[visualAnchor]?.page
                  && sentenceIndex >= Math.min(visualAnchor, safeActive) && sentenceIndex <= Math.max(visualAnchor, safeActive);
                const userMarked = highlights.some((highlight) => highlight.origin === "user" && highlight.passage.page === sentence.page
                  && highlight.passage.start_word <= sentence.start_word && highlight.passage.end_word >= sentence.end_word);
                return sentence.rects.map((rect, rectIndex) => <button
                  key={`${sentence.id}-${rectIndex}`}
                  ref={(node) => { if (rectIndex === 0 && node !== null) sentenceRefs.current.set(sentence.id, node); }}
                  type="button"
                  className={`${sentenceIndex === safeActive ? "is-active" : ""} ${selected ? "is-selected" : ""} ${userMarked ? "is-user-marked" : ""}`}
                  style={rectStyle(rect, page)}
                  tabIndex={sentenceIndex === safeActive && rectIndex === 0 ? 0 : -1}
                  title={sentence.text}
                  aria-label={`${userMarked ? "Highlighted" : "Highlight"} sentence: ${sentence.text}`}
                  onFocus={() => setActiveSentence(sentenceIndex)}
                  onClick={(event) => {
                    event.stopPropagation();
                    setActiveSentence(sentenceIndex);
                    onToggleHighlight(sentence);
                  }}
                  onKeyDown={(event) => {
                    const key = event.key;
                    if (["h", "j", "k", "l", "ArrowLeft", "ArrowDown", "ArrowUp", "ArrowRight", " ", "Enter", "v", "o", "y", "Escape"].includes(key)) {
                      event.preventDefault();
                      event.stopPropagation();
                    }
                    if (key === "h" || key === "k" || key === "ArrowLeft" || key === "ArrowUp") moveSentence(-1);
                    else if (key === "j" || key === "l" || key === "ArrowDown" || key === "ArrowRight") moveSentence(1);
                    else if (key === " " || key === "Enter") commitSelection();
                    else if (key === "v") setVisualAnchor((anchor) => anchor === null ? safeActive : null);
                    else if (key === "o" && visualAnchor !== null) {
                      const previous = visualAnchor;
                      setVisualAnchor(safeActive);
                      setActiveSentence(previous);
                    } else if (key === "y") {
                      const from = Math.min(visualAnchor ?? safeActive, safeActive);
                      const to = Math.max(visualAnchor ?? safeActive, safeActive);
                      void navigator.clipboard.writeText(sentences.slice(from, to + 1).map((item) => item.text).join(" "));
                    } else if (key === "Escape") toggleMarkMode();
                  }}
                />);
              })}
            </div>}
          </article>;
        })}
      </div>
    </section>
    {footer}
  </section>;
}
