//! A model's reasoning, read apart from its answer (`Common/Utils/LLM/ModelReasoning.ts`).
//!
//! A reasoning model thinks before it answers, and a server that does not know the model leaves
//! the thinking in the text: in the model's own tags before the answer, or, when the model's chat
//! template opened the block, up to a `</think>` the reply never opened.

use std::collections::HashMap;

use ou_config::js::is_whitespace;

#[derive(Debug, Clone, Copy)]
struct ReasoningTags {
    open: &'static str,
    close: &'static str,
    case_sensitive: bool,
}

const REASONING_TAGS: &[ReasoningTags] = &[
    ReasoningTags {
        open: "<think>",
        close: "</think>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<thinking>",
        close: "</thinking>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<thought>",
        close: "</thought>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<reasoning>",
        close: "</reasoning>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<reason>",
        close: "</reason>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<seed:think>",
        close: "</seed:think>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<|begin_of_thought|>",
        close: "<|end_of_thought|>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "◁think▷",
        close: "◁/think▷",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "[THINK]",
        close: "[/THINK]",
        case_sensitive: true,
    },
];

/// The one wrapper whose closing tag ends a block the model's chat template
/// opened (Node's `closesTemplateBlock`): only `</think>` is left behind by a
/// template or a reasoning parser.
const TEMPLATE_BLOCK_TAGS: ReasoningTags = REASONING_TAGS[0];

/// The text a wrapper's tags are looked for in: as written for the tags that
/// match only as written, in ASCII lower case for the rest.
fn search_text_for<'a>(tags: ReasoningTags, as_written: &'a str, folded: &'a str) -> &'a str {
    if tags.case_sensitive {
        as_written
    } else {
        folded
    }
}

/// Parsed outcome of stripping reasoning wrappers from a model's text output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelReasoningReading {
    /// Final answer with reasoning blocks removed.
    pub answer: String,
    /// Extracted reasoning text without tags (empty when `had_reasoning == false`).
    pub reasoning: String,
    /// True if any reasoning wrapper was stripped.
    pub had_reasoning: bool,
    /// True if the reply closed a template-opened `</think>` block it never opened.
    pub closed_block_it_never_opened: bool,
    /// True if the reply ended inside an unclosed reasoning block.
    pub ended_inside_reasoning: bool,
}

/// Extracts and strips model reasoning wrappers (`<think>...</think>`, etc.) while
/// ignoring tags that appear inside Markdown code fences, indented code lines,
/// inline backtick spans, or after a backslash escape.
#[derive(Debug, Default)]
pub struct ModelReasoning;

impl ModelReasoning {
    /// Reads `text` and separates the final answer from leading/template reasoning blocks.
    pub fn read(text: &str) -> ModelReasoningReading {
        if text.is_empty() {
            return Self::no_reasoning(text);
        }

        let folded = text.to_ascii_lowercase();
        let mut reasoning_parts: Vec<String> = Vec::new();
        let mut closed_block_it_never_opened = false;
        let mut answer_start = skip_whitespace(text, 0);

        if opening_at(text, &folded, answer_start).is_some() {
            let line_start = line_start_of(text, answer_start);
            if is_indented_code_prefix(&text[line_start..answer_start]) {
                return Self::no_reasoning(text);
            }
        } else {
            let Some(close_at) = find_unopened_close(text, &folded) else {
                return Self::no_reasoning(text);
            };
            reasoning_parts.push(text[..close_at].to_string());
            closed_block_it_never_opened = true;
            answer_start = skip_whitespace(text, close_at + TEMPLATE_BLOCK_TAGS.close.len());
        }

        // Either the reply opens with a block, which the loop reads, or it
        // closed one its template opened: there is a part from here on.
        while let Some(tags) = opening_at(text, &folded, answer_start) {
            let block_start = answer_start + tags.open.len();
            let search = search_text_for(tags, text, &folded);
            match search[block_start..].find(tags.close) {
                None => {
                    reasoning_parts.push(text[block_start..].to_string());
                    return ModelReasoningReading {
                        answer: String::new(),
                        reasoning: join_reasoning(&reasoning_parts),
                        had_reasoning: true,
                        closed_block_it_never_opened,
                        ended_inside_reasoning: true,
                    };
                }
                Some(rel_close) => {
                    let close_at = block_start + rel_close;
                    reasoning_parts.push(text[block_start..close_at].to_string());
                    answer_start = skip_whitespace(text, close_at + tags.close.len());
                }
            }
        }

        ModelReasoningReading {
            answer: text[answer_start..].to_string(),
            reasoning: join_reasoning(&reasoning_parts),
            had_reasoning: true,
            closed_block_it_never_opened,
            ended_inside_reasoning: false,
        }
    }

    /// Convenience helper returning only the answer text without reasoning blocks.
    pub fn remove_from(text: &str) -> String {
        Self::read(text).answer
    }

    fn no_reasoning(text: &str) -> ModelReasoningReading {
        ModelReasoningReading {
            answer: text.to_string(),
            reasoning: String::new(),
            had_reasoning: false,
            closed_block_it_never_opened: false,
            ended_inside_reasoning: false,
        }
    }
}

/// The parts of a reasoning as one text: each trimmed, the empty ones left out.
pub fn join_reasoning(parts: &[String]) -> String {
    parts
        .iter()
        .map(|p| p.trim_matches(is_whitespace))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The position after the JavaScript white space (`\s`) from `pos` on.
fn skip_whitespace(text: &str, mut pos: usize) -> usize {
    for (rel, ch) in text[pos..].char_indices() {
        if !is_whitespace(ch) {
            return pos + rel;
        }
    }
    pos = text.len();
    pos
}

fn line_start_of(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |idx| idx + 1)
}

