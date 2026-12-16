//! `lysilogy-eval`: builds ground truth for model fields from arXiv LaTeX sources and
//! scores model calls against it. See `docs/evals.md`.

// Pixel and token counts here are far below the 2^23 where `f32` stops being exact.
#![allow(clippy::cast_precision_loss)]

mod build;
mod compile;
mod corpus;
mod geometry;
mod marks;
mod overlay;
mod pages;
mod raster;
mod refine;
mod report;
mod run;
mod score;
mod source;
mod tool;
mod truth;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use build::Built;
use compile::TexLive;
use corpus::{Arxiv, Corpus, PaperId, Split};
use lysilogy::config::{self, Config};
use lysilogy::fields::{Clients, Effort, ModelAlias};
use lysilogy::model::Rect;
use overlay::Outline;
use pages::Variant;
use run::{RunDir, Scope, Settings};
use truth::Truth;

#[derive(Parser)]
#[command(name = "lysilogy-eval", about = "Ground truth and scoring for Lysilogy's model fields")]
struct Cli {
    /// Where sources, PDFs, truth and runs are kept.
    #[arg(long, global = true, default_value = "~/.cache/lysilogy-eval")]
    root: PathBuf,
    /// The TeX Live tree papers are compiled with.
    #[arg(long, global = true, default_value = "~/.local/share/lysilogy-eval/texlive")]
    texlive: PathBuf,
    /// The list of papers in the corpus.
    #[arg(long, global = true, default_value = "eval/corpus.txt")]
    corpus: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print papers arXiv lists for a category and month, to add to the corpus list.
    Sample {
        /// An arXiv category such as cs.LG or econ.EM.
        category: String,
        /// The month papers were submitted in, as YYYY-MM.
        month: String,
        #[arg(long, default_value_t = 10)]
        count: u32,
        /// Skip this many of the month's newest papers first.
        #[arg(long, default_value_t = 0)]
        skip: u32,
    },
    /// Download the source of every paper in the corpus list that is not here yet.
    Fetch,
    /// Compile each fetched paper and derive its truth.
    Build {
        /// Only these papers.
        papers: Vec<PaperId>,
        /// How many papers compile at once.
        #[arg(long, default_value_t = 4)]
        parallel: usize,
    },
    /// Send a prompt for every paper of a split and keep the replies. A run can be
    /// stopped and started again; calls that succeeded are not sent twice.
    Run {
        /// The run's name. One name is one prompt and one set of settings.
        name: String,
        #[command(flatten)]
        request: RequestArgs,
        #[command(flatten)]
        papers: PaperArgs,
        /// The most this run may spend in all, in US dollars.
        #[arg(long)]
        max_usd: f64,
        /// How many calls are in flight at once.
        #[arg(long, default_value_t = 4)]
        parallel: usize,
    },
    /// Score a run against truth, and against another run with --against.
    Score {
        name: String,
        #[command(flatten)]
        papers: PaperArgs,
        /// A second run, compared on the papers both scored.
        #[arg(long)]
        against: Option<String>,
        /// How many of the lowest-scoring papers to list with their misses.
        #[arg(long, default_value_t = 5)]
        worst: usize,
        /// Grow every predicted box by this many points on each side before scoring.
        #[arg(long, default_value_t = 0.0)]
        pad: f32,
        /// Before padding, grow each edge of every predicted box that runs through ink
        /// to the white past it, by at most this many points.
        #[arg(long)]
        snap: Option<f32>,
    },
    /// Draw a paper's truth on its pages, with a run's predictions when one is named,
    /// and print the image paths. Truth bodies are red, captions blue, regions truth
    /// says nothing about grey; predicted bodies green, predicted captions orange.
    Show {
        paper: PaperId,
        #[arg(long)]
        run: Option<String>,
        /// Without a run: the condition to draw truth on.
        #[arg(long, value_enum, default_value = "clean")]
        variant: Variant,
    },
}

