use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use url::Url;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use kiwix_agent::config::MAX_BODY_BYTES;
use kiwix_agent::server::{GetArticleArgs, SearchArticlesArgs};
use kiwix_agent::{Config, KiwixServer};

const SEARCH_XML: &str = include_str!("fixtures/search_php_array.xml");
const CATALOG_XML: &str = include_str!("fixtures/catalog_entries.xml");
const TOO_MANY_BOOKS_XML: &str = include_str!("fixtures/search_too_many_books.xml");
const ARTICLE_HTML: &str = include_str!("fixtures/article_wikipedia.html");

fn server_for(mock: &MockServer) -> KiwixServer {
    let base = Url::parse(&mock.uri()).expect("mock server exposes a valid URL");
    KiwixServer::new(&Config::new(base)).expect("client builds")
}

fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| block.as_text())
        .map(|text| text.text.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

const CATALOG_TYPE: &str =
    "application/atom+xml;profile=opds-catalog;kind=acquisition;charset=utf-8";
const SEARCH_TYPE: &str = "application/rss+xml; charset=utf-8";
const ERROR_TYPE: &str = "application/xml; charset=utf-8";

fn catalog_feed(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body.to_string(), CATALOG_TYPE)
}

fn search_feed(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body.to_string(), SEARCH_TYPE)
}

fn error_body(status: u16, body: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(body.to_string(), ERROR_TYPE)
}

fn search_args(
    query: &str,
    book: Option<&str>,
    limit: Option<u32>,
) -> Parameters<SearchArticlesArgs> {
    Parameters(SearchArticlesArgs {
        query: query.to_string(),
        book: book.map(str::to_string),
        limit,
    })
}

#[tokio::test]
async fn search_articles_sends_the_documented_query_and_renders_the_hits() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("pattern", "array"))
        .and(query_param("format", "xml"))
        .and(query_param("pageLength", "3"))
        .and(query_param("books.name", "php.net_en_all"))
        .respond_with(search_feed(SEARCH_XML))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .search_articles(search_args("array", Some("php.net_en_all"), Some(3)))
        .await
        .unwrap();
    let text = text_of(&result);

    assert!(text.starts_with("Search results for \"array\":"), "{text}");
    assert!(
        text.contains("1. **PHP: Array Functions - Manual**"),
        "{text}"
    );
    assert!(
        text.contains("URL: /content/php.net_en_all_2024-08/www.php.net/manual/en/ref.array.php"),
        "{text}"
    );
    assert!(
        text.contains("Preview: ...Array Functions See Also"),
        "{text}"
    );
    assert!(text.contains("3. **PHP: array - Manual**"), "{text}");
    assert!(
        text.contains("Showing 3 of 3,387 matches. Raise `limit` (max 140) for more."),
        "{text}"
    );
    assert_eq!(result.is_error, Some(false), "{text}");
}

#[tokio::test]
async fn search_articles_defaults_to_ten_results_and_omits_the_book_filter() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("pageLength", "10"))
        .respond_with(search_feed(SEARCH_XML))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .search_articles(search_args("array", None, None))
        .await
        .unwrap();

    assert!(text_of(&result).contains("PHP: Array Functions - Manual"));
}

#[tokio::test]
async fn search_articles_clamps_an_oversized_limit_to_the_documented_ceiling() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("pageLength", "140"))
        .respond_with(search_feed(SEARCH_XML))
        .expect(1)
        .mount(&mock)
        .await;

    server_for(&mock)
        .search_articles(search_args("array", None, Some(9_999)))
        .await
        .unwrap();
}

#[tokio::test]
async fn search_articles_lists_the_books_when_an_unscoped_search_is_refused() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(error_body(400, TOO_MANY_BOOKS_XML))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/catalog/v2/entries"))
        .and(query_param("count", "100"))
        .respond_with(catalog_feed(CATALOG_XML))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .search_articles(search_args("array", None, None))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(
        text.contains("Too many books requested (1,286) where limit is 5"),
        "the server's own detail line must reach the caller: {text}"
    );
    assert!(
        text.contains("search: Too many books requested (1,286) where limit is 5.\nPass a"),
        "{text}"
    );
    assert!(text.contains("Pass a `book` argument"), "{text}");
    assert!(text.contains("- php.net_en_all (PHP Manual)"), "{text}");
}

