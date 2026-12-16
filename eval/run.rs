//! A run: one prompt and one set of request settings, sent for every paper of a split,
//! with each call's reply kept on disk. A run is resumable, a finished call is never
//! paid for twice, and scoring reads only what the run wrote.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine;
use lysilogy::fields::{Clients, Document, Effort, ModelAlias, PageImage, Request};
use lysilogy::model::{PageNumber, Rect};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::build::{self, BuildError};
use crate::corpus::{Corpus, PaperId};
use crate::geometry::rect;
use crate::marks::Kind;
use crate::pages::{self, Rendered, Variant};
use crate::refine::{self, Crop};
use crate::score::{Prediction, Target};
use crate::tool::ToolError;
use crate::truth::{Issue, Truth};

/// Sonnet 5.5's list price for input, in dollars per million tokens, for the estimate
/// that guards the run's budget. The cost recorded for a call is what the reply billed.
const INPUT_USD_PER_MTOK: f64 = 2.0 * 1.25;
/// An allowance for a call's output in the same estimate, for each page sent: about
/// 300 output tokens, twice what the first runs used.
const OUTPUT_ALLOWANCE_USD: f64 = 0.003;

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Build(#[from] BuildError),
    #[error(transparent)]
    Tool(#[from] ToolError),
    #[error("could not read or write {}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
    #[error("run {name:?} was started with other settings; give this prompt a new run name")]
    SettingsChanged { name: String },
    #[error("could not read a page image to snap boxes on: {0}")]
    Snap(String),
    #[error("a call's task panicked or was cancelled: {0}")]
    Join(#[from] tokio::task::JoinError),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> RunError + '_ {
    move |source| RunError::Io { path: path.to_owned(), source }
}

/// Everything that decides what a call sends. Two runs with equal settings are the
/// same experiment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub model: String,
    pub effort: Effort,
    pub variant: Variant,
    /// The most tokens one page image may cost, which fixes its size.
    pub page_tokens: u32,
    /// Pages sent in one call; 0 sends the whole paper at once.
    pub pages_per_call: u32,
    pub system: String,
    pub prompt: String,
    pub schema: serde_json::Value,
    /// For a refine run: the run whose figures are cropped and asked about again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refine_from: Option<String>,
}

impl Settings {
    /// The first 12 hex digits of a hash of the settings, to tell runs apart in reports.
    #[must_use]
    pub fn version(&self) -> String {
        let text = serde_json::to_string(self).unwrap_or_default();
        crate::compile::hex(&Sha256::digest(text)[..6])
    }
}

/// One call as the run recorded it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub paper: PaperId,
    /// The page images sent, in order.
    pub pages: Vec<Rendered>,
    pub seconds: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_usd: f64,
    /// The reply's JSON, or why there is none.
    pub output: Result<String, String>,
    /// For a refine run: where the one image sent lies on its page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Crop>,
}

/// What a call is for: a paper, its first page, and in a refine run the figure.
type CallKey = (PaperId, Option<PageNumber>, Option<String>);

impl Call {
    fn key(&self) -> CallKey {
        (
            self.paper.clone(),
            self.pages.first().map(|page| page.page),
            self.crop.as_ref().map(|crop| crop.label.clone()),
        )
    }
}

/// A run's directory: `settings.json` and `calls.jsonl`.
pub struct RunDir {
    pub name: String,
    pub dir: PathBuf,
}

impl RunDir {
    #[must_use]
    pub fn of(corpus: &Corpus, name: &str) -> Self {
        Self { name: name.to_owned(), dir: corpus.run(name) }
    }

    fn calls_path(&self) -> PathBuf {
        self.dir.join("calls.jsonl")
    }

    pub fn settings(&self) -> Result<Option<Settings>, RunError> {
        Ok(build::read_json(&self.dir.join("settings.json"))?)
    }

    /// Every recorded call; a later record of the same paper and pages replaces an
    /// earlier one, so a failed call that was run again counts once.
    pub fn calls(&self) -> Result<Vec<Call>, RunError> {
        let path = self.calls_path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(io(&path)(error)),
        };
        let mut latest: BTreeMap<CallKey, Call> = BTreeMap::new();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let call: Call = serde_json::from_str(line)
                .map_err(|source| BuildError::Json { path: path.clone(), source })?;
            latest.insert(call.key(), call);
        }
        Ok(latest.into_values().collect())
    }

    /// Appends one record as one write, one call at a time: calls finish concurrently,
    /// and `writeln!` may split a line into several writes that interleave.
    fn append(&self, call: &Call) -> Result<(), RunError> {
        static APPENDING: Mutex<()> = Mutex::new(());
        let path = self.calls_path();
        let mut line =
            serde_json::to_string(call).map_err(|source| BuildError::Json { path: path.clone(), source })?;
        line.push('\n');
        let _turn = APPENDING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut file =
            std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(io(&path))?;
        file.write_all(line.as_bytes()).map_err(io(&path))
    }
}

