//! Model providers over HTTP: the Anthropic Messages API and OpenRouter's chat
//! completions, behind one interface. A request is a fixed system prompt, the paper
//! (a cached PDF document block or page images on Anthropic, page-marked text on
//! OpenRouter), the task's instructions after it, and a JSON schema the reply must
//! follow. Each reply carries the tokens billed and their cost.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::ApiKey;
use crate::model::{PageNumber, ProviderKind, RunFailure, Usd};
use crate::store::{BatchId, Usage};

/// The most output a call may produce, thinking included.
pub const MAX_OUTPUT_TOKENS: u64 = 32_000;
/// A call that takes longer than this is abandoned.
const REQUEST_TIMEOUT: Duration = Duration::from_mins(20);
/// Anthropic's limits on a PDF document block are 32 MB per request and 600 pages. A
/// page costs about 1,500 to 3,000 tokens, so the 1M-token context is the tighter limit.
const MAX_PDF_BYTES: usize = 30_000_000;
const MAX_PDF_PAGES: u32 = 300;
/// Assumed input tokens per PDF page, and characters per token of extracted text, for
/// the budget estimate.
const PDF_TOKENS_PER_PAGE: u64 = 3_000;
const TEXT_CHARS_PER_TOKEN: u64 = 3;

const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1/messages";
const ANTHROPIC_BATCHES_URL: &str = "https://api.anthropic.com/v1/messages/batches";
/// The Message Batches API bills every token at half the list price.
const BATCH_PRICE: f64 = 0.5;
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// Server-side fallback: a request declined by a safety classifier is re-run on the
/// model Anthropic recommends for the refusal's category, in the same call.
const ANTHROPIC_BETA: &str = "server-side-fallback-2026-07-01";
/// An image costs one token for each 28 by 28 pixel patch.
const IMAGE_PATCH: u32 = 28;
const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1/chat/completions";

/// The models a task can run on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ModelAlias {
    /// Claude Opus 5.5 through the Anthropic API.
    Opus,
    /// Claude Sonnet 5.5 through the Anthropic API.
    Sonnet,
    /// DeepSeek V4.1 Flash 1214 through OpenRouter.
    Deepseek,
}

impl ModelAlias {
    pub const ALL: [Self; 3] = [Self::Opus, Self::Sonnet, Self::Deepseek];

    /// The alias of a provider's model ID.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|model| model.id() == id)
    }

    /// The provider's model ID.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Opus => "claude-opus-5-5",
            Self::Sonnet => "claude-sonnet-5-5",
            Self::Deepseek => "deepseek/deepseek-v4.1-flash-1214",
        }
    }

    #[must_use]
    pub const fn provider(self) -> ProviderKind {
        match self {
            Self::Opus | Self::Sonnet => ProviderKind::Anthropic,
            Self::Deepseek => ProviderKind::OpenRouter,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Opus => "opus",
            Self::Sonnet => "sonnet",
            Self::Deepseek => "deepseek",
        }
    }
}

/// US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Prices {
    input: f64,
    output: f64,
    cache_read: f64,
    /// A five-minute cache write: 1.25 times input.
    cache_write: f64,
}

const fn anthropic_prices(input: f64, output: f64, cache_read: f64) -> Prices {
    Prices { input, output, cache_read, cache_write: input * 1.25 }
}

/// Anthropic's list prices for a model, including the models server-side fallback may
/// run. An unknown model is priced as the dearest of them.
fn prices(model: &str) -> Prices {
    match model {
        "claude-opus-5-5" => anthropic_prices(4.0, 20.0, 0.20),
        "claude-sonnet-5-5" => anthropic_prices(2.0, 10.0, 0.10),
        "claude-sonnet-5" => anthropic_prices(2.0, 10.0, 0.20),
        // OpenRouter bills DeepSeek V4.1 Flash 1214 at up to $0.30 and $1.20 on weekday
        // peaks; this is used only for the estimate, as OpenRouter reports the cost.
        "deepseek/deepseek-v4.1-flash-1214" => {
            Prices { input: 0.30, output: 1.20, cache_read: 0.006, cache_write: 0.30 }
        }
        _ => anthropic_prices(5.0, 25.0, 0.50),
    }
}

