import { useCallback, useEffect, useState } from "react";

import { recordHistory } from "../hooks/useHistoryCapture";
import type { WordRange } from "../lib/pageIndex";
import type { Unit } from "../lib/modelFields";
import type { CopyId, Highlight } from "../types";
import { PdfReader } from "./PdfReader";
import { pagesLabel, unitColour } from "../lib/modelFields";
import { ModelByline } from "./UnitAtlas";

type Props = {
  copy: CopyId;
  url: string;
  title: string;
  model: string;
  units: readonly Unit[];
  index: number;
  highlights: readonly Highlight[];
  darkInk: boolean;
  keyboardEnabled: boolean;
  toolbarVisible: boolean;
  onToggleHighlight: (range: WordRange) => void;
  onToggleInk: () => void;
  onUnit: (index: number) => void;
  /** Leave the unit for the whole paper at `page`. */
  onFullPaper: (page: number) => void;
};

const ignore = (): void => {};

/**
 * One logical unit read on its own: its pages in the reader, and beside them what the model
 * says the unit does, the question it answers and the printed headings it holds.
 * `[` and `]` step between units; Esc returns to the Overview with the unit selected.
 */
export function SectionFocus({ copy, url, title, model, units, index, highlights, darkInk, keyboardEnabled, toolbarVisible,
  onToggleHighlight, onToggleInk, onUnit, onFullPaper }: Props) {
  const unit = units[index];
  // The page read in each unit; a unit opens at its first page.
  const [reached, setReached] = useState<{ unit: number; page: number } | null>(null);
  const page = unit === undefined ? 1 : reached?.unit === unit.id ? reached.page : unit.first;
  const [zoom, setZoom] = useState(1);

  useEffect(() => {
    if (unit === undefined) return;
    const opened = Date.now();
    return () => recordHistory({ kind: "section_focused", dwell_ms: Date.now() - opened, payload: { section_id: unit.id, title: unit.title } });
  }, [unit]);

  const openPage = useCallback((next: number): void => {
    if (unit === undefined) return;
    if (next < unit.first || next > unit.last) onFullPaper(next);
    else setReached({ unit: unit.id, page: next });
  }, [onFullPaper, unit]);

  useEffect(() => {
    if (!keyboardEnabled) return;
    const onKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
      if (event.key !== "[" && event.key !== "]") return;
      if (document.querySelector('.pdf-reader[data-source-local-mode="true"], .pdf-reader[data-source-visual="true"]') !== null) return;
      event.preventDefault(); event.stopImmediatePropagation();
      const next = index + (event.key === "]" ? 1 : -1);
      if (next >= 0 && next < units.length) onUnit(next);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [index, keyboardEnabled, onUnit, units.length]);

  if (unit === undefined) return null;
  return <section className="section-focus" aria-label={`Read unit: ${unit.title}`} style={unitColour(unit.ordinal)}>
    <div className="section-source-scroll">
      <PdfReader key={unit.id} copy={copy} url={url} title={title} highlights={highlights} onToggleHighlight={onToggleHighlight}
        page={page} zoom={zoom} darkInk={darkInk} spread={false} pageRange={{ first: unit.first, last: unit.last }}
        keyboardEnabled={keyboardEnabled} toolbarVisible={toolbarVisible}
        onZoom={(delta) => setZoom((value) => Math.max(.5, Math.min(2.5, value + delta)))}
        onPage={openPage} onPageCount={ignore} onToggleInk={onToggleInk} onToggleSpread={ignore} />
    </div>
    <aside className="section-digest" aria-label="What the unit does">
      <nav className="section-step" aria-label="Unit navigation">
        <button type="button" aria-label="Previous unit" disabled={index === 0} onClick={() => onUnit(index - 1)}>← <kbd>[</kbd></button>
        <label className="section-picker"><span aria-hidden="true">{index + 1} / {units.length} ⌄</span>
          <select aria-label="Selected unit" value={index} onChange={(event) => onUnit(Number(event.target.value))}>
            {units.map((item, at) => <option key={item.id} value={at}>{at + 1} / {units.length} · {item.title}</option>)}
          </select>
        </label>
        <button type="button" aria-label="Next unit" disabled={index + 1 >= units.length} onClick={() => onUnit(index + 1)}><kbd>]</kbd> →</button>
      </nav>
      <ModelByline model={model} task="logical unit" />
      <h2>{unit.title}</h2>
      <p className="section-digest-pages">{pagesLabel(unit)}</p>
      {unit.question !== null && <p className="section-digest-question">{unit.question}</p>}
      {unit.summary !== null && <p className="section-digest-summary">{unit.summary}</p>}
      {unit.headings.length > 0 && <ol className="section-digest-headings" aria-label="Printed headings in this unit">
        {unit.headings.map((heading) => {
          const at = heading.anchor?.page ?? heading.page_start ?? unit.first;
          return <li key={heading.id} style={{ paddingLeft: `${Math.max(0, (heading.level ?? 1) - 1) * 14}px` }}>
            <button type="button" onClick={() => openPage(at)}>
              <span className="outline-number">{heading.number ?? ""}</span> {heading.title} <small>p. {at}</small>
            </button>
          </li>;
        })}
      </ol>}
      <footer>
        <button type="button" onClick={() => onFullPaper(page)}>Open the whole paper at page {page}</button>
        <span><kbd>Esc</kbd> back to the overview</span>
      </footer>
    </aside>
  </section>;
}
