//! Direct Anthropic Messages API completions.
//!
//! A model named `anthropic:<id>` (for example `anthropic:claude-sonnet-5-5`)
//! is sent here instead of to `OpenRouter`. The request carries the same text
//! and page images and asks for one JSON answer through structured outputs;
//! the streamed answer is rebuilt into the same [`ParsedCompletion`] the
//! `OpenRouter` path returns, so every caller, checkpoint and ledger works
//! unchanged. The cost is priced from the token counts the API reports and the
//! model's published rates; an unpriced model is refused rather than billed at
//! zero.

use std::time::Instant;

use base64::Engine as _;
use chrono::Utc;
use serde_json::{Map, Value, json};

use super::{
    ChatRequest, Completion, ContentPart, CostSource, ParsedCompletion, ProgressSink,
    ReasoningEffort, STREAM_IDLE_TIMEOUT, StreamProgress, stream::KeyScanner, truncate,
};
use crate::analysis::spend::{SpendLedger, SpendRecord};
use crate::{Error, Result};

/// The prefix that routes a model name to the Anthropic API.
pub const MODEL_PREFIX: &str = "anthropic:";

/// The Messages API endpoint.
pub const MESSAGES_URL: &str = "https://api.anthropic.com/v1/messages";

const API_VERSION: &str = "2023-06-01";

/// The output ceiling when a caller sets none; thinking counts against it.
const DEFAULT_MAX_TOKENS: u32 = 64_000;

/// Schema keywords the structured-output grammar does not accept. They are
/// removed before sending; the pipeline validates the answer itself.
const UNSUPPORTED_SCHEMA_KEYWORDS: [&str; 10] = [
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "maxItems",
    "uniqueItems",
    "pattern",
];

/// Published prices in USD per million tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Price {
    input: f64,
    output: f64,
    cache_read: f64,
    /// Five-minute cache writes cost 1.25 times the input price.
    cache_write: f64,
}

fn price(model_id: &str) -> Option<Price> {
    let (input, output, cache_read) = match model_id {
        "claude-sonnet-5-5" => (2.0, 10.0, 0.10),
        "claude-opus-5-5" => (4.0, 20.0, 0.20),
        _ => return None,
    };
    Some(Price {
        input,
        output,
        cache_read,
        cache_write: input * 1.25,
    })
}

/// The Anthropic model id when `model` names one, else `None`.
#[must_use]
pub fn model_id(model: &str) -> Option<&str> {
    model.strip_prefix(MODEL_PREFIX)
}

/// How the answer's shape is enforced.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SchemaMode {
    /// Structured outputs constrain decoding to the schema.
    Constrained,
    /// The schema is stated in the prompt; used when the API refuses to
    /// compile a schema this large. The pipeline validates the answer.
    InPrompt,
}

/// The API's refusal to compile a schema it judges too large.
const GRAMMAR_TOO_LARGE: &str = "compiled grammar is too large";

/// The request body for `request`, whose model must carry [`MODEL_PREFIX`].
///
/// # Errors
/// Fails when the model is not an Anthropic model.
pub fn request_body(request: &ChatRequest<'_>, mode: SchemaMode) -> Result<Value> {
    let Some(model) = model_id(request.model) else {
        return Err(Error::InvalidRequest(format!(
            "{} is not an Anthropic model",
            request.model
        )));
    };
    let mut content: Vec<Value> = request.parts.iter().map(content_block).collect();
    if mode == SchemaMode::InPrompt {
        // After the paper, so the shared prefix still caches.
        content.push(json!({"type": "text", "text": format!(
            "Respond with one JSON object and nothing else: no prose and no code fence. \
             It must validate against this JSON Schema:\n{}",
            request.schema
        )}));
    }
    let mut body = json!({
        "model": model,
        "max_tokens": request.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
        "messages": [{"role": "user", "content": content}],
        "output_config": {},
        // No cache_control: each stage's instructions precede the paper text,
        // so no two calls share a cacheable prefix and a cache write would only
        // add its 25% premium (measured: zero cache reads across a paper).
        "stream": true,
    });
    if mode == SchemaMode::Constrained {
        body["output_config"]["format"] =
            json!({"type": "json_schema", "schema": supported_schema(request.schema)});
    }
    // The pipeline's Low and Medium hints were tuned for models where they
    // only shorten a hidden reasoning trace. On Claude, effort also governs how
    // thorough the answer is: at low and medium the core call returned empty
    // reference, citation and relation lists for papers with 40 references,
    // and at high it returned all of them. So only Off is honoured; every
    // other call runs at the API default (high).
    if request.reasoning == Some(ReasoningEffort::Off) {
        body["output_config"]["effort"] = json!("low");
        // Thinking cannot be disabled outright; with no tools this setting
        // runs the answer without a thinking pass.
        body["thinking"] = json!({"type": "between_tools"});
    }
    if body["output_config"].as_object().is_some_and(Map::is_empty) {
        body.as_object_mut()
            .map(|object| object.remove("output_config"));
    }
    Ok(body)
}

