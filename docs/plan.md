# Rebuild plan

Status: 2026-12-15. This repository replaces the first version (now archived as
`lysilogy-legacy`). The frontend carries over; the backend is rewritten around a graph.

## Why rebuild

The first backend had 125k lines of Rust (67k production, 58k tests). Over 135 library
papers it finished one model analysis, which took 11 minutes. Its analysis pipeline was
written and tested against stub models. Data lived in per-paper JSON files and an
(empty) Postgres database, so no graph covered the whole library. About 20k production
lines managed and repaired output from a cheap model, and about 10k rebuilt by hand what
OpenAlex already returns (reference lists, matching, provenance).

## What the product is

An atlas of a literature. The unit is the paper. A reader can judge a paper at a glance
or read it in depth, and sees its position in the field first. The graph is the spine:
works, people, venues and citations over time. Model output attaches to nodes and edges
as fields with provenance.

## Decisions (2026-12-15)

- One SQLite store. Postgres is dropped "for now".
- Ingest pulls OpenAlex metadata with no model calls, so the whole library is a graph
  before any model runs.
- Models: capable models over HTTP APIs only. Opus 5.5 is the default through the
  Anthropic API. Sonnet 5.5 (Anthropic) and DeepSeek v4.1 Flash 1217 (OpenRouter) are
  compared against it in P3, field by field. Roughly $0.20–0.40 per paper on Opus 5.5 is
  acceptable.
- Kept from the frontend: nearly all of it, including Vim notes. Dropped: experiments,
  review, grading, and the provenance Sources dialog.
- All four reader views must work when the frontend switches to the new backend.
  Overview is the key feature, Text is essential, Abstract is easy, and Glossary matters least.
- Size budget: 12k lines of production Rust.

## Ontology, v1 (accepted 2026-12-15)

Nodes:
- **Work**: the paper as an idea, across versions and files.
- **Copy**: a file in the library (content hash, format, preprint or published). It belongs to one Work.
- **Person**: an author, with name variants and an OpenAlex or ORCID ID.
- **Venue**: a journal, conference or preprint server, with its publisher.
- **Topic**: OpenAlex topics, stored because they come free with ingest.
- **Section**: the paper's printed outline and its logical units. Overview is built on these.
- **Passage**: a located span in a Copy (page, word range, rectangles). Quotes,
  highlights, section boundaries and citation mentions all anchor to passages.

Edges (each dated, so time is a filter, not a separate model):
- Work –authored_by→ Person (position)
- Work –published_in→ Venue (year)
- Work –cites→ Work, with mention passages, a role label and engagement
- Work –about→ Topic (score)
- Copy –version_of→ Work

User layer: Highlight, Note, List (an ordered subgraph with reading status), reading
Event, Judgment (read, skim or glance, with a reason).

Provenance: every value from a source or model records its origin (OpenAlex, Crossref,
the paper, a model, the user), the model and prompt version, the supporting passage,
and a status (proposed, accepted, rejected). When sources disagree, precedence is:
user, publisher, OpenAlex, paper, model.

Later: Claim, Object (figure, table, equation), Institution, model-extracted Concept,
and derived lineages and debate clusters.

## Phases

Each phase ends with something visible.

**P0: repositories.** Done 2026-12-15: legacy renamed and archived, this repo created,
`web/` copied unchanged.

**P1: ontology and store.** `docs/ontology.md`, the SQLite schema with migrations,
and a query layer.
Done when a test inserts works, people, venues, citations and assertions and runs three
graph queries: a citation neighbourhood, an author's works and co-authors, and a venue
over time.

**P2: ingest with no model calls.** Scan the library, hash each file, extract text and
word positions with Poppler, identify the paper (DOI or arXiv ID from early pages, then an
OpenAlex title search), and pull authors, venue, topics, references and citing works.
Done when all 135 papers are ingested, the time and identification rate are measured,
and the citation graph can be queried. Check whether Semantic Scholar's citation contexts
and intents can supply edge evidence.

