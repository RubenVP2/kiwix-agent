use roxmltree::Node;

pub use crate::text::collapse_whitespace;

// Local names are unambiguous within these feeds, so the namespace prefix is ignored.
pub fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children()
        .find(|child| child.is_element() && child.tag_name().name() == name)
}

pub fn child_text(node: Node<'_, '_>, name: &str) -> Option<String> {
    child(node, name).and_then(|child| non_empty(text_content(child)))
}

// Every descendant: Kiwix wraps search hits in `<b>`, which would truncate the snippet.
pub fn text_content(node: Node<'_, '_>) -> String {
    // The source range bounds the text it can contain, so the buffer never regrows.
    let mut out = String::with_capacity(node.range().len());
    for descendant in node.descendants() {
        if let Some(text) = descendant.text()
            && descendant.is_text()
        {
            out.push_str(text);
        }
    }
    collapse_whitespace(&out)
}

// Kiwix formats counts with thousands separators (`3,387`), which `u64::from_str` rejects.
// Folded directly rather than collecting the digits into a String just to parse it back.
pub fn parse_grouped_u64(raw: &str) -> Option<u64> {
    let mut value: u64 = 0;
    let mut seen_digit = false;

    for ch in raw.chars() {
        if let Some(digit) = ch.to_digit(10) {
            value = value.checked_mul(10)?.checked_add(u64::from(digit))?;
            seen_digit = true;
        }
    }

    seen_digit.then_some(value)
}

pub fn child_u64(node: Node<'_, '_>, name: &str) -> Option<u64> {
    child_text(node, name)
        .as_deref()
        .and_then(parse_grouped_u64)
}

pub fn non_empty(value: String) -> Option<String> {
    if value.is_empty() { None } else { Some(value) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_grouped_and_plain_numbers() {
        assert_eq!(parse_grouped_u64("3,387"), Some(3387));
        assert_eq!(parse_grouped_u64("42"), Some(42));
        assert_eq!(parse_grouped_u64(" 1 286 "), Some(1286));
    }

    #[test]
    fn rejects_digitless_and_overflowing_input() {
        assert_eq!(parse_grouped_u64(""), None);
        assert_eq!(parse_grouped_u64("n/a"), None);
        assert_eq!(parse_grouped_u64("99,999,999,999,999,999,999,999"), None);
    }
}
