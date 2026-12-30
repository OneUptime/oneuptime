//! The fence of a code block, for whatever reads Markdown a line at a time.

/// The line a code block began with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeFence {
    mark: u8,
    length: usize,
    indent: usize,
}

impl CodeFence {
    /// The code block that `line` begins, if it begins one: three backticks or tildes, or more,
    /// however far in they stand, as they do in a list. The code's language may follow them.
    pub fn opened_by(line: &str) -> Option<Self> {
        let fence = line.trim_start_matches([' ', '\t']);
        let mark = fence.bytes().next().filter(|c| matches!(c, b'`' | b'~'))?;
        let length = fence.bytes().take_while(|c| *c == mark).count();
        // With a backtick further on, backticks are code in a sentence.
        let is_fence = length >= 3 && (mark == b'~' || !fence[length..].contains('`'));
        is_fence.then_some(Self {
            mark,
            length,
            indent: line.len() - fence.len(),
        })
    }

    /// Whether `line` ends the block: the same character, at least as many of it, and no more on
    /// the line.
    pub fn is_closed_by(self, line: &str) -> bool {
        let fence = line.trim_start_matches([' ', '\t']);
        let is_far_in = line.len() - fence.len() > self.indent + 3;
        let fence = fence.trim_end();
        !is_far_in && fence.len() >= self.length && fence.bytes().all(|c| c == self.mark)
    }

    /// A line of the block's code, without the white space that stands before the fence too.
    pub fn code_of(self, line: &str) -> &str {
        let indent = line
            .bytes()
            .take(self.indent)
            .take_while(|c| matches!(c, b' ' | b'\t'))
            .count();
        &line[indent..]
    }
}

#[cfg(test)]
mod tests {
    use super::CodeFence;

    #[test]
    fn a_code_block_ends_with_its_own_fence_only() {
        for (opens, goes_on, ends) in [
            ("```json", ["~~~", "``", "```json"], "````  "),
            ("~~~ bash", ["```", "~~", "    ~~~~"], "~~~"),
            ("````", ["```", "~~~~", "x ````"], "````"),
            ("    ```", ["``", "        ```", ""], "  ```\r"),
        ] {
            let fence = CodeFence::opened_by(opens);
            assert!(fence.is_some(), "{opens}");
            for line in goes_on {
                assert!(!fence.is_some_and(|fence| fence.is_closed_by(line)));
            }
            assert!(fence.is_some_and(|fence| fence.is_closed_by(ends)));
        }
        for line in ["``json", "```a`b", "text ```", ""] {
            assert_eq!(CodeFence::opened_by(line), None, "{line}");
        }
    }

    #[test]
    fn code_in_a_list_loses_the_list_s_white_space_only() {
        let code = |line| CodeFence::opened_by("  ```").map(|fence| fence.code_of(line));
        assert_eq!(code("  let a = 1;"), Some("let a = 1;"));
        assert_eq!(code("    let b = 2;"), Some("  let b = 2;"));
        assert_eq!(code("done"), Some("done"));
        assert_eq!(code(""), Some(""));
    }
}
