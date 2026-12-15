# Model comparison: structure and glance, 2026-12-15

Three models ran the `structure` and `glance` tasks on eight library papers, and the
`glossary` task on three of them. This report gives the measurements, a recommended
default model per task, and each paper's fields side by side for grading. Nothing here
has been graded yet; the recommendations rest on the measurements alone.

## Setup

- **Models.** Claude Opus 5.5 (`claude-opus-5-5`) and Claude Sonnet 5.5
  (`claude-sonnet-5-5`) through the Anthropic Messages API: adaptive thinking, effort
  `medium` for both, structured outputs, server-side fallbacks (`fallbacks: "default"`),
  the PDF as a base64 document block cached as the prompt prefix. DeepSeek through
  OpenRouter chat completions with page-marked text (`[page N]` lines) and a strict
  JSON-schema response format. The plan names "DeepSeek v4.1 Flash 1217"; OpenRouter's
  model list (`GET /api/v1/models`, 2026-12-15) has no 1217 build. The newest V4.1 Flash
  build is `deepseek/deepseek-v4.1-flash-1214` (created 2026-12-14), and that is the model
  used here. The other builds listed were `-1017` and the undated `deepseek-v4.1-flash`.
- **Requests.** One system prompt (`prompts/system.md`), the paper, then the task's
  instructions. All tasks share one reply schema: an object with a `structure`, `glance`
  and `glossary` field, each the task's answer or null. The API renders the schema ahead
  of the paper, so a schema per task made each task write the paper to the cache again
  (measured on copy 45: three tasks, three cache writes of about 17k tokens). With the
  shared schema, the second and third tasks on a paper read it from the cache (copy 25:
  21k tokens written once, then read twice).
- **Prompt versions.** structure `e2f22dc82ba5`, glance `68a4d8b83775`, glossary
  `34b1d3c41f50`.
- **Admission.** A heading is kept only if its printed line is on the stated page or a
  neighbour (letters and digits compared after NFKC; at least 3), and a quote only if it is
  (at least 15 letters and digits). A glance headline whose quote is not kept is dropped.
- **Papers.** Chosen for variety. ML arXiv: *Grokking* (copy 108, 10 pages), *Vision
  Transformers Need Registers* (43, 21). Equation-heavy: *Normalizing Flows on Tori and
  Spheres* (142, 16) and *Scaling Laws for Neural Language Models* (76, 30). Economics
  and social science: education policy survey experiments (39, 10), *Oil Price Shocks and
  Inflation* (78, 27; a slide deck), *The China Syndrome* (5, 48). Long: InstructGPT
  (104, 68). Every PDF went to the Anthropic models whole; none passed the 300-page or
  30 MB limit.
- **Runs.** `lysilogy fields compare --copy 108 --copy 43 --copy 142 --copy 76 --copy 39
  --copy 78 --copy 5 --copy 104`, six calls at a time, 311 s wall. A second run of the
  same command repeated only the three failed calls (calls that already succeeded are
  skipped), so the tables count both attempts. The glossary runs used `lysilogy fields run
  --task glossary --model <m> --copy 108 --copy 39 --copy 142`.

## Measurements

Costs are what the providers billed: Anthropic's list prices with cache writes at 1.25x
input and cache reads at $0.20 (Opus) or $0.10 (Sonnet) per million; OpenRouter's
reported `usage.cost`. "Admitted" counts headings (structure) or headline quotes
(glance) found verbatim. Pages per unit is the unit's page span.

| Model | Task | Calls | OK | Failures | Cost | Cost per call | Wall s (mean / max) | Input tokens (fresh / cache write / cache read) | Output tokens | Admitted | Units per paper (min / median / max) | Pages per unit (min / median / max) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| opus | structure | 8 | 8 | – | $3.760 | $0.4700 | 33 / 46 | 4440 / 619327 / 0 | 32261 | 237/239 (99%) | 7 / 9 / 10 | 1 / 3 / 18 |
| sonnet | structure | 9 | 8 | schema 1 | $1.787 | $0.1985 | 16 / 23 | 4995 / 619327 / 83130 | 21988 | 199/203 (98%) | 5 / 7 / 9 | 1 / 4 / 43 |
| deepseek | structure | 8 | 8 | – | $0.026 | $0.0032 | 31 / 53 | 178662 / 0 / 1024 | 78176 | 234/236 (99%) | 6 / 10 / 12 | 1 / 3 / 18 |
| opus | glance | 10 | 7 | truncated 1, schema 2 | $1.087 | $0.1087 | 25 / 203 | 3870 / 47773 / 702457 | 34590 | 7/7 (100%) | – | – |
| sonnet | glance | 8 | 8 | – | $0.094 | $0.0118 | 4 / 6 | 3096 / 0 / 619327 | 2604 | 7/8 (88%) | – | – |
| deepseek | glance | 8 | 8 | – | $0.003 | $0.0004 | 5 / 8 | 5046 / 0 / 173568 | 8801 | 7/8 (88%) | – | – |