/// Node's `/^(?: {4}|[ ]{0,3}\t)/`: four spaces, or a tab after at most three.
fn is_indented_code_prefix(prefix: &str) -> bool {
    let spaces = prefix.bytes().take_while(|&b| b == b' ').count();
    spaces >= 4 || prefix.as_bytes().get(spaces) == Some(&b'\t')
}

fn opening_at(as_written: &str, folded: &str, pos: usize) -> Option<ReasoningTags> {
    for &tags in REASONING_TAGS {
        if search_text_for(tags, as_written, folded)
            .get(pos..)?
            .starts_with(tags.open)
        {
            return Some(tags);
        }
    }
    None
}

fn is_escaped(text: &str, offset: usize) -> bool {
    offset > 0 && text.as_bytes().get(offset - 1) == Some(&b'\\')
}

fn is_in_code(ranges: &[(usize, usize)], offset: usize) -> bool {
    let mut low = 0usize;
    let mut high = ranges.len();
    while low < high {
        let mid = low + (high - low) / 2;
        let (start, end) = ranges[mid];
        if offset < start {
            high = mid;
        } else if offset >= end {
            low = mid + 1;
        } else {
            return true;
        }
    }
    false
}

fn parse_fence_run(line: &str) -> Option<(u8, usize, &str)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == first).count();
    if len >= 3 {
        Some((first, len, &trimmed[len..]))
    } else {
        None
    }
}

/// Whether a fence run opens a block: a backtick fence's info string has no
/// backtick in it (CommonMark). A line that does not open one is still read
/// as indented code or for code spans.
fn opens_fence(&(c, _, rest): &(u8, usize, &str)) -> bool {
    c != b'`' || !rest.contains('`')
}

fn find_code_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut open_fence: Option<(u8, usize, usize)> = None;
    let mut line_start = 0usize;
    while line_start <= text.len() {
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |r| line_start + r);
        let line = &text[line_start..line_end];
        let fence = parse_fence_run(line);
        if let Some((fchar, flen, fstart)) = open_fence {
            if let Some((c, len, rest)) = fence {
                if c == fchar && len >= flen && rest.chars().all(is_whitespace) {
                    ranges.push((fstart, line_end));
                    open_fence = None;
                }
            }
        } else if let Some((c, len, _)) = fence.filter(opens_fence) {
            open_fence = Some((c, len, line_start));
        } else if is_indented_code_prefix(line) {
            ranges.push((line_start, line_end));
        } else {
            add_line_code_spans(line, line_start, &mut ranges);
        }
        if line_end == text.len() {
            break;
        }
        line_start = line_end + 1;
    }
    if let Some((_, _, fstart)) = open_fence {
        ranges.push((fstart, text.len()));
    }
    ranges
}

/// The code spans of one line, as CommonMark pairs them: a run of backticks opens one that the
/// next run of the same length on the line closes.
fn add_line_code_spans(line: &str, line_start: usize, ranges: &mut Vec<(usize, usize)>) {
    if !line.contains('`') {
        return;
    }
    let bytes = line.as_bytes();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            runs.push((start, i - start));
        } else {
            i += 1;
        }
    }
    // For each run, the next one of the same length, found from the end: one pass over the line,
    // however many runs it holds.
    let mut last_by_length: HashMap<usize, usize> = HashMap::new();
    let mut closers: Vec<Option<usize>> = runs
        .iter()
        .enumerate()
        .rev()
        .map(|(index, &(_, length))| last_by_length.insert(length, index))
        .collect();
    closers.reverse();
    let mut idx = 0usize;
    while idx < runs.len() {
        let Some(closer) = closers[idx] else {
            idx += 1;
            continue;
        };
        let (closing, length) = runs[closer];
        ranges.push((line_start + runs[idx].0, line_start + closing + length));
        idx = closer + 1;
    }
}

/// Where a `</think>` the reply never opened is, outside code: the first one
/// outside code, if no `<think>` outside code comes before it.
fn find_unopened_close(as_written: &str, folded: &str) -> Option<usize> {
    let tags = TEMPLATE_BLOCK_TAGS;
    let search = search_text_for(tags, as_written, folded);
    let mut close_at = search.find(tags.close)?;
    // Where the code is matters only to a text that closes a block at all.
    let code = find_code_ranges(as_written);
    let is_a_tag = |offset: usize| !is_escaped(as_written, offset) && !is_in_code(&code, offset);
    while !is_a_tag(close_at) {
        let next = close_at + tags.close.len();
        close_at = next + search[next..].find(tags.close)?;
    }
    let opened_before = search[..close_at]
        .match_indices(tags.open)
        .any(|(open_at, _)| is_a_tag(open_at));
    (!opened_before).then_some(close_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_is_read_apart_from_the_answer() {
        for (text, reasoning, answer) in [
            (
                "<think>step 1</think>\n<thought>step 2</thought>\nFinal answer",
                "step 1\n\nstep 2",
                "Final answer",
            ),
            ("<think>still thinking", "still thinking", ""),
            (
                "template reasoning</think> Answer here",
                "template reasoning",
                "Answer here",
            ),
        ] {
            let reading = ModelReasoning::read(text);
            assert!(reading.had_reasoning, "{text}");
            assert_eq!(reading.reasoning, reasoning);
            assert_eq!(reading.answer, answer);
        }
        // An escaped tag, and one in a code span, is what the answer says.
        let text = r"not reasoning \</think> `</think>` plain";
        let reading = ModelReasoning::read(text);
        assert!(!reading.had_reasoning);
        assert_eq!(reading.answer, text);
    }
}
