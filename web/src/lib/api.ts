import type {
  CopyDetail,
  CopyFields,
  FieldRequest,
  CopyId,
  Highlight,
  HighlightId,
  HistoryEventInput,
  HistoryIngestResult,
  HistoryQuery,
  HistoryTimeline,
  InspectedWork,
  LibraryEntry,
  ListDetail,
  ListEdge,
  ListId,
  ListNode,
  ListNodeId,
  ListOrder,
  ListSummary,
  MarkState,
  Neighbourhood,
  NewListNode,
  PersonDetail,
  PersonId,
  Tag,
  TagId,
  VenueDetail,
  VenueId,
  WorkMark,
  NewHighlight,
  PageWords,
  Paged,
  Position,
  ReadingState,
  ReadingStatus,
  WorkCard,
  WorkDetail,
  WorkId,
} from "../types";

export class ApiError extends Error {
  readonly status: number;
  readonly kind: "http" | "invalid_response";
  /** The server's machine-readable error code, such as `copy_not_found` or `notes_conflict`. */
  readonly code: string | null;

  constructor(
    status: number,
    message: string,
    kind: "http" | "invalid_response" = "http",
    code: string | null = null,
  ) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.kind = kind;
    this.code = code;
  }
}

function responseError(response: Response, description: string): ApiError {
  return new ApiError(response.status, `${description} Restart the Lysilogy backend and check that the frontend’s /api proxy reaches it.`, "invalid_response");
}

async function responsePayload(response: Response): Promise<unknown> {
  const body = await response.text();
  // Older servers may serve the app shell for an unknown API endpoint with 200.
  // Report that deployment mismatch without exposing HTML or a JSON parser error.
  if (response.headers.get("Content-Type")?.toLowerCase().includes("text/html") === true || /^\s*</u.test(body)) {
    throw responseError(response, "The API returned a web page instead of JSON.");
  }
  try { return JSON.parse(body) as unknown; }
  catch { throw responseError(response, "The API returned an invalid JSON response."); }
}

function httpError(response: Response, payload: unknown): ApiError {
  const message = typeof payload === "object" && payload !== null && "message" in payload && typeof payload.message === "string"
    ? payload.message : `API request failed (HTTP ${response.status}).`;
  const code = typeof payload === "object" && payload !== null && "error" in payload && typeof payload.error === "string"
    ? payload.error : null;
  return new ApiError(response.status, message, "http", code);
}

async function apiError(response: Response): Promise<ApiError> {
  try { return httpError(response, await responsePayload(response)); }
  catch (reason: unknown) {
    if (reason instanceof ApiError) return reason;
    throw reason;
  }
}

export async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const headers = new Headers(init?.headers);
  headers.set("Accept", "application/json");
  if (init?.body !== undefined) headers.set("Content-Type", "application/json");
  const response = await fetch(path, { ...init, headers });
  const payload = await responsePayload(response);
  if (!response.ok) {
    throw httpError(response, payload);
  }
  return payload as T;
}

/** `?a=1&b=2` from the defined entries, or an empty string. */
function queryString(entries: Record<string, string | undefined>): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(entries)) {
    if (value !== undefined) params.set(key, value);
  }
  const text = params.toString();
  return text === "" ? "" : `?${text}`;
}

/** A request whose success has no body (204). */
async function sendEmpty(path: string, method: "DELETE" | "PUT" = "DELETE", body?: unknown): Promise<void> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const response = await fetch(path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  if (!response.ok) throw await apiError(response);
}

const sendDelete = (path: string): Promise<void> => sendEmpty(path);
const json = (method: string, body: unknown): RequestInit => ({ method, body: JSON.stringify(body) });

/** The most `/pages` returns in one request. */
export const PAGES_PER_REQUEST = 100;

/** `/api/library` caps a page at 500 entries. */
const LIBRARY_PAGE = 500;

