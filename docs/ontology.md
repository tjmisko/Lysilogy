# Ontology

The graph stored in `.lysilogy/graph.db` (SQLite). The schema is in
`migrations/0001_graph.sql`. The types are in `src/model/`; the store is in `src/store/`
(writes in `write.rs`, field assertions in `field.rs`, reads in `query.rs`).

## Nodes

| Node | Table | Identified by |
|---|---|---|
| Work: a paper as an idea, across versions and files | `work` | OpenAlex ID, DOI or arXiv ID; any one match identifies it |
| Copy: a file in the library | `copy` | SHA-256 of the file |
| Person: an author | `person`, `person_alias` | OpenAlex ID or ORCID |
| Venue: journal, conference or preprint server | `venue` | OpenAlex ID or ISSN-L |
| Topic: an OpenAlex topic | `topic` | OpenAlex ID |
| Section: printed outline entry or logical unit of a Copy | `section` | (model run, kind, ordinal) |
| Passage: a located span of words in a Copy | `passage` | row ID |
| Page: a Copy's extracted text and word boxes (derived, rebuildable) | `page` | (copy, number) |

A work with no external identifier is always created fresh; matching by title belongs
to ingest, not the store. Identifiers are types (`src/model/identifier.rs`) whose parsers
validate and normalize, so the store only ever matches normal forms:

| Type | Normal form | Parsing accepts |
|---|---|---|
| `OpenAlexId<E>` | `W123`, `A123`, `S123`, `T123` | the `openalex.org` and API URLs, either case; refuses another entity's prefix and other hosts |
| `Doi` | `10.1145/abc.123` | `https://doi.org/`, `dx.doi.org`, `doi:`; ASCII case is folded |
| `ArxivId` | `2101.00001`, `hep-th/9901001` | `arXiv:`, `arxiv.org/abs/`, and a version suffix, which is dropped |
| `Orcid` | `0000-0002-1825-0097` | the `orcid.org` URL, no hyphens; the check digit must agree |
| `IssnL` | `0028-0836` | no hyphen, a lowercase `x`; the check digit must agree |
| `ContentHash` | 64 lowercase hex digits | either case |
| `LibraryPath` | `Fetched/paper.pdf`, below the library root | relative `/`-separated paths; refuses empty, `.` and `..` parts |

Two identifiers that point at different works, people or venues are refused
(`Error::IdConflict`, `PersonIdConflict`, `VenueIdConflict`) instead of merged. A match by
one identifier fills in the others the row lacked.

## Edges

| Edge | Table | Carries |
|---|---|---|
| Work authored_by Person | `authorship` | position (0-based; a person appears once) |
| Work published_in Venue | `work.venue_id` | the work's year |
| Work cites Work | `cites` | source, role label, engagement; mention passages in `citation_mention` |
| Work about Topic | `work_topic` | score |
| Copy version_of Work | `copy.work_id` | preprint, published or unknown |

Edges are dated by the citing or published work's year, so time is a filter on queries
rather than a separate structure. A work cannot cite itself.

## Extracted pages

`migrations/0002_ingest.sql` adds what ingest derives from a file. A copy records its
file's size and modification time (an unchanged file is not hashed again), its PDF info
dictionary, when and by which extractor version Poppler ran (or the error), and how its
work was identified (`doi`, `arxiv`, `title_search` or `unidentified`). A file moved within the
library keeps its copy. A file with the same content as another file still in the library
is a duplicate: it is reported, and the copy keeps its first path.

Each `page` row holds the page's words in Poppler's reading order: words separated by a
space, lines by a newline, blocks by a blank line. No word holds whitespace, so the nth
word is the nth whitespace-separated token of `text`, and its rectangle is the nth
8-byte record of `boxes` (four little-endian u16 in sixteenths of a point). `first_word`
is the page's first copy-wide `WordIndex`, so a passage's word range maps to text and
rectangles without another table. `Store::page_marked_text` gives the whole copy with a
`[page N]` line before each page.

## Vocabularies

Every column with a closed set of values has a CHECK constraint and an enum in
`src/model/vocabulary.rs` that stores the same text: work kind (OpenAlex work types),
venue kind (OpenAlex source types; a preprint server is a `repository`), copy format and
version, citation role, engagement (`substantive`, `perfunctory`, `not_shown`), source,
assertion status and subject, section kind, reading status, list node and edge kinds,
model run status, highlight origin, and how a copy was identified. `tests/schema.rs` checks each enum against its
columns.

Work kinds are OpenAlex's full work-type list as of December 2026, plus `grant` and
`libguides`, which OpenAlex has since dropped; a type OpenAlex adds later reads as `other`.
`migrations/0007_work_kinds.sql` rebuilds `work` to widen its CHECK, since SQLite cannot
alter one. Migrations run with foreign keys off, so dropping the old table cascades nothing,
and each is checked with `PRAGMA foreign_key_check` before it commits.

## Fields and provenance