fn cost(prices: Prices, usage: Usage) -> f64 {
    // Token counts stay far below 2^52, where f64 starts to lose precision.
    #[allow(clippy::cast_precision_loss)]
    let dollars = |tokens: u64, per_million: f64| tokens as f64 * per_million / 1e6;
    dollars(usage.input_tokens, prices.input)
        + dollars(usage.output_tokens, prices.output)
        + dollars(usage.cache_read_tokens, prices.cache_read)
        + dollars(usage.cache_write_tokens, prices.cache_write)
}

/// How hard the model thinks before it answers. Claude Opus 5.5 defaults to medium and
/// Sonnet 5.5 to high; tasks ask for medium so a comparison holds effort fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, serde::Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    #[default]
    Medium,
    High,
}

impl Effort {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// One page as an image the caller rendered. Sent no larger than the API's limit for
/// the model, it is not resized, so pixel positions in a reply are positions in this
/// image. A PDF document block gives no such frame: its pages are rendered by the API
/// at a size the caller does not learn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageImage {
    pub page: PageNumber,
    pub width: u32,
    pub height: u32,
    /// `image/png` or `image/jpeg`.
    pub media_type: &'static str,
    pub base64: String,
}

impl PageImage {
    /// The line that introduces the image, so a reply can name the page and stay inside it.
    fn heading(&self) -> String {
        format!("Page {} ({} by {} pixels):", self.page, self.width, self.height)
    }

    fn tokens(&self) -> u64 {
        u64::from(self.width.div_ceil(IMAGE_PATCH)) * u64::from(self.height.div_ceil(IMAGE_PATCH))
    }
}

/// The paper as a provider receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Document {
    /// The PDF, base64-encoded.
    Pdf { base64: String, pages: u32 },
    /// The extracted text with a `[page N]` line before each page.
    Text(String),
    /// Pages as images, for tasks that answer with positions on the page.
    Pages(Vec<PageImage>),
}

impl Document {
    /// The PDF when Anthropic accepts it whole, else the page-marked text.
    #[must_use]
    pub fn for_anthropic(pdf: &[u8], pages: u32, text: &str) -> Self {
        use base64::Engine;
        let base64 = base64::engine::general_purpose::STANDARD.encode(pdf);
        if base64.len() > MAX_PDF_BYTES || pages > MAX_PDF_PAGES || pages == 0 {
            return Self::Text(text.to_owned());
        }
        Self::Pdf { base64, pages }
    }

    #[must_use]
    pub const fn is_pdf(&self) -> bool {
        matches!(self, Self::Pdf { .. })
    }

    fn input_tokens(&self) -> u64 {
        match self {
            Self::Pdf { pages, .. } => u64::from(*pages) * PDF_TOKENS_PER_PAGE,
            Self::Text(text) => text.len() as u64 / TEXT_CHARS_PER_TOKEN,
            Self::Pages(pages) => pages.iter().map(PageImage::tokens).sum(),
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Pdf { .. } | Self::Pages(_) => "",
            Self::Text(text) => text,
        }
    }
}

/// One structured call.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    pub model: ModelAlias,
    pub system: &'a str,
    pub document: &'a Document,
    pub instructions: &'a str,
    pub schema_name: &'static str,
    pub schema: &'a Value,
    pub effort: Effort,
}

impl Request<'_> {
    /// The most the call can cost: all input written to the cache, all output used.
    #[must_use]
    pub fn estimate(&self) -> Usd {
        let prices = prices(self.model.id());
        let input = self.document.input_tokens() + (self.system.len() + self.instructions.len()) as u64 / 3;
        let usage = Usage { cache_write_tokens: input, output_tokens: MAX_OUTPUT_TOKENS, ..Usage::default() };
        Usd::try_from(cost(prices, usage)).unwrap_or(Usd::ZERO)
    }

    /// The most the call can cost when sent in a batch.
    #[must_use]
    pub fn batch_estimate(&self) -> Usd {
        Usd::try_from(self.estimate().get() * BATCH_PRICE).unwrap_or(Usd::ZERO)
    }
}

/// What a completed call returned. A refusal or a truncated output is still billed.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub usage: Usage,
    /// `None` when the provider did not report it.
    pub cost: Option<Usd>,
    /// The JSON text, or why there is none.
    pub output: Result<String, (RunFailure, String)>,
    /// The text that came back, kept for the ledger even when the output failed.
    pub text: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CallError {
    #[error("no {0} key: set [providers.{0}] api_key_file in the config file")]
    NoKey(ProviderKind),
    #[error("{provider} request failed: {source}")]
    Http { provider: ProviderKind, source: reqwest::Error },
    #[error("{provider} answered {status}: {body}")]
    Status { provider: ProviderKind, status: reqwest::StatusCode, body: String },
    #[error("{provider} reply did not parse: {source}")]
    Decode { provider: ProviderKind, source: serde_json::Error },
    #[error("page images are sent only to Anthropic models, not through {0}")]
    NoImages(ProviderKind),
}

