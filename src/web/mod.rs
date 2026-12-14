pub mod queue;
pub mod sessions;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::Frame;
use hyper::header::CONTENT_TYPE;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{HeaderMap, Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;

use crate::chat::{Chat, Update};
use crate::config::{
    MAX_QUESTION_BYTES, MAX_SESSIONS, MIN_QUESTION_BYTES, MIN_TURN_CHARS, QUESTION_BUDGET_SHARE,
    answer_reserve_chars,
};
use crate::log_info;
use crate::log_warn;
use queue::Gate;
use sessions::Sessions;

const PAGE: &str = include_str!("index.html");

// Sustained EMFILE would otherwise turn the accept loop into a spin of failed syscalls and logs.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

pub struct WebConfig {
    pub listen: SocketAddr,
    pub max_concurrent: usize,
    pub max_queued: usize,
    pub context_chars: usize,
}

#[derive(Deserialize)]
struct Ask {
    session: String,
    message: String,
}

pub struct State {
    chat: Chat,
    gate: Gate,
    sessions: Sessions,
    max_question_bytes: usize,
    next_request_id: AtomicU64,
}

// Approximate English characters per token, matching `chat::history::cost`.
const CHARS_PER_ANSWER_TOKEN: usize = 4;

fn answer_reserve_for(context_chars: usize, max_answer_tokens: Option<u32>) -> usize {
    match max_answer_tokens {
        Some(tokens) => (tokens as usize).saturating_mul(CHARS_PER_ANSWER_TOKEN),
        None => answer_reserve_chars(context_chars),
    }
}

// `--context-chars` bounds the whole context window, so the system prompt, the tool schemas, and
// the reserve for the model's answer come out before the turns share what is left.
fn turn_budget(context_chars: usize, fixed_chars: usize, answer_reserve: usize) -> usize {
    context_chars
        .saturating_sub(fixed_chars)
        .saturating_sub(answer_reserve)
}

impl State {
    pub fn new(chat: Chat, config: &WebConfig) -> Self {
        let reserve = answer_reserve_for(config.context_chars, chat.max_answer_tokens());
        let turns = turn_budget(config.context_chars, chat.fixed_chars(), reserve);
        if turns < MIN_TURN_CHARS {
            log_warn!(
                "--context-chars {} leaves under {MIN_TURN_CHARS} characters for the conversation \
                 after the {} the system prompt and tool schemas take and the {reserve} reserved \
                 for the answer",
                config.context_chars,
                chat.fixed_chars()
            );
        }

        Self {
            gate: Gate::new(config.max_concurrent, config.max_queued),
            sessions: Sessions::new(MAX_SESSIONS, turns.max(MIN_TURN_CHARS)),
            // A question that alone overruns the budget is refused up front rather than sent to be
            // rejected by the model's context window.
            max_question_bytes: (config.context_chars / QUESTION_BUDGET_SHARE)
                .clamp(MIN_QUESTION_BYTES, MAX_QUESTION_BYTES),
            next_request_id: AtomicU64::new(1),
            chat,
        }
    }

    pub fn next_request_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::Relaxed)
    }
}

pub async fn serve(config: WebConfig, chat: Chat) -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind(config.listen).await?;
    let state = Arc::new(State::new(chat, &config));
    log_info!("kiwix-agent chat on http://{}", listener.local_addr()?);

    loop {
        let (stream, _) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(err) => {
                log_warn!("accept failed: {err}");
                tokio::time::sleep(ACCEPT_BACKOFF).await;
                continue;
            }
        };
        let state = state.clone();

        tokio::task::spawn(async move {
            let service = service_fn(move |request| route(state.clone(), request));
            if let Err(err) = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service)
                .await
            {
                crate::log_debug!("connection ended: {err}");
            }
        });
    }
}

pub async fn route<B>(
    state: Arc<State>,
    request: Request<B>,
) -> Result<Response<BoxBody<Bytes, Infallible>>, Infallible>
where
    B: hyper::body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let response = match (request.method(), request.uri().path()) {
        (&Method::GET, "/") => page(),
        (&Method::POST, "/chat") => ask(state, request).await,
        _ => status(StatusCode::NOT_FOUND, "not found"),
    };

    Ok(response)
}

