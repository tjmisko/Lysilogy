# Rebuild plan

Status: 2026-12-15. This repository replaces the first version (now archived as
`lysilogy-legacy`). The frontend carries over; the backend is rewritten around a graph.

## Status (2026-12-15)

| Phase | State |
|---|---|
| P0 repositories | Done |
| P1 ontology and store | Done |
| P2 ingest with no model calls | Done: 127 of 141 extracted PDFs identified, 16,471 works, 21,671 citations |
| P3 model fields | Done except grading the comparison sample and confirming the default models; model highlights, edge labels, section cropping and streaming not built |
| P4 switch the frontend | Done, including the model fields since P3 part 2 |
| P5 graph views and lists | Done; a graph view without an open paper is not built |

Checked end to end twice, the second time after P5 (below). Production Rust is about 9,820 lines
of the 12,000 budget (non-blank, non-comment lines in `src/` before the first
`#[cfg(test)]`).

Model spend, all on 2026-12-15: $24.66 in the real store's ledger (459 runs, 30 of them
failed at $3.42; the P3 part 1 report gives $9.91 and part 2 $14.58), and $0.06 in the
second end-to-end check's scratch store. With the default models a paper costs about
$0.11 at batch prices; a 4-page paper asked for from the app (direct calls) cost $0.06.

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
  Anthropic API. Sonnet 5.5 (Anthropic) and DeepSeek v4.1 Flash 1214 (OpenRouter; the user's "1217" was a typo, confirmed 2026-12-15) are
  compared against it in P3, field by field. Roughly $0.20–0.40 per paper on Opus 5.5 is
  acceptable.
- Kept from the frontend: nearly all of it, including Vim notes. Dropped: experiments,
  review, grading, and the provenance Sources dialog.
- All four reader views must work when the frontend switches to the new backend.
  Overview is the key feature, Text is essential, Abstract is easy, and Glossary matters least.
- Size heuristic: about 12k lines of production Rust, to cut the first version by 80-90%; not strict (2026-12-15).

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

**P1: ontology and store.** Done 2026-12-15. `docs/ontology.md`, the SQLite schema
with migrations, and a query layer.
Done when a test inserts works, people, venues, citations and assertions and runs three
graph queries: a citation neighbourhood, an author's works and co-authors, and a venue
over time.

**P2: ingest with no model calls.** Done 2026-12-15 (results below). Scan the library,
hash each file, extract text and word positions with Poppler, identify the paper (DOI or
arXiv ID from early pages, then an OpenAlex title search), and pull authors, venue,
topics, references and citing works.
Done when all 135 papers are ingested, the time and identification rate are measured,
and the citation graph can be queried. Check whether Semantic Scholar's citation contexts
and intents can supply edge evidence.

**P3: model fields.** Done 2026-12-15 except grading (results below): the providers, the ledger,
the structure, glance and glossary tasks, and the three-model comparison. The Anthropic and
OpenRouter keys are read from the files the config file names. A Claude client: the PDF as a document block, cached as a prompt
prefix, structured outputs, streaming, and the Batch API for backfills. Fields, in order:
outline and logical units with passage anchors (for Overview), glance fields (thesis,
type, headline result, read/skim judgment), glossary, then edge labels for edges in view.
One provider interface with two implementations: the Anthropic Messages API and
OpenRouter's chat completions. The PDF document block and prompt caching are Anthropic
features, so OpenRouter models get page-marked text instead; the comparison reports that
difference rather than hiding it. Compare Opus 5.5, Sonnet 5.5 and DeepSeek v4.1 Flash
1214 on the same papers and fields for quality, cost and time.
Done when Overview fields and glance fields exist for all library papers, with cost and
time per paper measured, the three models compared, and a sample graded.

**P4: switch the frontend.** Done 2026-12-15; the model fields joined in P3 part 2
(results below). The API follows the ontology; `web/src/lib/api.ts` and
`types.ts` change to match it. Delete panels for dropped features.
Done when Abstract, Overview, Glossary and Text, highlights, notes and the graph overlay
all run on real data.

**P5: graph views and lists.** Done 2026-12-15 (results below). Zoom levels for papers,
people, and venues over time. Reading lists move onto the new store.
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

## End-to-end check (2026-12-15)

Done by following only the README from a fresh clone, with a new data directory
(seeded with the OpenAlex response cache, so no credits were spent).

- **Build:** `cargo build --release` 74 s from nothing; `npm ci && npm run build` in `web/`.
  The README now says where the library, data and notes live, that no model key is needed
  yet, the OpenAlex credit cost, the URL to open, and how to run checks and `npm run dev`.
- **Ingest:** 31 s wall, 200 MB peak memory, 0 OpenAlex requests (522 cached responses).
  The same counts as the real store: 141 of 142 PDFs extracted, 127 identified (76 arXiv,
  29 DOI, 22 title), 16,471 works, 21,671 citation edges. A rerun found 0 new, 0 moved,
  0 extracted and took 0.1 s; it retried the 14 unidentified files from 43 cached
  responses.
- **API:** every route in `docs/api.md` was called with curl, with good and bad input:
  unknown IDs give 404 with the right code, malformed IDs, queries and bodies 400, refused
  writes 422, conflicts 409. Ranges: one range 206, a suffix range 206, past the end 416
  with `bytes */N`, an `If-Range` mismatch or a malformed or multi-part range the whole file.
  Notes refused a symlinked note file and a symlinked notes subdirectory (422) and left the
  target untouched; `..` in an ID is a 400 and in a raw path a 404. Two error messages
  were fixed: "is not a event kind" and an edge cycle printed as Rust debug output.
- **UI (Playwright, Chromium):** home (142 entries), Abstract, Overview, Glossary and Text
  for two papers; a highlight made in Text with Visual mode and removed from Overview; a
  note typed in Vim and saved with Ctrl S, checked through the API; the key map; the graph
  at one and two hops with a pinned and a hidden work; opening a library work from the
  graph; plain text; an unidentified file; the history page. No console errors and no
  failed requests. Screenshots are in `~/.cache/lysilogy-rebuild/screens/e2e/`.

## Configuration and carried-over fixes (2026-12-15)

- Settings come from `~/.config/lysilogy/config.toml` (`src/config.rs`, example in
  `config.example.toml`); flags override it. No environment variable is read for settings
  (`XDG_CONFIG_HOME` and `HOME` only locate the file and expand `~`). Key files are read
  only when needed, into a type whose `Debug` and `Display` hide the key. The OpenAlex
  API key, when configured, is sent with each request.
- Work kind: OpenAlex types the vocabulary lacked (`conference-paper`, `book-review`,
  `software`, ...) were dropped, leaving 5,592 of 16,471 works with no kind. Fixed by the
  OpenAlex refresh below.
- The citation neighbourhood walks breadth first and the store caps it at 3 hops and
  2,000 works whatever the caller asks.

## P3 part 1 results (2026-12-15)

`lysilogy fields run` and `lysilogy fields compare` (`src/fields/`, `src/store/run.rs`,
migration 0005, prompts in `prompts/`). Details and the side-by-side sample are in
`docs/experiment-reports/2026-12-15-model-comparison.md`.

- **Providers:** Anthropic Messages (Opus 5.5, Sonnet 5.5: adaptive thinking, effort
  medium, structured outputs, server-side fallbacks, the PDF as a cached document block,
  page-marked text above 300 pages or 30 MB) and OpenRouter chat completions
  (`deepseek/deepseek-v4.1-flash-1214`; OpenRouter lists no 1217 build). Every call is in
  `model_run` before and after it runs; a call is refused when spend plus its worst case
  would pass `budget.max_usd`.
- **One reply schema for all tasks**, so later tasks on a paper read it from the cache:
  a schema per task made every task write the paper again. Opus often answers this
  shared schema with empty fields (4 of 13 calls, and one 32,000-token runaway); a
  one-task schema fixed glossary on 3 of 3 papers.
- **Measured on 8 papers** (structure and glance) and 3 (glossary): headings admitted
  98–99% for all three models; Opus $0.47 a structure call, Sonnet $0.20, DeepSeek
  $0.003; Opus failed 3 of 10 glance calls, Sonnet none. A PDF page is about 3,000 input
  tokens against 800 as text, so Opus with the PDF costs $0.20–0.40 a paper only up to
  about 20 pages.
- **Defaults** from the measurements: structure `deepseek`, glance `sonnet`, glossary
  `sonnet`. They replace "Opus 5.5 is the default" until the sample is graded.
- Stage spend: $9.91.

## P3 part 2 results (2026-12-15)

`lysilogy fields backfill` (`src/fields/batch.rs`, migration 0006), the fields route
(`src/api/fields.rs`, `Store::copy_fields`) and the frontend views. Measured on the real
store; ledger rows 114 to 459.

- **Coverage:** of 127 identified, extracted copies, 126 have logical units and an outline
  (DeepSeek), 126 have glance fields and 127 a glossary (Sonnet). Copy 66 (Harrison 2018, a
  journal reprint) fails structure twice and glance once: the model gives roman numerals
  with empty titles and printed page numbers (96) past the PDF's 33 pages, so admission
  refuses both. The 14 unidentified files have no fields.
- **Batches:** Sonnet glance and glossary went through the Message Batches API: 243
  requests in 7 batches (each under 200 MB of PDFs), all ended within 3 minutes of
  sending; the whole backfill took 179 s wall. Batches refuse server-side fallbacks, so a
  batched refusal fails without one; none occurred. Cache reads were 44% of glance input
  and 50% of glossary input, since a paper's two requests often shared the cache in a batch.
  DeepSeek structure ran directly, 6 at a time: 82 calls in 714 s.
- **Cost:** this stage spent $14.58 (lifetime $24.66 of the $75 budget). With the default
  models a paper costs about $0.11: structure $0.005, glance $0.053, glossary $0.052 at
  batch prices. Failed runs cost $1.42, mostly glossaries.
- **Admission:** structure kept 2,401 of 2,475 headings (97.0%); glance kept the headline
  quote in 104 of 117 runs (88.9%), and a run whose quote is not verbatim shows no headline;
  glossary kept 1,764 of 1,851 first-use quotes (95.3%).
- **Glossary cap:** Sonnet returned exactly 16 terms in 18 of 145 glossary calls, even when
  told a sixteenth discards the reply. The prompt now asks for 12 or fewer; the 16 reruns all
  kept within the 15-term cap.
- **Frontend:** checked with Playwright against `lysilogy serve` on 127.0.0.1:7320 for RT-2
  (copy 21), The Procedure Fetish (8) and Globalization and gender equality (63), and the
  unidentified Brown and Misko (23): Abstract glance card with its quote opening the page,
  Overview units on the grid and the unit index, the outline toggle, section focus from a
  heading and a unit card with `]` and Esc, the reader stopping at a unit's last page, and the
  Glossary with first-use links. No console errors. Screenshots are in
  `~/.cache/lysilogy-rebuild/screens/p3/`.

## P5 results (2026-12-15)

Graph views over time, tags and marks in the overlay, and the reading lists, on the routes in
`docs/api.md`. Checked with Playwright against `lysilogy serve` on 127.0.0.1:7320 with a copy of
the store (`~/.cache/lysilogy-rebuild/p5-data`); screenshots are in
`~/.cache/lysilogy-rebuild/screens/p5/`.

- **Person and venue reads:** `/api/people/{id}` now gives works and library works per year,
  the person's works (library works, then the most cited, at most 500), co-authors (at most
  100, with the total and the `since` window) and venues with first and last years (at most
  50). `/api/venues/{id}` adds library works (at most 200) and the 50 authors with the most
  works there. On the real store the busiest person (Sergey Levine, 158 works) reads in 13 ms
  (80 kB); arXiv (2,975 works) in 37 ms, 59 ms with 500 works in the window.
