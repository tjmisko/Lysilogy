// Pure projections of a reading list into the rows each list view shows. Nothing here writes to
// the list; sorting, filtering, grouping and folding are view state.
//
// The views work on a ListModel: the server's ListDetail with every node ID as a string, so a
// cursor can also stand on a topic group header (`group:<key>`), and with each node's work
// details and reading status flattened onto it.

import type { ListDetail, ListEdgeKind, ListNodeKind, ReadingStatus, StatusCounts, WorkCard } from "../types";
import { blockersByWork, frontier, linearize, type GraphEdge, type LinearItem } from "./listGraph.ts";

export type ModelNode = {
  id: string;
  kind: ListNodeKind;
  /** Manual order, from 0. */
  position: number;
  workId: string | null;
  work: WorkCard | null;
  label: string | null;
  note: string | null;
  addedAt: string;
  status: ReadingStatus;
};

export type ModelEdge = { from: string; to: string; kind: ListEdgeKind };

export type ListModel = {
  name: string;
  nodes: ModelNode[];
  edges: ModelEdge[];
  /** `[citing, cited]` work IDs among the list's works. */
  citations: [string, string][];
};

/** The server's list as the views read it. */
export function listModel(detail: ListDetail): ListModel {
  return {
    name: detail.list.name,
    nodes: detail.nodes.map((node) => ({
      id: String(node.id),
      kind: node.kind,
      position: node.ordinal,
      workId: node.work === null ? null : String(node.work.id),
      work: node.work,
      label: node.label,
      note: node.note,
      addedAt: node.added_at ?? "",
      status: node.reading_state?.status ?? "unread",
    })),
    edges: detail.edges.map((edge) => ({ from: String(edge.from), to: String(edge.to), kind: edge.kind })),
    citations: detail.citations.map(([citing, cited]) => [String(citing), String(cited)]),
  };
}

// ---- View ids, sort cycle, status glyphs ---------------------------------------------------

export type ListViewId = 1 | 2 | 3 | 4 | 5;
export const LIST_VIEWS: readonly { id: ListViewId; name: string }[] = [
  { id: 1, name: "Sequence" },
  { id: 2, name: "Topics" },
  { id: 3, name: "Timeline" },
  { id: 4, name: "Graph" },
  { id: 5, name: "Next up" },
];

/** The view `v` moves to; past the last it wraps to the first. */
export function nextView(view: ListViewId): ListViewId {
  return view === 5 ? 1 : ((view + 1) as ListViewId);
}

/** A view number from a route or key, or Sequence when it is not 1 to 5. */
export function parseView(value: string | number | null | undefined): ListViewId {
  const number = typeof value === "string" && value.trim() !== "" ? Number(value) : value;
  if (typeof number !== "number" || !Number.isInteger(number) || number < 1 || number > 5) return 1;
  return number as ListViewId;
}

export type SortKey = "manual" | "topological" | "year_asc" | "year_desc" | "prominence" | "title" | "status" | "added";

/** `s` steps through these in order and wraps. */
export const SORT_CYCLE: readonly SortKey[] = ["manual", "topological", "year_asc", "year_desc", "prominence", "title", "status", "added"];

export function nextSort(sort: SortKey): SortKey {
  const index = SORT_CYCLE.indexOf(sort);
  return SORT_CYCLE[(index + 1) % SORT_CYCLE.length] ?? "manual";
}

export const SORT_LABELS: Readonly<Record<SortKey, string>> = {
  manual: "manual",
  topological: "topological",
  year_asc: "year ↑",
  year_desc: "year ↓",
  prominence: "cited in list",
  title: "title",
  status: "status",
  added: "added",
};

export type StatusGlyph = "○" | "◐" | "●";

export function statusGlyph(status: ReadingStatus): StatusGlyph {
  if (status === "read") return "●";
  return status === "reading" ? "◐" : "○";
}

// ---- Rows ----------------------------------------------------------------------------------

