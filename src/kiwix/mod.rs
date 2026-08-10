pub mod article;
pub mod catalog;
pub mod search;
pub mod xml;

use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::header::CONTENT_TYPE;
use tokio::sync::Mutex;
use url::Url;

use crate::config::{Config, MAX_BODY_BYTES, USER_AGENT};
use crate::error::KiwixError;
use crate::log_debug;
use crate::text::{ends_with_ignore_ascii_case, starts_with_ignore_ascii_case};
use crate::units::format_bytes;

// Separate from the total timeout: a filtered SYN to a LAN host would otherwise hold the tool
// for the full request timeout before "make sure Kiwix is running" can be said.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

// Kiwix error pages put `<error>`/`<detail>` in the first bytes; a 404 is a full HTML shell
// that is not worth buffering past this.
const ERROR_BODY_BYTES: usize = 64 * 1024;

pub use article::{ArticleError, ArticleTarget, ResolveError, resolve_article_url};
pub use catalog::{Book, Catalog};
pub use search::{DEFAULT_LIMIT, MAX_LIMIT, SearchItem, SearchResults};

// Single slot behind `Arc`, so clones of the client share it. `tokio::sync::Mutex`, not
// `std`'s: the guard stays held across the fetch await to spare a duplicate download.
type CatalogCache = Arc<Mutex<Option<(Instant, Arc<Catalog>)>>>;

#[derive(Debug, Clone)]
pub struct KiwixClient {
    http: reqwest::Client,
    base_url: Url,
    catalog: CatalogCache,
}

impl KiwixClient {
    pub fn new(config: &Config) -> Result<Self, KiwixError> {
        // Book roots rely on kiwix-serve redirecting to the main page, so redirects must be
        // followed — but only within the origin `resolve_article_url` already vetted, or a
        // `Location` header would undo that check.
        let origin = config.base_url.origin();
        let same_origin = reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.url().origin() != origin {
                attempt.stop()
            } else if attempt.previous().len() > 10 {
                attempt.error("too many redirects")
            } else {
                attempt.follow()
            }
        });

        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(config.timeout)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(same_origin)
            .build()?;

        Ok(Self {
            http,
            base_url: config.base_url.clone(),
            catalog: Arc::new(Mutex::new(None)),
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    // Borrowed values: `append_pair` copies into the URL anyway, so owned params were pure waste.
    pub fn endpoint(&self, path: &str, params: &[(&str, &str)]) -> Result<Url, KiwixError> {
        let mut url = self.base_url.join(path)?;
        if !params.is_empty() {
            let mut query = url.query_pairs_mut();
            for (key, value) in params {
                query.append_pair(key, value);
            }
        }
        Ok(url)
    }

    // Status before content type: gating on the type first made `article`'s 404 retry unreachable.
    pub async fn get_text(&self, url: Url) -> Result<String, KiwixError> {
        log_debug!("GET {url}");
        let mut response = self.http.get(url).send().await?;
        let status = response.status();

        // Owned rather than borrowed: reading the body below needs `&mut response`.
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);

        if !status.is_success() {
            // A non-text body holds no `<error>` worth quoting; empty degrades to the status reason.
            let body = if is_textual(content_type.as_deref()) {
                read_error_prefix(&mut response).await
            } else {
                String::new()
            };

            let (message, details) = parse_error_body(&body, status);
            return Err(KiwixError::Api {
                status: status.as_u16(),
                message,
                details,
            });
        }

        if !is_textual(content_type.as_deref()) {
            return Err(KiwixError::UnsupportedContentType {
                content_type: content_type.unwrap_or_default(),
            });
        }

        self.read_body(&mut response).await
    }

    async fn read_body(&self, response: &mut reqwest::Response) -> Result<String, KiwixError> {
        let too_large = || KiwixError::BodyTooLarge {
            limit: format_bytes(MAX_BODY_BYTES),
        };

        // Only a hint, and chunked carries none: the accumulated length is the real bound.
        if let Some(length) = response.content_length()
            && length > MAX_BODY_BYTES
        {
            return Err(too_large());
        }

        // The hint sizes the buffer up front; the running check below stays the real bound.
        let capacity = response
            .content_length()
            .unwrap_or(64 * 1024)
            .min(MAX_BODY_BYTES) as usize;
        let mut body: Vec<u8> = Vec::with_capacity(capacity);
        while let Some(chunk) = response.chunk().await? {
            if body.len() as u64 + chunk.len() as u64 > MAX_BODY_BYTES {
                return Err(too_large());
            }
            body.extend_from_slice(&chunk);
        }

        // Everything kiwix-serve emits is UTF-8, so the happy path moves the buffer as-is;
        // `from_utf8_lossy(..).into_owned()` copied the whole body a second time.
        Ok(String::from_utf8(body)
            .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned()))
    }
}