export const api = {
  /** Every library entry, by title. */
  library: async (signal?: AbortSignal): Promise<LibraryEntry[]> => {
    const entries: LibraryEntry[] = [];
    for (;;) {
      const page = await request<Paged<LibraryEntry>>(
        `/api/library${queryString({ offset: String(entries.length), limit: String(LIBRARY_PAGE) })}`, { signal });
      entries.push(...page.items);
      if (page.items.length === 0 || entries.length >= page.total) return entries;
    }
  },
  work: (work: WorkId, signal?: AbortSignal): Promise<WorkDetail> =>
    request(`/api/works/${work}`, { signal }),
  references: (work: WorkId, offset = 0, limit = 50, signal?: AbortSignal): Promise<Paged<WorkCard>> =>
    request(`/api/works/${work}/references${queryString({ offset: String(offset), limit: String(limit) })}`, { signal }),
  citedBy: (work: WorkId, offset = 0, limit = 50, signal?: AbortSignal): Promise<Paged<WorkCard>> =>
    request(`/api/works/${work}/cited-by${queryString({ offset: String(offset), limit: String(limit) })}`, { signal }),
  neighbourhood: (work: WorkId, hops: 1 | 2 | 3, limit: number, signal?: AbortSignal): Promise<Neighbourhood> =>
    request(`/api/works/${work}/neighbourhood${queryString({ hops: String(hops), limit: String(limit) })}`, { signal }),
  setReadingState: (work: WorkId, status: ReadingStatus): Promise<ReadingState> =>
    request(`/api/works/${work}/reading-state`, { method: "PUT", body: JSON.stringify({ status }) }),
  copy: (copy: CopyId, signal?: AbortSignal): Promise<CopyDetail> =>
    request(`/api/copies/${copy}`, { signal }),
  /** The URL pdf.js reads the file from. */
  copyFile: (copy: CopyId): string => `/api/copies/${copy}/file`,
  /** Pages `first` to `last`, at most PAGES_PER_REQUEST of them. */
  pages: (copy: CopyId, first: number, last: number, signal?: AbortSignal): Promise<PageWords[]> =>
    request(`/api/copies/${copy}/pages${queryString({ first: String(first), last: String(last) })}`, { signal }),
  /** The copy's model fields, each task's newest run, and any request in progress. */
  fields: (copy: CopyId, signal?: AbortSignal): Promise<CopyFields> =>
    request(`/api/copies/${copy}/fields`, { signal }),
  /** Ask the server to run the model tasks the copy lacks. */
  requestFields: (copy: CopyId): Promise<FieldRequest> =>
    request(`/api/copies/${copy}/fields`, { method: "POST" }),
  position: (copy: CopyId, signal?: AbortSignal): Promise<Position | null> =>
    request(`/api/copies/${copy}/position`, { signal }),
  highlights: (copy: CopyId, signal?: AbortSignal): Promise<Highlight[]> =>
    request(`/api/copies/${copy}/highlights`, { signal }),
  createHighlight: (copy: CopyId, highlight: NewHighlight): Promise<Highlight> =>
    request(`/api/copies/${copy}/highlights`, { method: "POST", body: JSON.stringify(highlight) }),
  deleteHighlight: (highlight: HighlightId): Promise<void> => sendDelete(`/api/highlights/${highlight}`),
  postHistoryEvents: (events: HistoryEventInput[]): Promise<HistoryIngestResult> =>
    request("/api/history/events", { method: "POST", body: JSON.stringify({ events }) }),
  history: (query: HistoryQuery = {}, signal?: AbortSignal): Promise<HistoryTimeline> =>
    request(`/api/history${queryString({
      before: query.before,
      before_event: query.before_event === undefined ? undefined : String(query.before_event),
      kinds: query.kinds === undefined || query.kinds.length === 0 ? undefined : query.kinds.join(","),
      q: query.q,
      limit: query.limit === undefined ? undefined : String(query.limit),
    })}`, { signal }),
  historyInspected: (signal?: AbortSignal): Promise<InspectedWork[]> =>
    request("/api/history/inspected", { signal }),

  /** Works anywhere in the graph by title or author; library works first. */
  searchWorks: (q: string, limit = 20, signal?: AbortSignal): Promise<Paged<WorkCard>> =>
    request(`/api/works${queryString({ q, limit: String(limit) })}`, { signal }),
  person: (person: PersonId, since: number | null, signal?: AbortSignal): Promise<PersonDetail> =>
    request(`/api/people/${person}${queryString({ since: since === null ? undefined : String(since) })}`, { signal }),
  venue: (venue: VenueId, limit: number, signal?: AbortSignal): Promise<VenueDetail> =>
    request(`/api/venues/${venue}${queryString({ limit: String(limit) })}`, { signal }),

  tags: (signal?: AbortSignal): Promise<Tag[]> => request("/api/tags", { signal }),
  createTag: (name: string, color: string): Promise<Tag> => request("/api/tags", json("POST", { name, color })),
  tagWork: (work: WorkId, tag: TagId): Promise<void> => sendEmpty(`/api/works/${work}/tags/${tag}`, "PUT"),
  untagWork: (work: WorkId, tag: TagId): Promise<void> => sendDelete(`/api/works/${work}/tags/${tag}`),
  setMark: (work: WorkId, mark: WorkMark): Promise<MarkState> => request(`/api/works/${work}/mark`, json("PUT", { mark })),
  clearMark: (work: WorkId): Promise<void> => sendDelete(`/api/works/${work}/mark`),

  lists: (signal?: AbortSignal): Promise<ListSummary[]> => request("/api/lists", { signal }),
  workLists: (work: WorkId, signal?: AbortSignal): Promise<ListSummary[]> => request(`/api/works/${work}/lists`, { signal }),
  createList: (name: string, description?: string): Promise<ListDetail> => request("/api/lists", json("POST", { name, description })),
  list: (list: ListId, signal?: AbortSignal): Promise<ListDetail> => request(`/api/lists/${list}`, { signal }),
  patchList: (list: ListId, patch: { name?: string; description?: string | null; archived?: boolean }): Promise<ListSummary> =>
    request(`/api/lists/${list}`, json("PATCH", patch)),
  deleteList: (list: ListId): Promise<void> => sendDelete(`/api/lists/${list}`),
  addListNode: (list: ListId, node: NewListNode): Promise<ListNode> => request(`/api/lists/${list}/nodes`, json("POST", node)),
  patchListNode: (list: ListId, node: ListNodeId, patch: { label?: string; note?: string | null }): Promise<ListNode> =>
    request(`/api/lists/${list}/nodes/${node}`, json("PATCH", patch)),
  removeListNode: (list: ListId, node: ListNodeId): Promise<void> => sendDelete(`/api/lists/${list}/nodes/${node}`),
  addListEdge: (list: ListId, edge: ListEdge): Promise<ListEdge> => request(`/api/lists/${list}/edges`, json("POST", edge)),
  removeListEdge: (list: ListId, edge: ListEdge): Promise<void> => sendEmpty(`/api/lists/${list}/edges`, "DELETE", edge),
  orderList: (list: ListId, order: ListOrder): Promise<ListDetail> => request(`/api/lists/${list}/order`, json("PUT", order)),
};