/// What a run sends.
#[derive(clap::Args)]
struct RequestArgs {
    #[arg(long, default_value = "prompts/system.md")]
    system: PathBuf,
    #[arg(long, default_value = "prompts/figures.md")]
    prompt: PathBuf,
    #[arg(long, default_value = "prompts/figures.schema.json")]
    schema: PathBuf,
    #[arg(long, value_enum, default_value = "clean")]
    variant: Variant,
    #[arg(long, value_enum, default_value = "medium")]
    effort: Effort,
    /// The most tokens a page image may cost; it sets the image's size. 1568 is the
    /// size a PDF's pages are shown at, 4784 the most the model takes.
    #[arg(long, default_value_t = 1568)]
    page_tokens: u32,
    /// Pages sent in one call; 0 sends the whole paper at once.
    #[arg(long, default_value_t = 0)]
    pages_per_call: u32,
    /// Instead of pages, send a crop around each figure this run found and ask for its
    /// boxes again; --page-tokens then sizes each crop.
    #[arg(long)]
    refine_from: Option<String>,
}

/// Which papers of the corpus a command covers.
#[derive(clap::Args)]
struct PaperArgs {
    /// Only these papers, whatever their split.
    #[arg(long = "paper")]
    only: Vec<PaperId>,
    #[arg(long, value_enum, default_value = "dev")]
    split: Split,
    /// At most this many papers, in the order of the corpus list.
    #[arg(long)]
    limit: Option<usize>,
}

type Failure = Box<dyn std::error::Error + Send + Sync>;

fn paper_list(cli: &Cli) -> Result<Vec<PaperId>, Failure> {
    let text =
        std::fs::read_to_string(&cli.corpus).map_err(|error| format!("{}: {error}", cli.corpus.display()))?;
    Ok(corpus::read_list(&text)?)
}

async fn sample(category: &str, month: &str, skip: u32, count: u32) -> Result<(), Failure> {
    let parsed =
        month.split_once('-').and_then(|(year, month)| Some((year.parse().ok()?, month.parse().ok()?)));
    let Some(month) = parsed.filter(|&(year, month): &(u32, u32)| year >= 1991 && (1..=12).contains(&month))
    else {
        return Err(format!("{month:?} is not a month such as 2024-03").into());
    };
    for id in Arxiv::new()?.listing(category, month, skip, count).await? {
        println!("{id}");
    }
    Ok(())
}

async fn fetch(corpus: &Corpus, papers: &[PaperId]) -> Result<(), Failure> {
    let mut arxiv = Arxiv::new()?;
    let mut fetched = 0;
    for id in papers {
        if arxiv.fetch(&corpus.paper(id)).await? {
            fetched += 1;
            println!("{id} fetched");
        }
    }
    println!("{fetched} fetched, {} already here", papers.len() - fetched);
    Ok(())
}

/// One line for a paper's build, and the key its outcome is counted under.
fn describe(built: &Built, truth: Option<&Truth>) -> (String, String) {
    match (built, truth) {
        (Built::Unusable { reason }, _) => (format!("unusable: {reason:?}"), format!("unusable: {reason:?}")),
        (Built::CompileFailed { error, .. }, _) => {
            (format!("compile failed: {error}"), "compile failed".to_owned())
        }
        (Built::Compiled { .. }, None) => ("compiled, no truth".to_owned(), "compiled, no truth".to_owned()),
        (Built::Compiled { tex_errors, .. }, Some(truth)) => {
            let line = format!(
                "{} objects on {} pages, {} ignored, {} issues, {tex_errors} TeX errors",
                truth.objects.len(),
                truth.pages.len(),
                truth.ignored.len(),
                truth.issues.len()
            );
            let key = if truth.complete() { "complete truth" } else { "truth with issues" };
            (line, key.to_owned())
        }
    }
}