/// Which papers a run covers.
pub struct Scope {
    pub papers: Vec<PaperId>,
    pub max_usd: f64,
    pub parallel: usize,
}

fn chunks(pages: Vec<Rendered>, per_call: u32) -> Vec<Vec<Rendered>> {
    if per_call == 0 {
        return vec![pages];
    }
    pages.chunks(per_call as usize).map(<[Rendered]>::to_vec).collect()
}

fn estimate(pages: &[Rendered]) -> f64 {
    let tokens: u64 =
        pages.iter().map(|page| u64::from(page.width.div_ceil(28) * page.height.div_ceil(28))).sum();
    #[allow(clippy::cast_precision_loss)]
    let input = tokens as f64 * INPUT_USD_PER_MTOK / 1e6;
    input + OUTPUT_ALLOWANCE_USD * pages.len() as f64
}

fn load(pages: &[Rendered]) -> Result<Document, RunError> {
    let images = pages.iter().map(|page| {
        let bytes = std::fs::read(&page.path).map_err(io(&page.path))?;
        Ok(PageImage {
            page: page.page,
            width: page.width,
            height: page.height,
            media_type: page.media_type(),
            base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        })
    });
    Ok(Document::Pages(images.collect::<Result<_, RunError>>()?))
}

/// One call to send: the images, and for a refine run the crop they show.
struct Job {
    paper: PaperId,
    pages: Vec<Rendered>,
    crop: Option<Crop>,
}

impl Job {
    fn key(&self) -> CallKey {
        (
            self.paper.clone(),
            self.pages.first().map(|page| page.page),
            self.crop.as_ref().map(|crop| crop.label.clone()),
        )
    }
}

/// Sends one call and records what came back; a failed call is a record, not an error.
async fn send(clients: &Clients, settings: &Settings, model: ModelAlias, job: Job) -> Result<Call, RunError> {
    let Job { paper, pages, crop } = job;
    let document = load(&pages)?;
    let instructions = match (&crop, pages.first()) {
        (Some(crop), Some(image)) => refine::instructions(&settings.prompt, &crop.label, image.page),
        _ => settings.prompt.clone(),
    };
    let request = Request {
        model,
        system: &settings.system,
        document: &document,
        instructions: &instructions,
        schema_name: "figures",
        schema: &settings.schema,
        effort: settings.effort,
    };
    let started = std::time::Instant::now();
    let reply = clients.complete(&request).await;
    let mut call = Call {
        paper,
        pages,
        seconds: started.elapsed().as_secs_f64(),
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        cost_usd: 0.0,
        output: Err(String::new()),
        crop,
    };
    match reply {
        Err(error) => call.output = Err(error.to_string()),
        Ok(reply) => {
            call.input_tokens = reply.usage.input_tokens;
            call.output_tokens = reply.usage.output_tokens;
            call.cache_read_tokens = reply.usage.cache_read_tokens;
            call.cache_write_tokens = reply.usage.cache_write_tokens;
            call.cost_usd = reply.cost.map_or(0.0, lysilogy::model::Usd::get);
            call.output = reply.output.map_err(|(failure, why)| format!("{failure:?}: {why}"));
        }
    }
    Ok(call)
}