#[tokio::test]
async fn search_articles_reports_an_unreachable_server() {
    let config = Config::new(Url::parse("http://127.0.0.1:1").unwrap());
    let server = KiwixServer::new(&config).unwrap();

    let result = server
        .search_articles(search_args("array", None, None))
        .await
        .unwrap();
    let text = text_of(&result);

    assert!(text.contains("Make sure Kiwix server is running"), "{text}");
    assert_eq!(result.is_error, Some(true), "{text}");
}

#[tokio::test]
async fn get_article_follows_a_search_result_link_via_the_public_raw_endpoint() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/wikipedia_en_100_2026-07/content/Video_game"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ARTICLE_HTML, "text/html"))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "/content/wikipedia_en_100_2026-07/Video_game".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert!(
        text.starts_with("# Video game\n\n"),
        "{}",
        &text[..80.min(text.len())]
    );
    assert!(
        !text.contains("<script"),
        "markup leaked into the article text"
    );
    assert!(
        text.len() > 5_000,
        "article looks truncated: {} chars",
        text.len()
    );

    let requested = mock.received_requests().await.unwrap();
    assert_eq!(requested.len(), 1, "{requested:?}");
}

#[tokio::test]
async fn get_article_expands_a_bare_path_with_the_book() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/wikipedia_en_100/content/Video_game"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ARTICLE_HTML, "text/html"))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "Video_game".to_string(),
            book: Some("wikipedia_en_100".to_string()),
            offset: None,
        }))
        .await
        .unwrap();

    assert!(text_of(&result).starts_with("# Video game"));
}

