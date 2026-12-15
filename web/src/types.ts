// The shapes `lysilogy serve` returns (docs/api.md). IDs are the store's row IDs; times are
// UTC RFC 3339 strings. Edge labels are not served yet.

export type WorkId = number;
export type CopyId = number;
export type PersonId = number;
export type VenueId = number;
export type TopicId = number;
export type TagId = number;
export type HighlightId = number;
export type PassageId = number;
export type EventId = number;

/** OpenAlex work types. */
export type WorkKind =
  | "article" | "book" | "book-chapter" | "book-review" | "conference-abstract" | "conference-paper"
  | "data-paper" | "dataset" | "dissertation" | "editorial" | "erratum" | "grant" | "letter" | "libguides"
  | "other" | "paratext" | "peer-review" | "preprint" | "reference-entry" | "report" | "retraction"
  | "review" | "software" | "software-paper" | "standard" | "study-registration" | "supplementary-materials";

/** OpenAlex source types; a preprint server is a repository. */
export type VenueKind = "journal" | "repository" | "conference" | "ebook platform" | "book series" | "metadata" | "other";

export type CopyFormat = "pdf" | "epub";
export type CopyVersion = "preprint" | "published" | "unknown";
export type Identification = "doi" | "arxiv" | "title_search" | "unidentified";
export type ReadingStatus = "unread" | "reading" | "read";
export type WorkMark = "pinned" | "downplayed" | "hidden";
export type HighlightKind = "thesis" | "definition" | "evidence" | "qualification" | "note";
export type HighlightOrigin = "user" | "model";

export type AuthorRef = { id: PersonId; name: string };
export type VenueRef = { id: VenueId; name: string; kind: VenueKind | null };

/** A work as lists and graph reads show it. */
export type WorkCard = {
  id: WorkId;
  title: string;
  year: number | null;
  kind: WorkKind | null;
  venue: VenueRef | null;
  /** The first few authors, in order; `author_count` says how many there are. */
  authors: AuthorRef[];
  author_count: number;
  cited_by_count: number | null;
  /** True when a file of the work is in the library. */
  in_library: boolean;
  mark: WorkMark | null;
  tags: TagId[];
};

/** A file in the library. */
export type CopyCard = {
  id: CopyId;
  work: WorkId | null;
  path: string;
  format: CopyFormat;
  version: CopyVersion;
  page_count: number | null;
  identified_by: Identification | null;
  extract_error: string | null;
};

export type ReadingState = { status: ReadingStatus; updated_at: string };

/** A work with a file in the library, or a file whose work is unknown. */
export type LibraryEntry = {
  title: string;
  work: WorkCard | null;
  copies: CopyCard[];
  reading_state: ReadingState | null;
};

export type Paged<T> = { total: number; offset: number; items: T[] };

export type WorkIds = { openalex: string | null; doi: string | null; arxiv: string | null };

export type Venue = {
  id: VenueId;
  openalex: string | null;
  name: string;
  kind: VenueKind | null;
  publisher: string | null;
};

export type Authorship = { id: PersonId; name: string; orcid: string | null; position: number };
export type WorkTopic = { topic: TopicId; name: string; score: number };

export type WorkDetail = {
  id: WorkId;
  ids: WorkIds;
  title: string;
  year: number | null;
  kind: WorkKind | null;
  /** The OpenAlex abstract. */
  abstract: string | null;
  venue: Venue | null;
  authors: Authorship[];
  topics: WorkTopic[];
  /** OpenAlex's count of citing works, which may exceed those in the graph. */
  cited_by_count: number | null;
  references_in_graph: number;
  cited_by_in_graph: number;
  copies: CopyCard[];
  reading_state: ReadingState | null;
};

export type CopyDetail = CopyCard & {
  pdf_title: string | null;
  pdf_author: string | null;
  added_at: string;
  work_card: WorkCard | null;
};

export type NeighbourCard = WorkCard & { hops: number };

/** Works within some citation hops of `start`, nearest first. Edges are `[citing, cited]`. */
export type Neighbourhood = {
  start: WorkCard;
  works: NeighbourCard[];
  edges: [WorkId, WorkId][];
  truncated: boolean;
};