/// A provider that serves structured calls.
pub trait Provider {
    fn complete(
        &self,
        http: &reqwest::Client,
        request: &Request<'_>,
    ) -> impl Future<Output = Result<Reply, CallError>> + Send;
}

/// Posts `body` and returns the reply's bytes, or the error status with its body.
async fn post(
    provider: ProviderKind,
    builder: reqwest::RequestBuilder,
    body: &Value,
) -> Result<Vec<u8>, CallError> {
    send(provider, builder.header("content-type", "application/json").body(body.to_string())).await
}

/// Sends a request and returns the reply's bytes, or the error status with its body.
async fn send(provider: ProviderKind, builder: reqwest::RequestBuilder) -> Result<Vec<u8>, CallError> {
    let http = |source| CallError::Http { provider, source };
    let response = builder.send().await.map_err(http)?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(http)?;
    if !status.is_success() {
        let body = String::from_utf8_lossy(&bytes).chars().take(600).collect();
        return Err(CallError::Status { provider, status, body });
    }
    Ok(bytes.to_vec())
}

pub struct Anthropic {
    pub key: ApiKey,
}

#[derive(Debug, Deserialize)]
struct AnthropicReply {
    model: String,
    content: Vec<AnthropicBlock>,
    stop_reason: Option<String>,
    usage: AnthropicUsage,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum AnthropicBlock {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Default, Deserialize)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    /// One entry per attempt when server-side fallback ran; the top-level counts then
    /// cover only the attempt that produced the message.
    #[serde(default)]
    iterations: Vec<AnthropicIteration>,
}

impl AnthropicUsage {
    fn usage(&self) -> Usage {
        Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_input_tokens.unwrap_or(0),
            cache_write_tokens: self.cache_creation_input_tokens.unwrap_or(0),
        }
    }
}

#[derive(Debug, Deserialize)]
struct AnthropicIteration {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(flatten)]
    usage: AnthropicUsage,
}

/// Total tokens and cost of a reply, attempt by attempt when fallback ran: a declined
/// attempt is priced as the requested model, the fallback as the model that served.
fn anthropic_bill(requested: &str, reply: &AnthropicReply) -> (Usage, f64) {
    if reply.usage.iterations.is_empty() {
        let usage = reply.usage.usage();
        return (usage, cost(prices(&reply.model), usage));
    }
    let mut total = Usage::default();
    let mut dollars = 0.0;
    for attempt in &reply.usage.iterations {
        let usage = attempt.usage.usage();
        let model = match (&attempt.model, attempt.kind.as_str()) {
            (Some(model), _) => model.as_str(),
            (None, "fallback_message") => reply.model.as_str(),
            (None, _) => requested,
        };
        dollars += cost(prices(model), usage);
        total.input_tokens += usage.input_tokens;
        total.output_tokens += usage.output_tokens;
        total.cache_read_tokens += usage.cache_read_tokens;
        total.cache_write_tokens += usage.cache_write_tokens;
    }
    (total, dollars)
}

impl Anthropic {
    fn body(request: &Request<'_>) -> Value {
        let cache = json!({"type": "ephemeral"});
        let mut content = match request.document {
            Document::Pdf { base64, .. } => vec![json!({
                "type": "document",
                "source": {"type": "base64", "media_type": "application/pdf", "data": base64},
            })],
            Document::Text(text) => vec![json!({"type": "text", "text": text})],
            Document::Pages(pages) => pages
                .iter()
                .flat_map(|page| {
                    [
                        json!({"type": "text", "text": page.heading()}),
                        json!({
                            "type": "image",
                            "source": {"type": "base64", "media_type": page.media_type, "data": page.base64},
                        }),
                    ]
                })
                .collect(),
        };
        // The paper is the cached prefix: the breakpoint goes on its last block.
        if let Some(last) = content.last_mut() {
            last["cache_control"] = cache;
        }
        content.push(json!({"type": "text", "text": request.instructions}));
        json!({
            "model": request.model.id(),
            "max_tokens": MAX_OUTPUT_TOKENS,
            "thinking": {"type": "adaptive"},
            "output_config": {
                "effort": request.effort.as_str(),
                "format": {"type": "json_schema", "schema": request.schema},
            },
            "fallbacks": "default",
            "system": [{"type": "text", "text": request.system}],
            "messages": [{"role": "user", "content": content}],
        })
    }

