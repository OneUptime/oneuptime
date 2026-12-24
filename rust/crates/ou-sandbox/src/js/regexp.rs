//! Linear-time ReDoS-safe ECMAScript `RegExp` engine backed by `regex-automata`.

use crate::error::SandboxError;
use crate::host::{HostRuntime, MemoryTracker};
use crate::js::heap::{Charged, Shared};
use crate::js::regexp_automaton::Automaton;
use crate::js::regexp_backtrack::{BacktrackBudget, BacktrackRegex};
use crate::js::regexp_case;
use crate::js::regexp_linear::LinearReader;
use crate::js::utf16::{byte_to_utf16, utf16_len, utf16_to_byte_floor};
use crate::js::value::JsValue;
use parking_lot::Mutex;
use regex_automata::nfa::thompson::WhichCaptures;
use regex_automata::{Anchored, Input};
use regex_syntax::ast::{
    Ast, ClassBracketed, ClassSet, ClassSetItem, ClassSetUnion, Literal, LiteralKind, Span,
};
use regex_syntax::hir::Hir;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};

/// Maximum number of compiled regex patterns cached across regex literal evaluations, and how much
/// memory they may take together.
const REGEX_CACHE_CAP: usize = 512;
const REGEX_CACHE_BYTES: usize = 64 * 1024 * 1024;

/// How much memory `regex-automata` may take for the groups of an expression while a text is
/// matched. Those of an expression that could take more are read another way (`ManyGroups`).
const GROUPS_SIZE_LIMIT: usize = 8 * 1024 * 1024;

/// How many steps of an expression, for each byte of a match, `regex-automata`'s backtracker keeps
/// track of. Only in a longer match does it note the groups for each step.
const BACKTRACKER_STEPS: usize = 2 * 1024 * 1024;

/// How much memory each byte of a pattern takes at most while it is read and compiled, and how much
/// of it once the sandbox's own engines keep the pattern as they read it.
const BYTES_TO_COMPILE_A_BYTE: usize = 256;
const BYTES_TO_KEEP_A_BYTE: usize = 128;

/// Reads the groups of an expression that has very many, or many of them and very many steps.
struct ManyGroups {
    /// The expression without its groups: says where a match is.
    finds: Automaton,
    /// How long a match has to be, in bytes, for `regex-automata` to need much memory for its groups.
    long: usize,
    parsed: Arc<BacktrackRegex>,
    /// Reads the groups of such a match, compiled for the first one; none when it cannot, and
    /// `parsed` does.
    reader: OnceLock<Option<LinearReader>>,
}

impl ManyGroups {
    fn groups_of(
        &self,
        text: &str,
        start: usize,
        host: Option<&HostRuntime>,
        budget: &mut BacktrackBudget,
    ) -> Result<Option<MatchGroups>, SandboxError> {
        match self.reader.get_or_init(|| self.parsed.reader()) {
            Some(reader) => reader.match_at(text, start, host),
            None => self
                .parsed
                .match_at_budgeted(text, start, true, host, budget),
        }
    }
}

enum CompiledMatcher {
    Automata {
        regex: Automaton,
        named_groups: Vec<(String, usize)>,
        many_groups: Option<Box<ManyGroups>>,
        /// The pattern as `regexp_linear` runs it, when it repeats a part that can match nothing:
        /// JavaScript then tries the part's other choices, and `regex` stops there.
        repeats_nothing: Option<Arc<BacktrackRegex>>,
        /// The same for what the groups captured, and when a group is repeated too: JavaScript
        /// forgets it at each repetition, and `regex` keeps it.
        repeats_groups: Option<Arc<BacktrackRegex>>,
    },
    Backtrack(Box<BacktrackRegex>),
}

impl CompiledMatcher {
    /// The groups that have a name, each with its place in a match.
    fn named_groups(&self) -> &[(String, usize)] {
        match self {
            Self::Automata { named_groups, .. } => named_groups,
            Self::Backtrack(parsed) => &parsed.named_groups,
        }
    }

    /// About how much memory it takes, compiled from `pattern`.
    fn size(&self, pattern: &str) -> usize {
        let compiled = match self {
            Self::Automata {
                regex, many_groups, ..
            } => {
                // What reads the groups takes about as much as what finds the match.
                let many = many_groups.as_ref().map(|many| 2 * many.finds.size());
                regex.size() + many.unwrap_or_default()
            }
            Self::Backtrack(_) => 0,
        };
        compiled + pattern.len() * BYTES_TO_KEEP_A_BYTE
    }
}

/// The expressions compiled before, by their pattern and flags, and how many bytes they take.
#[derive(Default)]
struct CompiledRegexCache {
    compiled: HashMap<(String, String), Arc<CompiledMatcher>>,
    bytes: usize,
}

