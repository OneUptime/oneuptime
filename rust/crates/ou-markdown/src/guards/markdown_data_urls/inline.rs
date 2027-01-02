//! Linear-time CommonMark inline scanner and plain-text extractor for
//! `MarkdownDataUrls`.

use super::blocks::{
    is_ascii_punctuation, is_valid_label, normalize_label, scan_destination, scan_link_label,
    skip_spaces_tabs_and_one_lf, unescape_backslashes, Definition, HtmlMatcher, TitleScanner,
};
use super::{is_data_url, MAX_DATA_URL_USE_TEXT_LENGTH};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AtomKind {
    CodeSpan,
    Html,
    Autolink,
    Link,
    Image,
}

pub(super) struct Atom {
    pub(super) kind: AtomKind,
    pub(super) start: usize,
    pub(super) end: usize,
    inner_start: usize,
    inner_end: usize,
    /// Its address; nothing for that of a definition that is no `data:` URL.
    pub(super) url: String,
    plain_text: Option<String>,
}

struct Opener {
    position: usize,
    is_image: bool,
}

pub(super) struct InlineScanner<'a> {
    text: &'a str,
    definitions: &'a HashMap<String, Definition>,
    /// What the `data:` URLs of definitions may still come to where they are used.
    room: &'a mut usize,
    pub(super) atoms: Vec<Atom>,
    openers: Vec<Opener>,
    inactive_below: usize,
    titles: TitleScanner<'a>,
    html: HtmlMatcher<'a>,
    backtick_runs: Option<HashMap<usize, Vec<usize>>>,
    backtick_run_cursors: HashMap<usize, usize>,
}

impl<'a> InlineScanner<'a> {
    pub(super) fn new(
        text: &'a str,
        definitions: &'a HashMap<String, Definition>,
        room: &'a mut usize,
    ) -> Self {
        Self {
            text,
            definitions,
            room,
            atoms: Vec::new(),
            openers: Vec::new(),
            inactive_below: 0,
            titles: TitleScanner::new(text),
            html: HtmlMatcher::new(text, text.len()),
            backtick_runs: None,
            backtick_run_cursors: HashMap::new(),
        }
    }

    pub(super) fn scan(&mut self, start: usize) {
        let bytes = self.text.as_bytes();
        let mut pos = start;

        while pos < bytes.len() {
            let Some(rel) = bytes[pos..]
                .iter()
                .position(|&b| matches!(b, b'\\' | b'`' | b'<' | b'!' | b'[' | b']'))
            else {
                break;
            };
            pos += rel;

            match bytes[pos] {
                b'\\' => {
                    pos += if pos + 1 < bytes.len() && is_ascii_punctuation(bytes[pos + 1]) {
                        2
                    } else {
                        1
                    };
                }
                b'`' => pos = self.read_backticks(pos),
                b'<' => pos = self.read_angle_bracket(pos),
                b'!' => {
                    if bytes.get(pos + 1) == Some(&b'[') {
                        self.openers.push(Opener {
                            position: pos,
                            is_image: true,
                        });
                        pos += 2;
                    } else {
                        pos += 1;
                    }
                }
                b'[' => {
                    self.openers.push(Opener {
                        position: pos,
                        is_image: false,
                    });
                    pos += 1;
                }
                _ => pos = self.read_closing_bracket(pos),
            }
        }

        self.atoms.sort_by_key(|a| a.start);
    }

    fn read_backticks(&mut self, pos: usize) -> usize {
        let bytes = self.text.as_bytes();
        let mut run_end = pos;
        while run_end < bytes.len() && bytes[run_end] == b'`' {
            run_end += 1;
        }
        let len = run_end - pos;
        let Some(closer) = self.find_backtick_run(len, run_end) else {
            return run_end;
        };
        self.atoms.push(Atom {
            kind: AtomKind::CodeSpan,
            start: pos,
            end: closer + len,
            inner_start: run_end,
            inner_end: closer,
            url: String::new(),
            plain_text: None,
        });
        closer + len
    }

