//! Measuring a diff.

/// Lines a unified diff adds or removes, not counting its file headers.
pub fn changed_lines(patch: &[u8]) -> u64 {
    let mut count = 0;
    let mut in_hunk = false;
    for line in patch.split(|&b| b == b'\n') {
        if line.starts_with(b"diff ") {
            in_hunk = false;
        } else if line.starts_with(b"@@") {
            in_hunk = true;
        } else if in_hunk && (line.starts_with(b"+") || line.starts_with(b"-")) {
            count += 1;
        }
    }
    count
}

/// The diff's SHA-256, in lowercase hex: ties a report, its exported diff
/// and later rechecks to the same bytes.
pub fn sha256(patch: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(patch)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_as_the_published_vectors_say() {
        assert_eq!(
            sha256(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn counts_the_lines_a_diff_changes_but_not_its_headers() {
        let patch = b"diff --git a/x.cpp b/x.cpp\n--- a/x.cpp\n+++ b/x.cpp\n@@ -1,3 +1,3 @@\n a\n-b\n+c\n+d\ndiff --git a/y b/y\nnew file mode 100644\n--- /dev/null\n+++ b/y\n@@ -0,0 +1 @@\n+--- not a header\n";
        assert_eq!(changed_lines(patch), 4);
        assert_eq!(changed_lines(b""), 0);
    }
}
