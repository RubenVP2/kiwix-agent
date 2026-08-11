pub mod history;
pub mod llama;
pub mod tools;

use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc::Sender;
use url::Url;

use crate::config::Config;
use crate::error::KiwixError;
use crate::log_warn;
use crate::server::KiwixServer;
use history::{History, Turn};
use llama::Llama;

pub const SYSTEM_PROMPT: &str = "You answer questions using an offline library of ZIM archives. \
     Call list_books to learn the available book names, pass one as `book` to search_articles, \
     then feed a result's URL to get_article. Base your answer on what the tools return rather \
     than on memory, and say so when the library holds nothing on the subject. Answer in the \
     language the question was asked in, and keep it short.";

const EXHAUSTED: &str =
    "I could not reach an answer within the allowed number of tool calls. Try a narrower question.";

#[derive(Debug)]
pub enum Update {
    Queued(usize),
    Tool { name: String, arguments: String },
    Token(String),
    Done,
    Failed(String),
}

pub struct Chat {
    server: KiwixServer,
    llama: Llama,
    tools: Vec<Value>,
    max_tool_rounds: u32,
}

impl Chat {
    pub fn new(config: &Config, llama_url: &Url, max_tool_rounds: u32) -> Result<Self, KiwixError> {
        Ok(Self {
            server: KiwixServer::new(config)?,
            llama: Llama::new(llama_url, generation_timeout(config.timeout))?,
            tools: tools::tool_schemas(),
            max_tool_rounds,
        })
    }

    pub async fn answer(&self, history: &mut History, question: String, updates: Sender<Update>) {
        history.push(Turn::User(question));

        let (tokens, mut sink) = tokio::sync::mpsc::channel::<String>(64);
        let forward = updates.clone();
        let pump = tokio::spawn(async move {
            let mut answer = String::new();
            while let Some(token) = sink.recv().await {
                answer.push_str(&token);
                if forward.send(Update::Token(token)).await.is_err() {
                    return None;
                }
            }
            Some(answer)
        });

        let outcome = self.rounds(history, &tokens, &updates).await;
        drop(tokens);
        let streamed = pump.await.ok().flatten();

        match outcome {
            Ok(()) => {
                if let Some(streamed) = streamed.filter(|text| !text.is_empty()) {
                    history.push(Turn::Assistant(streamed));
                }
                let _ = updates.send(Update::Done).await;
            }
            Err(reason) => {
                let _ = updates.send(Update::Failed(reason)).await;
            }
        }
    }

    async fn rounds(
        &self,
        history: &mut History,
        tokens: &Sender<String>,
        updates: &Sender<Update>,
    ) -> Result<(), String> {
        for _ in 0..self.max_tool_rounds {
            let messages = history.messages(SYSTEM_PROMPT);
            let completion = self
                .llama
                .complete(&messages, &self.tools, tokens)
                .await
                .map_err(|err| {
                    log_warn!("could not reach llama-server: {err}");
                    format!("Could not reach llama-server: {}", err.user_message())
                })?;

            if completion.tool_calls.is_empty() {
                return Ok(());
            }

            for call in completion.tool_calls {
                let sent = updates
                    .send(Update::Tool {
                        name: call.name.clone(),
                        arguments: call.arguments.clone(),
                    })
                    .await;
                if sent.is_err() {
                    return Ok(());
                }

                let result = tools::dispatch(&self.server, &call.name, &call.arguments).await;
                history.push(Turn::Tool {
                    name: call.name,
                    content: result,
                });
            }
        }

        let _ = tokens.send(EXHAUSTED.to_string()).await;
        Ok(())
    }
}

fn generation_timeout(request: Duration) -> Duration {
    request.max(Duration::from_secs(300))
}
