//! Linear-time ReDoS-safe ECMAScript `RegExp` engine backed by `regex-automata`.

use crate::error::SandboxError;
use crate::host::{HostRuntime, MemoryTracker};
use crate::js::heap::{self, Charged, Shared};
use crate::js::regexp_automaton::Automaton;
use crate::js::regexp_backtrack::BacktrackRegex;
use crate::js::regexp_linear::{char_after, LinearReader};
use crate::js::regexp_visits::{too_long, Visits};
use crate::js::regexp_walk::Walker;
use crate::js::utf16::{byte_to_utf16, utf16_len, utf16_to_byte_floor};
use crate::js::value::JsValue;
use parking_lot::Mutex;
use regex_automata::nfa::thompson::WhichCaptures;
use regex_automata::{Anchored, Input};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, Weak};

/// Maximum number of compiled regex patterns cached across regex literal evaluations, and how much
/// memory they may take together.
const REGEX_CACHE_CAP: usize = 4_096;
const REGEX_CACHE_BYTES: usize = 128 * 1024 * 1024;

/// How much memory `regex-automata` may take for the groups of an expression while a text is
/// matched. Those of an expression that could take more are read another way (`ManyGroups`).
const GROUPS_SIZE_LIMIT: usize = 8 * 1024 * 1024;

/// How many steps of an expression, for each byte of a match, `regex-automata`'s backtracker keeps
/// track of. Only in a longer match does it note the groups for each step.
const BACKTRACKER_STEPS: usize = 2 * 1024 * 1024;

/// How much memory each byte of a pattern takes at most while it is read and compiled, beside the
/// few megabytes an automaton may take, and how much of it once the sandbox's own engines keep the
/// pattern as they read it.
const BYTES_TO_COMPILE_A_BYTE: usize = 256;
const BYTES_TO_KEEP_A_BYTE: usize = 128;

/// An expression with very many groups, or many of them and very many steps.
struct ManyGroups {
    /// The expression without its groups: says where a match is.
    finds: Automaton,
    /// How long a match has to be, in bytes, for `regex-automata` to need much memory for its groups.
    long: usize,
}

/// An expression that `regex-automata` reads as JavaScript does.
struct Automata {
    parsed: BacktrackRegex,
    regex: Automaton,
    many_groups: Option<ManyGroups>,
    /// Finds a match that `regex-automata` could take too long for, made for the first such text.
    walker: OnceLock<Option<Walker>>,
    /// Reads the groups of a long match, made for the first one; none when it cannot, and `parsed`
    /// does.
    reader: OnceLock<Option<LinearReader>>,
    /// Whether it repeats a part that can match nothing: JavaScript then tries the part's other
    /// choices, and `regex-automata` stops there. `regexp_linear` finds the matches of such a one.
    repeats_nothing: bool,
    /// The same for what the groups captured, and when a repetition can leave out a group: JavaScript
    /// forgets then what it captured, and `regex-automata` keeps it.
    repeats_groups: bool,
}

impl Automata {
    /// Where the first match from `from` on is, or only one that starts there when `anchored`.
    fn find(
        &self,
        text: &str,
        from: usize,
        anchored: bool,
        visits: &mut Visits<'_>,
    ) -> Result<Option<(usize, usize)>, SandboxError> {
        let many = self.many_groups.as_ref();
        let regex = many.map_or(&self.regex, |many| &many.finds);
        let find = || {
            let found = regex.find(&searched(text, from..text.len(), anchored));
            found.map(|found| (found.start(), found.end()))
        };
        if visits.in_one_go(regex.steps(), text.len() - from)? {
            return Ok(find());
        }
        if let Some(walker) = self.walker.get_or_init(|| self.parsed.walker()) {
            return walker.find(text, from, anchored, visits);
        }
        // Only a list of thousands of words has no walker. `regex-automata` reads a text once for
        // all of them, and knows of a match by the longest word's length after it.
        let longest = regex.longest_word().ok_or_else(too_long)?;
        let found = find();
        let read = found.map_or(text.len(), |(_, end)| text.len().min(end + longest));
        visits.spend_on_reading(read - from)?;
        Ok(found)
    }