**P3: model fields.** A Claude client: the PDF as a document block, cached as a prompt
prefix, structured outputs, streaming, and the Batch API for backfills. Fields, in order:
outline and logical units with passage anchors (for Overview), glance fields (thesis,
type, headline result, read/skim judgment), glossary, then edge labels for edges in view.
One provider interface with two implementations: the Anthropic Messages API and
OpenRouter's chat completions. The PDF document block and prompt caching are Anthropic
features, so OpenRouter models get page-marked text instead; the comparison reports that
difference rather than hiding it. Compare Opus 5.5, Sonnet 5.5 and DeepSeek v4.1 Flash
1217 on the same papers and fields for quality, cost and time.
Done when Overview fields and glance fields exist for all library papers, with cost and
time per paper measured, the three models compared, and a sample graded.

**P4: switch the frontend.** The API follows the ontology; `web/src/lib/api.ts` and
`types.ts` change to match it. Delete panels for dropped features.
Done when Abstract, Overview, Glossary and Text, highlights, notes and the graph overlay
all run on real data.

**P5: graph views and lists.** Zoom levels for papers, people, and venues over time.
Reading lists move onto the new store.
Done when you can move between the three views from any node.

Out of v1: claims, objects, institutions, open-access fetching, prominence scores, the
reading-list planner, OCR.

## Ported from legacy

Copied and trimmed, never imported:
- Poppler extraction and word positions (`src/source_index`, `src/layout`), trimmed to
  what highlights and passages need
- PDF import safety (`src/remote.rs`)
- person-name and title matching (`crates/lysilogy-core`)
- the OpenAlex and Crossref clients (`crates/lysilogy-ingest`)
- the verbatim-quote check (`src/paper_artifacts/admission.rs`)
- highlights, notes and history storage logic, rewritten onto SQLite

## Open questions

1. Test targets: the identification rate P2 must reach, how a glance field is graded, and
   which graph queries must work.

## P2 results (2026-12-15)

`lysilogy ingest` and `lysilogy stats` run on the full library. The library held 143
files: 142 PDFs (133 at the top level, 9 in `Fetched/`) and one EPUB, recorded but not
extracted.

- **Time:** 69.6 s wall for a cold run with an empty cache (scan and hash 3.1 s, extract
  6.3 s, identify and fetch 60.1 s; 521 OpenAlex requests, no retries, 132 MB peak
  memory). Rebuilding the database from the response cache takes 24 s; a rerun with
  nothing new takes under 0.1 s.
- **Extraction:** 141 of 142 PDFs, 4,591 pages, 2.34M words with boxes. Borges, *The
  Library of Babel* fails (`pdfinfo`: document stream is empty).
- **Identification:** 127 of 141 extracted PDFs (90%): 76 by arXiv ID (the margin stamp
  first), 29 by DOI, 22 by title. 126 library works (both AssemblyHands copies are one
  work).
- **Unidentified (14):** Anthropic Economic Index; Claude Mythos Preview System Card;
  Brown and Misko, National Policies; Christiano et al., Eliciting Latent Knowledge;
  Granger and Newbold, Spurious Regressions (title split around the author lines in an
  old scan); Hutchins, Cognition in the Wild (no text layer on page 1); Kaczynski,
  Industrial Society; Krakovna et al., Specification Gaming (a blog post); Li and Wang,
  Salvation Religions; Maia, Monads and Haskell; McDermott and Austin, American
  Epicleti; Putnam, The Meaning of 'Meaning' (no text layer); UN Environment Programme,
  Think Eat Save; Yale, Environmental Performance Index. Most are reports, posts or
  scans OpenAlex lacks or that carry no text; none has a candidate that passed.
- **Graph:** 16,471 works, 56,486 people (33,977 with ORCID), 3,078 venues, 162 topics,
  21,671 citation edges (6,837 from library works' references, 15,043 to library works
  from citing works, 209 between library works). 62 library works have more than 200
  citing works in OpenAlex; only their 200 most cited were fetched.
- **Accuracy:** a spot check of 20 identified papers, OpenAlex title and first author
  against page 1, found 0 wrong matches. Before tuning, one match was wrong (an NBER
  paper matched to a record titled "NBER Working Paper Series"); series banners are now
  skipped as title candidates. Tuning also joined small-capital word pieces (`V ISION`),
  read OpenAlex's "authors unknown" as no authors, and accepted arXiv-stamped copies whose
  title changed between versions.
