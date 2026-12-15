use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Parser, Subcommand};
use lysilogy::Store;
use lysilogy::api::{self, Db};
use lysilogy::config::{self, Config, KeyFile, Overrides};
use lysilogy::identify::Mismatch;
use lysilogy::ingest::{self, Options, Report};
use lysilogy::openalex::CITING_CAP;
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
    /// Count what the store holds.
    Stats,
    /// Serve the HTTP API and the built frontend.
    Serve,
}

/// Read-only connections beside the writer.
const READERS: usize = 4;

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
            let options = Options {
                library: config.library,
                cache: config.data.join("cache").join("openalex"),
                contact: config.openalex.contact_email,
                api_key: config.openalex.api_key_file.as_ref().map(KeyFile::read).transpose()?,
            };
            let started = Instant::now();
            let report = ingest::run(&mut store, &options).await?;
            print_report(&report);
            println!("wall time: {:.1} s", started.elapsed().as_secs_f64());
            println!();
            print_stats(&store.stats(CITING_CAP)?);
        }
        Command::Stats => print_stats(&open_store(&config.data)?.stats(CITING_CAP)?),
        Command::Serve => {
            std::fs::create_dir_all(&config.data)?;
            let db = Db::open(&config.data.join("graph.db"), READERS)?;
            let web = config.web.filter(|web| web.join("index.html").is_file());
            if web.is_none() {
                eprintln!("no built frontend found; serving the API only (run `npm run build` in web/)");
            }
            let served =
                api::Config { library: config.library, notes: config.notes, vimrc: config.vimrc, web };
            api::serve(config.bind, api::router(db, served)).await?;
        }
    }
    Ok(())
}

fn print_report(report: &Report) {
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