async fn build_all(
    corpus: &Corpus,
    tex: TexLive,
    papers: Vec<PaperId>,
    parallel: usize,
) -> Result<(), Failure> {
    let (tex, permits) = (Arc::new(tex), Arc::new(Semaphore::new(parallel.max(1))));
    let mut set = JoinSet::new();
    for id in papers {
        let (paper, tex, permits) = (corpus.paper(&id), Arc::clone(&tex), Arc::clone(&permits));
        if !paper.eprint().exists() {
            println!("{id} not fetched");
            continue;
        }
        set.spawn(async move {
            let _permit = permits.acquire_owned().await;
            (id, build::build(&tex, &paper).await)
        });
    }
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    let mut issues: BTreeMap<String, u32> = BTreeMap::new();
    while let Some(done) = set.join_next().await {
        let (id, result) = done?;
        let (line, key) = match &result {
            Ok((built, truth)) => describe(built, truth.as_ref()),
            Err(error) => (format!("error: {error}"), "error".to_owned()),
        };
        println!("{id} {line}");
        *counts.entry(key).or_default() += 1;
        for issue in result.ok().and_then(|(_, truth)| truth).iter().flat_map(|truth| &truth.issues) {
            let name = serde_json::to_value(issue)
                .ok()
                .and_then(|value| Some(value.get("issue")?.as_str()?.to_owned()));
            *issues.entry(name.unwrap_or_default()).or_default() += 1;
        }
    }
    println!("\nPapers:");
    for (key, count) in &counts {
        println!("  {count:4}  {key}");
    }
    if !issues.is_empty() {
        println!("Issues:");
    }
    for (key, count) in &issues {
        println!("  {count:4}  {key}");
    }
    Ok(())
}

fn chosen(cli: &Cli, args: &PaperArgs) -> Result<Vec<PaperId>, Failure> {
    if !args.only.is_empty() {
        return Ok(args.only.clone());
    }
    let papers = paper_list(cli)?.into_iter().filter(|id| id.split() == args.split);
    Ok(papers.take(args.limit.unwrap_or(usize::MAX)).collect())
}

fn read(path: &std::path::Path) -> Result<String, Failure> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()).into())
}

async fn run_prompt(
    corpus: &Corpus,
    name: &str,
    request: &RequestArgs,
    papers: Vec<PaperId>,
    max_usd: f64,
    parallel: usize,
) -> Result<(), Failure> {
    let settings = Settings {
        model: ModelAlias::Sonnet.id().to_owned(),
        effort: request.effort,
        variant: request.variant,
        page_tokens: request.page_tokens,
        pages_per_call: request.pages_per_call,
        system: read(&request.system)?,
        prompt: read(&request.prompt)?,
        schema: serde_json::from_str(&read(&request.schema)?)?,
        refine_from: request.refine_from.clone(),
    };
    // The key comes from the file Lysilogy's own config names; it is never printed.
    let config = Config::load(&config::default_path()?, config::Overrides::default())?;
    let key = config
        .providers
        .anthropic
        .ok_or("the config file has no [providers.anthropic]")?
        .api_key_file
        .read()?;
    let clients = Arc::new(Clients::new(Some(key), None)?);
    println!("run {name} ({}), {} papers", settings.version(), papers.len());
    let scope = Scope { papers, max_usd, parallel };
    let (spent, held_back) = run::run(corpus, RunDir::of(corpus, name), settings, clients, scope).await?;
    println!("spent ${spent:.3} now");
    if held_back > 0 {
        println!("{held_back} calls not sent: they would pass --max-usd {max_usd}");
    }
    Ok(())
}

fn score_run(
    corpus: &Corpus,
    name: &str,
    papers: &[PaperId],
    against: Option<&str>,
    worst: usize,
    adjust: report::Adjust,
) -> Result<(), Failure> {
    let run = RunDir::of(corpus, name);
    let report = report::assemble(corpus, &run, papers, adjust)?;
    print!("{}", report.text(worst));
    build::write_json(&run.dir.join("score.json"), &report)?;
    if let Some(other) = against {
        let other = report::assemble(corpus, &RunDir::of(corpus, other), papers, adjust)?;
        print!("\n{}", report.against(&other));
    }
    Ok(())
}

