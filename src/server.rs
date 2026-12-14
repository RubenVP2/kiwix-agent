use std::fmt::Write;

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    schemars::JsonSchema,
    tool, tool_handler, tool_router,
};
use serde::Deserialize;

use crate::config::Config;
use crate::error::KiwixError;
use crate::kiwix::{ArticleError, KiwixClient, search};
use crate::log_warn;
use crate::units::format_count;
use crate::{format, html};

const INSTRUCTIONS: &str = "Access offline Wikipedia and other ZIM archives served by a local \
     kiwix-serve instance. Call list_books first to learn the available book names, pass one \
     as `book` to search_articles, then feed a result's URL to get_article. Long articles \
     arrive in parts; the notice at the end of a part names the `offset` for the next one.";

// The doc comments below are not commentary: schemars turns them into the tool schema the model reads.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchArticlesArgs {
    /// Search query for articles.
    pub query: String,
    /// Book name from `list_books` (optional, searches every book if omitted).
    pub book: Option<String>,
    /// Maximum number of results to return (default: 10, max: 140).
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetArticleArgs {
    /// Article URL or path from `search_articles`, or a bare article path combined with `book`.
    pub url: String,
    /// Book name, required when `url` is a bare article path.
    pub book: Option<String>,
    /// Character offset to continue reading a truncated article; use the value the previous
    /// call's notice suggested (default: 0, the start of the article).
    pub offset: Option<usize>,
}

#[derive(Clone)]
pub struct KiwixServer {
    client: KiwixClient,
    max_article_chars: usize,
    tool_router: ToolRouter<Self>,
    #[cfg(test)]
    render_fn: fn(String, usize, usize) -> String,
}

#[tool_router(vis = "pub(crate)")]
impl KiwixServer {
    pub fn new(config: &Config) -> Result<Self, KiwixError> {
        Ok(Self {
            client: KiwixClient::new(config)?,
            max_article_chars: config.max_article_chars,
            tool_router: Self::tool_router(),
            #[cfg(test)]
            render_fn: markdown,
        })
    }

    #[tool(
        description = "Search for articles across the offline books. Returns up to `limit` \
             matches with title, URL and snippet; pass a result's URL to get_article. `book` \
             must be a Name from list_books (like `wikipedia_en_100`), not the dated name that \
             appears inside result URLs.",
        annotations(
            title = "Search articles",
            read_only_hint = true,
            idempotent_hint = true
        )
    )]
    pub async fn search_articles(
        &self,
        Parameters(args): Parameters<SearchArticlesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let limit = args.limit.unwrap_or(search::DEFAULT_LIMIT);
        let book = args.book.as_deref();

        Ok(match self.client.search(&args.query, book, limit).await {
            Ok(results) => {
                let mut text = format!("Search results for \"{}\":\n\n", args.query);
                text.push_str(&format::format_search_results(&results.items));
                if let Some(total) = results.total
                    && total > results.items.len() as u64
                {
                    let _ = write!(
                        text,
                        "\n\nShowing {} of {} matches. Raise `limit` (max {}) for more.",
                        results.items.len(),
                        format_count(total),
                        search::MAX_LIMIT
                    );
                }
                // An empty result set is an answer: the search ran and matched nothing.
                succeeded(text)
            }
            Err(err) => match err.too_many_books_detail() {
                // All-books search refused: quote the reason and list the names to pick from.
                Some(detail) => failed(self.explain_missing_book(detail).await),
                None => failed(self.explain_failure("search the books", &err)),
            },
        })
    }

    #[tool(
        description = "Fetch one article as plain markdown text. Accepts a URL from \
             search_articles results, an absolute URL on the Kiwix server, or a bare article \
             path together with `book`. A long article is truncated; the notice at its end \
             names the `offset` to pass to read the next part.",
        annotations(title = "Get article", read_only_hint = true, idempotent_hint = true)
    )]
    pub async fn get_article(
        &self,
        Parameters(args): Parameters<GetArticleArgs>,
    ) -> Result<CallToolResult, McpError> {
        let offset = args.offset.unwrap_or(0);

        Ok(
            match self.client.article(&args.url, args.book.as_deref()).await {
                Ok(body) => succeeded(self.render(body, offset).await),
                // No request was made: the arguments did not name a fetchable article.
                Err(ArticleError::Resolve(err)) => failed(err.to_string()),
                Err(ArticleError::Kiwix(err)) => failed(
                    self.explain_failure(&format!("retrieve the article from {}", args.url), &err),
                ),
            },
        )
    }

    // html5ever and html2text are synchronous and each allocate several times the article. Run
    // inline on the current-thread runtime the chat mode uses, one parse stalls the accept loop
    // and every answer already streaming.
    async fn render(&self, body: String, offset: usize) -> String {
        let max_article_chars = self.max_article_chars;
        #[cfg(test)]
        let render_fn = self.render_fn;
        #[cfg(not(test))]
        let render_fn = markdown;

        run_render(move || render_fn(body, offset, max_article_chars)).await
    }

    #[tool(
        description = "List the books (ZIM archives) available on the Kiwix server: title, \
             language, size, and the `Name` identifier that search_articles and get_article \
             expect as `book`.",
        annotations(title = "List books", read_only_hint = true, idempotent_hint = true)
    )]
    pub async fn list_books(&self) -> Result<CallToolResult, McpError> {
        Ok(match self.client.list_books().await {
            // An empty catalogue is an answer too: the server is up and holds no ZIM.
            Ok(catalog) => succeeded(format::format_books(&catalog, format::BOOK_PAGE)),
            Err(err) => failed(self.explain_failure("retrieve the book list", &err)),
        })
    }

    async fn explain_missing_book(&self, detail: &str) -> String {
        let mut text = format!(
            "Kiwix refused an all-books search: {detail}.\nPass a `book` argument naming the \
             book to search."
        );

        match self.client.list_books().await {
            Ok(catalog) if !catalog.books.is_empty() => {
                text.push_str("\n\nAvailable books:\n");
                text.push_str(&format::format_book_names(
                    &catalog,
                    format::BOOK_NAMES_PAGE,
                ));
            }
            _ => text.push_str(" Call `list_books` to see the available names."),
        }

        text
    }

    fn explain_failure(&self, action: &str, err: &KiwixError) -> String {
        log_warn!("could not {action}: {err}");

        if err.is_unreachable() {
            return format!(
                "Failed to {action}. Make sure Kiwix server is running at {}.",
                self.client.base_url()
            );
        }

        format!("Failed to {action}: {}", err.user_message())
    }
}