export type ItemRow = {
  node: ModelNode;
  id: string;
  /** Counting from 1 in the order the view shows. */
  ordinal: number;
  kind: "work" | "claim";
  workId: string | null;
  title: string;
  year: number | null;
  authors: string[];
  status: ReadingStatus;
  /** Labels of the directly covering topics, in topic position order. */
  topics: string[];
  topicIds: string[];
  /** A file of the work is in the library. */
  held: boolean;
  note: string | null;
};

const UNTITLED = "Untitled";

export function compareText(left: string, right: string): number {
  if (left < right) return -1;
  return left > right ? 1 : 0;
}

function byPosition(left: ModelNode, right: ModelNode): number {
  return left.position - right.position || compareText(left.id, right.id);
}

/** Lowercase letters and digits of any script, single-spaced; the key titles sort and match by. */
export function titleKey(title: string): string {
  return title.normalize("NFKC").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
}

export function nodeTitle(node: ModelNode | undefined): string {
  const title = node?.work?.title ?? node?.label ?? "";
  return title.trim() === "" ? UNTITLED : title;
}

function graphEdges(model: ListModel): GraphEdge[] {
  return model.edges.map(({ from, to, kind }) => ({ from, to, kind }));
}

function topicNodes(model: ListModel): ModelNode[] {
  return model.nodes.filter((node) => node.kind === "topic").sort(byPosition);
}

/** Directly covering topics of every node, in topic position order. */
function topicsOfNodes(model: ListModel): Map<string, ModelNode[]> {
  const topics = new Map(topicNodes(model).map((node) => [node.id, node]));
  const found = new Map<string, ModelNode[]>();
  for (const edge of model.edges) {
    const topic = topics.get(edge.from);
    if (edge.kind !== "covers" || topic === undefined) continue;
    found.set(edge.to, [...(found.get(edge.to) ?? []), topic]);
  }
  for (const list of found.values()) list.sort(byPosition);
  return found;
}

function rowOf(node: ModelNode, topics: ReadonlyMap<string, ModelNode[]>): ItemRow {
  const covering = topics.get(node.id) ?? [];
  return {
    node,
    id: node.id,
    ordinal: node.position + 1,
    kind: node.kind === "claim" ? "claim" : "work",
    workId: node.workId,
    title: nodeTitle(node),
    year: node.work?.year ?? null,
    authors: node.work?.authors.map((author) => author.name) ?? [],
    status: node.status,
    topics: covering.map((topic) => topic.label ?? UNTITLED),
    topicIds: covering.map((topic) => topic.id),
    held: node.work?.in_library ?? false,
    note: node.note,
  };
}

/** Work and claim nodes in manual (position) order, numbered from 1. */
export function itemRows(model: ListModel): ItemRow[] {
  const topics = topicsOfNodes(model);
  return model.nodes
    .filter((node) => node.kind !== "topic")
    .sort(byPosition)
    .map((node, index) => ({ ...rowOf(node, topics), ordinal: index + 1 }));
}

function renumber(rows: ItemRow[]): ItemRow[] {
  return rows.map((row, index) => ({ ...row, ordinal: index + 1 }));
}

/** How often each member work is cited by the other members. */
export function memberProminence(model: ListModel): Record<string, number> {
  const score: Record<string, number> = {};
  const seen = new Set<string>();
  for (const [citing, cited] of model.citations) {
    const pair = `${citing}\u0000${cited}`;
    if (citing === cited || seen.has(pair)) continue;
    seen.add(pair);
    score[cited] = (score[cited] ?? 0) + 1;
  }
  return score;
}

// ---- Sequence ------------------------------------------------------------------------------

export type SequenceOptions = {
  sort?: SortKey;
  /** `S`: reverse whatever order the sort gave. */
  reverse?: boolean;
  /** `/`: every whitespace-separated term must match somewhere in the row. */
  filter?: string;
};

const STATUS_ORDER: Readonly<Record<ReadingStatus, number>> = { reading: 0, unread: 1, read: 2 };

function compareYear(left: number | null, right: number | null, direction: 1 | -1): number {
  if (left === right) return 0;
  if (left === null) return 1;
  if (right === null) return -1;
  return (left - right) * direction;
}

