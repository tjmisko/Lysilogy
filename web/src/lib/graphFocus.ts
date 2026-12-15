// What the graph overlay is centred on (a work, a person or a venue), the trail back, and the
// reader's tags and marks layered over the cards the server sent. Pure, so Node tests drive it.

import type { PersonId, Tag, TagId, VenueId, WorkCard, WorkId, WorkMark, YearCount } from "../types";

export type Focus =
  | { kind: "work"; id: WorkId }
  | { kind: "person"; id: PersonId }
  | { kind: "venue"; id: VenueId };

export function sameFocus(left: Focus, right: Focus): boolean {
  return left.kind === right.kind && left.id === right.id;
}

/** The trail with `focus` on top; moving to where you already are changes nothing. */
export function pushFocus(trail: readonly Focus[], focus: Focus): Focus[] {
  const top = trail.at(-1);
  return top !== undefined && sameFocus(top, focus) ? [...trail] : [...trail, focus];
}

/** The trail one step back; the first focus always stays. */
export function popFocus(trail: readonly Focus[]): Focus[] {
  return trail.length > 1 ? trail.slice(0, -1) : [...trail];
}

/** `m` steps a work through no mark, pinned, downplayed, hidden and back. */
const MARK_CYCLE: readonly (WorkMark | null)[] = [null, "pinned", "downplayed", "hidden"];

export function nextMark(mark: WorkMark | null): WorkMark | null {
  const at = MARK_CYCLE.indexOf(mark);
  return MARK_CYCLE[(at + 1) % MARK_CYCLE.length] ?? null;
}

/** Marks and tags the reader changed in this overlay, newer than the cards loaded before. */
export type Curation = ReadonlyMap<WorkId, { mark: WorkMark | null; tags: readonly TagId[] }>;

export function curate<T extends Pick<WorkCard, "id" | "mark" | "tags">>(card: T, curation: Curation): T {
  const changed = curation.get(card.id);
  return changed === undefined ? card : { ...card, mark: changed.mark, tags: [...changed.tags] };
}

/** The tag set with `tag` added, or removed when it was there. */
export function toggleTag(tags: readonly TagId[], tag: TagId): TagId[] {
  return tags.includes(tag) ? tags.filter((id) => id !== tag) : [...tags, tag];
}

/** Tags whose name holds every term of `query`, in name order; a blank query keeps all. */
export function matchingTags(tags: readonly Tag[], query: string): Tag[] {
  const terms = query.toLocaleLowerCase().split(/\s+/u).filter((term) => term !== "");
  return tags
    .filter((tag) => terms.every((term) => tag.name.toLocaleLowerCase().includes(term)))
    .sort((left, right) => left.name.localeCompare(right.name));
}

/** True when `name` would be a new tag: not blank and no tag has it, ignoring case. */
export function isNewTagName(tags: readonly Tag[], name: string): boolean {
  const wanted = name.trim().toLocaleLowerCase();
  return wanted !== "" && !tags.some((tag) => tag.name.toLocaleLowerCase() === wanted);
}

const TAG_COLORS = ["#d9a441", "#5fa8d3", "#8cc084", "#d97a6c", "#b294d6", "#5cc8b8", "#e0c35a", "#d68fb5"] as const;

/** A colour for a new tag: the first of the palette no tag wears yet, else by count. */
export function newTagColor(tags: readonly Tag[]): string {
  const used = new Set(tags.map((tag) => tag.color.toLowerCase()));
  return TAG_COLORS.find((color) => !used.has(color)) ?? TAG_COLORS[tags.length % TAG_COLORS.length] ?? "#d9a441";
}

/** `s` in the person view: co-authorship over all years, then the last ten, five and two. */
export function sinceChoices(thisYear: number): (number | null)[] {
  return [null, thisYear - 10, thisYear - 5, thisYear - 2];
}

export function nextSince(current: number | null, choices: readonly (number | null)[]): number | null {
  const at = choices.indexOf(current);
  return choices[(at + 1) % choices.length] ?? null;
}

/** One selectable list beside the person or venue view's year axis. */
export type PaneItem =
  | { kind: "work"; id: WorkId; label: string; detail: string }
  | { kind: "person"; id: PersonId; label: string; detail: string }
  | { kind: "venue"; id: VenueId; label: string; detail: string };

export type Pane = { key: string; title: string; items: PaneItem[] };

/** `]` and `[`: the next or previous pane with items, wrapping; the current one when none has items. */
export function nextPane(panes: readonly Pane[], current: number, delta: 1 | -1): number {
  for (let step = 1; step <= panes.length; step += 1) {
    const at = (((current + delta * step) % panes.length) + panes.length) % panes.length;
    if ((panes[at]?.items.length ?? 0) > 0) return at;
  }
  return current;
}

/** The item `delta` rows from `index`, clamped to the pane. */
export function stepItem(pane: Pane | undefined, index: number, delta: number): number {
  const last = Math.max(0, (pane?.items.length ?? 0) - 1);
  return Math.max(0, Math.min(last, index + delta));
}

export type YearBar = { year: number; x: number; width: number; height: number; libraryHeight: number };

/**
 * Bars for works per year on a linear axis from the first to the last year, so gaps in a career
 * or a venue's run show as gaps. Heights are scaled to the busiest year.
 */
export function yearBars(timeline: readonly YearCount[], width: number, height: number): { bars: YearBar[]; first: number | null; last: number | null } {
  if (timeline.length === 0) return { bars: [], first: null, last: null };
  const first = Math.min(...timeline.map((entry) => entry.year));
  const last = Math.max(...timeline.map((entry) => entry.year));
  const span = last - first + 1;
  const step = width / span;
  const peak = Math.max(1, ...timeline.map((entry) => entry.work_count));
  const bars = timeline.map((entry) => ({
    year: entry.year,
    x: (entry.year - first) * step,
    width: Math.max(1, step - 1),
    height: (entry.work_count / peak) * height,
    libraryHeight: (entry.library_count / peak) * height,
  }));
  return { bars, first, last };
}

/** `Ada Lovelace, Bob Babbage and 3 more`. */
export function byline(card: Pick<WorkCard, "authors" | "author_count">): string {
  const names = card.authors.map((author) => author.name).join(", ");
  if (names === "") return "Unknown author";
  const more = card.author_count - card.authors.length;
  return more > 0 ? `${names} and ${more} more` : names;
}

/** True when a key event comes from a text field, where letters are typing. */
export function isEditable(target: EventTarget | null): boolean {
  return target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement
    || (target instanceof HTMLElement && target.isContentEditable);
}