impl CompiledRegexCache {
    fn keep(&mut self, key: (String, String), matcher: Arc<CompiledMatcher>) {
        let bytes = matcher.size(&key.0);
        if self.compiled.len() >= REGEX_CACHE_CAP || self.bytes + bytes > REGEX_CACHE_BYTES {
            self.compiled.clear();
            self.bytes = 0;
        }
        if bytes <= REGEX_CACHE_BYTES && self.compiled.insert(key, matcher).is_none() {
            self.bytes += bytes;
        }
    }
}

fn compiled_regex_cache() -> &'static Mutex<CompiledRegexCache> {
    static CACHE: OnceLock<Mutex<CompiledRegexCache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// What the compiled expressions that a script holds take of its memory: each counts once, however
/// many of the script's values share it.
#[derive(Debug, Default)]
pub struct HeldExpressions(Mutex<HashMap<usize, Weak<Charged>>>);

impl HeldExpressions {
    fn hold(&self, matcher: &Arc<CompiledMatcher>, bytes: usize) -> Arc<Charged> {
        let mut held = self.0.lock();
        let address = Arc::as_ptr(matcher).addr();
        if let Some(charged) = held.get(&address).and_then(Weak::upgrade) {
            return charged;
        }
        if held.len() == held.capacity() {
            held.retain(|_, charged| charged.strong_count() > 0);
        }
        let charged = Arc::new(Charged::new(bytes));
        held.insert(address, Arc::downgrade(&charged));
        charged
    }
}

/// Compiled JavaScript regular expression object.
pub struct JsRegExp {
    /// Original pattern source (`re.source`).
    pub source: Shared<String>,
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
    /// Cached compiled matcher (linear-time `regex-automata` or bounded backtracking).
    matcher: Arc<CompiledMatcher>,
    /// What the matcher takes of the memory of the script that holds it.
    _held: Option<Arc<Charged>>,
}

impl fmt::Debug for JsRegExp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_js_string())
    }
}