    /// A request's body in a batch, which refuses server-side fallbacks.
    #[must_use]
    pub fn batch_params(request: &Request<'_>) -> Value {
        let mut body = Self::body(request);
        if let Some(body) = body.as_object_mut() {
            body.remove("fallbacks");
        }
        body
    }

    fn reply(requested: &str, bytes: &[u8]) -> Result<Reply, CallError> {
        let reply: AnthropicReply = serde_json::from_slice(bytes)
            .map_err(|source| CallError::Decode { provider: ProviderKind::Anthropic, source })?;
        Ok(Self::read_reply(requested, &reply))
    }

    fn read_reply(requested: &str, reply: &AnthropicReply) -> Reply {
        let (usage, dollars) = anthropic_bill(requested, reply);
        let text: String = reply
            .content
            .iter()
            .filter_map(|block| match block {
                AnthropicBlock::Text { text } => Some(text.as_str()),
                AnthropicBlock::Other => None,
            })
            .collect();
        let output = match reply.stop_reason.as_deref() {
            Some("refusal") => Err((RunFailure::Refusal, format!("{} declined the request", reply.model))),
            Some("max_tokens") => {
                Err((RunFailure::Truncated, format!("output reached {MAX_OUTPUT_TOKENS} tokens")))
            }
            _ if text.trim().is_empty() => Err((RunFailure::Schema, "the reply has no text".to_owned())),
            _ => Ok(text.clone()),
        };
        Reply { usage, cost: Usd::try_from(dollars).ok(), output, text }
    }
}

/// Where a batch is in its processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchPhase {
    InProgress,
    Canceling,
    Ended,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchStatus {
    pub id: String,
    pub processing_status: BatchPhase,
}

/// One line of a batch's results.
#[derive(Debug, Clone, Deserialize)]
pub struct BatchLine {
    pub custom_id: String,
    pub result: BatchOutcome,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BatchOutcome {
    Succeeded { message: Value },
    Errored { error: Value },
    Canceled,
    Expired,
}

impl BatchOutcome {
    /// The reply, billed at batch prices; `Err` says why there is none. Only a
    /// succeeded request is billed.
    pub fn reply(self, requested: &str) -> Result<Reply, String> {
        let message = match self {
            Self::Succeeded { message } => message,
            Self::Errored { error } => return Err(format!("the batch request failed: {error}")),
            Self::Canceled => return Err("the batch was canceled".to_owned()),
            Self::Expired => return Err("the batch expired before the request ran".to_owned()),
        };
        let reply: AnthropicReply = serde_json::from_value(message)
            .map_err(|error| format!("the batch reply did not parse: {error}"))?;
        let mut reply = Anthropic::read_reply(requested, &reply);
        reply.cost = reply.cost.and_then(|cost| Usd::try_from(cost.get() * BATCH_PRICE).ok());
        Ok(reply)
    }
}

impl Provider for Anthropic {
    async fn complete(&self, http: &reqwest::Client, request: &Request<'_>) -> Result<Reply, CallError> {
        let builder = http
            .post(ANTHROPIC_URL)
            .header("x-api-key", self.key.expose())
            .header("anthropic-version", ANTHROPIC_VERSION)
            .header("anthropic-beta", ANTHROPIC_BETA);
        let bytes = post(ProviderKind::Anthropic, builder, &Self::body(request)).await?;
        Self::reply(request.model.id(), &bytes)
    }
}

pub struct OpenRouter {
    pub key: ApiKey,
}

#[derive(Debug, Deserialize)]
struct OpenRouterReply {
    #[serde(default)]
    choices: Vec<OpenRouterChoice>,
    #[serde(default)]
    usage: Option<OpenRouterUsage>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct OpenRouterChoice {
    finish_reason: Option<String>,
    message: OpenRouterMessage,
}

#[derive(Debug, Deserialize)]
struct OpenRouterMessage {
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenRouterUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    cost: Option<f64>,
    #[serde(default)]
    prompt_tokens_details: Option<OpenRouterPromptDetails>,
}

#[derive(Debug, Deserialize)]
struct OpenRouterPromptDetails {
    #[serde(default)]
    cached_tokens: u64,
}

impl OpenRouter {
    fn body(request: &Request<'_>) -> Value {
        json!({
            "model": request.model.id(),
            "max_tokens": MAX_OUTPUT_TOKENS,
            "messages": [
                {"role": "system", "content": request.system},
                {"role": "user", "content": [
                    {"type": "text", "text": request.document.text()},
                    {"type": "text", "text": request.instructions},
                ]},
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": {"name": request.schema_name, "strict": true, "schema": request.schema},
            },
            "usage": {"include": true},
            "provider": {"require_parameters": true},
        })
    }

