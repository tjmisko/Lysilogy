# Graded figure and table objects

The reader can grade the figure/table detector paper by paper, and a script
turns those grades into truth and scores the detector against it. This is the
grading tool from the knowledge-base branch (#137) without its scorecard
framework.

## Objects and their regions

`GET /api/papers/{id}/objects` returns `{ "state", "artifact" }`. The artifact
lists the paper's figures and tables (`schema_version` 1), each with a stable
id (`fig-3`, `tab-2`), its caption anchor in the reading index, and a region.

Regions come from two derivations:

- **Text layout**, computed on demand from the reading index. When the detector
  cannot bound a float it borrows the older caption-geometry region and marks
  it `region_source: "caption_fallback"`.
- **Graphics**, from `mutool trace` on every page with a caption, plus masked
  images and vector diagrams when `/usr/bin/prlimit` exists. This takes seconds
  to tens of seconds per paper, so it never runs inside a request.

The graphics step runs in a background queue (`src/api/objects/jobs.rs`):

- One paper at a time, its children under `nice -n 10`, each page bounded to
  5 s and each paper to 180 s and 64 pages by the graphics module.
- The reader asks for it when a paper opens (`POST .../objects/derive`), and
  that request jumps ahead of background work, the most recent first.
  `:grade`'s next paper is queued in the background so it is usually ready.
- Results are cached in `<data>/papers/<id>/objects.json` per reading-index
  generation, PDF hash and tool hash; nothing reruns until one changes.
- By default only opened papers and the next paper to grade are processed.

### Idle backfill (off by default)

Set `"objects": { "idle_backfill": true }` in `lysilogy.config.json` to derive
graphics for every paper in the library while the server is otherwise idle.
At roughly 2–50 s of low-priority CPU per paper, a 10k-paper library takes
about a day. When on, `lysilogy serve`:

- queues one paper at a time at idle priority, only while no other paper is
  queued or running and no analysis run is active; an opened or grade-queued
  paper always runs first, and a running backfill paper is never killed except
  at shutdown;
- skips papers whose result is current, and papers that already failed this run
  against the same reading index; a failed paper is tried again after a
  restart or when its index changes;
- builds a missing reading index at background priority;
- remembers settled papers by content hash, so later passes (every 30 minutes)
  touch disk only for new or changed PDFs;
- stops when `mutool` is missing, and persists nothing beyond each paper's
  `objects.json`, so a restart resumes where it left off.

`GET /api/objects/backfill` reports `enabled`, `phase` (`disabled`, `waiting`,
`running`, `done`, `unavailable`), the `current` paper, and this pass's
`position`/`total`, `derived`, `current_already` and `failed` counts.

`state.phase` is `idle`, `pending` (with `ahead`), `running`, `ready`, `failed`
or `unavailable` (no `mutool`). `GET .../objects/status` reports it cheaply.

Once a result is ready, `GET /api/papers/{id}/reading-index` serves the
graphics-aware figures under a new etag (`"<index>-g<graphics>"`), so every
reader feature that uses figures picks them up when it revalidates. The open
reader shows `Figure regions: queued / refining…` while it waits and
revalidates its index when the step finishes. Without `mutool` everything keeps
the text-layout regions.

## Grading in the reader

In the full-paper PDF view press `G`, or run `:grade` to open the next paper
that is not complete. `j`/`k` move between objects, `y` accepts a region, `n`
rejects the object, `e` redraws its box, `a` adds a missed object, `x` removes
an addition, `u` clears a verdict, `c` marks the paper complete, `N` saves and
opens the next paper, `?` lists the keys, `Esc` leaves. Grades autosave.

The grading order is the library's own order. A `<data>/grading-queue.json`
(`{"schema_version": 1, "papers": [{"paper_id": "…", "stratum": "…"}]}`)
overrides it; papers it names that are not in the library are skipped.

## Grades file

`<data>/papers/<paper_id>/objects-grades.json`, schema 1:

```json
{
  "schema_version": 1,
  "paper_id": "e51f6f61ec6d4107",
  "index_sha256": "f40e9c89…",
  "objects_generation": "3b1c…",
  "grader": "tjmisko",
  "updated_at": "2026-12-10T20:11:00-08:00",
  "revision": "9a0c…",
  "complete": false,
  "verdicts": {
    "fig-3": { "verdict": "correct", "region": null, "note": "" },
    "tab-1": { "verdict": "region", "region": { "x_min": 60, "y_min": 100, "x_max": 540, "y_max": 300 }, "note": "" },
    "fig-9": { "verdict": "reject", "region": null, "note": "prose reference, not a caption" }
  },
  "additions": [
    { "id": "add-1", "kind": "figure", "printed_label": "4", "page": 3,
      "region": { "x_min": 72, "y_min": 80, "x_max": 300, "y_max": 260 },
      "caption": { "start": 12345, "end": 12480 }, "note": "" }
  ]
}
```

- `index_sha256` is the artifact's `reading_index_generation` without quotes.
  A save against any other index is refused with `409 grades_stale_index`.
- `objects_generation` records which detector output was graded. Object ids
  survive the graphics step and detector changes, so grades stay keyed.
- `revision` is the SHA-256 of the stored bytes. A `PUT` carries the revision
  it loaded (`null` for a new file); a mismatch is `409 grades_conflict` with
  the current document.
- `correct` keeps the detector's region, `region` supplies a corrected box,
  `reject` means there is no such object. `additions` are missed objects; their
  `caption` is a UTF-16 span in the reading-index text.
- Limits: body ≤ 1 MiB; ≤ 2,000 verdicts and additions; notes ≤ 2,000
  characters; labels 1–32 characters; finite regions with `min < max`.

Endpoints: `GET`/`PUT /api/papers/{id}/objects/grades`,
`GET /api/grading/queue?limit=200`, `GET /api/grading/next?after={id}`.

## Scoring

```sh
python3 scripts/grading/graded_objects.py export --data .lysilogy
python3 scripts/grading/graded_objects.py report --data .lysilogy
```

Both talk to a running server (`--server`, default `http://127.0.0.1:7321`).

- `export` writes `objects-truth.json` beside each complete grades file, using
  the objects the server shows now for the same index. A paper whose index
  changed since grading, with an ungraded object, a `correct` verdict without a
  region, or an addition without a caption is skipped with the reason.
- `report` scores the server's current objects against every truth file. A
  prediction matches a truth object of the same kind, page and printed label
  when each caption span covers at least half of the other. It prints every
  missed and false object by page, then micro F1 and the median truth-region
  IoU, with misses counting 0.