**Glossary** (copies 108, 39, 142; one call each):

| Model | Calls | OK | Failures | Cost | Wall s | Quotes admitted |
|---|---|---|---|---|---|---|
| opus | 3 | 0 | schema 3 | $0.647 | 3–16 | – |
| sonnet | 3 | 3 | – | $0.351 | 12–13 | 44/45 (98%) |
| deepseek | 3 | 2 | schema 1 | $0.008 | 33–46 | 29/30 (97%) |

### Failures

- **Opus returns empty answers under the shared schema.** Four Opus calls returned the
  schema's skeleton with empty strings and page 0, after 56 to 81 output tokens: glance on
  copies 78 and 76, and glossary on copies 108 and 142 (on 39 it returned 16 terms, one
  more than allowed). A fifth, glance on copy 76, ran to the 32,000-token limit in 203 s
  without text ($0.66, the dearest call of the stage). Sonnet and DeepSeek never did this.
  To test the cause, the same Opus calls were run once with a schema holding only the
  task's field (runs 72 to 76, prompt versions `dc5ee79dad3e` and `c39cb49dd3e1`, not in
  the tables above; that change was not kept): glossary succeeded on all three papers
  (45 of 45 quotes admitted, $0.78) and glance succeeded on copy 78 but returned the empty
  skeleton again on copy 76 (*Scaling Laws*). So the shared schema accounts for most of
  Opus's failures, but not all.
- **Sonnet broke unit ranges once:** on copy 76 a unit started inside the previous unit's
  outline entries; the repeat succeeded.
- **DeepSeek glossary on copy 108** answered with every field null (13k output tokens).
- **Placeholder unit titles.** Six units were titled `x` with a sensible synthesis and
  question: five from Sonnet (copies 142, 43, 76) and one from Opus (copy 104). The schema
  cannot forbid this and admission does not check titles.
- **Headings dropped:** 2 of 239 (Opus), 4 of 203 (Sonnet), 2 of 236 (DeepSeek); the
  equation-heavy papers account for all of them. **Headline quotes dropped:** Sonnet and
  DeepSeek each lost the quote on copy 142, whose text layer garbles inline math.

### Cost per paper

Structure plus glance, successful and failed calls, in US dollars:

| Copy | Pages | Opus | Sonnet | DeepSeek | Opus PDF tokens written | DeepSeek text tokens |
|---|---|---|---|---|---|---|
| 108 | 10 | 0.205 | 0.094 | 0.0015 | 27,795 | 8,202 |
| 39 | 10 | 0.286 | 0.129 | 0.0023 | 40,684 | 17,029 |
| 142 | 16 | 0.372 | 0.168 | 0.0028 | 52,654 | 19,861 |
| 43 | 21 | 0.371 | 0.170 | 0.0021 | 54,315 | 14,572 |
| 78 | 27 | 0.565 | 0.146 | 0.0014 | 47,773 (written twice) | 3,967 |
| 76 | 30 | 1.206 | 0.305 | 0.0037 | 83,130 | 25,968 |
| 5 | 48 | 0.802 | 0.385 | 0.0097 | 137,815 | 41,617 |
| 104 | 68 | 1.040 | 0.483 | 0.0053 | 175,161 | 48,470 |

A PDF page costs Anthropic about 2,600 to 3,500 input tokens; the same page as extracted
text is about 800. Opus with the PDF costs $0.20 to $0.40 a paper only up to about 20
pages; the planned budget of $0.20 to $0.40 a paper on Opus holds for short papers only.
Sending Claude the page-marked text instead would cut input cost by about two thirds
(not measured for quality).

## Recommendation

| Task | Default | Why |
|---|---|---|
| structure | deepseek | All 8 calls succeeded, 99% of headings admitted (as Opus), no placeholder titles, $0.003 a paper against $0.47 for Opus, at Opus's wall time. |
| glance | sonnet | All 8 calls succeeded with quotes admitted on 7 of 8; $0.012 a call against $0.11 for Opus, which failed 3 of 10 calls. DeepSeek did as well on the measurements at a thirtieth of Sonnet's cost, but reads only extracted text; the theses and judgments below decide between them. |
| glossary | sonnet | 3 of 3 calls succeeded, 44 of 45 first-use quotes admitted. Opus failed all three under the shared schema; DeepSeek failed one. With glance on Sonnet too, glossary reads the paper from glance's cache. |

These are now the defaults in `config.example.toml` and the user's config. They depart
from the plan's "Opus 5.5 is the default" and rest on measurement only: grading the
sample below should confirm or overturn them. Two things would change the picture: a
per-task schema for Opus (fixes most of its failures, but costs a cache write per task),
and Claude on extracted text (a third of the input cost).