fn content_block(part: &ContentPart) -> Value {
    match part {
        ContentPart::Text(text) => json!({"type": "text", "text": text}),
        ContentPart::Png(bytes) => json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": "image/png",
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            },
        }),
    }
}

/// `schema` without the keywords structured outputs rejects.
#[must_use]
pub fn supported_schema(schema: &Value) -> Value {
    let Value::Object(object) = schema else {
        return schema.clone();
    };
    let mut cleaned = Map::new();
    for (key, value) in object {
        if UNSUPPORTED_SCHEMA_KEYWORDS.contains(&key.as_str()) {
            continue;
        }
        if key == "minItems" && value.as_u64().is_some_and(|count| count > 1) {
            continue;
        }
        let value = match key.as_str() {
            // Maps from a name to a schema: the names are data, not keywords.
            "properties" | "$defs" | "definitions" => match value {
                Value::Object(entries) => Value::Object(
                    entries
                        .iter()
                        .map(|(name, entry)| (name.clone(), supported_schema(entry)))
                        .collect(),
                ),
                other => other.clone(),
            },
            "items" | "additionalProperties" | "not" => supported_schema(value),
            "anyOf" | "allOf" | "oneOf" | "prefixItems" => match value {
                Value::Array(entries) => {
                    Value::Array(entries.iter().map(supported_schema).collect())
                }
                other => other.clone(),
            },
            _ => value.clone(),
        };
        cleaned.insert(key.clone(), value);
    }
    Value::Object(cleaned)
}

// The key from `ANTHROPIC_API_KEY`, or from the file `ANTHROPIC_KEY_PATH` names.
fn api_key() -> Result<String> {
    if let Some(key) = std::env::var("ANTHROPIC_API_KEY")
        .ok()
        .filter(|value| !value.is_empty())
    {
        return Ok(key);
    }
    if let Ok(path) = std::env::var("ANTHROPIC_KEY_PATH") {
        let key = std::fs::read_to_string(&path)
            .map_err(|error| {
                Error::ProgramUnavailable(format!("ANTHROPIC_KEY_PATH {path}: {error}"))
            })?
            .trim()
            .to_owned();
        if key.is_empty() {
            return Err(Error::ProgramUnavailable(format!(
                "ANTHROPIC_KEY_PATH {path} is empty"
            )));
        }
        return Ok(key);
    }
    Err(Error::ProgramUnavailable("ANTHROPIC_API_KEY".to_owned()))
}

