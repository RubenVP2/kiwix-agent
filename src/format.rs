use std::fmt::Write;

use crate::kiwix::{Book, Catalog, SearchItem};
use crate::units::{format_bytes, format_count};

// A public server's full listing runs to ~900 KB of text, more than a model can usefully hold.
pub const BOOK_PAGE: u32 = 100;

pub const BOOK_NAMES_PAGE: u32 = 50;

pub fn format_search_results(items: &[SearchItem]) -> String {
    if items.is_empty() {
        return "No results found.".to_string();
    }

    // `write!` straight into the buffer: `push_str(&format!(..))` allocated a throwaway String
    // per line, four per result. Writing to a String cannot fail, hence the discarded results.
    let mut out = String::with_capacity(items.len() * 160);
    for (index, item) in items.iter().enumerate() {
        let _ = writeln!(out, "{}. **{}**", index + 1, item.title);
        let _ = writeln!(out, "   URL: {}", item.link);
        if let Some(book) = &item.book_title {
            let _ = writeln!(out, "   Book: {book}");
        }
        if let Some(snippet) = &item.snippet {
            let _ = writeln!(out, "   Preview: {snippet}");
        }
        out.push('\n');
    }

    out.truncate(out.trim_end().len());
    out
}

pub fn format_books(catalog: &Catalog, requested: u32) -> String {
    if catalog.books.is_empty() {
        return "No books are currently available. Please add ZIM files to your Kiwix server."
            .to_string();
    }

    let shown = shown_books(catalog, requested);
    let mut out = String::with_capacity(32 + shown.len() * 220);
    out.push_str("Available offline books:\n\n");
    for (index, book) in shown.iter().enumerate() {
        let _ = writeln!(out, "{}. **{}**", index + 1, book.title);
        // `name` is what search_articles's `book` argument expects; the UUID is not accepted there.
        let _ = writeln!(out, "   Name: {}", or_unknown(&book.name));
        let _ = writeln!(out, "   ID: {}", or_unknown(&book.id));
        let _ = writeln!(
            out,
            "   Language: {}",
            book.language.as_deref().unwrap_or("Unknown")
        );
        match book.article_count {
            Some(count) => {
                let _ = writeln!(out, "   Articles: {}", format_count(count));
            }
            None => out.push_str("   Articles: Unknown\n"),
        }
        match book.size_bytes {
            Some(bytes) => {
                let _ = writeln!(out, "   Size: {}", format_bytes(bytes));
            }
            None => out.push_str("   Size: Unknown\n"),
        }
        if let Some(date) = &book.date {
            let _ = writeln!(out, "   Date: {date}");
        }
        let _ = writeln!(
            out,
            "   Description: {}\n",
            book.description.as_deref().unwrap_or("No description")
        );
    }

    match held_back(catalog, requested) {
        Some(HeldBack::Total(total)) => {
            let _ = writeln!(
                out,
                "Showing the first {} of {} books.",
                shown.len(),
                format_count(total)
            );
        }
        Some(HeldBack::Unknown) => {
            let _ = writeln!(
                out,
                "Showing the first {} books; the server did not report a total.",
                shown.len()
            );
        }
        None => {}
    }

    out.truncate(out.trim_end().len());
    out
}

pub fn format_book_names(catalog: &Catalog, requested: u32) -> String {
    let shown = shown_books(catalog, requested);
    let mut out = String::with_capacity(shown.len() * 48);
    for (index, book) in shown.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let _ = write!(out, "  - {} ({})", book.name, book.title);
    }

    match held_back(catalog, requested) {
        Some(HeldBack::Total(total)) => {
            let _ = write!(
                out,
                "\n  ...and {} more; call `list_books` for the full list.",
                format_count(total - shown.len() as u64)
            );
        }
        Some(HeldBack::Unknown) => {
            out.push_str("\n  ...and possibly more; call `list_books` for the full list.");
        }
        None => {}
    }

    out
}

// The cached catalogue always holds a full page; each renderer shows only its own slice of it.
fn shown_books(catalog: &Catalog, requested: u32) -> &[Book] {
    &catalog.books[..catalog.books.len().min(requested as usize)]
}

// Article text is the one unbounded payload; search results and the catalogue are already paged.
// Counted in chars, not bytes: a byte window would split multi-byte text and panic on the slice.
pub fn format_article(mut text: String, offset: usize, max_chars: usize) -> String {
    let total = text.chars().count();

    if offset > 0 && offset >= total {
        return format!("Nothing at offset {offset}: the article text is {total} characters long.");
    }

    if offset == 0 && total <= max_chars {
        return text;
    }

    // In place: `drain` shifts the tail left instead of copying the article a second time.
    text.drain(..byte_of_char(&text, offset));

    if total - offset <= max_chars {
        let _ = write!(
            text,
            "\n\n[Showing characters {offset}-{total} of {total}. End of article.]"
        );
        return text;
    }

    let mut cut = byte_of_char(&text, max_chars);
    // A paragraph break in the last fifth of the window beats a mid-sentence cut.
    if let Some(break_at) = text[..cut].rfind("\n\n")
        && break_at >= cut * 4 / 5
    {
        cut = break_at;
    }
    text.truncate(cut);

    let end = offset + text.chars().count();
    let _ = write!(
        text,
        "\n\n[Showing characters {offset}-{end} of {total}. Pass offset={end} to get_article \
         for the next part.]"
    );
    text
}