- **Graph overlay:** from any work, `p`/`P` open its first or last author and `v` its
  venue (names in the panel are links too). A person view draws works per year, the works on
  the year axis, and lists of co-authors (`s` narrows them to the last ten, five or two years)
  and venues; a venue view draws its newest 500 works, the library's works there and its
  frequent authors. `[`/`]` switch lists, Enter opens a library work or moves to a person or
  venue, `.` centres the citation graph on a work, and `u` walks the trail shown in the header.
  Tab still cycles the reader views, so it was not taken for the lists.
- **Tags and marks:** `m` cycles a work's mark and `t` opens a tag picker that ticks tags or
  creates one with an unused colour; a tagged work carries a dot in its tag's colour and `H`
  shows hidden works. Changes apply at once in every view of the overlay.
- **Reading lists:** restored from commit e4e1499 onto the list routes: the index (`g l`,
  `:lists`), five views (Sequence, Topics, Timeline, Graph, Next up), the old keyboard map,
  add by name from graph search, add from references or citing works, `Y` and `M` from the
  reader and the graph, and the `:list`, `:list-new`, `:delete-list` (exact name only) and `:order` commands.
  Dropped with their features: generation, claim verification, review of proposed items,
  acquisition, seeds and context links. Undo after `x` keeps the node and its edges in the
  browser and puts them back. The Timeline shows one column per year with the gap noted.
