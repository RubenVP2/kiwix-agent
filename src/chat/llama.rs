use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::CONTENT_TYPE;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use url::Url;

use crate::config::USER_AGENT;
use crate::error::KiwixError;
use crate::log_debug;

const MODEL: &str = "local";

pub struct ToolCall {
    pub name: String,
    pub arguments: String,
}

pub struct Completion {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
}

pub struct Llama {
    http: reqwest::Client,
    endpoint: Url,
}

#[derive(Deserialize)]
struct Chunk {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    error: Option<ChunkError>,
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
    function: DeltaFunction,
}

#[derive(Default, Deserialize)]
struct DeltaFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

impl Llama {
    pub fn new(base: &Url, timeout: Duration) -> Result<Self, KiwixError> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(timeout)
            .build()?;

        Ok(Self {
            http,
            endpoint: base.join("/v1/chat/completions")?,
        })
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
        });
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
            body["tool_choice"] = Value::String("auto".to_string());
        }

        log_debug!("POST {}", self.endpoint);
        let payload = serde_json::to_vec(&body).expect("a `Value` built from `json!` serializes");
        let response = self
            .http
            .post(self.endpoint.clone())
            .header(CONTENT_TYPE, "application/json")
            .body(payload)
            .send()
            .await?
            .error_for_status()?;

        let mut content = String::new();
        let mut calls: BTreeMap<usize, (String, String)> = BTreeMap::new();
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
                let Ok(chunk) = serde_json::from_str::<Chunk>(payload) else {
                    continue;
                };

                if let Some(failure) = chunk.error {
                    return Err(KiwixError::Model {
                        message: failure.message,
                    });
                }

                for choice in chunk.choices {
                    if let Some(text) = choice.delta.content
                        && !text.is_empty()
                    {
                        content.push_str(&text);
                        if tokens.send(text).await.is_err() {
                            return Ok(Completion {
                                content,
                                tool_calls: assemble(calls),
                            });
                        }
                    }

                    for call in choice.delta.tool_calls {
                        let slot = calls.entry(call.index).or_default();
                        if let Some(name) = call.function.name {
                            slot.0 = name;
                        }
                        if let Some(arguments) = call.function.arguments {
                            slot.1.push_str(&arguments);
                        }
                    }
                }
            }
        }

        Ok(Completion {
            content,
            tool_calls: assemble(calls),
        })
    }
}

fn assemble(calls: BTreeMap<usize, (String, String)>) -> Vec<ToolCall> {
    calls
        .into_values()
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, arguments)| ToolCall { name, arguments })
        .collect()
}
