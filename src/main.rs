use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use clap::{Parser, Subcommand};
use lysilogy::Store;
use lysilogy::api::{self, Db};
use lysilogy::config::{self, Config, KeyFile, Overrides};
use lysilogy::fields::{self, Clients, FieldsError, ModelAlias, Outcome, Runner};
use lysilogy::identify::Mismatch;
use lysilogy::ingest::{self, Options, Replay, Report};
use lysilogy::model::{CopyId, ProviderKind, Task, Usd};
use lysilogy::openalex::{CITING_CAP, OpenAlex};
use lysilogy::store::Stats;

#[derive(Parser)]
#[command(version, about = "A keyboard-first atlas and reader for research literatures")]
struct Cli {
    /// The config file [default: ~/.config/lysilogy/config.toml]
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(flatten)]
    overrides: Overrides,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Scan the library, extract new PDFs, and pull their works from OpenAlex.
    Ingest,
    /// Re-derive every work's OpenAlex values from the cached responses, with no request.
    Refresh {
        /// First ask OpenAlex again for each library work's record, for fresh citation
        /// counts (one free request per work, throttled; cached responses are replaced).
        #[arg(long)]
        fetch: bool,
    },
    /// Count what the store holds.
    Stats,
    /// Serve the HTTP API and the built frontend.
    Serve,
    /// Run model tasks on papers, and compare models.
    Fields {
        #[command(subcommand)]
        command: FieldsCommand,
    },
}

#[derive(Subcommand)]
enum FieldsCommand {
    /// Run one task on the named copies, or on every identified copy. A task that
    /// already succeeded with the same model and prompt is skipped.
    Run {
        #[arg(long)]
        task: Task,
        /// The model [default: the config file's [models] entry for the task, else opus]
        #[arg(long, value_enum)]
        model: Option<ModelAlias>,
        /// A copy ID; repeat for several.
        #[arg(long = "copy", required_unless_present = "all", conflicts_with = "all")]
        copies: Vec<i64>,
        /// Every extracted, identified copy.
        #[arg(long)]
        all: bool,
    },
    /// Run every task with its configured model on every identified copy, or on the
    /// named copies: Anthropic models through the Message Batches API at half price,
    /// others directly. Collects batches an earlier run left waiting first, and lists
    /// what the budget could not cover.
    Backfill {
        /// A copy ID; repeat for several.
        #[arg(long = "copy")]
        copies: Vec<i64>,
    },
    /// Run structure and glance with every model on a sample of papers spread by
    /// length, or on the named copies, and print the comparison as Markdown.
    Compare {
        #[arg(long, default_value_t = 8)]
        sample: usize,
        /// A copy ID; repeat for several. Overrides --sample.
        #[arg(long = "copy")]
        copies: Vec<i64>,
    },
}

/// Concurrent model calls.
const PARALLEL_CALLS: usize = 6;

/// Read-only connections beside the writer.
const READERS: usize = 4;

fn ingest_options(config: Config) -> Result<Options, Box<dyn std::error::Error>> {
    Ok(Options {
        library: config.library,
        cache: config.data.join("cache").join("openalex"),
        contact: config.openalex.contact_email,
        api_key: config.openalex.api_key_file.as_ref().map(KeyFile::read).transpose()?,
    })
}

fn open_store(data: &std::path::Path) -> Result<Store, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(data)?;
    Ok(Store::open(&data.join("graph.db"))?)
}

async fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    let path = match cli.config {
        Some(path) => path,
        None => config::default_path()?,
    };
    let config = Config::load(&path, cli.overrides)?;
    match cli.command {
        Command::Ingest => {
            let mut store = open_store(&config.data)?;
            let options = ingest_options(config)?;
            let started = Instant::now();
            let report = ingest::run(&mut store, &options).await?;
            print_report(&report);
            println!("wall time: {:.1} s", started.elapsed().as_secs_f64());
            println!();
            print_stats(&store.stats(CITING_CAP)?);
        }
        Command::Refresh { fetch } => {
            let mut store = open_store(&config.data)?;
            let options = ingest_options(config)?;
            if fetch {
                let client = OpenAlex::new(&options.cache, options.contact, options.api_key)?;
                let fetched = ingest::refetch_library(&store, &client).await?;
                let usage = client.usage();
                println!(
                    "refetched {fetched} library works: {} requests ({} retries), {} budget credits",
                    usage.requests, usage.retries, usage.credits
                );
            }
            print_replay(&ingest::refresh(&mut store, &options.cache)?);
        }
        Command::Stats => print_stats(&open_store(&config.data)?.stats(CITING_CAP)?),
        Command::Serve => {
            std::fs::create_dir_all(&config.data)?;
            let db = Db::open(&config.data.join("graph.db"), READERS)?;
            let field_runs = field_runs(&config)?;
            let web = config.web.filter(|web| web.join("index.html").is_file());
            if web.is_none() {
                eprintln!("no built frontend found; serving the API only (run `npm run build` in web/)");
            }
            let served = api::Config {
                library: config.library,
                notes: config.notes,
                vimrc: config.vimrc,
                web,
                models: config.models,
                field_runs,
            };
            api::serve(config.bind, api::router(db, served)).await?;
        }
        Command::Fields { command } => run_fields(command, config).await?,
    }
    Ok(())
}

