#![cfg(feature = "chat")]

use std::convert::Infallible;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::BodyExt;
use http_body_util::Full;
use http_body_util::combinators::BoxBody;
use hyper::{Request, StatusCode};
use url::Url;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use kiwix_agent::Config;
use kiwix_agent::chat::{Chat, LlamaOptions};
use kiwix_agent::web::{State, WebConfig, route};

fn sse(chunks: &[&str]) -> String {
    let mut body = String::new();
    for chunk in chunks {
        body.push_str("data: ");
        body.push_str(chunk);
        body.push_str("\n\n");
    }
    body.push_str("data: [DONE]\n\n");
    body
}

fn config() -> WebConfig {
    WebConfig {
        listen: "127.0.0.1:0".parse().expect("a valid address"),
        max_concurrent: 1,
        max_queued: 4,
        context_chars: 6_000,
    }
}

async fn state_for(kiwix: &MockServer, llama: &MockServer) -> Arc<State> {
    let llama_url = Url::parse(&llama.uri()).expect("a valid URL");
    state_with(kiwix, llama_url).await
}

async fn state_with(kiwix: &MockServer, llama_url: Url) -> Arc<State> {
    let kiwix_url = Url::parse(&kiwix.uri()).expect("a valid URL");
    let chat = Chat::new(
        &Config::new(kiwix_url),
        &llama_url,
        4,
        LlamaOptions::default(),
    )
    .expect("the chat builds");
    Arc::new(State::new(chat, &config()))
}

fn unreachable_url() -> Url {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds an ephemeral port");
    let port = listener.local_addr().expect("a local address").port();
    drop(listener);
    Url::parse(&format!("http://127.0.0.1:{port}")).expect("a valid URL")
}

async fn body_of(response: hyper::Response<BoxBody<Bytes, Infallible>>) -> String {
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("the body collects")
        .to_bytes();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn empty() -> Full<Bytes> {
    Full::new(Bytes::new())
}

fn get(uri: &str) -> Request<Full<Bytes>> {
    Request::builder()
        .method("GET")
        .uri(uri)
        .body(empty())
        .expect("a valid request")
}

fn post(body: &str) -> Request<Full<Bytes>> {
    Request::builder()
        .method("POST")
        .uri("/chat")
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .expect("a valid request")
}

fn post_as(content_type: &str, body: &str) -> Request<Full<Bytes>> {
    Request::builder()
        .method("POST")
        .uri("/chat")
        .header("content-type", content_type)
        .body(Full::new(Bytes::from(body.to_string())))
        .expect("a valid request")
}

#[tokio::test]
async fn the_root_serves_the_page() {
    let kiwix = MockServer::start().await;
    let llama = MockServer::start().await;
    let state = state_for(&kiwix, &llama).await;

    let response = route(state, get("/")).await.expect("route is infallible");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-type"],
        "text/html; charset=utf-8"
    );
    let body = body_of(response).await;
    assert!(body.contains("<!doctype html>"), "{body}");
    assert!(
        body.contains("EventSource") || body.contains("fetch"),
        "{body}"
    );
}

#[tokio::test]
async fn an_unknown_path_is_a_404() {
    let kiwix = MockServer::start().await;
    let llama = MockServer::start().await;
    let state = state_for(&kiwix, &llama).await;

    let response = route(state, get("/favicon.ico"))
        .await
        .expect("route is infallible");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_question_streams_tokens_then_done() {
    let kiwix = MockServer::start().await;
    let llama = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            sse(&[r#"{"choices":[{"delta":{"content":"hello"}}]}"#]),
            "text/event-stream",
        ))
        .mount(&llama)
        .await;
    let state = state_for(&kiwix, &llama).await;

    let response = route(state, post(r#"{"session":"phone","message":"hi"}"#))
        .await
        .expect("route is infallible");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let body = body_of(response).await;
    assert!(body.contains(r#"data: {"token":"hello"}"#), "{body}");
    assert!(body.contains(r#"data: {"done":true}"#), "{body}");
}

#[tokio::test]
async fn a_malformed_body_is_a_400() {
    let kiwix = MockServer::start().await;
    let llama = MockServer::start().await;
    let state = state_for(&kiwix, &llama).await;

    let response = route(state, post("not json"))
        .await
        .expect("route is infallible");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_oversized_body_is_refused() {
    let kiwix = MockServer::start().await;
    let llama = MockServer::start().await;
    let state = state_for(&kiwix, &llama).await;

    let body = "x".repeat(64 * 1024);

    let response = route(state, post(&body))
        .await
        .expect("route is infallible");

    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_charset_suffix_on_the_json_content_type_is_accepted() {
    let kiwix = MockServer::start().await;
    let llama = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            sse(&[r#"{"choices":[{"delta":{"content":"hello"}}]}"#]),
            "text/event-stream",
        ))
        .mount(&llama)
        .await;
    let state = state_for(&kiwix, &llama).await;

    let response = route(
        state,
        post_as(
            "application/json; charset=utf-8",
            r#"{"session":"phone","message":"hi"}"#,
        ),
    )
    .await
    .expect("route is infallible");

    assert_eq!(response.status(), StatusCode::OK);
}

// A browser will send `text/plain` cross-origin with no preflight; `application/json` will not.
#[tokio::test]
async fn a_body_that_does_not_declare_json_is_refused() {
    let kiwix = MockServer::start().await;
    let llama = MockServer::start().await;
    let state = state_for(&kiwix, &llama).await;

    let response = route(
        state,
        post_as("text/plain", r#"{"session":"phone","message":"hi"}"#),
    )
    .await
    .expect("route is infallible");

    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test]
async fn a_question_larger_than_its_share_of_the_context_is_refused() {
    let kiwix = MockServer::start().await;
    let llama = MockServer::start().await;
    let state = state_for(&kiwix, &llama).await;

    // A quarter of the 6 000-character budget, so 1 500 bytes; 4 KB is over it and under the 8 KB
    // ceiling the old fixed cap used.
    let body = format!(r#"{{"session":"phone","message":"{}"}}"#, "x".repeat(4096));

    let response = route(state, post(&body))
        .await
        .expect("route is infallible");

    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn an_unreachable_llama_server_streams_an_error_event() {
    let kiwix = MockServer::start().await;
    let state = state_with(&kiwix, unreachable_url()).await;

    let response = route(state, post(r#"{"session":"phone","message":"hi"}"#))
        .await
        .expect("route is infallible");
    let body = body_of(response).await;

    assert!(body.contains(r#""error""#), "{body}");
}