/** One extracted page: word `n` of `text` (split on whitespace) is copy word `first_word + n`. */
export type PageWords = {
  number: number;
  width: number;
  height: number;
  first_word: number;
  text: string;
  /** One `[x_min, y_min, x_max, y_max]` per word, in PDF points from the top left. */
  boxes: [number, number, number, number][];
};

export type Passage = {
  id: PassageId;
  copy: CopyId;
  page: number;
  start_word: number;
  end_word: number;
  text: string;
  /** One rectangle per line, `[x_min, y_min, x_max, y_max]`. */
  rects: [number, number, number, number][];
};

export type Highlight = {
  id: HighlightId;
  origin: HighlightOrigin;
  kind: HighlightKind;
  note: string;
  created_at: string;
  passage: Passage;
};

/** Copy-wide word indices; both ends inclusive and on one page. */
export type NewHighlight = { start_word: number; end_word: number; kind?: HighlightKind; note?: string };

export type NoteDocument = { filename: string; text: string; revision: string | null };

export type Position = { copy: CopyId; page: number; at: string };

/** A rectangle in PDF points from the page's top left. */
export type TextRect = { x_min: number; y_min: number; x_max: number; y_max: number };

// ---- Reading history ----------------------------------------------------------------------

export type HistoryEventKind =
  | "paper_opened" | "paper_left" | "view_changed" | "section_focused" | "figure_viewed"
  | "page_reached" | "search_run" | "question_asked" | "link_followed" | "digest_opened"
  | "graph_opened" | "work_inspected" | "list_opened" | "list_changed";

/** What a caller records; the queue adds the time, session and sequence number. */
export type HistoryEventDraft = {
  kind: HistoryEventKind;
  copy?: CopyId;
  work?: WorkId;
  list?: number;
  page?: number;
  dwell_ms?: number;
  payload?: Record<string, unknown>;
};

/** One event as sent to POST /api/history/events. */
export type HistoryEventInput = HistoryEventDraft & {
  at: string;
  session: string;
  client_seq: number;
};

export type HistoryIngestResult = { accepted: number; duplicates: number };

/** One stored event as the timeline returns it. */
export type HistoryEvent = {
  id: EventId;
  at: string;
  session: string;
  client_seq: number;
  kind: HistoryEventKind;
  work: WorkId | null;
  work_title: string | null;
  copy: CopyId | null;
  list: number | null;
  page: number | null;
  dwell_ms: number | null;
  payload: Record<string, unknown> | null;
};

export type HistorySession = {
  session: string;
  started_at: string;
  ended_at: string;
  /** Newest first. */
  events: HistoryEvent[];
};

export type HistoryTimeline = {
  sessions: HistorySession[];
  next_before: string | null;
  next_before_event: EventId | null;
};

export type HistoryQuery = {
  before?: string;
  before_event?: EventId;
  kinds?: HistoryEventKind[];
  q?: string;
  limit?: number;
};

export type InspectedWork = { work: WorkId; title: string; inspections: number; last_inspected: string };

// Model fields (`/api/copies/{copy}/fields`)

export type ModelTask = "structure" | "glance" | "glossary";
export type PaperType = "survey" | "method" | "empirical" | "theory" | "dataset" | "position" | "replication" | "resource";
export type ReadingDepth = "read" | "skim" | "glance";

/** Copy-wide words `start_word` to `end_word` of one page, with their text. */
export type Anchor = { page: number; start_word: number; end_word: number; text: string };

/** One model call in the ledger. */
export type ModelRun = {
  id: number;
  model: string;
  task: ModelTask;
  status: "running" | "succeeded" | "failed";
  failure: "request" | "refusal" | "truncated" | "schema" | null;
  error: string | null;
  started_at: string;
  finished_at: string | null;
  cost: number | null;
  admitted: number;
  dropped: number;
  batch: string | null;
};

export type TaskRuns = { task: ModelTask; latest: ModelRun | null; shown: number | null };