    fn find_backtick_run(&mut self, len: usize, from: usize) -> Option<usize> {
        let runs_map = self.backtick_runs.get_or_insert_with(|| {
            let bytes = self.text.as_bytes();
            let mut map: HashMap<usize, Vec<usize>> = HashMap::new();
            let mut i = 0usize;
            while i < bytes.len() {
                if bytes[i] != b'`' {
                    i += 1;
                    continue;
                }
                let mut end = i;
                while end < bytes.len() && bytes[end] == b'`' {
                    end += 1;
                }
                map.entry(end - i).or_default().push(i);
                i = end;
            }
            map
        });

        let runs = runs_map.get(&len)?;
        let cursor = self.backtick_run_cursors.entry(len).or_insert(0);
        while *cursor < runs.len() && runs[*cursor] < from {
            *cursor += 1;
        }
        runs.get(*cursor).copied()
    }

    fn read_angle_bracket(&mut self, pos: usize) -> usize {
        if let Some(end) = self.match_uri_autolink(pos) {
            self.atoms.push(Atom {
                kind: AtomKind::Autolink,
                start: pos,
                end,
                inner_start: pos + 1,
                inner_end: end - 1,
                url: self.text[pos + 1..end - 1].to_owned(),
                plain_text: None,
            });
            return end;
        }
        if let Some(end) = self.match_email_autolink(pos) {
            self.atoms.push(Atom {
                kind: AtomKind::Autolink,
                start: pos,
                end,
                inner_start: pos + 1,
                inner_end: end - 1,
                url: format!("mailto:{}", &self.text[pos + 1..end - 1]),
                plain_text: None,
            });
            return end;
        }
        if let Some(end) = self.html.match_at(pos) {
            self.atoms.push(Atom {
                kind: AtomKind::Html,
                start: pos,
                end,
                inner_start: pos,
                inner_end: end,
                url: String::new(),
                plain_text: None,
            });
            return end;
        }
        pos + 1
    }

