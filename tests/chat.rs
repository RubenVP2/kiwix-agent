use std::time::Duration;

use serde_json::json;
use url::Url;
use wiremock::matchers::{body_string_contains, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use kiwix_mcp_server::chat::llama::Llama;
use kiwix_mcp_server::chat::tools;
use kiwix_mcp_server::{Config, KiwixServer};

const SEARCH_XML: &str = include_str!("fixtures/search_php_array.xml");
const CATALOG_XML: &str = include_str!("fixtures/catalog_entries.xml");

const CATALOG_TYPE: &str =
    "application/atom+xml;profile=opds-catalog;kind=acquisition;charset=utf-8";

fn server_for(mock: &MockServer) -> KiwixServer {
    let base = Url::parse(&mock.uri()).expect("mock server exposes a valid URL");
    KiwixServer::new(&Config::new(base)).expect("client builds")
}

#[test]
fn schemas_mirror_the_three_tools_the_router_advertises() {
    let schemas = tools::tool_schemas();
    let mut names: Vec<&str> = schemas
        .iter()
        .map(|entry| entry["function"]["name"].as_str().expect("a name"))
        .collect();
    names.sort_unstable();

    assert_eq!(names, ["get_article", "list_books", "search_articles"]);

    for entry in &schemas {
        assert_eq!(entry["type"], "function");
        assert_eq!(entry["function"]["parameters"]["type"], "object");
        assert!(
            entry["function"]["description"]
                .as_str()
                .is_some_and(|text| text.len() >= 60),
            "{entry}"
        );
    }
}

#[test]
fn the_search_schema_carries_the_documented_arguments() {
    let schemas = tools::tool_schemas();
    let search = schemas
        .iter()
        .find(|entry| entry["function"]["name"] == "search_articles")
        .expect("search_articles is advertised");

    let properties = &search["function"]["parameters"]["properties"];
    for argument in ["query", "book", "limit"] {
        assert!(!properties[argument].is_null(), "{argument} missing");
    }
}

#[tokio::test]
async fn dispatch_runs_a_search_and_returns_its_text() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("pattern", "php array"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(SEARCH_XML, "application/xml; charset=utf-8"),
        )
        .mount(&mock)
        .await;

    let text = tools::dispatch(
        &server_for(&mock),
        "search_articles",
        r#"{"query":"php array"}"#,
    )
    .await;

    assert!(text.contains("Search results for"), "{text}");
}

#[tokio::test]
async fn dispatch_runs_list_books_without_arguments() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/catalog/v2/entries"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(CATALOG_XML, CATALOG_TYPE))
        .mount(&mock)
        .await;

    let text = tools::dispatch(&server_for(&mock), "list_books", "{}").await;

    assert!(!text.is_empty(), "list_books returned nothing");
}

#[tokio::test]
async fn dispatch_reports_unparseable_arguments_as_text() {
    let mock = MockServer::start().await;

    let text = tools::dispatch(&server_for(&mock), "search_articles", "not json").await;

    assert!(text.contains("search_articles"), "{text}");
    assert!(text.to_lowercase().contains("argument"), "{text}");
}

#[tokio::test]
async fn dispatch_names_the_real_tools_when_the_model_invents_one() {
    let mock = MockServer::start().await;

    let text = tools::dispatch(&server_for(&mock), "read_wikipedia", "{}").await;

    assert!(text.contains("read_wikipedia"), "{text}");
    assert!(text.contains("search_articles"), "{text}");
}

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

fn llama_for(mock: &MockServer) -> Llama {
    let base = Url::parse(&mock.uri()).expect("mock server exposes a valid URL");
    Llama::new(&base, Duration::from_secs(5)).expect("client builds")
}

async fn drain(rx: &mut tokio::sync::mpsc::Receiver<String>) -> String {
    let mut text = String::new();
    while let Ok(token) = rx.try_recv() {
        text.push_str(&token);
    }
    text
}

#[tokio::test]
async fn content_deltas_reach_the_token_channel_and_the_completion() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            sse(&[
                r#"{"choices":[{"delta":{"content":"BGP"}}]}"#,
                r#"{"choices":[{"delta":{"content":" is"}}]}"#,
                r#"{"choices":[{"delta":{"content":" routing"}}]}"#,
            ]),
            "text/event-stream",
        ))
        .mount(&mock)
        .await;

    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let completion = llama_for(&mock)
        .complete(&[json!({"role": "user", "content": "hi"})], &[], &tx)
        .await
        .expect("the stream completes");

    assert_eq!(completion.content, "BGP is routing");
    assert!(completion.tool_calls.is_empty());
    assert_eq!(drain(&mut rx).await, "BGP is routing");
}

#[tokio::test]
async fn fragmented_tool_call_arguments_are_reassembled() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            sse(&[
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"search_articles","arguments":"{\"que"}}]}}]}"#,
                r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"ry\":\"BGP\"}"}}]}}]}"#,
            ]),
            "text/event-stream",
        ))
        .mount(&mock)
        .await;

    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let completion = llama_for(&mock)
        .complete(&[json!({"role": "user", "content": "hi"})], &[], &tx)
        .await
        .expect("the stream completes");

    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.tool_calls[0].name, "search_articles");
    assert_eq!(completion.tool_calls[0].arguments, r#"{"query":"BGP"}"#);
}

#[tokio::test]
async fn the_request_carries_the_tools_streaming_and_a_model_field() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_string_contains("\"stream\":true"))
        .and(body_string_contains("\"tool_choice\":\"auto\""))
        .and(body_string_contains("\"model\":\"local\""))
        .and(body_string_contains("search_articles"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            sse(&[r#"{"choices":[{"delta":{"content":"ok"}}]}"#]),
            "text/event-stream",
        ))
        .mount(&mock)
        .await;

    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let completion = llama_for(&mock)
        .complete(
            &[json!({"role": "user", "content": "hi"})],
            &tools::tool_schemas(),
            &tx,
        )
        .await
        .expect("the stream completes");

    assert_eq!(completion.content, "ok");
}

#[tokio::test]
async fn an_unreachable_llama_server_is_an_error_not_an_empty_answer() {
    let mock = MockServer::start().await;
    let llama = llama_for(&mock);
    drop(mock);

    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let result = llama
        .complete(&[json!({"role": "user", "content": "hi"})], &[], &tx)
        .await;

    assert!(result.is_err());
}

#[tokio::test]
async fn a_mid_stream_error_frame_is_an_error_not_a_truncated_answer() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            sse(&[
                r#"{"choices":[{"delta":{"content":"BGP is"}}]}"#,
                r#"{"error":{"message":"context length exceeded"}}"#,
            ]),
            "text/event-stream",
        ))
        .mount(&mock)
        .await;

    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let result = llama_for(&mock)
        .complete(&[json!({"role": "user", "content": "hi"})], &[], &tx)
        .await;

    let message = result
        .err()
        .expect("the error frame fails the call")
        .to_string();

    assert!(message.contains("context length exceeded"), "{message}");
}

#[tokio::test]
async fn a_non_success_status_is_an_error() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string("model not loaded"))
        .mount(&mock)
        .await;

    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let result = llama_for(&mock)
        .complete(&[json!({"role": "user", "content": "hi"})], &[], &tx)
        .await;

    assert!(result.is_err());
}
