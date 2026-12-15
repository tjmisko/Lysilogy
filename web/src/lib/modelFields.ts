import type { CSSProperties } from "react";

import type { Anchor, CopyFields, ModelField, ModelRun, ModelTask, PaperType, ReadingDepth, Section } from "../types";

const MODEL_NAMES: Readonly<Record<string, string>> = {
  "claude-opus-5-5": "Claude Opus 5.5",
  "claude-sonnet-5-5": "Claude Sonnet 5.5",
  "deepseek/deepseek-v4.1-flash-1214": "DeepSeek V4.1 Flash",
};

/** A model ID as a reader names it. */
export function modelName(id: string): string {
  return MODEL_NAMES[id] ?? id;
}

/** A logical unit with the printed headings it holds. */
export type Unit = Section & { first: number; last: number; headings: Section[] };

/** Logical units in order with valid page spans inside the paper, and their headings. */
export function unitsOf(fields: CopyFields | null, pageCount: number): Unit[] {
  const sections = fields?.sections?.items ?? [];
  const outline = sections.filter((section) => section.kind === "outline");
  return sections.flatMap((section) => {
    if (section.kind !== "unit" || section.page_start === null || section.page_end === null) return [];
    const first = Math.max(1, section.page_start);
    const last = Math.min(pageCount, section.page_end);
    if (first > last) return [];
    return [{ ...section, first, last, headings: outline.filter((entry) => entry.parent === section.id) }];
  });
}

/** Printed outline entries in order. */
export function outlineOf(fields: CopyFields | null): Section[] {
  return (fields?.sections?.items ?? []).filter((section) => section.kind === "outline");
}

/** The units whose pages include `page`. */
export function unitsOnPage(units: readonly Unit[], page: number): Unit[] {
  return units.filter((unit) => unit.first <= page && page <= unit.last);
}

/** The index of the unit an outline entry belongs to, else the unit spanning its page. */
export function unitOfEntry(units: readonly Unit[], entry: Section): number {
  const byParent = units.findIndex((unit) => unit.id === entry.parent);
  if (byParent >= 0) return byParent;
  const page = entry.anchor?.page ?? entry.page_start ?? 1;
  return units.findIndex((unit) => unit.first <= page && page <= unit.last);
}

export type Glance = {
  thesis: string | null;
  paperType: PaperType | null;
  headline: { text: string; anchor: Anchor | null } | null;
  judgment: { depth: ReadingDepth; reason: string } | null;
};

/** The glance fields of the shown run, each at most once. */
export function glanceOf(fields: CopyFields | null): Glance | null {
  const items = fields?.glance?.items;
  if (items === undefined) return null;
  const glance: Glance = { thesis: null, paperType: null, headline: null, judgment: null };
  for (const item of items) {
    if (item.field === "thesis") glance.thesis ??= item.value;
    else if (item.field === "paper_type") glance.paperType ??= item.value;
    else if (item.field === "headline_result") glance.headline ??= { text: item.value, anchor: item.anchor };
    else if (item.field === "judgment") glance.judgment ??= item.value;
  }
  return glance;
}

export type Term = { term: string; definition: string; anchor: Anchor | null };

/** Glossary terms in the order the model gave them (first use). */
export function termsOf(fields: CopyFields | null): Term[] {
  return (fields?.glossary?.items ?? []).flatMap((item: ModelField) =>
    item.field === "glossary_term" ? [{ term: item.value.term, definition: item.value.definition, anchor: item.anchor }] : []);
}

/** A task's newest run, if any. */
export function latestRun(fields: CopyFields | null, task: ModelTask): ModelRun | null {
  return fields?.tasks.find((runs) => runs.task === task)?.latest ?? null;
}

/** Whether a request or a recorded run is still working on the copy. */
export function fieldsPending(fields: CopyFields | null): boolean {
  if (fields === null) return false;
  return fields.request?.state === "running" || fields.tasks.some((runs) => runs.latest?.status === "running");
}

/** Why a task has nothing to show, in one line for an empty state. */
export function taskStatus(fields: CopyFields | null, task: ModelTask): string {
  const run = latestRun(fields, task);
  if (run === null) return "No model has run this task on this paper.";
  if (run.status === "running") return run.batch === null ? `${modelName(run.model)} is running.` : `Waiting in a batch for ${modelName(run.model)}.`;
  if (run.status === "failed") {
    const why = run.failure === "schema" ? "its answer broke the rules for this field"
      : run.failure === "refusal" ? "the model declined" : run.failure === "truncated" ? "the answer ran too long" : "the request failed";
    return `The last run (${modelName(run.model)}) failed: ${why}.`;
  }
  return `${modelName(run.model)} ran, but nothing it quoted was found verbatim in the paper.`;
}

/** Unit colours cycle through the palette; they tell units apart and mean nothing else. */
const UNIT_COLOURS = ["--context", "--method", "--evidence", "--interpretation", "--question", "--caveat"] as const;

export function unitColour(ordinal: number): CSSProperties {
  return { "--family": `var(${UNIT_COLOURS[ordinal % UNIT_COLOURS.length] ?? "--line-bright"})` } as CSSProperties;
}

export function pagesLabel(unit: Unit): string {
  return unit.first === unit.last ? `p. ${unit.first}` : `pp. ${unit.first}–${unit.last}`;
}
