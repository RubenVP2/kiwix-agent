use roxmltree::Document;

use super::KiwixClient;
use super::xml::{child, child_text, child_u64, parse_grouped_u64};
use crate::error::KiwixError;

// The documented `pageLength` ceiling: kiwix-serve silently clamps anything larger.
pub const MAX_LIMIT: u32 = 140;

pub const DEFAULT_LIMIT: u32 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchItem {
    pub title: String,
    pub link: String,
    pub snippet: Option<String>,
    pub book_title: Option<String>,
    // Parsed for crate consumers; the tool output leaves it out as noise in a result list.
    pub word_count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResults {
    // Total matches on the server, which can be far larger than `items.len()`.
    pub total: Option<u64>,
    pub items: Vec<SearchItem>,
}

impl KiwixClient {
    // The book filter is optional: a local server usually answers an all-books search.
    pub async fn search(
        &self,
        query: &str,
        book: Option<&str>,
        limit: u32,
    ) -> Result<SearchResults, KiwixError> {
        let limit = limit.clamp(1, MAX_LIMIT).to_string();
        // Without `format=xml` kiwix-serve returns the HTML viewer page instead of the feed.
        let mut params = vec![
            ("pattern", query),
            ("format", "xml"),
            ("pageLength", limit.as_str()),
            ("start", "0"),
        ];
        if let Some(book) = book {
            params.push(("books.name", book));
        }

        let url = self.endpoint("/search", &params)?;
        let body = self.get_text(url).await?;
        parse_search_xml(&body)
    }
}

pub fn parse_search_xml(xml: &str) -> Result<SearchResults, KiwixError> {
    let document = Document::parse(xml).map_err(|source| KiwixError::parse("search", source))?;
    let root = document.root_element();

    let channel = child(root, "channel").unwrap_or(root);

    let total = child_text(channel, "totalResults")
        .as_deref()
        .and_then(parse_grouped_u64);

    let items = channel
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "item")
        .map(|node| SearchItem {
            title: child_text(node, "title").unwrap_or_else(|| "Untitled".to_string()),
            link: child_text(node, "link").unwrap_or_default(),
            snippet: child_text(node, "description"),
            book_title: child(node, "book").and_then(|book| child_text(book, "title")),
            word_count: child_u64(node, "wordCount"),
        })
        .collect();

    Ok(SearchResults { total, items })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/search_php_array.xml");

    #[test]
    fn parses_a_real_opensearch_feed() {
        let results = parse_search_xml(FIXTURE).unwrap();

        assert_eq!(results.total, Some(3387), "comma-grouped total must parse");
        assert_eq!(results.items.len(), 3);

        let first = &results.items[0];
        assert_eq!(first.title, "PHP: Array Functions - Manual");
        assert_eq!(
            first.link,
            "/content/php.net_en_all_2024-08/www.php.net/manual/en/ref.array.php"
        );
        assert_eq!(first.book_title.as_deref(), Some("PHP Manual"));
        assert_eq!(first.word_count, Some(3365));
    }

    #[test]
    fn keeps_snippet_text_that_follows_a_highlight_element() {
        // <description> mixes text with <b>; the first text node alone stops at the ellipsis.
        let snippet = parse_search_xml(FIXTURE).unwrap().items[0]
            .snippet
            .clone()
            .unwrap();

        assert!(
            snippet.starts_with("...Array Functions See Also"),
            "{snippet}"
        );
        assert!(snippet.contains("array_change_key_case"), "{snippet}");
        assert!(!snippet.contains('<'), "markup must not leak: {snippet}");
    }

    #[test]
    fn returns_no_items_for_an_empty_feed() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
            <rss version="2.0"><channel><title>Search: zzz</title></channel></rss>"#;

        let results = parse_search_xml(xml).unwrap();

        assert!(results.items.is_empty());
        assert_eq!(results.total, None);
    }

    #[test]
    fn rejects_a_body_that_is_not_xml() {
        assert!(parse_search_xml("<html><body>oops").is_err());
    }

    #[test]
    fn exposes_the_documented_page_length_ceiling() {
        // The "Raise `limit` (max N)" message interpolates this, so a wrong value misleads callers.
        assert_eq!(MAX_LIMIT, 140);
        assert_eq!(DEFAULT_LIMIT, 10);
    }
}