    fn match_uri_autolink(&self, pos: usize) -> Option<usize> {
        let bytes = self.text.as_bytes();
        let mut idx = pos + 1;
        if !bytes.get(idx).is_some_and(u8::is_ascii_alphabetic) {
            return None;
        }
        idx += 1;
        while idx < bytes.len() && idx - pos - 1 < 33 {
            let b = bytes[idx];
            if b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-') {
                idx += 1;
            } else {
                break;
            }
        }
        let scheme_len = idx - pos - 1;
        if !(2..=32).contains(&scheme_len) || bytes.get(idx) != Some(&b':') {
            return None;
        }
        idx += 1;
        while idx < bytes.len() {
            let b = bytes[idx];
            if b == b'>' {
                return Some(idx + 1);
            }
            if b <= b' ' || b == b'<' || b == 0x7f {
                return None;
            }
            idx += 1;
        }
        None
    }

    fn match_email_autolink(&self, pos: usize) -> Option<usize> {
        let bytes = self.text.as_bytes();
        let mut idx = pos + 1;
        let local_start = idx;
        while idx < bytes.len() && is_email_local_byte(bytes[idx]) {
            idx += 1;
        }
        if idx == local_start || bytes.get(idx) != Some(&b'@') {
            return None;
        }
        idx += 1;
        // One or more dot-separated labels: [a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?
        loop {
            let label_start = idx;
            if !bytes.get(idx).is_some_and(u8::is_ascii_alphanumeric) {
                return None;
            }
            while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'-') {
                idx += 1;
            }
            let label_len = idx - label_start;
            if label_len > 63 || bytes[idx - 1] == b'-' {
                return None;
            }
            if bytes.get(idx) == Some(&b'.') {
                idx += 1;
                continue;
            }
            return (bytes.get(idx) == Some(&b'>')).then_some(idx + 1);
        }
    }

    fn read_closing_bracket(&mut self, pos: usize) -> usize {
        let Some(opener_idx) = self.openers.len().checked_sub(1) else {
            return pos + 1;
        };
        let opener = Opener {
            position: self.openers[opener_idx].position,
            is_image: self.openers[opener_idx].is_image,
        };
        if !opener.is_image && opener_idx < self.inactive_below {
            self.remove_top_opener();
            return pos + 1;
        }

        let bytes = self.text.as_bytes();
        let text_start = opener.position + if opener.is_image { 2 } else { 1 };
        let mut resolved: Option<(usize, String)> = None;

        if bytes.get(pos + 1) == Some(&b'(') {
            resolved = self.read_inline_destination(pos + 2);
        }

        if resolved.is_none() && !self.definitions.is_empty() {
            let mut label_start = text_start;
            let mut label_end = pos;
            let mut ref_end = pos + 1;
            let mut is_ref = true;

            if bytes.get(pos + 1) == Some(&b'[') {
                if let Some(scanned) = scan_link_label(self.text, pos + 1) {
                    if scanned.content_end == scanned.content_start {
                        ref_end = scanned.end;
                    } else if is_valid_label(self.text, scanned.content_start, scanned.content_end)
                    {
                        label_start = scanned.content_start;
                        label_end = scanned.content_end;
                        ref_end = scanned.end;
                    } else {
                        is_ref = false;
                    }
                } else {
                    is_ref = false;
                }
            }

            if is_ref && is_valid_label(self.text, label_start, label_end) {
                let norm = normalize_label(&self.text[label_start..label_end]);
                if let Some(def) = self.definitions.get(&norm) {
                    resolved = self.url_of(def).map(|url| (ref_end, url));
                }
            }
        }

        let Some((end, url)) = resolved else {
            self.remove_top_opener();
            return pos + 1;
        };

        self.atoms.push(Atom {
            kind: if opener.is_image {
                AtomKind::Image
            } else {
                AtomKind::Link
            },
            start: opener.position,
            end,
            inner_start: text_start,
            inner_end: pos,
            url,
            plain_text: None,
        });

        self.remove_top_opener();
        if !opener.is_image {
            self.inactive_below = self.openers.len();
        }
        end
    }

    /// The address of a use of `definition`, if it is a `data:` URL: none where there is no more
    /// room for it, and the use is text as of a label that nothing defines.
    fn url_of(&mut self, definition: &Definition) -> Option<String> {
        if !is_data_url(&definition.url) {
            return Some(String::new());
        }
        *self.room = self.room.checked_sub(definition.url.len())?;
        Some(definition.url.clone())
    }

    fn remove_top_opener(&mut self) {
        self.openers.pop();
        self.inactive_below = self.inactive_below.min(self.openers.len());
    }

    fn read_inline_destination(&mut self, pos: usize) -> Option<(usize, String)> {
        let bytes = self.text.as_bytes();
        let dest_start = skip_spaces_tabs_and_one_lf(bytes, pos);
        if bytes.get(dest_start) == Some(&b')') {
            return Some((dest_start + 1, String::new()));
        }
        let dest = scan_destination(self.text, dest_start)?;
        let after_dest = skip_spaces_tabs_and_one_lf(bytes, dest.end);

        if after_dest > dest.end {
            if let Some(title_end) = self.titles.scan(after_dest) {
                let close = skip_spaces_tabs_and_one_lf(bytes, title_end);
                if bytes.get(close) == Some(&b')') {
                    return Some((close + 1, dest.url));
                }
            }
        }
        if bytes.get(after_dest) == Some(&b')') {
            return Some((after_dest + 1, dest.url));
        }
        None
    }
}

const fn is_email_local_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'.' | b'!'
                | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'/'
                | b'='
                | b'?'
                | b'^'
                | b'_'
                | b'`'
                | b'{'
                | b'|'
                | b'}'
                | b'~'
                | b'-'
        )
}

/// How deep the images and links in one another are read for their words. Each is a step of the
/// stack, and a message may nest as many as it has room for.
const MAX_NESTED_TEXTS: usize = 32;

/// Memoized plain-text extractor for images and links (`PlainText` in Node).
pub(super) struct PlainText<'a> {
    text: &'a str,
    atoms: &'a mut [Atom],
}