Stage spend: $9.91 recorded in `model_run`, including $0.72 of smoke tests, $6.76 for the
comparison, $1.01 for the glossary runs and $1.43 for the schema experiment.

## Side by side

Each table shows the newest successful run per model. "Headline" is the model's headline
result and, below it, its quote as matched on the page; "(quote not verbatim)" means the
quote was not found and the headline was dropped. "(no run)" means no call succeeded.

### Grokking: Generalization Beyond Overfitting on Small Algorithmic Datasets (copy 108, 10 pages)

| | opus | sonnet | deepseek |
|---|---|---|---|
| Thesis | Small neural networks trained on tables of simple math operations can suddenly start generalizing ("grokking") long after they have memorized the training data, which makes these tiny datasets a good testbed for studying generalization. | Small neural networks trained on tiny algorithmic datasets can suddenly generalize long after they have memorized the training data, and these datasets are a good testbed for studying generalization. | Small algorithmically generated datasets are a useful setting for studying how overparameterized neural networks generalize, including sudden late generalization after overfitting. |
| Type | empirical | empirical | empirical |
| Judgment | **read**: This short paper introduced the term "grokking" and the toy setup that much later work builds on, so a newcomer should read all of it. | **read**: It is short and introduced the grokking phenomenon that much later work builds on, so the whole argument and its figures are worth following. | **read**: This is a short, foundational paper that names and demonstrates grokking, so a newcomer to the topic should read it rather than rely on a summary. |
| Headline | On modular division with half the data as training set, a small transformer reaches near-perfect training accuracy in under 1,000 steps, but validation accuracy only starts rising after about 100,000 steps and reaches near-perfect at about 1,000,000 steps.<br>“There we see that validation accuracy starts increasing beyond chance level only after 1000 times more optimization steps than are required for training accuracy to get close to optimal.” | On modular division with 50% of the data as training, a small transformer reaches near-perfect training accuracy in under 10^3 steps but needs close to 10^6 steps to reach near-perfect validation accuracy.<br>“In some situations we show that neural networks learn through a process of “grokking” a pattern in the data, improving generalization performance from random chance level to perfect generalization, and that this improvement in general- ization can happen well past the point of overfitting.” | Small networks trained on algorithmic datasets can suddenly improve from chance-level to perfect validation accuracy long after the training data is memorized, sometimes requiring roughly 1,000 times more optimization steps than training accuracy does.<br>“In some situations we show that neural networks learn through a process of “grokking” a pattern in the data, improving generalization performance from random chance level to perfect generalization, and that this improvement in general- ization can happen well past the point of overfitting.” |
| Headings kept | 19 of 19 | 19 of 19 | 19 of 19 |
| Units | 1. Problem, contributions and setup (pp. 1–2)<br>2. Late generalization and learning time (pp. 2–3)<br>3. Comparing many operations (pp. 3–3)<br>4. Ablations and embedding structure (pp. 3–4)<br>5. Discussion and outlook (pp. 4–5)<br>6. Experimental details (pp. 6–7)<br>7. Related work (pp. 7–9)<br>8. Extra probes: outliers and sharpness (pp. 9–10) | 1. Motivation and setup (pp. 1–2)<br>2. Main experiments (pp. 2–4)<br>3. Discussion and references (pp. 4–5)<br>4. Experimental details (pp. 6–7)<br>5. Related work and extra experiments (pp. 7–10) | 1. Problem and main claims (pp. 1–2)<br>2. Task setup and evaluation (pp. 2–2)<br>3. Late generalization and data efficiency (pp. 2–3)<br>4. Differences across operations (pp. 3–3)<br>5. Training interventions and learned structure (pp. 3–4)<br>6. Interpretation and citations (pp. 4–6)<br>7. Tasks, model, and optimization details (pp. 6–7)<br>8. Loss plots and related work (pp. 7–9)<br>9. Outliers and flatness (pp. 9–10) |

### Vision Transformers Need Registers (copy 43, 21 pages)