/// Where a match and each of the pattern's groups is in a text, in bytes: the whole match first,
/// none for a group that took no part in it.
pub type MatchGroups = Vec<Option<(usize, usize)>>;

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
    /// [`Self::compile`] for a script, when its memory has room for the expression, which counts
    /// towards it as long as the script holds it.
    pub(crate) fn compile_with_host(
        pattern: &str,
        raw_flags: &str,
        host: &HostRuntime,
    ) -> Result<Arc<Self>, SandboxError> {
        let bytes = pattern.len().saturating_mul(BYTES_TO_COMPILE_A_BYTE);
        host.memory.ensure_room(bytes)?;
        let mut compiled = Self::compiled(pattern, raw_flags)?;
        let bytes = compiled.matcher.size(pattern);
        compiled._held = Some(host.expressions.hold(&compiled.matcher, bytes));
        host.memory.check()?;
        Ok(Arc::new(compiled))
    }

    /// Compiles a JavaScript regular expression from `pattern` and `flags`.
    pub fn compile(pattern: &str, raw_flags: &str) -> Result<Arc<Self>, SandboxError> {
        Self::compiled(pattern, raw_flags).map(Arc::new)
    }

    fn compiled(pattern: &str, raw_flags: &str) -> Result<Self, SandboxError> {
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

        let cache_key = (source.clone(), flags.clone());
        let cached = compiled_regex_cache()
            .lock()
            .compiled
            .get(&cache_key)
            .cloned();
        let matcher = if let Some(m) = cached {
            m
        } else {
            let built = compile_matcher(
                pattern,
                &source,
                &flags,
                ignore_case,
                multiline,
                dot_all,
                unicode || unicode_sets,
            )?;
            let arc = Arc::new(built);
            compiled_regex_cache()
                .lock()
                .keep(cache_key, Arc::clone(&arc));
            arc
        };

        Ok(Self {
            source: Shared::new(source),
            flags,
            global,
            ignore_case,
            multiline,
            dot_all,
            unicode,
            sticky,
            last_index: AtomicUsize::new(0),
            matcher,
            _held: None,
        })
    }

    /// Formats `/source/flags` (`RegExp.prototype.toString`).
    pub fn to_js_string(&self) -> String {
        format!("/{}/{}", self.source.as_str(), self.flags)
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
        let mut budget = BacktrackBudget::default();
        self.exec_budgeted(text, None, &mut budget).ok().flatten()
    }

    /// Executes `re.exec(text)` under `host`'s wall-clock, fuel, and backtracking budgets.
    pub fn exec_with_host(
        &self,
        text: &str,
        host: &HostRuntime,
    ) -> Result<Option<RegExpMatch>, SandboxError> {
        let mut budget = BacktrackBudget::default();
        self.exec_budgeted(text, Some(host), &mut budget)
    }

    fn exec_budgeted(
        &self,
        text: &str,
        host: Option<&HostRuntime>,
        budget: &mut BacktrackBudget,
    ) -> Result<Option<RegExpMatch>, SandboxError> {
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
            return Ok(None);
        }
        let start_byte = utf16_to_byte_floor(text, start_u16);
        let found = self.match_at_budgeted(text, start_byte, self.sticky, host, budget)?;
        match found {
            Some(m) => {
                if use_last_index {
                    self.set_last_index(byte_to_utf16(text, m.byte_end));
                }
                Ok(Some(m))
            }
            None => {
                if use_last_index {
                    self.set_last_index(0);
                }
                Ok(None)
            }
        }
    }

    /// Executes `re.test(text)`.
    pub fn test(&self, text: &str) -> bool {
        self.exec(text).is_some()
    }

    /// Executes `re.test(text)` under `host`'s wall-clock, fuel, and backtracking budgets.
    pub fn test_with_host(&self, text: &str, host: &HostRuntime) -> Result<bool, SandboxError> {
        Ok(self.exec_with_host(text, host)?.is_some())
    }

    /// Matches starting at `byte_offset`, optionally anchored (`sticky`).
    pub fn match_at(&self, text: &str, byte_offset: usize, anchored: bool) -> Option<RegExpMatch> {
        let mut budget = BacktrackBudget::default();
        self.match_at_budgeted(text, byte_offset, anchored, None, &mut budget)
            .ok()
            .flatten()
    }

    /// Matches starting at `byte_offset` under `host`'s wall-clock, fuel, and backtracking budgets.
    pub fn match_at_with_host(
        &self,
        text: &str,
        byte_offset: usize,
        anchored: bool,
        host: &HostRuntime,
    ) -> Result<Option<RegExpMatch>, SandboxError> {
        let mut budget = BacktrackBudget::default();
        self.match_at_budgeted(text, byte_offset, anchored, Some(host), &mut budget)
    }

    fn match_at_budgeted(
        &self,
        text: &str,
        byte_offset: usize,
        anchored: bool,
        host: Option<&HostRuntime>,
        budget: &mut BacktrackBudget,
    ) -> Result<Option<RegExpMatch>, SandboxError> {
        match self.groups_at(text, byte_offset, anchored, host, budget)? {
            Some(groups) => self.match_of(text, &groups, (0, 0), host),
            None => Ok(None),
        }
    }

    /// The match whose groups are at these places. `counted` is a place at or before it, in bytes
    /// and in UTF-16 code units.
    fn match_of(
        &self,
        text: &str,
        groups: &[Option<(usize, usize)>],
        counted: (usize, usize),
        host: Option<&HostRuntime>,
    ) -> Result<Option<RegExpMatch>, SandboxError> {
        let Some((byte_start, byte_end)) = groups.first().copied().flatten() else {
            return Ok(None);
        };
        if let Some(host) = host {
            let captured = groups.iter().flatten().map(|(start, end)| end - start);
            host.memory.ensure_room(captured.sum())?;
        }
        let text_of = |group: &Option<(usize, usize)>| group.map(|(start, end)| &text[start..end]);
        let named_groups = self.matcher.named_groups();
        let named_groups = (!named_groups.is_empty()).then(|| {
            let named = named_groups.iter().map(|(name, place)| {
                let captured = groups.get(*place).and_then(text_of);
                (
                    name.clone(),
                    captured.map_or(JsValue::Undefined, JsValue::string),
                )
            });
            named.collect()
        });
        Ok(Some(RegExpMatch {
            byte_start,
            byte_end,
            utf16_index: counted.1 + utf16_len(&text[counted.0..byte_start]),
            groups: groups
                .iter()
                .map(|group| text_of(group).map(str::to_string))
                .collect(),
            named_groups,
        }))
    }

    /// Where the first match from `byte_offset` on and its groups are, or only a match that starts
    /// there when `anchored`.
    fn groups_at(
        &self,
        text: &str,
        byte_offset: usize,
        anchored: bool,
        host: Option<&HostRuntime>,
        budget: &mut BacktrackBudget,
    ) -> Result<Option<MatchGroups>, SandboxError> {
        if byte_offset > text.len() {
            return Ok(None);
        }
        let (regex, many_groups) = match self.matcher.as_ref() {
            CompiledMatcher::Automata {
                regex, many_groups, ..
            } => (regex, many_groups),
            CompiledMatcher::Backtrack(parsed) => {
                return parsed.match_at_budgeted(text, byte_offset, anchored, host, budget);
            }
        };
        let mut input = Input::new(text).range(byte_offset..);
        if anchored {
            input = input.anchored(Anchored::Yes);
        }
        if let Some(many) = many_groups {
            let Some(found) = many.finds.find(&input) else {
                return Ok(None);
            };
            if found.len() >= many.long {
                return many.groups_of(text, found.start(), host, budget);
            }
            input = input.range(found.range()).anchored(Anchored::Yes);
        }
        Ok(regex.groups(&input))
    }

    /// Where every match is in `text`, in bytes, as `replace` finds them with the `g` flag: from
    /// left to right, none overlapping, an empty one kept and the next search one character on.
    ///
    /// The time it takes grows with the text alone, a pattern's look-aheads and look-behinds
    /// included (`regexp_linear`). An error says the matches of a pattern built to take longer
    /// were not all found.
    pub fn match_ranges(&self, text: &str) -> Result<Vec<(usize, usize)>, SandboxError> {
        let linear = match self.matcher.as_ref() {
            CompiledMatcher::Automata {
                repeats_nothing, ..
            } => repeats_nothing.as_ref().and_then(|regex| regex.linear()),
            CompiledMatcher::Backtrack(regex) => regex.linear(),
        };
        if let Some(linear) = linear {
            return linear.match_ranges(text);
        }
        let mut ranges = Vec::new();
        let CompiledMatcher::Automata {
            regex, many_groups, ..
        } = self.matcher.as_ref()
        else {
            let mut matches = self.matches(text, None);
            while let Some(found) = matches.next_match()? {
                ranges.push((found.byte_start, found.byte_end));
            }
            return Ok(ranges);
        };
        let regex = many_groups.as_ref().map_or(regex, |many| &many.finds);
        let mut from = 0;
        while let Some(found) = regex.find(&Input::new(text).range(from..)) {
            ranges.push((found.start(), found.end()));
            from = found.end();
            if found.is_empty() {
                match text[from..].chars().next() {
                    Some(ch) => from += ch.len_utf8(),
                    None => break,
                }
            }
        }
        Ok(ranges)
    }

    /// The first match in `text` and what its groups captured, as `exec` finds them, but for a
    /// group inside a look-ahead or a look-behind, of which nothing is told.
    ///
    /// Like [`Self::match_ranges`] in time that grows with the text alone.
    pub fn first_match(&self, text: &str) -> Result<Option<MatchGroups>, SandboxError> {
        let parsed = match self.matcher.as_ref() {
            CompiledMatcher::Automata {
                repeats_groups: Some(parsed),
                ..
            } => parsed.as_ref(),
            CompiledMatcher::Automata { .. } => {
                return self.groups_at(text, 0, false, None, &mut BacktrackBudget::default());
            }
            CompiledMatcher::Backtrack(parsed) => parsed.as_ref(),
        };
        if let Some(linear) = parsed.linear() {
            return linear.first_match(text);
        }
        parsed.match_at_budgeted(text, 0, false, None, &mut BacktrackBudget::default())
    }

    /// The place in [`Self::first_match`] of the group called `name`.
    pub fn group_named(&self, name: &str) -> Option<usize> {
        self.matcher
            .named_groups()
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, place)| *place)
    }

    /// Finds every non-overlapping match in `text`.
    pub fn find_all(&self, text: &str) -> Vec<RegExpMatch> {
        let mut found = Vec::new();
        let mut matches = self.matches(text, None);
        loop {
            match matches.next_match() {
                Ok(Some(next)) => found.push(next),
                Ok(None) => return found,
                Err(_) => return Vec::new(),
            }
        }
    }

    /// Every non-overlapping match in `text`, one after the other as `match(/.../g)`, `matchAll`,
    /// `replace(/.../g, ...)`, `replaceAll` and `split` use them, under `host`'s wall-clock, fuel,
    /// memory, and cumulative backtracking budgets.
    pub(crate) fn matches<'a>(
        &'a self,
        text: &'a str,
        host: Option<&'a HostRuntime>,
    ) -> Matches<'a> {
        Matches {
            regex: self,
            text,
            host,
            next: Some(0),
            counted: (0, 0),
            budget: BacktrackBudget::default(),
        }
    }
}