/// Sends every call of the run that has not succeeded yet, as far as the budget goes.
/// Returns the dollars spent by this invocation and how many calls the budget held back.
pub async fn run(
    corpus: &Corpus,
    run: RunDir,
    settings: Settings,
    clients: Arc<Clients>,
    scope: Scope,
) -> Result<(f64, u32), RunError> {
    std::fs::create_dir_all(&run.dir).map_err(io(&run.dir))?;
    match run.settings()? {
        Some(known) if known != settings => return Err(RunError::SettingsChanged { name: run.name }),
        Some(_) => {}
        None => build::write_json(&run.dir.join("settings.json"), &settings)?,
    }
    let recorded = run.calls()?;
    let done: BTreeSet<CallKey> = recorded.iter().filter(|call| call.output.is_ok()).map(Call::key).collect();
    let base = match &settings.refine_from {
        Some(name) => Some(RunDir::of(corpus, name).calls()?),
        None => None,
    };
    let spent_before: f64 = recorded.iter().map(|call| call.cost_usd).sum();
    let model = ModelAlias::from_id(&settings.model).unwrap_or(ModelAlias::Sonnet);
    let (run, settings) = (Arc::new(run), Arc::new(settings));
    let permits = Arc::new(Semaphore::new(scope.parallel.max(1)));
    // Dollars committed: what earlier calls cost plus the estimate of each call in flight.
    let committed = Arc::new(Mutex::new(spent_before));
    let mut set = JoinSet::new();
    let mut held_back = 0;
    for id in scope.papers {
        let paper = corpus.paper(&id);
        let Some(truth): Option<Truth> = build::read_json(&paper.truth())? else { continue };
        let jobs = match &base {
            None => {
                let rendered =
                    pages::render(&paper, &truth.pages, settings.variant, settings.page_tokens).await?;
                chunks(rendered, settings.pages_per_call)
                    .into_iter()
                    .map(|pages| Job { paper: id.clone(), pages, crop: None })
                    .collect()
            }
            Some(base) => crops(&paper, base, &truth, settings.page_tokens).await?,
        };
        for job in jobs {
            if job.pages.is_empty() || done.contains(&job.key()) {
                continue;
            }
            let estimate = estimate(&job.pages);
            {
                let mut committed = committed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if *committed + estimate > scope.max_usd {
                    held_back += 1;
                    continue;
                }
                *committed += estimate;
            }
            let (run, settings, clients, permits, committed) = (
                Arc::clone(&run),
                Arc::clone(&settings),
                Arc::clone(&clients),
                Arc::clone(&permits),
                Arc::clone(&committed),
            );
            set.spawn(async move {
                let _permit = permits.acquire_owned().await;
                let call = send(&clients, &settings, model, job).await?;
                *committed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) +=
                    call.cost_usd - estimate;
                run.append(&call)?;
                Ok::<Call, RunError>(call)
            });
        }
    }
    let mut spent = 0.0;
    while let Some(done) = set.join_next().await {
        let call = done??;
        spent += call.cost_usd;
        let pages = match (call.pages.first(), call.pages.last(), &call.crop) {
            (Some(first), _, Some(crop)) => format!("page {} {}", first.page, crop.label),
            (Some(first), Some(last), None) => format!("pages {}-{}", first.page, last.page),
            _ => String::new(),
        };
        let outcome = match &call.output {
            Ok(_) => "ok".to_owned(),
            Err(why) => format!("FAILED {}", why.chars().take(160).collect::<String>()),
        };
        println!("{} {pages}: {outcome}, ${:.4}, {:.0} s", call.paper, call.cost_usd, call.seconds);
    }
    Ok((spent, held_back))
}

/// The crops a refine run sends for one paper: one per figure the base run found.
async fn crops(
    paper: &crate::corpus::PaperDir,
    base: &[Call],
    truth: &Truth,
    max_tokens: u32,
) -> Result<Vec<Job>, RunError> {
    let calls: Vec<&Call> = base.iter().filter(|call| call.paper == paper.id).collect();
    let found = predictions(&calls, truth).predictions;
    let dir = paper.pages("crops");
    let mut jobs = Vec::new();
    let mut seen = BTreeSet::new();
    for prediction in &found {
        // Two figures reported with one label on one page cannot be told apart later.
        if !seen.insert((prediction.page, prediction.label.clone())) {
            continue;
        }
        let Some(&size) = truth.pages.get(prediction.page.index() as usize) else { continue };
        let (image, crop) = refine::render(paper, &dir, prediction, size, max_tokens).await?;
        jobs.push(Job { paper: paper.id.clone(), pages: vec![image], crop: Some(crop) });
    }
    Ok(jobs)
}

