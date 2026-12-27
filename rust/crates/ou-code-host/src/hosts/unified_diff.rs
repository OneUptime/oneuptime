//! A git diff, file by file (Node's `UnifiedDiff`).
//!
//! Forgejo and Gitea give a pull request's diff as one text - what `git diff` prints - where
//! GitHub and GitLab give it file by file. It is read here into the shape theirs have: each
//! file's name (and the one it had before a rename), what happened to it, how many lines it
//! adds and removes, and its hunks from the first `@@` on. A binary file has none.
//!
//! The text holds whatever the pull request's author wrote: it is read once, line by line.

use super::types::{CodeHostChangedFile, CodeHostChangedFiles};

const NO_FILE: &str = "/dev/null";

/// One file's part of the diff, as far as it is read (`FileBuilder`).
#[derive(Default)]
struct FilePart<'a> {
    header: &'a str,
    old_path: Option<String>,
    new_path: Option<String>,
    rename_from: Option<String>,
    rename_to: Option<String>,
    is_new: bool,
    is_deleted: bool,
    is_binary: bool,
    hunk_lines: Vec<&'a str>,
    additions: u64,
    deletions: u64,
}

/// The files of `diff`, in its order: at most `max_files` of them, and whether it holds more
/// (`splitFiles`).
pub fn split_files(diff: &str, max_files: usize) -> CodeHostChangedFiles {
    let mut files: Vec<CodeHostChangedFile> = Vec::new();
    let mut current: Option<FilePart<'_>> = None;
    let mut has_more = false;
    for line in diff.split('\n') {
        // A diff written on Windows ends its lines with \r\n.
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some(header) = line.strip_prefix("diff --git ") {
            files.extend(current.take().and_then(FilePart::into_file));
            if files.len() >= max_files {
                has_more = true;
                break;
            }
            current = Some(FilePart {
                header,
                ..FilePart::default()
            });
            continue;
        }
        // Text before the first file is a commit's message, or a mail's header.
        let Some(file) = current.as_mut() else {
            continue;
        };
        if !file.hunk_lines.is_empty() || line.starts_with("@@") {
            file.read_hunk_line(line);
        } else {
            file.read_header_line(line);
        }
    }
    files.extend(current.take().and_then(FilePart::into_file));
    CodeHostChangedFiles { files, has_more }
}

impl<'a> FilePart<'a> {
    fn read_hunk_line(&mut self, line: &'a str) {
        self.hunk_lines.push(line);
        match line.as_bytes().first() {
            Some(b'+') => self.additions += 1,
            Some(b'-') => self.deletions += 1,
            _ => {}
        }
    }

    fn read_header_line(&mut self, line: &str) {
        if let Some(path) = line.strip_prefix("--- ") {
            self.old_path = header_path(path);
            self.is_new |= path.trim() == NO_FILE;
        } else if let Some(path) = line.strip_prefix("+++ ") {
            self.new_path = header_path(path);
            self.is_deleted |= path.trim() == NO_FILE;
        } else if let Some(path) = line.strip_prefix("rename from ") {
            self.rename_from = rename_path(path);
        } else if let Some(path) = line.strip_prefix("rename to ") {
            self.rename_to = rename_path(path);
        } else if line.starts_with("new file mode") {
            self.is_new = true;
        } else if line.starts_with("deleted file mode") {
            self.is_deleted = true;
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            self.is_binary = true;
        }
    }

    fn into_file(mut self) -> Option<CodeHostChangedFile> {
        let names_itself =
            self.new_path.is_some() || self.old_path.is_some() || self.rename_to.is_some();
        let (old_header, new_header) = if names_itself {
            (None, None)
        } else {
            git_header_paths(self.header)
        };
        let new_path = self.new_path.or(self.rename_to).or(new_header);
        let old_path = self.old_path.or(self.rename_from).or(old_header);
        let is_renamed = !self.is_new
            && !self.is_deleted
            && matches!((&old_path, &new_path), (Some(old), Some(new)) if old != new);
        let filename = if self.is_deleted {
            old_path.clone().or(new_path)
        } else {
            new_path.or_else(|| old_path.clone())
        }?;
        // A last empty line is the end of the text, not a line of the hunk.
        while self.hunk_lines.last() == Some(&"") {
            self.hunk_lines.pop();
        }
        Some(CodeHostChangedFile {
            filename,
            previous_filename: old_path.filter(|_| is_renamed),
            status: match (self.is_new, self.is_deleted, is_renamed) {
                (true, _, _) => "added",
                (_, true, _) => "removed",
                (_, _, true) => "renamed",
                _ => "modified",
            }
            .to_string(),
            additions: self.additions,
            deletions: self.deletions,
            patch: (!self.is_binary && !self.hunk_lines.is_empty())
                .then(|| self.hunk_lines.join("\n")),
        })
    }
}

/// `path` without the quotes git puts around one it escaped, when it has them.
fn quoted(path: &str) -> Option<String> {
    let inner = path.strip_prefix('"')?.strip_suffix('"')?;
    Some(unquote(inner))
}

/// A path as a header writes it: `a/src/x.ts`, or quoted when it holds a character git
/// escapes. The `a/` or `b/` before it is dropped; none for `/dev/null` (`readHeaderPath`).
fn header_path(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value == NO_FILE {
        return None;
    }
    // A tab may follow an unquoted path, then a time (diff's own format).
    let path =
        quoted(value).unwrap_or_else(|| value.split('\t').next().unwrap_or_default().to_string());
    let path = path
        .strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .map(str::to_string)
        .unwrap_or(path);
    Some(path).filter(|path| !path.is_empty())
}