#[tokio::test]
async fn get_article_asks_for_a_book_instead_of_guessing_one() {
    let mock = MockServer::start().await;
    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "Video_game".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(text.contains("Pass a `book`"), "{text}");
    assert!(mock.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn get_article_refuses_a_url_that_leaves_the_configured_origin() {
    let elsewhere = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("INTERNAL-SECRET", "text/plain"))
        .mount(&elsewhere)
        .await;

    let kiwix = MockServer::start().await;
    let server = server_for(&kiwix);

    for reference in [
        format!("{}/latest/meta-data/", elsewhere.uri()),
        format!(
            "{}/latest/meta-data/",
            elsewhere.uri().replace("http://", "//")
        ),
    ] {
        let result = server
            .get_article(Parameters(GetArticleArgs {
                url: reference.clone(),
                book: None,
                offset: None,
            }))
            .await
            .unwrap();
        let text = text_of(&result);

        assert_eq!(result.is_error, Some(true), "{reference}: {text}");
        assert!(!text.contains("INTERNAL-SECRET"), "{reference}: {text}");
        assert!(text.contains("only reads from"), "{reference}: {text}");
    }

    assert!(
        elsewhere.received_requests().await.unwrap().is_empty(),
        "no request may leave for a host the operator did not configure"
    );
}

#[tokio::test]
async fn get_article_does_not_follow_a_redirect_to_another_origin() {
    let elsewhere = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("INTERNAL-SECRET", "text/plain"))
        .mount(&elsewhere)
        .await;

    let kiwix = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Video_game"))
        .respond_with(ResponseTemplate::new(302).insert_header(
            "location",
            format!("{}/latest/meta-data/", elsewhere.uri()).as_str(),
        ))
        .mount(&kiwix)
        .await;

    let result = server_for(&kiwix)
        .get_article(Parameters(GetArticleArgs {
            url: "Video_game".to_string(),
            book: Some("book".to_string()),
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(!text.contains("INTERNAL-SECRET"), "{text}");
    assert!(
        elsewhere.received_requests().await.unwrap().is_empty(),
        "a redirect must not carry the request to a host the operator did not configure"
    );
}

#[tokio::test]
async fn get_article_follows_a_redirect_within_the_configured_origin() {
    let kiwix = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/content/book"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "/content/book/Main_Page"),
        )
        .expect(1)
        .mount(&kiwix)
        .await;
    Mock::given(method("GET"))
        .and(path("/content/book/Main_Page"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ARTICLE_HTML, "text/html"))
        .expect(1)
        .mount(&kiwix)
        .await;

    let result = server_for(&kiwix)
        .get_article(Parameters(GetArticleArgs {
            url: "/content/book".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(false), "{text}");
    assert!(text.starts_with("# Video game"), "{text}");
}

#[tokio::test]
async fn get_article_quotes_the_error_from_a_huge_error_body() {
    let mut body = String::from("<error>Look Elsewhere</error>");
    body.push_str(&"x".repeat(MAX_BODY_BYTES as usize + 1024));

    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Video_game"))
        .respond_with(error_body(500, &body))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "Video_game".to_string(),
            book: Some("book".to_string()),
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(text.contains("Look Elsewhere"), "{text}");
    assert!(!text.contains("xxxx"), "{text}");
}

#[tokio::test]
async fn get_article_truncates_a_long_article_and_resumes_at_the_offset() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Video_game"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ARTICLE_HTML, "text/html"))
        .mount(&mock)
        .await;
    let server = server_for(&mock);

    let first = server
        .get_article(Parameters(GetArticleArgs {
            url: "Video_game".to_string(),
            book: Some("book".to_string()),
            offset: None,
        }))
        .await
        .unwrap();
    let first_text = text_of(&first);

    assert_eq!(first.is_error, Some(false), "{first_text}");
    assert!(first_text.starts_with("# Video game"), "{first_text}");
    let length = first_text.chars().count();
    assert!(length <= 10_200, "{length} chars came back");
    assert!(first_text.contains("Pass offset="), "{first_text}");

    let tail = first_text
        .rsplit_once("offset=")
        .expect("notice names an offset")
        .1;
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    let offset: usize = digits.parse().expect("offset is a number");

    let second = server
        .get_article(Parameters(GetArticleArgs {
            url: "Video_game".to_string(),
            book: Some("book".to_string()),
            offset: Some(offset),
        }))
        .await
        .unwrap();
    let second_text = text_of(&second);

    assert_eq!(second.is_error, Some(false), "{second_text}");
    assert!(!second_text.starts_with("# Video game"), "{second_text}");
    assert!(
        second_text.contains(&format!("[Showing characters {offset}-")),
        "{second_text}"
    );
}

#[tokio::test]
async fn get_article_falls_back_when_the_public_404_is_not_text() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Video_game"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_raw(vec![0x00, 0x01, 0x02], "application/octet-stream"),
        )
        .expect(1)
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/content/book/Video_game"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ARTICLE_HTML, "text/html"))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "/content/book/Video_game".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(false), "{text}");
    assert!(text.starts_with("# Video game"), "{text}");
}

#[tokio::test]
async fn get_article_reports_the_status_of_a_non_text_error_body() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Boom"))
        .respond_with(
            ResponseTemplate::new(503)
                .set_body_raw(vec![0xFF, 0xFE, 0xFD], "application/octet-stream"),
        )
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "/content/book/Boom".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(text.contains("HTTP 503"), "{text}");
    assert!(text.contains("Service Unavailable"), "{text}");
    assert_eq!(mock.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn get_article_passes_non_html_bodies_through_untouched() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/meta/Title"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("PHP Manual", "text/plain"))
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "/raw/book/meta/Title".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();

    assert_eq!(text_of(&result), "PHP Manual");
}

#[tokio::test]
async fn get_article_refuses_a_body_larger_than_the_ceiling() {
    let mock = MockServer::start().await;
    let oversized = "A".repeat(MAX_BODY_BYTES as usize + 1);
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Huge"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(oversized, "text/plain"))
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "/content/book/Huge".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(text.contains("Failed to retrieve the article"), "{text}");
    assert!(text.contains("larger than the 8.0 MiB"), "{text}");
    assert!(
        !text.contains("AAAA"),
        "the refused payload must not come back: {} chars",
        text.len()
    );
}

#[tokio::test]
async fn get_article_refuses_a_body_that_is_not_text() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Cover"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(vec![0x89, b'P', b'N', b'G'], "image/png"),
        )
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "/content/book/Cover".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(text.contains("Failed to retrieve the article"), "{text}");
    assert!(
        text.contains("the response is image/png, not text"),
        "{text}"
    );
}

#[tokio::test]
async fn get_article_reports_the_public_endpoint_error_when_both_are_missing() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Missing"))
        .respond_with(error_body(
            404,
            "<error>Not Found</error><detail>raw endpoint has no such entry</detail>",
        ))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/content/book/Missing"))
        .respond_with(error_body(
            404,
            "<error>Not Found</error><detail>content endpoint has no such entry</detail>",
        ))
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "/content/book/Missing".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(text.contains("Failed to retrieve the article"), "{text}");
    assert!(text.contains("raw endpoint has no such entry"), "{text}");
    assert!(
        !text.contains("content endpoint has no such entry"),
        "{text}"
    );
}

#[tokio::test]
async fn get_article_falls_back_to_the_private_endpoint_on_404() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Video_game"))
        .respond_with(error_body(
            404,
            "<error>Not Found</error><detail>no such entry</detail>",
        ))
        .expect(1)
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/content/book/Video_game"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ARTICLE_HTML, "text/html"))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "/content/book/Video_game".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();

    assert!(text_of(&result).starts_with("# Video game"));
}