- **OpenAlex budget:** without an API key, OpenAlex now gives each IP $0.10 a day (1,000
  credits); the `mailto` parameter no longer raises it. A singleton or autocomplete
  request is free, a filtered list costs 1 credit, a search 10. Ingest therefore matches
  titles through autocomplete, and a cold run costs about 330 credits. A free API key
  ($1 a day) would remove the constraint.
- **Semantic Scholar:** its `references` and `citations` endpoints return, per edge, the
  citing sentences (`contexts`), `intents` (background, methodology, result) and
  `isInfluential`. The contexts could anchor mention passages by searching them in page
  text, and the intents could seed the role label. Not yet ingested.

## HTTP API (2026-12-15)

`lysilogy serve` (axum on Tokio) serves the routes in `docs/api.md`, designed around the
ontology rather than the legacy JSON, so `web/src/lib/api.ts` and `types.ts` change in
P4. Writes go through one SQLite connection and reads through four read-only ones under
WAL, each on Tokio's blocking pool. Migration 0003 rebuilds `highlight` and `event` with
CHECK constraints and adds list and event columns.

Not served, as decided: experiments, review, grading, the provenance Sources dialog,
open-access fetching, prominence and relevance scoring, the reading-list generator and
model analysis. Also not ported: the reader tools panel (supercuts, saved references),
PDF import and upload, rescanning the library from the server, library directories, and
the "barely read papers" history view. Migration 0004 adds tags and work marks.

Against the real store (142 library entries, 16,471 works): the full library list takes
4 ms warm (64 ms cold), a work detail under 1 ms, 20 pages of words 2.5 ms (350 kB), a
2-hop neighbourhood capped at 300 works 8 ms, a 3-hop one capped at 2,000 works 57 ms.
200 work-detail requests from 16 clients ran at about 1,000 requests a second. pdf.js
range requests return 206 with the asked bytes.


## P4 results (2026-12-15)

The frontend runs on the routes in `docs/api.md`. The reader opens a copy (`#copy=N`); its
work, highlights, note and extracted pages load from the new store.

- **Home** lists all 142 library entries; unidentified files show as such.
- **Abstract** shows the OpenAlex record (authors, venue, identifiers, topics, abstract) and
  paged references and cited-by, opening any that are in the library. Glance fields say
  they are not generated yet; an unidentified file says it has no record.
- **Overview** is the page grid with highlights and sentence marking (`v`, space), under a
  notice that logical units are not generated yet. **Glossary** shows an empty state.
- **Text** keeps the PDF reader and its Vim search, cursor and visual modes. Their index is
  built in the browser from `/pages`, so token `n` of a page is word `first_word + n`; `m` in
  visual mode, or the selection menu, creates a highlight or removes the ones it overlaps.
  `m` outside visual mode switches to the extracted plain text.
- **Graph** (`L`) draws `/neighbourhood` on a year axis, one column per year: references
  left of the paper, citing works right, size by citations, library works outlined. `a r c`
  filter, `1 2` set hops, `.` recentres and `u` goes back, Enter opens a library work.
- **History** (`g r`) pages with `before` and `before_event`; reopening goes to the newest
  page reached.

Deleted, with their tests: experiments, review, grading, the provenance Sources dialog,
open-access fetching, prominence and relevance curation, the list generator, model
analysis and its queue, PDF import and upload, reader tools, section focus and cropping
(it will return with logical units), and the reading-list UI, which P5 rebuilds on the
list routes. The legacy browser smoke scripts mocked the old routes and were removed.
`web/src` went from about 27,000 lines to 9,200; `npm test` runs 201 unit tests.

Checked in Chromium against `lysilogy serve` on a copy of the store: two papers through
all five views, a highlight created in Text and removed from Overview, the notes panel,
the graph at one and two hops, an unidentified file and the history page.

Review fixes: an event naming only a copy is stored under the copy's work, so history
titles and title search cover visits opened from a link; the browser counts words with
Unicode White_Space as the server does; the graph leaves out works marked hidden, fades
downplayed ones and labels pinned ones first; DOI links are escaped; the key map lists
only the keys that remain.