    fn reply(bytes: &[u8]) -> Result<Reply, CallError> {
        let reply: OpenRouterReply = serde_json::from_slice(bytes)
            .map_err(|source| CallError::Decode { provider: ProviderKind::OpenRouter, source })?;
        let (usage, cost) = reply.usage.map_or((Usage::default(), None), |usage| {
            let cached = usage.prompt_tokens_details.map_or(0, |details| details.cached_tokens);
            let tokens = Usage {
                input_tokens: usage.prompt_tokens.saturating_sub(cached),
                output_tokens: usage.completion_tokens,
                cache_read_tokens: cached,
                cache_write_tokens: 0,
            };
            (tokens, usage.cost.and_then(|cost| Usd::try_from(cost).ok()))
        });
        let choice = reply.choices.first();
        let text = choice.and_then(|choice| choice.message.content.clone()).unwrap_or_default();
        let output = match (reply.error, choice) {
            (Some(error), _) => Err((RunFailure::Request, error.to_string())),
            (None, None) => Err((RunFailure::Request, "the reply has no choices".to_owned())),
            (None, Some(choice)) => match (choice.finish_reason.as_deref(), &choice.message.content) {
                (Some("length"), _) => {
                    Err((RunFailure::Truncated, format!("output reached {MAX_OUTPUT_TOKENS} tokens")))
                }
                (Some("content_filter"), _) => Err((RunFailure::Refusal, "content filter".to_owned())),
                (_, Some(text)) if !text.trim().is_empty() => Ok(text.clone()),
                (reason, _) => Err((RunFailure::Schema, format!("no content (finish reason {reason:?})"))),
            },
        };
        Ok(Reply { usage, cost, output, text })
    }
}

impl Provider for OpenRouter {
    async fn complete(&self, http: &reqwest::Client, request: &Request<'_>) -> Result<Reply, CallError> {
        if matches!(request.document, Document::Pages(_)) {
            return Err(CallError::NoImages(ProviderKind::OpenRouter));
        }
        let builder = http.post(OPENROUTER_URL).bearer_auth(self.key.expose());
        let bytes = post(ProviderKind::OpenRouter, builder, &Self::body(request)).await?;
        Self::reply(&bytes)
    }
}

/// The configured providers and one HTTP client for all calls.
pub struct Clients {
    http: reqwest::Client,
    anthropic: Option<Anthropic>,
    openrouter: Option<OpenRouter>,
}

impl Clients {
    pub fn new(anthropic: Option<ApiKey>, openrouter: Option<ApiKey>) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("lysilogy/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            anthropic: anthropic.map(|key| Anthropic { key }),
            openrouter: openrouter.map(|key| OpenRouter { key }),
        })
    }

    fn anthropic(
        &self,
        builder: impl FnOnce(&reqwest::Client) -> reqwest::RequestBuilder,
    ) -> Result<reqwest::RequestBuilder, CallError> {
        let client = self.anthropic.as_ref().ok_or(CallError::NoKey(ProviderKind::Anthropic))?;
        Ok(builder(&self.http)
            .header("x-api-key", client.key.expose())
            .header("anthropic-version", ANTHROPIC_VERSION))
    }

    fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, CallError> {
        serde_json::from_slice(bytes)
            .map_err(|source| CallError::Decode { provider: ProviderKind::Anthropic, source })
    }

    /// Whether calls through `provider` have a key.
    #[must_use]
    pub const fn has(&self, provider: ProviderKind) -> bool {
        match provider {
            ProviderKind::Anthropic => self.anthropic.is_some(),
            ProviderKind::OpenRouter => self.openrouter.is_some(),
        }
    }

