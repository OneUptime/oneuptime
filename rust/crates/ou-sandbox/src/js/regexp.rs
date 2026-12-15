//! Linear-time ReDoS-safe ECMAScript `RegExp` engine backed by `regex-automata`.

use crate::error::SandboxError;
use crate::js::utf16::{byte_to_utf16, utf16_len, utf16_to_byte_floor};
use crate::js::value::JsValue;
use regex_automata::meta::{Builder, Config, Regex};
use regex_automata::Input;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Maximum compiled NFA/DFA memory budget per regular expression (2 MiB).
const REGEX_SIZE_LIMIT: usize = 2 * 1024 * 1024;

/// Compiled JavaScript regular expression object.
pub struct JsRegExp {
    /// Original pattern source (`re.source`).
    pub source: String,
    /// Canonical sorted flags string (`re.flags`).
    pub flags: String,
    /// `g` flag (`re.global`).
    pub global: bool,
    /// `i` flag (`re.ignoreCase`).
    pub ignore_case: bool,
    /// `m` flag (`re.multiline`).
    pub multiline: bool,
    /// `s` flag (`re.dotAll`).
    pub dot_all: bool,
    /// `u` flag (`re.unicode`).
    pub unicode: bool,
    /// `y` flag (`re.sticky`).
    pub sticky: bool,
    /// Mutable `re.lastIndex` in UTF-16 code units.
    pub last_index: AtomicUsize,
    /// Compiled linear-time `regex-automata` matcher.
    regex: Regex,
    /// Named capture group names mapped to their group index.
    named_groups: Vec<(String, usize)>,
}

impl fmt::Debug for JsRegExp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}/{}", self.source, self.flags)
    }
}

/// Outcome of a single regular expression match.
#[derive(Debug, Clone)]
pub struct RegExpMatch {
    /// Byte start offset in the input string.
    pub byte_start: usize,
    /// Byte end offset in the input string.
    pub byte_end: usize,
    /// UTF-16 start index (`match.index`).
    pub utf16_index: usize,
    /// Capture slots (`slot[0]` is full match, `slot[1..]` are captures).
    pub groups: Vec<Option<String>>,
    /// Named capture groups (`match.groups`), if the regex defined any.
    pub named_groups: Option<BTreeMap<String, JsValue>>,
}

impl JsRegExp {
    /// Compiles a JavaScript regular expression from `pattern` and `flags`.
    pub fn compile(pattern: &str, raw_flags: &str) -> Result<Arc<Self>, SandboxError> {
        let mut global = false;
        let mut ignore_case = false;
        let mut multiline = false;
        let mut dot_all = false;
        let mut unicode = false;
        let mut sticky = false;
        let mut has_indices = false;
        let mut unicode_sets = false;

        for ch in raw_flags.chars() {
            let slot = match ch {
                'd' => &mut has_indices,
                'g' => &mut global,
                'i' => &mut ignore_case,
                'm' => &mut multiline,
                's' => &mut dot_all,
                'u' => &mut unicode,
                'v' => &mut unicode_sets,
                'y' => &mut sticky,
                _ => {
                    return Err(SandboxError::SyntaxError(format!(
                        "Invalid flags supplied to RegExp constructor '{raw_flags}'"
                    )));
                }
            };
            if *slot {
                return Err(SandboxError::SyntaxError(format!(
                    "Invalid flags supplied to RegExp constructor '{raw_flags}'"
                )));
            }
            *slot = true;
        }
        if unicode && unicode_sets {
            return Err(SandboxError::SyntaxError(format!(
                "Invalid flags supplied to RegExp constructor '{raw_flags}'"
            )));
        }

        // Canonical ES flag order: d g i m s u v y
        let mut flags = String::new();
        for (flag, on) in [
            ('d', has_indices),
            ('g', global),
            ('i', ignore_case),
            ('m', multiline),
            ('s', dot_all),
            ('u', unicode),
            ('v', unicode_sets),
            ('y', sticky),
        ] {
            if on {
                flags.push(flag);
            }
        }

        let source = if pattern.is_empty() {
            "(?:)".to_string()
        } else {
            pattern.to_string()
        };

        let translated = translate_js_pattern(pattern, ignore_case, multiline, dot_all)?;
        let config = Config::new()
            .nfa_size_limit(Some(REGEX_SIZE_LIMIT))
            .dfa_size_limit(Some(REGEX_SIZE_LIMIT))
            .hybrid_cache_capacity(REGEX_SIZE_LIMIT);
        let regex = Builder::new()
            .configure(config)
            .build(&translated)
            .map_err(|err| {
                SandboxError::SyntaxError(format!(
                    "Invalid regular expression: /{source}/{flags}: {err}"
                ))
            })?;

        let group_info = regex.group_info();
        let pid = regex_automata::PatternID::ZERO;
        let mut named_groups = Vec::new();
        for (idx, name_opt) in group_info.pattern_names(pid).enumerate() {
            if let Some(name) = name_opt {
                named_groups.push((name.to_string(), idx));
            }
        }

        Ok(Arc::new(Self {
            source,
            flags,
            global,
            ignore_case,
            multiline,
            dot_all,
            unicode,
            sticky,
            last_index: AtomicUsize::new(0),
            regex,
            named_groups,
        }))
    }

