# HTTP API

`lysilogy serve` runs it on the config file's `bind` address (default `127.0.0.1:7319`),
with the `library`, `data`, `notes`, `vimrc` and `web` it names (see the README; each has
a flag of the same name). The code is in `src/api/`; the types it returns are in
`src/store/`. Routes follow the ontology: a **work** is the paper as an idea, a **copy**
is one file of it. The reader opens a copy; reading state, lists and graph reads belong
to works.

IDs in paths are the store's row IDs. Times are UTC RFC 3339 with milliseconds. An error
is JSON `{"error": code, "message": text}` with a matching status: 400 for a request that
does not parse (`invalid_path`, `invalid_query`, `invalid_body`), 404 for a missing row
(`work_not_found`, `copy_not_found`, ...) or file (`file_missing`), 409 for a conflict
(`list_exists`, `item_exists`, `edge_cycle` with a `cycle` array, `notes_conflict`), 422
for a request the graph refuses (`passage_outside_page`, `empty_name`, `order_mismatch`,
`constraint_violation`, `not_extracted`), and 503 `fields_unavailable` when model calls
are not configured. Unknown query fields and body fields are refused.

Model fields are served per copy (see "Model fields" below). Edge labels are not served
yet.

## Library and graph

| Route | Returns |
|---|---|
| `GET /api/library?q=&offset=&limit=` | Works with a file in the library, and files with no work, by title. Each term of `q` must begin a word of a work's title, author names or venue, or be part of the path of a file with no work. `{total, offset, items}` |
| `GET /api/works?q=&offset=&limit=` | Any work in the graph whose title, author names or venue have a word beginning with each term of `q`: library works first, then works whose title holds every term, most cited first, then the rest by best match (authors above venue), then most cited. Without `q`, every work, library works first, then most cited |