/** A logical unit, or a printed outline entry whose parent is the unit holding it. */
export type Section = {
  id: number;
  kind: "unit" | "outline";
  ordinal: number;
  parent: number | null;
  level: number | null;
  number: string | null;
  title: string;
  summary: string | null;
  question: string | null;
  page_start: number | null;
  page_end: number | null;
  anchor: Anchor | null;
};

export type ModelFieldValue =
  | { field: "thesis"; value: string }
  | { field: "paper_type"; value: PaperType }
  | { field: "headline_result"; value: string }
  | { field: "judgment"; value: { depth: ReadingDepth; reason: string } }
  | { field: "glossary_term"; value: { term: string; definition: string } };

export type ModelField = ModelFieldValue & { assertion: number; anchor: Anchor | null };

/** The fields one run wrote. */
export type Shown<T> = { run: number; model: string; items: T[] };

export type FieldRequest = { state: "running" } | { state: "done" } | { state: "failed"; error: string };

export type CopyFields = {
  copy: CopyId;
  work: WorkId | null;
  tasks: TaskRuns[];
  sections: Shown<Section> | null;
  glance: Shown<ModelField> | null;
  glossary: Shown<ModelField> | null;
  request: FieldRequest | null;
};

// ---- People and venues (`/api/people`, `/api/venues`) ---------------------------------------

/** Works in one year, and how many of them are in the library. */
export type YearCount = { year: number; work_count: number; library_count: number };
/** A co-author by shared works, or an author at a venue by works there. */
export type PersonCount = { person: PersonId; name: string; work_count: number };
export type PersonVenue = { venue: VenueRef; work_count: number; first_year: number | null; last_year: number | null };

export type Person = { id: PersonId; openalex: string | null; orcid: string | null; name: string; aliases: string[] };

/** Every list is capped by the server; the totals say what the caps cut. */
export type PersonDetail = {
  person: Person;
  timeline: YearCount[];
  /** Oldest first: library works, then the most cited, up to 500. */
  works: WorkCard[];
  work_total: number;
  coauthors: PersonCount[];
  coauthor_total: number;
  venues: PersonVenue[];
};

export type VenueDetail = {
  venue: Venue;
  timeline: YearCount[];
  /** One window, newest first. */
  works: Paged<WorkCard>;
  library_works: WorkCard[];
  authors: PersonCount[];
};

// ---- Tags and marks -----------------------------------------------------------------------

export type Tag = { id: TagId; name: string; color: string; work_count: number; created_at: string; updated_at: string };
export type MarkState = { mark: WorkMark; note: string | null; updated_at: string };

// ---- Reading lists (`/api/lists`) ---------------------------------------------------------

export type ListId = number;
export type ListNodeId = number;
export type ListNodeKind = "work" | "topic" | "claim";
export type ListEdgeKind = "prerequisite" | "covers" | "subtopic";
export type StatusCounts = { unread: number; reading: number; read: number };

export type ListSummary = {
  id: ListId;
  name: string;
  description: string | null;
  created_at: string;
  updated_at: string;
  archived_at: string | null;
  node_count: number;
  /** A work with no status counts as unread. */
  status_counts: StatusCounts;
};

export type ListNode = {
  id: ListNodeId;
  kind: ListNodeKind;
  work: WorkCard | null;
  label: string | null;
  note: string | null;
  /** Position in the list, from 0. */
  ordinal: number;
  added_at: string | null;
  reading_state: ReadingState | null;
};

export type ListEdge = { from: ListNodeId; to: ListNodeId; kind: ListEdgeKind };

export type ListDetail = {
  list: ListSummary;
  /** In list order. */
  nodes: ListNode[];
  edges: ListEdge[];
  /** `[citing, cited]` pairs among the list's works. */
  citations: [WorkId, WorkId][];
};

export type NewListNode =
  | { kind: "work"; work: WorkId; note?: string }
  | { kind: "topic" | "claim"; label: string; note?: string };

export type ListOrder = { nodes: ListNodeId[] } | { strategy: "year" | "topological" };
