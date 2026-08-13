use std::sync::Arc;
use std::time::{Duration, Instant};

use roxmltree::Document;

use super::KiwixClient;
use super::xml::{child_text, child_u64, parse_grouped_u64};
use crate::error::KiwixError;

// One page for every caller: a full public catalogue is ~4 MB, and 100 entries feed both the
// list_books rendering and the shorter recovery listing.
pub const CATALOG_PAGE: u32 = 100;

// The feed changes only when kiwix-serve restarts with other ZIMs; a minute of staleness is
// cheaper than re-downloading megabytes of XML on every failed all-books search.
const CATALOG_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Book {
    // The identifier `search`'s `books.name` parameter expects, e.g. `wikipedia_en_100`.
    pub name: String,
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub language: Option<String>,
    pub article_count: Option<u64>,
    // Parsed from the feed for crate consumers; `list_books` renders `article_count` only.
    pub media_count: Option<u64>,
    pub size_bytes: Option<u64>,
    pub date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Catalog {
    // `<opensearch:totalResults>`: books on the server, which can far exceed `books.len()`.
    pub total: Option<u64>,
    pub books: Vec<Book>,
}

impl KiwixClient {
    // `Arc` out of the cache: handing every caller its own multi-hundred-KB clone would undo it.
    pub async fn list_books(&self) -> Result<Arc<Catalog>, KiwixError> {
        let mut slot = self.catalog.lock().await;

        if let Some((fetched_at, catalog)) = slot.as_ref()
            && fetched_at.elapsed() < CATALOG_TTL
        {
            return Ok(Arc::clone(catalog));
        }

        let count = CATALOG_PAGE.to_string();
        let url = self.endpoint("/catalog/v2/entries", &[("count", count.as_str())])?;
        let body = self.get_text(url).await?;
        let catalog = Arc::new(parse_catalog_xml(&body)?);

        // Failures are not cached: an expired entry stays in place and the next call retries.
        *slot = Some((Instant::now(), Arc::clone(&catalog)));
        Ok(catalog)
    }
}

pub fn parse_catalog_xml(xml: &str) -> Result<Catalog, KiwixError> {
    let document = Document::parse(xml).map_err(|source| KiwixError::parse("catalog", source))?;
    let feed = document.root_element();

    let total = child_text(feed, "totalResults")
        .as_deref()
        .and_then(parse_grouped_u64);

    let books = feed
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "entry")
        .map(|entry| Book {
            name: child_text(entry, "name").unwrap_or_default(),
            id: child_text(entry, "id")
                .map(strip_uuid_urn)
                .unwrap_or_default(),
            title: child_text(entry, "title").unwrap_or_else(|| "Untitled".to_string()),
            description: child_text(entry, "summary"),
            language: child_text(entry, "language"),
            article_count: child_u64(entry, "articleCount"),
            media_count: child_u64(entry, "mediaCount"),
            size_bytes: acquisition_length(entry),
            date: child_text(entry, "issued").or_else(|| child_text(entry, "updated")),
        })
        .collect();

    Ok(Catalog { total, books })
}

fn strip_uuid_urn(id: String) -> String {
    id.strip_prefix("urn:uuid:")
        .map(str::to_string)
        .unwrap_or(id)
}

fn acquisition_length(entry: roxmltree::Node<'_, '_>) -> Option<u64> {
    entry
        .children()
        .filter(|node| node.is_element() && node.tag_name().name() == "link")
        .find(|link| {
            link.attribute("rel")
                .is_some_and(|rel| rel.contains("acquisition"))
        })
        .and_then(|link| link.attribute("length"))
        .and_then(parse_grouped_u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../tests/fixtures/catalog_entries.xml");

    #[test]
    fn parses_a_real_opds_feed() {
        let catalog = parse_catalog_xml(FIXTURE).unwrap();

        assert_eq!(catalog.books.len(), 2);

        let php = &catalog.books[1];
        assert_eq!(php.name, "php.net_en_all");
        assert_eq!(php.title, "PHP Manual");
        assert_eq!(php.id, "600c47c6-a792-0f78-8fcc-9c05cf1c556b");
        assert_eq!(php.language.as_deref(), Some("eng"));
        assert_eq!(php.article_count, Some(11604));
        assert_eq!(php.media_count, Some(76));
    }

    #[test]
    fn reads_the_server_wide_total_from_the_feed() {
        // <opensearch:totalResults> counts every book on the server, not the entries on this page.
        let catalog = parse_catalog_xml(FIXTURE).unwrap();

        assert_eq!(catalog.total, Some(1286));
        assert_eq!(catalog.books.len(), 2);
    }

    #[test]
    fn reads_the_archive_size_from_the_acquisition_link() {
        let catalog = parse_catalog_xml(FIXTURE).unwrap();

        assert_eq!(catalog.books[0].size_bytes, Some(236_789_760));
    }

    #[test]
    fn strips_the_urn_prefix_from_ids() {
        assert_eq!(
            strip_uuid_urn("urn:uuid:600c47c6-a792".to_string()),
            "600c47c6-a792"
        );
        assert_eq!(strip_uuid_urn("plain-id".to_string()), "plain-id");
    }

    #[test]
    fn returns_nothing_for_a_feed_without_entries_or_a_total() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
            <feed xmlns="http://www.w3.org/2005/Atom"><title>Empty</title></feed>"#;

        let catalog = parse_catalog_xml(xml).unwrap();

        assert!(catalog.books.is_empty());
        assert_eq!(catalog.total, None);
    }
}
