// Where the graph overlay draws each work: across by year, stacked within a year by how often
// the work is cited, the most cited nearest the middle line. Pure, so Node tests drive it.

import type { NeighbourCard, Neighbourhood, WorkCard, WorkId, WorkMark } from "../types";

/** How a work relates to the work at the centre of the graph; `member` is a person's or venue's work. */
export type GraphRole = "center" | "reference" | "citing" | "both" | "distant" | "member";
export type GraphFilter = "all" | "references" | "cited-by";

export type GraphNode = {
  id: WorkId;
  title: string;
  year: number | null;
  citedBy: number | null;
  inLibrary: boolean;
  /** How the reader asked for the work to be shown. */
  mark: WorkMark | null;
  role: GraphRole;
  hops: number;
  card: NeighbourCard;
};

export type Placement = { id: WorkId; x: number; y: number; r: number };
export type YearTick = { year: number | null; x: number };
export type GraphLayout = { placements: Map<WorkId, Placement>; ticks: YearTick[] };
export type Size = { width: number; height: number };

const MARGIN = { left: 56, right: 40, top: 28, bottom: 40 };
const UNDATED_GAP = 44;

/** The role of every work in a neighbourhood relative to its start. */
export function graphNodes(neighbourhood: Neighbourhood): GraphNode[] {
  const center = neighbourhood.start.id;
  const cites = new Set<WorkId>();
  const citedBy = new Set<WorkId>();
  for (const [citing, cited] of neighbourhood.edges) {
    if (citing === center) cites.add(cited);
    if (cited === center) citedBy.add(citing);
  }
  const node = (card: NeighbourCard): GraphNode => {
    const role: GraphRole = card.id === center ? "center"
      : cites.has(card.id) && citedBy.has(card.id) ? "both"
        : cites.has(card.id) ? "reference" : citedBy.has(card.id) ? "citing" : "distant";
    return { id: card.id, title: card.title, year: card.year, citedBy: card.cited_by_count, inLibrary: card.in_library, mark: card.mark, role, hops: card.hops, card };
  };
  return [node({ ...neighbourhood.start, hops: 0 }), ...neighbourhood.works.filter((card) => card.id !== center).map(node)];
}

/** A person's or a venue's works as nodes on the year axis; a repeated work keeps its first card. */
export function memberNodes(cards: readonly WorkCard[]): GraphNode[] {
  const seen = new Set<WorkId>();
  const unique = cards.filter((card) => {
    if (seen.has(card.id)) return false;
    seen.add(card.id);
    return true;
  });
  return unique.map((card) => ({
    id: card.id, title: card.title, year: card.year, citedBy: card.cited_by_count, inLibrary: card.in_library,
    mark: card.mark, role: "member", hops: 0, card: { ...card, hops: 0 },
  }));
}

/** The nodes a filter keeps, without works marked hidden unless asked; the centre always stays. */
export function filterNodes(nodes: readonly GraphNode[], filter: GraphFilter, showHidden = false): GraphNode[] {
  const shown = nodes.filter((node) => showHidden || node.role === "center" || node.mark !== "hidden");
  if (filter === "all") return shown;
  const keep: ReadonlySet<GraphRole> = filter === "references" ? new Set(["center", "reference", "both"]) : new Set(["center", "citing", "both"]);
  return shown.filter((node) => keep.has(node.role));
}

/** A node's radius: the square root of its citations, between 3 and 11. */
export function nodeRadius(citedBy: number | null): number {
  return Math.min(11, 3 + Math.sqrt(Math.max(0, citedBy ?? 0)) / 6);
}

/** Reading order for `j`/`k`: by year (undated first), then most cited, then id. */
export function readingOrder(nodes: readonly GraphNode[]): GraphNode[] {
  return [...nodes].sort((left, right) => (left.year ?? -Infinity) - (right.year ?? -Infinity)
    || (right.citedBy ?? 0) - (left.citedBy ?? 0) || left.id - right.id);
}