/// The refined predictions of a refine run's calls for one paper, applied to the base
/// run's predictions.
#[must_use]
pub fn refined(base: PaperPredictions, calls: &[&Call]) -> PaperPredictions {
    let mut paper = base;
    let replies: Vec<(PageNumber, Crop, Option<refine::RefineReply>)> = calls
        .iter()
        .filter_map(|call| {
            let crop = call.crop.clone()?;
            let reply = call.output.as_ref().ok().and_then(|output| serde_json::from_str(output).ok());
            Some((call.pages.first()?.page, crop, reply))
        })
        .collect();
    refine::apply(&mut paper.predictions, &replies);
    paper
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FiguresReply {
    figures: Vec<FigureReply>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FigureReply {
    page: u32,
    kind: Kind,
    label: String,
    #[serde(rename = "box")]
    bounds: BoxReply,
    /// Asked for from the third figures prompt on.
    #[serde(default)]
    caption_box: Option<BoxReply>,
    caption: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct BoxReply {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

/// What one paper's calls predicted, in page points in the frame of the images sent.
#[derive(Debug, Default)]
pub struct PaperPredictions {
    pub predictions: Vec<Prediction>,
    /// Figures reported on a page the call did not hold, or with a box that has no area.
    pub unusable: u32,
    /// Calls that failed or whose reply did not parse.
    pub failed_calls: u32,
}

/// Reads the predictions out of a paper's calls.
#[must_use]
pub fn predictions(calls: &[&Call], truth: &Truth) -> PaperPredictions {
    let mut paper = PaperPredictions::default();
    for call in calls {
        let reply =
            call.output.as_ref().ok().and_then(|output| serde_json::from_str::<FiguresReply>(output).ok());
        let Some(reply) = reply else {
            paper.failed_calls += 1;
            continue;
        };
        for figure in reply.figures {
            let image = call.pages.iter().find(|image| image.page.get() == figure.page);
            let size = truth.pages.get(figure.page.saturating_sub(1) as usize);
            let BoxReply { x1, y1, x2, y2 } = figure.bounds;
            let (Some(image), Some(&size), true) = (image, size, x2 > x1 && y2 > y1) else {
                paper.unusable += 1;
                continue;
            };
            let caption_box = figure
                .caption_box
                .filter(|bounds| bounds.x2 > bounds.x1 && bounds.y2 > bounds.y1)
                .map(|BoxReply { x1, y1, x2, y2 }| image.points(rect(x1, y1, x2, y2), size));
            paper.predictions.push(Prediction {
                page: image.page,
                kind: figure.kind,
                label: figure.label,
                body: image.points(rect(x1, y1, x2, y2), size),
                caption_box,
                caption: figure.caption,
            });
        }
    }
    paper
}

/// A paper's truth as the run's images show it.
pub struct Placed {
    pub targets: Vec<Target>,
    pub ignored: Vec<(PageNumber, Rect)>,
    /// Pages whose truth is incomplete.
    pub skip: BTreeSet<PageNumber>,
    /// Each page's word boxes.
    pub words: BTreeMap<PageNumber, Vec<Rect>>,
}

/// Places a paper's truth in the frame of the images a run sent; `None` when the
/// paper's position records were broken, so no page of it can be trusted.
#[must_use]
pub fn placed(truth: &Truth, images: &[&Rendered]) -> Option<Placed> {
    let place = |page: PageNumber, bounds: Rect| {
        let image = images.iter().find(|image| image.page == page)?;
        Some(image.place(bounds, *truth.pages.get(page.index() as usize)?))
    };
    let mut skip = BTreeSet::new();
    for issue in &truth.issues {
        match issue {
            Issue::BrokenRecords { .. } => return None,
            Issue::StrayCaption { page }
            | Issue::Captions { page, .. }
            | Issue::MissingPage { page }
            | Issue::Blank { page, .. }
            | Issue::Overflow { page, .. }
            | Issue::Label { page, .. } => {
                skip.insert(*page);
            }
        }
    }
    let targets = truth
        .objects
        .iter()
        .filter_map(|object| {
            Some(Target {
                page: object.page,
                kind: object.kind,
                label: object.label.clone(),
                body: place(object.page, object.body)?,
                caption_box: place(object.page, object.caption_box)?,
                caption: object.caption.clone(),
            })
        })
        .collect();
    let ignored = truth
        .ignored
        .iter()
        .filter_map(|region| Some((region.page, place(region.page, region.bounds)?)))
        .collect();
    let words = images
        .iter()
        .map(|image| {
            let page = truth.words.get(image.page.index() as usize).map_or(&[][..], Vec::as_slice);
            (image.page, page.iter().filter_map(|&word| place(image.page, word)).collect())
        })
        .collect();
    Some(Placed { targets, ignored, skip, words })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::truth::{Object, PageSize};

    fn image(page: u32, tilt: f32) -> Rendered {
        Rendered {
            page: PageNumber::new(page).unwrap(),
            width: 1224,
            height: 1584,
            tilt,
            path: PathBuf::from("p.png"),
        }
    }

    fn call(pages: Vec<Rendered>, output: Result<&str, &str>) -> Call {
        Call {
            paper: "2309.16588v2".parse().unwrap(),
            pages,
            seconds: 1.0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cost_usd: 0.01,
            output: output.map(str::to_owned).map_err(str::to_owned),
            crop: None,
        }
    }

    fn truth() -> Truth {
        Truth {
            pages: vec![PageSize { width: 612.0, height: 792.0 }; 2],
            objects: vec![Object {
                kind: Kind::Figure,
                number: "1".to_owned(),
                label: "Figure 1".to_owned(),
                page: PageNumber::FIRST,
                body: rect(100.0, 100.0, 300.0, 200.0),
                caption_box: rect(100.0, 210.0, 300.0, 230.0),
                caption: "Figure 1: A box.".to_owned(),
            }],
            ..Truth::default()
        }
    }

    const REPLY: &str = r#"{"figures":[
        {"page":1,"kind":"figure","label":"Figure 1","box":{"x1":200,"y1":200,"x2":600,"y2":400},"caption":"Figure 1: A box."},
        {"page":7,"kind":"table","label":"Table 1","box":{"x1":0,"y1":0,"x2":10,"y2":10},"caption":""},
        {"page":2,"kind":"table","label":"Table 2","box":{"x1":50,"y1":50,"x2":50,"y2":90},"caption":""}]}"#;

    #[test]
    fn should_turn_pixel_boxes_into_points_and_drop_what_cannot_be_placed() {
        let call = call(vec![image(1, 0.0), image(2, 0.0)], Ok(REPLY));
        let paper = predictions(&[&call], &truth());
        assert_eq!((paper.predictions.len(), paper.unusable, paper.failed_calls), (1, 2, 0));
        assert_eq!(paper.predictions[0].body, rect(100.0, 100.0, 300.0, 200.0));
        assert_eq!(paper.predictions[0].kind, Kind::Figure);
    }

    #[test]
    fn should_count_a_failed_call_when_the_reply_is_an_error_or_not_the_schema() {
        let failed = call(vec![image(1, 0.0)], Err("Truncated"));
        let garbled = call(vec![image(2, 0.0)], Ok(r#"{"figures":[{"page":1}]}"#));
        let paper = predictions(&[&failed, &garbled], &truth());
        assert_eq!((paper.predictions.len(), paper.failed_calls), (0, 2));
    }

    #[test]
    fn should_skip_pages_with_issues_and_refuse_a_paper_with_broken_records() {
        let mut truth = truth();
        truth.issues.push(Issue::Captions { page: PageNumber::new(2).unwrap(), count: 2 });
        let (first, second) = (image(1, 0.0), image(2, 0.0));
        let placed_truth = placed(&truth, &[&first, &second]).unwrap();
        assert_eq!(placed_truth.skip.iter().map(|page| page.get()).collect::<Vec<_>>(), [2]);
        assert_eq!(placed_truth.targets[0].body, rect(100.0, 100.0, 300.0, 200.0));
        truth.issues.push(Issue::BrokenRecords { count: 1 });
        assert!(placed(&truth, &[&first, &second]).is_none());
    }

    #[test]
    fn should_turn_truth_with_the_page_when_the_run_sent_scans() {
        let tilted = image(1, 1.2);
        let placed_truth = placed(&truth(), &[&tilted]).unwrap();
        let body = placed_truth.targets[0].body;
        assert!(body.width() > 200.0 && body.height() > 100.0, "{body:?}");
    }

    #[test]
    fn should_split_pages_into_calls_and_keep_the_last_short_one() {
        let pages: Vec<Rendered> = (1..=5).map(|page| image(page, 0.0)).collect();
        assert_eq!(chunks(pages.clone(), 0).len(), 1);
        let split = chunks(pages, 2);
        assert_eq!(split.iter().map(Vec::len).collect::<Vec<_>>(), [2, 2, 1]);
        assert_eq!(split[2][0].page.get(), 5);
    }

    #[test]
    fn should_give_equal_settings_one_version_and_changed_settings_another() {
        let settings = Settings {
            model: "claude-sonnet-5-5".to_owned(),
            effort: Effort::Medium,
            variant: Variant::Clean,
            page_tokens: 1568,
            pages_per_call: 0,
            system: "s".to_owned(),
            prompt: "p".to_owned(),
            schema: serde_json::json!({}),
            refine_from: None,
        };
        assert_eq!(settings.version(), settings.clone().version());
        assert_eq!(settings.version().len(), 12);
        assert_ne!(settings.version(), Settings { prompt: "q".to_owned(), ..settings.clone() }.version());
    }
}
