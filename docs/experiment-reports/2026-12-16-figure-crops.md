# Figure boxes as crops: a larger corpus, a crop rule, and what fixes boxes, 2026-12-16

Follows `2026-12-15-figure-extraction.md`. Sonnet 5.5 reads page images and returns each
figure and table with a body box, a caption box, a label and the caption text. Truth
comes from each paper's LaTeX source (`docs/evals.md`).

**Result.** Pages sent at 4,784 tokens instead of 1,568 make 89% of found bodies usable
crops in one call, against 69% at 1,568 tokens. A second call per figure on a sharp
crop (crop and refine) gets 1,568-token pages to about the same place, but adds
nothing on top of 4,784-token pages. Effort level makes no clear difference.

## Corpus

172 papers were added, picked by hand to be readable: well-known papers in AI (72),
economics and algorithmic fairness (34), approachable physics (32), and theoretical CS,
mathematics and computation (34). Each title was resolved to its arXiv ID through the
arXiv API. Three were left out because they have old-style IDs (`quant-ph/9508027`),
which the harness does not take.

| Step | Papers |
|---|---|
| Listed | 266 |
| With truth (complete or page by page) | 247 |
| Over 80 pages, commented out | 13 |
| In use | 234: 180 dev, 54 test |

Dev holds 4,728 pages and 2,177 figures and tables. Papers over 80 pages were left out
because the API takes at most 100 images a call and a 200-page paper costs as much as
eight short ones.

## The crop rule

IoU says how well a box matches; it does not say whether the crop is any good. A box
at IoU 0.95 can still cut off a row of tick labels, and a box at IoU 0.85 can be a fine
crop with white space around it. The user's tolerance: a box may be a little off as
long as the whole figure is visible and no text is clipped. A box is a usable crop
when:

1. it holds all the object's ink, with 1.5 pt of slack;
2. no edge runs through a word that is not part of the object;
3. it takes in no whole word that is not part of the object;
4. it leaves at most 12 pt (one line) of blank margin on each side.

Body and caption boxes are judged the same way. The report also gives usable-crop F1
with any blank margin allowed, since white space does no harm in a crop.

On the replies of the first run (v1, 64 dev papers) the rule is much stricter than IoU:
92% of found boxes pass IoU 0.8 but only 71% are usable crops. Nearly all failures are cuts. Of found boxes,
57% hold every pixel of ink, 82% are within 1.5 pt of doing so, and 90% within 4 pt:
Sonnet aims at the outermost ink and often nicks it.

## Fixes measured after the model

Applied at scoring time to the replies of the first run (`score --pad`, `--snap`), on
64 dev papers:

| Step | Usable crop F1 |
|---|---|
| None | 68.7% |
| Pad 2 pt | 71.4% |
| Pad 4 pt | 64.3% |
| Pad 8 pt | 48.6% |
| Snap edges out to white, up to 12 pt | 73.9% |
| Snap, then pad 1 pt | 75.2% |

Padding stops cuts but soon runs into text: figures sit a few points from their
captions and the body. Snapping each edge out to the nearest white row helps a little.
Neither comes close to the fixes below, so neither was kept.

## Runs

All runs use prompt v3 (`prompts/figures.md`, which now asks for a caption box),
`claude-sonnet-5-5`, structured output, and clean pages.

### Crop and refine on all of dev

`v3-refine` sends, for each figure `v3-clean` found, a crop with 36 pt of page around
both boxes at up to 1,568 tokens (often 200 to 400 dpi), and asks for both boxes again.

| Run | Papers | Found F1 | Box right F1 | Usable crop F1 | Usable bodies | Usable captions | Cost a paper |
|---|---|---|---|---|---|---|---|
| v3-clean | 176 | 93.9% | 89.5% | 67.9% [63.4, 71.7] | 72.3% | 77.4% | $0.130 |
| v3-refine | 173 | 94.2% | 91.8% | 83.9% [79.4, 88.0] | 89.1% | 91.3% | +$0.089 |

Paired on 173 papers, refine adds 15.9 points of usable-crop F1 [12.9, 19.3] and 1.9 of
box-right F1 [-0.1, 3.8].

### Settings on a 50-paper dev subset

Fifty dev papers from the new hand-picked set, at most 40 pages each: 1,093 pages and
631 scored objects. Differences are paired against `v3-clean` on the papers both
scored.