fn byte_of_char(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(index, _)| index)
}

enum HeldBack {
    Total(u64),
    Unknown,
}

fn held_back(catalog: &Catalog, requested: u32) -> Option<HeldBack> {
    let shown = shown_books(catalog, requested).len() as u64;

    match catalog.total {
        Some(total) if total > shown => Some(HeldBack::Total(total)),
        Some(_) => None,
        // Without a total, a page clipped at `count` looks exactly like a complete catalogue.
        None if shown > 0 && catalog.books.len() as u64 >= u64::from(requested) => {
            Some(HeldBack::Unknown)
        }
        None => None,
    }
}

fn or_unknown(value: &str) -> &str {
    if value.is_empty() { "Unknown" } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kiwix::Book;

    fn item(title: &str) -> SearchItem {
        SearchItem {
            title: title.to_string(),
            link: format!("/content/book/{title}"),
            snippet: Some("A snippet.".to_string()),
            book_title: Some("Book".to_string()),
            word_count: Some(10),
        }
    }

    #[test]
    fn numbers_search_results_and_separates_them_with_a_blank_line() {
        let rendered = format_search_results(&[item("One"), item("Two")]);

        assert_eq!(
            rendered,
            "1. **One**\n   URL: /content/book/One\n   Book: Book\n   Preview: A snippet.\n\n\
             2. **Two**\n   URL: /content/book/Two\n   Book: Book\n   Preview: A snippet."
        );
    }

    #[test]
    fn omits_the_preview_line_when_there_is_no_snippet() {
        let mut only = item("One");
        only.snippet = None;
        only.book_title = None;

        assert_eq!(
            format_search_results(&[only]),
            "1. **One**\n   URL: /content/book/One"
        );
    }

    #[test]
    fn reports_an_empty_result_set() {
        assert_eq!(format_search_results(&[]), "No results found.");
    }

    #[test]
    fn renders_a_book_with_every_field_present() {
        let book = Book {
            name: "wikipedia_en_100".to_string(),
            id: "600c47c6".to_string(),
            title: "Wikipedia 100".to_string(),
            description: Some("A sample.".to_string()),
            language: Some("eng".to_string()),
            article_count: Some(11604),
            media_count: Some(76),
            size_bytes: Some(236_789_760),
            date: Some("2026-07-01T00:00:00Z".to_string()),
        };

        assert_eq!(
            format_books(
                &Catalog {
                    total: Some(1),
                    books: vec![book],
                },
                BOOK_PAGE
            ),
            "Available offline books:\n\n\
             1. **Wikipedia 100**\n\
             \x20  Name: wikipedia_en_100\n\
             \x20  ID: 600c47c6\n\
             \x20  Language: eng\n\
             \x20  Articles: 11,604\n\
             \x20  Size: 225.8 MiB\n\
             \x20  Date: 2026-07-01T00:00:00Z\n\
             \x20  Description: A sample."
        );
    }

    #[test]
    fn falls_back_to_unknown_for_missing_book_fields() {
        let rendered = format_books(
            &Catalog {
                total: Some(1),
                books: vec![Book {
                    title: "Bare".to_string(),
                    ..Default::default()
                }],
            },
            BOOK_PAGE,
        );

        assert!(rendered.contains("Name: Unknown"));
        assert!(rendered.contains("Language: Unknown"));
        assert!(rendered.contains("Articles: Unknown"));
        assert!(rendered.contains("Size: Unknown"));
        assert!(rendered.contains("Description: No description"));
    }

    fn catalog(returned: usize, total: u64) -> Catalog {
        Catalog {
            total: Some(total),
            books: (0..returned)
                .map(|index| Book {
                    name: format!("book_{index}"),
                    title: format!("Book {index}"),
                    ..Default::default()
                })
                .collect(),
        }
    }

    fn untotalled(returned: usize) -> Catalog {
        Catalog {
            total: None,
            books: catalog(returned, 0).books,
        }
    }

    #[test]
    fn lists_every_book_when_the_page_holds_the_whole_catalog() {
        let rendered = format_books(&catalog(3, 3), BOOK_PAGE);

        assert!(rendered.contains("3. **Book 2**"));
        assert!(!rendered.contains("Showing the first"));
    }

    #[test]
    fn says_how_many_books_the_server_held_back() {
        // library.kiwix.org answers count=100 with 100 entries and totalResults 3610.
        let rendered = format_books(&catalog(100, 3_610), BOOK_PAGE);

        assert!(rendered.contains("100. **Book 99**"));
        assert!(rendered.contains("Showing the first 100 of 3,610 books."));
    }

    #[test]
    fn says_how_many_names_the_server_held_back() {
        let rendered = format_book_names(&catalog(50, 3_610), BOOK_NAMES_PAGE);

        assert_eq!(rendered.matches("\n  - ").count() + 1, 50);
        assert!(rendered.contains("...and 3,560 more; call `list_books` for the full list."));
    }

    #[test]
    fn renders_at_most_the_requested_number_of_names() {
        // The cached catalogue holds a full page; the recovery text still shows only 50 names.
        let rendered = format_book_names(&catalog(100, 3_610), BOOK_NAMES_PAGE);

        assert_eq!(rendered.matches("\n  - ").count() + 1, 50);
        assert!(
            rendered.contains("...and 3,560 more; call `list_books` for the full list."),
            "{rendered}"
        );
    }

    #[test]
    fn leaves_a_complete_name_list_without_a_notice() {
        let rendered = format_book_names(&catalog(3, 3), BOOK_NAMES_PAGE);

        assert_eq!(
            rendered,
            "  - book_0 (Book 0)\n  - book_1 (Book 1)\n  - book_2 (Book 2)"
        );
    }

    #[test]
    fn treats_a_short_page_with_no_total_as_the_whole_catalog() {
        let rendered = format_books(&untotalled(2), BOOK_PAGE);

        assert!(!rendered.contains("Showing the first"));
    }

    #[test]
    fn flags_a_full_page_that_carries_no_total() {
        // A server that omits the total and clips at 100 looks like one holding exactly 100 books.
        let rendered = format_books(&untotalled(100), BOOK_PAGE);

        assert!(rendered.contains("100. **Book 99**"));
        assert!(
            rendered.contains("Showing the first 100 books; the server did not report a total."),
            "{}",
            rendered.lines().next_back().unwrap_or_default()
        );
    }

    #[test]
    fn flags_a_full_name_list_that_carries_no_total() {
        let rendered = format_book_names(&untotalled(50), BOOK_NAMES_PAGE);

        assert!(
            rendered.ends_with("\n  ...and possibly more; call `list_books` for the full list."),
            "{rendered}"
        );
    }

    #[test]
    fn asks_for_zim_files_when_the_catalog_is_empty() {
        assert_eq!(
            format_books(&Catalog::default(), BOOK_PAGE),
            "No books are currently available. Please add ZIM files to your Kiwix server."
        );
    }

    #[test]
    fn returns_a_short_article_unchanged() {
        assert_eq!(
            format_article("Short text.".to_string(), 0, 100),
            "Short text."
        );
    }

    #[test]
    fn truncates_a_long_article_and_names_the_next_offset() {
        let out = format_article("a".repeat(300), 0, 100);

        assert!(out.starts_with(&"a".repeat(100)), "{out}");
        assert!(out.contains("[Showing characters 0-100 of 300."), "{out}");
        assert!(out.contains("offset=100"), "{out}");
    }

    #[test]
    fn counts_characters_not_bytes() {
        // Two-byte chars: a byte-based window would cut mid-char and panic, or under-deliver.
        let out = format_article("é".repeat(300), 0, 100);

        assert!(out.starts_with(&"é".repeat(100)), "{out}");
        assert!(out.contains("offset=100"), "{out}");
    }

    #[test]
    fn prefers_to_cut_at_a_paragraph_break_near_the_cap() {
        let text = format!("{}\n\n{}", "a".repeat(95), "b".repeat(200));
        let out = format_article(text, 0, 100);

        let article = out.split("\n\n[").next().unwrap();
        assert_eq!(article, "a".repeat(95), "{out}");
        assert!(out.contains("offset=95"), "{out}");
    }

    #[test]
    fn ignores_a_paragraph_break_far_from_the_cap() {
        let text = format!("{}\n\n{}", "a".repeat(10), "b".repeat(300));
        let out = format_article(text, 0, 100);

        assert!(out.contains("offset=100"), "{out}");
    }

    #[test]
    fn continues_from_an_offset_and_marks_the_final_page() {
        let text = format!("{}\n\n{}", "a".repeat(95), "b".repeat(50));
        let out = format_article(text, 95, 100);

        assert!(out.contains("bbb"), "{out}");
        assert!(!out.contains("aaa"), "{out}");
        assert!(
            out.contains("[Showing characters 95-147 of 147. End of article.]"),
            "{out}"
        );
    }

    #[test]
    fn reports_an_offset_past_the_end() {
        assert_eq!(
            format_article("abc".to_string(), 10, 100),
            "Nothing at offset 10: the article text is 3 characters long."
        );
    }
}