/** The linearization of work and claim rows: prerequisites, then citations, then priority. */
export function topologicalOrder(model: ListModel, rows: readonly ItemRow[], prominence: Readonly<Record<string, number>>): string[] {
  const items: LinearItem[] = rows.map((row) => ({
    id: row.id,
    workId: row.workId,
    score: row.workId === null ? 0 : (prominence[row.workId] ?? 0),
    year: row.year,
    titleKey: titleKey(row.title),
  }));
  return linearize(items, graphEdges(model), model.citations);
}

function searchText(row: ItemRow): string {
  return [row.title, row.authors.join(" "), row.topics.join(" "), row.note ?? "", row.year === null ? "" : String(row.year), row.status]
    .join(" ").normalize("NFKC").toLowerCase();
}

/** Rows matching every term of `filter`; a blank filter keeps everything. */
export function filterRows(rows: readonly ItemRow[], filter: string): ItemRow[] {
  const terms = filter.normalize("NFKC").toLowerCase().split(/\s+/u).filter((term) => term !== "");
  if (terms.length === 0) return [...rows];
  return rows.filter((row) => {
    const text = searchText(row);
    return terms.every((term) => text.includes(term));
  });
}

/** The flat Sequence rows: sorted, optionally reversed and filtered, numbered from 1. */
export function sequenceRows(model: ListModel, options: SequenceOptions = {}): ItemRow[] {
  const manual = itemRows(model);
  const prominence = memberProminence(model);
  const score = (row: ItemRow): number => (row.workId === null ? 0 : (prominence[row.workId] ?? 0));
  const manualRank = new Map(manual.map((row, index) => [row.id, index]));
  const stable = (left: ItemRow, right: ItemRow): number => (manualRank.get(left.id) ?? 0) - (manualRank.get(right.id) ?? 0);
  let sorted: ItemRow[];
  switch (options.sort ?? "manual") {
    case "manual": sorted = manual; break;
    case "topological": {
      const rank = new Map(topologicalOrder(model, manual, prominence).map((id, index) => [id, index]));
      sorted = [...manual].sort((a, b) => (rank.get(a.id) ?? 0) - (rank.get(b.id) ?? 0));
      break;
    }
    case "year_asc": sorted = [...manual].sort((a, b) => compareYear(a.year, b.year, 1) || stable(a, b)); break;
    case "year_desc": sorted = [...manual].sort((a, b) => compareYear(a.year, b.year, -1) || stable(a, b)); break;
    case "prominence": sorted = [...manual].sort((a, b) => score(b) - score(a) || stable(a, b)); break;
    case "title": sorted = [...manual].sort((a, b) => compareText(titleKey(a.title), titleKey(b.title)) || stable(a, b)); break;
    case "status": sorted = [...manual].sort((a, b) => STATUS_ORDER[a.status] - STATUS_ORDER[b.status] || stable(a, b)); break;
    case "added": sorted = [...manual].sort((a, b) => compareText(b.node.addedAt, a.node.addedAt) || stable(a, b)); break;
  }
  if (options.reverse === true) sorted = [...sorted].reverse();
  return renumber(filterRows(sorted, options.filter ?? ""));
}

// ---- Fold state ----------------------------------------------------------------------------

/** The key of the group of rows under no topic. */
export const UNFILED_KEY = "unfiled";

/** Ids of folded topics (and UNFILED_KEY). A topic not in the set is open. */
export type FoldState = ReadonlySet<string>;

export const foldOpenAll = (): FoldState => new Set<string>(); // zR
export const foldCloseAll = (keys: Iterable<string>): FoldState => new Set(keys); // zM

export function foldOpen(folded: FoldState, key: string): FoldState { // zo
  const next = new Set(folded);
  next.delete(key);
  return next;
}

export function foldClose(folded: FoldState, key: string): FoldState { // zc
  return new Set(folded).add(key);
}

export function foldToggle(folded: FoldState, key: string): FoldState { // za
  return folded.has(key) ? foldOpen(folded, key) : foldClose(folded, key);
}