/**
 * Lay the nodes out on a year axis. Each year that holds a work gets an equal column, so a
 * crowded recent decade is not squeezed against a sparse distant one; undated works get a
 * column of their own at the left. Within a column the most cited sit nearest the middle,
 * alternating below and above; a column with more works than fit is squeezed to stay inside.
 */
export function layoutByYear(nodes: readonly GraphNode[], size: Size): GraphLayout {
  const years = [...new Set(nodes.flatMap((node) => node.year === null ? [] : [node.year]))].sort((a, b) => a - b);
  const undated = nodes.some((node) => node.year === null);
  const left = MARGIN.left + (undated ? UNDATED_GAP : 0);
  const width = Math.max(1, size.width - left - MARGIN.right);
  const column = new Map(years.map((year, at) => [year, at]));
  const xOf = (year: number | null): number => {
    if (year === null) return MARGIN.left;
    const at = column.get(year) ?? 0;
    return years.length === 1 ? left + width / 2 : left + (at / (years.length - 1)) * width;
  };
  const middle = MARGIN.top + (size.height - MARGIN.top - MARGIN.bottom) / 2;
  const half = (size.height - MARGIN.top - MARGIN.bottom) / 2;

  const columns = new Map<number | null, GraphNode[]>();
  for (const node of nodes) columns.set(node.year, [...(columns.get(node.year) ?? []), node]);
  const placements = new Map<WorkId, Placement>();
  for (const [year, members] of columns) {
    const ordered = [...members].sort((a, b) => Number(b.role === "center") - Number(a.role === "center")
      || (b.citedBy ?? 0) - (a.citedBy ?? 0) || a.id - b.id);
    const radii = ordered.map((node) => nodeRadius(node.citedBy));
    const wanted = radii.reduce((sum, r) => sum + 2 * r + 2, 0);
    const squeeze = wanted > 2 * half ? (2 * half) / wanted : 1;
    let above = 0;
    let below = 0;
    ordered.forEach((node, at) => {
      const r = radii[at] ?? 3;
      const step = (2 * r + 2) * squeeze;
      let y = middle;
      if (at === 0) { above = step / 2; below = step / 2; }
      else if (at % 2 === 1) { y = middle + below + step / 2; below += step; }
      else { y = middle - above - step / 2; above += step; }
      placements.set(node.id, { id: node.id, x: xOf(year), y, r });
    });
  }

  // About one tick per 60 units of width, always including the first and last year.
  const every = Math.max(1, Math.ceil(years.length / Math.max(1, Math.floor(width / 60))));
  const ticks: YearTick[] = undated ? [{ year: null, x: MARGIN.left }] : [];
  years.forEach((year, at) => {
    if (at % every === 0 || at === years.length - 1) ticks.push({ year, x: xOf(year) });
  });
  return { placements, ticks };
}

export type LabelBox = { id: WorkId; x: number; y: number; anchor: "start" | "end"; text: string };

/**
 * Labels in priority order, dropping any that would overlap one already placed. Text width is
 * estimated from its length, which is close enough for a 10 px serif.
 */
export function placeLabels(
  candidates: readonly { id: WorkId; text: string }[],
  layout: GraphLayout,
  size: Size,
): LabelBox[] {
  const placed: { box: LabelBox; left: number; right: number; top: number; bottom: number }[] = [];
  for (const candidate of candidates) {
    const place = layout.placements.get(candidate.id);
    if (place === undefined) continue;
    const width = candidate.text.length * 5.6;
    const anchor = place.x + place.r + 4 + width <= size.width ? "start" : "end";
    const x = anchor === "start" ? place.x + place.r + 4 : place.x - place.r - 4;
    const bounds = { left: anchor === "start" ? x : x - width, right: anchor === "start" ? x + width : x, top: place.y - 8, bottom: place.y + 4 };
    if (placed.some((other) => bounds.left < other.right && other.left < bounds.right && bounds.top < other.bottom && other.top < bounds.bottom)) continue;
    placed.push({ box: { id: candidate.id, x, y: place.y + 3, anchor, text: candidate.text }, ...bounds });
  }
  return placed.map((item) => item.box);
}