    /// Formats `/source/flags` (`RegExp.prototype.toString`).
    pub fn to_js_string(&self) -> String {
        format!("/{}/{}", self.source, self.flags)
    }

    /// Reads `lastIndex`.
    pub fn get_last_index(&self) -> usize {
        self.last_index.load(Ordering::Relaxed)
    }

    /// Updates `lastIndex`.
    pub fn set_last_index(&self, idx: usize) {
        self.last_index.store(idx, Ordering::Relaxed);
    }

    /// Executes `re.exec(text)` updating `lastIndex` when `g` or `y` is set.
    pub fn exec(&self, text: &str) -> Option<RegExpMatch> {
        let use_last_index = self.global || self.sticky;
        let text_u16_len = utf16_len(text);
        let start_u16 = if use_last_index {
            self.get_last_index()
        } else {
            0
        };
        if start_u16 > text_u16_len {
            if use_last_index {
                self.set_last_index(0);
            }
            return None;
        }
        let start_byte = utf16_to_byte_floor(text, start_u16);
        let found = self.match_at(text, start_byte, self.sticky);
        match found {
            Some(m) => {
                if use_last_index {
                    self.set_last_index(byte_to_utf16(text, m.byte_end));
                }
                Some(m)
            }
            None => {
                if use_last_index {
                    self.set_last_index(0);
                }
                None
            }
        }
    }

    /// Executes `re.test(text)`.
    pub fn test(&self, text: &str) -> bool {
        self.exec(text).is_some()
    }

    /// Matches starting at `byte_offset`, optionally anchored (`sticky`).
    pub fn match_at(&self, text: &str, byte_offset: usize, anchored: bool) -> Option<RegExpMatch> {
        if byte_offset > text.len() {
            return None;
        }
        let mut input = Input::new(text).range(byte_offset..text.len());
        if anchored {
            input = input.anchored(regex_automata::Anchored::Yes);
        }
        let mut caps = self.regex.create_captures();
        self.regex.captures(input, &mut caps);
        let full = caps.get_match()?;
        let byte_start = full.start();
        let byte_end = full.end();
        let utf16_index = byte_to_utf16(text, byte_start);

        let group_count = caps.group_len();
        let mut groups = Vec::with_capacity(group_count);
        for i in 0..group_count {
            groups.push(caps.get_group(i).map(|s| text[s.start..s.end].to_string()));
        }

        let named_groups = if self.named_groups.is_empty() {
            None
        } else {
            let mut map = BTreeMap::new();
            for (name, idx) in &self.named_groups {
                let val = caps.get_group(*idx).map_or(JsValue::Undefined, |s| {
                    JsValue::string(&text[s.start..s.end])
                });
                map.insert(name.clone(), val);
            }
            Some(map)
        };

        Some(RegExpMatch {
            byte_start,
            byte_end,
            utf16_index,
            groups,
            named_groups,
        })
    }

    /// Finds every non-overlapping match in `text` (used by `match(/.../g)`,
    /// `matchAll`, `replace(/.../g, ...)`, `replaceAll`, and `split`).
    pub fn find_all(&self, text: &str) -> Vec<RegExpMatch> {
        let mut matches = Vec::new();
        let mut byte_pos = 0usize;
        while byte_pos <= text.len() {
            let Some(m) = self.match_at(text, byte_pos, self.sticky) else {
                break;
            };
            let next_pos = if m.byte_end > m.byte_start {
                m.byte_end
            } else {
                // Zero-length match: advance by one character to guarantee termination.
                match text[m.byte_end..].chars().next() {
                    Some(ch) => m.byte_end + ch.len_utf8(),
                    None => {
                        matches.push(m);
                        break;
                    }
                }
            };
            matches.push(m);
            byte_pos = next_pos;
        }
        matches
    }
}

