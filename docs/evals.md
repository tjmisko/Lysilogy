# Evals

Status: 2026-12-16. `lysilogy-eval` builds ground truth for model fields from arXiv LaTeX
sources and scores Sonnet against it. The first task is figure and table extraction:
page, body box, caption box, label and caption. Results are in
`docs/experiment-reports/2026-12-15-figure-extraction.md` and
`docs/experiment-reports/2026-12-16-figure-crops.md`. The corpus is 266 listed papers,
234 in use. Best setting so far: 4,784-token pages, 88% usable crops on test.

## Why LaTeX

A paper's source says exactly what each figure is: its type, its number and its caption.
The compile says where it lands. So truth needs no annotator and no second model, and
arXiv can supply as many papers as a measurement needs. The cost is that only papers
whose source compiles here are covered; the report says how many that is.

Earlier datasets get boxes from LaTeX by colouring the source and comparing renders
(DeepFigures, DocBank, DocGenome) or by tagged PDF (GroundTeX). Colouring can move the
layout, and each reports large losses: GroundTeX keeps about 14% of papers. This harness
instead asks pdfTeX where things are (`\pdfsavepos`). The layout does not change, and
the first 94 sampled papers gave usable truth for 84.

## Pipeline

```
eval/corpus.txt ── fetch ──> eprint ── build ──> paper.pdf, records, truth.json
                                                   │
                         run NAME ──> page images ─┴─> calls.jsonl ── score ──> report
```

1. **Corpus** (`eval/corpus.rs`). `eval/corpus.txt` lists versioned arXiv IDs. It is the
   only corpus file in the repository: arXiv's default licence does not allow passing
   sources or PDFs on, so everything else is rebuilt under `~/.cache/lysilogy-eval/`.
   `lysilogy-eval sample CATEGORY YYYY-MM` prints IDs to add. `fetch` downloads sources
   from `export.arxiv.org`, one request every three seconds, and stops on an error
   status.
2. **Compile** (`eval/source.rs`, `eval/compile.rs`, `eval/truth.tex`). The source is
   untrusted. An archive with a link or other special member is refused. pdfLaTeX runs in
   a bubblewrap sandbox with no network, a read-only system and TeX tree, write access to
   the paper's directory only, shell escape off, and TeX's file checks at `p`. The
   command is `pdflatex '\input{lytruth}\input{main}'`: the preamble patches `\@xfloat`,
   `\@floatboxreset`, `\@endfloatbox` and `\@makecaption` at the end of
   `\begin{document}`, so each float and caption writes its page and position.
3. **Truth** (`eval/marks.rs`, `eval/truth.rs`). The records give the band of the page a
   float and its caption occupy. The caption is the text from the line that starts with
   the printed label (`Figure 3`) to the end of its band, read from the PDF's text layer.
   The body is the ink in the rest of the float. Both boxes are shrunk to ink on a
   144 dpi render. A body may hang over its column by up to a quarter of the column's
   width.
4. **Page images** (`eval/pages.rs`). The model gets one image per page, rendered here at
   the size the model will see. `clean` is the PDF's render. `scan` is grey, tilted 0.4
   to 1.5 degrees, blurred, noisy and JPEG-compressed; the tilt is fixed per page, and
   truth boxes are turned with it.
5. **Run** (`eval/run.rs`). A run is one name, one prompt and one set of settings. Calls
   go through `lysilogy::fields::Clients`, the production provider. Each reply is
   appended to `runs/NAME/calls.jsonl`. A rerun sends only calls that have not
   succeeded. `--max-usd` caps what a run may spend.
6. **Score** (`eval/score.rs`, `eval/report.rs`). `score NAME` prints the report and
   writes `score.json`. `score NAME --against OTHER` compares two runs on the papers
   both scored. `show PAPER --run NAME` draws truth and predictions on the pages.

## What truth does not settle

Truth lists an issue instead of guessing, and scoring leaves that page out on both
sides:

| Issue | Meaning |
|---|---|
| `stray_caption` | A caption outside any float (`\captionof`, wrapped figures). |
| `captions` | A float with no caption or several (two figures side by side). |
| `label` | The caption's band has no line starting with the float's number. |
| `overflow` | The body hangs too far over its column to tell it from its neighbours. |
| `blank` | No ink where the body or caption should be. |
| `broken_records` | Records that do not pair up. The whole paper is left out. |

Known gap: in at least one IEEEtran paper (1910.14215v2) the caption's records cover
only its first line, so its caption truth is one line long. Its bodies are right.

Floats of other types (algorithms, listings) become ignored regions: a prediction there
counts neither for nor against. Not covered: a graphic outside a float with no caption,
rotated floats, and sources that need XeLaTeX, LuaLaTeX or DVI.

## Why page images, not the PDF

The API renders a PDF document block's pages at a size it does not report, so a box in a
reply cannot be mapped back to the page. Anthropic's guidance is to render pages
yourself, send them no larger than the model's limit so they are not resized, and ask
for pixel coordinates, which Claude gives better than normalised ones. So
`Document::Pages` sends images, each after a line `Page N (W by H pixels):`.

The model sees pixels in both conditions. A PDF with its text layer stripped is
therefore the same input as `clean`; the text layer matters only to truth.