/// The matches of an expression in a text, from left to right ([`JsRegExp::matches`]).
pub(crate) struct Matches<'a> {
    regex: &'a JsRegExp,
    text: &'a str,
    host: Option<&'a HostRuntime>,
    /// Where the next one is looked for, in bytes; none after the last.
    next: Option<usize>,
    /// Where the last one starts, in bytes and in UTF-16 code units.
    counted: (usize, usize),
    budget: BacktrackBudget,
}

impl Matches<'_> {
    /// The next match, none when there is no more.
    pub(crate) fn next_match(&mut self) -> Result<Option<RegExpMatch>, SandboxError> {
        let Some(from) = self.next.take() else {
            return Ok(None);
        };
        if let Some(host) = self.host {
            host.check_budget(1)?;
        }
        let (regex, text) = (self.regex, self.text);
        let groups = regex.groups_at(text, from, regex.sticky, self.host, &mut self.budget)?;
        let Some(groups) = groups else {
            return Ok(None);
        };
        let found = regex.match_of(text, &groups, self.counted, self.host)?;
        if let Some(found) = &found {
            self.counted = (found.byte_start, found.utf16_index);
            self.next = if found.byte_end > found.byte_start {
                Some(found.byte_end)
            } else {
                // Zero-length match: advance by one character to guarantee termination.
                let after = text[found.byte_end..].chars().next();
                after.map(|c| found.byte_end + c.len_utf8())
            };
        }
        Ok(found)
    }
}

