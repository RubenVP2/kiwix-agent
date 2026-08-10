use thiserror::Error;
use url::Url;

use super::KiwixClient;
use crate::error::KiwixError;
use crate::text::starts_with_ignore_ascii_case;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ResolveError {
    #[error(
        "`{path}` looks like a bare article path. Pass a `book` (the book name from \
         list_books), or a full path such as `/content/<book>/{path}`."
    )]
    MissingBook { path: String },

    #[error("`{reference}` is not a usable article URL or path: {reason}")]
    Invalid { reference: String, reason: String },

    #[error(
        "`{reference}` resolves to {origin}, but this server only reads from {expected}. Pass a \
         path such as `/content/<book>/<article>`, or a URL on {expected}."
    )]
    ForeignOrigin {
        reference: String,
        origin: String,
        expected: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArticleTarget {
    // Public API `/raw/{book}/content/{path}`, tried first.
    pub primary: Url,
    // Private API, tried only on a 404: the official reference gives it "no guarantees".
    pub fallback: Option<Url>,
}

impl ArticleTarget {
    fn single(url: Url) -> Self {
        Self {
            primary: url,
            fallback: None,
        }
    }
}

// A bare path with no book is not resolvable, so it is refused rather than guessed at.
pub fn resolve_article_url(
    base: &Url,
    reference: &str,
    book: Option<&str>,
) -> Result<ArticleTarget, ResolveError> {
    let reference = reference.trim();

    let invalid = |reason: String| ResolveError::Invalid {
        reference: reference.to_string(),
        reason,
    };

    // Schemes are case-insensitive (RFC 3986): `HTTP://` must reach this branch too.
    if starts_with_ignore_ascii_case(reference, "http://")
        || starts_with_ignore_ascii_case(reference, "https://")
    {
        let absolute = Url::parse(reference).map_err(|err| invalid(err.to_string()))?;
        ensure_same_origin(base, &absolute, reference)?;
        return Ok(ArticleTarget::single(absolute));
    }

    if reference.starts_with('/') {
        let content = base
            .join(reference)
            .map_err(|err| invalid(err.to_string()))?;
        // A protocol-relative `//host/path` replaces the authority, so it needs the same check.
        ensure_same_origin(base, &content, reference)?;

        return Ok(match split_content_url(&content) {
            Some((book, path)) => {
                let mut raw = content.clone();
                // Already encoded: `path_segments_mut` would turn an existing `%20` into `%2520`.
                raw.set_path(&format!("/raw/{book}/content/{path}"));
                ArticleTarget {
                    primary: raw,
                    fallback: Some(content),
                }
            }
            None => ArticleTarget::single(normalize_book_root(content)),
        });
    }

    let Some(book) = book else {
        return Err(ResolveError::MissingBook {
            path: reference.to_string(),
        });
    };

    Ok(ArticleTarget {
        primary: build(base, &["raw", book, "content"], reference)?,
        fallback: Some(build(base, &["content", book], reference)?),
    })
}

// Without this the tool is a general-purpose fetcher: article text can name any host it likes.
fn ensure_same_origin(base: &Url, resolved: &Url, reference: &str) -> Result<(), ResolveError> {
    if resolved.origin() == base.origin() {
        return Ok(());
    }

    Err(ResolveError::ForeignOrigin {
        reference: reference.to_string(),
        origin: resolved.origin().ascii_serialization(),
        expected: base.origin().ascii_serialization(),
    })
}

// `None` for a book root, which has no `/raw` equivalent: the redirect is server-side.
fn split_content_url(url: &Url) -> Option<(String, String)> {
    let mut segments = url.path_segments()?;

    if segments.next()? != "content" {
        return None;
    }

    let book = segments.next()?.to_string();
    let path = segments.collect::<Vec<_>>().join("/");

    if book.is_empty() || path.is_empty() {
        return None;
    }

    Some((book, path))
}

// Without this, `/content/book` and `/content/book/` resolve to two different targets.
fn normalize_book_root(mut url: Url) -> Url {
    let Some(trimmed) = url.path().strip_suffix('/') else {
        return url;
    };

    let mut segments = trimmed.split('/').filter(|part| !part.is_empty());
    let is_book_root = segments.next() == Some("content")
        && segments.next().is_some()
        && segments.next().is_none();

    if is_book_root {
        let trimmed = trimmed.to_string();
        url.set_path(&trimmed);
    }
    url
}

fn build(base: &Url, prefix: &[&str], path: &str) -> Result<Url, ResolveError> {
    let mut url = base.clone();
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|()| ResolveError::Invalid {
                reference: path.to_string(),
                // Only reachable by a crate caller: `main` rejects these at startup.
                reason: "the Kiwix base URL must be an http:// URL".to_string(),
            })?;
        segments.clear();
        segments.extend(prefix.iter().copied());
        // Segment by segment, so titles containing spaces or punctuation are percent-encoded.
        segments.extend(path.split('/').filter(|part| !part.is_empty()));
    }
    Ok(url)
}