## Metrics

- **Found**: a prediction and a truth object on the same page with body boxes
  overlapping at IoU 0.5 or more. Each is matched once, best overlaps first.
- **Box right**: the same at IoU 0.8, the bar `pdffigures2` and DeepFigures use.
- Precision, recall and F1 for both. Over found objects: mean IoU, kind right, label
  right (the number after the last space), and caption similarity (1 minus edit distance
  over the longer length, on letters and digits).
- **Usable crop**: whether the predicted box would make a good crop. A reader does not
  mind a box a little too big; they mind a figure cut short or a crop that slices a
  line of text. A found object's box is judged against four rules, in order:
  - *cut*: some of the object's ink lies outside the box (1.5 pt slack, about two
    pixels of a page at 1,568 tokens);
  - *clips text*: an edge runs through a word of the page that is not part of the
    object (word boxes from the text layer, kept in truth);
  - *takes in other text*: the box holds a whole word that is not part of it, such as
    a caption line or body text;
  - *blank margin*: the box holds only the object, but with more than 12 pt (one line
    of body text) of blank page on some side.
  A box that breaks none is usable. The report gives usable-crop F1 under the strict
  rule and with any blank margin allowed, and the share of each failure. From the third
  prompt on, caption boxes are judged the same way against the caption's truth box.
- `score --pad P` grows every box by P points first; `score --snap R` first moves each
  edge that runs through ink out to the white past it, by at most R points. Both
  measure what a fixed step after the model would do.
- **Intervals** resample papers, not figures: a paper's figures share a class file and a
  style, so they are not independent. A comparison of two runs resamples the papers both
  scored and keeps each paper's pair of results together.

## Crop and refine

`run NAME --refine-from BASE --prompt prompts/figures-refine.md --schema
prompts/figures-refine.schema.json` makes a second call for every figure BASE found. It
sends a crop of the clean PDF around the figure's two boxes, with 36 pt of page around
them, rendered as sharp as `--page-tokens` allows (at most 400 dpi), and asks for both
boxes again in the crop's pixels. Label, kind and caption text stay as BASE gave them;
a failed reply leaves BASE's box. `score` and `show` read a refine run on BASE's pages.
Crops come from the clean PDF, so refining a `scan` run is not yet meaningful.

## Splits and tuning

`PaperId::split` puts one paper in five in `test` by a hash of its ID. Tune prompts on
`dev` only: read its misses with `score --worst` and `show`. Score `test` once, when a
prompt is chosen, to check the gain was not fitted to dev.

Before trusting a number, look at the lowest papers' overlays. Twice in the first day a
low score was a truth bug, not a model error; fixing them moved box-right F1 from 80.6%
to 91.6% on the same replies.

## Commands

```sh
cargo run --bin lysilogy-eval -- sample cs.LG 2023-03 --count 7 --skip 40
cargo run --bin lysilogy-eval -- fetch
cargo run --bin lysilogy-eval -- build
cargo run --bin lysilogy-eval -- show 2309.16588v2
cargo run --bin lysilogy-eval -- run v3 --prompt prompts/figures.md --max-usd 6
cargo run --bin lysilogy-eval -- score v3 --against v2 --worst 5
cargo run --bin lysilogy-eval -- show 2309.16588v2 --run v3
cargo run --bin lysilogy-eval -- score v3 --snap 8
cargo run --bin lysilogy-eval -- run v3-refine --refine-from v3 \
  --prompt prompts/figures-refine.md --schema prompts/figures-refine.schema.json --max-usd 6
```

`run` reads the Anthropic key from the file `~/.config/lysilogy/config.toml` names. Eval
spending is not in the store's ledger; each run's `calls.jsonl` holds its cost.

## Setup

- A full TeX Live. Fedora's `texlive-scheme-basic` compiled none of the first ten
  papers. `install-tl` with `scheme-full`, no docs or sources, takes 5 GB and no root;
  the harness expects it at `~/.local/share/lysilogy-eval/texlive` (`--texlive`).
- `bwrap`, Poppler (`pdftoppm`, `pdftotext`, `pdfinfo`), ImageMagick (`magick`), `tar`,
  `gzip`.

## Next

- **A crop tool.** Give the model a client tool that renders part of a page at a
  chosen resolution and returns the image, so it checks a box when unsure instead of a
  fixed second pass for every figure. Compare it with 4,784-token pages on the
  50-paper subset.
- **Notes under figures.** Truth counts free-text notes inside a figure's float as
  body; the prompt does not. Decide which is right, then fix the other.

- **Real scans.** Synthetic damage understates real damage: one benchmark measured a
  3-point drop on digitally degraded pages and 12 on recaptured ones. Print 30 to 50
  truth pages, scan them, and map boxes through the four page corners.
- **Harder scan settings**: binarised, low resolution, two-up book scans.
- **Cheaper sweeps.** Send a paper's prompt variants back to back so the second reads
  the page images from the prompt cache, or use the Batch API at half price.
- **More truth from the same compile**: section headings with level and page (for the
  `structure` task) and numbered equations.
- **A production `figures` task**: the prompt and schema are in `prompts/`; the store,
  admission and reader views are not built.