- **Tests:** 4 new store and API tests and 2 widened (caps, totals, ordering, bad queries); 15 for the
  overlay's focus, marks, tags, panes and year bars; 132 restored list tests. `npm test` runs
  359; the key-map audit now covers the person, venue and list pages.

## Second end-to-end check (2026-12-15)

Done after P5 by someone who built none of it: the README from a fresh clone, a config
file of its own and a new data directory seeded with the OpenAlex response cache; then
every route and the UI against the real store on 127.0.0.1:7320. Screenshots are in
`~/.cache/lysilogy-rebuild/screens/e2e2/`.

- **Fresh clone:** `cargo build --release` 71 s (970 MB peak), `npm ci && npm run build`
  10 s. Ingest 36 s wall, 215 MB peak, 0 OpenAlex requests (522 cached), the same counts as
  the real store; a rerun took 0.03 s. One identification looked wrong and is not: the
  file named "Finding Generalizable Evidence..." holds the ELMo paper.
- **Model fields from the app:** a paper with none (Dijkstra's 4-page GOTO letter) showed
  the empty state with its Request button in Abstract, Overview and Glossary. `F` ran
  structure (DeepSeek, 14 s), glance and glossary (Sonnet, 5 s and 9 s) for $0.063 in
  total; all three views filled in. A second request skipped all three tasks.
- **API:** 183 calls covering every route in `docs/api.md` with good and bad input. All
  answered as documented apart from the points under What remains. Fixed: deleting a list
  edge that does not exist now answers 404 `list_edge_not_found` (it said
  `list_node_not_found` and named a node that exists).
- **UI (Playwright, Chromium):** home and its filter; Abstract, Overview, Glossary and Text
  on RT-2, The Procedure Fetish and (Global) Optimization, with the headline quote, section
  focus from the outline and from a unit card, `]` to the next unit, and glossary first-use
  links opening the right page; a highlight made in Text with Visual mode, shown in Overview
  and removed; plain text; a note line typed in Vim and saved with Ctrl S (then restored);
  the graph at one and two hops and with references or citing works only, a person, a
  co-author, a venue, a mark and a tag from the venue view, recentring and walking back; and
  a reading list built with add by name, status, note, reorder, a prerequisite edge, remove
  and undo, all five views, `:order year`, `Y` from the reader, and `:delete-list` refusing a
  prefix. No console errors apart from the expected 409 when `Y` adds a paper already on the
  list.
- **Fixed in the frontend:** scanned PDFs whose images are JBIG2 (the Dijkstra letter)
  drew blank pages, because pdf.js was given no URL for its image decoders, CMaps or
  standard fonts. `vite.config.ts` now serves them under `/pdfjs/` and copies them into the
  build. Units starting on the same page drew their labels on top of each other; they now
  stack.
- **Search latency:** `/api/works?q=` took 30–400 ms, but 4–28 s while other builds held
  the machine at a load average of 24–60. It was a LIKE scan over titles and author names;
  see Work search below.

## OpenAlex refresh (2026-12-15)

OpenAlex values are derived data and the cached responses their source, so a change to how
records map onto the graph now reaches works already in it.

- **Vocabulary:** `WorkKind` is OpenAlex's full work-type list (help.openalex.org/data/work-types:
  25 types, adding `book-review`, `conference-abstract`, `conference-paper`, `data-paper`,
  `software`, `software-paper` and `study-registration`), keeping `grant` and `libguides`,
  which OpenAlex dropped; a later type reads as `other`. `VenueKind` already had all seven
  source types. Migration 0007 rebuilds `work` for the CHECK; migrations now run with foreign
  keys off and a `foreign_key_check` before each commit.