/// Model clients from the configured key files; a key file that cannot be read leaves
/// its provider out.
fn clients(config: &Config, strict: bool) -> Result<Clients, Box<dyn std::error::Error>> {
    let read = |provider: &Option<config::Provider>| -> Result<_, Box<dyn std::error::Error>> {
        match provider.as_ref().map(|p| p.api_key_file.read()).transpose() {
            Ok(key) => Ok(key),
            Err(error) if !strict => {
                eprintln!("model calls through this provider are off: {error}");
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    };
    Ok(Clients::new(read(&config.providers.anthropic)?, read(&config.providers.openrouter)?)?)
}

/// What the server needs to run requested model tasks; none when no provider has a key
/// or the budget allows no spending.
fn field_runs(config: &Config) -> Result<Option<Arc<api::FieldRuns>>, Box<dyn std::error::Error>> {
    let configured = config.providers.anthropic.is_some() || config.providers.openrouter.is_some();
    if !configured || config.budget.max_usd == Usd::ZERO {
        return Ok(None);
    }
    let runner = Runner {
        store: Arc::new(Mutex::new(open_store(&config.data)?)),
        clients: Arc::new(clients(config, false)?),
        library: config.library.clone(),
        budget: config.budget.max_usd,
    };
    Ok(Some(Arc::new(api::FieldRuns::new(Arc::new(runner)))))
}

async fn run_fields(command: FieldsCommand, config: Config) -> Result<(), Box<dyn std::error::Error>> {
    let store = open_store(&config.data)?;
    let clients = clients(&config, true)?;
    let all = |store: &Store| -> Result<Vec<CopyId>, lysilogy::store::Error> {
        Ok(store.identified_copies()?.into_iter().map(|(id, _)| id).collect())
    };
    let (jobs, report_on, batched) = match command {
        FieldsCommand::Run { task, model, copies, all: every } => {
            let model = model.unwrap_or_else(|| config.models.for_task(task));
            let copies = if every { all(&store)? } else { copies.into_iter().map(CopyId).collect() };
            (copies.iter().map(|&copy| (copy, vec![(task, model)])).collect::<Vec<_>>(), None, Vec::new())
        }
        FieldsCommand::Backfill { copies } => {
            let copies =
                if copies.is_empty() { all(&store)? } else { copies.into_iter().map(CopyId).collect() };
            let plan = fields::TASKS.map(|task| (task, config.models.for_task(task)));
            let direct: Vec<_> =
                plan.into_iter().filter(|(_, model)| model.provider() != ProviderKind::Anthropic).collect();
            let batched = copies
                .iter()
                .flat_map(|&copy| {
                    plan.into_iter()
                        .filter(|(_, model)| model.provider() == ProviderKind::Anthropic)
                        .map(move |(task, model)| (copy, task, model))
                })
                .collect();
            (copies.iter().map(|&copy| (copy, direct.clone())).collect(), None, batched)
        }
        FieldsCommand::Compare { sample, copies } => {
            let copies = if copies.is_empty() {
                fields::spread_sample(store.identified_copies()?, sample)
            } else {
                copies.into_iter().map(CopyId).collect()
            };
            let plan: Vec<_> = ModelAlias::ALL
                .into_iter()
                .flat_map(|model| [(Task::Structure, model), (Task::Glance, model)])
                .collect();
            (copies.iter().map(|&copy| (copy, plan.clone())).collect(), Some(copies), Vec::new())
        }
    };
    let spent_before = store.model_spend()?;
    let store = Arc::new(Mutex::new(store));
    let runner = Arc::new(Runner {
        store: Arc::clone(&store),
        clients: Arc::new(clients),
        library: config.library,
        budget: config.budget.max_usd,
    });
    let started = Instant::now();
    if !batched.is_empty() {
        runner.collect_pending(&print_outcome).await?;
    }
    let (direct, unfunded) = tokio::join!(
        Arc::clone(&runner).run_jobs(jobs, PARALLEL_CALLS, print_outcome),
        runner.run_batched(batched, &print_outcome)
    );
    direct?;
    let unfunded = unfunded?;
    if !unfunded.is_empty() {
        eprintln!("the budget did not cover {} tasks:", unfunded.len());
        for (copy, task) in &unfunded {
            eprintln!("  copy {copy} {task}");
        }
    }
    let store = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let spent = store.model_spend()?;
    eprintln!(
        "wall time {:.0} s; this command spent {}, {} in all of budget {}",
        started.elapsed().as_secs_f64(),
        Usd::try_from(spent.get() - spent_before.get()).unwrap_or(Usd::ZERO),
        spent,
        config.budget.max_usd
    );
    if let Some(copies) = report_on {
        println!("{}", fields::report(&store, &copies, &ModelAlias::ALL)?);
    }
    Ok(())
}

fn print_outcome(outcome: Result<&Outcome, FieldsError>) {
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => return eprintln!("  error: {error}"),
    };
    let end = &outcome.end;
    let status = match &end.failure {
        None => format!("ok, kept {} of {}", end.admitted, end.admitted + end.dropped),
        Some((kind, error)) => format!("{kind}: {error}"),
    };
    let cost = end.cost.map_or_else(|| "cost unknown".to_owned(), |cost| format!("${:.4}", cost.get()));
    eprintln!(
        "  copy {:>4} {:<9} {:<8} run {:>4} {:>5.0} s {cost}  {status}",
        outcome.copy,
        outcome.task,
        outcome.model.name(),
        outcome.run,
        outcome.seconds
    );
}

fn print_report(report: &Report) {
    if let Some(replay) = &report.replay {
        print!("the OpenAlex mapping changed; ");
        print_replay(replay);
    }
    println!(
        "files: {} found, {} new, {} moved; {} extracted",
        report.files, report.added, report.moved, report.extracted
    );
    for (path, of) in &report.duplicates {
        println!("  duplicate, same content as {of}: {path}");
    }
    for path in &report.unreadable_names {
        println!("  skipped, name is not UTF-8: {}", path.display());
    }
    for (path, error) in &report.extract_failures {
        println!("  extraction failed: {path}: {error}");
    }
    println!("identified this run: {}", report.identified.len());
    for (path, by, title) in &report.identified {
        println!("  {by:<12} {path}\n               = {title}");
    }
    println!("unidentified this run: {}", report.unidentified.len());
    for (path, rejected) in &report.unidentified {
        match rejected {
            Some(rejected) => {
                let why = match rejected.mismatch {
                    Mismatch::Title => "title differs",
                    Mismatch::Authors => "no author on the page",
                };
                println!("  {path}\n      closest: {} ({why})", rejected.title);
            }
            None => println!("  {path}"),
        }
    }
    for (path, error) in &report.fetch_failures {
        println!("  OpenAlex failed: {path}: {error}");
    }
    let usage = report.usage;
    println!(
        "OpenAlex: {} requests ({} retries), {} cached responses, {} budget credits",
        usage.requests, usage.retries, usage.cache_hits, usage.credits
    );
    for (phase, took) in &report.phases {
        println!("  {phase}: {:.1} s", took.as_secs_f64());
    }
}

fn print_replay(replay: &Replay) {
    println!(
        "replayed {} cached responses ({} without works): {} records, {} works in the graph written, \
         {} only in the cache left out; {} rows written in {:.1} s",
        replay.files,
        replay.files_without_works,
        replay.records,
        replay.works,
        replay.not_in_graph,
        replay.rows_written,
        replay.took.as_secs_f64()
    );
}

fn print_stats(stats: &Stats) {
    println!(
        "copies: {} PDF, {} EPUB (EPUBs are recorded, not extracted)",
        stats.pdf_copies, stats.epub_copies
    );
    println!("extracted: {} copies, {} pages, {} words", stats.extracted, stats.pages, stats.words);
    for (path, error) in &stats.extract_failures {
        println!("  extraction failed: {path}: {error}");
    }
    println!("identification:");
    for (by, count) in &stats.identified_by {
        println!("  {by:<12} {count}");
    }
    for path in &stats.unidentified {
        println!("    unidentified: {path}");
    }
    println!(
        "graph: {} works ({} in the library), {} people, {} venues, {} topics, {} citation edges",
        stats.works, stats.library_works, stats.people, stats.venues, stats.topics, stats.citations
    );
    println!(
        "citing works: at most the {CITING_CAP} most-cited per library work; {} library works have more in OpenAlex",
        stats.library_works_over_citing_cap
    );
}

#[tokio::main]
async fn main() -> ExitCode {
    match run(Cli::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