/// Expands an ECMAScript `String.prototype.replace` replacement template (`$$`,
/// `$&`, `` $` ``, `$'`, `$1`..`$99`, `$<name>`).
pub fn expand_replacement(template: &str, text: &str, m: &RegExpMatch) -> String {
    let mut out = String::with_capacity(template.len());
    let bytes = template.as_bytes();
    let mut i = 0usize;
    let matched = &text[m.byte_start..m.byte_end];
    while i < bytes.len() {
        if bytes[i] != b'$' || i + 1 >= bytes.len() {
            let ch = template[i..].chars().next().unwrap_or_default();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        match bytes[i + 1] {
            b'$' => {
                out.push('$');
                i += 2;
            }
            b'&' => {
                out.push_str(matched);
                i += 2;
            }
            b'`' => {
                out.push_str(&text[..m.byte_start]);
                i += 2;
            }
            b'\'' => {
                out.push_str(&text[m.byte_end..]);
                i += 2;
            }
            b'<' => {
                if let (Some(named), Some(close)) = (&m.named_groups, template[i + 2..].find('>')) {
                    let name = &template[i + 2..i + 2 + close];
                    if let Some(JsValue::String(val)) = named.get(name) {
                        out.push_str(val.as_str());
                    }
                    i = i + 2 + close + 1;
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            d @ b'0'..=b'9' => {
                let first = (d - b'0') as usize;
                let max_group = m.groups.len().saturating_sub(1);
                let (idx, consumed) = if i + 2 < bytes.len() && bytes[i + 2].is_ascii_digit() {
                    let two = first * 10 + (bytes[i + 2] - b'0') as usize;
                    if two >= 1 && two <= max_group {
                        (Some(two), 3)
                    } else if first >= 1 && first <= max_group {
                        (Some(first), 2)
                    } else {
                        (None, 1)
                    }
                } else if first >= 1 && first <= max_group {
                    (Some(first), 2)
                } else {
                    (None, 1)
                };
                if let Some(idx) = idx {
                    if let Some(Some(cap)) = m.groups.get(idx) {
                        out.push_str(cap);
                    }
                    i += consumed;
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    out
}

/// Translates ECMAScript regex syntax into Rust `regex-syntax` accepted by
/// `regex-automata::meta::Regex`.
fn translate_js_pattern(
    pattern: &str,
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
) -> Result<String, SandboxError> {
    let mut out = String::with_capacity(pattern.len() + 16);
    if ignore_case || multiline || dot_all {
        out.push_str("(?");
        if ignore_case {
            out.push('i');
        }
        if multiline {
            out.push('m');
        }
        if dot_all {
            out.push('s');
        }
        out.push(')');
    }

    let bytes = pattern.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut in_class = false;

    while i < len {
        let b = bytes[i];
        if b == b'\\' && i + 1 < len {
            let next = bytes[i + 1];
            match next {
                b'/' => {
                    out.push('/');
                    i += 2;
                }
                b'0' if i + 2 >= len || !bytes[i + 2].is_ascii_digit() => {
                    out.push_str("\\x00");
                    i += 2;
                }
                b'c' if i + 2 < len && bytes[i + 2].is_ascii_alphabetic() => {
                    let ctrl = bytes[i + 2] % 32;
                    out.push_str(&format!("\\x{ctrl:02x}"));
                    i += 3;
                }
                b'u' => {
                    if i + 2 < len && bytes[i + 2] == b'{' {
                        if let Some(rel_end) = pattern[i + 3..].find('}') {
                            out.push_str(&pattern[i..=i + 3 + rel_end]);
                            i = i + 3 + rel_end + 1;
                            continue;
                        }
                    } else if i + 6 <= len && bytes[i + 2..i + 6].iter().all(u8::is_ascii_hexdigit)
                    {
                        let hex_hi = &pattern[i + 2..i + 6];
                        if let Ok(hi) = u32::from_str_radix(hex_hi, 16) {
                            // Combine UTF-16 surrogate pair escapes `\uD83D\uDE00`.
                            if (0xD800..0xDC00).contains(&hi)
                                && i + 12 <= len
                                && &bytes[i + 6..i + 8] == b"\\u"
                                && bytes[i + 8..i + 12].iter().all(u8::is_ascii_hexdigit)
                            {
                                if let Ok(lo) = u32::from_str_radix(&pattern[i + 8..i + 12], 16) {
                                    if (0xDC00..0xE000).contains(&lo) {
                                        let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                                        out.push_str(&format!("\\u{{{cp:x}}}"));
                                        i += 12;
                                        continue;
                                    }
                                }
                            }
                            out.push_str(&format!("\\u{{{hi:04x}}}"));
                            i += 6;
                            continue;
                        }
                    }
                    out.push_str("\\u");
                    i += 2;
                }
                // Identity escapes of ASCII letters that regex-syntax rejects (e.g. `\-` or `\_`)
                b'a' | b'e' | b'g' | b'h' | b'j' | b'k' | b'l' | b'm' | b'o' | b'q' | b'y'
                | b'z' | b'A' | b'C' | b'E' | b'F' | b'G' | b'H' | b'I' | b'J' | b'K' | b'L'
                | b'M' | b'N' | b'O' | b'Q' | b'R' | b'T' | b'U' | b'V' | b'X' | b'Y' | b'Z'
                    if in_class =>
                {
                    out.push(char::from(next));
                    i += 2;
                }
                _ => {
                    let ch = pattern[i + 1..].chars().next().unwrap_or_default();
                    out.push('\\');
                    out.push(ch);
                    i += 1 + ch.len_utf8();
                }
            }
            continue;
        }

        if !in_class {
            // Empty character classes in JS: `[]` matches nothing, `[^]` matches anything.
            if b == b'[' && i + 1 < len && bytes[i + 1] == b']' {
                out.push_str("[^\\x00-\\u{10ffff}]");
                i += 2;
                continue;
            }
            if b == b'[' && i + 2 < len && bytes[i + 1] == b'^' && bytes[i + 2] == b']' {
                out.push_str("[\\s\\S]");
                i += 3;
                continue;
            }
            if b == b'[' {
                in_class = true;
                out.push('[');
                i += 1;
                // In JS, leading `]` immediately after `[` or `[^` is a literal character inside the class.
                if i < len && bytes[i] == b'^' {
                    out.push('^');
                    i += 1;
                }
                continue;
            }
            // Named capture groups `(?<name>...)` -> `(?P<name>...)`
            if b == b'('
                && i + 2 < len
                && bytes[i + 1] == b'?'
                && bytes[i + 2] == b'<'
                && !(i + 3 < len && matches!(bytes[i + 3], b'=' | b'!'))
            {
                out.push_str("(?P<");
                i += 3;
                continue;
            }
            // Copy valid quantifier `{n}`, `{n,}`, `{n,m}` verbatim; escape literal `{` / `}`
            if b == b'{' {
                if let Some(close_rel) = quantifier_brace_end(&bytes[i..]) {
                    out.push_str(&pattern[i..=i + close_rel]);
                    i += close_rel + 1;
                    continue;
                }
                out.push_str("\\{");
                i += 1;
                continue;
            }
            if b == b'}' {
                out.push_str("\\}");
                i += 1;
                continue;
            }
        } else if b == b']' {
            in_class = false;
            out.push(']');
            i += 1;
            continue;
        } else if b == b'[' {
            // Escape literal `[` inside `[...]` so Rust regex-syntax doesn't treat it as a nested class.
            out.push_str("\\[");
            i += 1;
            continue;
        } else if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            out.push_str("\\-");
            i += 1;
            continue;
        } else if b == b'&' && i + 1 < len && bytes[i + 1] == b'&' {
            out.push_str("\\&");
            i += 1;
            continue;
        } else if b == b'~' && i + 1 < len && bytes[i + 1] == b'~' {
            out.push_str("\\~");
            i += 1;
            continue;
        }

        let ch = pattern[i..].chars().next().unwrap_or_default();
        out.push(ch);
        i += ch.len_utf8();
    }

    Ok(out)
}

/// Returns the offset of the closing `}` if `bytes` starting with `{` is a
/// valid regex quantifier `{n}`, `{n,}`, or `{n,m}`.
fn quantifier_brace_end(bytes: &[u8]) -> Option<usize> {
    let mut i = 1usize;
    let start_digits = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start_digits {
        return None;
    }
    if i < bytes.len() && bytes[i] == b'}' {
        return Some(i);
    }
    if i < bytes.len() && bytes[i] == b',' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'}' {
            return Some(i);
        }
    }
    None
}