- **Replay:** `ingest::replay` reads every cached response (single works and work lists, not
  autocomplete), keeps each work's newest record, and writes the works the graph holds through
  `write_work`. Writers skip unchanged rows, so a second replay writes none. `lysilogy refresh`
  runs it; `--fetch` first refetches library works' records (not yet run against OpenAlex).
- **Automatic:** migration 0008 adds `meta`; ingest replays when its `openalex_mapping` differs
  from `OPENALEX_MAPPING` (now 2) and records the new one.
- **On the real store** (backed up first to `~/.cache/lysilogy-rebuild/graph-before-0007-2026-12-15.db`):
  works with no kind went from 5,592 to 0. After: article 5,888, conference-paper 5,555,
  preprint 3,237, book-chapter 512, book 435, review 407, dissertation 189, report 138,
  reference-entry 21, editorial 20, book-review 20, conference-abstract 13, other 12,
  peer-review 10, paratext 4, letter 3, software-paper 2, software 2, erratum 2, dataset 1.
  The replay ran inside `ingest` (the stored version was missing): 519 files (67 without
  works), 21,980 records, 16,471 works written, 7 cache-only works left out, 11,200 rows
  written, 4.2 s wall for the whole ingest with 0 OpenAlex requests. A second replay
  (`lysilogy refresh`) wrote 0 rows in 3.1 s.