// Best effort: an unreadable error body must not mask the status it decorates.
async fn read_error_prefix(response: &mut reqwest::Response) -> String {
    let mut body = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        let room = ERROR_BODY_BYTES - body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() >= ERROR_BODY_BYTES {
            break;
        }
    }

    String::from_utf8_lossy(&body).into_owned()
}

// Match `+xml`/`+json` suffixes, never a fixed subtype list: that already broke both feeds once.
fn is_textual(content_type: Option<&str>) -> bool {
    let Some(raw) = content_type else {
        return true;
    };

    let essence = raw.split(';').next().unwrap_or(raw).trim();

    // Under `application/` only, so `image/svg+xml` stays the media it is.
    let structured_text = starts_with_ignore_ascii_case(essence, "application/")
        && (ends_with_ignore_ascii_case(essence, "+xml")
            || ends_with_ignore_ascii_case(essence, "+json"));

    essence.is_empty()
        || starts_with_ignore_ascii_case(essence, "text/")
        || structured_text
        || essence.eq_ignore_ascii_case("application/xml")
        || essence.eq_ignore_ascii_case("application/json")
}

// Hand-rolled: these bodies are not well-formed XML, so every real parser rejects them.
fn parse_error_body(body: &str, status: StatusCode) -> (String, Vec<String>) {
    let message = extract_tags(body, "error")
        .into_iter()
        .next()
        .unwrap_or_else(|| {
            status
                .canonical_reason()
                .unwrap_or("request failed")
                .to_string()
        });

    (message, extract_tags(body, "detail"))
}

fn extract_tags(body: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = body;

    while let Some(start) = rest.find(&open) {
        let after_open = &rest[start + open.len()..];
        let Some(end) = after_open.find(&close) else {
            break;
        };
        out.push(unescape_xml(&after_open[..end]));
        rest = &after_open[end + close.len()..];
    }

    out
}

