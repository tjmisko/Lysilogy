# Figure and table extraction with Sonnet, 2026-12-15

The first measurements from `lysilogy-eval` (`docs/evals.md`). Sonnet 5.5 read page
images of arXiv papers and returned each figure and table: page, box, label and caption.
Truth came from each paper's LaTeX source. Nothing here was graded by hand; overlays of
the lowest-scoring pages were read to check that truth, not the model, was right.

## Corpus

94 papers: 10 picked by hand, and 7 from each of 12 arXiv category-months (cs.LG, cs.CV,
cs.CL, cs.RO, stat.ML, econ.EM, econ.GN, astro-ph.GA, cond-mat.mtrl-sci, q-bio.NC,
math.OC, physics.soc-ph; 2019 to 2025).

| Step | Papers |
|---|---|
| Sampled | 94 |
| Source is TeX (the rest are PDF-only submissions) | 85 |
| Compiled with pdfLaTeX, TeX Live 2026 | 84 |
| Truth complete | 67 |
| Truth with issues on some pages, used page by page | 17 |

The 84 papers have 1,727 pages, 538 figures and 257 tables. The issues: 50 floats with
no caption or several, 36 captions outside a float, 10 labels not found, 3 overflows,
1 blank, 1 paper with broken records. By the hash split, 64 papers are `dev` and 20
`test`.

## Settings

`claude-sonnet-5-5` through the Messages API, adaptive thinking, effort medium,
structured output, `prompts/system.md`. One PNG or JPEG per page at up to 1,568 tokens
(about 980 by 1,260 pixels for a letter page), the size a PDF block's pages get.

- **v1**: the first prompt (commit 096ade5, `prompts/figures.md`).
- **v2**: adds that box edges touch the outermost ink, that a table's box holds every
  row and its notes, and that the caption is copied whole. Now `prompts/figures.md`.

## Results

Found is a match at IoU 0.5, box right at IoU 0.8. Intervals are 95%, resampling papers.

| Run | Papers | Objects | Found F1 | Box right F1 | Mean IoU | Label right | Caption similarity | Cost a paper |
|---|---|---|---|---|---|---|---|---|
| v1, clean, dev | 64 | 595 | 97.3% [95.5, 98.9] | 91.8% [89.4, 94.1] | 0.936 | 100% | 0.880 | $0.102 |
| v2, clean, dev subset | 28 | 288 | 97.2% [94.7, 99.4] | 88.9% [83.8, 93.1] | 0.933 | 100% | 0.972 | $0.060 |
| v2, scan, dev subset | 28 | 288 | 92.4% [87.2, 96.4] | 81.3% [74.8, 87.3] | 0.902 | 100% | 0.964 | $0.122 |
| v2, clean, 4 pages a call, dev subset | 28 | 288 | 96.9% [94.1, 99.0] | 91.7% [87.1, 95.5] | 0.945 | 100% | 0.959 | $0.140 |
| v2, clean, test | 19 | 193 | 98.2% [96.4, 99.7] | 96.6% [93.7, 99.2] | 0.955 | 100% | 0.945 | $0.078 |

Paired differences against v1 on the same 28 dev papers, in F1 points:

| Run | Found | Box right |
|---|---|---|
| v2, clean | -0.7 [-2.1, 0.7] | -1.8 [-4.9, 0.9] |
| v2, scan | -5.6 [-11.3, -1.1] | -9.3 [-15.2, -3.6] |
| v2, clean, 4 pages a call | -1.0 [-3.3, 0.8] | +1.1 [-2.0, 3.6] |

No call failed in 338. Kind and label were right for every found object.

## Findings

1. **Sonnet finds nearly everything and labels it right.** The errors are in the box:
   about 1 found object in 12 has a box under IoU 0.8. Tables are a common case: a box
   that stops at the header or runs into the caption.
2. **v1 cut long captions short.** 95 of 581 matched captions scored under 0.7: Sonnet
   returned the first sentence. v2 asks for the whole caption and similarity went from
   0.880 to 0.972 on dev. This is the one prompt change with a clear effect.
3. **Scans cost about 9 points of box-right F1** and 6 of found, with labels and captions
   holding up. The scan here is mild; real scans will be worse (see `docs/evals.md`).
4. **28 papers cannot tell prompts apart on boxes.** Differences of 1 to 2 points have
   intervals 5 to 6 points wide. Resolving 2 points needs a few hundred papers.
5. **Four pages a call** is not measurably better and costs more, since each call pays
   for the instructions and schema again.
6. **Test is no worse than dev** (96.6% against 88.9% box right), so v2 was not fitted
   to dev. Test had no pages with incomplete truth, which suggests its papers are
   simpler.
7. **The prompt cache halves a second prompt's cost.** v2 on clean pages read 729k of
   1.18M input tokens from v1's cache entries. A sweep should send a paper's variants
   close together.

## Truth bugs found by reading overlays

Both were caught by looking at the lowest-scoring pages, and both made the model look
worse than it was.

- Captions pulled up with negative space overlapped the body's lowest labels. The
  caption is now the text from its label line down.
- The text layer's word boxes stop short of the letters' tops, so a strip of the
  caption's first line fell into the body and widened it to the caption's width. The
  caption box now grows to the nearest blank pixel row. On the same replies, box-right
  F1 went from 80.6% to 91.6%.

## Spend

$17.02, all Sonnet, outside the store's ledger: v1 $6.51, v2 clean $3.17 (dev subset and
test), v2 scan $3.41, v2 at 4 pages a call $3.93.

## Not yet measured

Effort low and high; page images at 4,784 tokens; a crop-and-refine second pass for
boxes; sending the page's text with its image; a caption box in the reply; real scans.