async fn run_render<F>(render: F) -> String
where
    F: FnOnce() -> String + Send + 'static,
{
    tokio::task::spawn_blocking(render)
        .await
        .unwrap_or_else(|err| {
            log_warn!("rendering the article failed: {err}");
            "The article could not be rendered.".to_string()
        })
}

fn markdown(body: String, offset: usize, max_article_chars: usize) -> String {
    if html::looks_like_html(&body) {
        let text = html::extract_article(&body).to_markdown();
        return format::format_article(text, offset, max_article_chars);
    }

    format::format_article(body, offset, max_article_chars)
}

fn succeeded(text: String) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(text)])
}

// `Ok` with text rather than `McpError`: clients render a protocol error opaquely to the model.
fn failed(text: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}

// Reuses the router built in `new`; without it the macro rebuilds the routing table per request.
#[tool_handler(router = self.tool_router)]
impl ServerHandler for KiwixServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                env!("CARGO_PKG_NAME"),
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The schema regressions nothing else catches: a renamed field, a lost doc comment, or a
    // dropped annotation changes what the model sees without failing a single HTTP-level test.
    #[test]
    fn advertises_three_documented_read_only_tools() {
        let mut tools = KiwixServer::tool_router().list_all();
        tools.sort_by(|a, b| a.name.cmp(&b.name));

        let names: Vec<_> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(names, ["get_article", "list_books", "search_articles"]);

        for tool in &tools {
            let description = tool.description.as_deref().unwrap_or_default();
            assert!(
                description.len() >= 60,
                "{}: \"{description}\" tells the model too little",
                tool.name
            );

            let annotations = tool
                .annotations
                .as_ref()
                .unwrap_or_else(|| panic!("{} carries no annotations", tool.name));
            assert_eq!(annotations.read_only_hint, Some(true), "{}", tool.name);
            assert!(annotations.title.is_some(), "{} has no title", tool.name);
        }
    }

    #[test]
    fn get_article_schema_names_all_three_arguments() {
        let tools = KiwixServer::tool_router().list_all();
        let get_article = tools
            .iter()
            .find(|tool| tool.name == "get_article")
            .unwrap();

        let schema = serde_json::to_string(&get_article.input_schema).unwrap();
        for property in ["url", "book", "offset"] {
            assert!(schema.contains(property), "{property} missing: {schema}");
        }
    }

    #[tokio::test]
    async fn a_panic_while_rendering_one_article_fails_only_that_call() {
        use url::Url;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/raw/wiki/content/bad"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>boom</html>"))
            .mount(&mock)
            .await;
        Mock::given(method("GET"))
            .and(path("/raw/wiki/content/good"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("<html><body><p>ok</p></body></html>"),
            )
            .mount(&mock)
            .await;

        let base = Url::parse(&mock.uri()).expect("mock server exposes a valid URL");
        let mut server = KiwixServer::new(&Config::new(base)).expect("server builds");
        server.render_fn = |body, offset, max_chars| {
            if body.contains("boom") {
                panic!("simulated parser panic");
            }
            markdown(body, offset, max_chars)
        };

        let bad = server
            .get_article(Parameters(GetArticleArgs {
                url: "bad".to_string(),
                book: Some("wiki".to_string()),
                offset: None,
            }))
            .await
            .expect("tool call does not fail at the protocol layer");
        let bad_text: String = bad
            .content
            .iter()
            .filter_map(|block| block.as_text())
            .map(|text| text.text.as_str())
            .collect();
        assert_eq!(bad_text, "The article could not be rendered.");

        let good = server
            .get_article(Parameters(GetArticleArgs {
                url: "good".to_string(),
                book: Some("wiki".to_string()),
                offset: None,
            }))
            .await
            .expect("subsequent calls still succeed");
        let good_text: String = good
            .content
            .iter()
            .filter_map(|block| block.as_text())
            .map(|text| text.text.as_str())
            .collect();
        assert!(good_text.contains("ok"), "{good_text}");
    }
}