    /// The same match, and where its groups are.
    fn groups(
        &self,
        text: &str,
        from: usize,
        anchored: bool,
        work: &mut Work<'_>,
    ) -> Result<Option<MatchGroups>, SandboxError> {
        let steps = self.regex.steps();
        // `regex-automata` says where a match starts, and then only the reader what is JavaScript's.
        let is_ours = self.repeats_nothing || self.repeats_groups;
        let in_one_go = !is_ours && self.many_groups.is_none();
        if in_one_go && work.visits.in_one_go(steps, text.len() - from)? {
            return Ok(self.known_groups(text, from..text.len(), anchored));
        }
        let Some((start, end)) = self.find(text, from, anchored, &mut work.visits)? else {
            return Ok(None);
        };
        if self.parsed.group_count == 0 && !self.repeats_nothing {
            return Ok(Some(vec![Some((start, end))]));
        }
        let many = self.many_groups.as_ref();
        let is_long = many.is_some_and(|many| end - start >= many.long);
        if !is_ours && !is_long && work.visits.in_one_go(steps, end - start)? {
            return Ok(self.known_groups(text, start..end, true));
        }
        match self.reader.get_or_init(|| self.parsed.reader()) {
            Some(reader) => reader.match_at(text, start, &mut work.visits),
            None => self
                .parsed
                .match_within(text, start, true, &mut work.visits),
        }
    }
}

impl Automata {
    /// The match in this part of the text and its groups, as `regex-automata` finds them: it does not
    /// know a last group in a part that is there no times.
    fn known_groups(&self, text: &str, part: Range<usize>, anchored: bool) -> Option<MatchGroups> {
        let mut groups = self.regex.groups(&searched(text, part, anchored))?;
        groups.resize(self.parsed.group_count + 1, None);
        Some(groups)
    }
}

fn searched(text: &str, part: Range<usize>, anchored: bool) -> Input<'_> {
    let how = if anchored {
        Anchored::Yes
    } else {
        Anchored::No
    };
    Input::new(text).range(part).anchored(how)
}

/// What the matches that are looked for may still take.
pub(crate) struct Work<'h> {
    /// The script whose time they take.
    host: Option<&'h HostRuntime>,
    visits: Visits<'h>,
}

impl<'h> Work<'h> {
    /// What the matches a script looks for may take, or those of the server's own expressions.
    fn of_script(host: Option<&'h HostRuntime>) -> Self {
        Self {
            host,
            visits: Visits::of_script(host),
        }
    }

    /// What those of a pattern somebody wrote may take in `text`.
    fn of_text(text: &str) -> Self {
        Self {
            host: None,
            visits: Visits::of_text(text),
        }
    }
}

enum CompiledMatcher {
    Automata(Box<Automata>),
    Backtrack(Box<BacktrackRegex>),
}

impl CompiledMatcher {
    fn parsed(&self) -> &BacktrackRegex {
        match self {
            Self::Automata(automata) => &automata.parsed,
            Self::Backtrack(parsed) => parsed,
        }
    }

