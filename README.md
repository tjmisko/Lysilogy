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