/** Forget folds of topics that no longer exist. */
export function pruneFolds(folded: FoldState, model: ListModel): FoldState {
  const live = new Set(model.nodes.filter((node) => node.kind === "topic").map((node) => node.id));
  live.add(UNFILED_KEY);
  return new Set([...folded].filter((key) => live.has(key)));
}

export type TopicGroup = {
  /** The topic id, or UNFILED_KEY. */
  key: string;
  topic: ModelNode | null;
  label: string;
  /** Every row of the group. */
  rows: ItemRow[];
  folded: boolean;
  /** The rows to draw: none when folded. */
  visible: ItemRow[];
};

/**
 * Group sorted rows by topic (`zg`). A work under several topics sits once, under the first
 * topic by position; works under none come last. Topics with no rows still appear, so a new
 * topic can be selected. A filter hides topics with no matching rows when `hideEmpty` is set.
 */
export function groupByTopic(model: ListModel, rows: readonly ItemRow[], folded: FoldState, hideEmpty = false): TopicGroup[] {
  const topics = topicNodes(model);
  const groups = new Map<string, ItemRow[]>(topics.map((topic) => [topic.id, []]));
  const unfiled: ItemRow[] = [];
  for (const row of rows) {
    const home = topics.find((topic) => row.topicIds.includes(topic.id));
    if (home === undefined) unfiled.push(row);
    else groups.get(home.id)?.push(row);
  }
  const group = (key: string, topic: ModelNode | null, label: string, members: ItemRow[]): TopicGroup => {
    const isFolded = folded.has(key);
    return { key, topic, label, rows: members, folded: isFolded, visible: isFolded ? [] : members };
  };
  const result = topics.map((topic) => group(topic.id, topic, topic.label ?? UNTITLED, groups.get(topic.id) ?? []));
  if (unfiled.length > 0 || topics.length === 0) result.push(group(UNFILED_KEY, null, "Unfiled", unfiled));
  return hideEmpty ? result.filter((entry) => entry.rows.length > 0) : result;
}

// ---- Topics view ---------------------------------------------------------------------------

export type TopicEntry = {
  topic: ModelNode;
  /** Works filed directly under the topic, in manual order. */
  works: ItemRow[];
  folded: boolean;
  progress: StatusCounts;
};

export type TopicLayers = {
  /** Longest-path layers: a topic sits one layer after the latest topic that must come before it. */
  layers: TopicEntry[][];
  unfiled: TopicGroup | null;
};

/** Counts of rows per status. */
export function statusCounts(rows: readonly { status: ReadingStatus }[]): StatusCounts {
  const counts: StatusCounts = { unread: 0, reading: 0, read: 0 };
  for (const row of rows) counts[row.status] += 1;
  return counts;
}

/** Layer index of every topic. Edges that would close a cycle are ignored, not fatal. */
function layerIndexes(topics: readonly ModelNode[], edges: readonly ModelEdge[]): Map<string, number> {
  const ids = new Set(topics.map((topic) => topic.id));
  const before = new Map<string, string[]>();
  for (const edge of edges) {
    if (edge.kind === "covers" || !ids.has(edge.from) || !ids.has(edge.to) || edge.from === edge.to) continue;
    before.set(edge.to, [...(before.get(edge.to) ?? []), edge.from]);
  }
  const layer = new Map<string, number>();
  const onStack = new Set<string>();
  const visit = (id: string): number => {
    const known = layer.get(id);
    if (known !== undefined) return known;
    onStack.add(id);
    let depth = 0;
    for (const parent of before.get(id) ?? []) {
      if (onStack.has(parent)) continue;
      depth = Math.max(depth, visit(parent) + 1);
    }
    onStack.delete(id);
    layer.set(id, depth);
    return depth;
  };
  for (const topic of topics) visit(topic.id);
  return layer;
}