/// Expands an ECMAScript `String.prototype.replace` replacement template (`$$`,
/// `$&`, `` $` ``, `$'`, `$1`..`$99`, `$<name>`).
pub fn expand_replacement(template: &str, text: &str, m: &RegExpMatch) -> String {
    let mut out = String::with_capacity(template.len());
    let _ = expand_replacement_bounded(&mut out, template, text, m, None);
    out
}

/// Appends an expanded ECMAScript `String.prototype.replace` replacement template
/// directly into `out`, checking `memory.ensure_room` before every appended slice.
pub fn expand_replacement_into(
    out: &mut String,
    template: &str,
    text: &str,
    m: &RegExpMatch,
    memory: &MemoryTracker,
) -> Result<(), SandboxError> {
    expand_replacement_bounded(out, template, text, m, Some(memory))
}

fn push_checked(
    out: &mut String,
    piece: &str,
    memory: Option<&MemoryTracker>,
) -> Result<(), SandboxError> {
    if let Some(mem) = memory {
        mem.ensure_room(out.len().saturating_add(piece.len()))?;
    }
    out.push_str(piece);
    Ok(())
}

fn expand_replacement_bounded(
    out: &mut String,
    template: &str,
    text: &str,
    m: &RegExpMatch,
    memory: Option<&MemoryTracker>,
) -> Result<(), SandboxError> {
    let bytes = template.as_bytes();
    let mut i = 0usize;
    let matched = &text[m.byte_start..m.byte_end];
    while i < bytes.len() {
        if bytes[i] != b'$' || i + 1 >= bytes.len() {
            let ch = template[i..].chars().next().unwrap_or_default();
            let end = i + ch.len_utf8();
            push_checked(out, &template[i..end], memory)?;
            i = end;
            continue;
        }
        match bytes[i + 1] {
            b'$' => {
                push_checked(out, "$", memory)?;
                i += 2;
            }
            b'&' => {
                push_checked(out, matched, memory)?;
                i += 2;
            }
            b'`' => {
                push_checked(out, &text[..m.byte_start], memory)?;
                i += 2;
            }
            b'\'' => {
                push_checked(out, &text[m.byte_end..], memory)?;
                i += 2;
            }
            b'<' => {
                if let (Some(named), Some(close)) = (&m.named_groups, template[i + 2..].find('>')) {
                    let name = &template[i + 2..i + 2 + close];
                    if let Some(JsValue::String(val)) = named.get(name) {
                        push_checked(out, val.as_str(), memory)?;
                    }
                    i = i + 2 + close + 1;
                } else {
                    push_checked(out, "$", memory)?;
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
                        push_checked(out, cap, memory)?;
                    }
                    i += consumed;
                } else {
                    push_checked(out, "$", memory)?;
                    i += 1;
                }
            }
            _ => {
                push_checked(out, "$", memory)?;
                i += 1;
            }
        }
    }
    Ok(())
}

