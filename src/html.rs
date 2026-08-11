use std::sync::LazyLock;

use scraper::{Html, Selector};

use crate::log_warn;
use crate::text::{collapse_whitespace, contains_ignore_ascii_case};

const RENDER_WIDTH: usize = 100;

// Literals, so a parse failure is a typo here; panicking beats silently worse article text.
fn compile(raw: &[&str]) -> Vec<Selector> {
    raw.iter()
        .map(|raw| Selector::parse(raw).expect("selector literals in this module must parse"))
        .collect()
}

// One selector list, one DOM traversal: a selector per noise class walked the whole tree 15 times.
static NOISE_SELECTOR: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse(
        "script, style, noscript, nav, header, footer, #toc, .toc, .mw-editsection, \
         .mw-jump-link, .navbox, .noprint, .printfooter, .vector-header-container, .mw-footer",
    )
    .expect("selector literals in this module must parse")
});

// Most specific first: the first container that exists and is non-empty wins.
static CONTENT_SELECTORS: LazyLock<Vec<Selector>> = LazyLock::new(|| {
    compile(&[
        "#mw-content-text",
        "#bodyContent",
        "main#content",
        "#layout-content",
        "main",
        "article",
        r#"div[class*="content"]"#,
        "body",
    ])
});

static TITLE_SELECTOR: LazyLock<Selector> =
    LazyLock::new(|| Selector::parse("title").expect("`title` is a valid selector"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Article {
    pub title: Option<String>,
    pub text: String,
}

impl Article {
    pub fn to_markdown(self) -> String {
        match self.title {
            Some(title) => {
                let mut out = String::with_capacity(title.len() + self.text.len() + 4);
                out.push_str("# ");
                out.push_str(&title);
                out.push_str("\n\n");
                out.push_str(&self.text);
                out
            }
            None => self.text,
        }
    }
}

// Cheap sniff, so non-HTML entries in a ZIM pass through untouched.
pub fn looks_like_html(body: &str) -> bool {
    let head = &body.as_bytes()[..body.len().min(1024)];

    [b"<html".as_slice(), b"<!doctype html", b"<body"]
        .iter()
        .any(|marker| contains_ignore_ascii_case(head, marker))
}

pub fn extract_article(body: &str) -> Article {
    let mut document = Html::parse_document(body);

    let title = first_text(&document, &TITLE_SELECTOR);

    prune(&mut document, &NOISE_SELECTOR);

    let content = content_html(&document);
    // scraper's DOM and html2text's are each several times the article size; dropping this one
    // before `render_text` parses again keeps only one alive at a time.
    drop(document);

    let mut text = content.map(|html| render_text(&html)).unwrap_or_default();
    if text.is_empty() {
        text = "The article contains no readable text.".to_string();
    }

    Article { title, text }
}

fn first_text(document: &Html, selector: &Selector) -> Option<String> {
    let element = document.select(selector).next()?;
    let text = collapse_whitespace(&element.text().collect::<String>());
    (!text.is_empty()).then_some(text)
}

// Node ids are collected first because `select` borrows the tree immutably.
fn prune(document: &mut Html, selector: &Selector) {
    let doomed: Vec<_> = document
        .select(selector)
        .map(|element| element.id())
        .collect();

    for id in doomed {
        // Detaching an ancestor first leaves descendants parentless; `detach` is a no-op for those.
        if let Some(mut node) = document.tree.get_mut(id) {
            node.detach();
        }
    }
}

// `None` when not even `body` held content: serializing the document skeleton renders as nothing.
fn content_html(document: &Html) -> Option<String> {
    for selector in CONTENT_SELECTORS.iter() {
        if let Some(element) = document.select(selector).next() {
            let html = element.inner_html();
            if !html.trim().is_empty() {
                return Some(html);
            }
        }
    }

    None
}

fn render_text(html: &str) -> String {
    let rendered = html2text::config::plain()
        .raw_mode(true)
        .no_table_borders()
        .link_footnotes(false)
        .allow_width_overflow()
        .string_from_read(html.as_bytes(), RENDER_WIDTH)
        .unwrap_or_else(|err| {
            log_warn!("html2text failed ({err}), falling back to plain text extraction");
            strip_tags(html)
        });

    tidy(&rendered)
}

// Last resort if the renderer bails: keep the words, drop the markup.
fn strip_tags(html: &str) -> String {
    let fragment = Html::parse_fragment(html);
    collapse_whitespace(&fragment.root_element().text().collect::<String>())
}

// Trim trailing spaces and squeeze runs of blank lines down to one.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank_run = 0usize;

    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        out.push_str(line);
        out.push('\n');
    }

    // In place: `trim().to_string()` would copy the whole article one more time.
    out.truncate(out.trim_end().len());
    let leading = out.len() - out.trim_start().len();
    out.drain(..leading);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIKIPEDIA: &str = include_str!("../tests/fixtures/article_wikipedia.html");
    const PHPNET: &str = include_str!("../tests/fixtures/article_phpnet.html");

    #[test]
    fn extracts_a_wikipedia_zim_article() {
        let article = extract_article(WIKIPEDIA);

        assert_eq!(article.title.as_deref(), Some("Video game"));
        assert!(
            article.text.contains("video game"),
            "body text should survive"
        );
        assert!(
            article.text.len() > 5_000,
            "got {} chars",
            article.text.len()
        );
    }

    #[test]
    fn extracts_a_non_mediawiki_zim_article() {
        // php.net ZIMs have no #mw-content-text; the cascade has to fall through to #layout-content.
        let article = extract_article(PHPNET);

        assert_eq!(article.title.as_deref(), Some("PHP: array - Manual"));
        assert!(
            article.text.contains("Create an array"),
            "{}",
            &article.text[..400.min(article.text.len())]
        );
    }

    #[test]
    fn drops_scripts_styles_and_navigation() {
        let article = extract_article(WIKIPEDIA);

        for banned in ["<script", "</script", "RLQ.push", "mw-editsection"] {
            assert!(
                !article.text.contains(banned),
                "{banned:?} leaked into the extracted text"
            );
        }
    }

    #[test]
    fn renders_a_title_heading_in_markdown() {
        let article = Article {
            title: Some("Video game".to_string()),
            text: "Body.".to_string(),
        };

        assert_eq!(article.to_markdown(), "# Video game\n\nBody.");
    }

    #[test]
    fn markdown_omits_the_heading_when_there_is_no_title() {
        let article = Article {
            title: None,
            text: "Body.".to_string(),
        };

        assert_eq!(article.to_markdown(), "Body.");
    }

    #[test]
    fn keeps_paragraph_structure() {
        let article = extract_article(
            "<html><head><title>T</title></head><body><p>First para.</p><p>Second para.</p></body></html>",
        );

        assert_eq!(article.text, "First para.\n\nSecond para.");
    }

    #[test]
    fn sniffs_html_bodies() {
        assert!(looks_like_html(
            "<!DOCTYPE html><html><body>hi</body></html>"
        ));
        assert!(looks_like_html("<html lang=\"en\">"));
        assert!(looks_like_html("<HTML><BODY>shouting markup</BODY>"));
        assert!(!looks_like_html("plain text, no markup here"));
        assert!(!looks_like_html("{\"json\": true}"));
    }

    #[test]
    fn reports_when_an_article_has_no_readable_text() {
        // Not even `body` held content; dumping the document skeleton would render as nothing.
        let article = extract_article("<html><head><title>T</title></head><body></body></html>");

        assert_eq!(article.title.as_deref(), Some("T"));
        assert_eq!(article.text, "The article contains no readable text.");
    }

    #[test]
    fn squeezes_runs_of_blank_lines() {
        assert_eq!(tidy("a   \n\n\n\n b\n\n"), "a\n\n b");
    }
}