    /// About how much memory it takes, compiled from `pattern`.
    fn size(&self, pattern: &str) -> usize {
        let compiled = match self {
            Self::Automata(automata) => {
                // What walks through a long text takes no more than what finds the match, and what
                // reads the groups of a long one about as much.
                let many = automata.many_groups.as_ref();
                3 * automata.regex.size() + many.map_or(0, |many| many.finds.size())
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
    /// Those that somebody holds, cached or not: however many hold one, it is in memory once.
    in_use: HashMap<(String, String), Weak<CompiledMatcher>>,
}

impl CompiledRegexCache {
    fn get(&self, key: &(String, String)) -> Option<Arc<CompiledMatcher>> {
        let in_use = || self.in_use.get(key).and_then(Weak::upgrade);
        self.compiled.get(key).cloned().or_else(in_use)
    }

    fn keep(&mut self, key: (String, String), matcher: Arc<CompiledMatcher>) {
        if self.in_use.len() == self.in_use.capacity() {
            self.in_use.retain(|_, held| held.strong_count() > 0);
        }
        self.in_use.insert(key.clone(), Arc::downgrade(&matcher));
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
    /// The compiled pattern, which every expression of the same pattern and flags shares.
    matcher: Arc<CompiledMatcher>,
    /// What the matcher takes of the memory of the script that holds it.
    _held: Option<Arc<Charged>>,
    /// What the expression takes beside its source and its matcher.
    _charged: Charged,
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

    /// About how much memory the compiled expression takes.
    pub fn compiled_bytes(&self) -> usize {
        self.matcher.size(self.source.as_str())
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
        let cached = compiled_regex_cache().lock().get(&cache_key);
        let matcher = if let Some(m) = cached {
            m
        } else {
            let arc = Arc::new(compile_matcher(pattern, &flags)?);
            compiled_regex_cache()
                .lock()
                .keep(cache_key, Arc::clone(&arc));
            arc
        };

        let own = heap::block_of::<Self>().saturating_add(heap::allocated(flags.capacity()));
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
            _charged: Charged::new(own),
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
        self.exec_within(text, &mut self.own_work(text))
            .ok()
            .flatten()
    }

    /// Executes `re.exec(text)` within the time and the memory of `host`.
    pub fn exec_with_host(
        &self,
        text: &str,
        host: &HostRuntime,
    ) -> Result<Option<RegExpMatch>, SandboxError> {
        self.exec_within(text, &mut Work::of_script(Some(host)))
    }

    fn exec_within(
        &self,
        text: &str,
        work: &mut Work<'_>,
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
        let found = self.match_within(text, start_byte, self.sticky, work)?;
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

    /// Executes `re.test(text)` within the time and the memory of `host`.
    pub fn test_with_host(&self, text: &str, host: &HostRuntime) -> Result<bool, SandboxError> {
        Ok(self.exec_with_host(text, host)?.is_some())
    }

    /// Matches starting at `byte_offset`, optionally anchored (`sticky`).
    pub fn match_at(&self, text: &str, byte_offset: usize, anchored: bool) -> Option<RegExpMatch> {
        self.match_within(text, byte_offset, anchored, &mut self.own_work(text))
            .ok()
            .flatten()
    }

    /// What the matches may take in `text` that the server itself looks for: only an expression
    /// that is tried one way after the other could take long.
    fn own_work(&self, text: &str) -> Work<'static> {
        match self.matcher.as_ref() {
            CompiledMatcher::Automata(_) => Work::of_script(None),
            CompiledMatcher::Backtrack(_) => Work::of_text(text),
        }
    }

    /// Matches starting at `byte_offset` within the time and the memory of `host`.
    pub fn match_at_with_host(
        &self,
        text: &str,
        byte_offset: usize,
        anchored: bool,
        host: &HostRuntime,
    ) -> Result<Option<RegExpMatch>, SandboxError> {
        self.match_within(
            text,
            byte_offset,
            anchored,
            &mut Work::of_script(Some(host)),
        )
    }

    fn match_within(
        &self,
        text: &str,
        byte_offset: usize,
        anchored: bool,
        work: &mut Work<'_>,
    ) -> Result<Option<RegExpMatch>, SandboxError> {
        match self.groups_at(text, byte_offset, anchored, work)? {
            Some(groups) => self.match_of(text, &groups, (0, 0), work.host),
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
        let named_groups = &self.matcher.parsed().named_groups;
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
        work: &mut Work<'_>,
    ) -> Result<Option<MatchGroups>, SandboxError> {
        if byte_offset > text.len() {
            return Ok(None);
        }
        match self.matcher.as_ref() {
            CompiledMatcher::Automata(automata) => {
                automata.groups(text, byte_offset, anchored, work)
            }
            CompiledMatcher::Backtrack(parsed) => {
                parsed.match_within(text, byte_offset, anchored, &mut work.visits)
            }
        }
    }

    /// Where every match is in `text`, in bytes, as `replace` finds them with the `g` flag: from
    /// left to right, none overlapping, an empty one kept and the next search one character on.
    ///
    /// The time it takes grows with the text alone, a pattern's look-aheads and look-behinds
    /// included (`regexp_linear`). An error says the matches of a pattern built to take longer
    /// were not all found.
    pub fn match_ranges(&self, text: &str) -> Result<Vec<(usize, usize)>, SandboxError> {
        self.match_ranges_up_to(text, usize::MAX)
    }

    /// The first `most` matches of [`Self::match_ranges`]: the ones after them are not looked for.
    pub fn match_ranges_up_to(
        &self,
        text: &str,
        most: usize,
    ) -> Result<Vec<(usize, usize)>, SandboxError> {
        let automata = match self.matcher.as_ref() {
            CompiledMatcher::Automata(automata) if !automata.repeats_nothing => Some(automata),
            _ => None,
        };
        let mut ranges = Vec::new();
        let Some(automata) = automata else {
            if let Some(linear) = self.matcher.parsed().linear() {
                return linear.match_ranges(text, most);
            }
            let mut matches = self.matches_within(text, Work::of_text(text));
            while ranges.len() < most {
                let Some(found) = matches.next_match()? else {
                    break;
                };
                ranges.push((found.byte_start, found.byte_end));
            }
            return Ok(ranges);
        };
        let mut visits = Visits::of_text(text);
        let mut next = Some(0);
        while let Some(from) = next {
            let Some((start, end)) = automata.find(text, from, false, &mut visits)? else {
                break;
            };
            ranges.push((start, end));
            if ranges.len() >= most {
                break;
            }
            next = after_match(text, start, end);
        }
        Ok(ranges)
    }

    /// The first match in `text` and what its groups captured, as `exec` finds them, but for a
    /// group inside a look-ahead or a look-behind, of which nothing is told.
    ///
    /// Like [`Self::match_ranges`] in time that grows with the text alone.
    pub fn first_match(&self, text: &str) -> Result<Option<MatchGroups>, SandboxError> {
        let mut work = Work::of_text(text);
        let parsed = match self.matcher.as_ref() {
            CompiledMatcher::Automata(automata) if !automata.repeats_groups => {
                return automata.groups(text, 0, false, &mut work);
            }
            matcher => matcher.parsed(),
        };
        match parsed.linear() {
            Some(linear) => linear.first_match(text),
            None => parsed.match_within(text, 0, false, &mut work.visits),
        }
    }

    /// The place in [`Self::first_match`] of the group called `name`.
    pub fn group_named(&self, name: &str) -> Option<usize> {
        let named_groups = &self.matcher.parsed().named_groups;
        named_groups
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, place)| *place)
    }

    /// Finds every non-overlapping match in `text`.
    pub fn find_all(&self, text: &str) -> Vec<RegExpMatch> {
        let mut found = Vec::new();
        let mut matches = self.matches_within(text, self.own_work(text));
        loop {
            match matches.next_match() {
                Ok(Some(next)) => found.push(next),
                Ok(None) => return found,
                Err(_) => return Vec::new(),
            }
        }
    }

    /// Every non-overlapping match in `text`, one after the other as `match(/.../g)`, `matchAll`,
    /// `replace(/.../g, ...)`, `replaceAll` and `split` use them, within the time and the memory of
    /// `host`.
    pub(crate) fn matches<'a>(
        &'a self,
        text: &'a str,
        host: Option<&'a HostRuntime>,
    ) -> Matches<'a> {
        self.matches_within(text, Work::of_script(host))
    }

    fn matches_within<'a>(&'a self, text: &'a str, work: Work<'a>) -> Matches<'a> {
        Matches {
            regex: self,
            text,
            next: Some(0),
            counted: (0, 0),
            work,
        }
    }
}