| | opus | sonnet | deepseek |
|---|---|---|---|
| Thesis | Large vision transformers reuse low-information background patch tokens to store global information, which creates high-norm artifacts in their feature maps; adding a few extra learnable "register" tokens to the input gives the model a separate place for this and removes the artifacts. | Large vision transformers use low-information image patches as hidden scratch space, creating high-norm artifact tokens, and adding extra learnable register tokens gives them a cleaner place to do this and removes the artifacts. | Vision transformers reuse low-information patch tokens as internal registers, so adding explicit register tokens removes these artifacts and improves downstream vision performance. |
| Type | method | method | method |
| Judgment | **read**: It is a short, widely cited paper whose step-by-step diagnosis of the artifacts (norms, local and global probing) explains a design choice now common in vision transformers. | **skim**: The idea is simple and the key evidence sits in Sections 2 and 3, so a reader can skip the related work and most appendices. | **read**: This is a foundational and unusually clear diagnosis of a hidden ViT behavior, and its simple architectural fix has broad consequences that are worth following step by step. |
| Headline | Adding 4 register tokens removes high-norm artifact tokens in DINOv2, OpenCLIP and DeiT-III, and raises DINOv2 unsupervised object discovery (LOST) on VOC 2007 from 35.3 to 55.4 corloc, with linear-probe accuracy kept or slightly improved.<br>“However, the model with registers gets an improvement of 20.1 corloc (55.4 versus 35.3).” | Adding a few extra register tokens removes high-norm artifact tokens in DINOv2, DeiT-III and OpenCLIP, and raises DINOv2 object discovery on VOC 2007 from 35.3 to 55.4 corloc.<br>“we have proposed a simple fix, consisting of appending additional tokens to the input sequence that are not used as outputs, and have found that this entirely removes the artifacts, improving the performance in dense prediction and object discovery.” | Adding learnable register tokens removes high-norm artifact tokens from ViT feature maps and improves dense prediction and object discovery, with DINOv2's VOC2007 discovery score rising from 35.3 to 55.4 corloc.<br>“We show that this solution fixes that problem entirely for both supervised and self-supervised models, sets a new state of the art for self-supervised visual models on dense visual prediction tasks, enables object discovery methods with larger models, and most importantly leads to smoother feature maps and attention maps for downstream visual processing.” |
| Headings kept | 25 of 25 | 25 of 25 | 25 of 25 |
| Units | 1. Motivation and overview (pp. 1–3)<br>2. Characterizing the high-norm artifacts (pp. 3–5)<br>3. Hypothesis and register fix (pp. 5–5)<br>4. Main experiments with registers (pp. 5–7)<br>5. Object discovery and register behavior (pp. 7–8)<br>6. Related work and conclusion (pp. 8–11)<br>7. Appendix: implementation details, cost and LOST analysis (pp. 12–14)<br>8. Appendix: how registers replace outliers (pp. 14–15)<br>9. Appendix: further checks and qualitative results (pp. 16–21) | 1. Motivation and overview (pp. 1–3)<br>2. Characterizing artifacts and the register hypothesis (pp. 3–5)<br>3. Experiments with registers (pp. 5–8)<br>4. Related work, conclusion and credits (pp. 8–10)<br>5. References (pp. 10–11)<br>6. x (pp. 12–15)<br>7. x (pp. 16–19) | 1. Motivation and main claim (pp. 1–2)<br>2. Characterizing the artifact and proposing registers (pp. 3–5)<br>3. Training and downstream evaluation (pp. 5–7)<br>4. Object discovery and register behavior (pp. 7–8)<br>5. Relation to prior work (pp. 8–9)<br>6. Conclusion (pp. 9–9)<br>7. Acknowledgments and references (pp. 10–11)<br>8. Artifact geometry and cost of registers (pp. 12–13)<br>9. Detailed analysis of LOST and register roles (pp. 13–15)<br>10. Additional controls and qualitative evidence (pp. 16–21) |

### Normalizing Flows on Tori and Spheres (copy 142, 16 pages)

| | opus | sonnet | deepseek |
|---|---|---|---|
| Thesis | Expressive, numerically stable normalizing flows can be built on circles, tori and spheres. Circle flows (Möbius, circular splines, non-compact projection) are combined autoregressively for tori and recursively through cylinder coordinates for spheres. | Expressive and numerically stable normalizing flows can be built on circles, tori and spheres by using circle diffeomorphisms (Möbius, circular spline, non-compact projection) and recursing over dimension, avoiding the singularities of earlier approaches. | The paper introduces flexible, numerically stable normalizing flows on circles, tori, spheres, and products of these spaces by building from simple circle and interval maps. |
| Type | method | method | method |
| Judgment | **skim**: The method sections on circle flows, the torus extension and the recursive sphere construction carry most of the value, while the experiments are small synthetic tests. | **skim**: The circle-flow constructions (Section 2.1) and the recursive sphere flow (Section 2.3.1) carry most of the value, while the related work and appendices matter only if you plan to implement or extend them. | **skim**: The main value is in the concrete flow constructions in Section 2, while the experiments mostly confirm them. |
| Headline | On the sphere, the recursive Möbius-spline flow fit a 4-mode target with KL 0.05 nats and 90% effective sample size, beating exponential-map flows (best 85%, 0.10 nats). On the torus, the flows reliably learned sharp, multi-modal and correlated targets.<br>“The results demonstrate that we can reliably learn multi-modal and correlated densities with different degrees of concentration.” | (quote not verbatim) | (quote not verbatim) |
| Headings kept | 28 of 29 | 26 of 29 | 28 of 29 |
| Units | 1. Motivation and problem setup (pp. 1–2)<br>2. Building blocks: flows on the circle (pp. 2–4)<br>3. Extending to the torus (pp. 4–4)<br>4. Extending to the sphere (pp. 4–6)<br>5. Review of prior approaches (pp. 6–7)<br>6. Main experiments on tori and spheres (pp. 7–8)<br>7. Comparison, limits and future directions (pp. 8–10)<br>8. Density-change derivations (pp. 11–12)<br>9. Supplementary details and applications (pp. 12–16) | 1. Motivation and problem (pp. 1–2)<br>2. Flows on circles and tori (pp. 2–4)<br>3. Flows on spheres (pp. 4–6)<br>4. Related work (pp. 6–7)<br>5. Experiments and discussion (pp. 7–9)<br>6. x (pp. 9–11)<br>7. x (pp. 11–15) | 1. Problem and contribution (pp. 1–2)<br>2. Circle flow building blocks (pp. 2–4)<br>3. Extensions to tori and spheres (pp. 4–6)<br>4. Prior approaches (pp. 6–7)<br>5. Experiments and main findings (pp. 7–8)<br>6. Trade-offs and future manifolds (pp. 8–9)<br>7. Acknowledgements and sources (pp. 9–10)<br>8. Density updates and recursive wiring (pp. 11–12)<br>9. Additional circle maps and experimental setup (pp. 12–14)<br>10. Further evaluations and applications (pp. 14–16) |