## Work search (2026-12-15)

`/api/works?q=` and the library's work matches use `work_search`, an FTS5 index over
title, author names and venue name (migration 0009, see `docs/ontology.md`). A term now
matches the start of a word rather than any substring ("ne" finds "neural", not
"ResNet"); the venue is searched too. Ranking: library works, then works whose title
holds every term (most cited first), then the rest by bm25 (authors 4, venue 1), then
citations. On the real store the migration took 0.4 s and
added 6.8 MB (backup in `~/.cache/lysilogy-rebuild/graph-before-0009-2026-12-15.db`); a
cold ingest from the response cache took 26 s against 30 s before, within noise.

Release builds on 127.0.0.1:7320 against the real store, time to the full JSON reply
(cold: the first request for the query after the server started; warm: median of 5):

| Query | works before, cold / warm | works after | after, 8-job cargo build running | library before | library after |
|---|---|---|---|---|---|
| `neural network` | 34 / 29 ms (209 hits) | 2.8 / 2.3 ms (271) | 6.5–8.3 / 4.7 ms | 1.3 ms | 1.6 ms |
| `levine` | 27 / 27 ms (168) | 2.2 / 1.6 ms (168) | 5.8–6.1 / 1.9–3.4 ms | 1.6 ms | 2.1 ms |
| `ne` | 22 / 24 ms (7,034) | 7.8 / 4.7 ms (2,470) | 5.3–11 / 5.1–5.9 ms | 4.7 ms | 4.6–8.6 ms |
| `"attention" (is) all-you* need: NEAR -` | 23 / 23 ms (0) | 0.7 / 0.8 ms (0) | 1.0–2.6 / 0.5–0.8 ms | 4.7 ms | 0.9–2.2 ms |
| `gröbner` | 25 / 25 ms (1) | 2.5 / 0.9 ms (1) | 0.7–2.0 / 0.6 ms | 6.4 ms | 0.6–1.0 ms |

