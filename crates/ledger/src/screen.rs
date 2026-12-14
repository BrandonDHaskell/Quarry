//! Making untrusted text safe to print to a terminal.

use std::borrow::Cow;

/// Removes control characters, keeping newlines and tabs.
///
/// Model output and file contents can hold escape sequences that move the
/// cursor, rewrite earlier lines or change the terminal title. Without the
/// escape character and C1 controls, what remains prints as plain text.
pub fn clean(text: &str) -> Cow<'_, str> {
    if text.chars().any(is_unsafe) {
        Cow::Owned(text.chars().filter(|&c| !is_unsafe(c)).collect())
    } else {
        Cow::Borrowed(text)
    }
}

/// Like [`clean`], for text that must stay on one line, cut to `max` characters.
pub fn one_line(text: &str, max: usize) -> String {
    let flat: String = clean(text)
        .chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .collect();
    if flat.chars().count() > max {
        let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        flat
    }
}

fn is_unsafe(c: char) -> bool {
    c != '\n' && c != '\t' && c.is_control()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_escape_sequences_and_c1_controls() {
        assert_eq!(clean("a\x1b]0;title\x07b\u{9b}2Jc\r"), "a]0;titleb2Jc");
        assert_eq!(clean("keep\tthis\n"), "keep\tthis\n");
        assert!(matches!(clean("plain"), Cow::Borrowed(_)));
    }

    #[test]
    fn one_line_flattens_and_cuts() {
        assert_eq!(one_line("a\nb\tc", 10), "a b c");
        assert_eq!(one_line("abcdef", 4), "abc…");
    }
}