/// Send `request` to the Anthropic API, bill it to `ledger`, and return the
/// completion.
///
/// # Errors
/// Fails for an unpriced model, without a key, when the budget is spent, on a
/// transport or HTTP error, when the stream goes quiet for
/// [`STREAM_IDLE_TIMEOUT`], or when the answer cannot be parsed or recorded.
pub async fn complete_with_progress(
    client: &reqwest::Client,
    ledger: &SpendLedger,
    request: &ChatRequest<'_>,
    progress: Option<&ProgressSink>,
) -> Result<Completion> {
    let model = model_id(request.model).unwrap_or_default();
    let Some(price) = price(model) else {
        return Err(Error::InvalidRequest(format!(
            "no published price is recorded for {model}; add it before spending on it"
        )));
    };
    let api_key = api_key()?;
    ledger.ensure_available()?;
    let started = Instant::now();
    let mut mode = SchemaMode::Constrained;
    let mut response = loop {
        let response = client
            .post(MESSAGES_URL)
            .header("x-api-key", &api_key)
            .header("anthropic-version", API_VERSION)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&request_body(request, mode)?)?)
            .send()
            .await
            .map_err(|error| Error::Task(format!("Anthropic request failed: {error}")))?;
        let status = response.status();
        if status.is_success() {
            break response;
        }
        let text = response.text().await.map_err(|error| {
            Error::Task(format!("Anthropic response could not be read: {error}"))
        })?;
        if mode == SchemaMode::Constrained
            && status == reqwest::StatusCode::BAD_REQUEST
            && text.contains(GRAMMAR_TOO_LARGE)
        {
            tracing::warn!(
                stage = request.stage,
                "the schema is too large for structured outputs; stating it in the prompt instead"
            );
            mode = SchemaMode::InPrompt;
            continue;
        }
        return Err(Error::Task(format!(
            "Anthropic returned {status}: {}",
            truncate(&text)
        )));
    };
    let mut accumulator = MessageAccumulator::default();
    let mut last_event = Instant::now();
    loop {
        let wait = STREAM_IDLE_TIMEOUT.saturating_sub(last_event.elapsed());
        let chunk = tokio::time::timeout(wait, response.chunk())
            .await
            .map_err(|_| {
                Error::Task(format!(
                    "Anthropic stream sent no data for {}s",
                    STREAM_IDLE_TIMEOUT.as_secs()
                ))
            })?
            .map_err(|error| Error::Task(format!("Anthropic stream failed: {error}")))?;
        let Some(chunk) = chunk else {
            break;
        };
        if accumulator.feed(&chunk)? {
            last_event = Instant::now();
            if let Some(sink) = progress {
                sink.report(accumulator.progress(request.stage));
            }
        }
    }
    let latency = started.elapsed();
    let mut parsed = accumulator.finish(price)?;
    if mode == SchemaMode::InPrompt {
        parsed.content = without_code_fence(&parsed.content).to_owned();
    }
    ledger.record(&SpendRecord {
        at: Utc::now(),
        stage: request.stage.to_owned(),
        model: request.model.to_owned(),
        prompt_tokens: parsed.prompt_tokens,
        completion_tokens: parsed.completion_tokens,
        cost_usd: parsed.cost_usd,
    })?;
    Ok(Completion { parsed, latency })
}

/// `text` without a surrounding Markdown code fence, which an unconstrained
/// answer sometimes adds despite the instruction.
fn without_code_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let Some(body) = rest.strip_suffix("```") else {
        return trimmed;
    };
    // Drop the info string (`json`) on the opening line.
    body.split_once('\n')
        .map_or(body, |(_, inner)| inner)
        .trim()
}

/// Rebuilds a streamed Messages answer from its server-sent events.
#[derive(Default)]
struct MessageAccumulator {
    buffer: Vec<u8>,
    content: String,
    reasoning: String,
    stop_reason: Option<String>,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    output_tokens: u64,
    error: Option<String>,
    keys: KeyScanner,
}