    /// Sends `(custom_id, params)` requests as one Message Batch.
    pub async fn submit_batch(&self, requests: Vec<(String, Value)>) -> Result<BatchStatus, CallError> {
        let requests: Vec<Value> = requests
            .into_iter()
            .map(|(custom_id, params)| json!({"custom_id": custom_id, "params": params}))
            .collect();
        let builder = self.anthropic(|http| http.post(ANTHROPIC_BATCHES_URL))?;
        let bytes = post(ProviderKind::Anthropic, builder, &json!({ "requests": requests })).await?;
        Self::decode(&bytes)
    }

    pub async fn batch_status(&self, batch: &BatchId) -> Result<BatchStatus, CallError> {
        let builder = self.anthropic(|http| http.get(format!("{ANTHROPIC_BATCHES_URL}/{batch}")))?;
        Self::decode(&send(ProviderKind::Anthropic, builder).await?)
    }

    /// An ended batch's results, one per request, in no particular order.
    pub async fn batch_results(&self, batch: &BatchId) -> Result<Vec<BatchLine>, CallError> {
        let builder = self.anthropic(|http| http.get(format!("{ANTHROPIC_BATCHES_URL}/{batch}/results")))?;
        let bytes = send(ProviderKind::Anthropic, builder).await?;
        bytes
            .split(|&byte| byte == b'\n')
            .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
            .map(Self::decode)
            .collect()
    }

    pub async fn complete(&self, request: &Request<'_>) -> Result<Reply, CallError> {
        let provider = request.model.provider();
        match provider {
            ProviderKind::Anthropic => match &self.anthropic {
                Some(client) => client.complete(&self.http, request).await,
                None => Err(CallError::NoKey(provider)),
            },
            ProviderKind::OpenRouter => match &self.openrouter {
                Some(client) => client.complete(&self.http, request).await,
                None => Err(CallError::NoKey(provider)),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: u64, output: u64, read: u64, write: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: read,
            cache_write_tokens: write,
        }
    }

    #[test]
    fn should_price_cache_reads_and_writes_apart_when_billing_opus() {
        let dollars = cost(prices("claude-opus-5-5"), usage(1_000_000, 100_000, 2_000_000, 1_000_000));
        // $4 input, $2 output, $0.40 for reads, $5 for writes.
        assert!((dollars - 11.4).abs() < 1e-9, "{dollars}");
        let sonnet = cost(prices("claude-sonnet-5-5"), usage(0, 0, 1_000_000, 1_000_000));
        assert!((sonnet - 2.6).abs() < 1e-9, "{sonnet}");
    }

    #[test]
    fn should_price_an_unknown_model_as_the_dearest_when_billing() {
        assert!(prices("claude-new-model").output >= prices("claude-opus-5-5").output);
    }

    #[test]
    fn should_read_text_usage_and_cache_counts_when_anthropic_replies() {
        let body = br#"{"id":"msg_1","model":"claude-opus-5-5","stop_reason":"end_turn","new_field":1,
            "content":[{"type":"thinking","thinking":""},{"type":"text","text":"{\"a\":1}"}],
            "usage":{"input_tokens":10,"output_tokens":20,"cache_creation_input_tokens":1000,"cache_read_input_tokens":0}}"#;
        let reply = Anthropic::reply("claude-opus-5-5", body).unwrap();
        assert_eq!(reply.output, Ok("{\"a\":1}".to_owned()));
        assert_eq!(reply.usage, usage(10, 20, 0, 1000));
        let expected = (10.0 * 4.0 + 20.0 * 20.0 + 1000.0 * 5.0) / 1e6;
        assert!((reply.cost.unwrap().get() - expected).abs() < 1e-12);
    }