/// Returns `true` if `pattern` uses ECMAScript features better served by the
/// bounded backtracking engine (lookaround, backreferences, large repeats, or
/// multiline `^`/`$` where JS recognizes `\r`, `\u2028`, `\u2029` line terminators).
fn needs_backtrack_engine(pattern: &str, multiline: bool) -> bool {
    let bytes = pattern.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut in_class = false;
    while i < len {
        let b = bytes[i];
        if b == b'\\' && i + 1 < len {
            let next = bytes[i + 1];
            if !in_class {
                if (b'1'..=b'9').contains(&next) {
                    return true;
                }
                if next == b'k' && i + 2 < len && bytes[i + 2] == b'<' {
                    return true;
                }
            }
            i += 2;
            continue;
        }
        if in_class {
            if b == b']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        if b == b'[' {
            in_class = true;
            i += 1;
            continue;
        }
        if multiline && (b == b'^' || b == b'$') {
            return true;
        }
        if b == b'(' && i + 2 < len && bytes[i + 1] == b'?' {
            let c = bytes[i + 2];
            // A look-ahead, a modifier group (`(?i:...)`, `(?-s:...)`), whose flags hold inside
            // it alone, or a group JavaScript has not (`(?x:...)`, `(?P<name>...)`), which Rust's
            // regex would read as its own: the backtracking engine reads them as V8 does.
            if !matches!(c, b':' | b'<') {
                return true;
            }
            if c == b'<' && i + 3 < len && matches!(bytes[i + 3], b'=' | b'!') {
                return true;
            }
        }
        if b == b'{' {
            if let Some(close) = quantifier_brace_end(&bytes[i..]) {
                let inner = &pattern[i + 1..i + close];
                for part in inner.split(',') {
                    if let Ok(n) = part.parse::<usize>() {
                        // Moderate bounded repeats (e.g. `{1,240}`, `{1,255}`) compile cleanly
                        // into linear-time `regex-automata` NFAs/DFAs well under `REGEX_SIZE_LIMIT`,
                        // while very large counts (`> 1_000`) bypass NFA expansion up front.
                        if n > 1_000 {
                            return true;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    false
}

fn compile_matcher(
    pattern: &str,
    source: &str,
    flags: &str,
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
    unicode: bool,
) -> Result<CompiledMatcher, SandboxError> {
    if needs_backtrack_engine(pattern, multiline) {
        let bt = BacktrackRegex::compile(pattern, ignore_case, multiline, dot_all, unicode)?;
        return Ok(CompiledMatcher::Backtrack(Box::new(bt)));
    }

    // With the `u` flag JavaScript folds case as Unicode does, which `regex-syntax`'s `(?i)` does
    // too. Without it, JavaScript's own folding is written out into the expression instead
    // (`regexp_case`).
    let unicode_case_folding = ignore_case && unicode;
    let translated =
        translate_js_pattern(pattern, unicode_case_folding, multiline, dot_all, unicode)?;
    let build = |groups: WhichCaptures| {
        if ignore_case && !unicode {
            let hir = javascript_case_hir(&translated)?;
            Automaton::compile(groups, |builder| {
                builder.build_from_hir(&hir).map_err(Box::new)
            })
            .map_err(|err| err.to_string())
        } else {
            Automaton::compile(groups, |builder| {
                builder.build(&translated).map_err(Box::new)
            })
            .map_err(|err| err.to_string())
        }
    };
    match build(WhichCaptures::All) {
        Ok(regex) => {
            let named_groups = regex.named_groups();
            let parsed = BacktrackRegex::compile(pattern, ignore_case, multiline, dot_all, unicode)
                .ok()
                .map(Arc::new);
            let many_groups = if regex.size_of_groups() > GROUPS_SIZE_LIMIT {
                let finds = build(WhichCaptures::Implicit).ok();
                let (Some(finds), Some(parsed)) = (finds, parsed.clone()) else {
                    return Err(SandboxError::SyntaxError(format!(
                        "Invalid regular expression: /{source}/{flags}: Too many captures"
                    )));
                };
                Some(Box::new(ManyGroups {
                    finds,
                    long: BACKTRACKER_STEPS / regex.steps().max(1),
                    parsed,
                    reader: OnceLock::new(),
                }))
            } else {
                None
            };
            let repeats_nothing = parsed.clone().filter(|parsed| parsed.repeats_nothing());
            let repeats_groups = repeats_nothing
                .clone()
                .or_else(|| parsed.filter(|parsed| parsed.repeats_a_group()));
            Ok(CompiledMatcher::Automata {
                regex,
                named_groups,
                many_groups,
                repeats_nothing,
                repeats_groups,
            })
        }
        Err(err) => {
            // Fall back to bounded backtracking for valid JS patterns that hit NFA size limit
            // or syntax nuances that regex-automata refuses.
            if let Ok(bt) =
                BacktrackRegex::compile(pattern, ignore_case, multiline, dot_all, unicode)
            {
                return Ok(CompiledMatcher::Backtrack(Box::new(bt)));
            }
            Err(SandboxError::SyntaxError(format!(
                "Invalid regular expression: /{source}/{flags}: {err}"
            )))
        }
    }
}

/// The expression `translated` (`translate_js_pattern`, with no case folding of its own) as
/// JavaScript's `i` flag without `u` reads it: every literal widened to the characters it
/// matches (`regexp_case`), outside a class as a class of them, and inside one before the class
/// is negated, so `[^k]` matches neither `k` nor `K`.
fn javascript_case_hir(translated: &str) -> Result<Hir, String> {
    let mut ast = regex_syntax::ast::parse::Parser::new()
        .parse(translated)
        .map_err(|err| err.to_string())?;
    fold_javascript_case(&mut ast);
    regex_syntax::hir::translate::Translator::new()
        .translate(translated, &ast)
        .map_err(|err| err.to_string())
}

fn fold_javascript_case(ast: &mut Ast) {
    match ast {
        Ast::Literal(literal) => {
            let members = regexp_case::equivalents(literal.c);
            if members.is_empty() {
                return;
            }
            let span = literal.span;
            *ast = Ast::class_bracketed(ClassBracketed {
                span,
                negated: false,
                kind: ClassSet::union(ClassSetUnion {
                    span,
                    items: members.iter().map(|c| literal_item(span, *c)).collect(),
                }),
            });
        }
        Ast::ClassBracketed(class) => fold_javascript_case_of_set(&mut class.kind),
        Ast::Repetition(repetition) => fold_javascript_case(&mut repetition.ast),
        Ast::Group(group) => fold_javascript_case(&mut group.ast),
        Ast::Alternation(alternation) => {
            alternation.asts.iter_mut().for_each(fold_javascript_case);
        }
        Ast::Concat(concat) => concat.asts.iter_mut().for_each(fold_javascript_case),
        Ast::Empty(_)
        | Ast::Flags(_)
        | Ast::Dot(_)
        | Ast::Assertion(_)
        | Ast::ClassUnicode(_)
        | Ast::ClassPerl(_) => {}
    }
}

fn fold_javascript_case_of_set(set: &mut ClassSet) {
    match set {
        ClassSet::Item(item) => fold_javascript_case_of_item(item),
        ClassSet::BinaryOp(operation) => {
            fold_javascript_case_of_set(&mut operation.lhs);
            fold_javascript_case_of_set(&mut operation.rhs);
        }
    }
}

/// A class's item with the characters it matches beside its own: a literal's other cases, and
/// those of every character of a range. A class within it is folded as any other, `\w`, `\d`,
/// `\s` and their negations among them (`class_escape`); a Perl class is written only for `[^]`,
/// which matches every character already.
fn fold_javascript_case_of_item(item: &mut ClassSetItem) {
    let others = match item {
        ClassSetItem::Literal(literal) => regexp_case::others_of_range(literal.c, literal.c),
        ClassSetItem::Range(range) => regexp_case::others_of_range(range.start.c, range.end.c),
        ClassSetItem::Bracketed(class) => {
            fold_javascript_case_of_set(&mut class.kind);
            return;
        }
        ClassSetItem::Union(union) => {
            union
                .items
                .iter_mut()
                .for_each(fold_javascript_case_of_item);
            return;
        }
        ClassSetItem::Empty(_)
        | ClassSetItem::Ascii(_)
        | ClassSetItem::Unicode(_)
        | ClassSetItem::Perl(_) => return,
    };
    if others.is_empty() {
        return;
    }
    let span = *item.span();
    let own = std::mem::replace(item, ClassSetItem::Empty(span));
    let mut items = Vec::with_capacity(others.len() + 1);
    items.push(own);
    items.extend(others.into_iter().map(|c| literal_item(span, c)));
    *item = ClassSetItem::Union(ClassSetUnion { span, items });
}

fn literal_item(span: Span, c: char) -> ClassSetItem {
    ClassSetItem::Literal(Literal {
        span,
        kind: LiteralKind::Verbatim,
        c,
    })
}

/// What JavaScript's `\s` matches, as the items of a class: its WhiteSpace and LineTerminator
/// characters. That is Unicode's `White_Space`, which `regex-syntax`'s `\s` reads, without
/// U+0085 (NEXT LINE) and with U+FEFF (ZERO WIDTH NO-BREAK SPACE); the backtracking engine's
/// `is_js_whitespace` holds the same characters.
macro_rules! js_white_space {
    () => {
        "\\t\\n\\x0B\\x0C\\r\\x20\\u{A0}\\u{1680}\\u{2000}-\\u{200A}\\u{2028}\\u{2029}\\u{202F}\\u{205F}\\u{3000}\\u{FEFF}"
    };
}

/// A class escape as a class of what JavaScript matches by it: `\w` and `\d` are ASCII, unlike
/// `regex-syntax`'s, and `\s` is JavaScript's white space. Inside a class it is a class too,
/// which `regex-syntax` unites with the rest, so a negated one stays negated and none is read as
/// one end of a range: `[\W]` is `[[^A-Za-z0-9_]]`, and `[\w-x]` matches `-` and `x` beside
/// the word characters, as JavaScript reads it.
fn class_escape(escape: u8) -> &'static str {
    match escape {
        b'w' => "[A-Za-z0-9_]",
        b'W' => "[^A-Za-z0-9_]",
        b'd' => "[0-9]",
        b'D' => "[^0-9]",
        b's' => concat!("[", js_white_space!(), "]"),
        _ => concat!("[^", js_white_space!(), "]"),
    }
}

/// Translates ECMAScript regex syntax into Rust `regex-syntax` accepted by
/// `regex-automata::meta::Regex`, matching ECMAScript's `\w`/`\d`/`\s` (`class_escape`), ASCII
/// `\b`, JS LineTerminator `.`, and non-unicode identity escapes (`#14459` Finding 1). With
/// `unicode_case_folding` it folds case as Unicode does (`(?i)`), as JavaScript's `i` flag does
/// with the `u` flag.
fn translate_js_pattern(
    pattern: &str,
    unicode_case_folding: bool,
    multiline: bool,
    dot_all: bool,
    unicode: bool,
) -> Result<String, SandboxError> {
    let mut out = String::with_capacity(pattern.len() + 32);
    // `.`, `\b`, `\w`, `\d` and `\s` are written out below to match ECMAScript precisely.
    if unicode_case_folding || multiline || dot_all {
        out.push_str("(?");
        if unicode_case_folding {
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
                b'w' | b'W' | b'd' | b'D' | b's' | b'S' => {
                    out.push_str(class_escape(next));
                    i += 2;
                }
                b'b' if !in_class => {
                    out.push_str("(?-u:\\b)");
                    i += 2;
                }
                b'B' if !in_class => {
                    out.push_str("(?-u:\\B)");
                    i += 2;
                }
                // Prevent Rust regex-syntax from treating `\<` / `\>` as word boundaries!
                b'<' | b'>' => {
                    out.push(char::from(next));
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
                    out.push_str(if unicode { "\\u" } else { "u" });
                    i += 2;
                }
                // Identity escapes of ASCII letters that regex-syntax rejects (or gives special meaning)
                b'a' | b'e' | b'g' | b'h' | b'j' | b'k' | b'l' | b'm' | b'o' | b'q' | b'y'
                | b'z' | b'A' | b'C' | b'E' | b'F' | b'G' | b'H' | b'I' | b'J' | b'K' | b'L'
                | b'M' | b'N' | b'O' | b'Q' | b'R' | b'T' | b'U' | b'V' | b'X' | b'Y' | b'Z'
                    if !unicode || in_class =>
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
            // ECMAScript `.` without `/s` excludes all 4 JS LineTerminators (`\n`, `\r`, `\u2028`, `\u2029`).
            if b == b'.' && !dot_all {
                out.push_str("[^\\n\\r\\u{2028}\\u{2029}]");
                i += 1;
                continue;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What `expression` captures in `text`, each group with its place.
    fn captured(expression: &JsRegExp, text: &str) -> Result<Vec<(usize, String)>, SandboxError> {
        let found = expression.exec_budgeted(text, None, &mut BacktrackBudget::default())?;
        let groups = found.into_iter().flat_map(|found| found.groups).enumerate();
        Ok(groups
            .filter_map(|(place, group)| Some((place, group?)))
            .collect())
    }

    #[test]
    fn the_groups_of_an_expression_take_little_memory_while_a_text_is_matched() -> TestResult {
        // The second one has more steps than a pattern may that is looked for in a whole text.
        for count in [1000, 2000] {
            let names: Vec<String> = (0..count).map(|n| format!("(name{n}x)")).collect();
            let names = names.join("|");
            let expression = JsRegExp::compile(&format!("(?:{names}) *([a-z ]*)!"), "")?;
            let CompiledMatcher::Automata {
                regex,
                many_groups: Some(many),
                ..
            } = expression.matcher.as_ref()
            else {
                return Err(format!("{count} groups are not many").into());
            };
            assert!(regex.size_of_groups() > 50 * GROUPS_SIZE_LIMIT);

            // A short match, and a long one.
            let long = "goes on and ".repeat(40) + "on";
            for (name, rest) in [(17, "is new"), (count - 1, long.as_str())] {
                let text = format!("the name{name}x {rest}! and on!");
                assert_eq!(
                    captured(&expression, &text)?,
                    [
                        (0, format!("name{name}x {rest}!")),
                        (name + 1, format!("name{name}x")),
                        (count + 1, rest.to_string()),
                    ]
                );
            }
            let kept = regex.kept() + many.finds.kept();
            assert!(kept < GROUPS_SIZE_LIMIT, "{kept}");
        }
        Ok(())
    }

    /// `[pattern, flags, text, index, groups, text with every match replaced]`.
    type NodeCase = (
        String,
        String,
        String,
        Option<usize>,
        Option<Vec<Option<String>>>,
        String,
    );

    #[test]
    fn the_groups_of_a_long_match_are_read_as_in_v8() -> TestResult {
        let node = include_str!("../../tests/fixtures/node_regexp_captures.json");
        let cases: Vec<NodeCase> = serde_json::from_str(node)?;
        let mut read = 0;
        for (pattern, flags, text, _, groups, _) in cases {
            let expression = JsRegExp::compile(&pattern, &flags)?;
            let CompiledMatcher::Automata { .. } = expression.matcher.as_ref() else {
                continue;
            };
            let Some(found) = expression.exec(&text) else {
                continue;
            };
            let has = |flag| flags.contains(flag);
            let parsed = BacktrackRegex::compile(&pattern, has('i'), has('m'), has('s'), false)?;
            let reader = parsed.reader().ok_or("it has too many steps")?;
            let captured = reader.match_at(&text, found.byte_start, None)?;
            let captured = captured.map(|groups| {
                let text_of = |(start, end): (usize, usize)| text[start..end].to_string();
                groups.into_iter().map(|at| at.map(text_of)).collect()
            });
            assert_eq!(captured, groups, "/{pattern}/{flags} in {text:?}");
            read += 1;
        }
        assert!(read > 100, "{read}");
        Ok(())
    }
}