Descriptive values (a work's title, year, kind, abstract, venue and citation count; a
citation's role and engagement) have one current value in a column and every candidate
value in `assertion`. A value is written as a `WorkField` or `CitesField`, whose variants
carry typed values, so a year cannot be asserted as text or a role on a work. Each
assertion records its source, the model run that produced it,
the passage that supports it, and a status.

The current value is the best assertion that is not rejected. Source precedence:
user, publisher, OpenAlex, Semantic Scholar, paper, model. Within one source the newest
wins. When a source repeats its newest value with the same run and passage, nothing new is
recorded, so re-ingesting is idempotent and does not revive a rejected value. Rejecting an assertion recomputes the column; a title never
becomes empty, while an optional field clears when no value remains.

OpenAlex values are derived data: the cached responses in `cache/openalex` are their
source. `ingest::replay` writes every work the graph holds again from its newest cached
record, through the same code ingest writes with, and sends no request. Writers skip rows
that would not change, so replaying an unchanged cache twice writes nothing the second time.
`migrations/0008_meta.sql` adds `meta`, whose `openalex_mapping` key records the mapping
version the values were derived with; ingest replays the cache when it differs from
`OPENALEX_MAPPING`, and `lysilogy refresh` replays on demand.

## Search

`migrations/0009_work_search.sql` adds `work_search`, an FTS5 index keyed by work ID over
the title, the authors' names and the venue's name (the view `work_search_text`), with
case and diacritics folded and prefix indexes for two and three characters. Triggers
rewrite a work's row when the work is inserted, deleted or changes title or venue, and
when a person or venue is renamed; `Store::set_authors`, the only writer of `authorship`,
rewrites the row once after replacing the authors. `Search` turns each
whitespace-separated term into a quoted prefix, so input is never read as FTS5 syntax.
History search and the paths of files without a work still use `LIKE`.

Model runs are recorded in `model_run` (provider, model, task, prompt version, tokens,
cost, status); that table is also the spend ledger.

`migrations/0005_model_fields.sql` shapes the ledger and sections for model fields
(`src/store/run.rs`, `src/fields/`):

- A run is recorded before its call (`running`, with `estimate_usd`, a cost the call
  cannot exceed) and after it (`succeeded` or `failed`, with tokens split into fresh
  input, output, cache reads and cache writes, the cost, the JSON the model returned,
  and how many headings or quotes were kept and dropped). `failure` says why a run failed:
  `request`, `refusal`, `truncated` or `schema`. Spend is the sum of costs, counting a
  run with no known cost at its estimate.
- Sections are keyed by the run that wrote them, so several models' outlines of one copy
  stand side by side. A logical unit has a title, a two-sentence summary, the question it
  answers and a page span; an outline entry has a number, title, level and page, and its
  parent is the unit that holds it. An outline entry's `start_passage_id` is its printed
  heading, matched in the page text; a unit's is its first kept heading.
- Model fields of a work have no column; every proposal is an assertion with source
  `model`, the run, and for a quoted value the passage of the quote: `thesis`,
  `paper_type` (survey, method, empirical, theory, dataset, position, replication,
  resource), `headline_result`, `judgment` (a JSON object: `depth` read, skim or
  glance, and `reason`) and `glossary_term` (a JSON object: `term` and `definition`). A
  judgment from a model is a model judgment; the reader's own has source `user`.

`migrations/0006_batches.sql` adds `model_run.batch_id`: a run sent through Anthropic's
Message Batches API records its batch once the API accepts it. `lysilogy fields backfill`
collects every batch that still has running runs before sending more, so a batch outlives
the process that sent it. A request that errored, expired or was canceled in a batch fails
with cost 0, as the API bills it nothing.

## User layer

`highlight` (on a passage), `note` (a work's Markdown file in `Notes/`), `reading_state`
(unread, reading, read), `list` with `list_node` (a work, topic or claim) and `list_edge`
(prerequisite, covers, subtopic), and `event` (reader history). A read, skim or glance
judgment is an assertion on the work.

`migrations/0003_reader.sql` shapes these for the HTTP API (`src/store/reader.rs`,
`src/store/list.rs`):

- A highlight has a kind (`thesis`, `definition`, `evidence`, `qualification`, `note`)
  and covers words `start_word` through `end_word` of one page. Its passage takes its
  text from the page and one rectangle per line from the word boxes. Deleting the last
  highlight on a passage deletes the passage unless a citation, section or assertion
  anchors to it.
- A note's file is named after the copy's library path with `.md` (`NotePath`). The first
  save or open for a work records the file in `note`, so the note stays with the work
  when its PDF moves or a second copy arrives. A copy with no work uses the named file. A
  name another work already holds gets the copy's ID (`Paper (copy 12).md`), so two works
  never share a note.
- An event carries the browser's session ID and sequence number, unique together, so a
  batch sent twice is recorded once; its kind is a closed vocabulary (`EventKind`). The
  newest event with a page is the reading position in that copy.
- A list has `updated_at` and `archived_at`; a node has a note and `added_at`; a work
  appears in a list once. Edges of one kind must not form a cycle. Times are UTC RFC 3339
  with milliseconds (`Timestamp`), so stored text sorts in time order.

`migrations/0004_curation.sql` adds `tag` (a name unique ignoring case, a `#rrggbb`
colour) with `work_tag`, and `work_mark` (pinned, downplayed or hidden, with a note) for
graph views (`src/store/curation.rs`).

## Not yet in the graph

Claim, Object (figure, table, equation), Institution, model-extracted Concept, and
derived lineages and debate clusters. Each arrives as a new migration when a phase
needs it.
