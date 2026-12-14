//! The edit protocol: exact text that appears once is replaced.

/// A file larger than this can't be edited with `edit_file`.
pub const MAX_EDIT_BYTES: usize = 1024 * 1024;

/// The result of an applied edit, for the model and the log.
#[derive(Debug, PartialEq, Eq)]
pub struct Applied {
    pub text: String,
    /// The line where the change starts, from 1.
    pub line: usize,
    pub removed_lines: usize,
    pub added_lines: usize,
}

/// Replaces `old` with `new` in `content`. `old` must appear exactly once.
///
/// # Errors
///
/// Returns a message for the model when `old` is empty, missing or appears
/// more than once.
pub fn apply(content: &str, old: &str, new: &str) -> Result<Applied, String> {
    if old.is_empty() {
        return Err(
            "old_text is empty; an empty old_text only creates a new file, and this file exists"
                .to_owned(),
        );
    }
    let mut found = content.match_indices(old);
    let Some((at, _)) = found.next() else {
        return Err(
            "old_text was not found; it must match the file exactly, including spaces and \
             indentation. View the file to copy the text."
                .to_owned(),
        );
    };
    let more = found.count();
    if more > 0 {
        return Err(format!(
            "old_text appears {} times; include more of the surrounding lines so it appears once",
            more + 1
        ));
    }
    let mut text = String::with_capacity(content.len() - old.len() + new.len());
    text.push_str(&content[..at]);
    text.push_str(new);
    text.push_str(&content[at + old.len()..]);
    Ok(Applied {
        text,
        line: content[..at].matches('\n').count() + 1,
        removed_lines: line_count(old),
        added_lines: line_count(new),
    })
}

fn line_count(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.matches('\n').count() + usize::from(!text.ends_with('\n'))
    }
}

/// Checks a file's bytes before an edit: small enough, and text.
///
/// # Errors
///
/// Returns a message for the model.
pub fn as_text(path: &str, bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_EDIT_BYTES {
        return Err(format!(
            "{path} is too large to edit ({} bytes); use shell for large files",
            bytes.len()
        ));
    }
    if bytes.contains(&0) {
        return Err(format!("{path} is a binary file; it can't be edited"));
    }
    String::from_utf8(bytes.to_vec())
        .map_err(|_| format!("{path} isn't valid UTF-8 text; it can't be edited"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_text_that_appears_once() {
        let a = apply("a\nb\nc\n", "b\n", "x\ny\n").unwrap();
        assert_eq!(a.text, "a\nx\ny\nc\n");
        assert_eq!((a.line, a.removed_lines, a.added_lines), (2, 1, 2));
        let a = apply("int f() { return 1; }", "1", "2").unwrap();
        assert_eq!(a.text, "int f() { return 2; }");
        assert_eq!(a.line, 1);
    }

    #[test]
    fn deleting_text_is_an_empty_replacement() {
        let a = apply("keep\ndrop\n", "drop\n", "").unwrap();
        assert_eq!(a.text, "keep\n");
        assert_eq!(a.added_lines, 0);
    }

    #[test]
    fn refuses_missing_repeated_or_empty_text() {
        assert!(apply("abc", "x", "y").unwrap_err().contains("not found"));
        assert!(
            apply("aa", "a", "b")
                .unwrap_err()
                .contains("appears 2 times")
        );
        assert!(apply("abc", "", "y").unwrap_err().contains("empty"));
        // Overlapping matches count once each where they don't overlap.
        assert!(apply("aaa", "aa", "b").is_ok());
    }

    #[test]
    fn only_small_text_files_can_be_edited() {
        assert_eq!(as_text("f", b"hi\n").unwrap(), "hi\n");
        assert!(as_text("f", b"a\0b").unwrap_err().contains("binary"));
        assert!(as_text("f", &[0xff, 0xfe]).unwrap_err().contains("UTF-8"));
        let big = vec![b'a'; MAX_EDIT_BYTES + 1];
        assert!(as_text("f", &big).unwrap_err().contains("too large"));
    }
}
