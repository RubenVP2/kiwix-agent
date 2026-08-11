use url::Url;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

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