    #[test]
    fn should_record_a_billed_failure_when_anthropic_refuses_or_truncates() {
        let refused = br#"{"model":"claude-opus-5-5","stop_reason":"refusal","content":[],
            "stop_details":{"type":"refusal","category":null},"usage":{"input_tokens":5,"output_tokens":0}}"#;
        let reply = Anthropic::reply("claude-opus-5-5", refused).unwrap();
        assert!(matches!(reply.output, Err((RunFailure::Refusal, _))));
        assert!(reply.cost.is_some());
        let cut = br#"{"model":"claude-opus-5-5","stop_reason":"max_tokens","content":[{"type":"text","text":"{\"a\":"}],
            "usage":{"input_tokens":5,"output_tokens":32000}}"#;
        assert!(matches!(
            Anthropic::reply("claude-opus-5-5", cut).unwrap().output,
            Err((RunFailure::Truncated, _))
        ));
        assert_eq!(
            Anthropic::reply("claude-opus-5-5", cut).unwrap().text,
            "{\"a\":",
            "the partial output is kept"
        );
        let empty = br#"{"model":"claude-opus-5-5","stop_reason":"end_turn","content":[],"usage":{}}"#;
        assert!(matches!(
            Anthropic::reply("claude-opus-5-5", empty).unwrap().output,
            Err((RunFailure::Schema, _))
        ));
        assert!(Anthropic::reply("claude-opus-5-5", b"<html>").is_err());
    }

    #[test]
    fn should_bill_each_attempt_at_its_own_model_when_fallback_ran() {
        let body = br#"{"model":"claude-opus-5","stop_reason":"end_turn",
            "content":[{"type":"fallback","from":{"model":"claude-opus-5-5"},"to":{"model":"claude-opus-5"}},{"type":"text","text":"{}"}],
            "usage":{"input_tokens":1000000,"output_tokens":0,"iterations":[
                {"type":"message","input_tokens":1000000,"output_tokens":0},
                {"type":"fallback_message","input_tokens":1000000,"output_tokens":0}]}}"#;
        let reply = Anthropic::reply("claude-opus-5-5", body).unwrap();
        assert_eq!(reply.usage.input_tokens, 2_000_000);
        assert!(
            (reply.cost.unwrap().get() - 9.0).abs() < 1e-9,
            "$4 declined on Opus 5.5, $5 served by Opus 5"
        );
    }

    #[test]
    fn should_take_the_reported_cost_and_cached_tokens_when_openrouter_replies() {
        let body = br#"{"model":"deepseek/deepseek-v4.1-flash-1214","choices":[{"finish_reason":"stop",
            "message":{"role":"assistant","content":"{}"}}],
            "usage":{"prompt_tokens":100,"completion_tokens":7,"cost":0.0012,"prompt_tokens_details":{"cached_tokens":40}}}"#;
        let reply = OpenRouter::reply(body).unwrap();
        assert_eq!(reply.output, Ok("{}".to_owned()));
        assert_eq!(reply.usage, usage(60, 7, 40, 0));
        assert_eq!(reply.cost, Usd::try_from(0.0012).ok());
    }

    #[test]
    fn should_record_failures_when_openrouter_truncates_filters_errors_or_omits_content() {
        let reply = |body: &[u8]| OpenRouter::reply(body).unwrap().output.unwrap_err().0;
        let choice = |reason: &str, content: &str| {
            format!(r#"{{"choices":[{{"finish_reason":"{reason}","message":{{"content":{content}}}}}]}}"#)
        };
        assert_eq!(reply(choice("length", "\"{\"").as_bytes()), RunFailure::Truncated);
        assert_eq!(reply(choice("content_filter", "null").as_bytes()), RunFailure::Refusal);
        assert_eq!(reply(choice("stop", "null").as_bytes()), RunFailure::Schema);
        assert_eq!(reply(br#"{"error":{"message":"upstream","code":502}}"#), RunFailure::Request);
        assert_eq!(reply(br#"{"choices":[]}"#), RunFailure::Request);
        assert_eq!(OpenRouter::reply(br#"{"choices":[]}"#).unwrap().cost, None, "no usage, no cost");
    }

    #[test]
    fn should_head_each_page_image_and_cache_the_last_when_the_paper_is_pages() {
        let page = |number: u32| PageImage {
            page: PageNumber::new(number).unwrap(),
            width: 1000,
            height: 1300,
            media_type: "image/png",
            base64: format!("png{number}"),
        };
        let document = Document::Pages(vec![page(3), page(4)]);
        let schema = json!({"type": "object"});
        let request = Request {
            model: ModelAlias::Sonnet,
            system: "s",
            document: &document,
            instructions: "task",
            schema_name: "t",
            schema: &schema,
            effort: Effort::High,
        };
        let body = Anthropic::body(&request);
        let content = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 5);
        assert_eq!(content[0]["text"], "Page 3 (1000 by 1300 pixels):");
        assert_eq!(content[1]["source"]["data"], "png3");
        assert!(content[1].get("cache_control").is_none());
        assert_eq!(content[3]["source"]["media_type"], "image/png");
        assert_eq!(content[3]["cache_control"]["type"], "ephemeral");
        assert_eq!(content[4]["text"], "task");
        assert_eq!(body["output_config"]["effort"], "high");
        // 1000 by 1300 pixels is 36 by 47 patches.
        assert_eq!(document.input_tokens(), 2 * 36 * 47);
    }

    #[test]
    fn should_cache_the_paper_before_the_instructions_when_building_an_anthropic_body() {
        let schema = json!({"type": "object"});
        let document = Document::Pdf { base64: "JVBERi0=".to_owned(), pages: 2 };
        let request = Request {
            model: ModelAlias::Opus,
            system: "system",
            document: &document,
            instructions: "task",
            schema_name: "t",
            schema: &schema,
            effort: Effort::Medium,
        };
        let body = Anthropic::body(&request);
        let content = &body["messages"][0]["content"];
        assert_eq!(content[0]["type"], "document");
        assert_eq!(content[0]["cache_control"]["type"], "ephemeral");
        assert_eq!(content[1]["text"], "task");
        assert_eq!(body["output_config"]["format"]["schema"], schema);
        assert_eq!(body["fallbacks"], "default");
        assert!(body.get("temperature").is_none() && body["thinking"]["type"] == "adaptive");
    }

    #[test]
    fn should_bill_half_and_drop_fallbacks_when_a_request_goes_in_a_batch() {
        let schema = json!({"type": "object"});
        let document = Document::Text("t".to_owned());
        let request = Request {
            model: ModelAlias::Sonnet,
            system: "s",
            document: &document,
            instructions: "i",
            schema_name: "t",
            schema: &schema,
            effort: Effort::Medium,
        };
        assert!(Anthropic::batch_params(&request).get("fallbacks").is_none());
        assert!((request.batch_estimate().get() * 2.0 - request.estimate().get()).abs() < 1e-9);
        let line: BatchLine = serde_json::from_str(
            r#"{"custom_id":"run-1","result":{"type":"succeeded","message":{"model":"claude-sonnet-5-5",
            "stop_reason":"end_turn","content":[{"type":"text","text":"{}"}],"usage":{"input_tokens":1000000,"output_tokens":0}}}}"#,
        )
        .unwrap();
        let reply = line.result.reply("claude-sonnet-5-5").unwrap();
        assert!((reply.cost.unwrap().get() - 1.0).abs() < 1e-9, "$2 a million input tokens, halved");
        assert_eq!(reply.output, Ok("{}".to_owned()));
    }

    #[test]
    fn should_give_no_reply_when_a_batch_request_errored_expired_or_was_canceled() {
        for result in [
            r#"{"type":"errored","error":{"type":"error","error":{"type":"invalid_request_error","message":"x"}}}"#,
            r#"{"type":"expired"}"#,
            r#"{"type":"canceled"}"#,
            r#"{"type":"succeeded","message":{"content":"not a list"}}"#,
        ] {
            let outcome: BatchOutcome = serde_json::from_str(result).unwrap();
            assert!(outcome.reply("claude-sonnet-5-5").is_err(), "{result}");
        }
        assert!(serde_json::from_str::<BatchOutcome>(r#"{"type":"pending"}"#).is_err());
    }

    #[test]
    fn should_fall_back_to_text_when_a_pdf_is_too_long_or_has_no_pages() {
        assert!(Document::for_anthropic(b"%PDF", 12, "t").is_pdf());
        assert_eq!(Document::for_anthropic(b"%PDF", MAX_PDF_PAGES + 1, "t"), Document::Text("t".to_owned()));
        assert_eq!(Document::for_anthropic(b"%PDF", 0, "t"), Document::Text("t".to_owned()));
    }

    #[test]
    fn should_reserve_full_output_and_cache_writes_when_estimating() {
        let schema = json!({});
        let document = Document::Pdf { base64: String::new(), pages: 10 };
        let request = |model| Request {
            model,
            system: "",
            document: &document,
            instructions: "",
            schema_name: "t",
            schema: &schema,
            effort: Effort::Medium,
        };
        let opus = request(ModelAlias::Opus).estimate().get();
        assert!((opus - (30_000.0 * 5.0 + 32_000.0 * 20.0) / 1e6).abs() < 1e-9, "{opus}");
        assert!(request(ModelAlias::Deepseek).estimate().get() < opus / 10.0);
    }
}