### Scaling Laws for Neural Language Models (copy 76, 30 pages)

| | opus | sonnet | deepseek |
|---|---|---|---|
| Thesis | (no run) | Language model loss follows simple, predictable power laws in model size, data and compute, while architecture shape matters little, which tells us how to split a fixed compute budget. | Language model test loss improves predictably as a power law when model size, dataset size, and training compute are scaled up together, and efficient use of a compute budget means training much larger models on relatively modest data for fewer steps. |
| Type |  | empirical | empirical |
| Judgment |  | **read**: It is a foundational paper whose equations and compute-allocation argument shaped later work on large models, and its key claims in Sections 1, 4 and 6 are worth following step by step. | **read**: This is a foundational empirical paper whose scaling laws changed how large language models are sized and trained, so a newcomer should follow its main claims and caveats. |
| Headline | (quote not verbatim) | Test loss falls as a smooth power law in model size (exponent about 0.076), dataset size (about 0.095) and compute (about 0.050), so a fixed compute budget is best spent on very large models trained on modest data and stopped well before convergence.<br>“The loss scales as a power-law with model size, dataset size, and the amount of compute used for training, with some trends spanning more than seven orders of magnitude.” | Test loss falls as a power law with model size, dataset size, and training compute, with trends spanning more than seven orders of magnitude; for a fixed compute budget, optimal use favors much larger models trained for relatively few steps rather than training to convergence.<br>“The loss scales as a power-law with model size, dataset size, and the amount of compute used for training, with some trends spanning more than seven orders of magnitude.” |
| Headings kept | 49 of 50 | 47 of 48 | 49 of 50 |
| Units | 1. Overview of findings and notation (pp. 1–6)<br>2. Experimental setup (pp. 6–7)<br>3. Basic single-factor power laws (pp. 7–10)<br>4. Joint model-data law and overfitting (pp. 10–12)<br>5. Model size and training time (pp. 12–14)<br>6. Optimal compute allocation and its limits (pp. 14–18)<br>7. Related work and discussion (pp. 18–19)<br>8. Law summary, derivations and caveats (pp. 20–23)<br>9. Supplemental evidence (pp. 23–27)<br>10. Back matter (pp. 27–30) | 1. Overview and key findings (pp. 1–6)<br>2. x (pp. 6–7)<br>3. Basic power laws (pp. 7–10)<br>4. Joint model-data law and overfitting (pp. 10–12)<br>5. Training time and compute-optimal allocation (pp. 12–17)<br>6. Related work and discussion (pp. 18–19)<br>7. Appendix: summary, derivations, caveats (pp. 20–22)<br>8. Supplemental figures (pp. 23–27)<br>9. References (pp. 28–30) | 1. Abstract and contents (pp. 1–2)<br>2. Introduction: findings and notation (pp. 2–6)<br>3. Background, training, and data (pp. 6–7)<br>4. Core power laws and architecture comparison (pp. 7–10)<br>5. Overfitting and the joint L(N, D) model (pp. 10–12)<br>6. Training curves and critical batch size (pp. 12–14)<br>7. Compute allocation and predicted limits (pp. 14–18)<br>8. Related work, discussion, and acknowledgements (pp. 18–19)<br>9. Appendix derivations, summaries, and caveats (pp. 20–23)<br>10. Supplemental empirical figures (pp. 23–27)<br>11. Back matter and references (pp. 27–30) |

### Understanding education policy preferences: Survey experiments with policymakers in 35 developing countries (copy 39, 10 pages)

