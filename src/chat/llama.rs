use std::collections::BTreeMap;
use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::BuildHasher;
use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use url::Url;

use crate::config::USER_AGENT;
use crate::error::KiwixError;
use crate::log_debug;

const MODEL: &str = "local";

// Longer than the Kiwix one: llama-server accepts the connection before the model is resident,
// and a container starting under compose resolves its name on the first request.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

const ERROR_BODY_BYTES: usize = 8 * 1024;

// One SSE line only ever holds a single delta. A partial line past this is a server that will
// never terminate it, and the agent runs under a container memory limit.
const MAX_PENDING_BYTES: usize = 1024 * 1024;
const SKIPPED_CHUNK_PREVIEW_CHARS: usize = 200;

// Retry only before the stream opens: llama-server returns 503 while weights are still loading,
// and a compose container can refuse connections briefly while starting up.
const MAX_ATTEMPTS: usize = 3;
const INITIAL_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(2);

pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub prompt_ms: Option<f64>,
    pub predicted_ms: Option<f64>,
    pub predicted_per_second: Option<f64>,
}

impl Stats {
    pub fn tokens_per_second(&self, elapsed: Duration) -> Option<f64> {
        if let Some(tps) = self.predicted_per_second {
            return Some(tps);
        }
        let tokens = self.completion_tokens.filter(|&n| n > 0)?;
        if let Some(ms) = self.predicted_ms.filter(|&ms| ms > 0.0) {
            return Some(tokens as f64 * 1000.0 / ms);
        }
        let secs = elapsed.as_secs_f64();
        (secs > 0.0).then(|| tokens as f64 / secs)
    }

    fn merge_usage(&mut self, usage: Usage) {
        if let Some(prompt) = usage.prompt_tokens {
            self.prompt_tokens = Some(prompt);
        }
        if let Some(completion) = usage.completion_tokens {
            self.completion_tokens = Some(completion);
        }
    }

    fn merge_timings(&mut self, timings: Timings) {
        if self.prompt_tokens.is_none() {
            self.prompt_tokens = timings.prompt_n;
        }
        if self.completion_tokens.is_none() {
            self.completion_tokens = timings.predicted_n;
        }
        if let Some(prompt_ms) = timings.prompt_ms {
            self.prompt_ms = Some(prompt_ms);
        }
        if let Some(predicted_ms) = timings.predicted_ms {
            self.predicted_ms = Some(predicted_ms);
        }
        if let Some(tps) = timings.predicted_per_second {
            self.predicted_per_second = Some(tps);
        }
    }

    fn into_option(self) -> Option<Self> {
        if self.prompt_tokens.is_none()
            && self.completion_tokens.is_none()
            && self.prompt_ms.is_none()
            && self.predicted_ms.is_none()
            && self.predicted_per_second.is_none()
        {
            None
        } else {
            Some(self)
        }
    }
}

pub struct Completion {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<String>,
    pub stats: Option<Stats>,
    pub truncated: bool,
}

#[derive(Clone, Default)]
pub struct LlamaOptions {
    pub max_tokens: Option<u32>,
    pub temperature: Option<f64>,
    pub seed: Option<u64>,
    pub api_key: Option<String>,
}

// Redact `api_key` so debug formatting can never leak the bearer token into logs or panics.
impl fmt::Debug for LlamaOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlamaOptions")
            .field("max_tokens", &self.max_tokens)
            .field("temperature", &self.temperature)
            .field("seed", &self.seed)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

pub struct Llama {
    http: reqwest::Client,
    endpoint: Url,
    max_tokens: Option<u32>,
    temperature: Option<f64>,
    seed: Option<u64>,
    auth: Option<HeaderValue>,
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    error: Option<ChunkError>,
    #[serde(default)]
    usage: Option<Usage>,
    #[serde(default)]
    timings: Option<Timings>,
}

#[derive(Deserialize)]
struct Usage {
    #[serde(default)]
    prompt_tokens: Option<u64>,
    #[serde(default)]
    completion_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct Timings {
    #[serde(default)]
    prompt_n: Option<u64>,
    #[serde(default)]
    prompt_ms: Option<f64>,
    #[serde(default)]
    predicted_n: Option<u64>,
    #[serde(default)]
    predicted_ms: Option<f64>,
    #[serde(default)]
    predicted_per_second: Option<f64>,
}

#[derive(Deserialize)]
struct ChunkError {
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<DeltaToolCall>,
}

#[derive(Deserialize)]
struct DeltaToolCall {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: DeltaFunction,
}

#[derive(Default, Deserialize)]
struct DeltaFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Default)]
struct Partial {
    id: String,
    name: String,
    arguments: String,
}