Search terms are split on whitespace (at most 8); case and diacritics are ignored, and
quotes, `*`, `-`, `:`, parentheses and words like `NEAR` are plain text. A `q` with no
letter or digit is treated as no `q`.
| `GET /api/works/{work}` | Identifiers, title, year, kind, OpenAlex abstract, venue, authors, topics, copies, citation counts, reading state |
| `GET /api/works/{work}/references` | Works it cites, oldest first, paged |
| `GET /api/works/{work}/cited-by` | Works citing it, oldest first, paged |
| `GET /api/works/{work}/neighbourhood?hops=1..3&limit=` | Works within `hops` citations, nearest first, with `[citing, cited]` edges among them; `truncated` when the limit cut it. `limit` defaults to 200 and is capped at 2,000; the store holds both caps |
| `GET /api/people/{person}?since=YEAR` | The person; `timeline` (works and library works per year); `works` oldest first, at most 500 (library works, then the most cited) of `work_total`; `coauthors` by shared works, at most 100 of `coauthor_total`, counting only works from `since` on; `venues` by the person's works there, at most 50, with first and last year |
| `GET /api/venues/{venue}?year=&offset=&limit=` | The venue; `timeline` as for a person; one window of `works` newest first (only `year`'s with `year`); `library_works` newest first, at most 200; `authors` with the most works there, at most 50 |

`limit` defaults to 50 and is capped at 500.

## Reader

| Route | Does |
|---|---|
| `GET /api/copies/{copy}` | The file: path, format, pages, identification, its work's card |
| `GET /api/copies/{copy}/file` | The bytes. Honors one `Range` (206, or 416 with `Content-Range: bytes */N`) and `If-Range`; the `ETag` is the content hash |
| `GET /api/copies/{copy}/pages?first=&last=` | Up to 100 pages: `text`, `first_word` and one `[x_min, y_min, x_max, y_max]` box per word. Word `n` of `text` is copy word `first_word + n` |
| `GET /api/copies/{copy}/text` | The whole text with a `[page N]` line before each page |
| `GET`, `POST /api/copies/{copy}/highlights` | List, or create from `{start_word, end_word, kind?, note?}` (copy-wide word indices on one page) |
| `DELETE /api/highlights/{highlight}` | 204 |
| `GET`, `PUT /api/copies/{copy}/note` | The Markdown note `{filename, text, revision}`; a save sends `{text, revision}` and conflicts if the file changed |
| `POST /api/copies/{copy}/note/open` | Creates the note from the template with `{created_at}` (the reader's local time) unless it exists |
| `GET /api/notes/vimrc` | `{path, text, exists}` of the configured Vimrc, uncached |
| `GET /api/copies/{copy}/position` | The newest page reached, or `null` |
| `PUT /api/works/{work}/reading-state` | `{status: unread \| reading \| read}` |

## Model fields

| Route | Does |
|---|---|
| `GET /api/copies/{copy}/fields` | The copy's model fields and runs (below) |
| `POST /api/copies/{copy}/fields` | Queues the configured tasks for the copy in the server process: 202 `{state: "running"}`. A task that already succeeded with its model and prompt is skipped; a copy with no work gets structure only. 503 `fields_unavailable` when no provider key file or budget is configured, or a configured model's key file could not be read, 422 `not_extracted` for a copy with no pages. Asking again while a request runs returns the same 202 |

`GET` returns `{copy, work, tasks, sections, glance, glossary, request}`:

- `tasks`: for `structure`, `glance` and `glossary` in that order, `{task, latest, shown}`.
  `latest` is the newest run of any status (`id`, `model`, `status` running, succeeded or
  failed, `failure` request, refusal, truncated or schema, `error`, `started_at`,
  `finished_at`, `usage`, `cost`, `admitted`, `dropped`, `batch`), or `null`. `shown` is the
  run whose fields are served.
- The run shown for a task is the newest successful run of the model the config names for
  it, else the newest successful run of any model. `sections`, `glance` and `glossary` are
  each `{run, model, items}` from that run, or `null` when no run succeeded.
- `sections.items`: logical units first, then outline entries, each in order:
  `{id, kind: unit | outline, ordinal, parent, level, number, title, summary, question,
  page_start, page_end, anchor}`. An outline entry's `parent` is the unit holding it; its
  `anchor` is its printed heading, and a unit's anchor is its first kept heading.
- `glance.items` and `glossary.items`: `{assertion, field, value, anchor}` with `field`
  `thesis`, `paper_type`, `headline_result`, `judgment` (`value` `{depth, reason}`) or
  `glossary_term` (`value` `{term, definition}`). A headline result and a glossary term are
  kept only when their quote was found on the page; the quote is the `anchor`. Rejected
  assertions are left out.
- An `anchor` is `{page, start_word, end_word, text}`, copy-wide word indices as in `/pages`.
- `request`: the last request made through `POST` since the server started,
  `{state: running | done}` or `{state: failed, error}` (for example over budget, or a key
  file the server cannot read), or `null`.

A copy's note is the one recorded for its work, else the file's path with `.md`; if
another work already holds that name, the copy's ID is added (`Paper (copy 12).md`).
The first save or open records the note for the work, so every copy of the work shares
it and it stays put when the file moves. Notes are files under `notes`, opened without
following symlinks. Library files are
served only if they resolve inside `library`.

## History

| Route | Does |
|---|---|
| `POST /api/history/events` | `{events: [{at, session, client_seq, kind, work?, copy?, list?, page?, dwell_ms?, payload?}]}`, at most 500; JSON whatever the content type, for `sendBeacon`. A `work`, `copy` or `list` that no longer exists is recorded as `null`; an event with a `copy` and no `work` is recorded under the copy's work. Returns `{accepted, duplicates}` |
| `GET /api/history?before=&before_event=&kinds=a,b&q=&limit=` | Events newest first grouped by session; pass `next_before` and `next_before_event` back as `before` and `before_event` to continue |
| `GET /api/works/{work}/history` | First and last seen, opens, dwell time, position |
| `GET /api/history/inspected?limit=` | Works inspected in graph views, most recent first, with counts |

## Tags and marks

| Route | Does |
|---|---|
| `GET`, `POST /api/tags` | Tags with work counts; create from `{name, color: "#rrggbb"}` (names are unique ignoring case) |
| `PATCH`, `DELETE /api/tags/{tag}` | `{name?, color?}` |
| `GET /api/works/{work}/tags`; `PUT`, `DELETE /api/works/{work}/tags/{tag}` | A work's tags; tag or untag it (both idempotent) |
| `GET`, `PUT`, `DELETE /api/works/{work}/mark` | `{mark: pinned \| downplayed \| hidden, note?}`, or `null` without one |

Every work card carries its `mark` and tag IDs, so graph views need no extra requests.

## Lists

| Route | Does |
|---|---|
| `GET /api/lists?work=`, `GET /api/works/{work}/lists` | Lists with node and reading-status counts |
| `POST /api/lists` | `{name, description?}`, 201 with the list |
| `GET`, `PATCH`, `DELETE /api/lists/{list}` | Detail (nodes in order, edges, citations among its works); patch `{name?, description?, archived?}` (`null` clears the description) |
| `POST /api/lists/{list}/nodes` | `{kind: "work", work}` or `{kind: "topic" \| "claim", label}`, each with an optional `note` |
| `PATCH`, `DELETE /api/lists/{list}/nodes/{node}` | `{label?, note?}`; removal closes the gap in the order |
| `POST`, `DELETE /api/lists/{list}/edges` | `{from, to, kind}`; an edge that closes a cycle of its kind is a 409 |
| `PUT /api/lists/{list}/order` | `{nodes: [...]}` naming every node once, or `{strategy: "year" \| "topological"}` |

## Frontend

Any other path serves a file from `web` (`web/dist`), or `index.html` for the app's own
routes. Files under `assets/` are cached for a year; an unknown `/api/` path is a JSON 404.