| | opus | sonnet | deepseek |
|---|---|---|---|
| Thesis | Senior education officials in 35 developing countries put less weight on foundational literacy than international donors do, preferring vocational education and socialization, partly because they greatly overestimate how many children can read. | Senior education officials in low- and middle-income countries give less priority to foundational literacy than global donors do, partly because they overestimate how well children read, while they do update their beliefs when shown relevant evidence. | Survey experiments with 931 senior education officials in 35 developing countries show that they prioritize vocational education and socialization over foundational literacy, partly because they overestimate how many children can read. |
| Type | empirical | empirical | empirical |
| Judgment | **skim**: The paper is short and clearly written, and most of its value is in the two conjoint experiments, the comparison of beliefs with actual data (Section 4.2), and the belief-updating experiment (Section 5). | **skim**: The conjoint results in Tables 3 and 4, the beliefs comparison in Table 5, and the evidence-updating experiment in Table 7 carry the value, and the rest is setup and background. | **skim**: The paper is a large but straightforward survey experiment; the abstract, results tables, and conclusion carry most of the value, while the conceptual framing and limitations are standard. |
| Headline | In a conjoint experiment, a vocational (TVET) project was 13 percent more likely to be chosen than an IT project, while foundational literacy projects got no premium, so officials valued TVET at roughly $10 million more per project.<br>“Thus officials are roughly indifferent between $30 million in funding for a TVET project and $40 million for a project on assessment, foundational literacy, school construction, or IT.” | Senior education officials in 35 countries put foundational literacy below vocational education and socialization, and they think 47 percent of 10-year-olds can read when the data say about 25 percent.<br>“Specifically, policymakers guess that on average 47 percent of 10 year olds in their country can read, compared with World Bank estimates based on actual assessment data of just 23 percent.” | Officials estimated that 47 percent of 10-year-olds in their country could read, compared with a World Bank estimate of 23 percent, and they gave lower priority to foundational literacy than to vocational education and socialization.<br>“Specifically, policymakers guess that on average 47 percent of 10 year olds in their country can read, compared with World Bank estimates based on actual assessment data of just 23 percent.” |
| Headings kept | 22 of 22 | 19 of 19 | 19 of 19 |
| Units | 1. Problem and contributions (pp. 1–2)<br>2. Survey sample and respondents (pp. 2–3)<br>3. Measuring preferences over aid projects (pp. 3–4)<br>4. Different goals for education (pp. 4–5)<br>5. Beliefs about the state of education (pp. 5–7)<br>6. Correlates of individual preferences (pp. 7–7)<br>7. Experiment on updating beliefs (pp. 7–8)<br>8. Implications, limits and future research (pp. 8–9)<br>9. Back matter (pp. 9–10) | 1. Motivation and overview (pp. 1–2)<br>2. Survey data and sample (pp. 2–3)<br>3. Measuring preferences (pp. 3–4)<br>4. Objectives and beliefs behind preferences (pp. 4–7)<br>5. Correlates of preferences (pp. 7–7)<br>6. Information experiment (pp. 7–8)<br>7. Conclusion, limits and back matter (pp. 8–10) | 1. The policy-priority gap (pp. 1–2)<br>2. Survey design and respondents (pp. 2–3)<br>3. Measuring spending priorities (pp. 3–4)<br>4. Educational objectives and trade-offs (pp. 4–5)<br>5. Beliefs about learning levels and remedies (pp. 5–6)<br>6. Correlates of individual preferences (pp. 7–7)<br>7. How evidence changes beliefs (pp. 7–8)<br>8. Implications, limits, and future work (pp. 8–9)<br>9. Article administration and resources (pp. 9–9)<br>10. References (pp. 9–10) |

### Oil Price Shocks and Inflation (copy 78, 27 pages)