impl MessageAccumulator {
    /// Take the next bytes of the body; true when they completed a data event.
    fn feed(&mut self, bytes: &[u8]) -> Result<bool> {
        self.buffer.extend_from_slice(bytes);
        let mut received = false;
        while let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(payload) = line.trim_end_matches(['\r', '\n']).strip_prefix("data:") else {
                continue;
            };
            let event: Value = serde_json::from_str(payload.trim()).map_err(|error| {
                Error::Task(format!(
                    "Anthropic stream sent an unreadable event: {error}: {}",
                    truncate(payload)
                ))
            })?;
            // Pings only prove the connection is open, not that the model
            // is producing.
            if event.get("type").and_then(Value::as_str) == Some("ping") {
                continue;
            }
            self.apply(&event);
            received = true;
        }
        Ok(received)
    }

    fn apply(&mut self, event: &Value) {
        let count = |usage: &Value, key: &str| usage.get(key).and_then(Value::as_u64);
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                let usage = &event["message"]["usage"];
                self.input_tokens = count(usage, "input_tokens").unwrap_or(0);
                self.cache_read_tokens = count(usage, "cache_read_input_tokens").unwrap_or(0);
                self.cache_write_tokens = count(usage, "cache_creation_input_tokens").unwrap_or(0);
                self.output_tokens = count(usage, "output_tokens").unwrap_or(0);
            }
            Some("content_block_delta") => {
                let delta = &event["delta"];
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => {
                        if let Some(text) = delta.get("text").and_then(Value::as_str) {
                            self.content.push_str(text);
                            self.keys.feed(text);
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta.get("thinking").and_then(Value::as_str) {
                            self.reasoning.push_str(text);
                        }
                    }
                    _ => {}
                }
            }
            Some("message_delta") => {
                if let Some(reason) = event["delta"].get("stop_reason").and_then(Value::as_str) {
                    self.stop_reason = Some(reason.to_owned());
                }
                // Counts here are cumulative for the message.
                let usage = &event["usage"];
                if let Some(output) = count(usage, "output_tokens") {
                    self.output_tokens = output;
                }
                if let Some(input) = count(usage, "input_tokens") {
                    self.input_tokens = input;
                }
                if let Some(read) = count(usage, "cache_read_input_tokens") {
                    self.cache_read_tokens = read;
                }
                if let Some(write) = count(usage, "cache_creation_input_tokens") {
                    self.cache_write_tokens = write;
                }
            }
            Some("error") => {
                self.error = Some(truncate(&event["error"].to_string()));
            }
            _ => {}
        }
    }

    fn progress(&self, stage: &str) -> StreamProgress {
        StreamProgress {
            stage: stage.to_owned(),
            content_chars: self.content.chars().count(),
            reasoning_chars: self.reasoning.chars().count(),
            top_level_keys: self.keys.count,
            last_key: self.keys.last.clone(),
        }
    }

    fn finish(self, price: Price) -> Result<ParsedCompletion> {
        if let Some(error) = self.error {
            return Err(Error::Task(format!("Anthropic returned an error: {error}")));
        }
        if self.stop_reason.as_deref() == Some("refusal") {
            return Err(Error::InvalidAnalysis(
                "Anthropic declined the request (stop_reason refusal)".to_owned(),
            ));
        }
        if self.content.is_empty() && self.stop_reason.is_none() {
            return Err(Error::InvalidAnalysis(
                "Anthropic returned no message content".to_owned(),
            ));
        }
        // Precision loss is irrelevant at token counts below 2^52.
        #[allow(clippy::cast_precision_loss)]
        let cost_usd = [
            (self.input_tokens, price.input),
            (self.cache_read_tokens, price.cache_read),
            (self.cache_write_tokens, price.cache_write),
            (self.output_tokens, price.output),
        ]
        .iter()
        .fold(0.0, |total, (tokens, rate)| {
            (*tokens as f64).mul_add(*rate, total)
        }) / 1_000_000.0;
        // The rest of the pipeline reads OpenAI-style finish reasons.
        let finish_reason = self.stop_reason.map(|reason| match reason.as_str() {
            "end_turn" | "stop_sequence" => "stop".to_owned(),
            "max_tokens" => "length".to_owned(),
            _ => reason,
        });
        Ok(ParsedCompletion {
            content: self.content,
            reasoning: (!self.reasoning.is_empty()).then_some(self.reasoning),
            provider: Some("anthropic".to_owned()),
            finish_reason,
            prompt_tokens: self.input_tokens + self.cache_read_tokens + self.cache_write_tokens,
            cached_tokens: self.cache_read_tokens,
            completion_tokens: self.output_tokens,
            // Thinking tokens are billed inside output_tokens and not split out.
            reasoning_tokens: 0,
            cost_usd,
            cost_source: CostSource::Priced,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SONNET: &str = "anthropic:claude-sonnet-5-5";

    fn schema() -> Value {
        json!({"type": "object", "properties": {}, "required": [], "additionalProperties": false})
    }

    fn request<'a>(parts: &'a [ContentPart], schema: &'a Value) -> ChatRequest<'a> {
        ChatRequest {
            model: SONNET,
            parts,
            schema,
            stage: "core",
            max_tokens: None,
            reasoning: None,
            provider_order: &[],
        }
    }

    fn feed_all(events: &[Value]) -> MessageAccumulator {
        let mut accumulator = MessageAccumulator::default();
        for event in events {
            let line = format!("event: x\ndata: {event}\n\n");
            accumulator.feed(line.as_bytes()).expect("fed");
        }
        accumulator
    }

    fn sonnet_price() -> Price {
        price("claude-sonnet-5-5").expect("priced")
    }

    #[test]
    fn should_strip_the_prefix_when_the_model_is_sent() {
        let schema = schema();
        let parts = [ContentPart::Text("hello".to_owned())];
        let body = request_body(&request(&parts, &schema), SchemaMode::Constrained).expect("body");
        assert_eq!(body["model"], "claude-sonnet-5-5");
        assert_eq!(body["stream"], true);
        assert_eq!(body["max_tokens"], DEFAULT_MAX_TOKENS);
        assert_eq!(body["output_config"]["format"]["type"], "json_schema");
        assert!(body.get("cache_control").is_none());
        assert!(body.get("thinking").is_none());
        assert!(body["output_config"].get("effort").is_none());
    }

    #[test]
    fn should_refuse_a_model_without_the_prefix() {
        let schema = schema();
        let parts = [ContentPart::Text("hello".to_owned())];
        let mut chat = request(&parts, &schema);
        chat.model = "anthropic/claude-sonnet-5.5";
        assert!(request_body(&chat, SchemaMode::Constrained).is_err());
    }

    #[test]
    fn should_send_images_as_base64_png_blocks_in_order() {
        let schema = schema();
        let parts = [
            ContentPart::Text("page 1".to_owned()),
            ContentPart::Png(vec![0x89, b'P', b'N', b'G']),
        ];
        let body = request_body(&request(&parts, &schema), SchemaMode::Constrained).expect("body");
        let content = &body["messages"][0]["content"];
        assert_eq!(content[0]["text"], "page 1");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["source"]["data"], "iVBORw==");
    }

    #[test]
    fn should_run_at_the_default_effort_unless_reasoning_is_off() {
        let schema = schema();
        let parts = [ContentPart::Text("hello".to_owned())];
        let mut chat = request(&parts, &schema);
        for hint in [
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ] {
            chat.reasoning = Some(hint);
            let body = request_body(&chat, SchemaMode::Constrained).expect("body");
            assert!(body["output_config"].get("effort").is_none(), "{hint:?}");
            assert!(body.get("thinking").is_none(), "{hint:?}");
        }
        chat.reasoning = Some(ReasoningEffort::Off);
        let body = request_body(&chat, SchemaMode::Constrained).expect("body");
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["thinking"], json!({"type": "between_tools"}));
    }

    #[test]
    fn should_keep_a_caller_ceiling_on_output_tokens() {
        let schema = schema();
        let parts = [ContentPart::Text("hello".to_owned())];
        let mut chat = request(&parts, &schema);
        chat.max_tokens = Some(4_096);
        assert_eq!(
            request_body(&chat, SchemaMode::Constrained).expect("body")["max_tokens"],
            4_096
        );
    }

    #[test]
    fn should_state_the_schema_after_the_paper_when_it_is_too_large_to_constrain() {
        let schema = schema();
        let parts = [ContentPart::Text("the paper".to_owned())];
        let body = request_body(&request(&parts, &schema), SchemaMode::InPrompt).expect("body");
        assert!(body.get("output_config").is_none(), "{body}");
        let content = body["messages"][0]["content"].as_array().expect("content");
        assert_eq!(content[0]["text"], "the paper");
        let instruction = content[1]["text"].as_str().expect("instruction");
        assert!(
            instruction.contains("\"additionalProperties\":false"),
            "{instruction}"
        );
    }

    #[test]
    fn should_keep_reasoning_off_when_the_schema_is_in_the_prompt() {
        let schema = schema();
        let parts = [ContentPart::Text("the paper".to_owned())];
        let mut chat = request(&parts, &schema);
        chat.reasoning = Some(ReasoningEffort::Off);
        let body = request_body(&chat, SchemaMode::InPrompt).expect("body");
        assert_eq!(body["output_config"], json!({"effort": "low"}));
        assert_eq!(body["thinking"], json!({"type": "between_tools"}));
    }

    #[test]
    fn should_strip_a_code_fence_around_an_unconstrained_answer() {
        assert_eq!(without_code_fence("```json\n{\"a\":1}\n```"), "{\"a\":1}");
        assert_eq!(without_code_fence("```\n{}\n```\n"), "{}");
        assert_eq!(without_code_fence("  {\"a\":\"```\"}  "), "{\"a\":\"```\"}");
        assert_eq!(
            without_code_fence("```json\n{\"a\":1}"),
            "```json\n{\"a\":1}"
        );
    }

    #[test]
    fn should_remove_unsupported_keywords_but_keep_properties_named_like_them() {
        let schema = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["minimum", "items"],
            "properties": {
                "minimum": {"type": "integer", "minimum": 0, "maximum": 5},
                "items": {
                    "type": "array", "maxItems": 3, "minItems": 2,
                    "items": {"type": "string", "maxLength": 80, "pattern": "^a"},
                },
                "choice": {"anyOf": [{"type": "string", "minLength": 1}, {"type": "null"}]},
                "one": {"type": "array", "minItems": 1, "items": {"type": "string"}},
            },
        });
        let cleaned = supported_schema(&schema);
        let properties = &cleaned["properties"];
        assert_eq!(properties["minimum"], json!({"type": "integer"}));
        assert_eq!(
            properties["items"],
            json!({"type": "array", "items": {"type": "string"}})
        );
        assert_eq!(properties["choice"]["anyOf"][0], json!({"type": "string"}));
        assert_eq!(properties["one"]["minItems"], 1);
        assert_eq!(cleaned["required"], json!(["minimum", "items"]));
        assert_eq!(cleaned["additionalProperties"], false);
    }

    #[test]
    fn should_rebuild_text_and_price_every_token_class_when_the_stream_ends() {
        let accumulator = feed_all(&[
            json!({"type": "message_start", "message": {"usage": {
                "input_tokens": 1_000, "cache_read_input_tokens": 10_000,
                "cache_creation_input_tokens": 2_000, "output_tokens": 1}}}),
            json!({"type": "content_block_delta", "index": 0,
                   "delta": {"type": "thinking_delta", "thinking": "hmm"}}),
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "text_delta", "text": "{\"a\":"}}),
            json!({"type": "content_block_delta", "index": 1,
                   "delta": {"type": "text_delta", "text": "1}"}}),
            json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                   "usage": {"output_tokens": 500}}),
            json!({"type": "message_stop"}),
        ]);
        assert_eq!(accumulator.progress("core").top_level_keys, 1);
        let parsed = accumulator.finish(sonnet_price()).expect("parsed");
        assert_eq!(parsed.content, "{\"a\":1}");
        assert_eq!(parsed.reasoning.as_deref(), Some("hmm"));
        assert_eq!(parsed.finish_reason.as_deref(), Some("stop"));
        assert_eq!(parsed.prompt_tokens, 13_000);
        assert_eq!(parsed.cached_tokens, 10_000);
        assert_eq!(parsed.completion_tokens, 500);
        assert_eq!(parsed.cost_source, CostSource::Priced);
        // 1k×2 + 10k×0.10 + 2k×2.5 + 500×10, per million.
        let expected = (2_000.0 + 1_000.0 + 5_000.0 + 5_000.0) / 1_000_000.0;
        assert!(
            (parsed.cost_usd - expected).abs() < 1e-12,
            "{}",
            parsed.cost_usd
        );
    }

    #[test]
    fn should_report_a_length_finish_when_the_answer_hit_max_tokens() {
        let accumulator = feed_all(&[
            json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "{\"a\":"}}),
            json!({"type": "message_delta", "delta": {"stop_reason": "max_tokens"}, "usage": {"output_tokens": 9}}),
        ]);
        let parsed = accumulator.finish(sonnet_price()).expect("parsed");
        assert_eq!(parsed.finish_reason.as_deref(), Some("length"));
        assert_eq!(parsed.content, "{\"a\":");
    }

    #[test]
    fn should_fail_when_the_model_refuses() {
        let accumulator = feed_all(&[json!({"type": "message_delta",
            "delta": {"stop_reason": "refusal"}, "usage": {"output_tokens": 3}})]);
        let error = accumulator.finish(sonnet_price()).expect_err("refusal");
        assert!(error.to_string().contains("refusal"), "{error}");
    }

    #[test]
    fn should_fail_when_the_stream_carries_an_error_event() {
        let accumulator = feed_all(&[json!({"type": "error",
            "error": {"type": "overloaded_error", "message": "Overloaded"}})]);
        let error = accumulator.finish(sonnet_price()).expect_err("error event");
        assert!(error.to_string().contains("Overloaded"), "{error}");
    }

    #[test]
    fn should_fail_when_the_stream_ends_with_nothing() {
        assert!(
            MessageAccumulator::default()
                .finish(sonnet_price())
                .is_err()
        );
    }

    #[test]
    fn should_reassemble_an_event_split_across_chunks() {
        let mut accumulator = MessageAccumulator::default();
        let line = format!(
            "data: {}\n\n",
            json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "é{}"}})
        );
        let bytes = line.as_bytes();
        let split = bytes.iter().position(|byte| *byte == 0xC3).expect("é") + 1;
        assert!(!accumulator.feed(&bytes[..split]).expect("head"));
        assert!(accumulator.feed(&bytes[split..]).expect("tail"));
        assert_eq!(
            accumulator.finish(sonnet_price()).expect("parsed").content,
            "é{}"
        );
    }

    #[test]
    fn should_not_count_pings_as_data_events() {
        let mut accumulator = MessageAccumulator::default();
        let received = accumulator
            .feed(b"event: ping\ndata: {\"type\": \"ping\"}\n\n")
            .expect("fed");
        assert!(!received);
    }

    #[test]
    fn should_have_no_price_for_an_unknown_model() {
        assert!(price("claude-unknown").is_none());
        assert!(price("claude-opus-5-5").is_some());
    }
}