impl<'a> PlainText<'a> {
    pub(super) fn new(text: &'a str, atoms: &'a mut [Atom]) -> Self {
        Self { text, atoms }
    }

    pub(super) fn len(&self) -> usize {
        self.atoms.len()
    }

    pub(super) fn atom_summary(&self, idx: usize) -> (AtomKind, usize, usize, &str) {
        let atom = &self.atoms[idx];
        (atom.kind, atom.start, atom.end, &atom.url)
    }

    pub(super) fn of(&mut self, idx: usize) -> String {
        self.read(idx, MAX_NESTED_TEXTS)
    }

    /// The words of the atom at `idx` and of those in it, `levels` deep: nothing for one past them.
    fn read(&mut self, idx: usize, levels: usize) -> String {
        if let Some(cached) = &self.atoms[idx].plain_text {
            return cached.clone();
        }
        let Some(levels_inside) = levels.checked_sub(1) else {
            return String::new();
        };
        let inner_start = self.atoms[idx].inner_start;
        let inner_end = self.atoms[idx].inner_end;
        let computed = self.between(inner_start, inner_end, levels_inside);
        self.atoms[idx].plain_text = Some(computed.clone());
        computed
    }

    fn between(&mut self, start: usize, end: usize, levels: usize) -> String {
        let mut result = String::new();
        let mut result_utf16 = 0usize;
        let mut pos = start;
        let mut atom_idx = self.first_atom_at_or_after(pos);

        while pos < end && result_utf16 < MAX_DATA_URL_USE_TEXT_LENGTH {
            let next_atom = self.atoms.get(atom_idx).filter(|a| a.start < end);
            let stop = next_atom.map_or(end, |a| a.start);

            let piece = unescape_backslashes(&self.text[pos..stop]);
            result_utf16 += crate::fit::utf16_len(&piece);
            result.push_str(&piece);

            let Some(atom_start) = next_atom.map(|a| a.start) else {
                break;
            };
            let _ = atom_start;
            let kind = self.atoms[atom_idx].kind;
            let atom_end = self.atoms[atom_idx].end;
            let inner_start = self.atoms[atom_idx].inner_start;
            let inner_end = self.atoms[atom_idx].inner_end;

            let added: String = match kind {
                AtomKind::CodeSpan => self.text[inner_start..inner_end].to_owned(),
                AtomKind::Html => self.text[self.atoms[atom_idx].start..atom_end].to_owned(),
                AtomKind::Autolink => {
                    if !is_data_url(&self.atoms[atom_idx].url) {
                        self.text[inner_start..inner_end].to_owned()
                    } else {
                        String::new()
                    }
                }
                AtomKind::Link | AtomKind::Image => self.read(atom_idx, levels),
            };
            result_utf16 += crate::fit::utf16_len(&added);
            result.push_str(&added);

            pos = atom_end;
            atom_idx = self.first_atom_at_or_after(pos);
        }

        // Collapse `[ \t\r\n]+` to " ", trim JS whitespace, truncate to MAX_DATA_URL_USE_TEXT_LENGTH UTF-16 units.
        let mut collapsed = String::with_capacity(result.len());
        let mut in_ws = false;
        for ch in result.chars() {
            if matches!(ch, ' ' | '\t' | '\r' | '\n') {
                if !in_ws {
                    collapsed.push(' ');
                    in_ws = true;
                }
            } else {
                in_ws = false;
                collapsed.push(ch);
            }
        }
        let trimmed = ou_config::js::trim(&collapsed);
        let mut units = 0usize;
        for (byte_idx, ch) in trimmed.char_indices() {
            let len = ch.len_utf16();
            if units + len > MAX_DATA_URL_USE_TEXT_LENGTH {
                return trimmed[..byte_idx].to_owned();
            }
            units += len;
        }
        trimmed.to_owned()
    }

    fn first_atom_at_or_after(&self, pos: usize) -> usize {
        self.atoms.partition_point(|a| a.start < pos)
    }
}