| | opus | sonnet | deepseek |
|---|---|---|---|
| Thesis | Oil and gasoline price shocks cause only a brief jump in headline inflation, with little effect on core inflation or long-run inflation expectations, so they did not cause the sustained inflation of the 1970s or of recent years. | Oil and gasoline price shocks cause only a short-lived blip in headline inflation, leave core inflation and long-run inflation expectations largely unchanged, and did not cause the persistent inflation of the 1970s. | Oil price shocks did not cause the high, sustained inflation of the 1970s, and in recent decades they have only a small, temporary effect on inflation. |
| Type | empirical | position | survey |
| Judgment | **glance**: This is a short slide deck that summarizes the author's earlier papers, so the take-away points and a few response charts carry all of its value. | **glance**: This is a short slide deck summarizing the author's earlier research, so the thesis and take-away slide give most of the value, and the papers cited hold the details. | **skim**: This is a compact slide-deck synthesis; the motivation, key empirical-response slides, and take-away points carry the argument. |
| Headline | A 10% gasoline price shock raises annualized U.S. headline CPI inflation by about 2.5 percentage points on impact, but the effect fades within about two months and core inflation barely moves.<br>“A one-time oil price shock causes a blip in the headline inflation rate and has negligible effects on core inflation” | A 10% gasoline price shock raises U.S. headline CPI inflation by about 2.5 points (annualized) on impact, and the effect fades within about two months, with near-zero effects on core inflation and long-run inflation expectations.<br>“A one-time oil price shock causes a blip in the headline inflation rate and has negligible effects on core inflation” | One-time oil price shocks raise headline inflation only briefly and have negligible effects on core inflation.<br>“A one-time oil price shock causes a blip in the headline inflation rate and has negligible effects on core inflation” |
| Headings kept | 16 of 16 | 16 of 16 | 16 of 16 |
| Units | 1. Challenging the traditional 1970s story (pp. 2–6)<br>2. How oil prices could reach inflation (pp. 7–12)<br>3. U.S. baseline model and inflation results (pp. 13–16)<br>4. Stability of responses over time (pp. 17–19)<br>5. Effects on inflation expectations (pp. 20–23)<br>6. International evidence (pp. 24–26)<br>7. Conclusions (pp. 27–27) | 1. Motivation and the traditional view (pp. 2–6)<br>2. Channels and prior literature (pp. 7–12)<br>3. Baseline U.S. model and inflation results (pp. 13–19)<br>4. Inflation expectations (pp. 20–23)<br>5. International evidence and conclusions (pp. 24–27) | 1. Reframing the oil-inflation link (pp. 2–6)<br>2. Transmission channels and prior literature (pp. 7–12)<br>3. Baseline U.S. model and historical persistence (pp. 13–19)<br>4. Household inflation expectations (pp. 20–23)<br>5. International consumer energy evidence (pp. 24–26)<br>6. Main take-away points (pp. 27–27) |

### The China Syndrome: Local Labor Market Effects of Import Competition in the United States (copy 5, 48 pages)

