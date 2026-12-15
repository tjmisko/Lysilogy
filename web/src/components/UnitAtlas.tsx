import { useEffect, useRef, type ReactNode } from "react";

import { fieldsPending, modelName, pagesLabel, taskStatus, unitColour, type Unit } from "../lib/modelFields";
import type { CopyFields, ModelTask, Section } from "../types";

/** Says which model wrote what follows, so model output never reads as the paper's own words. */
export function ModelByline({ model, task }: { model: string; task: string }) {
  return <span className="model-byline" title={`Written by ${modelName(model)}; quotes were checked against the page text`}>
    Model output · {task} · {modelName(model)}
  </span>;
}

/**
 * The honest empty state of a model field: why there is nothing, and a key that asks the
 * server to run the missing tasks.
 */
export function FieldsAbsent({ fields, task, heading, children, onRequest }: {
  fields: CopyFields | null;
  task: ModelTask;
  heading: string;
  children?: ReactNode;
  onRequest: () => void;
}) {
  const pending = fieldsPending(fields);
  const request = fields?.request;
  return <div className="fields-absent" role="note" data-task={task}>
    <strong>{heading}</strong>
    {children}
    <p>{fields === null ? "Loading the model fields…" : pending ? "A model is working on this paper; this view fills in when it finishes." : taskStatus(fields, task)}</p>
    {request?.state === "failed" && <p className="inline-error">The last request stopped: {request.error}</p>}
    {fields !== null && <button type="button" disabled={pending} onClick={onRequest}>
      {pending ? "Running…" : "Request model fields"} <kbd>F</kbd>
    </button>}
  </div>;
}

export function SegmentationToggle({ mode, onMode, outlineCount, unitCount }: {
  mode: "units" | "outline";
  onMode: (mode: "units" | "outline") => void;
  outlineCount: number;
  unitCount: number;
}) {
  return <div className="segmentation-toggle" role="group" aria-label="Overview segmentation">
    <button type="button" className={mode === "units" ? "is-active" : ""} aria-pressed={mode === "units"}
      onClick={() => onMode("units")}>
      Logical units <span>{unitCount}</span>
    </button>
    <button type="button" className={mode === "outline" ? "is-active" : ""} aria-pressed={mode === "outline"}
      disabled={outlineCount === 0} title={outlineCount === 0 ? "No printed heading was found in the page text" : undefined}
      onClick={() => onMode("outline")}>
      Outline <span>{outlineCount}</span>
    </button>
    <kbd title="Switch segmentation">O</kbd>
  </div>;
}

/** The printed headings as a hierarchy, each beside the logical unit that holds it. */
export function OutlineView({ outline, units, unitOf, active, onActive, onOpenUnit, onOpenPage, keyboardEnabled }: {
  outline: readonly Section[];
  units: readonly Unit[];
  unitOf: (entry: Section) => number;
  active: number;
  onActive: (index: number) => void;
  onOpenUnit: (index: number) => void;
  onOpenPage: (page: number) => void;
  keyboardEnabled: boolean;
}) {
  const listRef = useRef<HTMLOListElement>(null);
  const safe = Math.max(0, Math.min(outline.length - 1, active));

  useEffect(() => {
    const row = listRef.current?.querySelector<HTMLElement>(`[data-outline-index="${safe}"] .outline-entry`);
    row?.focus({ preventScroll: true });
    row?.scrollIntoView({ block: "nearest" });
  }, [safe]);

  useEffect(() => {
    if (!keyboardEnabled) return;
    const onKey = (event: KeyboardEvent): void => {
      if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
      const move = event.key === "j" || event.key === "ArrowDown" ? 1 : event.key === "k" || event.key === "ArrowUp" ? -1 : 0;
      if (move !== 0) {
        event.preventDefault(); event.stopImmediatePropagation();
        onActive(Math.max(0, Math.min(outline.length - 1, safe + move)));
      } else if (event.key === "Enter" || event.key === "o") {
        const entry = outline[safe];
        if (entry === undefined) return;
        event.preventDefault(); event.stopImmediatePropagation();
        const unit = unitOf(entry);
        if (unit >= 0) onOpenUnit(unit);
        else onOpenPage(entry.anchor?.page ?? entry.page_start ?? 1);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [keyboardEnabled, onActive, onOpenPage, onOpenUnit, outline, safe, unitOf]);

  return <section className="outline-view" aria-label="Printed outline">
    <ol ref={listRef} className="outline-list">
      {outline.map((entry, index) => {
        const unitIndex = unitOf(entry);
        const unit = units[unitIndex];
        const startsUnit = unit !== undefined && (index === 0 || unitOf(outline[index - 1] as Section) !== unitIndex);
        const page = entry.anchor?.page ?? entry.page_start ?? 1;
        return <li key={entry.id} data-outline-index={index} style={unit === undefined ? undefined : unitColour(unit.ordinal)}
          className={`${startsUnit ? "starts-unit" : ""} ${index === safe ? "is-active" : ""}`}>
          <button type="button" className="outline-entry" style={{ paddingLeft: `${12 + Math.max(0, (entry.level ?? 1) - 1) * 20}px` }}
            tabIndex={index === safe ? 0 : -1} onFocus={() => onActive(index)}
            onClick={() => { if (unitIndex >= 0) onOpenUnit(unitIndex); else onOpenPage(page); }}
            aria-label={`${entry.number ?? ""} ${entry.title}, page ${page}${unit === undefined ? "" : `, in unit ${unit.title}`}`}>
            <span className="outline-number">{entry.number ?? ""}</span>
            <span className="outline-title">{entry.title}</span>
          </button>
          <button type="button" className="outline-page" tabIndex={-1} onClick={() => onOpenPage(page)}
            aria-label={`Open PDF page ${page}`}>p. {page}</button>
          <span className="outline-unit">{startsUnit ? unit.title : ""}</span>
        </li>;
      })}
    </ol>
    <p className="outline-hint"><kbd>j</kbd>/<kbd>k</kbd> move · <kbd>↵</kbd> open the unit holding the heading · <kbd>O</kbd> back to logical units</p>
  </section>;
}

/** The logical units with their page spans and the question each answers. */
export function UnitIndex({ units, active, onOpen }: { units: readonly Unit[]; active: number; onOpen: (index: number) => void }) {
  return <ol className="unit-index" aria-label="Logical units">
    {units.map((unit, index) => <li key={unit.id} style={unitColour(unit.ordinal)} className={index === active ? "is-active" : ""}>
      <button type="button" onClick={() => onOpen(index)}>
        <strong>{unit.title}</strong>
        <span className="unit-index-range">{pagesLabel(unit)} · {unit.headings.length === 0 ? "no printed heading"
          : unit.headings.map((heading) => heading.number ?? heading.title).join(", ")}</span>
        {unit.question !== null && <span className="unit-index-question">{unit.question}</span>}
      </button>
    </li>)}
  </ol>;
}