/// Where the match after the one from `start` to `end` is looked for: one character on where that
/// one is empty. None at the text's end.
fn after_match(text: &str, start: usize, end: usize) -> Option<usize> {
    if end > start {
        return Some(end);
    }
    char_after(text, end).map(|c| end + c.len_utf8())
}

/// The matches of an expression in a text, from left to right ([`JsRegExp::matches`]).
pub(crate) struct Matches<'a> {
    regex: &'a JsRegExp,
    text: &'a str,
    /// Where the next one is looked for, in bytes; none after the last.
    next: Option<usize>,
    /// Where the last one starts, in bytes and in UTF-16 code units.
    counted: (usize, usize),
    work: Work<'a>,
}

impl Matches<'_> {
    /// The next match, none when there is no more.
    pub(crate) fn next_match(&mut self) -> Result<Option<RegExpMatch>, SandboxError> {
        let Some(from) = self.next.take() else {
            return Ok(None);
        };
        if let Some(host) = self.work.host {
            host.check_budget(1)?;
        }
        let (regex, text) = (self.regex, self.text);
        let Some(groups) = regex.groups_at(text, from, regex.sticky, &mut self.work)? else {
            return Ok(None);
        };
        let found = regex.match_of(text, &groups, self.counted, self.work.host)?;
        if let Some(found) = &found {
            self.counted = (found.byte_start, found.utf16_index);
            self.next = after_match(text, found.byte_start, found.byte_end);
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

fn compile_matcher(pattern: &str, flags: &str) -> Result<CompiledMatcher, SandboxError> {
    let parsed = BacktrackRegex::compile(pattern, flags)?;
    let Some(regex) = parsed.automaton(WhichCaptures::All) else {
        return Ok(CompiledMatcher::Backtrack(Box::new(parsed)));
    };
    let mut many_groups = None;
    if regex.size_of_groups() > GROUPS_SIZE_LIMIT {
        let Some(finds) = parsed.automaton(WhichCaptures::Implicit) else {
            return Ok(CompiledMatcher::Backtrack(Box::new(parsed)));
        };
        many_groups = Some(ManyGroups {
            finds,
            long: BACKTRACKER_STEPS / regex.steps().max(1),
        });
    }
    let repeats_nothing = parsed.repeats_nothing();
    Ok(CompiledMatcher::Automata(Box::new(Automata {
        repeats_nothing,
        repeats_groups: repeats_nothing || parsed.repeats_a_group(),
        parsed,
        regex,
        many_groups,
        walker: OnceLock::new(),
        reader: OnceLock::new(),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What `expression` captures in `text`, each group with its place.
    fn captured(expression: &JsRegExp, text: &str) -> Result<Vec<(usize, String)>, SandboxError> {
        let found = expression.exec_within(text, &mut Work::of_script(None))?;
        let groups = found.into_iter().flat_map(|found| found.groups).enumerate();
        Ok(groups
            .filter_map(|(place, group)| Some((place, group?)))
            .collect())
    }

    #[test]
    fn an_expression_that_somebody_holds_is_in_memory_once() -> TestResult {
        let mut cache = CompiledRegexCache::default();
        let key = |pattern: &str| (pattern.to_string(), String::new());
        for pattern in ["held", "let go"] {
            let matcher = Arc::new(compile_matcher(pattern, "")?);
            cache.keep(key(pattern), matcher);
        }
        let held = cache.get(&key("held")).ok_or("it is cached")?;
        cache.compiled.clear();
        let again = cache.get(&key("held")).ok_or("it is held")?;
        assert!(Arc::ptr_eq(&held, &again));
        assert!(cache.get(&key("let go")).is_none());
        Ok(())
    }

    #[test]
    fn the_groups_of_an_expression_take_little_memory_while_a_text_is_matched() -> TestResult {
        // The second one has more steps than a pattern may that is looked for in a whole text.
        for count in [1000, 2000] {
            let names: Vec<String> = (0..count).map(|n| format!("(name{n}x)")).collect();
            let names = names.join("|");
            let expression = JsRegExp::compile(&format!("(?:{names}) *([a-z ]*)!"), "")?;
            let CompiledMatcher::Automata(automata) = expression.matcher.as_ref() else {
                return Err(format!("{count} groups are not read by an automaton").into());
            };
            let many = automata.many_groups.as_ref().ok_or("they are not many")?;
            let regex = &automata.regex;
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
            let CompiledMatcher::Automata(_) = expression.matcher.as_ref() else {
                continue;
            };
            let Some(found) = expression.exec(&text) else {
                continue;
            };
            let parsed = BacktrackRegex::compile(&pattern, &flags)?;
            let reader = parsed.reader().ok_or("it has too many steps")?;
            let captured = reader.match_at(&text, found.byte_start, &mut Visits::of_text(&text))?;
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

    /// `[pattern, flags, text, [[start, end] of each match, ...]]`.
    type NodeMatches = (String, String, String, Vec<(usize, usize)>);

    #[test]
    fn a_match_that_is_walked_to_is_the_one_v8_finds() -> TestResult {
        let node = include_str!("../../tests/fixtures/node_regexp_match_ranges.json");
        let matches: Vec<NodeMatches> = serde_json::from_str(node)?;
        let node = include_str!("../../tests/fixtures/node_regexp_captures.json");
        let captures: Vec<NodeCase> = serde_json::from_str(node)?;
        let captures = captures
            .into_iter()
            .map(|(pattern, flags, text, ..)| (pattern, flags, text, Vec::new()));
        let recorded = matches.len();
        let mut walked = 0;
        for (at, (pattern, flags, text, expected)) in
            matches.into_iter().chain(captures).enumerate()
        {
            let expression = JsRegExp::compile(&pattern, &flags)?;
            let CompiledMatcher::Automata(automata) = expression.matcher.as_ref() else {
                continue;
            };
            let walker = automata.parsed.walker().ok_or("it has too many steps")?;
            let name = format!("/{pattern}/{flags} in {text:?}");
            // In a script and elsewhere, from every place, and only there.
            for from in (0..=text.len()).filter(|&from| text.is_char_boundary(from)) {
                for anchored in [false, true] {
                    let searched = searched(&text, from..text.len(), anchored);
                    let found = automata.regex.find(&searched);
                    let found = found.map(|found| (found.start(), found.end()));
                    for mut visits in [Visits::of_script(None), Visits::of_text(&text)] {
                        let walked = walker.find(&text, from, anchored, &mut visits)?;
                        assert_eq!(walked, found, "{name} from {from}, only there: {anchored}");
                    }
                }
            }
            walked += 1;
            if at >= recorded || automata.repeats_nothing {
                continue;
            }
            let mut visits = Visits::of_text(&text);
            let (mut ranges, mut next) = (Vec::new(), Some(0));
            while let Some(from) = next {
                let Some((start, end)) = walker.find(&text, from, false, &mut visits)? else {
                    break;
                };
                ranges.push((start, end));
                next = after_match(&text, start, end);
            }
            assert_eq!(ranges, expected, "{name}");
        }
        assert!(walked > 200, "{walked}");
        Ok(())
    }
}