| | opus | sonnet | deepseek |
|---|---|---|---|
| Thesis | Rising imports from China between 1990 and 2007 caused US local labor markets with exposed manufacturing industries to lose jobs and wages and to draw more government benefits, with almost no offsetting migration. | Rising Chinese import competition from 1990 to 2007 caused job losses, lower wages outside manufacturing, lower household incomes and higher government transfer payments in the US local labor markets most exposed to it. | Rising Chinese import competition harmed US local labor markets exposed through manufacturing specialization, reducing manufacturing employment and wages while raising unemployment, nonparticipation, and transfer benefit use. |
| Type | empirical | empirical | empirical |
| Judgment | **read**: This is the foundational paper behind the 'China shock' literature, and its exposure measure and instrument design (the shift-share approach using other rich countries' imports) need to be followed step by step to understand the many later papers that build on it. | **read**: It is a foundational trade and labor paper whose identification strategy, robustness checks and welfare estimates build on each other, so the core sections reward careful reading. | **read**: It is an influential empirical benchmark whose local-labor-market design, instrument, and magnitudes are widely cited, so its method and main results matter. |
| Headline | Each $1,000 rise in Chinese imports per worker over a decade cuts a local area's manufacturing employment share of the working-age population by about 0.6 percentage points. Counting only the supply-driven part of the import growth, Chinese competition explains about 21 percent of the 1990–2007 fall in US manufacturing employment, roughly 1.5 million jobs.<br>“Hence, we estimate that rising exposure to Chinese import competition explains 33 percent of the US manufacturing employment decline between 1990 and 2000, 55 percent of the decline between 2000 and 2007, and 44 percent of the decline for the full 1990 through 2007 period.” | US local labor markets more exposed to Chinese imports saw larger drops in manufacturing employment (about 0.6 percentage points of working-age population per $1,000 of added import exposure per worker), and import competition explains about 21 percent of the 1990-2007 fall in US manufacturing employment.<br>“In our main specification, import competition explains one-quarter of the contemporaneous aggregate decline in US manufacturing employment.” | Rising Chinese import competition explains one-quarter of the aggregate decline in US manufacturing employment.<br>“In our main specification, import competition explains one-quarter of the contemporaneous aggregate decline in US manufacturing employment.” |
| Headings kept | 21 of 21 | 19 of 19 | 21 of 21 |
| Units | 1. Motivation, model and identification strategy (pp. 1–11)<br>2. Data and exposure measures (pp. 11–13)<br>3. Main effect on manufacturing jobs (pp. 13–21)<br>4. Broader local labor market effects (pp. 21–28)<br>5. Transfer payments and household income (pp. 28–31)<br>6. Robustness to alternative exposure measures (pp. 31–35)<br>7. Welfare costs and conclusion (pp. 35–39)<br>8. Appendix and references (pp. 40–48) | 1. Theory, identification and data (pp. 5–12)<br>2. Manufacturing employment effects (pp. 13–21)<br>3. Wider local labor market effects (pp. 21–28)<br>4. Transfers and household income (pp. 28–31)<br>5. Alternative exposure measures (pp. 31–35)<br>6. Efficiency losses and conclusion (pp. 35–39)<br>7. Appendix and references (pp. 40–48) | 1. Problem framing and identification strategy (pp. 5–10)<br>2. Data construction and exposure measurement (pp. 11–13)<br>3. Main effects on manufacturing employment (pp. 13–21)<br>4. Broader local labor market adjustment (pp. 21–28)<br>5. Transfers and household earnings (pp. 28–31)<br>6. Robustness to alternative trade measures (pp. 31–35)<br>7. Medium-run efficiency losses (pp. 35–38)<br>8. Summary and implications (pp. 38–39)<br>9. Supporting descriptive tables (pp. 40–43)<br>10. Appendix decomposition and gravity method (pp. 43–45)<br>11. Cited prior literature (pp. 46–48) |

### Training Language Models to Follow Instructions with Human Feedback (copy 104, 68 pages)

| | opus | sonnet | deepseek |
|---|---|---|---|
| Thesis | Fine-tuning GPT-3 on human demonstrations and then on human rankings with reinforcement learning (RLHF) produces models, called InstructGPT, that follow user instructions much better than far larger GPT-3 models. | Fine-tuning GPT-3 with human demonstrations and human preference rankings (RLHF) makes it follow user instructions better, more truthfully and less toxically, at a small cost on public benchmarks that can be largely fixed. | Fine-tuning a large language model with human demonstrations and preference rankings makes it follow user instructions better, more truthfully, and with less toxic output than the base model. |
| Type | method | method | method |
| Judgment | **read**: This paper set out the now-standard three-step recipe for training instruction-following models (supervised fine-tuning, a reward model, then reinforcement learning), so its method, evaluation and limitations are worth following in full. | **read**: This is the foundational paper that set out the supervised fine-tuning, reward model and PPO recipe behind instruction-following chat models, so its method and caveats deserve a careful read. | **read**: This is a foundational paper for aligning language models with human feedback, so its three-step RLHF method and main results are worth following closely. |
| Headline | Human labelers preferred outputs from the 1.3B-parameter InstructGPT model over outputs from the 175B GPT-3, and preferred the 175B InstructGPT over the 175B GPT-3 85 ± 3% of the time.<br>“In human evaluations on our prompt distribution, outputs from the 1.3B parameter InstructGPT model are preferred to outputs from the 175B GPT-3, despite having 100x fewer parameters.” | Labelers prefer outputs from the 1.3B InstructGPT model over those from the 175B GPT-3, and prefer 175B InstructGPT over 175B GPT-3 85 ± 3% of the time.<br>“In human evaluations on our prompt distribution, outputs from the 1.3B parameter InstructGPT model are preferred to outputs from the 175B GPT-3, despite having 100x fewer parameters.” | The 1.3B InstructGPT model was preferred to the 175B GPT-3 in human evaluations despite having 100x fewer parameters.<br>“In human evaluations on our prompt distribution, outputs from the 1.3B parameter InstructGPT model are preferred to outputs from the 175B GPT-3, despite having 100x fewer parameters.” |
| Headings kept | 57 of 57 | 28 of 28 | 57 of 57 |
| Units | 1. x (pp. 1–4)<br>2. Prior work (pp. 4–5)<br>3. Method, data and evaluation setup (pp. 6–10)<br>4. Main human preference results (pp. 10–13)<br>5. Benchmark and qualitative results (pp. 13–17)<br>6. Discussion, limits and impacts (pp. 17–20)<br>7. Acknowledgements and references (pp. 21–25)<br>8. Data and labeler details (pp. 26–39)<br>9. Training and evaluation details (pp. 40–50)<br>10. Additional results and samples (pp. 51–68) | 1. Motivation, summary of results and related work (pp. 1–5)<br>2. Method, data and evaluation setup (pp. 6–10)<br>3. Results (pp. 10–16)<br>4. Discussion, limitations and impacts (pp. 17–20)<br>5. Acknowledgements and references (pp. 21–25)<br>6. Appendices (pp. 26–68) | 1. Problem and headline claim (pp. 1–4)<br>2. Where the method sits in prior work (pp. 4–6)<br>3. How the models were built (pp. 6–9)<br>4. Alignment criteria and API human evaluations (pp. 9–13)<br>5. Public benchmarks, safety results, and examples (pp. 13–17)<br>6. Implications, scope, and limits (pp. 17–20)<br>7. Credits and cited sources (pp. 21–25)<br>8. Prompt data and dataset composition (pp. 26–35)<br>9. Labeler recruitment and labeling process (pp. 36–40)<br>10. Model and training hyperparameters (pp. 40–43)<br>11. Automatic evaluation setup (pp. 44–50)<br>12. Additional results, ablations, and samples (pp. 51–68) |