/** The layered topic DAG with each topic's own works (view 2). */
export function topicLayers(model: ListModel, folded: FoldState = new Set()): TopicLayers {
  const topics = topicNodes(model);
  const rows = itemRows(model);
  const index = layerIndexes(topics, model.edges);
  const layers: TopicEntry[][] = [];
  for (const topic of topics) {
    const works = rows.filter((row) => row.topicIds.includes(topic.id));
    const at = index.get(topic.id) ?? 0;
    while (layers.length <= at) layers.push([]);
    layers[at]?.push({ topic, works, folded: folded.has(topic.id), progress: statusCounts(works) });
  }
  const filed = rows.filter((row) => row.topicIds.length === 0);
  const isFolded = folded.has(UNFILED_KEY);
  return {
    layers,
    unfiled: filed.length === 0
      ? null
      : { key: UNFILED_KEY, topic: null, label: "Unfiled", rows: filed, folded: isFolded, visible: isFolded ? [] : filed },
  };
}

// ---- Timeline ------------------------------------------------------------------------------

export type TimelineBucket = { year: number; rows: ItemRow[] };

export type Timeline = {
  /** Years that have rows, oldest first. */
  buckets: TimelineBucket[];
  undated: ItemRow[];
  /** Citations among the shown nodes, as node ids (citing, cited). */
  links: { from: string; to: string }[];
};

/** The node of each work, the first when a work somehow appears twice. */
function nodeOfWork(rows: readonly ItemRow[]): Map<string, string> {
  const nodeOf = new Map<string, string>();
  for (const row of rows) if (row.workId !== null && !nodeOf.has(row.workId)) nodeOf.set(row.workId, row.id);
  return nodeOf;
}

export function timeline(model: ListModel): Timeline {
  const rows = itemRows(model);
  const byYear = new Map<number, ItemRow[]>();
  const undated: ItemRow[] = [];
  for (const row of rows) {
    if (row.year === null) undated.push(row);
    else byYear.set(row.year, [...(byYear.get(row.year) ?? []), row]);
  }
  const buckets = [...byYear.entries()].sort(([a], [b]) => a - b).map(([year, members]) => ({ year, rows: members }));
  const nodeOf = nodeOfWork(rows);
  const links: { from: string; to: string }[] = [];
  const seen = new Set<string>();
  for (const [citing, cited] of model.citations) {
    const from = nodeOf.get(citing);
    const to = nodeOf.get(cited);
    if (from === undefined || to === undefined || from === to || seen.has(`${from}\u0000${to}`)) continue;
    seen.add(`${from}\u0000${to}`);
    links.push({ from, to });
  }
  return { buckets, undated, links };
}

// ---- Graph ---------------------------------------------------------------------------------

export type GraphLink = { from: string; to: string; kind: "prerequisite" | "citation" };
export type GraphTopic = { id: string; label: string; rowIds: string[] };

export type GraphModel = {
  /** Layers left to right; each holds rows in manual order. */
  layers: ItemRow[][];
  /** Prerequisite edges between members and citation edges, `from` read before `to`. */
  links: GraphLink[];
  /** Topics with the members they cover, for the faint group labels. */
  topics: GraphTopic[];
};

/** Members a node stands for: itself when a work or claim, else every member under a topic. */
function memberIds(start: string, memberSet: ReadonlySet<string>, below: ReadonlyMap<string, string[]>): string[] {
  const found = new Set<string>();
  const seen = new Set<string>();
  const stack = [start];
  for (let current = stack.pop(); current !== undefined; current = stack.pop()) {
    if (seen.has(current)) continue;
    seen.add(current);
    if (memberSet.has(current)) found.add(current);
    else stack.push(...(below.get(current) ?? []));
  }
  return [...found];
}

/**
 * The layered DAG of view 4. A member's layer is the longest path to it over prerequisite edges
 * (a topic endpoint stands for every member under it) and citations (cited before citing). Links
 * are taken prerequisites first, each in id order, and one that would close a cycle is left out
 * of the layering, so the result is stable.
 */