impl KiwixClient {
    // Only a 404 retries the private endpoint; a 5xx or transport failure is returned as-is.
    pub async fn article(
        &self,
        reference: &str,
        book: Option<&str>,
    ) -> Result<String, ArticleError> {
        let target = resolve_article_url(self.base_url(), reference, book)?;

        let err = match self.get_text(target.primary).await {
            Ok(body) => return Ok(body),
            Err(err) => err,
        };

        let Some(fallback) = target.fallback.filter(|_| is_not_found(&err)) else {
            return Err(err.into());
        };

        // Both failed: report the public endpoint's error, the one an operator can act upon.
        self.get_text(fallback).await.map_err(|_| err.into())
    }
}

fn is_not_found(err: &KiwixError) -> bool {
    matches!(err, KiwixError::Api { status: 404, .. })
}

#[derive(Debug, Error)]
pub enum ArticleError {
    #[error(transparent)]
    Resolve(#[from] ResolveError),
    #[error(transparent)]
    Kiwix(#[from] KiwixError),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("http://localhost:8080").unwrap()
    }

    fn resolve(reference: &str, book: Option<&str>) -> ArticleTarget {
        resolve_article_url(&base(), reference, book).unwrap()
    }

    #[test]
    fn passes_an_absolute_url_on_the_configured_origin_through_untouched() {
        let target = resolve("http://localhost:8080/content/book/Page", None);

        assert_eq!(
            target.primary.as_str(),
            "http://localhost:8080/content/book/Page"
        );
        assert_eq!(target.fallback, None);
    }

    #[test]
    fn refuses_an_absolute_url_on_another_origin() {
        // Passing this through would make the tool a fetcher for anything the process can reach.
        let err = resolve_article_url(&base(), "http://169.254.169.254/latest/meta-data/", None)
            .unwrap_err();

        assert_eq!(
            err,
            ResolveError::ForeignOrigin {
                reference: "http://169.254.169.254/latest/meta-data/".to_string(),
                origin: "http://169.254.169.254".to_string(),
                expected: "http://localhost:8080".to_string(),
            }
        );
    }

    #[test]
    fn refuses_an_uppercase_scheme_on_another_origin() {
        // Scheme matching is case-insensitive per RFC 3986; missing the absolute-URL branch
        // would misreport this as a bare path that merely lacks a `book`.
        let err = resolve_article_url(&base(), "HTTP://169.254.169.254/latest/meta-data/", None)
            .unwrap_err();

        assert!(matches!(err, ResolveError::ForeignOrigin { .. }), "{err:?}");
    }

    #[test]
    fn accepts_an_uppercase_scheme_on_the_configured_origin() {
        let target = resolve("HTTP://LOCALHOST:8080/content/book/Page", None);

        assert_eq!(
            target.primary.as_str(),
            "http://localhost:8080/content/book/Page"
        );
    }

    #[test]
    fn refuses_a_protocol_relative_reference() {
        // Misses the absolute-URL branch, and `join` resolves it by keeping only the scheme.
        let err =
            resolve_article_url(&base(), "//169.254.169.254/latest/meta-data/", None).unwrap_err();

        assert!(matches!(err, ResolveError::ForeignOrigin { .. }), "{err:?}");
        assert!(err.to_string().contains("http://localhost:8080"), "{err}");
    }

    #[test]
    fn refuses_a_scheme_change_on_the_configured_host() {
        // Same host and port, different origin: the caller does not get to choose the scheme.
        let err = resolve_article_url(&base(), "https://localhost:8080/content/book/Page", None)
            .unwrap_err();

        assert!(matches!(err, ResolveError::ForeignOrigin { .. }), "{err:?}");
    }

    #[test]
    fn rewrites_a_search_result_link_onto_the_public_raw_endpoint() {
        // This is exactly what search_articles hands back.
        let target = resolve("/content/wikipedia_en_100_2026-07/Video_game", None);

        assert_eq!(
            target.primary.as_str(),
            "http://localhost:8080/raw/wikipedia_en_100_2026-07/content/Video_game"
        );
        assert_eq!(
            target.fallback.map(|url| url.to_string()),
            Some("http://localhost:8080/content/wikipedia_en_100_2026-07/Video_game".to_string())
        );
    }

    #[test]
    fn expands_a_bare_path_using_the_book() {
        let target = resolve("Video_game", Some("wikipedia_en_100"));

        assert_eq!(
            target.primary.as_str(),
            "http://localhost:8080/raw/wikipedia_en_100/content/Video_game"
        );
        assert_eq!(
            target.fallback.map(|url| url.to_string()),
            Some("http://localhost:8080/content/wikipedia_en_100/Video_game".to_string())
        );
    }

    #[test]
    fn percent_encodes_bare_paths_with_spaces() {
        let target = resolve("Video game", Some("wikipedia_en_100"));

        assert_eq!(
            target.primary.as_str(),
            "http://localhost:8080/raw/wikipedia_en_100/content/Video%20game"
        );
    }

    #[test]
    fn does_not_double_encode_an_already_encoded_link() {
        // Already percent-encoded; re-encoding would turn %20 into %2520 and 404.
        let target = resolve("/content/book/Video%20game", None);

        assert_eq!(
            target.primary.as_str(),
            "http://localhost:8080/raw/book/content/Video%20game"
        );
    }

    #[test]
    fn keeps_nested_bare_paths_as_separate_segments() {
        let target = resolve("manual/en/ref.array.php", Some("php.net_en_all"));

        assert_eq!(
            target.primary.as_str(),
            "http://localhost:8080/raw/php.net_en_all/content/manual/en/ref.array.php"
        );
    }

    #[test]
    fn leaves_a_book_root_on_the_private_endpoint() {
        // Redirecting to a book's main page is server-side processing that /raw does not do.
        for reference in ["/content/book", "/content/book/"] {
            let target = resolve(reference, None);

            assert_eq!(
                target.primary.as_str(),
                "http://localhost:8080/content/book"
            );
            assert_eq!(target.fallback, None, "{reference}");
        }
    }

    #[test]
    fn leaves_other_absolute_paths_untouched() {
        let target = resolve("/raw/book/meta/Title", None);

        assert_eq!(
            target.primary.as_str(),
            "http://localhost:8080/raw/book/meta/Title"
        );
        assert_eq!(target.fallback, None);
    }

    #[test]
    fn leaves_a_trailing_slash_on_an_unrelated_absolute_path_untouched() {
        let target = resolve("/raw/book/A/", None);

        assert_eq!(target.primary.as_str(), "http://localhost:8080/raw/book/A/");
        assert_eq!(target.fallback, None);
    }

    #[test]
    fn refuses_to_guess_when_a_bare_path_has_no_book() {
        let err = resolve_article_url(&base(), "Video_game", None).unwrap_err();

        assert_eq!(
            err,
            ResolveError::MissingBook {
                path: "Video_game".to_string()
            }
        );
        assert!(err.to_string().contains("list_books"));
    }

    #[test]
    fn discards_a_path_prefix_on_the_base_url() {
        // Pins a limitation: `join` drops the base path, so the `/kiwix` prefix is absent below.
        let base = Url::parse("http://localhost:8080/kiwix/").unwrap();
        let target = resolve_article_url(&base, "/content/book/Page", None).unwrap();

        assert_eq!(
            target.primary.as_str(),
            "http://localhost:8080/raw/book/content/Page"
        );
    }
}