impl Llama {
    pub fn new(
        base: &Url,
        idle_timeout: Duration,
        options: LlamaOptions,
    ) -> Result<Self, KiwixError> {
        let auth = match options.api_key {
            Some(key) => {
                let mut header = HeaderValue::from_str(&format!("Bearer {key}"))
                    .map_err(|_| KiwixError::InvalidApiKey)?;
                header.set_sensitive(true);
                Some(header)
            }
            None => None,
        };

        // `read_timeout`, not `timeout`: reqwest's total deadline runs until the response body
        // finishes, so on a streaming endpoint it kills a healthy answer part-written. This bounds
        // silence between chunks instead, which is what a stalled generation actually looks like.
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(idle_timeout)
            .build()?;

        Ok(Self {
            http,
            endpoint: base.join("/v1/chat/completions")?,
            max_tokens: options.max_tokens,
            temperature: options.temperature,
            seed: options.seed,
            auth,
        })
    }

    pub fn max_tokens(&self) -> Option<u32> {
        self.max_tokens
    }

    pub async fn complete(
        &self,
        messages: &[Value],
        tools: &[Value],
        tokens: &Sender<String>,
    ) -> Result<Completion, KiwixError> {
        let mut body = json!({
            "model": MODEL,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if let Some(max_tokens) = self.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        if let Some(temperature) = self.temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(seed) = self.seed {
            body["seed"] = json!(seed);
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
            body["tool_choice"] = Value::String("auto".to_string());
        }

        log_debug!("POST {}", self.endpoint);
        let payload = Bytes::from(
            serde_json::to_vec(&body).expect("a `Value` built from `json!` serializes"),
        );
        let response = self.send_with_retry(payload).await?;

        let mut content = String::new();
        let mut calls: BTreeMap<usize, Partial> = BTreeMap::new();
        let mut finish_reason = None;
        let mut stats = Stats::default();
        let mut truncated = false;
        let mut pending = Vec::new();
        let mut stream = response.bytes_stream();

        while let Some(bytes) = stream.next().await {
            pending.extend_from_slice(&bytes?);

            while let Some(cut) = pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = pending.drain(..=cut).collect();
                let Ok(line) = std::str::from_utf8(&line) else {
                    continue;
                };
                let Some(payload) = line.trim().strip_prefix("data:") else {
                    continue;
                };
                let payload = payload.trim();
                if payload.is_empty() || payload == "[DONE]" {
                    continue;
                }
                let chunk = match serde_json::from_str::<Chunk>(payload) {
                    Ok(chunk) => chunk,
                    Err(err) => {
                        log_debug!(
                            "llama";
                            skipped_chunk = preview(payload, SKIPPED_CHUNK_PREVIEW_CHARS),
                            error = err,
                        );
                        continue;
                    }
                };

                if let Some(failure) = chunk.error {
                    return Err(KiwixError::Model {
                        message: failure.message,
                    });
                }

                if let Some(usage) = chunk.usage {
                    stats.merge_usage(usage);
                }
                if let Some(timings) = chunk.timings {
                    stats.merge_timings(timings);
                }

                for choice in chunk.choices {
                    if let Some(reason) = choice.finish_reason {
                        if reason == "length" {
                            truncated = true;
                        }
                        finish_reason = Some(reason);
                    }

                    if let Some(text) = choice.delta.content
                        && !text.is_empty()
                    {
                        content.push_str(&text);
                        if tokens.send(text).await.is_err() {
                            return Ok(Completion {
                                content,
                                tool_calls: assemble(calls),
                                finish_reason,
                                stats: stats.into_option(),
                                truncated,
                            });
                        }
                    }

                    for call in choice.delta.tool_calls {
                        let slot = calls.entry(call.index).or_default();
                        if let Some(id) = call.id {
                            slot.id = id;
                        }
                        if let Some(name) = call.function.name {
                            slot.name = name;
                        }
                        if let Some(arguments) = call.function.arguments {
                            slot.arguments.push_str(&arguments);
                        }
                    }
                }
            }

            // Every complete line was drained above, so what is left is one partial line.
            if pending.len() > MAX_PENDING_BYTES {
                return Err(KiwixError::Model {
                    message: format!(
                        "the stream sent over {MAX_PENDING_BYTES} bytes with no line break"
                    ),
                });
            }
        }

        Ok(Completion {
            content,
            tool_calls: assemble(calls),
            finish_reason,
            stats: stats.into_option(),
            truncated,
        })
    }

    async fn send_with_retry(&self, payload: Bytes) -> Result<reqwest::Response, KiwixError> {
        for attempt in 0..MAX_ATTEMPTS {
            let mut request = self
                .http
                .post(self.endpoint.clone())
                .header(CONTENT_TYPE, "application/json");
            if let Some(auth) = &self.auth {
                request = request.header(AUTHORIZATION, auth.clone());
            }

            match request.body(payload.clone()).send().await {
                Ok(mut response) => {
                    let status = response.status();
                    if status == StatusCode::SERVICE_UNAVAILABLE && attempt + 1 < MAX_ATTEMPTS {
                        let delay = backoff_delay(attempt);
                        log_debug!(
                            "llama-server returned 503 (attempt {}/{MAX_ATTEMPTS}), retrying in {}ms",
                            attempt + 1,
                            delay.as_millis()
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }

                    // Not `error_for_status`: that drops the body, and llama-server puts the one
                    // useful line ("model not loaded", a context-size refusal) in it.
                    if !status.is_success() {
                        return Err(KiwixError::Model {
                            message: model_failure(status, &error_body(&mut response).await),
                        });
                    }

                    return Ok(response);
                }
                Err(err) if err.is_connect() && attempt + 1 < MAX_ATTEMPTS => {
                    let delay = backoff_delay(attempt);
                    log_debug!(
                        "could not connect to llama-server (attempt {}/{MAX_ATTEMPTS}), retrying in {}ms",
                        attempt + 1,
                        delay.as_millis()
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(err) => return Err(err.into()),
            }
        }

        unreachable!("MAX_ATTEMPTS is at least 1 and the last iteration always returns")
    }
}

fn backoff_delay(attempt: usize) -> Duration {
    let shift = u32::try_from(attempt).unwrap_or(u32::MAX).min(10);
    let base = INITIAL_BACKOFF
        .saturating_mul(1u32 << shift)
        .min(MAX_BACKOFF);
    let jitter_cap = (base.as_millis() as u64) / 4;
    if jitter_cap == 0 {
        return base;
    }
    let rand = RandomState::new().hash_one(attempt);
    base + Duration::from_millis(rand % jitter_cap)
}

async fn error_body(response: &mut reqwest::Response) -> String {
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        let room = ERROR_BODY_BYTES.saturating_sub(body.len());
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() >= ERROR_BODY_BYTES {
            break;
        }
    }

    String::from_utf8_lossy(&body).into_owned()
}

fn model_failure(status: StatusCode, body: &str) -> String {
    let detail = serde_json::from_str::<Chunk>(body)
        .ok()
        .and_then(|chunk| chunk.error)
        .map(|failure| failure.message)
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| body.trim().chars().take(400).collect());

    if detail.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {detail}")
    }
}

fn assemble(calls: BTreeMap<usize, Partial>) -> Vec<ToolCall> {
    calls
        .into_iter()
        .filter(|(_, partial)| !partial.name.is_empty())
        .map(|(index, partial)| ToolCall {
            // A template that omits the id still needs one to tie the tool result back to the call.
            id: if partial.id.is_empty() {
                format!("call_{index}")
            } else {
                partial.id
            },
            name: partial.name,
            arguments: partial.arguments,
        })
        .collect()
}

fn preview(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_truncates_on_character_boundaries() {
        assert_eq!(preview("short", 10), "short");
        assert_eq!(preview("αβγδε", 3), "αβγ");
    }

    #[test]
    fn tokens_per_second_prefers_reported_rate_then_predicted_ms_then_elapsed() {
        let reported = Stats {
            completion_tokens: Some(100),
            predicted_ms: Some(2000.0),
            predicted_per_second: Some(41.5),
            ..Stats::default()
        };
        assert_eq!(
            reported.tokens_per_second(Duration::from_secs(5)),
            Some(41.5)
        );

        let from_predicted = Stats {
            completion_tokens: Some(100),
            predicted_ms: Some(2000.0),
            ..Stats::default()
        };
        assert_eq!(
            from_predicted.tokens_per_second(Duration::from_secs(5)),
            Some(50.0)
        );

        let from_elapsed = Stats {
            completion_tokens: Some(50),
            ..Stats::default()
        };
        assert_eq!(
            from_elapsed.tokens_per_second(Duration::from_secs(2)),
            Some(25.0)
        );

        assert_eq!(
            Stats::default().tokens_per_second(Duration::from_secs(2)),
            None
        );
    }
}
