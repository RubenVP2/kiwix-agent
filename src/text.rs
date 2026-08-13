// Collapse every whitespace run to a single space, trimming both ends.
// One pass into one buffer: the split/collect/join shape allocated a Vec per call, and this
// runs for every field of every catalogue entry.
pub fn collapse_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

// ASCII-only case folding: every marker these guard (schemes, media types, HTML tags) is ASCII,
// and `to_ascii_lowercase`/`to_lowercase` would allocate on every request.
pub fn starts_with_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    text.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

pub fn ends_with_ignore_ascii_case(text: &str, suffix: &str) -> bool {
    text.len() >= suffix.len()
        && text.as_bytes()[text.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

pub fn contains_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_runs_and_trims_the_ends() {
        assert_eq!(collapse_whitespace("  a \n\t b   c  "), "a b c");
    }

    #[test]
    fn matches_prefix_suffix_and_substring_across_case() {
        assert!(starts_with_ignore_ascii_case("HTTP://x", "http://"));
        assert!(!starts_with_ignore_ascii_case("htt", "http://"));
        assert!(ends_with_ignore_ascii_case("application/atom+XML", "+xml"));
        assert!(!ends_with_ignore_ascii_case("xml", "+xml"));
        assert!(contains_ignore_ascii_case(
            b"<!DOCTYPE HTML>",
            b"<!doctype html"
        ));
        assert!(!contains_ignore_ascii_case(b"plain text", b"<html"));
    }

    #[test]
    fn leaves_single_spaced_text_alone() {
        assert_eq!(collapse_whitespace("a b c"), "a b c");
    }

    #[test]
    fn returns_empty_for_whitespace_only_input() {
        assert_eq!(collapse_whitespace(" \n\t "), "");
    }
}
