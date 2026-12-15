# Lysilogy

A keyboard-first atlas and reader for research literatures: a citation graph of papers,
authors and venues over a local library of PDFs, with a reader that adds a structural
overview to each paper.

The backend is being rebuilt; see [docs/plan.md](docs/plan.md). The first version is
archived at [tjmisko/lysilogy-legacy](https://github.com/tjmisko/lysilogy-legacy).

## Requirements

- Rust 1.98 or newer
- Node.js 22 or newer
- Poppler's `pdftotext` and `pdfinfo`
- An Anthropic API key, for model-generated fields

## Ingest

```sh
export LYSILOGY_CONTACT_EMAIL=you@example.org   # OpenAlex polite pool
cargo run --release -- ingest   # --library local-articles --data .lysilogy
cargo run --release -- stats
```

`ingest` hashes the PDFs and EPUBs under the library, extracts PDF text and word
positions with Poppler, identifies each paper, and pulls its OpenAlex record, references
and most-cited citing works into `.lysilogy/graph.db`. OpenAlex responses are cached in
`.lysilogy/cache/openalex`, so a rerun or a rebuild of the database asks for nothing new.

## Serve

```sh
(cd web && npm ci && npm run build)
cargo run --release -- serve    # --bind 127.0.0.1:7319 --notes Notes --vimrc .vimrc
```

`serve` answers the HTTP API in [docs/api.md](docs/api.md) from `.lysilogy/graph.db` and
serves the built frontend from `web/dist`. Notes are Markdown files in `Notes/`, named
after each PDF.