fn page() -> Response<BoxBody<Bytes, Infallible>> {
    Response::builder()
        .header("content-type", "text/html; charset=utf-8")
        .body(fixed(PAGE))
        .expect("the page response is valid")
}

fn status(code: StatusCode, message: &'static str) -> Response<BoxBody<Bytes, Infallible>> {
    Response::builder()
        .status(code)
        .header("content-type", "text/plain; charset=utf-8")
        .body(fixed(message))
        .expect("the status response is valid")
}

// `from_static`: the page and every status message are already in the binary, so serving one
// needs no copy.
fn fixed(text: &'static str) -> BoxBody<Bytes, Infallible> {
    Full::new(Bytes::from_static(text.as_bytes())).boxed()
}

// Requiring the JSON content type keeps `/chat` out of the set of requests a browser will send
// cross-origin without a preflight, which this server answers with a 404.
fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|raw| raw.split(';').next().unwrap_or(raw).trim())
        .is_some_and(|essence| essence.eq_ignore_ascii_case("application/json"))
}

async fn ask<B>(state: Arc<State>, request: Request<B>) -> Response<BoxBody<Bytes, Infallible>>
where
    B: hyper::body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    if !is_json(request.headers()) {
        return status(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "expected content-type: application/json",
        );
    }

    let limited = Limited::new(request.into_body(), state.max_question_bytes);
    let Ok(collected) = limited.collect().await else {
        return status(StatusCode::PAYLOAD_TOO_LARGE, "question too long");
    };
    let bytes = collected.to_bytes();
    let Ok(ask) = serde_json::from_slice::<Ask>(&bytes) else {
        return status(
            StatusCode::BAD_REQUEST,
            "expected {\"session\":…,\"message\":…}",
        );
    };

    let request_id = state.next_request_id();
    let (updates, receiver) = tokio::sync::mpsc::channel::<Update>(64);

    let worker = tokio::task::spawn(async move {
        let Some(_permit) = state.gate.enter(&updates).await else {
            let _ = updates
                .send(Update::Failed(
                    "Too many questions are already waiting. Try again shortly.".to_string(),
                ))
                .await;
            return;
        };

        let history = state.sessions.get(&ask.session).await;
        let mut history = history.lock().await;
        state
            .chat
            .answer_request(request_id, &mut history, ask.message, updates)
            .await;
    });

    stream_updates(receiver, worker)
}

// Awaiting the worker handle after the channel closes surfaces a panic to the browser as a
// `Failed` event instead of an empty, silent EOF.
fn stream_updates(
    receiver: tokio::sync::mpsc::Receiver<Update>,
    worker: tokio::task::JoinHandle<()>,
) -> Response<BoxBody<Bytes, Infallible>> {
    let events = futures_util::stream::unfold(
        (receiver, Some(worker)),
        |(mut receiver, mut worker)| async move {
            if let Some(update) = receiver.recv().await {
                return Some((
                    Ok(Frame::data(Bytes::from(encode(&update)))),
                    (receiver, worker),
                ));
            }
            if let Err(err) = worker.take()?.await {
                log_warn!("chat task failed: {err}");
                let update = Update::Failed("The request failed unexpectedly.".to_string());
                return Some((
                    Ok(Frame::data(Bytes::from(encode(&update)))),
                    (receiver, None),
                ));
            }
            None
        },
    );

    Response::builder()
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-store")
        .body(BoxBody::new(StreamBody::new(events)))
        .expect("the stream response is valid")
}

