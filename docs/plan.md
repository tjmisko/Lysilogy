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