export function graphModel(model: ListModel): GraphModel {
  const rows = itemRows(model);
  const byId = new Map(rows.map((row) => [row.id, row]));
  const memberSet = new Set(byId.keys());
  const below = new Map<string, string[]>();
  for (const edge of model.edges) {
    if (edge.kind === "covers" || edge.kind === "subtopic") below.set(edge.from, [...(below.get(edge.from) ?? []), edge.to]);
  }
  const seen = new Set<string>();
  const links: GraphLink[] = [];
  const add = (from: string, to: string, kind: GraphLink["kind"]): void => {
    const key = `${from}\u0000${to}`;
    if (from === to || seen.has(key)) return;
    seen.add(key);
    links.push({ from, to, kind });
  };
  for (const edge of model.edges) {
    if (edge.kind !== "prerequisite") continue;
    const after = memberIds(edge.to, memberSet, below);
    for (const first of memberIds(edge.from, memberSet, below)) for (const second of after) add(first, second, "prerequisite");
  }
  const nodeOf = nodeOfWork(rows);
  const successors = new Map<string, Set<string>>();
  const reaches = (start: string, goal: string): boolean => {
    const visited = new Set<string>();
    const stack = [start];
    for (let current = stack.pop(); current !== undefined; current = stack.pop()) {
      if (current === goal) return true;
      if (visited.has(current)) continue;
      visited.add(current);
      stack.push(...(successors.get(current) ?? []));
    }
    return false;
  };
  const byIds = (a: GraphLink, b: GraphLink): number => compareText(a.from, b.from) || compareText(a.to, b.to);
  const derived: GraphLink[] = [];
  for (const [citing, cited] of model.citations) {
    const to = nodeOf.get(citing);
    const from = nodeOf.get(cited);
    if (from !== undefined && to !== undefined && from !== to) derived.push({ from, to, kind: "citation" });
  }
  const ordering: GraphLink[] = [];
  for (const link of [...[...links].sort(byIds), ...derived.sort(byIds)]) {
    if (link.kind === "citation") {
      const key = `${link.from}\u0000${link.to}`;
      if (seen.has(key)) continue;
      seen.add(key);
      links.push(link);
    }
    if (reaches(link.to, link.from)) continue;
    successors.set(link.from, (successors.get(link.from) ?? new Set<string>()).add(link.to));
    ordering.push(link);
  }
  const before = new Map<string, string[]>();
  for (const link of ordering) before.set(link.to, [...(before.get(link.to) ?? []), link.from]);
  const layerOf = new Map<string, number>();
  const layerFor = (id: string): number => {
    const known = layerOf.get(id);
    if (known !== undefined) return known;
    layerOf.set(id, 0);
    const depth = Math.max(-1, ...(before.get(id) ?? []).map(layerFor)) + 1;
    layerOf.set(id, depth);
    return depth;
  };
  const layers: ItemRow[][] = [];
  for (const row of rows) {
    const at = layerFor(row.id);
    while (layers.length <= at) layers.push([]);
    layers[at]?.push(row);
  }
  const topics = topicNodes(model)
    .map((topic) => ({
      id: topic.id,
      label: topic.label ?? UNTITLED,
      rowIds: memberIds(topic.id, memberSet, below).sort((a, b) => (byId.get(a)?.ordinal ?? 0) - (byId.get(b)?.ordinal ?? 0)),
    }))
    .filter((topic) => topic.rowIds.length > 0);
  return { layers, links, topics };
}

export const GRAPH_NODE = { width: 220, height: 46, gapX: 96, gapY: 16, margin: 20 } as const;

export type GraphPlacement = { id: string; x: number; y: number };

/** Top-left corners of every node, layers left to right and rows top down; and the canvas size. */
export function graphPlacements(model: GraphModel): { placements: GraphPlacement[]; width: number; height: number } {
  const { width, height, gapX, gapY, margin } = GRAPH_NODE;
  const placements = model.layers.flatMap((layer, column) => layer.map((row, index) => ({
    id: row.id,
    x: margin + column * (width + gapX),
    y: margin + index * (height + gapY),
  })));
  const tallest = Math.max(0, ...model.layers.map((layer) => layer.length));
  return {
    placements,
    width: margin * 2 + Math.max(1, model.layers.length) * width + Math.max(0, model.layers.length - 1) * gapX,
    height: margin * 2 + Math.max(1, tallest) * height + Math.max(0, tallest - 1) * gapY,
  };
}

