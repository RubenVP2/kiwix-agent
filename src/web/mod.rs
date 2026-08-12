pub mod queue;
pub mod sessions;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::body::Frame;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;

use crate::chat::{Chat, Update};
use crate::config::MAX_SESSIONS;
use crate::log_info;
use crate::log_warn;
use queue::Gate;
use sessions::Sessions;

const PAGE: &str = include_str!("index.html");

const MAX_QUESTION_BYTES: usize = 8 * 1024;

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
}

impl State {
    pub fn new(chat: Chat, config: &WebConfig) -> Self {
        Self {
            chat,
            gate: Gate::new(config.max_concurrent, config.max_queued),
            sessions: Sessions::new(MAX_SESSIONS, config.context_chars),
        }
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

fn status(code: StatusCode, message: &str) -> Response<BoxBody<Bytes, Infallible>> {
    Response::builder()
        .status(code)
        .header("content-type", "text/plain; charset=utf-8")
        .body(fixed(message))
        .expect("the status response is valid")
}

fn fixed(text: &str) -> BoxBody<Bytes, Infallible> {
    Full::new(Bytes::from(text.to_string())).boxed()
}

async fn ask<B>(state: Arc<State>, request: Request<B>) -> Response<BoxBody<Bytes, Infallible>>
where
    B: hyper::body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let limited = Limited::new(request.into_body(), MAX_QUESTION_BYTES);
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

    let (updates, receiver) = tokio::sync::mpsc::channel::<Update>(64);

    tokio::task::spawn(async move {
        let Some(_permit) = state.gate.enter(&updates).await else {
            let _ = updates
                .send(Update::Failed(
                    "Too many questions are already waiting. Try again shortly.".to_string(),
                ))
                .await;
            return;
        };

        let mut history = state.sessions.take(&ask.session).await;
        state.chat.answer(&mut history, ask.message, updates).await;
        state.sessions.put(ask.session, history).await;
    });

    let events = futures_util::stream::unfold(receiver, |mut receiver| async move {
        let update = receiver.recv().await?;
        Some((Ok(Frame::data(Bytes::from(encode(&update)))), receiver))
    });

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