Under the same cargo build the old search took 25–63 ms. One build on this 8-core machine
did not reproduce the 4–28 s seen at a load average of 24–60; those times came from the
per-row author scan, which the index removes. The library was already small (142 entries)
and stays a few milliseconds. History search (131 events) answers in about 1 ms and still
uses `LIKE`.

Title matches are ordered by citations, not bm25: FTS5's bm25 divides by the whole row's
length, so a work with many authors ranked below a shorter row with the same title words
("attention is all you need" put the Vaswani paper third of three). Now it comes first.

## Evals (2026-12-15)

`lysilogy-eval`, a second binary in `eval/`, builds truth for model fields from arXiv
LaTeX sources and scores Sonnet against it (`docs/evals.md`). It is outside `src/` and
outside the size heuristic. Production gained `Document::Pages` and `Request::effort` in
`src/fields/provider.rs`.

First task, figures and tables, on 84 papers with truth (795 objects): Sonnet finds
97% and draws 92% of boxes at IoU 0.8 on clean pages, 81% on scan-like pages, with
every label right, for about $0.10 a paper. Details are in
`docs/experiment-reports/2026-12-15-figure-extraction.md`. Eval spend was $17.02,
recorded in each run's `calls.jsonl`, not in the store's ledger.

Not built: a production `figures` task (store, admission, reader views), truth for
section headings, and a real-scan set.

## What remains

**P3: model fields.** Parts 1 and 2 are done. To do:
- grade the comparison sample in `docs/experiment-reports/2026-12-15-model-comparison.md`
  and confirm or change the default models;
- model highlights (glance and glossary quotes drawn as highlights) and edge labels for
  citations in view;
- cropping a focused unit to its first and last heading (section focus shows whole pages;
  the old crop code is in commit e4e1499, `lib/sectionCrop.ts`);
- streaming (calls are non-streaming with a 20-minute timeout; none has come near it);
- runs left `running` by an interrupted direct call still count at their estimate; nothing
  settles them;
- a request made from the app runs in the server process and is forgotten when the server
  stops (its runs stay in the ledger).

**P5: graph views and lists.** Done. Left: a graph view that opens without a paper (from a
list row or the home page); a person view for authors with no OpenAlex ID (ingest skips
them); and list generation, which stays out of v1.

**Carried over from the stage reviews:**
- Ingest: copies whose files are gone are never pruned (needs a `missing` state); a
  duplicate file is hashed on every run; one paper's write is not one transaction; no
  re-identification when matching rules change; a replay refreshes works but not citation
  edges, and a work only in a list response keeps the summary's missing abstract and
  topics; Semantic Scholar contexts are not ingested; authors with neither an OpenAlex ID
  nor an ORCID are skipped.
- Server: multi-range requests get the whole file; a highlight cannot cross a
  page break; a missing file under `/assets/` gets `index.html` with 200 rather than a 404;
  `/pages` and `/text` of an unextracted copy answer 200 and empty rather than
  `not_extracted`; a highlight whose end comes before its start is refused as
  `passage_outside_page`.
- Frontend: no browser tests in the repository for the reader's Vim modes or the notes
  editor; history loads more only when `j` passes the last row; ID types are not branded;
  the bundle is 1.5 MB with no code splitting; the key map and the Overview still offer the
  model-highlight toggle (`H`) though no model highlights exist; `Y` posts to a list already
  holding the paper and shows the server's 409 as "Already on this list"; requests whose
  reply is a bare 204 show as aborted in Chromium's network log because the body is never
  read.
