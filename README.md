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

Ingest and the reader need no model API key. Model fields (`lysilogy fields`) read the
Anthropic and OpenRouter keys from the files the config names.

## Configuration

Settings come from a TOML file, `~/.config/lysilogy/config.toml` (under
`$XDG_CONFIG_HOME` when that is set), or the file `--config` names. No environment
variable is read for settings. Start from the example:

```sh
mkdir -p ~/.config/lysilogy
cp config.example.toml ~/.config/lysilogy/config.toml
```

| Key | Meaning |
|---|---|
| `library` | Your PDFs (and EPUBs, which are recorded but not extracted); subdirectories are scanned too |
| `data` | The data directory, made by `ingest`: `graph.db` and the OpenAlex response cache |
| `notes` | One Markdown note per paper, made by `serve` when you first open a note |
| `vimrc` | Vim configuration for the notes editor; a missing file is read as empty |
| `web` | The built frontend (`web/dist`); optional |
| `bind` | Where `serve` listens; default `127.0.0.1:7319` |
| `[openalex] contact_email` | Sent with each OpenAlex request; optional |
| `[openalex] api_key_file` | A file holding an OpenAlex API key; optional |
| `[providers.anthropic] api_key_file`, `[providers.openrouter] api_key_file` | Files holding the model API keys |
| `[models]` | The model for each task (`structure`, `glance`, `glossary`): `opus`, `sonnet` or `deepseek` |
| `[budget] max_usd` | The most model calls may cost over the store's lifetime; 0, the default, allows none |

`library`, `data`, `notes` and `vimrc` are required. Paths may start with `~/`; other
relative paths are relative to the config file. Keys stay in their own files: the config
names the files, and a command reads a key only when it needs it. An unknown key or a bad
value stops every command with an error naming the file, line and key.

The flags `--library`, `--data`, `--notes`, `--vimrc`, `--web` and `--bind` override the
file for one run; their paths are relative to the working directory.

## Ingest

```sh
cargo run --release -- ingest
cargo run --release -- stats
```

`ingest` hashes the PDFs and EPUBs under the library, extracts PDF text and word
positions with Poppler, identifies each paper, and pulls its OpenAlex record, references
and most-cited citing works into `graph.db` in the data directory. It prints what it found and the
time each phase took; progress goes to stderr.

OpenAlex responses are cached in `cache/openalex` in the data directory, so a rerun or a rebuild of
the database asks for nothing new. A rerun with no new files takes well under a second;
only new or moved files are processed, and unidentified files are tried again from the
cache. Without an OpenAlex API key (`[openalex] api_key_file`) each IP gets 1,000 credits a day, and a cold ingest of
about 140 papers uses about 330 of them.

```sh
cargo run --release -- refresh           # re-derive every work from the cached responses
cargo run --release -- refresh --fetch   # first ask OpenAlex again for each library work
```

The cached responses are the source of every OpenAlex value in the graph. `refresh` writes
each work the graph holds again from its newest cached record (kind, year, venue, authors,
topics, citation count), with no request; a value you set or rejected stays as it is, and a
second refresh writes nothing. `--fetch` first refetches the records of the works in your
library (one free request each), for fresh citation counts. `ingest` runs the same replay by
itself, before its own work, when the store's values were derived by an older version of
the OpenAlex mapping (`OPENALEX_MAPPING` in `src/ingest.rs`, bumped whenever it changes).

## Model fields

```sh
cargo run --release -- fields backfill                         # every task on every identified copy
cargo run --release -- fields run --task structure --copy 12   # one copy; repeat --copy
cargo run --release -- fields run --task glance --all          # every identified copy
cargo run --release -- fields compare --sample 8 >| comparison.md
```

`fields backfill` runs structure, glance and glossary with the models the config names:
OpenRouter models directly, Anthropic models through the Message Batches API at half
price. It first collects any batch an earlier run left waiting, so an interrupted backfill
is resumed by running it again, and it lists the tasks the budget could not cover.

`fields run` runs one task (`structure`, `glance` or `glossary`) with the model the
config names for it, or `--model`. Each call is recorded in `model_run` in `graph.db`
with its tokens and cost, and a call is refused when spend so far plus its worst-case
cost would pass `[budget] max_usd`. A task that already succeeded on a copy with the same
model and prompt is skipped. Headings and quotes are kept only when they are printed on
the page the model names (or the next or previous one). `fields compare` runs structure
and glance with all three models on a sample of papers spread by length (or the copies
named with `--copy`) and prints the measurements and the fields side by side.

## Serve

```sh
(cd web && npm ci && npm run build)
cargo run --release -- serve
```

Then open the `bind` address, <http://127.0.0.1:7319> by default. `serve` answers the
HTTP API in [docs/api.md](docs/api.md) from `graph.db` in the data directory and serves the
built frontend from `web` (without a build it serves the API alone and says so). Notes are
Markdown files in `notes`, named after each PDF, edited with the `vimrc` configuration.
Press `?` in the app for the key map. With provider keys and a budget configured, `F` in
Abstract, Overview or Glossary asks the server to run the model tasks a paper lacks. In a
paper, `L` opens the graph: its citations by year, and with `p` and `v` the author or venue
of the selected work, where `m` marks and `t` tags it. `g l` opens the reading lists, and
`Y` adds the open paper, or the graph's selected work, to one.

## Development

```sh
cargo fmt && cargo clippy --all-targets && cargo test
(cd web && npm run typecheck && npm run lint && npm test && npm run build)
```

For frontend work, `npm run dev` in `web/` serves the app on port 7319 and sends `/api`
to port 7320, so run the backend beside it with
`cargo run --release -- serve --bind 127.0.0.1:7320`.
