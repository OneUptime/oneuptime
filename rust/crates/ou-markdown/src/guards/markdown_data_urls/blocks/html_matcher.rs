//! HTML block and tag matcher for `MarkdownDataUrls`.

use super::is_whitespace;
use std::collections::HashMap;

/// Forward-only cached substring search (`ForwardSearch` in Node).
struct ForwardSearch<'a> {
    text: &'a str,
    needle: &'static str,
    searched_from: Option<usize>,
    found: Option<usize>,
}

impl<'a> ForwardSearch<'a> {
    const fn new(text: &'a str, needle: &'static str) -> Self {
        Self {
            text,
            needle,
            searched_from: None,
            found: None,
        }
    }

    fn next(&mut self, from: usize) -> Option<usize> {
        if let Some(sf) = self.searched_from {
            if from >= sf && self.found.is_none_or(|f| from <= f) {
                return self.found;
            }
        }
        self.searched_from = Some(from);
        self.found = self
            .text
            .get(from..)
            .and_then(|s| s.find(self.needle).map(|rel| from + rel));
        self.found
    }
}

/// Linear-time CommonMark raw HTML tag/comment/PI/declaration/CDATA matcher.
pub(in super::super) struct HtmlMatcher<'a> {
    text: &'a str,
    limit: usize,
    comment_end: ForwardSearch<'a>,
    instruction_end: ForwardSearch<'a>,
    declaration_end: ForwardSearch<'a>,
    cdata_end: ForwardSearch<'a>,
    closing_quotes: HashMap<usize, Option<usize>>,
}

impl<'a> HtmlMatcher<'a> {
    pub(in super::super) fn new(text: &'a str, limit: usize) -> Self {
        Self {
            text,
            limit,
            comment_end: ForwardSearch::new(text, "-->"),
            instruction_end: ForwardSearch::new(text, "?>"),
            declaration_end: ForwardSearch::new(text, ">"),
            cdata_end: ForwardSearch::new(text, "]]>"),
            closing_quotes: HashMap::new(),
        }
    }

    fn byte(&self, pos: usize) -> Option<u8> {
        (pos < self.limit).then(|| self.text.as_bytes()[pos])
    }

    fn within(&self, found: Option<usize>, len: usize) -> Option<usize> {
        found.filter(|&f| f + len <= self.limit).map(|f| f + len)
    }

    pub(in super::super) fn match_at(&mut self, pos: usize) -> Option<usize> {
        let next = self.byte(pos + 1)?;
        if next.is_ascii_alphabetic() {
            return self.match_open_tag(pos);
        }
        if next == b'/' {
            return self.match_closing_tag(pos);
        }
        if next == b'?' {
            let found = self.instruction_end.next(pos + 2);
            return self.within(found, 2);
        }
        if next != b'!' {
            return None;
        }
        let rest = &self.text[pos..self.limit];
        if rest.starts_with("<!--") {
            if rest.starts_with("<!-->") {
                return self.within(Some(pos + 4), 1);
            }
            if rest.starts_with("<!--->") {
                return self.within(Some(pos + 5), 1);
            }
            let found = self.comment_end.next(pos + 4);
            return self.within(found, 3);
        }
        if rest.starts_with("<![CDATA[") {
            let found = self.cdata_end.next(pos + 9);
            return self.within(found, 3);
        }
        if self.byte(pos + 2).is_some_and(|b| b.is_ascii_alphabetic()) {
            let found = self.declaration_end.next(pos + 2);
            return self.within(found, 1);
        }
        None
    }

    pub(super) fn match_open_tag(&mut self, pos: usize) -> Option<usize> {
        let mut idx = self.skip_tag_name(pos + 1);
        if idx == pos + 1 {
            return None;
        }
        loop {
            let after_ws = self.skip_whitespace(idx);
            if after_ws == idx
                || !self
                    .byte(after_ws)
                    .is_some_and(Self::is_attribute_name_start)
            {
                idx = after_ws;
                break;
            }
            idx = self.skip_attribute_name(after_ws);
            let before_eq = self.skip_whitespace(idx);
            if self.byte(before_eq) != Some(b'=') {
                continue;
            }
            let val_start = self.skip_whitespace(before_eq + 1);
            idx = self.skip_attribute_value(val_start)?;
        }
        if self.byte(idx) == Some(b'/') {
            idx += 1;
        }
        (self.byte(idx) == Some(b'>')).then_some(idx + 1)
    }

    pub(super) fn match_closing_tag(&self, pos: usize) -> Option<usize> {
        let name_end = self.skip_tag_name(pos + 2);
        if name_end == pos + 2 {
            return None;
        }
        let idx = self.skip_whitespace(name_end);
        (self.byte(idx) == Some(b'>')).then_some(idx + 1)
    }

    pub(super) fn tag_name_end(&self, pos: usize) -> usize {
        self.skip_tag_name(pos)
    }

    fn skip_tag_name(&self, pos: usize) -> usize {
        if !self.byte(pos).is_some_and(|b| b.is_ascii_alphabetic()) {
            return pos;
        }
        let mut idx = pos + 1;
        while self
            .byte(idx)
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            idx += 1;
        }
        idx
    }

    const fn is_attribute_name_start(b: u8) -> bool {
        b.is_ascii_alphabetic() || b == b'_' || b == b':'
    }

    fn skip_attribute_name(&self, pos: usize) -> usize {
        let mut idx = pos + 1;
        while self
            .byte(idx)
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
        {
            idx += 1;
        }
        idx
    }

    fn skip_attribute_value(&mut self, pos: usize) -> Option<usize> {
        let quote = self.byte(pos)?;
        if quote == b'"' || quote == b'\'' {
            let closing = if let Some(&cached) = self.closing_quotes.get(&pos) {
                cached
            } else {
                let found = self
                    .text
                    .get(pos + 1..)
                    .and_then(|s| s.find(char::from(quote)).map(|rel| pos + 1 + rel));
                self.closing_quotes.insert(pos, found);
                found
            };
            return closing.filter(|&c| c < self.limit).map(|c| c + 1);
        }

        let mut idx = pos;
        while let Some(b) = self.byte(idx) {
            if is_whitespace(b) || matches!(b, b'"' | b'\'' | b'=' | b'<' | b'>' | b'`') {
                break;
            }
            idx += 1;
        }
        (idx > pos).then_some(idx)
    }

    fn skip_whitespace(&self, mut pos: usize) -> usize {
        while self.byte(pos).is_some_and(is_whitespace) {
            pos += 1;
        }
        pos
    }
}