fn encode(update: &Update) -> String {
    let payload = match update {
        Update::Queued(position) => json!({"queued": position}),
        Update::Tool { name, arguments } => json!({"tool": name, "arguments": arguments}),
        Update::Token(text) => json!({"token": text}),
        Update::Done => json!({"done": true}),
        Update::Failed(reason) => json!({"error": reason}),
    };

    format!("data: {payload}\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::LlamaOptions;
    use crate::chat::history::Turn;
    use crate::config::Config;
    use url::Url;

    #[tokio::test]
    async fn a_panicking_chat_task_sends_a_failed_event_and_closes_the_stream() {
        let (updates, receiver) = tokio::sync::mpsc::channel::<Update>(8);
        let worker = tokio::task::spawn(async move {
            let _ = updates.send(Update::Token("partial".to_string())).await;
            panic!("simulated chat panic");
        });

        let response = stream_updates(receiver, worker);
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("the stream collects")
            .to_bytes();
        let body = String::from_utf8_lossy(&bytes);

        assert!(body.contains(r#"data: {"token":"partial"}"#), "{body}");
        assert!(
            body.contains(r#"data: {"error":"The request failed unexpectedly."}"#),
            "{body}"
        );
    }

    fn test_state(context_chars: usize) -> (State, usize) {
        let llama_url = "http://127.0.0.1:8081".parse().expect("a valid URL");
        let chat = Chat::new(&Config::default(), &llama_url, 4, LlamaOptions::default())
            .expect("the chat builds");
        let fixed = chat.fixed_chars();
        let config = WebConfig {
            listen: "127.0.0.1:0".parse().expect("a valid address"),
            max_concurrent: 1,
            max_queued: 4,
            context_chars,
        };
        (State::new(chat, &config), fixed)
    }

    #[test]
    fn turn_budget_subtracts_the_fixed_overhead_and_the_answer_reserve() {
        assert_eq!(
            turn_budget(6_000, 2_400, answer_reserve_for(6_000, None)),
            2_100
        );
        assert_eq!(
            turn_budget(8_000, 2_400, answer_reserve_for(8_000, None)),
            3_600
        );
        assert_eq!(
            turn_budget(6_000, 2_400, answer_reserve_for(6_000, Some(512))),
            1_552
        );
    }

    #[test]
    fn turn_budget_saturates_at_zero_when_context_is_too_small() {
        assert_eq!(
            turn_budget(2_000, 2_400, answer_reserve_for(2_000, None)),
            0
        );
        assert_eq!(
            turn_budget(3_000, 2_400, answer_reserve_for(3_000, None)),
            0
        );
    }

    #[tokio::test]
    async fn state_new_deducts_the_answer_reserve_from_session_history() {
        let context_chars = 6_000;
        let (state, fixed) = test_state(context_chars);
        let turns_budget = turn_budget(
            context_chars,
            fixed,
            answer_reserve_for(context_chars, None),
        );
        let without_reserve = context_chars - fixed;
        assert!(turns_budget < without_reserve);

        // Two turns whose combined length exceeds the reserved budget but would have fit without
        // the answer reserve: the first must be evicted.
        let half = (turns_budget + without_reserve) / 4;
        assert!(half * 2 > turns_budget);
        assert!(half * 2 < without_reserve);

        let session = state.sessions.get("phone").await;
        let mut history = session.lock().await;
        history.push(Turn::User("a".repeat(half)));
        history.push(Turn::User("b".repeat(half)));

        let messages = history.messages("sys");
        assert_eq!(
            messages.len(),
            2,
            "only system + the newest turn should fit"
        );
        assert!(messages[1]["content"].as_str().unwrap().starts_with('b'));
    }

    #[tokio::test]
    async fn state_new_floors_the_session_budget_at_min_turn_chars() {
        let (state, _fixed) = test_state(1_000);
        let session = state.sessions.get("phone").await;
        let mut history = session.lock().await;
        let piece = MIN_TURN_CHARS / 2;
        history.push(Turn::User("a".repeat(piece)));
        history.push(Turn::User("b".repeat(piece)));

        let messages = history.messages("sys");
        assert_eq!(
            messages.len(),
            3,
            "system + both turns fit in MIN_TURN_CHARS"
        );
    }

    #[test]
    fn request_ids_increase_monotonically_from_one() {
        let kiwix = Url::parse("http://127.0.0.1:8080").expect("valid URL");
        let llama = Url::parse("http://127.0.0.1:8081").expect("valid URL");
        let chat = Chat::new(&Config::new(kiwix), &llama, 4, LlamaOptions::default())
            .expect("chat builds");
        let config = WebConfig {
            listen: "127.0.0.1:0".parse().expect("valid address"),
            max_concurrent: 1,
            max_queued: 4,
            context_chars: 6_000,
        };
        let state = State::new(chat, &config);

        assert_eq!(state.next_request_id(), 1);
        assert_eq!(state.next_request_id(), 2);
        assert_eq!(state.next_request_id(), 3);
    }
}