| Run | Found F1 | Box right F1 | Usable crop F1 | Usable crop vs v3-clean | Cost a paper |
|---|---|---|---|---|---|
| v3-clean (medium, 1,568 tokens) | 90.9% | 86.9% | 62.8% | | $0.110 |
| v3-low (effort low) | 89.3% | 85.8% | 60.7% | -2.2 [-7.5, 2.1] | $0.109 |
| v3-high (effort high) | 96.0% | 92.1% | 67.5% | +4.7 [-6.2, 18.8] | $0.056* |
| v3-p10 (10 pages a call) | 96.5% | 92.5% | 68.6% | +5.8 [0.1, 14.3] | $0.112 |
| v3-4784 (4,784-token pages) | 98.7% | 95.6% | 88.7% | +25.9 [17.9, 35.9] | $0.290 |
| v3-refine | 91.6% | 89.7% | 79.6% | | +$0.082 |
| v3-4784-refine | 97.4% | 95.6% | 86.8% | | +$0.082 |

\* Low, high and 10-pages-a-call ran at the same time and read each other's page images
from the prompt cache, so their costs are not comparable. Without the cache, high costs
a little more than medium: about 500 more output tokens a paper.

Refine on top of 4,784-token pages, paired against `v3-4784`: usable crop -1.9
[-5.7, 1.6], box right +0.0 [-3.5, 4.1]. `v3-4784` captions: 96.6% usable, caption
similarity 0.999.

### Test

`v3-4784` on the test split, scored once: 52 papers, 684 objects. One paper was held
back by the spending cap and one has broken truth.

| Run | Found F1 | Box right F1 | Usable crop F1 | Usable bodies | Usable captions | Cost a paper |
|---|---|---|---|---|---|---|
| v3-4784, test | 98.2% [97.0, 99.3] | 95.9% [93.8, 97.6] | 88.4% [85.0, 91.8] | 90.0% | 93.1% | $0.355 |

Test agrees with the dev subset (88.7%), so the gain was not fitted to dev. Test
papers are a little longer on average, hence the higher cost.

## Findings

1. **Page resolution matters most.** At 4,784 tokens a page, 89.9% of found bodies and
   96.6% of captions are usable crops, and found F1 rises to 98.7%. It costs about 2.6
   times as much: $0.29 a paper here, about $0.013 a page.
2. **Crop and refine is a second route to the same place.** On 1,568-token pages it
   adds 16 points across all of dev for $0.09 a paper, about two thirds of the cost of
   larger pages for slightly less. On top of 4,784-token pages it adds nothing.
   Under the "no scaffolding" rule, larger pages win: one call, no second pass.
3. **Effort is not where the errors are.** Low is no worse than medium within the
   interval, and high is no better.
4. **Whole-paper calls skip appendices.** On the baseline, recall fell from 97% to 91%
   on the new corpus. In long papers Sonnet listed the main text's figures and stopped
   before the appendix: 2106.15831 (22 of 26 missed), 1912.02292 (18 of 25),
   2210.02747 (12 of 13). Ten pages a call (+5.8 points) or larger pages (+7.7 found)
   fixes most of it. Once, for MMLU (2009.03300), the reply was a single empty entry
   on page 0: 65 tables missed in one call.
5. **Remaining failures are mostly definitions.** The largest cuts after refine are
   figures with free-text notes under them inside the float, such as "Notes: ...":
   truth counts the notes as body, and Sonnet leaves them out. The prompt asks for
   notes under tables only.

## Truth issues found

- In 1910.14215v2 (IEEEtran), the caption's records cover only its first line, so its
  caption truth is one line long. Its bodies are right.
- Notes under a figure are part of truth's body (finding 5). This needs a decision.

## Harness bugs found

- Records of concurrent calls could interleave in `calls.jsonl`. Fixed in 1b27f8c.
- Refine crops were named without their position, so a refine run on a second base run
  reused the first run's crops. That made `v3-4784-refine` look 17 points worse. Fixed
  in d9ec390; the run was redone.

## Spend

$93.95 on Sonnet, outside the store's ledger:

| Run | Spend |
|---|---|
| v3-clean (all dev) | $22.89 |
| v3-refine (all dev) | $15.44 |
| v3-low, v3-high, v3-p10 (subset) | $13.51 |
| v3-4784 (subset, then test) | $33.36 |
| v3-4784-refine (redone after the crop bug, $4.64 lost) | $8.74 |

## Not yet measured

- Refine at effort low, and refine crops at 4,784 tokens on 1,568-token pages.
- 4,784-token pages on scans, and 10 pages a call at 4,784 tokens.
- A model given a crop tool (a client tool that renders part of a page and returns the
  image), so it checks its own boxes when it is unsure, instead of a fixed second pass.
- A prompt that counts notes under a figure as part of it.