#[tokio::test]
async fn get_article_does_not_fall_back_on_a_server_error() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/raw/book/content/Video_game"))
        .respond_with(error_body(
            500,
            "<error>Internal Server Error</error><detail>index is corrupt</detail>",
        ))
        .expect(1)
        .mount(&mock)
        .await;

    let text = text_of(
        &server_for(&mock)
            .get_article(Parameters(GetArticleArgs {
                url: "/content/book/Video_game".to_string(),
                book: None,
                offset: None,
            }))
            .await
            .unwrap(),
    );

    assert!(text.contains("index is corrupt"), "{text}");
    let requested = mock.received_requests().await.unwrap();
    assert_eq!(requested.len(), 1, "{requested:?}");
}

#[tokio::test]
async fn get_article_does_not_probe_a_private_url_for_a_book_root() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/content/book"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ARTICLE_HTML, "text/html"))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .get_article(Parameters(GetArticleArgs {
            url: "/content/book".to_string(),
            book: None,
            offset: None,
        }))
        .await
        .unwrap();

    assert!(text_of(&result).starts_with("# Video game"));
}

#[tokio::test]
async fn list_books_renders_the_opds_catalog() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/catalog/v2/entries"))
        .and(query_param("count", "100"))
        .respond_with(catalog_feed(CATALOG_XML))
        .expect(1)
        .mount(&mock)
        .await;

    let result = server_for(&mock).list_books().await.unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(false), "{text}");
    assert!(text.starts_with("Available offline books:"), "{text}");
    assert!(text.contains("2. **PHP Manual**"), "{text}");
    assert!(text.contains("Name: php.net_en_all"), "{text}");
    assert!(
        text.contains("ID: 600c47c6-a792-0f78-8fcc-9c05cf1c556b"),
        "{text}"
    );
    assert!(text.contains("Articles: 11,604"), "{text}");
    assert!(text.contains("Size: 225.8 MiB"), "{text}");
    assert!(!text.contains("Use the web interface"), "{text}");
}

#[tokio::test]
async fn list_books_reports_an_empty_catalog() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/catalog/v2/entries"))
        .respond_with(catalog_feed(
            r#"<?xml version="1.0" encoding="UTF-8"?><feed xmlns="http://www.w3.org/2005/Atom"/>"#,
        ))
        .mount(&mock)
        .await;

    let result = server_for(&mock).list_books().await.unwrap();

    assert_eq!(
        text_of(&result),
        "No books are currently available. Please add ZIM files to your Kiwix server."
    );
    assert_eq!(result.is_error, Some(false));
}

#[tokio::test]
async fn list_books_reports_an_unreachable_server() {
    let config = Config::new(Url::parse("http://127.0.0.1:1").unwrap());
    let server = KiwixServer::new(&config).unwrap();

    let result = server.list_books().await.unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(text.contains("Make sure Kiwix server is running"), "{text}");
}

#[tokio::test]
async fn list_books_reports_a_catalog_that_does_not_parse() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/catalog/v2/entries"))
        .respond_with(catalog_feed("this is not an OPDS feed"))
        .mount(&mock)
        .await;

    let result = server_for(&mock).list_books().await.unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(
        text.contains("could not parse the catalog response"),
        "{text}"
    );
}

#[tokio::test]
async fn search_articles_still_points_at_list_books_when_the_catalog_also_fails() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(error_body(400, TOO_MANY_BOOKS_XML))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/catalog/v2/entries"))
        .respond_with(error_body(500, "<error>catalog down</error>"))
        .mount(&mock)
        .await;

    let result = server_for(&mock)
        .search_articles(search_args("array", None, None))
        .await
        .unwrap();
    let text = text_of(&result);

    assert_eq!(result.is_error, Some(true), "{text}");
    assert!(text.contains("Pass a `book` argument"), "{text}");
    assert!(
        text.contains("Call `list_books` to see the available names."),
        "{text}"
    );
    assert!(!text.contains("Available books:"), "{text}");
}

#[tokio::test]
async fn list_books_fetches_the_catalog_once_within_the_cache_window() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/catalog/v2/entries"))
        .respond_with(catalog_feed(CATALOG_XML))
        .expect(1)
        .mount(&mock)
        .await;

    let server = server_for(&mock);
    let first = server.list_books().await.unwrap();
    let second = server.list_books().await.unwrap();

    assert_eq!(text_of(&first), text_of(&second));
}