// Numeric character references are out of scope: these five named entities are all kiwix-serve uses.
// One pass, one buffer: chained `replace` allocated five intermediate strings, and text an
// expansion produces is never rescanned, so `&amp;lt;` cannot decay further into `<`.
fn unescape_xml(raw: &str) -> String {
    const ENTITIES: [(&str, char); 5] = [
        ("&lt;", '<'),
        ("&gt;", '>'),
        ("&quot;", '"'),
        ("&apos;", '\''),
        ("&amp;", '&'),
    ];

    let mut rest = raw.trim();
    let mut out = String::with_capacity(rest.len());
    while let Some(position) = rest.find('&') {
        out.push_str(&rest[..position]);
        rest = &rest[position..];

        match ENTITIES.iter().find(|(name, _)| rest.starts_with(name)) {
            Some((name, replacement)) => {
                out.push(*replacement);
                rest = &rest[name.len()..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOO_MANY_BOOKS: &str = r#"<?xml version="1.0" encoding="UTF-8">
<error>Invalid request</error>
<detail>The requested URL "/search?pattern=test" is not a valid request.</detail>
<detail>Too many books requested (1,286) where limit is 5</detail>"#;

    #[test]
    fn reads_error_and_details_from_malformed_kiwix_xml() {
        let (message, details) = parse_error_body(TOO_MANY_BOOKS, StatusCode::BAD_REQUEST);

        assert_eq!(message, "Invalid request");
        assert_eq!(details.len(), 2);
        assert_eq!(
            details[1],
            "Too many books requested (1,286) where limit is 5"
        );
    }

    #[test]
    fn returns_the_too_many_books_detail_verbatim() {
        let (message, details) = parse_error_body(TOO_MANY_BOOKS, StatusCode::BAD_REQUEST);
        let err = KiwixError::Api {
            status: 400,
            message,
            details,
        };

        assert_eq!(
            err.too_many_books_detail(),
            Some("Too many books requested (1,286) where limit is 5")
        );
    }

    #[test]
    fn returns_no_detail_for_an_unrelated_error() {
        let (message, details) =
            parse_error_body("<error>Not Found</error>", StatusCode::NOT_FOUND);
        let err = KiwixError::Api {
            status: 404,
            message,
            details,
        };

        assert_eq!(err.too_many_books_detail(), None);
    }

    #[test]
    fn falls_back_to_the_status_reason_when_the_body_is_not_xml() {
        let (message, details) = parse_error_body("gateway is down", StatusCode::BAD_GATEWAY);

        assert_eq!(message, "Bad Gateway");
        assert!(details.is_empty());
    }

    #[test]
    fn unescapes_entities_inside_details() {
        let (_, details) = parse_error_body(
            "<detail>URL &quot;/a&amp;b&quot; is bad</detail>",
            StatusCode::BAD_REQUEST,
        );

        assert_eq!(details, vec![r#"URL "/a&b" is bad"#]);
    }

    #[test]
    fn unescapes_entities_exactly_once() {
        // `&amp;lt;` names the literal text `&lt;`; a second pass would turn it into `<`.
        let (_, details) = parse_error_body(
            "<detail>&amp;lt;detail&amp;gt; stays literal</detail>",
            StatusCode::BAD_REQUEST,
        );

        assert_eq!(details, vec!["&lt;detail&gt; stays literal"]);
    }

    #[test]
    fn accepts_the_content_types_kiwix_actually_serves() {
        for served in [
            "text/html",
            "text/html; charset=utf-8",
            "TEXT/PLAIN",
            "application/xml",
            "application/xhtml+xml",
            "application/json",
        ] {
            assert!(is_textual(Some(served)), "{served}");
        }
    }

    #[test]
    fn accepts_the_feed_content_types_the_live_server_sends() {
        // Regression: an enumerated allow-list refused both feeds while every mock stayed green.
        for served in [
            "application/atom+xml;profile=opds-catalog;kind=acquisition;charset=utf-8",
            "application/rss+xml; charset=utf-8",
            "application/xml; charset=utf-8",
        ] {
            assert!(is_textual(Some(served)), "{served}");
        }
    }

    #[test]
    fn accepts_a_response_that_declares_no_content_type() {
        assert!(is_textual(None));
        assert!(is_textual(Some("")));
        assert!(is_textual(Some("  ")));
    }

    #[test]
    fn refuses_the_media_types_a_zim_stores_next_to_articles() {
        for served in [
            "image/png",
            "video/webm",
            "audio/ogg",
            "application/octet-stream",
            "application/pdf",
            "application/x-zim",
            "image/svg+xml",
        ] {
            assert!(!is_textual(Some(served)), "{served}");
        }
    }

    #[test]
    fn endpoint_joins_paths_and_encodes_parameters() {
        let client = KiwixClient::new(&Config::default()).unwrap();
        let url = client
            .endpoint(
                "/search",
                &[("pattern", "artificial intelligence"), ("format", "xml")],
            )
            .unwrap();

        assert_eq!(
            url.as_str(),
            "http://localhost:8080/search?pattern=artificial+intelligence&format=xml"
        );
    }
}