// ---- Next up -------------------------------------------------------------------------------

export type NextUpItem = {
  row: ItemRow;
  /** Unread or reading works that wait on this one. */
  unlocks: number;
};

export type NextUp = {
  items: NextUpItem[];
  /** Why the list is empty: no works, every work already started, or the first unread work is blocked. */
  empty: "no_works" | "all_started" | "blocked" | null;
  /** The first unread work in reading order and what it waits for; set when `empty` is "blocked". */
  blocked: { row: ItemRow; blockedBy: ItemRow[] } | null;
};

/** Unread works whose prerequisites are all read, in linearized order (view 5). */
export function nextUp(model: ListModel): NextUp {
  const rows = itemRows(model);
  const works = rows.filter((row) => row.kind === "work");
  if (works.length === 0) return { items: [], empty: "no_works", blocked: null };
  const edges = graphEdges(model);
  const statuses = works.map((row) => ({ id: row.id, status: row.status }));
  const order = topologicalOrder(model, rows, memberProminence(model));
  const ready = frontier(statuses, edges, order);
  const byId = new Map(works.map((row) => [row.id, row]));
  const blockers = blockersByWork(statuses, edges);
  const unlocks = new Map<string, number>();
  for (const blocking of blockers.values()) for (const id of blocking) unlocks.set(id, (unlocks.get(id) ?? 0) + 1);
  const items: NextUpItem[] = [];
  for (const id of ready) {
    const row = byId.get(id);
    if (row !== undefined) items.push({ row, unlocks: unlocks.get(id) ?? 0 });
  }
  if (items.length > 0) return { items, empty: null, blocked: null };
  const firstUnread = order.map((id) => byId.get(id)).find((row) => row?.status === "unread");
  if (firstUnread === undefined) return { items: [], empty: "all_started", blocked: null };
  const waitingOn = [...(blockers.get(firstUnread.id) ?? [])].sort(compareText)
    .map((id) => byId.get(id))
    .filter((row): row is ItemRow => row !== undefined);
  return { items: [], empty: "blocked", blocked: { row: firstUnread, blockedBy: waitingOn } };
}

// ---- Progress strip ------------------------------------------------------------------------

export type ProgressStrip = {
  total: StatusCounts;
  /** Per topic, counting works under its subtopics too, in topic position order. */
  topics: { id: string; label: string; counts: StatusCounts }[];
  /** Works under no topic. */
  unfiled: StatusCounts;
};

/** read / reading / unread above every view; claims are not counted, they have no status. */
export function progressStrip(model: ListModel): ProgressStrip {
  const works = itemRows(model).filter((row) => row.kind === "work");
  const children = new Map<string, string[]>();
  for (const edge of model.edges) {
    if (edge.kind === "subtopic") children.set(edge.from, [...(children.get(edge.from) ?? []), edge.to]);
  }
  const under = (topic: string): Set<string> => {
    const found = new Set<string>();
    const stack = [topic];
    for (let current = stack.pop(); current !== undefined; current = stack.pop()) {
      if (found.has(current)) continue;
      found.add(current);
      stack.push(...(children.get(current) ?? []));
    }
    return found;
  };
  return {
    total: statusCounts(works),
    topics: topicNodes(model).map((topic) => {
      const ids = under(topic.id);
      return { id: topic.id, label: topic.label ?? UNTITLED, counts: statusCounts(works.filter((row) => row.topicIds.some((id) => ids.has(id)))) };
    }),
    unfiled: statusCounts(works.filter((row) => row.topicIds.length === 0)),
  };
}

/** `3 read · 1 reading · 5 unread`, the mono count line. */
export function countsLabel(counts: StatusCounts): string {
  return `${counts.read} read · ${counts.reading} reading · ${counts.unread} unread`;
}