async fn show(corpus: &Corpus, id: &PaperId, run: Option<&str>, variant: Variant) -> Result<(), Failure> {
    let paper = corpus.paper(id);
    let truth: Truth =
        build::read_json(&paper.truth())?.ok_or_else(|| format!("{id} has no truth; run build first"))?;
    let (images, predicted) = match run {
        None => (pages::render(&paper, &truth.pages, variant, 1568).await?, Vec::new()),
        Some(name) => {
            let run = RunDir::of(corpus, name);
            let own = run.calls()?;
            let own: Vec<&run::Call> = own.iter().filter(|call| call.paper == *id).collect();
            // A refine run draws on its base run's pages.
            let base = match run.settings()?.and_then(|settings| settings.refine_from) {
                Some(base) => Some(RunDir::of(corpus, &base).calls()?),
                None => None,
            };
            let pages: Vec<&run::Call> = match &base {
                Some(base) => base.iter().filter(|call| call.paper == *id).collect(),
                None => own.clone(),
            };
            let mut predicted = run::predictions(&pages, &truth);
            if base.is_some() {
                predicted = run::refined(predicted, &own);
            }
            (pages.iter().flat_map(|call| call.pages.clone()).collect(), predicted.predictions)
        }
    };
    let placed = run::placed(&truth, &images.iter().collect::<Vec<_>>())
        .ok_or("this paper's position records are broken")?;
    let into = paper.dir.join("overlay").join(run.unwrap_or(variant.as_str()));
    for image in &images {
        let Some(&size) = truth.pages.get(image.page.index() as usize) else { continue };
        let scale = image.width as f32 / size.width;
        let pixels = |bounds: Rect| geometry::scaled(bounds, scale);
        let mut outlines = Vec::new();
        for object in truth.objects.iter().filter(|object| object.page == image.page) {
            outlines.push(Outline { bounds: pixels(image.place(object.body, size)), colour: "red" });
            outlines.push(Outline { bounds: pixels(image.place(object.caption_box, size)), colour: "blue" });
        }
        for (_, bounds) in placed.ignored.iter().filter(|(page, _)| *page == image.page) {
            outlines.push(Outline { bounds: pixels(*bounds), colour: "gray50" });
        }
        for prediction in predicted.iter().filter(|prediction| prediction.page == image.page) {
            outlines.push(Outline { bounds: pixels(prediction.body), colour: "green" });
            if let Some(caption) = prediction.caption_box {
                outlines.push(Outline { bounds: pixels(caption), colour: "orange" });
            }
        }
        if outlines.is_empty() {
            continue;
        }
        let path = into.join(format!("page-{}.png", image.page));
        overlay::draw(&image.path, &outlines, &path).await?;
        println!("{}", path.display());
    }
    for issue in &truth.issues {
        println!("issue: {}", serde_json::to_string(issue)?);
    }
    Ok(())
}

async fn run(cli: Cli) -> Result<(), Failure> {
    let corpus = Corpus { root: corpus::expand_home(&cli.root) };
    match &cli.command {
        Command::Sample { category, month, count, skip } => sample(category, month, *skip, *count).await,
        Command::Fetch => fetch(&corpus, &paper_list(&cli)?).await,
        Command::Build { papers, parallel } => {
            let root = corpus::expand_home(&cli.texlive);
            let tex = TexLive::at(&root)
                .map_err(|error| format!("no TeX Live tree at {}: {error}", root.display()))?;
            let papers = if papers.is_empty() { paper_list(&cli)? } else { papers.clone() };
            build_all(&corpus, tex, papers, *parallel).await
        }
        Command::Run { name, request, papers, max_usd, parallel } => {
            run_prompt(&corpus, name, request, chosen(&cli, papers)?, *max_usd, *parallel).await
        }
        Command::Score { name, papers, against, worst, pad, snap } => {
            let adjust = report::Adjust { pad: *pad, snap: *snap };
            score_run(&corpus, name, &chosen(&cli, papers)?, against.as_deref(), *worst, adjust)
        }
        Command::Show { paper, run, variant } => show(&corpus, paper, run.as_deref(), *variant).await,
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lysilogy-eval: {error}");
            ExitCode::FAILURE
        }
    }
}
