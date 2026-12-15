# Lysilogy

A keyboard-first atlas and reader for research literatures: a citation graph of papers,
authors and venues over a local library of PDFs, with a reader that adds a structural
overview to each paper.

The backend is being rebuilt; see [docs/plan.md](docs/plan.md). The first version is
archived at [tjmisko/lysilogy-legacy](https://github.com/tjmisko/lysilogy-legacy).

## Requirements

- Rust 1.98 or newer
- Node.js 22 or newer, with npm
- Poppler's `pdftotext` and `pdfinfo` on the `PATH`
- Network access to `api.openalex.org` for the first ingest

No model API key is needed yet. Model-generated fields (P3 in the plan) will need
`ANTHROPIC_API_KEY` and `OPENROUTER_API_KEY`.

## Library layout

All paths below are relative to the repository root, and all three directories are
gitignored:

- `local-articles/`: your PDFs (and EPUBs, which are recorded but not extracted). Create it
  and copy the files in; subdirectories are scanned too.
- `.lysilogy/`: the data directory, made by `ingest`. It holds `graph.db` and the OpenAlex
  response cache.
- `Notes/`: one Markdown note per paper, made by `serve` when you first open a note.

Each command takes `--library`, `--data` and (for `serve`) `--notes` to use other paths.

## Ingest

```sh
export LYSILOGY_CONTACT_EMAIL=you@example.org   # OpenAlex polite pool
cargo run --release -- ingest   # --library local-articles --data .lysilogy
cargo run --release -- stats
```

`ingest` hashes the PDFs and EPUBs under the library, extracts PDF text and word
positions with Poppler, identifies each paper, and pulls its OpenAlex record, references
and most-cited citing works into `.lysilogy/graph.db`. It prints what it found and the
time each phase took; progress goes to stderr.

OpenAlex responses are cached in `.lysilogy/cache/openalex`, so a rerun or a rebuild of
the database asks for nothing new. A rerun with no new files takes well under a second;
only new or moved files are processed, and unidentified files are tried again from the
cache. Without an OpenAlex API key each IP gets 1,000 credits a day, and a cold ingest of
about 140 papers uses about 330 of them.

## Serve

```sh
(cd web && npm ci && npm run build)
cargo run --release -- serve    # --bind 127.0.0.1:7319 --notes Notes --vimrc .vimrc
```

Then open <http://127.0.0.1:7319>. `serve` answers the HTTP API in
[docs/api.md](docs/api.md) from `.lysilogy/graph.db` and serves the built frontend from
`web/dist` (without a build it serves the API alone and says so). Notes are Markdown files
in `Notes/`, named after each PDF. `--vimrc` names an optional Vim configuration for the
notes editor. Press `?` in the app for the key map.

## Development

```sh
cargo fmt && cargo clippy --all-targets && cargo test
(cd web && npm run typecheck && npm run lint && npm test && npm run build)
```

For frontend work, `npm run dev` in `web/` serves the app on port 7319 and sends `/api`
to port 7320, so run the backend beside it with
`cargo run --release -- serve --bind 127.0.0.1:7320`.
