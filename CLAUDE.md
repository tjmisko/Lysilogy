# Lysilogy

A keyboard-first atlas and reader for research literatures. A Rust backend (one crate)
serves a React frontend in `web/`. Read `docs/plan.md` before starting work; it holds the
phases, their exit checks, and the decisions behind them.

## Hard rules

- **Size heuristic: about 12,000 lines of production Rust**, tests excluded. It exists to
  keep the rebuild 80-90% smaller than the first version, not as a hard cap. Say how many
  lines a change adds, prefer deleting code to adding it, and justify growth past 12k.
- **One store:** a single SQLite file. No Postgres, no per-paper JSON files as a source of truth.
- **Models over HTTP APIs only:** the Anthropic Messages API (default) and OpenRouter
  (for comparing models), behind one interface. No Codex or Claude CLI subprocesses, no
  heuristic stand-in for model output.
- **Fetch before parsing.** If OpenAlex, Crossref or a model reading the page can supply a
  fact, do not write a deterministic parser for it.
- **No scaffolding around model output** (self-check passes, repair loops, plausibility
  retries) until a measured failure on real papers calls for it. Run new model fields
  against real papers before building on them.

## Legacy code

The first version is archived at `~/Projects/Lysilogy-legacy`
(github.com/tjmisko/lysilogy-legacy). Port from it only the modules listed under
"Ported from legacy" in `docs/plan.md`, by copying and trimming files. Name the source path
and commit in the commit message. Do not port its tests wholesale; keep the ones that cover
behavior we still have.

## Commands

```sh
cargo build
cargo test
cargo clippy --all-targets
cd web && npm ci && npm run build
```

The live server (commodore task `lysilogy-serve`, 127.0.0.1:7319) runs from a copy in
`target/serve/`. Run `scripts/deploy` to put a change live, and always after a migration:
the old binary refuses a store whose schema is newer than it knows.