/// A rename line's path: as written, unquoted, never with `a/` or `b/`.
fn rename_path(value: &str) -> Option<String> {
    let value = value.trim();
    Some(quoted(value).unwrap_or_else(|| value.to_string())).filter(|path| !path.is_empty())
}

/// The paths of the `diff --git` line, for a file nothing else names - one whose mode alone
/// changed, a binary one: `a/x b/x`. Read from its end, so a space in a path only matters
/// when both hold ` b/` (`readGitHeaderPaths`).
fn git_header_paths(header: &str) -> (Option<String>, Option<String>) {
    let text = header.trim();
    if let Some(close) = text
        .strip_prefix('"')
        .and_then(|rest| rest.find("\" "))
        .map(|at| at + 1)
    {
        return (
            header_path(&text[..=close]),
            header_path(&text[close + 2..]),
        );
    }
    match text.rfind(" b/").filter(|at| *at > 0) {
        Some(split) => (header_path(&text[..split]), header_path(&text[split + 1..])),
        None => (None, None),
    }
}

/// Git's C-style quoting undone: `\\`, `\"`, `\t`, `\n`, and octal byte escapes (`\303\251`),
/// read back as UTF-8 (`unquote`).
fn unquote(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut at = 0usize;
    while let Some(&byte) = bytes.get(at) {
        let Some(&next) = bytes.get(at + 1).filter(|_| byte == b'\\') else {
            out.push(byte);
            at += 1;
            continue;
        };
        let octal = bytes
            .get(at + 1..at + 4)
            .filter(|digits| digits.iter().all(|digit| (b'0'..=b'7').contains(digit)));
        if let Some(digits) = octal {
            let code = digits
                .iter()
                .fold(0u32, |code, digit| code * 8 + u32::from(digit - b'0'));
            out.push(u8::try_from(code & 0xff).unwrap_or_default());
            at += 4;
            continue;
        }
        out.push(match next {
            b't' => b'\t',
            b'n' => b'\n',
            b'r' => b'\r',
            b'a' => 0x07,
            b'b' => 0x08,
            b'f' => 0x0c,
            b'v' => 0x0b,
            other => other,
        });
        at += 2;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "From 0123 Mon Sep 17 00:00:00 2001\nSubject: a fix\n\
diff --git a/src/a.ts b/src/a.ts\nindex 1..2 100644\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,2 +1,3 @@\n one\n-two\n+2\n+three\n\
diff --git a/old name.ts b/new name.ts\nsimilarity index 90%\nrename from old name.ts\nrename to new name.ts\n--- a/old name.ts\t2026-12-17\n+++ b/new name.ts\n@@ -1 +1 @@\n-a\n+b\n\
diff --git a/gone.ts b/gone.ts\ndeleted file mode 100644\n--- a/gone.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-bye\r\n\
diff --git \"a/caf\\303\\251.ts\" \"b/caf\\303\\251.ts\"\nnew file mode 100644\n--- /dev/null\n+++ \"b/caf\\303\\251.ts\"\n@@ -0,0 +1 @@\n+hi\n\
diff --git a/logo.png b/logo.png\nindex 1..2 100644\nBinary files a/logo.png and b/logo.png differ\n\
diff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\n";

    #[test]
    fn a_diff_is_read_file_by_file() {
        let read = split_files(DIFF, 60);
        assert!(!read.has_more);
        let seen: Vec<_> = read
            .files
            .iter()
            .map(|file| {
                (
                    file.filename.as_str(),
                    file.previous_filename.as_deref(),
                    file.status.as_str(),
                    file.additions,
                    file.deletions,
                )
            })
            .collect();
        assert_eq!(
            seen,
            vec![
                ("src/a.ts", None, "modified", 2, 1),
                ("new name.ts", Some("old name.ts"), "renamed", 1, 1),
                ("gone.ts", None, "removed", 0, 1),
                ("caf\u{e9}.ts", None, "added", 1, 0),
                ("logo.png", None, "modified", 0, 0),
                ("run.sh", None, "modified", 0, 0),
            ]
        );
        assert_eq!(
            read.files[0].patch.as_deref(),
            Some("@@ -1,2 +1,3 @@\n one\n-two\n+2\n+three")
        );
        // A binary file, and one whose mode alone changed, have no hunks.
        assert_eq!(read.files[4].patch, None);
        assert_eq!(read.files[5].patch, None);
    }

    #[test]
    fn no_more_files_are_read_than_asked_for() {
        let read = split_files(DIFF, 2);
        assert_eq!(read.files.len(), 2);
        assert!(read.has_more);
        assert!(split_files(DIFF, 6).files.len() == 6 && !split_files(DIFF, 6).has_more);
        assert_eq!(split_files("", 5).files.len(), 0);
    }

    #[test]
    fn unquote_decodes_c_escapes_and_octal_sequences() {
        assert_eq!(
            unquote(r#"a\tb\nc\rd\ae\bf\fg\vh\\i\"j"#),
            "a\tb\nc\rd\x07e\x08f\x0cg\x0bh\\i\"j"
        );
        assert_eq!(unquote(r"caf\303\251.rs"), "café.rs");
    }
}
